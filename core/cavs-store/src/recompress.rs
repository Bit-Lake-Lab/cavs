//! Rewriting stored chunks in a smaller form, for content that is read less
//! often than it costs to keep.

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
    /// Measure, write nothing.
    pub dry_run: bool,
}

impl Default for RecompressOptions {
    fn default() -> Self {
        Self {
            zstd_level: 19,
            min_saving_pct: 3,
            jpeg: true,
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
    /// Stored bytes of the recompressed chunks, before and after.
    pub bytes_before: u64,
    pub bytes_after: u64,
    pub packs_rewritten: u64,
}

/// Stored bytes rewritten at a time: a group's new forms are held in memory
/// until its packs are written.
const GROUP_BYTES: u64 = 256 << 20;

/// A chunk's new stored bytes and flags.
type Form = (Vec<u8>, u32);

impl GlobalStore {
    /// Rewrite packed chunks in a smaller form where there is one: zstd and
    /// deltas at a higher level, JPEG images with Lepton. Chunks for which
    /// `keep` is true stay as they are, as do forms this crate does not write.
    ///
    /// Chunks keep their identity and are checked against it on the way. The
    /// old packs go to quarantine, as in [`Self::repack_run`]. Reading a
    /// chunk compressed at a higher zstd level costs the same; an image coded
    /// with Lepton is decoded at some 20 MB/s a core.
    pub fn recompress(
        &mut self,
        opts: &RecompressOptions,
        keep: &(dyn Fn(&ChunkHash) -> bool + Sync),
    ) -> Result<RecompressReport> {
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
        let mut report = RecompressReport::default();
        let mut packs = by_pack.into_iter().peekable();
        while packs.peek().is_some() {
            let (mut group, mut chunks, mut bytes) = (Vec::new(), Vec::new(), 0);
            while let Some((pack, (len, hashes))) =
                packs.next_if(|(_, (len, _))| bytes == 0 || bytes + len <= GROUP_BYTES)
            {
                bytes += len;
                group.push(pack);
                chunks.extend(hashes);
            }
            report.chunks_examined += chunks.len() as u64;
            let store = &*self;
            let better: HashMap<ChunkHash, Form> = chunks
                .par_iter()
                .map(|hash| Ok(store.smaller_form(hash, opts)?.map(|form| (*hash, form))))
                .collect::<Result<Vec<_>>>()?
                .into_iter()
                .flatten()
                .collect();
            for (hash, (stored, flags)) in &better {
                report.chunks_recompressed += 1;
                report.jpeg_chunks += (*flags == FLAG_JPEG) as u64;
                report.bytes_before += self.chunk_info(hash).map_or(0, |i| i.len_stored as u64);
                report.bytes_after += stored.len() as u64;
            }
            if opts.dry_run || better.is_empty() {
                continue;
            }
            let plan = RepackPlan {
                merge_groups: vec![group],
                ..RepackPlan::default()
            };
            let outcome = self.repack_run_with(&plan, false, &mut |hash, _, _, _| {
                Ok(better.get(hash).cloned())
            })?;
            report.packs_rewritten += outcome.packs_rewritten;
        }
        Ok(report)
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
        let most = stored.len() as u64 * (100 - opts.min_saving_pct.min(100) as u64);
        Ok((form.0.len() as u64 * 100 <= most).then_some(form))
    }
}
