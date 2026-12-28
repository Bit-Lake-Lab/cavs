//! `cavs-client fetch-static`: install an asset straight from a tree written
//! by `cavs store export --static-plans`, with no `cavs-server`. The tree can
//! live on S3, R2, GitHub Pages, nginx or in a local folder.
//!
//! `cavs-fetch` plans, downloads and verifies into the chunk cache; the files
//! are rebuilt from it here, the way every other fetch of this client does.

use anyhow::Result;
use cavs_fetch::{fetch_to_cache, FetchOptions, MetadataResolver, StaticSource};
use std::path::{Path, PathBuf};

/// Fetch `asset` from the static tree at `source` into `output`, using the
/// chunk cache at `cache_dir` and up to `connections` concurrent range
/// requests. Returns the paths of the files written.
pub fn fetch_static(
    source: &StaticSource,
    asset: &str,
    output: &Path,
    cache_dir: &Path,
    connections: usize,
    pubkey: Option<String>,
) -> Result<Vec<PathBuf>> {
    let signed = pubkey.is_some();
    let opts = FetchOptions {
        connections: connections.max(1),
        pubkey,
        ..FetchOptions::default()
    };
    let resolver = MetadataResolver::new(cache_dir);
    let (manifest, stats) = fetch_to_cache(source, asset, cache_dir, &opts, &resolver)?;
    if signed {
        eprintln!("[static] content signature OK");
    }
    let cache = crate::cache::ChunkCache::open(cache_dir)?;
    let primaries = crate::reconstruct_streaming(&manifest, &cache, output)?;

    println!(
        "static  : {asset} -> {} ({} file(s))",
        output.display(),
        manifest.tracks.len()
    );
    println!(
        "egress  : {} wire ({} raw, {} chunks) / {} reused from cache",
        crate::human_bytes(stats.wire_bytes),
        crate::human_bytes(stats.raw_bytes),
        stats.fetched,
        stats.reused
    );
    let logical = stats.logical_bytes;
    println!(
        "logical : {}  -> saved {:.2}% of egress",
        crate::human_bytes(logical),
        logical.saturating_sub(stats.wire_bytes) as f64 * 100.0 / logical.max(1) as f64
    );
    Ok(primaries)
}
