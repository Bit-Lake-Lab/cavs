//! Resemblance detection: which stored chunk a new one is most like, so it
//! can be stored as a delta against it.
//!
//! A chunk's super-features are three 64-bit sketches; two chunks that share
//! one are very likely to share most of their bytes (Odess: content-defined
//! sampling of a gear hash, twelve linear transforms, maxima grouped four by
//! four). The base is found by content, not by name or position, so an
//! insertion that shifts a whole archive or a file stored again under another
//! name still finds its previous form.
//!
//! The index is a hint and nothing more. It lives in `delta-index` at the
//! store's root as an append-only log of `(chunk, sf0, sf1, sf2)`, is read
//! once when the first write needs it, and is appended to without an fsync. A
//! lost tail costs some deltas not found; a chunk the store has since
//! collected is skipped when it is looked up; a missing or damaged file is an
//! empty index. Correctness never depends on it: a delta is decoded from its
//! header, and a base is kept alive by the assets that need it.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use cavs_hash::ChunkHash;

pub const INDEX_FILE: &str = "delta-index";
const RECORD: usize = 32 + 3 * 8;
/// Chunks the index remembers, newest kept. At about 100 bytes a chunk in
/// memory this bounds it near 100 MiB; at the default 64 KiB average chunk it
/// covers the last 64 GiB of unique data written.
pub const MAX_ENTRIES: usize = 1 << 20;
/// Chunks smaller than this are not worth a sketch: a delta saves too little
/// against the index entry and the extra compression.
pub const MIN_CHUNK: usize = 1024;

/// A chunk's three super-features, or `None` when it is too short or too
/// uniform to sample.
pub fn super_features(raw: &[u8]) -> Option<[u64; 3]> {
    if raw.len() < MIN_CHUNK {
        return None;
    }
    // One sampled position in about 128.
    const MASK: u64 = (1 << 7) - 1;
    const N: usize = 12;
    const A: [u64; N] = [
        0x2545_F491_4F6C_DD1D,
        0x9E37_79B9_7F4A_7C15,
        0xBF58_476D_1CE4_E5B9,
        0x94D0_49BB_1331_11EB,
        0xD6E8_FEB8_6659_FD93,
        0xA076_1D64_78BD_642F,
        0xE703_7ED1_A0B4_28DB,
        0x8EBC_6AF0_9C88_C6E3,
        0x5899_65CC_7537_4CC3,
        0x1D8E_4E27_C47D_124F,
        0xC2B2_AE3D_27D4_EB4F,
        0x1656_67B1_9E37_79F9,
    ];
    let gear = gear();
    let mut feat = [0u64; N];
    let mut h = 0u64;
    let mut sampled = 0usize;
    for &b in raw {
        h = (h << 1).wrapping_add(gear[b as usize]);
        if h & MASK == 0 {
            sampled += 1;
            for i in 0..N {
                let t = h.wrapping_mul(A[i]).wrapping_add(A[(i + 5) % N]);
                if t > feat[i] {
                    feat[i] = t;
                }
            }
        }
    }
    if sampled < 4 {
        return None;
    }
    let mut sf = [0u64; 3];
    for (j, s) in sf.iter_mut().enumerate() {
        // FNV-1a over the group's four features.
        let mut x = 0xcbf2_9ce4_8422_2325u64;
        for f in &feat[j * 4..j * 4 + 4] {
            x = (x ^ f).wrapping_mul(0x0100_0000_01b3);
        }
        *s = x;
    }
    Some(sf)
}

fn gear() -> &'static [u64; 256] {
    static GEAR: std::sync::OnceLock<[u64; 256]> = std::sync::OnceLock::new();
    GEAR.get_or_init(|| {
        let mut t = [0u64; 256];
        let mut s = 0x9E37_79B9_7F4A_7C15u64;
        for v in t.iter_mut() {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            *v = s;
        }
        t
    })
}

/// The in-memory index, and what has been added to it since the file was
/// last appended to.
#[derive(Default)]
pub struct SimilarIndex {
    chunks: Vec<ChunkHash>,
    by_feature: [HashMap<u64, u32>; 3],
    pending: Vec<(ChunkHash, [u64; 3])>,
    path: PathBuf,
}

impl SimilarIndex {
    /// Read the log at `root`. Anything unreadable is an empty index, and a
    /// torn last record is ignored.
    pub fn load(root: &Path) -> SimilarIndex {
        let path = root.join(INDEX_FILE);
        let mut index = SimilarIndex {
            path: path.clone(),
            ..SimilarIndex::default()
        };
        let Ok(bytes) = std::fs::read(&path) else {
            return index;
        };
        let records = bytes.len() / RECORD;
        let skip = records.saturating_sub(MAX_ENTRIES);
        for rec in bytes.as_chunks::<RECORD>().0.iter().skip(skip) {
            let mut hash = [0u8; 32];
            hash.copy_from_slice(&rec[..32]);
            let mut sf = [0u64; 3];
            for (j, s) in sf.iter_mut().enumerate() {
                let at = 32 + j * 8;
                *s = u64::from_le_bytes(rec[at..at + 8].try_into().unwrap());
            }
            index.insert(hash, sf);
        }
        index
    }

    fn insert(&mut self, hash: ChunkHash, sf: [u64; 3]) {
        let at = self.chunks.len() as u32;
        self.chunks.push(hash);
        // The newest chunk wins a shared feature: it is the likelier to still
        // be in the store, and the likelier to resemble what comes next.
        for (j, s) in sf.iter().enumerate() {
            self.by_feature[j].insert(*s, at);
        }
    }

    /// Remember a chunk just written.
    pub fn add(&mut self, hash: ChunkHash, sf: [u64; 3]) {
        self.insert(hash, sf);
        self.pending.push((hash, sf));
    }

    /// The indexed chunk sharing the most super-features with `sf`, other
    /// than `not`.
    pub fn most_similar(&self, sf: &[u64; 3], not: &ChunkHash) -> Option<ChunkHash> {
        let mut votes: [(u32, u32); 3] = [(u32::MAX, 0); 3];
        for (j, s) in sf.iter().enumerate() {
            if let Some(&at) = self.by_feature[j].get(s) {
                if let Some(slot) = votes.iter_mut().find(|(a, _)| *a == at || *a == u32::MAX) {
                    slot.0 = at;
                    slot.1 += 1;
                }
            }
        }
        votes
            .iter()
            .filter(|(a, n)| *a != u32::MAX && *n > 0)
            .max_by_key(|(a, n)| (*n, *a))
            .map(|(a, _)| self.chunks[*a as usize])
            .filter(|h| h != not)
    }

    /// Append what was added since the last call. Best effort: a failure
    /// costs future deltas, never data, so it is not an error. When the log
    /// has grown to twice what is kept, it is rewritten with the kept part.
    pub fn persist(&mut self) {
        if self.pending.is_empty() || self.path.as_os_str().is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.pending);
        let len = std::fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0);
        if len as usize / RECORD + pending.len() > 2 * MAX_ENTRIES {
            let _ = self.rewrite();
            return;
        }
        let mut buf = Vec::with_capacity(pending.len() * RECORD);
        for (hash, sf) in &pending {
            encode(&mut buf, hash, sf);
        }
        let _ = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .and_then(|mut f| f.write_all(&buf));
    }

    fn rewrite(&mut self) -> std::io::Result<()> {
        let keep = self.chunks.len().saturating_sub(MAX_ENTRIES);
        let mut sf_of: HashMap<u32, [u64; 3]> = HashMap::new();
        for (j, map) in self.by_feature.iter().enumerate() {
            for (s, at) in map {
                sf_of.entry(*at).or_default()[j] = *s;
            }
        }
        let mut buf = Vec::new();
        let mut kept = SimilarIndex {
            path: self.path.clone(),
            ..SimilarIndex::default()
        };
        for (at, hash) in self.chunks.iter().enumerate().skip(keep) {
            // A chunk that lost all three features to newer ones is no
            // longer reachable through the index: drop it.
            let Some(sf) = sf_of.get(&(at as u32)) else {
                continue;
            };
            encode(&mut buf, hash, sf);
            kept.insert(*hash, *sf);
        }
        let tmp = self.path.with_extension("tmp");
        std::fs::write(&tmp, &buf)?;
        std::fs::rename(&tmp, &self.path)?;
        *self = kept;
        Ok(())
    }
}

fn encode(buf: &mut Vec<u8>, hash: &ChunkHash, sf: &[u64; 3]) {
    buf.extend_from_slice(hash);
    for s in sf {
        buf.extend_from_slice(&s.to_le_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(len: usize, seed: u64) -> Vec<u8> {
        let mut s = seed | 1;
        (0..len)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 7;
                s ^= s << 17;
                (s >> 24) as u8
            })
            .collect()
    }

    #[test]
    fn a_lightly_edited_chunk_is_found_and_an_unrelated_one_is_not() {
        let a = noise(64 << 10, 1);
        let mut edited = a.clone();
        edited[30_000..30_016].copy_from_slice(b"sixteen new byte");
        let other = noise(64 << 10, 4);
        let mut index = SimilarIndex::default();
        index.add([1u8; 32], super_features(&a).unwrap());
        index.add([2u8; 32], super_features(&other).unwrap());
        let sf = super_features(&edited).unwrap();
        assert_eq!(index.most_similar(&sf, &[9u8; 32]), Some([1u8; 32]));
        assert_eq!(index.most_similar(&sf, &[1u8; 32]), None);
        let unrelated = super_features(&noise(64 << 10, 9)).unwrap();
        assert_eq!(index.most_similar(&unrelated, &[9u8; 32]), None);
        assert!(super_features(&a[..100]).is_none());
    }

    #[test]
    fn the_log_survives_a_reopen_a_torn_tail_and_garbage() {
        let dir = tempfile::tempdir().unwrap();
        let a = noise(32 << 10, 4);
        let mut index = SimilarIndex::load(dir.path());
        index.add([7u8; 32], super_features(&a).unwrap());
        index.persist();
        // A torn record after it.
        let path = dir.path().join(INDEX_FILE);
        let mut bytes = std::fs::read(&path).unwrap();
        bytes.extend_from_slice(&[0xAB; 17]);
        std::fs::write(&path, &bytes).unwrap();
        let back = SimilarIndex::load(dir.path());
        assert_eq!(
            back.most_similar(&super_features(&a).unwrap(), &[0u8; 32]),
            Some([7u8; 32])
        );
        // An absent file is an empty index.
        std::fs::remove_file(&path).unwrap();
        assert!(SimilarIndex::load(dir.path()).chunks.is_empty());
    }
}
