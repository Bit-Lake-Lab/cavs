//! Chunks stored as a delta against another chunk of the store.
//!
//! A delta is a zstd frame coded with the base chunk's plaintext as its
//! prefix, what `zstd --patch-from` does, behind a [`DeltaHeader`] naming the
//! base. A chunk's identity does not change: it is still the hash of its raw
//! bytes, which is also what makes the frame safe to use, since a wrong base
//! rebuilds a chunk that fails its hash.

use crate::audio::FLAG_AUDIO;
use crate::jpeg::FLAG_JPEG;
use crate::{Result, StoreError};
use cavs_hash::ChunkHash;

/// Set on a chunk stored as a delta. The other bits describe the standalone
/// form the delta stands for, not the frame.
pub const FLAG_DELTA: u32 = 1 << 11;

/// Mirrors `cavs_format::CHUNK_FLAG_ZSTD` (cavs-format depends on this crate).
pub const FLAG_ZSTD: u32 = 1;
/// Mirrors `cavs_format::CHUNK_FLAG_BG4`.
pub const FLAG_BG4: u32 = 1 << 1;

/// Deltas a reader decodes at most to rebuild a chunk, unless a store is told
/// otherwise. See [`crate::GlobalStore::set_delta_max_chain`].
pub const DEFAULT_MAX_CHAIN: u8 = 8;

/// The zstd level of a delta frame. Most of a delta is matches into the base,
/// so higher levels buy little.
pub const DELTA_LEVEL: i32 = 3;

/// No chunk is larger than this decoded: a corrupt length must not turn into
/// a huge allocation.
pub const MAX_CHUNK_RAW: u32 = 256 * 1024 * 1024;

/// What a delta chunk's stored bytes start with: the chunk it is coded
/// against, how many deltas a reader decodes to rebuild it (1 for a delta
/// against a standalone chunk), and the length of the standalone form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeltaHeader {
    pub base: ChunkHash,
    pub depth: u8,
    pub standalone_len: u32,
}

impl DeltaHeader {
    pub const LEN: usize = 37;

    pub fn parse(stored: &[u8]) -> Result<DeltaHeader> {
        let Some(head) = stored.first_chunk::<{ Self::LEN }>() else {
            return Err(StoreError::DeltaCorrupt(format!(
                "{} bytes hold no header",
                stored.len()
            )));
        };
        let mut base = [0u8; 32];
        base.copy_from_slice(&head[..32]);
        let depth = head[32];
        if depth == 0 {
            return Err(StoreError::DeltaCorrupt("depth 0".into()));
        }
        Ok(DeltaHeader {
            base,
            depth,
            standalone_len: u32::from_le_bytes([head[33], head[34], head[35], head[36]]),
        })
    }
}

fn zerr(what: &str, code: usize) -> StoreError {
    StoreError::DeltaCorrupt(format!("{what}: {}", zstd::zstd_safe::get_error_name(code)))
}

/// Code `raw` as a delta against `base`, the base chunk's plaintext: the
/// header, then one zstd frame whose window starts with `base`.
pub fn encode_delta(raw: &[u8], base: &[u8], header: DeltaHeader, level: i32) -> Result<Vec<u8>> {
    use zstd::zstd_safe::{compress_bound, CCtx, CParameter};
    let mut cctx = CCtx::create();
    cctx.set_parameter(CParameter::CompressionLevel(level))
        .map_err(|c| zerr("level", c))?;
    cctx.set_parameter(CParameter::WindowLog(window_log(base.len(), raw.len())))
        .map_err(|c| zerr("window", c))?;
    cctx.ref_prefix(base).map_err(|c| zerr("prefix", c))?;
    let mut frame = Vec::with_capacity(compress_bound(raw.len()));
    cctx.compress2(&mut frame, raw)
        .map_err(|c| zerr("compress", c))?;
    let mut out = Vec::with_capacity(DeltaHeader::LEN + frame.len());
    out.extend_from_slice(&header.base);
    out.push(header.depth);
    out.extend_from_slice(&header.standalone_len.to_le_bytes());
    out.extend_from_slice(&frame);
    Ok(out)
}

/// Rebuild a delta chunk's plaintext from its stored bytes and its base's.
/// Only the length is checked here; the caller has the hash.
pub fn decode_delta(stored: &[u8], base: &[u8], len_raw: u32) -> Result<Vec<u8>> {
    use zstd::zstd_safe::{DCtx, DParameter};
    DeltaHeader::parse(stored)?;
    check_len(len_raw)?;
    let mut dctx = DCtx::create();
    dctx.set_parameter(DParameter::WindowLogMax(window_log(
        base.len(),
        len_raw as usize,
    )))
    .map_err(|c| zerr("window", c))?;
    dctx.ref_prefix(base).map_err(|c| zerr("prefix", c))?;
    let mut out = Vec::with_capacity(len_raw as usize);
    dctx.decompress(&mut out, &stored[DeltaHeader::LEN..])
        .map_err(|c| zerr("decompress", c))?;
    if out.len() != len_raw as usize {
        return Err(StoreError::DeltaCorrupt(format!(
            "expected {len_raw} bytes, got {}",
            out.len()
        )));
    }
    Ok(out)
}

/// Decode a chunk that is not a delta: zstd, then the BG4 pretransform; or an
/// image from its Lepton stream, or audio from its FLAC stream.
pub fn decode_standalone(stored: Vec<u8>, flags: u32, len_raw: u32) -> Result<Vec<u8>> {
    check_len(len_raw)?;
    if flags == FLAG_JPEG {
        return crate::jpeg::decode(&stored, len_raw);
    }
    if flags == FLAG_AUDIO {
        return crate::audio::decode(&stored, len_raw);
    }
    if flags & !(FLAG_ZSTD | FLAG_BG4) != 0 {
        return Err(StoreError::UnknownForm(flags));
    }
    let raw = if flags & FLAG_ZSTD != 0 {
        zstd::bulk::decompress(&stored, len_raw as usize)?
    } else {
        stored
    };
    Ok(if flags & FLAG_BG4 != 0 {
        crate::global::bg4_ungroup(&raw)
    } else {
        raw
    })
}

fn check_len(len_raw: u32) -> Result<()> {
    if len_raw > MAX_CHUNK_RAW {
        return Err(StoreError::DeltaCorrupt(format!(
            "raw length {len_raw} is over the limit"
        )));
    }
    Ok(())
}

/// The window a delta frame needs: it has to reach back over the whole base.
fn window_log(base_len: usize, raw_len: usize) -> u32 {
    let need = (base_len + raw_len).max(1 << 10) as u64;
    (u64::BITS - (need - 1).leading_zeros()).clamp(10, 31)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_delta_decodes_against_its_base_and_only_its_base() {
        let base: Vec<u8> = (0..200_000u32)
            .flat_map(|i| (i / 7).to_le_bytes())
            .collect();
        let mut raw = base.clone();
        raw[123_456..123_470].copy_from_slice(b"an edited line");
        raw.extend_from_slice(b"and a tail the base never had");
        let header = DeltaHeader {
            base: [9u8; 32],
            depth: 3,
            standalone_len: 1234,
        };
        let stored = encode_delta(&raw, &base, header, 3).unwrap();
        assert_eq!(DeltaHeader::parse(&stored).unwrap(), header);
        let plain = zstd::bulk::compress(&raw, 3).unwrap();
        assert!(stored.len() * 4 < plain.len());
        assert_eq!(decode_delta(&stored, &base, raw.len() as u32).unwrap(), raw);
        // A base that differs only where the frame never looks could give the
        // chunk back: the hash is what catches a wrong base, not the frame.
        let other: Vec<u8> = base.iter().map(|b| b ^ 0x5a).collect();
        assert_ne!(
            decode_delta(&stored, &other, raw.len() as u32).ok(),
            Some(raw.clone())
        );
        assert!(decode_delta(&stored, &base, raw.len() as u32 - 1).is_err());
        assert!(decode_standalone(stored.clone(), FLAG_DELTA, raw.len() as u32).is_err());
        assert!(DeltaHeader::parse(&stored[..20]).is_err());
    }

    /// Any value, any base, any lengths: the delta gives it back.
    #[test]
    fn any_delta_round_trips() {
        let mut seed = 7u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for round in 0..200u64 {
            let mut bytes = |spread: u64| -> Vec<u8> {
                let len = next() % 6000 * (round % 4) / 3;
                (0..len).map(|_| (next() % spread) as u8).collect()
            };
            let base = bytes(4);
            let mut raw = bytes(200);
            raw.extend_from_slice(&base[base.len() / 3..]);
            let header = DeltaHeader {
                base: [1u8; 32],
                depth: 1 + (round % 255) as u8,
                standalone_len: 7,
            };
            let stored = encode_delta(&raw, &base, header, 1).unwrap();
            assert_eq!(decode_delta(&stored, &base, raw.len() as u32).unwrap(), raw);
        }
    }
}
