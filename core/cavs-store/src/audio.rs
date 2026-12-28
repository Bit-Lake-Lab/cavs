//! Uncompressed audio recompressed without loss (FLAC).
//!
//! Neighbouring samples of a sound are close to each other, which zstd, a
//! coder of repeated strings, cannot use and FLAC's predictor is made for.
//! Coding is slow next to zstd, so chunks are coded this way only by
//! [`crate::GlobalStore::recompress`], never at ingest.
//!
//! A chunk is a piece of a file cut by content: it does not say it is audio,
//! nor where a sample starts. The layout is found by trying the ones there are
//! on a few short runs, so audio inside another container, or without any, is
//! found as well.
//!
//! Stored: the layout, the length of the tail, the bytes before the first
//! whole sample, the tail, and a FLAC stream of the samples between them.

use crate::delta::MAX_CHUNK_RAW;
use crate::{Result, StoreError};
use claxon::FlacReader;
use libflac_rs::{Encoder, EncoderConfig};
use std::io::Cursor;

/// Set on a chunk stored as a FLAC stream.
pub const FLAG_AUDIO: u32 = 1 << 13;

/// Samples a FLAC frame holds for each channel.
const BLOCK: usize = 4096;
/// The shortest frame the format allows.
const MIN_BLOCK: usize = 16;
/// How a stream opens when STREAMINFO is its only metadata, as ours is. Any
/// other block would be read, and its length believed, for nothing.
const OPENING: [u8; 8] = [b'f', b'L', b'a', b'C', 0x80, 0, 0, 34];

/// How samples lie in a chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Layout {
    /// Bytes of a sample: 2 or 3.
    width: usize,
    /// 1 or 2. Which one a stereo chunk starts at does not matter: the other
    /// way round is as good a signal.
    channels: usize,
    big_endian: bool,
    /// Bytes before the first whole sample.
    phase: usize,
}

impl Layout {
    fn all() -> impl Iterator<Item = Layout> {
        (0..=u8::MAX).filter_map(Layout::from_byte)
    }

    fn to_byte(self) -> u8 {
        (self.width == 3) as u8
            | ((self.channels == 2) as u8) << 1
            | (self.big_endian as u8) << 2
            | (self.phase as u8) << 3
    }

    fn from_byte(b: u8) -> Option<Layout> {
        let layout = Layout {
            width: 2 + (b & 1) as usize,
            channels: 1 + (b >> 1 & 1) as usize,
            big_endian: b & 4 != 0,
            phase: (b >> 3) as usize,
        };
        (layout.phase < layout.width).then_some(layout)
    }

    fn frame(self) -> usize {
        self.width * self.channels
    }

    /// The sample `s` holds, which is `width` bytes long.
    fn read(self, s: &[u8]) -> i32 {
        match (s, self.big_endian) {
            (&[a, b], false) => i16::from_le_bytes([a, b]) as i32,
            (&[a, b], true) => i16::from_be_bytes([a, b]) as i32,
            (&[a, b, c], false) => i32::from_le_bytes([0, a, b, c]) >> 8,
            (&[a, b, c], true) => i32::from_be_bytes([a, b, c, 0]) >> 8,
            _ => unreachable!("a sample is two or three bytes"),
        }
    }

    fn write(self, sample: i32, out: &mut Vec<u8>) {
        if self.big_endian {
            out.extend_from_slice(&sample.to_be_bytes()[4 - self.width..]);
        } else {
            out.extend_from_slice(&sample.to_le_bytes()[..self.width]);
        }
    }

    /// About how many bits a sample takes once predicted from the two before
    /// it on its channel, over a few runs across the chunk.
    fn cost(self, raw: &[u8]) -> Option<f64> {
        const RUNS: usize = 16;
        const RUN: usize = 64;
        let samples = (raw.len() - self.phase.min(raw.len())) / self.width;
        if samples < RUNS * RUN {
            return None;
        }
        let at = |i: usize| {
            let start = self.phase + i * self.width;
            self.read(&raw[start..start + self.width]) as i64
        };
        let c = self.channels;
        let mut bits = 0.0;
        for run in 0..RUNS {
            let start = (samples - RUN) * run / (RUNS - 1);
            let (mut first, mut second) = (0u64, 0u64);
            for i in start + 2 * c..start + RUN {
                let (x, y, z) = (at(i), at(i - c), at(i - 2 * c));
                first += (x - y).unsigned_abs();
                second += (x - 2 * y + z).unsigned_abs();
            }
            let mean = first.min(second) as f64 / (RUN - 2 * c) as f64;
            // A Rice code: the size of the residual, its sign and its stop bit.
            bits += (mean + 0.5).log2() + 2.0;
        }
        Some(bits / RUNS as f64)
    }
}

/// The layout under which `raw` is easiest to predict, and the share of its
/// size that would be left.
fn detect(raw: &[u8]) -> Option<(Layout, f64)> {
    Layout::all()
        .filter_map(|l| Some((l, l.cost(raw)? / (8 * l.width) as f64)))
        .min_by(|a, b| a.1.total_cmp(&b.1))
}

/// `raw` as a FLAC stream, or `None` when that would not take less than `most`
/// bytes, as with anything that is not audio.
pub fn encode(raw: &[u8], most: usize) -> Option<Vec<u8>> {
    let (layout, share) = detect(raw)?;
    // The estimate is a rough one; let what is close be settled by coding it.
    if share * raw.len() as f64 > most as f64 * 1.1 {
        return None;
    }
    let mut frames = (raw.len() - layout.phase) / layout.frame();
    if frames % BLOCK < MIN_BLOCK {
        frames -= frames % BLOCK;
    }
    if frames == 0 {
        return None;
    }
    let end = layout.phase + frames * layout.frame();
    let samples: Vec<i32> = raw[layout.phase..end]
        .chunks_exact(layout.width)
        .map(|s| layout.read(s))
        .collect();
    let mut out = vec![layout.to_byte(), (raw.len() - end) as u8];
    out.extend_from_slice(&raw[..layout.phase]);
    out.extend_from_slice(&raw[end..]);
    let stream = std::panic::catch_unwind(|| flac(&samples, layout)).ok()?;
    out.extend_from_slice(&stream);
    // What is stored must give the chunk back; the decoder is another crate's,
    // so a mistake would have to be made twice to pass.
    (out.len() < most && decode(&out, raw.len() as u32).ok()? == raw).then_some(out)
}

/// `samples` as a stream, by a port of libFLAC at its highest level. The rate
/// changes nothing in how they are coded, and is not known.
fn flac(samples: &[i32], layout: Layout) -> Vec<u8> {
    let mut config = EncoderConfig::new(layout.channels as u32, 8 * layout.width as u32, 44_100);
    config.block_size = BLOCK as u32;
    config.md5 = false;
    Encoder::new(config).encode_with_metadata(samples, &[])
}

/// Rebuild a chunk from [`encode`]'s output. The caller checks its hash.
pub fn decode(stored: &[u8], len_raw: u32) -> Result<Vec<u8>> {
    let bad = |what: &str| StoreError::BadHash(format!("audio chunk: {what}"));
    if len_raw > MAX_CHUNK_RAW {
        return Err(bad("too large"));
    }
    let len = len_raw as usize;
    let (&[layout, tail], rest) = stored
        .split_first_chunk::<2>()
        .ok_or_else(|| bad("too short"))?;
    let layout = Layout::from_byte(layout).ok_or_else(|| bad("unknown layout"))?;
    let (head, rest) = rest
        .split_at_checked(layout.phase)
        .ok_or_else(|| bad("too short"))?;
    let (tail, stream) = rest
        .split_at_checked(tail as usize)
        .ok_or_else(|| bad("too short"))?;
    if !stream.starts_with(&OPENING) {
        return Err(bad("not a stream this crate writes"));
    }
    let end = len
        .checked_sub(tail.len())
        .ok_or_else(|| bad("wrong length"))?;
    let decoded = std::panic::catch_unwind(|| {
        let mut out = Vec::with_capacity(len);
        out.extend_from_slice(head);
        samples(stream, layout, end, &mut out)?;
        out.extend_from_slice(tail);
        Ok(out)
    });
    match decoded {
        Ok(Ok(raw)) if raw.len() == len => Ok(raw),
        Ok(Ok(_)) => Err(bad("wrong length")),
        Ok(Err(e)) => Err(bad(e)),
        Err(_) => Err(bad("damaged stream")),
    }
}

/// Decode `stream` onto `out`, which may grow to `end` bytes.
fn samples(
    stream: &[u8],
    layout: Layout,
    end: usize,
    out: &mut Vec<u8>,
) -> std::result::Result<(), &'static str> {
    const DAMAGED: &str = "damaged stream";
    let mut reader = FlacReader::new(Cursor::new(stream)).map_err(|_| DAMAGED)?;
    let mut blocks = reader.blocks();
    let mut buffer = Vec::new();
    while let Some(block) = blocks.read_next_or_eof(buffer).map_err(|_| DAMAGED)? {
        if block.channels() as usize != layout.channels {
            return Err("wrong channels");
        }
        let frames = block.duration() as usize;
        if out.len() + frames * layout.frame() > end {
            return Err("more bytes than the chunk holds");
        }
        if layout.channels == 2 {
            for (left, right) in block.stereo_samples() {
                layout.write(left, out);
                layout.write(right, out);
            }
        } else {
            for &sample in block.channel(0) {
                layout.write(sample, out);
            }
        }
        buffer = block.into_buffer();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_layout_is_its_byte() {
        let all: Vec<Layout> = Layout::all().collect();
        // Two or three phases, one or two channels, either byte order.
        assert_eq!(all.len(), (2 + 3) * 2 * 2);
        for l in all {
            assert_eq!(Layout::from_byte(l.to_byte()), Some(l));
        }
    }
}
