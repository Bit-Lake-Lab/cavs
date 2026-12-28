//! Chunks stored as deltas: what is written, what keeps a base alive, and
//! what leaves the store.

use cavs_hash::{hash_chunk, to_hex, ChunkHash};
use cavs_store::{
    AssetRecord, DeltaHeader, GlobalStore, NewChunk, StoreLayout, StoreTrack, FLAG_DELTA,
};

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

/// `versions` of a 64 KiB chunk, each with a few bytes changed from the last.
fn versions(n: usize, seed: u64) -> Vec<Vec<u8>> {
    let mut v = vec![noise(64 << 10, seed)];
    for i in 1..n {
        let mut next = v[i - 1].clone();
        next[i * 1000..i * 1000 + 8].copy_from_slice(&(i as u64 * 7919).to_le_bytes());
        v.push(next);
    }
    v
}

fn chunk(raw: &[u8]) -> NewChunk {
    NewChunk {
        hash: hash_chunk(raw),
        stored: raw.to_vec(),
        flags: 0,
        len_raw: raw.len() as u32,
    }
}

fn record(name: &str, chunks: &[ChunkHash]) -> AssetRecord {
    let table: Vec<String> = chunks.iter().map(to_hex).collect();
    AssetRecord {
        name: name.into(),
        asset_uuid: String::new(),
        tracks: vec![StoreTrack {
            track_id: 1,
            kind: 3,
            codec: String::new(),
            name: "data".into(),
            timescale: 1,
            init_chunks: table.clone(),
        }],
        segments: vec![],
        dict: vec![],
        chunk_table: table,
        merkle_root: String::new(),
        signature: None,
        signer_pubkey: None,
        meta: vec![],
    }
}

fn open(dir: &std::path::Path) -> GlobalStore {
    GlobalStore::open_with_layout(dir, Some(StoreLayout::Packfiles)).unwrap()
}

fn put(store: &mut GlobalStore, name: &str, raw: &[u8]) -> ChunkHash {
    let c = chunk(raw);
    let hash = c.hash;
    store.put_chunks(vec![c]).unwrap();
    store.publish_asset(&record(name, &[hash])).unwrap();
    hash
}

#[test]
fn a_changed_chunk_is_a_delta_in_every_layout_and_reads_back() {
    for (layout, segmented) in [
        (StoreLayout::Packfiles, false),
        (StoreLayout::Packfiles, true),
        (StoreLayout::Loose, false),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut store = GlobalStore::open_with_layout(dir.path(), Some(layout)).unwrap();
        if segmented {
            store.migrate_index_to_segmented().unwrap();
        }
        let v = versions(3, 5);
        let hashes: Vec<_> = (0..3)
            .map(|i| put(&mut store, &format!("v{i}"), &v[i]))
            .collect();
        drop(store);
        let store = GlobalStore::open(dir.path()).unwrap();
        assert_eq!(store.stats().delta_chunks, 2, "{layout:?}");
        assert!(store.stats().stored_bytes < 70 << 10);
        assert_eq!(store.chunk_base(&hashes[2]).unwrap(), Some((hashes[1], 2)));
        for (raw, hash) in v.iter().zip(&hashes) {
            assert_eq!(&store.read_chunk_raw(hash).unwrap(), raw);
            let (stored, flags, len) = store.read_chunk_standalone(hash).unwrap();
            assert_eq!(flags & FLAG_DELTA, 0);
            assert_eq!(
                &cavs_store::delta::decode_standalone(stored, flags, len).unwrap(),
                raw
            );
        }
        let (batch, _) = store.read_chunks_standalone_batch(&hashes).unwrap();
        assert!(batch.iter().all(|(_, flags, _)| flags & FLAG_DELTA == 0));
        let info = store.standalone_info(&hashes[1]).unwrap().unwrap();
        assert_eq!((info.len_stored, info.flags), (64 << 10, 0));
        assert_eq!(store.chunk_location(&hashes[1]), None);
        assert_eq!(store.verify().unwrap(), 3);
    }
}

#[test]
fn a_base_lives_while_a_delta_needs_it_and_no_longer() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = open(dir.path());
    let v = versions(4, 11);
    let hashes: Vec<_> = (0..4)
        .map(|i| put(&mut store, &format!("v{i}"), &v[i]))
        .collect();
    for name in ["v0", "v1", "v2"] {
        store.unpublish_asset(name).unwrap();
    }
    store.gc(0).unwrap();
    drop(store);
    let mut store = open(dir.path());
    assert_eq!(store.read_chunk_raw(&hashes[3]).unwrap(), v[3]);
    assert_eq!(store.stats().unique_chunks, 4);
    store.verify().unwrap();
    // Repacking moves them and keeps the chain.
    let mut plan = store.repack_plan();
    plan.merge_groups = vec![(0..4)
        .map(|i| store.chunk_info(&hashes[i]).unwrap().pack.unwrap())
        .collect()];
    plan.compact_packs.clear();
    store.repack_run(&plan, false).unwrap();
    assert_eq!(store.read_chunk_raw(&hashes[3]).unwrap(), v[3]);
    store.unpublish_asset("v3").unwrap();
    store.gc(0).unwrap();
    assert_eq!(store.stats().unique_chunks, 0);
}

#[test]
fn chains_stop_at_the_limit_and_zero_turns_deltas_off() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = open(dir.path());
    store.set_delta_max_chain(2);
    let v = versions(7, 3);
    let depths: Vec<u8> = (0..7)
        .map(|i| {
            let h = put(&mut store, &format!("v{i}"), &v[i]);
            store.chunk_base(&h).unwrap().map_or(0, |(_, d)| d)
        })
        .collect();
    assert_eq!(depths, [0, 1, 2, 0, 1, 2, 0]);

    let dir = tempfile::tempdir().unwrap();
    let mut store = open(dir.path());
    store.set_delta_max_chain(0);
    for (i, raw) in v.iter().enumerate() {
        put(&mut store, &format!("v{i}"), raw);
    }
    assert_eq!(store.stats().delta_chunks, 0);
}

#[test]
fn a_batch_finds_bases_in_the_pack_it_is_still_writing() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = open(dir.path());
    let v = versions(5, 21);
    store.begin_publish_batch();
    for (i, raw) in v.iter().enumerate() {
        put(&mut store, &format!("v{i}"), raw);
    }
    assert_eq!(store.stats().delta_chunks, 4);
    store.commit_publish_batch().unwrap();
    drop(store);
    let store = open(dir.path());
    assert_eq!(store.verify().unwrap(), 5);
    assert_eq!(store.stats().pack_count, 1);
}

#[test]
fn unrelated_and_damaged_chunks() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = open(dir.path());
    put(&mut store, "a", &noise(64 << 10, 1));
    put(&mut store, "b", &noise(64 << 10, 9));
    assert_eq!(store.stats().delta_chunks, 0);
    let mut lying = chunk(&noise(64 << 10, 30));
    lying.stored[5] ^= 1;
    assert!(store.put_chunks(vec![lying]).is_err());

    // A delta whose base is not here, and one that claims to be its own.
    let orphan = |base: ChunkHash| {
        let header = DeltaHeader {
            base,
            depth: 1,
            standalone_len: 9,
        };
        cavs_store::delta::encode_delta(b"some text", b"some base", header, 3).unwrap()
    };
    let h = hash_chunk(b"some text");
    store
        .put_chunk(&h, &orphan([7; 32]), FLAG_DELTA, 9)
        .unwrap();
    assert!(store.publish_asset(&record("orphan", &[h])).is_err());
    let own = hash_chunk(b"another t");
    store.put_chunk(&own, &orphan(own), FLAG_DELTA, 9).unwrap();
    store.flush_packs().unwrap();
    assert!(store.read_chunk_raw(&own).is_err());
    assert!(DeltaHeader::parse(&[0; 20]).is_err());
    assert!(DeltaHeader::parse(&[0; 40]).is_err());
}

#[test]
fn an_exported_asset_carries_its_bases() {
    let dir = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    let mut store = open(dir.path());
    let v = versions(3, 8);
    let hashes: Vec<_> = (0..3)
        .map(|i| put(&mut store, &format!("v{i}"), &v[i]))
        .collect();
    store.export_asset("v2", out.path()).unwrap();
    let map: serde_json::Value = serde_json::from_slice(
        &std::fs::read(out.path().join("assets/v2/chunk-map.json")).unwrap(),
    )
    .unwrap();
    let chunks = map["chunks"].as_array().unwrap();
    assert_eq!(chunks.len(), 3);
    for c in chunks {
        assert!(out.path().join(c["pack"].as_str().unwrap()).exists());
        let want = match c["hash"].as_str().unwrap() {
            h if h == to_hex(&hashes[2]) => to_hex(&hashes[1]).into(),
            h if h == to_hex(&hashes[1]) => to_hex(&hashes[0]).into(),
            _ => serde_json::Value::Null,
        };
        assert_eq!(c["base"], want);
    }
}
