//! Fetching an asset whose chunks the store keeps as deltas.

use cavs_fetch::{fetch_static, FetchOptions, FetchStats, StaticSource};
use cavs_hash::{hash_chunk, to_hex};
use cavs_store::{AssetRecord, GlobalStore, NewChunk, StoreLayout, StoreSegment, StoreTrack};
use std::path::Path;

const CHUNK: usize = 64 << 10;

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

/// Publish `versions` versions of a file of `chunks` chunks, each version
/// changing a few bytes of every chunk but the first, and export them.
fn export(dir: &Path, versions: usize, chunks: usize) -> Vec<Vec<u8>> {
    let mut store =
        GlobalStore::open_with_layout(&dir.join("store"), Some(StoreLayout::Packfiles)).unwrap();
    let mut data = noise(chunks * CHUNK, 5);
    let mut out = Vec::new();
    for v in 0..versions {
        let pieces: Vec<NewChunk> = data
            .chunks(CHUNK)
            .map(|raw| NewChunk {
                hash: hash_chunk(raw),
                stored: raw.to_vec(),
                flags: 0,
                len_raw: raw.len() as u32,
            })
            .collect();
        let hashes: Vec<String> = pieces.iter().map(|c| to_hex(&c.hash)).collect();
        store.put_chunks(pieces).unwrap();
        store
            .publish_asset(&AssetRecord {
                name: format!("v{v}"),
                asset_uuid: String::new(),
                tracks: vec![StoreTrack {
                    track_id: 1,
                    kind: 3,
                    codec: "raw".into(),
                    name: "file.bin".into(),
                    timescale: 1,
                    init_chunks: vec![],
                }],
                segments: vec![StoreSegment {
                    segment_id: 0,
                    track_id: 1,
                    pts_start: 0,
                    duration: 0,
                    random_access: true,
                    chunks: hashes.clone(),
                }],
                dict: vec![],
                chunk_table: hashes,
                merkle_root: String::new(),
                signature: None,
                signer_pubkey: None,
                meta: vec![],
            })
            .unwrap();
        out.push(data.clone());
        for c in 1..chunks {
            data[c * CHUNK + v * 500] ^= 0x5a;
        }
    }
    let dist = dir.join("dist");
    store.export_object_store(&dist).unwrap();
    store.export_static_plans(&dist).unwrap();
    store.export_static_manifests(&dist).unwrap();
    out
}

fn fetch(dir: &Path, asset: &str, cache: &str) -> (Result<FetchStats, String>, Vec<u8>) {
    let out = dir.join(format!("out-{asset}-{cache}"));
    let stats = fetch_static(
        &StaticSource::new(dir.join("dist").to_str().unwrap()),
        asset,
        &out,
        &dir.join(cache),
        &FetchOptions::default(),
    );
    let data = std::fs::read(out.join("file.bin")).unwrap_or_default();
    (stats.map_err(|e| e.to_string()), data)
}

/// Chunks in a cache, and whatever else a fetch left there.
fn cached(dir: &Path) -> (usize, Vec<String>) {
    let (mut chunks, mut other) = (0, Vec::new());
    for shard in std::fs::read_dir(dir).unwrap().flatten() {
        let name = shard.file_name().to_string_lossy().into_owned();
        if name.len() == 2 {
            chunks += std::fs::read_dir(shard.path()).unwrap().count();
        } else if name.starts_with('.') {
            other.push(name);
        }
    }
    (chunks, other)
}

#[test]
fn an_update_downloads_deltas_and_a_cold_fetch_their_bases() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    let v = export(d, 4, 6);

    let (stats, data) = fetch(d, "v2", "warm");
    assert_eq!(data, v[2]);
    // Five chunks of v2 are two deltas deep: v0's and v1's come along.
    assert_eq!(stats.unwrap().fetched, 16);
    // They are not left in the cache.
    assert_eq!(cached(&d.join("warm")), (6, vec![]));

    let (stats, data) = fetch(d, "v3", "warm");
    assert_eq!(data, v[3]);
    let stats = stats.unwrap();
    assert_eq!((stats.fetched, stats.reused), (5, 1));
    assert!(stats.wire_bytes < 4 << 10, "{}", stats.wire_bytes);

    let (stats, data) = fetch(d, "v3", "cold");
    assert_eq!(data, v[3]);
    assert!(stats.unwrap().wire_bytes < (6 * CHUNK + (16 << 10)) as u64);
}

#[test]
fn a_damaged_pack_fails_and_never_installs() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    export(d, 3, 3);
    let map: serde_json::Value =
        serde_json::from_slice(&std::fs::read(d.join("dist/assets/v2/chunk-map.json")).unwrap())
            .unwrap();
    let delta = map["chunks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["base"].is_string())
        .unwrap();
    let pack = d.join("dist").join(delta["pack"].as_str().unwrap());
    let mut bytes = std::fs::read(&pack).unwrap();
    let at = delta["pack_offset_abs"].as_u64().unwrap() + delta["len_stored"].as_u64().unwrap() - 3;
    bytes[at as usize] ^= 0xff;
    std::fs::write(&pack, bytes).unwrap();
    let (stats, data) = fetch(d, "v2", "cache");
    let err = stats.unwrap_err();
    assert!(err.contains("failed verification twice"), "{err}");
    assert!(data.is_empty());
    assert_eq!(cached(&d.join("cache")).1, Vec::<String>::new());
}
