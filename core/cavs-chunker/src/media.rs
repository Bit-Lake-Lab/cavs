//! Cut points for video and audio containers.
//!
//! Content-defined chunking sees a container as bytes. In an interleaved file
//! a few hundred bytes of audio sit between every two video frames, so
//! replacing the soundtrack changes something in nearly every chunk although
//! not one byte of video changed. This module reads just enough of the
//! container to know where each sample starts and which track it belongs to,
//! and cuts there: a chunk holds samples of one track, so an edit to one track
//! leaves the other's chunks alone.
//!
//! Only cut points come out of it. The file is still the concatenation of its
//! chunks, every client rebuilds it the same way, and a container that is
//! damaged, or lies about its sizes, costs deduplication and never data:
//! what the index does not cover is cut by content.
//!
//! Read: MP4 and MOV (`moov` sample tables and `moof` fragments), Matroska and
//! WebM (clusters, with known and unknown sizes).

use crate::{split, ChunkMode, NORM_DEFAULT};
use std::ops::Range;

/// A track's samples are grouped until a chunk holds this much.
const GROUP: usize = 16 * 1024;
/// Neighbouring pieces all smaller than this share a chunk whatever their
/// track: below it a chunk's own bookkeeping costs more than it can save.
const SMALL: usize = 1024;
/// A piece longer than this is cut by content inside.
const LARGE: usize = 256 * 1024;
/// Samples read from one container at most, and no more than one for every four
/// bytes of it. A legitimate file has one per frame; a crafted index can point
/// at the same bytes over and over, and this bounds the list it makes.
const MAX_SAMPLES: usize = 32 << 20;

fn sample_limit(d: &[u8]) -> usize {
    (d.len() / 4).min(MAX_SAMPLES)
}
const MAX_DEPTH: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Sample {
    start: usize,
    end: usize,
    track: u32,
    sync: bool,
}

/// Bytes of the file, and the track and group they belong to, if any.
type Piece = (Range<usize>, Option<(u32, u32)>);

/// Whether `data` starts like a container [`split_media`] can read.
pub fn is_media(data: &[u8]) -> bool {
    is_mp4(data) || data.starts_with(&EBML_MAGIC) || data.starts_with(&JPEG_MAGIC)
}

const JPEG_MAGIC: [u8; 3] = [0xff, 0xd8, 0xff];
/// A larger image is chunked by content.
const MAX_IMAGE: usize = 64 << 20;

/// A JPEG as its metadata and its image. Cutting inside the image would find
/// nothing to share, since an edit codes all of it again, and a store can
/// recompress it only whole; an edit to the metadata leaves it alone.
fn split_jpeg(d: &[u8]) -> Option<Vec<Range<usize>>> {
    let mut at = 2;
    // Application segments and comments.
    while let Some([0xff, 0xe0..=0xef | 0xfe, hi, lo]) = d.get(at..at + 4) {
        at += 2 + u16::from_be_bytes([*hi, *lo]) as usize;
    }
    if at >= d.len() || d.len() - at > MAX_IMAGE {
        return None;
    }
    let head = if at < SMALL { 0 } else { at };
    Some(
        [0..head, head..d.len()]
            .into_iter()
            .filter(|r| !r.is_empty())
            .collect(),
    )
}

fn is_mp4(data: &[u8]) -> bool {
    data.get(4..8)
        .is_some_and(|t| matches!(t, b"ftyp" | b"styp" | b"moov" | b"moof"))
}

/// Cut a video or audio container at its samples, and a JPEG between its
/// metadata and its image. `None` when `data` is not a
/// file this module reads, or its index leads to no samples: the caller
/// then chunks it like anything else.
///
/// Ranges are contiguous, non-overlapping and cover the whole input.
pub fn split_media(data: &[u8]) -> Option<Vec<Range<usize>>> {
    let mut samples = if is_mp4(data) {
        mp4_samples(data)
    } else if data.starts_with(&EBML_MAGIC) {
        matroska_samples(data)
    } else if data.starts_with(&JPEG_MAGIC) {
        return split_jpeg(data);
    } else {
        return None;
    };
    samples.retain(|s| s.start < s.end && s.end <= data.len());
    samples.sort_unstable_by_key(|s| (s.start, s.end));
    // Two samples over the same bytes: keep the first.
    let mut covered = 0;
    samples.retain(|s| {
        let keep = s.start >= covered;
        if keep {
            covered = s.end;
        }
        keep
    });
    if samples.is_empty() {
        return None;
    }
    Some(plan(data, &samples))
}

/// Group each track's samples, join what is adjacent in the file and in one
/// group, then settle the pieces that came out too small or too large.
fn plan(data: &[u8], samples: &[Sample]) -> Vec<Range<usize>> {
    #[derive(Default)]
    struct Track {
        all_sync: bool,
        group: u32,
        bytes: usize,
    }
    let mut tracks: std::collections::HashMap<u32, Track> = std::collections::HashMap::new();
    for s in samples {
        let t = tracks.entry(s.track).or_insert(Track {
            all_sync: true,
            ..Track::default()
        });
        t.all_sync &= s.sync;
    }

    // Which group a sample joins depends on its own track alone, so it is the
    // same however the tracks are interleaved. In a track with key frames a
    // group never crosses one, which is where a cut or a join resynchronises;
    // in one without (audio), a sample's own bytes decide.
    let mut pieces: Vec<Piece> = Vec::with_capacity(samples.len());
    let mut pos = 0;
    for s in samples {
        if s.start > pos {
            pieces.push((pos..s.start, None));
        }
        pos = s.end;
        let t = tracks.get_mut(&s.track).expect("every track was entered");
        if !t.all_sync && s.sync && t.bytes > 0 {
            t.group = t.group.wrapping_add(1);
            t.bytes = 0;
        }
        let key = (s.track, t.group);
        t.bytes += s.end - s.start;
        if t.bytes >= GROUP || (t.all_sync && ends_group(&data[s.start..s.end])) {
            t.group = t.group.wrapping_add(1);
            t.bytes = 0;
        }
        match pieces.last_mut() {
            Some((r, Some(k))) if *k == key && r.end == s.start => r.end = s.end,
            _ => pieces.push((s.start..s.end, Some(key))),
        }
    }
    if pos < data.len() {
        pieces.push((pos..data.len(), None));
    }

    let mut out: Vec<Range<usize>> = Vec::with_capacity(pieces.len());
    let mut small_run = false;
    for (r, _) in pieces {
        if r.len() > LARGE {
            let inner = ChunkMode::Cdc {
                min: 16 * 1024,
                avg: 64 * 1024,
                max: 256 * 1024,
                norm: NORM_DEFAULT,
            };
            out.extend(
                split(&data[r.clone()], inner)
                    .into_iter()
                    .map(|c| r.start + c.start..r.start + c.end),
            );
            small_run = false;
            continue;
        }
        let small = r.len() < SMALL;
        match out.last_mut() {
            Some(last) if small && small_run && last.len() < GROUP => last.end = r.end,
            _ => out.push(r),
        }
        small_run = small;
    }
    out
}

/// Whether an audio sample closes its group: about one in 64 does, chosen by
/// the sample's bytes so that both sides of an edit choose the same ones.
fn ends_group(sample: &[u8]) -> bool {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in sample.iter().take(64) {
        h = (h ^ b as u64).wrapping_mul(0x0100_0000_01b3);
    }
    (h >> 32) & 63 == 0
}

// ---------------------------------------------------------------- MP4 / MOV

fn be32(d: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        d.get(at..at.checked_add(4)?)?.try_into().ok()?,
    ))
}

fn be64(d: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_be_bytes(
        d.get(at..at.checked_add(8)?)?.try_into().ok()?,
    ))
}

/// The boxes in `within`: type, whole range, body range. Stops at the first
/// one that does not fit.
fn boxes(
    d: &[u8],
    within: Range<usize>,
) -> impl Iterator<Item = ([u8; 4], usize, Range<usize>)> + '_ {
    let mut at = within.start;
    std::iter::from_fn(move || {
        if at.checked_add(8)? > within.end {
            return None;
        }
        let kind: [u8; 4] = d.get(at + 4..at + 8)?.try_into().ok()?;
        let (header, size) = match be32(d, at)? {
            0 => (8, within.end - at),
            1 => (16, usize::try_from(be64(d, at + 8)?).ok()?),
            n => (8, n as usize),
        };
        let end = at.checked_add(size)?;
        if size < header || end > within.end {
            return None;
        }
        let start = at;
        at = end;
        Some((kind, start, start + header..end))
    })
}

fn child(d: &[u8], within: &Range<usize>, kind: &[u8; 4]) -> Option<Range<usize>> {
    boxes(d, within.clone())
        .find(|(k, _, _)| k == kind)
        .map(|(_, _, body)| body)
}

fn mp4_samples(d: &[u8]) -> Vec<Sample> {
    let mut out = Vec::new();
    // Per track: default sample size and flags, for fragments.
    let mut defaults: std::collections::HashMap<u32, (u32, u32)> = std::collections::HashMap::new();
    let top: Vec<_> = boxes(d, 0..d.len())
        .filter(|(k, _, _)| k == b"moov" || k == b"moof")
        .collect();
    for (_, _, moov) in top.iter().filter(|(k, _, _)| k == b"moov") {
        for (kind, _, body) in boxes(d, moov.clone()) {
            match &kind {
                b"trak" => {
                    trak_samples(d, &body, &mut out);
                }
                b"mvex" => {
                    for (_, _, trex) in boxes(d, body).filter(|(k, _, _)| k == b"trex") {
                        let at = trex.start;
                        if let (Some(id), Some(size), Some(flags)) =
                            (be32(d, at + 4), be32(d, at + 16), be32(d, at + 20))
                        {
                            defaults.insert(id, (size, flags));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    for (_, start, moof) in top.iter().filter(|(k, _, _)| k == b"moof") {
        let mut next = *start;
        for (_, _, traf) in boxes(d, moof.clone()).filter(|(k, _, _)| k == b"traf") {
            if traf_samples(d, *start, &traf, &defaults, &mut next, &mut out).is_none() {
                break;
            }
        }
    }
    out
}

/// A track's samples from its sample tables.
fn trak_samples(d: &[u8], trak: &Range<usize>, out: &mut Vec<Sample>) -> Option<()> {
    let track = trak.start as u32;
    let mdia = child(d, trak, b"mdia")?;
    let minf = child(d, &mdia, b"minf")?;
    let stbl = child(d, &minf, b"stbl")?;
    let stsc = child(d, &stbl, b"stsc")?;
    let (offsets, wide) = match child(d, &stbl, b"stco") {
        Some(b) => (b, false),
        None => (child(d, &stbl, b"co64")?, true),
    };
    // Every table is a slice of the file: a count is only believed as far as
    // its entries are really there.
    let stsz = child(d, &stbl, b"stsz")?;
    let fixed = be32(d, stsz.start + 4)? as usize;
    let count = be32(d, stsz.start + 8)? as usize;
    let sizes = d.get(stsz.start + 12..stsz.end)?;
    let count = if fixed == 0 {
        count.min(sizes.len() / 4)
    } else {
        count
    };
    let sync: Option<Vec<u32>> = child(d, &stbl, b"stss").and_then(|b| {
        let n = be32(d, b.start + 4)? as usize;
        let table = d.get(b.start + 8..b.end)?;
        Some(
            table
                .as_chunks::<4>()
                .0
                .iter()
                .take(n)
                .map(|c| u32::from_be_bytes(*c))
                .collect(),
        )
    });
    let mut next_sync = sync.as_ref().map(|s| s.iter().copied().peekable());

    let runs = d.get(stsc.start + 8..stsc.end)?;
    let runs = &runs[..runs
        .len()
        .min((be32(d, stsc.start + 4)? as usize).saturating_mul(12))];
    let width = if wide { 8 } else { 4 };
    let n_chunks = (be32(d, offsets.start + 4)? as usize)
        .min(d.get(offsets.start + 8..offsets.end)?.len() / width);

    let mut run = 0;
    let mut sample = 0usize;
    for chunk in 0..n_chunks {
        while be32(runs, (run + 1) * 12).is_some_and(|first| first as usize <= chunk + 1) {
            run += 1;
        }
        let per_chunk = be32(runs, run * 12 + 4)? as usize;
        let at = offsets.start + 8 + chunk * width;
        let mut pos = if wide {
            usize::try_from(be64(d, at)?).ok()?
        } else {
            be32(d, at)? as usize
        };
        for _ in 0..per_chunk {
            if sample >= count || out.len() >= sample_limit(d) || pos >= d.len() {
                break;
            }
            let size = if fixed != 0 {
                fixed
            } else {
                be32(sizes, sample * 4)? as usize
            };
            sample += 1;
            let is_sync = match &mut next_sync {
                None => true,
                Some(it) => {
                    while it.peek().is_some_and(|&s| (s as usize) < sample) {
                        it.next();
                    }
                    it.peek().is_some_and(|&s| s as usize == sample)
                }
            };
            let end = pos.checked_add(size)?;
            out.push(Sample {
                start: pos,
                end,
                track,
                sync: is_sync,
            });
            pos = end;
        }
    }
    Some(())
}

/// A fragment's samples from its `tfhd` and `trun`s. `next` is where data with
/// no offset of its own continues.
fn traf_samples(
    d: &[u8],
    moof: usize,
    traf: &Range<usize>,
    defaults: &std::collections::HashMap<u32, (u32, u32)>,
    next: &mut usize,
    out: &mut Vec<Sample>,
) -> Option<()> {
    let tfhd = child(d, traf, b"tfhd")?;
    let flags = be32(d, tfhd.start)? & 0xff_ffff;
    let track = be32(d, tfhd.start + 4)?;
    let mut at = tfhd.start + 8;
    let (mut size, mut sflags) = defaults.get(&track).copied().unwrap_or((0, 0));
    let mut base = moof;
    if flags & 0x1 != 0 {
        base = usize::try_from(be64(d, at)?).ok()?;
        at += 8;
    }
    at += if flags & 0x2 != 0 { 4 } else { 0 };
    at += if flags & 0x8 != 0 { 4 } else { 0 };
    if flags & 0x10 != 0 {
        size = be32(d, at)?;
        at += 4;
    }
    if flags & 0x20 != 0 {
        sflags = be32(d, at)?;
    }
    for (_, _, trun) in boxes(d, traf.clone()).filter(|(k, _, _)| k == b"trun") {
        let flags = be32(d, trun.start)? & 0xff_ffff;
        let count = be32(d, trun.start + 4)?;
        let mut at = trun.start + 8;
        let mut pos = *next;
        if flags & 0x1 != 0 {
            pos = base.checked_add_signed(be32(d, at)? as i32 as isize)?;
            at += 4;
        }
        let mut first = None;
        if flags & 0x4 != 0 {
            first = Some(be32(d, at)?);
            at += 4;
        }
        for i in 0..count {
            if out.len() >= sample_limit(d) || pos >= d.len() {
                break;
            }
            let mut field = |bit: u32| -> Option<Option<u32>> {
                if flags & bit == 0 {
                    return Some(None);
                }
                if at + 4 > trun.end {
                    return None;
                }
                let v = be32(d, at)?;
                at += 4;
                Some(Some(v))
            };
            field(0x100)?;
            let len = field(0x200)?.unwrap_or(size) as usize;
            let own = field(0x400)?;
            field(0x800)?;
            let f = match (i, first) {
                (0, Some(f)) => f,
                _ => own.unwrap_or(sflags),
            };
            if len == 0 && flags & 0x700 == 0 {
                break;
            }
            let end = pos.checked_add(len)?;
            out.push(Sample {
                start: pos,
                end,
                track,
                sync: f & 0x1_0000 == 0,
            });
            pos = end;
        }
        *next = pos;
    }
    Some(())
}

// ---------------------------------------------------------- Matroska / WebM

const EBML_MAGIC: [u8; 4] = [0x1A, 0x45, 0xDF, 0xA3];
const SEGMENT: u32 = 0x1853_8067;
const CLUSTER: u32 = 0x1F43_B675;
const BLOCK_GROUP: u32 = 0xA0;
const BLOCK: u32 = 0xA1;
const SIMPLE_BLOCK: u32 = 0xA3;
const REFERENCE_BLOCK: u32 = 0xFB;

/// An EBML variable-length integer at `at`: value and width. An all-ones
/// value ("unknown size") is `u64::MAX`.
fn vint(d: &[u8], at: usize, keep_marker: bool) -> Option<(u64, usize)> {
    let first = *d.get(at)?;
    let width = first.leading_zeros() as usize + 1;
    if width > 8 {
        return None;
    }
    let bytes = d.get(at..at + width)?;
    let mut v = if keep_marker {
        first as u64
    } else {
        first as u64 & ((1u64 << (8 - width)) - 1)
    };
    for &b in &bytes[1..] {
        v = (v << 8) | b as u64;
    }
    if !keep_marker && v == (1u64 << (7 * width)) - 1 {
        v = u64::MAX;
    }
    Some((v, width))
}

fn matroska_samples(d: &[u8]) -> Vec<Sample> {
    let mut out = Vec::new();
    matroska_walk(d, 0..d.len(), 0, &mut out);
    out
}

/// Walk the elements of `within`, going into segments and clusters. An element
/// of unknown size is entered in place: its children follow it, and whatever
/// comes after them is read by the same loop.
fn matroska_walk(
    d: &[u8],
    within: Range<usize>,
    depth: usize,
    out: &mut Vec<Sample>,
) -> Option<()> {
    let mut at = within.start;
    while at < within.end && out.len() < sample_limit(d) {
        let (id, id_len) = vint(d, at, true)?;
        let (size, size_len) = vint(d, at + id_len, false)?;
        let body = at + id_len + size_len;
        let id = u32::try_from(id).ok()?;
        if size == u64::MAX {
            if id != SEGMENT && id != CLUSTER {
                return None;
            }
            at = body;
            continue;
        }
        let end = body
            .checked_add(usize::try_from(size).ok()?)?
            .min(within.end);
        match id {
            SEGMENT | CLUSTER if depth < MAX_DEPTH => {
                matroska_walk(d, body..end, depth + 1, out);
            }
            SIMPLE_BLOCK => {
                block(d, body..end, None, out);
            }
            BLOCK_GROUP => {
                let mut found = None;
                let mut sync = true;
                let mut p = body;
                while p < end {
                    let (id, a) = vint(d, p, true)?;
                    let (size, b) = vint(d, p + a, false)?;
                    let start = p + a + b;
                    let stop = start.checked_add(usize::try_from(size).ok()?)?.min(end);
                    match u32::try_from(id).ok()? {
                        BLOCK => found = Some(start..stop),
                        REFERENCE_BLOCK => sync = false,
                        _ => {}
                    }
                    p = stop.max(start);
                }
                if let Some(b) = found {
                    block(d, b, Some(sync), out);
                }
            }
            _ => {}
        }
        at = end.max(body);
    }
    Some(())
}

/// One block: track number, a 2-byte timecode and a flags byte, then frames.
fn block(d: &[u8], body: Range<usize>, sync: Option<bool>, out: &mut Vec<Sample>) -> Option<()> {
    let (track, n) = vint(d, body.start, false)?;
    let flags = *d.get(body.start + n + 2)?;
    let start = body.start + n + 3;
    if start < body.end {
        out.push(Sample {
            start,
            end: body.end,
            track: track as u32,
            sync: sync.unwrap_or(flags & 0x80 != 0),
        });
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn noise(len: usize, seed: u64) -> Vec<u8> {
        let mut s = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        (0..len)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 7;
                s ^= s << 17;
                (s >> 24) as u8
            })
            .collect()
    }

    /// 120 video frames, a key frame every 30, and one audio frame each.
    fn video() -> Vec<Vec<u8>> {
        (0..120)
            .map(|i| {
                noise(
                    if i % 30 == 0 { 90_000 } else { 6_000 + i * 37 },
                    i as u64 + 1,
                )
            })
            .collect()
    }
    fn audio(seed: u64) -> Vec<Vec<u8>> {
        (0..120)
            .map(|i| noise(380 + i % 17, seed + i as u64))
            .collect()
    }

    fn mp4_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut b = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        b.extend_from_slice(kind);
        b.extend_from_slice(body);
        b
    }
    fn table(version_flags: u32, fields: &[u32]) -> Vec<u8> {
        let mut b = version_flags.to_be_bytes().to_vec();
        fields
            .iter()
            .for_each(|f| b.extend_from_slice(&f.to_be_bytes()));
        b
    }

    /// An MP4 with `mdat` first, one sample a chunk, video and audio taking
    /// turns: the layout that defeats content-defined chunking.
    fn mp4(video: &[Vec<u8>], audio: &[Vec<u8>]) -> Vec<u8> {
        let mut file = mp4_box(b"ftyp", b"isom\0\0\0\0isom");
        let mut mdat = Vec::new();
        let base = file.len() + 8;
        let (mut vo, mut ao) = (Vec::new(), Vec::new());
        for (v, a) in video.iter().zip(audio) {
            vo.push((base + mdat.len()) as u32);
            mdat.extend_from_slice(v);
            ao.push((base + mdat.len()) as u32);
            mdat.extend_from_slice(a);
        }
        file.extend(mp4_box(b"mdat", &mdat));
        let trak = |samples: &[Vec<u8>], offsets: &[u32], sync: Option<Vec<u32>>| {
            let n = samples.len() as u32;
            let mut stsz = vec![0, n];
            stsz.extend(samples.iter().map(|s| s.len() as u32));
            let mut stco = vec![n];
            stco.extend_from_slice(offsets);
            let mut stbl = mp4_box(b"stsz", &table(0, &stsz));
            stbl.extend(mp4_box(b"stsc", &table(0, &[1, 1, 1, 1])));
            stbl.extend(mp4_box(b"stco", &table(0, &stco)));
            if let Some(s) = sync {
                let mut stss = vec![s.len() as u32];
                stss.extend(s);
                stbl.extend(mp4_box(b"stss", &table(0, &stss)));
            }
            mp4_box(
                b"trak",
                &mp4_box(b"mdia", &mp4_box(b"minf", &mp4_box(b"stbl", &stbl))),
            )
        };
        let mut moov = trak(video, &vo, Some(vec![1, 31, 61, 91]));
        moov.extend(trak(audio, &ao, None));
        file.extend(mp4_box(b"moov", &moov));
        file
    }

    /// The same samples as fragments, one a key frame, a run a track.
    fn fragmented(video: &[Vec<u8>], audio: &[Vec<u8>]) -> Vec<u8> {
        let mut file = mp4_box(b"ftyp", b"isom\0\0\0\0isom");
        for (v, a) in video.chunks(30).zip(audio.chunks(30)) {
            let run = |id: u32, samples: &[Vec<u8>], offset: u32, first: u32, rest: u32| {
                let mut t = vec![samples.len() as u32, offset, first];
                t.extend(samples.iter().map(|s| s.len() as u32));
                let mut traf = mp4_box(b"tfhd", &table(0x2_0020, &[id, rest]));
                traf.extend(mp4_box(b"trun", &table(0x205, &t)));
                mp4_box(b"traf", &traf)
            };
            let vlen: usize = v.iter().map(Vec::len).sum();
            let build = |at: u32| {
                let mut m = run(1, v, at, 0, 0x1_0000);
                m.extend(run(2, a, at + vlen as u32, 0, 0));
                mp4_box(b"moof", &m)
            };
            let moof = build(build(0).len() as u32 + 8);
            file.extend(moof);
            file.extend(mp4_box(b"mdat", &[v.concat(), a.concat()].concat()));
        }
        file
    }

    fn ebml(id: &[u8], body: &[u8], unknown: bool) -> Vec<u8> {
        let mut b = id.to_vec();
        if unknown {
            b.push(0xFF);
        } else {
            // Marks a 5-byte integer: this byte and four of value.
            b.push(0x08);
            b.extend_from_slice(&(body.len() as u32).to_be_bytes());
        }
        b.extend_from_slice(body);
        b
    }
    fn matroska(video: &[Vec<u8>], audio: &[Vec<u8>], unknown: bool) -> Vec<u8> {
        let mut clusters = Vec::new();
        for (c, (v, a)) in video.chunks(30).zip(audio.chunks(30)).enumerate() {
            let mut body = ebml(&[0xE7], &(c as u32).to_be_bytes(), false);
            for (i, (v, a)) in v.iter().zip(a).enumerate() {
                let head = |track: u8, key: bool| {
                    [
                        vec![0x80 | track],
                        (i as u16).to_be_bytes().to_vec(),
                        vec![if key { 0x80 } else { 0 }],
                    ]
                    .concat()
                };
                if i % 2 == 0 {
                    body.extend(ebml(&[0xA3], &[head(1, i == 0), v.clone()].concat(), false));
                } else {
                    let mut g = ebml(&[0xA1], &[head(1, false), v.clone()].concat(), false);
                    g.extend(ebml(&[0xFB], &[0xFF], false));
                    body.extend(ebml(&[0xA0], &g, false));
                }
                body.extend(ebml(&[0xA3], &[head(2, true), a.clone()].concat(), false));
            }
            clusters.extend(ebml(&[0x1F, 0x43, 0xB6, 0x75], &body, unknown));
        }
        let mut file = ebml(&EBML_MAGIC, b"webm", false);
        file.extend(ebml(&[0x18, 0x53, 0x80, 0x67], &clusters, unknown));
        file
    }

    fn covers(data: &[u8], ranges: &[Range<usize>]) {
        let mut at = 0;
        for r in ranges {
            assert_eq!(r.start, at);
            assert!(r.end > r.start);
            at = r.end;
        }
        assert_eq!(at, data.len());
    }

    /// Share of `new` that `old` has no chunk for.
    fn fresh(old: &[u8], new: &[u8], cut: impl Fn(&[u8]) -> Vec<Range<usize>>) -> f64 {
        let have: HashSet<&[u8]> = cut(old).into_iter().map(|r| &old[r]).collect();
        let bytes: usize = cut(new)
            .into_iter()
            .filter(|r| !have.contains(&new[r.clone()]))
            .map(|r| r.len())
            .sum();
        bytes as f64 / new.len() as f64
    }
    fn media(d: &[u8]) -> Vec<Range<usize>> {
        let ranges = split_media(d).expect("a container");
        covers(d, &ranges);
        ranges
    }

    #[test]
    fn a_jpeg_is_cut_between_its_metadata_and_its_image() {
        let jpeg = |meta: usize, tail: usize| {
            let mut d = vec![0xff, 0xd8, 0xff, 0xe1];
            d.extend_from_slice(&((meta + 2) as u16).to_be_bytes());
            d.resize(d.len() + meta, 7);
            let at = d.len();
            d.extend_from_slice(&[0xff, 0xdb]);
            d.resize(d.len() + tail, 9);
            (d, at)
        };
        let (a, cut) = jpeg(5000, 300_000);
        assert_eq!(split_media(&a), Some(vec![0..cut, cut..a.len()]));
        let (b, cut_b) = jpeg(9000, 300_000);
        assert_eq!(a[cut..], b[split_media(&b).unwrap()[1].clone()]);
        assert_eq!(cut_b, split_media(&b).unwrap()[1].start);
        let (small, _) = jpeg(20, 4000);
        assert_eq!(split_media(&small).unwrap().len(), 1);
        for cut in 3..200 {
            split_media(&a[..cut]);
        }
        assert_eq!(split_media(&[0xff, 0xd8, 0xff]).map_or(0, |r| r.len()), 1);
    }

    #[test]
    fn another_soundtrack_leaves_the_video_chunks_alone() {
        type Build = fn(&[Vec<u8>], &[Vec<u8>]) -> Vec<u8>;
        let layouts: [(&str, Build); 4] = [
            ("mp4", mp4),
            ("fragmented", fragmented),
            ("matroska", |v, a| matroska(v, a, false)),
            ("live webm", |v, a| matroska(v, a, true)),
        ];
        for (name, build) in layouts {
            let (old, new) = (build(&video(), &audio(1000)), build(&video(), &audio(5000)));
            let got = fresh(&old, &new, media);
            // The audio is 3.8% of the file.
            assert!(got < 0.06, "{name}: {got}");
        }
        let (old, new) = (mp4(&video(), &audio(1000)), mp4(&video(), &audio(5000)));
        let by_content = fresh(&old, &new, |d| split(d, ChunkMode::asset_default()));
        assert!(by_content > 0.5, "content-defined: {by_content}");
    }

    #[test]
    fn a_cut_at_a_key_frame_keeps_what_follows() {
        let (v, a) = (video(), audio(1000));
        let got = fresh(&mp4(&v, &a), &mp4(&v[30..], &a[30..]), media);
        assert!(got < 0.03, "{got}");
    }

    #[test]
    fn what_is_not_a_container_is_cut_by_content() {
        let data = noise(1 << 20, 9);
        assert!(split_media(&data).is_none());
        assert_eq!(
            split(&data, ChunkMode::Media),
            split(&data, ChunkMode::asset_default())
        );
        // The right first bytes and nothing behind them.
        assert!(split_media(&mp4_box(b"ftyp", b"isom")).is_none());
        assert!(split_media(&EBML_MAGIC).is_none());
        assert!(split_media(b"").is_none());
    }

    #[test]
    fn a_damaged_index_costs_dedup_and_never_bytes() {
        let small = |f: &[Vec<u8>]| {
            f.iter()
                .take(40)
                .map(|s| s[..60].to_vec())
                .collect::<Vec<_>>()
        };
        let (v, a) = (small(&video()), small(&audio(1)));
        let files = [
            mp4(&v, &a),
            fragmented(&v, &a),
            matroska(&v, &a, false),
            matroska(&v, &a, true),
        ];
        for file in files {
            for at in 0..file.len() {
                for value in [0x00, 0xFF, file[at] ^ 0x80, file[at].wrapping_add(1)] {
                    let mut bad = file.clone();
                    bad[at] = value;
                    if let Some(r) = split_media(&bad) {
                        covers(&bad, &r);
                    }
                }
                if let Some(r) = split_media(&file[..at]) {
                    covers(&file[..at], &r);
                }
            }
        }
    }
}
