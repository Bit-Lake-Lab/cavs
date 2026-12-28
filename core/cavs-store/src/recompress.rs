//! Rewriting stored chunks in a smaller form, for content that is read less
//! often than it costs to keep.

use crate::audio::{self, FLAG_AUDIO};
use crate::delta::{self, DeltaHeader, FLAG_BG4, FLAG_DELTA, FLAG_ZSTD};
use crate::jpeg::{self, FLAG_JPEG};
use crate::{GlobalStore, RepackPlan, Result, StoreError, StoreLayout};
use cavs_hash::ChunkHash;
use rayon::prelude::*;
use std::collections::{BTreeMap, HashMap};

/// How [`GlobalStore::recompress`] goes about it.
#[derive(Debug, Clone)]
pub struct RecompressOptions {
    /// The zstd level chunks and deltas are coded at again.
    pub zstd_level: i32,
    /// Keep a chunk's new form only when it is this much smaller, in percent.
    pub min_saving_pct: u32,
    /// Code JPEG images with Lepton.
    pub jpeg: bool,
    /// Code uncompressed audio with FLAC.
    pub audio: bool,
    /// Measure, write nothing.
    pub dry_run: bool,
}

impl Default for RecompressOptions {
    fn default() -> Self {
        Self {
            zstd_level: 19,
            min_saving_pct: 3,
            jpeg: true,
            audio: true,
            dry_run: false,
        }
    }
}

/// What a [`GlobalStore::recompress`] did, or would do.
#[derive(Debug, Clone, Copy, Default)]
pub struct RecompressReport {
    pub chunks_examined: u64,
    pub chunks_recompressed: u64,
    /// Of those, images now stored as Lepton streams.
    pub jpeg_chunks: u64,
    /// Of those, audio now stored as FLAC streams.
    pub audio_chunks: u64,
    /// Stored bytes of the recompressed chunks, before and after.
    pub bytes_before: u64,
    pub bytes_after: u64,
    pub packs_rewritten: u64,
    /// Chunks copied into the new packs, recompressed or not.
    pub chunks_moved: u64,
}

impl RecompressReport {
    /// Add another group's.
    pub fn add(&mut self, other: &RecompressReport) {
        self.chunks_examined += other.chunks_examined;
        self.chunks_recompressed += other.chunks_recompressed;
        self.jpeg_chunks += other.jpeg_chunks;
        self.audio_chunks += other.audio_chunks;
        self.bytes_before += other.bytes_before;
        self.bytes_after += other.bytes_after;
        self.packs_rewritten += other.packs_rewritten;
        self.chunks_moved += other.chunks_moved;
    }
}

/// Stored bytes rewritten at a time: a group's new forms are held in memory
/// until its packs are written.
const GROUP_BYTES: u64 = 256 << 20;

/// Packs whose chunks are recompressed together: see
/// [`GlobalStore::recompress_plan`].
#[derive(Debug, Clone, Default)]
pub struct RecompressGroup {
    packs: Vec<String>,
    chunks: Vec<ChunkHash>,
}

/// The smaller forms found for a group: see [`GlobalStore::recompress_group`].
#[derive(Debug, Default)]
pub struct Recompressed {
    packs: Vec<String>,
    forms: HashMap<ChunkHash, Form>,
    pub report: RecompressReport,
}

/// A chunk's new stored bytes and flags.
type Form = (Vec<u8>, u32);

impl GlobalStore {
    /// Rewrite packed chunks in a smaller form where there is one: zstd and
    /// deltas at a higher level, JPEG images with Lepton, uncompressed audio
    /// with FLAC. Chunks for which `keep` is true stay as they are, as do
    /// forms this crate does not write.
    ///
    /// Chunks keep their identity and are checked against it on the way. The
    /// old packs go to quarantine, as in [`Self::repack_run`]. Reading a
    /// chunk compressed at a higher zstd level costs the same; an image coded
    /// with Lepton is decoded at some 20 MB/s a core, and audio coded with
    /// FLAC some five times faster.
    ///
    /// A caller that shares the store with readers takes the three steps
    /// itself, and needs it exclusively only for the last:
    /// [`Self::recompress_plan`], [`Self::recompress_group`] and
    /// [`Self::recompress_apply`].
    pub fn recompress(
        &mut self,
        opts: &RecompressOptions,
        keep: &dyn Fn(&ChunkHash) -> bool,
    ) -> Result<RecompressReport> {
        let mut report = RecompressReport::default();
        for group in self.recompress_plan(keep)? {
            let mut found = self.recompress_group(&group, opts)?;
            if !opts.dry_run {
                self.recompress_apply(&mut found)?;
            }
            report.add(&found.report);
        }
        Ok(report)
    }

    /// The chunks a recompression looks at, some 256 MiB of packs at a time.
    pub fn recompress_plan(
        &self,
        keep: &dyn Fn(&ChunkHash) -> bool,
    ) -> Result<Vec<RecompressGroup>> {
        if self.layout() != StoreLayout::Packfiles {
            return Err(StoreError::NotExportable(
                "recompressing needs a packfile-layout store".into(),
            ));
        }
        let known = FLAG_ZSTD | FLAG_BG4 | FLAG_DELTA;
        let mut by_pack: BTreeMap<String, (u64, Vec<ChunkHash>)> = BTreeMap::new();
        self.for_each_chunk_info(|hash, info| {
            if let (Some(pack), true) = (info.pack, info.flags & !known == 0 && !keep(&hash)) {
                let entry = by_pack.entry(pack).or_default();
                entry.0 += info.len_stored as u64;
                entry.1.push(hash);
            }
        });
        let mut groups: Vec<RecompressGroup> = Vec::new();
        let mut filled = GROUP_BYTES;
        for (pack, (len, chunks)) in by_pack {
            if filled + len > GROUP_BYTES {
                groups.push(RecompressGroup::default());
                filled = 0;
            }
            filled += len;
            let group = groups.last_mut().expect("one was just made");
            group.packs.push(pack);
            group.chunks.extend(chunks);
        }
        Ok(groups)
    }

    /// Work out the group's smaller forms, on every core. Writes nothing.
    pub fn recompress_group(
        &self,
        group: &RecompressGroup,
        opts: &RecompressOptions,
    ) -> Result<Recompressed> {
        let forms: HashMap<ChunkHash, Form> = group
            .chunks
            .par_iter()
            .map(|hash| match self.smaller_form(hash, opts) {
                // On a base some other crate stored in a form of its own.
                Err(StoreError::UnknownForm(_)) => Ok(None),
                form => Ok(form?.map(|form| (*hash, form))),
            })
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .flatten()
            .collect();
        let mut report = RecompressReport {
            chunks_examined: group.chunks.len() as u64,
            ..RecompressReport::default()
        };
        for (hash, (stored, flags)) in &forms {
            report.chunks_recompressed += 1;
            report.jpeg_chunks += (*flags == FLAG_JPEG) as u64;
            report.audio_chunks += (*flags == FLAG_AUDIO) as u64;
            report.bytes_before += self.chunk_info(hash).map_or(0, |i| i.len_stored as u64);
            report.bytes_after += stored.len() as u64;
        }
        Ok(Recompressed {
            packs: group.packs.clone(),
            forms,
            report,
        })
    }

    /// Rewrite the group's packs with the forms found, if there are any.
    pub fn recompress_apply(&mut self, found: &mut Recompressed) -> Result<()> {
        if found.forms.is_empty() {
            return Ok(());
        }
        let plan = RepackPlan {
            merge_groups: vec![found.packs.clone()],
            ..RepackPlan::default()
        };
        let forms = std::mem::take(&mut found.forms);
        let outcome = self.repack_run_with(&plan, false, &mut |hash, _, _, _| {
            Ok(forms.get(hash).cloned())
        })?;
        found.report.packs_rewritten = outcome.packs_rewritten;
        found.report.chunks_moved = outcome.chunks_moved;
        Ok(())
    }

    fn smaller_form(&self, hash: &ChunkHash, opts: &RecompressOptions) -> Result<Option<Form>> {
        let raw = self.read_chunk_raw(hash)?;
        let (stored, flags, _) = self.read_chunk_stored(hash)?;
        let form: Form = if flags & FLAG_DELTA != 0 {
            let header = DeltaHeader::parse(&stored)?;
            let base = self.read_chunk_raw(&header.base)?;
            let again = delta::encode_delta(&raw, &base, header, opts.zstd_level)?;
            (again, flags)
        } else if let Some(image) = opts.jpeg.then(|| jpeg::encode(&raw)).flatten() {
            (image, FLAG_JPEG)
        } else if flags & FLAG_BG4 != 0 {
            // Grouping happens before this crate sees a chunk; what it holds
            // is a zstd frame over the grouped bytes.
            let grouped = match flags & FLAG_ZSTD {
                0 => stored.clone(),
                _ => zstd::bulk::decompress(&stored, raw.len())?,
            };
            (
                zstd::bulk::compress(&grouped, opts.zstd_level)?,
                flags | FLAG_ZSTD,
            )
        } else {
            (zstd::bulk::compress(&raw, opts.zstd_level)?, FLAG_ZSTD)
        };
        // Nothing marks a chunk as audio, so it is tried against the other form.
        let audio = (opts.audio && form.1 & (FLAG_DELTA | FLAG_JPEG) == 0)
            .then(|| audio::encode(&raw, form.0.len().min(stored.len())))
            .flatten();
        let form = audio.map_or(form, |stream| (stream, FLAG_AUDIO));
        let most = stored.len() as u64 * (100 - opts.min_saving_pct.min(100) as u64);
        Ok((form.0.len() as u64 * 100 <= most).then_some(form))
    }
}
