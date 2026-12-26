//! Deterministic build walking and mmap helpers shared by the analyzers
//! and the packers.

use anyhow::Result;
use memmap2::Mmap;
use std::fs::File;
use std::io::Read as _;
use std::path::{Path, PathBuf};

/// Recursively list files under `root` as sorted (relative-path,
/// absolute-path) pairs. When `root` is a single file, that file is the
/// only entry (its name as the relative path), so every analyzer works
/// for artifacts and directories alike.
pub fn walk(root: &Path) -> Result<Vec<(String, PathBuf)>> {
    if root.is_file() {
        let name = root
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "artifact".into());
        return Ok(vec![(name, root.to_path_buf())]);
    }
    let mut out = Vec::new();
    fn rec(base: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            let ft = entry.file_type()?;
            if ft.is_dir() {
                rec(base, &path, out)?;
            } else if ft.is_file() {
                let rel = path
                    .strip_prefix(base)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                out.push((rel, path));
            }
        }
        Ok(())
    }
    rec(root, root, &mut out)?;
    out.sort();
    Ok(out)
}

/// mmap a file for read; `None` for empty files (mapping them is undefined).
pub fn mmap(path: &Path) -> Result<Option<Mmap>> {
    let file = File::open(path)?;
    if file.metadata()?.len() == 0 {
        return Ok(None);
    }
    // SAFETY: analyzers read a build tree they were pointed at; files are
    // not concurrently mutated during a run.
    Ok(Some(unsafe { Mmap::map(&file)? }))
}

/// Files at least this large are memory-mapped by [`FileBytes::open`];
/// smaller ones are read, which takes fewer system calls than mapping them.
const MAP_MIN_LEN: u64 = 1 << 20;

/// The whole contents of one input file, as a byte slice.
///
/// A regular file of 1 MiB or more is memory-mapped: its
/// pages are read on demand and stay in the page cache, where the kernel
/// can drop them again under memory pressure, instead of being copied into
/// a private buffer as large as the file. Packing a 20 GB build therefore
/// no longer needs 20 GB of RAM. Smaller files, empty files, anything that
/// is not a regular file (a pipe, a device) and files the system refuses to
/// map are read into memory, exactly as `std::fs::read` would.
///
/// A mapped file must not change while it is being read. Bytes another
/// process writes meanwhile show up part-way through, so the chunks, their
/// hashes and a whole-file digest taken earlier can disagree, and a file
/// truncated under the mapping makes the next access fault (`SIGBUS`).
/// Packing a file that is still being written was never supported; reading
/// it up front only made the window shorter.
pub struct FileBytes(FileBytesInner);

enum FileBytesInner {
    Mapped(Mmap),
    Read(Vec<u8>),
}

impl FileBytes {
    /// Map or read the file at `path` (see the type's documentation).
    pub fn open(path: &Path) -> std::io::Result<Self> {
        let mut file = File::open(path)?;
        let meta = file.metadata()?;
        if meta.is_file() && meta.len() >= MAP_MIN_LEN {
            // SAFETY: the mapping is only read, and only while the caller
            // holds it; see the type's documentation for what happens if
            // the file changes in the meantime.
            if let Ok(map) = unsafe { Mmap::map(&file) } {
                // A hint, not a requirement: read ahead, and reclaim pages
                // already read first.
                #[cfg(unix)]
                let _ = map.advise(memmap2::Advice::Sequential);
                return Ok(Self(FileBytesInner::Mapped(map)));
            }
        }
        let mut buf = Vec::new();
        if meta.is_file() {
            let _ = buf.try_reserve_exact(usize::try_from(meta.len()).unwrap_or(0));
        }
        file.read_to_end(&mut buf)?;
        Ok(Self(FileBytesInner::Read(buf)))
    }

    /// Whether the contents are memory-mapped rather than read into memory.
    pub fn is_mapped(&self) -> bool {
        matches!(self.0, FileBytesInner::Mapped(_))
    }
}

impl From<Vec<u8>> for FileBytes {
    fn from(bytes: Vec<u8>) -> Self {
        Self(FileBytesInner::Read(bytes))
    }
}

impl std::ops::Deref for FileBytes {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match &self.0 {
            FileBytesInner::Mapped(map) => map,
            FileBytesInner::Read(bytes) => bytes,
        }
    }
}

impl AsRef<[u8]> for FileBytes {
    fn as_ref(&self) -> &[u8] {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn walk_is_sorted_and_handles_single_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("b")).unwrap();
        std::fs::write(dir.path().join("b/z.bin"), b"z").unwrap();
        std::fs::write(dir.path().join("a.bin"), b"a").unwrap();
        let files = walk(dir.path()).unwrap();
        let rels: Vec<&str> = files.iter().map(|(r, _)| r.as_str()).collect();
        assert_eq!(rels, vec!["a.bin", "b/z.bin"]);

        let single = walk(&dir.path().join("a.bin")).unwrap();
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].0, "a.bin");
    }

    fn pattern(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i * 31 % 251) as u8).collect()
    }

    #[test]
    fn file_bytes_maps_large_files_and_reads_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let cases = [
            ("empty", 0usize, false),
            ("small", 100, false),
            ("below", MAP_MIN_LEN as usize - 1, false),
            ("at", MAP_MIN_LEN as usize, true),
            ("large", 3 * MAP_MIN_LEN as usize + 17, true),
        ];
        for (name, len, mapped) in cases {
            let path = dir.path().join(name);
            let bytes = pattern(len);
            std::fs::write(&path, &bytes).unwrap();
            let input = FileBytes::open(&path).unwrap();
            assert_eq!(input.is_mapped(), mapped, "{name}");
            assert_eq!(&input[..], &bytes[..], "{name}");
            assert_eq!(input.as_ref().len(), len, "{name}");
        }
    }

    #[test]
    fn file_bytes_reports_what_std_fs_read_reports() {
        let dir = tempfile::tempdir().unwrap();
        let missing = FileBytes::open(&dir.path().join("missing")).err().unwrap();
        let std_missing = std::fs::read(dir.path().join("missing")).unwrap_err();
        assert_eq!(missing.kind(), std_missing.kind());
        // A directory opens on Unix but cannot be read; neither path maps it.
        assert!(FileBytes::open(dir.path()).is_err());
        assert!(std::fs::read(dir.path()).is_err());
    }

    #[test]
    fn file_bytes_from_vec_is_the_vec() {
        let input = FileBytes::from(vec![1, 2, 3]);
        assert!(!input.is_mapped());
        assert_eq!(&*input, &[1, 2, 3]);
    }
}
