//! JPEG images recompressed without loss (Lepton).
//!
//! A JPEG's last step is Huffman coding, which leaves about a fifth of the
//! file on the table; Lepton replaces it with an arithmetic coder and puts it
//! back bit for bit. It is slow, some 20 MB/s a core either way, so chunks are
//! coded this way only by [`crate::GlobalStore::recompress`], never at ingest.
//!
//! The coder needs a whole image, which is how the media chunker cuts one: the
//! metadata in a chunk of its own, and everything from the first table to the
//! end in the next. That second chunk lacks the two bytes that open a JPEG,
//! which are added to code it and dropped to give it back.

use crate::delta::MAX_CHUNK_RAW;
use crate::{Result, StoreError};
use lepton_jpeg::{decode_lepton, encode_lepton, EnabledFeatures, SingleThreadPool};
use std::io::{Cursor, Write};

/// Set on a chunk stored as a Lepton stream.
pub const FLAG_JPEG: u32 = 1 << 12;

const SOI: [u8; 2] = [0xff, 0xd8];

/// Whether `raw` can be a JPEG image, whole or without its opening bytes.
fn missing_soi(raw: &[u8]) -> Option<bool> {
    match raw {
        [0xff, 0xd8, 0xff, ..] => Some(false),
        // The tables and frame headers an image can go on with.
        [0xff, 0xc0..=0xc2 | 0xc4 | 0xdb | 0xdd, ..] => Some(true),
        _ => None,
    }
}

/// `raw` as a Lepton stream behind one byte saying whether the opening bytes
/// were added, or `None` when it is not an image Lepton gives back exactly.
pub fn encode(raw: &[u8]) -> Option<Vec<u8>> {
    let added = missing_soi(raw)?;
    let mut image = Vec::with_capacity(raw.len() + 2);
    if added {
        image.extend_from_slice(&SOI);
    }
    image.extend_from_slice(raw);
    let coded = std::panic::catch_unwind(|| {
        let mut out = Cursor::new(vec![added as u8]);
        out.set_position(1);
        encode_lepton(
            &mut Cursor::new(&image),
            &mut out,
            &EnabledFeatures::compat_lepton_vector_write(),
            &SingleThreadPool::default(),
        )
        .ok()
        .map(|_| out.into_inner())
    });
    let coded = coded.ok()??;
    // What is stored must give the chunk back: some files break the coder's
    // assumptions, and here is where that has to show.
    (decode(&coded, raw.len() as u32).ok()? == raw).then_some(coded)
}

/// Rebuild a chunk from [`encode`]'s output. The caller checks its hash.
pub fn decode(stored: &[u8], len_raw: u32) -> Result<Vec<u8>> {
    let bad = |what: &str| StoreError::BadHash(format!("jpeg chunk: {what}"));
    let (&added, coded) = stored.split_first().ok_or_else(|| bad("empty"))?;
    if len_raw > MAX_CHUNK_RAW {
        return Err(bad("too large"));
    }
    let len = len_raw as usize + if added != 0 { 2 } else { 0 };
    let decoded = std::panic::catch_unwind(|| {
        let mut out = Bounded {
            out: Vec::with_capacity(len),
            left: len,
        };
        decode_lepton(
            &mut Cursor::new(coded),
            &mut out,
            &EnabledFeatures::compat_lepton_vector_write(),
            &SingleThreadPool::default(),
        )
        .map(|_| out.out)
        .map_err(|e| e.to_string())
    });
    let mut image = match decoded {
        Ok(Ok(image)) => image,
        Ok(Err(e)) => return Err(bad(&e)),
        Err(_) => return Err(bad("damaged stream")),
    };
    if image.len() != len {
        return Err(bad("wrong length"));
    }
    if added != 0 {
        image.drain(..2);
    }
    Ok(image)
}

/// Refuses to grow past what the ledger says the chunk holds.
struct Bounded {
    out: Vec<u8>,
    left: usize,
}

impl Write for Bounded {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if buf.len() > self.left {
            return Err(std::io::Error::other("more bytes than the chunk holds"));
        }
        self.left -= buf.len();
        self.out.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
