//! Chunking strategies for CAVS-1.
//!
//! Two modes, per the CAVS-1 design study:
//! - `Fixed`: fixed-size chunks aligned to the payload start. Used for
//!   already-packaged media segments (fMP4/CMAF), where stable, CDN-friendly
//!   boundaries matter more than shift-resistant dedup.
//! - `Cdc`: FastCDC content-defined chunking. Used for raw assets, large
//!   bundles and screen-content payloads where redundancy crosses files and
//!   versions with insertions/shifts.

use std::ops::Range;

mod media;
pub use media::{is_media, split_media};

/// FastCDC chunk-size normalization level (see the FastCDC 2020 paper).
/// Higher levels concentrate chunk sizes around `avg` — level 3 measured
/// ~20% smaller update payloads on real builds for the small profiles —
/// but different levels produce different boundaries, so the level is part
/// of a profile's identity and must never change for published content.
/// `NORM_DEFAULT` (level 1) is what every profile before the 16k/32k ones
/// used and matches `fastcdc::v2020::FastCDC::new`.
pub const NORM_DEFAULT: u8 = 1;
/// Tight normalization (level 3), used by the `fastcdc-16k`/`fastcdc-32k`
/// profiles introduced in 1.3.0.
pub const NORM_TIGHT: u8 = 3;

/// Chunking strategy. Sizes are in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChunkMode {
    Fixed {
        size: usize,
    },
    /// FastCDC content-defined chunking. `norm` is the normalization level
    /// (0–3, see [`NORM_DEFAULT`]); it changes boundary placement, so it is
    /// as much a part of the profile as the sizes are.
    Cdc {
        min: usize,
        avg: usize,
        max: usize,
        norm: u8,
    },
    /// Cut a video or audio container at its samples ([`split_media`]), so an
    /// edit to one track leaves the others' chunks alone. Anything that is not
    /// such a container is cut like [`ChunkMode::asset_default`].
    Media,
}

impl ChunkMode {
    /// Default for packaged media segments: 256 KiB fixed.
    pub fn media_default() -> Self {
        ChunkMode::Fixed { size: 256 * 1024 }
    }

    /// Default for generic binary assets: FastCDC 16 KiB / 64 KiB / 256 KiB.
    /// The 64 KiB average won the real-corpus benchmark: 3× smaller update
    /// payloads than 256 KiB for ~+1.3% storage (see
    /// test/real-games/RESULTADOS_COMPARATIVAS.md).
    pub fn asset_default() -> Self {
        ChunkMode::Cdc {
            min: 16 * 1024,
            avg: 64 * 1024,
            max: 256 * 1024,
            norm: NORM_DEFAULT,
        }
    }

    /// Aggressive CDC for screen content / highly repetitive material:
    /// 16 KiB / 64 KiB / 256 KiB.
    pub fn screen_default() -> Self {
        ChunkMode::Cdc {
            min: 16 * 1024,
            avg: 64 * 1024,
            max: 256 * 1024,
            norm: NORM_DEFAULT,
        }
    }
}

/// Split `input` into chunk byte-ranges according to `mode`.
///
/// Ranges are contiguous, non-overlapping and cover the whole input.
/// An empty input yields no chunks.
pub fn split(input: &[u8], mode: ChunkMode) -> Vec<Range<usize>> {
    if input.is_empty() {
        return Vec::new();
    }
    match mode {
        ChunkMode::Fixed { size } => {
            let size = size.max(1);
            let mut out = Vec::with_capacity(input.len().div_ceil(size));
            let mut off = 0;
            while off < input.len() {
                let end = (off + size).min(input.len());
                out.push(off..end);
                off = end;
            }
            out
        }
        ChunkMode::Media => {
            split_media(input).unwrap_or_else(|| split(input, ChunkMode::asset_default()))
        }
        ChunkMode::Cdc {
            min,
            avg,
            max,
            norm,
        } => {
            let level = match norm {
                0 => fastcdc::v2020::Normalization::Level0,
                1 => fastcdc::v2020::Normalization::Level1,
                2 => fastcdc::v2020::Normalization::Level2,
                _ => fastcdc::v2020::Normalization::Level3,
            };
            let cuts_from = |start: usize| {
                fastcdc::v2020::FastCDC::with_level(&input[start..], min, avg, max, level)
                    .map(move |c| start + c.offset..start + c.offset + c.length)
            };
            if input.len() < PARALLEL_MIN_SEGMENTS * PARALLEL_SEGMENT.max(4 * max) {
                return cuts_from(0).collect();
            }
            split_parallel(input.len(), PARALLEL_SEGMENT.max(4 * max), cuts_from)
        }
    }
}

/// Bytes one task of a parallel CDC split covers. Small enough that the
/// tasks balance across cores, large against the chunks re-cut where two
/// segments meet.
const PARALLEL_SEGMENT: usize = 4 << 20;
/// Inputs shorter than this many segments are split on the calling thread.
const PARALLEL_MIN_SEGMENTS: usize = 3;

/// Cut `len` bytes on every core, at exactly the boundaries one pass from
/// byte 0 produces.
///
/// FastCDC finds a chunk's end from the chunk's start alone: it carries
/// nothing over from the chunk before. So two passes that ever cut at the
/// same byte agree from there on. Each segment is cut from its own first
/// byte, which is usually not a real boundary; the real sequence is then
/// followed from byte 0, one chunk at a time, only until it lands on a cut
/// the segment also made, and the rest of the segment is taken as it is.
/// A segment the sequence never lands on is simply cut serially, so the
/// result does not depend on the passes meeting, only the speed does.
fn split_parallel<I: Iterator<Item = Range<usize>>>(
    len: usize,
    segment: usize,
    cuts_from: impl Fn(usize) -> I + Sync,
) -> Vec<Range<usize>> {
    use rayon::prelude::*;
    // Each segment's cuts, up to the first at or past its end.
    let guesses: Vec<Vec<usize>> = (0..len.div_ceil(segment))
        .into_par_iter()
        .map(|i| {
            let start = i * segment;
            let end = (start + segment).min(len);
            let mut cuts = vec![start];
            for r in cuts_from(start) {
                cuts.push(r.end);
                if r.end >= end {
                    break;
                }
            }
            cuts
        })
        .collect();

    let mut out = Vec::with_capacity(guesses.iter().map(Vec::len).sum());
    let mut pos = 0;
    while pos < len {
        let cuts = &guesses[pos / segment];
        match cuts.binary_search(&pos) {
            // Never the last cut: that one is at or past the segment's end,
            // and `pos` is inside it.
            Ok(k) if k + 1 < cuts.len() => {
                out.extend(cuts[k..].windows(2).map(|w| w[0]..w[1]));
                pos = cuts[cuts.len() - 1];
            }
            _ => {
                let Some(r) = cuts_from(pos).next() else {
                    break;
                };
                pos = r.end;
                out.push(r);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_covers(input_len: usize, ranges: &[Range<usize>]) {
        let mut expected = 0;
        for r in ranges {
            assert_eq!(r.start, expected, "ranges must be contiguous");
            assert!(r.end > r.start, "ranges must be non-empty");
            expected = r.end;
        }
        assert_eq!(expected, input_len, "ranges must cover the whole input");
    }

    #[test]
    fn fixed_covers_input() {
        let data = vec![7u8; 1000];
        let ranges = split(&data, ChunkMode::Fixed { size: 256 });
        assert_eq!(ranges.len(), 4);
        assert_covers(data.len(), &ranges);
        assert_eq!(ranges[3], 768..1000);
    }

    #[test]
    fn fixed_exact_multiple() {
        let data = vec![1u8; 512];
        let ranges = split(&data, ChunkMode::Fixed { size: 256 });
        assert_eq!(ranges.len(), 2);
        assert_covers(data.len(), &ranges);
    }

    #[test]
    fn empty_input_no_chunks() {
        assert!(split(&[], ChunkMode::media_default()).is_empty());
        assert!(split(&[], ChunkMode::asset_default()).is_empty());
    }

    #[test]
    fn cdc_covers_input() {
        // Pseudo-random data so CDC finds boundaries.
        let mut data = vec![0u8; 3 * 1024 * 1024];
        let mut state = 0x12345678u32;
        for b in data.iter_mut() {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            *b = (state >> 24) as u8;
        }
        let ranges = split(&data, ChunkMode::asset_default());
        assert!(ranges.len() > 1);
        assert_covers(data.len(), &ranges);
    }

    #[test]
    fn cdc_dedups_shifted_content() {
        // Insert bytes at the front; most chunk boundaries should re-align,
        // producing many identical chunks — the core CDC property.
        let mut base = vec![0u8; 2 * 1024 * 1024];
        let mut state = 0xdeadbeefu32;
        for b in base.iter_mut() {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            *b = (state >> 24) as u8;
        }
        let mut shifted = vec![0xAB; 1337];
        shifted.extend_from_slice(&base);

        let mode = ChunkMode::screen_default();
        let h = |r: &Range<usize>, d: &[u8]| cavs_hash_like(&d[r.clone()]);
        let set_a: std::collections::HashSet<u64> =
            split(&base, mode).iter().map(|r| h(r, &base)).collect();
        let hits = split(&shifted, mode)
            .iter()
            .filter(|r| set_a.contains(&h(r, &shifted)))
            .count();
        assert!(hits > 0, "CDC should recover shared chunks after a shift");
    }

    /// A parallel split is the serial one, cut for cut, whatever the content:
    /// noise, text that repeats, runs with no boundary at all (every chunk at
    /// `max`), and lengths around a segment's edge.
    #[test]
    fn parallel_split_makes_the_serial_cuts() {
        let noise = |len: usize, mut s: u64| -> Vec<u8> {
            (0..len)
                .map(|_| {
                    s ^= s << 13;
                    s ^= s >> 7;
                    s ^= s << 17;
                    (s >> 24) as u8
                })
                .collect()
        };
        let seg = PARALLEL_SEGMENT;
        let mut mixed = noise(5 * seg + 12_345, 7);
        mixed[seg / 2..2 * seg + 77].fill(0);
        for (i, b) in mixed[3 * seg..4 * seg].iter_mut().enumerate() {
            *b = b"a line that repeats\n"[i % 20];
        }
        let inputs = [
            mixed,
            vec![0u8; 4 * seg + 1],
            noise(3 * seg, 3),
            noise(3 * seg - 1, 3),
            noise(6 * seg + 1, 11),
        ];
        for (min, avg, max, norm, level) in [
            (4, 16, 64, NORM_TIGHT, fastcdc::v2020::Normalization::Level3),
            (
                16,
                64,
                256,
                NORM_DEFAULT,
                fastcdc::v2020::Normalization::Level1,
            ),
            (
                64,
                256,
                1024,
                NORM_DEFAULT,
                fastcdc::v2020::Normalization::Level1,
            ),
        ] {
            let (min, avg, max) = (min << 10, avg << 10, max << 10);
            for data in &inputs {
                let serial: Vec<Range<usize>> =
                    fastcdc::v2020::FastCDC::with_level(data, min, avg, max, level)
                        .map(|c| c.offset..c.offset + c.length)
                        .collect();
                let got = split(
                    data,
                    ChunkMode::Cdc {
                        min,
                        avg,
                        max,
                        norm,
                    },
                );
                assert_eq!(got, serial, "avg {avg}, {} bytes", data.len());
            }
        }
    }

    /// Compatibility pin: `norm: NORM_DEFAULT` must keep producing the exact
    /// boundaries `FastCDC::new` produced before the field existed — every
    /// published version stream depends on them.
    #[test]
    fn norm_default_matches_pre_field_boundaries() {
        let mut data = vec![0u8; 4 * 1024 * 1024];
        let mut state = 0xfeedfaceu32;
        for b in data.iter_mut() {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            *b = (state >> 24) as u8;
        }
        let via_mode = split(&data, ChunkMode::asset_default());
        let direct: Vec<Range<usize>> =
            fastcdc::v2020::FastCDC::new(&data, 16 * 1024, 64 * 1024, 256 * 1024)
                .map(|c| c.offset..c.offset + c.length)
                .collect();
        assert_eq!(via_mode, direct);
    }

    /// Golden boundaries, recorded with fastcdc 3.2.1 (the version every
    /// stream before CAVS 1.9 was published with). Unlike the test above,
    /// this one does not ask the library what the right answer is, so a
    /// fastcdc upgrade that moved a single cut point fails here. Never update
    /// these numbers to make an upgrade pass: a moved boundary means existing
    /// stores stop deduplicating against new versions.
    #[test]
    fn cdc_profiles_keep_their_published_boundaries() {
        let mut data = vec![0u8; 4 * 1024 * 1024];
        let mut state = 0xfeedfaceu32;
        for b in data.iter_mut() {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            *b = (state >> 24) as u8;
        }
        let ends = |min: usize, avg: usize, max: usize, norm: u8| -> Vec<usize> {
            let mode = ChunkMode::Cdc {
                min: min * 1024,
                avg: avg * 1024,
                max: max * 1024,
                norm,
            };
            split(&data, mode).iter().map(|r| r.end).collect()
        };
        let digest = |ends: &[usize]| {
            let mut h = 0xcbf29ce484222325u64;
            for e in ends {
                for b in (*e as u64).to_le_bytes() {
                    h ^= b as u64;
                    h = h.wrapping_mul(0x100000001b3);
                }
            }
            h
        };

        // The default profile (fastcdc-64k), cut point by cut point.
        let expected_default: [usize; 54] = [
            82244, 148655, 271234, 413611, 482696, 525626, 678540, 801770, 868523, 936963, 1028740,
            1126299, 1215155, 1291130, 1384294, 1435380, 1564441, 1599733, 1821135, 1854410,
            1920574, 1948800, 2044324, 2127955, 2194700, 2311717, 2435844, 2514867, 2532402,
            2561400, 2648004, 2723683, 2801810, 2829275, 2919839, 3037413, 3133386, 3208886,
            3291634, 3371084, 3431473, 3478444, 3536572, 3572536, 3615340, 3671683, 3742716,
            3774018, 3871243, 3927162, 3967395, 4092475, 4179524, 4194304,
        ];
        assert_eq!(ends(16, 64, 256, NORM_DEFAULT), expected_default);

        // Every other published CDC profile, as (count, FNV-1a of the ends).
        let profiles: [(&str, usize, usize, usize, u8, usize, u64); 6] = [
            (
                "fastcdc-16k",
                4,
                16,
                64,
                NORM_TIGHT,
                238,
                0x7ed464eea04bf501,
            ),
            (
                "fastcdc-32k",
                8,
                32,
                128,
                NORM_TIGHT,
                122,
                0x5838889595c958df,
            ),
            (
                "fastcdc-128k",
                32,
                128,
                512,
                NORM_DEFAULT,
                28,
                0x945bd395c9247e86,
            ),
            (
                "fastcdc-256k",
                64,
                256,
                1024,
                NORM_DEFAULT,
                15,
                0xe5ea4f46728e7555,
            ),
            (
                "fastcdc-64k-n3",
                16,
                64,
                256,
                NORM_TIGHT,
                60,
                0x23493f18faf8c448,
            ),
            (
                "fastcdc-128k-n3",
                32,
                128,
                512,
                NORM_TIGHT,
                30,
                0x13cad6d1bd04e3ef,
            ),
        ];
        for (name, min, avg, max, norm, count, fnv) in profiles {
            let got = ends(min, avg, max, norm);
            assert_eq!((got.len(), digest(&got)), (count, fnv), "{name} moved");
        }
    }

    #[test]
    fn norm_tight_covers_input_and_narrows_sizes() {
        let mut data = vec![0u8; 8 * 1024 * 1024];
        let mut state = 0xabad1deau32;
        for b in data.iter_mut() {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            *b = (state >> 24) as u8;
        }
        let loose = ChunkMode::Cdc {
            min: 4096,
            avg: 16384,
            max: 65536,
            norm: NORM_DEFAULT,
        };
        let tight = ChunkMode::Cdc {
            min: 4096,
            avg: 16384,
            max: 65536,
            norm: NORM_TIGHT,
        };
        let a = split(&data, loose);
        let b = split(&data, tight);
        assert_covers(data.len(), &a);
        assert_covers(data.len(), &b);
        // Tighter normalization concentrates sizes around avg: the spread
        // between the 10th and 90th percentile must shrink.
        let spread = |ranges: &[Range<usize>]| {
            let mut sizes: Vec<usize> = ranges.iter().map(|r| r.len()).collect();
            sizes.sort_unstable();
            sizes[sizes.len() * 9 / 10] - sizes[sizes.len() / 10]
        };
        assert!(
            spread(&b) < spread(&a),
            "tight spread {} !< loose spread {}",
            spread(&b),
            spread(&a)
        );
    }

    // Cheap stand-in hash for tests (avoids a dev-dependency cycle).
    fn cavs_hash_like(data: &[u8]) -> u64 {
        let mut h = 0xcbf29ce484222325u64;
        for &b in data {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        h
    }
}
