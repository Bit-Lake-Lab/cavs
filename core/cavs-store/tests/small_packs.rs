//! Many small saves: the packs they leave are merged, and nothing that reads
//! the store meanwhile loses a chunk over it.

use cavs_hash::{hash_chunk, to_hex, ChunkHash};
use cavs_store::{AssetRecord, GlobalStore, StoreError, StoreLayout, StoreSegment};
use std::path::Path;

fn body(i: usize) -> Vec<u8> {
    format!("chunk number {i} ").repeat(20).into_bytes()
}

fn save(store: &mut GlobalStore, i: usize) -> ChunkHash {
    let body = body(i);
    let hash = hash_chunk(&body);
    store.put_chunk(&hash, &body, 0, body.len() as u32).unwrap();
    store
        .publish_asset(&AssetRecord {
            name: format!("a{i}"),
            asset_uuid: String::new(),
            tracks: vec![],
            segments: vec![StoreSegment {
                segment_id: 0,
                track_id: 0,
                pts_start: 0,
                duration: 0,
                random_access: true,
                chunks: vec![to_hex(&hash)],
            }],
            dict: vec![],
            chunk_table: vec![],
            merkle_root: String::new(),
            signature: None,
            signer_pubkey: None,
            meta: vec![],
        })
        .unwrap();
    hash
}

fn packs(root: &Path) -> Vec<std::path::PathBuf> {
    std::fs::read_dir(root.join("packs"))
        .unwrap()
        .flatten()
        .filter_map(|shard| std::fs::read_dir(shard.path()).ok())
        .flat_map(|entries| entries.flatten().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "cavspack"))
        .collect()
}

fn assert_reads(store: &GlobalStore, hashes: &[ChunkHash]) {
    for (i, hash) in hashes.iter().enumerate() {
        assert_eq!(store.read_chunk_stored(hash).unwrap().0, body(i), "{i}");
        let (batch, _) = store.read_chunks_stored_batch(&[*hash]).unwrap();
        assert_eq!(batch[0].0, body(i), "{i}");
    }
}

fn fill(root: &Path, n: usize) -> (GlobalStore, Vec<ChunkHash>) {
    let mut store = GlobalStore::open_with_layout(root, Some(StoreLayout::Packfiles)).unwrap();
    store.set_sync_mode(cavs_store::SyncMode::Fsync);
    let hashes = (0..n).map(|i| save(&mut store, i)).collect();
    (store, hashes)
}

#[test]
fn small_packs_are_merged_once_enough_have_piled_up() {
    let dir = tempfile::tempdir().unwrap();
    let (mut store, mut hashes) = fill(dir.path(), GlobalStore::MERGE_MIN_PACKS - 1);
    assert!(!store.small_packs_due());
    let nothing = store.merge_small_packs(3600).unwrap();
    assert_eq!(nothing.packs_rewritten, 0);

    for i in hashes.len()..GlobalStore::MERGE_MIN_PACKS + 10 {
        hashes.push(save(&mut store, i));
    }
    let merged = store.merge_small_packs(3600).unwrap();
    assert_eq!(merged.packs_rewritten as usize, hashes.len());
    assert_eq!(merged.packs_written, 1);
    assert_eq!(merged.chunks_moved as usize, hashes.len());
    // The old ones stay for whoever still reads them, and are not taken for
    // new ones to merge; once their time is up they go.
    assert_eq!(packs(dir.path()).len(), hashes.len() + 1);
    assert_eq!(store.merge_small_packs(3600).unwrap().packs_rewritten, 0);
    assert_eq!(store.merge_small_packs(0).unwrap().packs_rewritten, 0);
    assert_eq!(packs(dir.path()).len(), 1);
    assert_reads(&store, &hashes);
    assert_eq!(store.verify().unwrap() as usize, hashes.len());

    drop(store);
    let mut store = GlobalStore::open(dir.path()).unwrap();
    assert_reads(&store, &hashes);
    // The one that came out is not merged again on its own.
    assert_eq!(store.merge_small_packs(3600).unwrap().packs_rewritten, 0);
}

/// A process that opened the store before the merge has a ledger naming the
/// packs it merged, which stay until their time is up.
#[test]
fn a_reader_from_before_a_merge_goes_on_reading() {
    let dir = tempfile::tempdir().unwrap();
    let (mut store, hashes) = fill(dir.path(), GlobalStore::MERGE_MIN_PACKS);
    let reader = GlobalStore::open_read_only(dir.path()).unwrap();
    store.merge_small_packs(3600).unwrap();
    assert_reads(&reader, &hashes);
    // `gc` keeps to the same time, whichever way it finds them.
    store.gc(3600).unwrap();
    assert_reads(&reader, &hashes);
    drop(store);
    let mut store = GlobalStore::open(dir.path()).unwrap();
    assert!(store.gc(0).unwrap().1 > 0);
    assert_eq!(packs(dir.path()).len(), 1);
    assert_reads(&store, &hashes);
}

/// A pack is named after what it holds, so one that was merged can come back
/// as somebody's only copy before its time is up.
#[test]
fn a_merged_pack_that_was_written_again_stays() {
    let dir = tempfile::tempdir().unwrap();
    let (mut store, hashes) = fill(dir.path(), GlobalStore::MERGE_MIN_PACKS);
    store.merge_small_packs(3600).unwrap();
    for i in 0..hashes.len() {
        store.unpublish_asset(&format!("a{i}")).unwrap();
    }
    let merged: Vec<_> = packs(dir.path());
    let saved: Vec<(std::path::PathBuf, Vec<u8>)> =
        std::fs::read_dir(dir.path().join("quarantine"))
            .unwrap()
            .flatten()
            .map(|e| (e.path(), std::fs::read(e.path()).unwrap()))
            .collect();
    assert_eq!(saved.len(), 1);
    store.gc(0).unwrap();
    assert!(packs(dir.path()).len() < merged.len());
    let again = save(&mut store, 5);
    assert_eq!(again, hashes[5]);
    for (path, bytes) in saved {
        std::fs::write(path, bytes).unwrap();
    }
    store.merge_small_packs(0).unwrap();
    assert_eq!(store.read_chunk_stored(&again).unwrap().0, body(5));
}

/// A crash that lost the newest ledger leaves one that names merged packs.
#[test]
fn a_ledger_from_before_the_merge_gets_its_packs_back() {
    let dir = tempfile::tempdir().unwrap();
    let (mut store, hashes) = fill(dir.path(), GlobalStore::MERGE_MIN_PACKS);
    let copy = |name: &str| std::fs::read(dir.path().join(name)).ok();
    let before: Vec<(&str, Option<Vec<u8>>)> = ["index.bin", "index.bin.prev", "index.log"]
        .into_iter()
        .map(|n| (n, copy(n)))
        .collect();
    store.merge_small_packs(3600).unwrap();
    drop(store);
    for (name, bytes) in before {
        match bytes {
            Some(b) => std::fs::write(dir.path().join(name), b).unwrap(),
            None => drop(std::fs::remove_file(dir.path().join(name))),
        }
    }
    let store = GlobalStore::open(dir.path()).unwrap();
    assert_reads(&store, &hashes);
    assert!(packs(dir.path()).len() >= hashes.len());
}

/// The packs a handle sealed are merged from memory: neither they nor their
/// indexes are read, so one gone from the disk is written again.
#[test]
fn a_merge_does_not_read_back_what_was_just_written() {
    let dir = tempfile::tempdir().unwrap();
    let (mut store, hashes) = fill(dir.path(), GlobalStore::MERGE_MIN_PACKS);
    for pack in packs(dir.path()) {
        std::fs::remove_file(pack.with_extension("cavsindex")).unwrap();
        std::fs::remove_file(pack).unwrap();
    }
    let merged = store.merge_small_packs(3600).unwrap();
    assert_eq!(merged.packs_rewritten as usize, hashes.len());
    assert_reads(&store, &hashes);
    drop(store);
    let store = GlobalStore::open(dir.path()).unwrap();
    assert_reads(&store, &hashes);
    assert_eq!(store.verify().unwrap() as usize, hashes.len());
}

/// Packs of several chunks, some deltas of others, some removed since: found
/// by a handle that wrote them and by one that has to read them.
#[test]
fn deltas_and_dead_chunks_merge_the_same_from_memory_and_from_disk() {
    for reopen in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let open = || GlobalStore::open_with_layout(dir.path(), Some(StoreLayout::Packfiles));
        let mut store = open().unwrap();
        store.set_sync_mode(cavs_store::SyncMode::Fsync);
        // Noise, so that only what is alike makes a delta.
        let noise = |seed: usize, len: usize| -> Vec<u8> {
            (0..len / 32)
                .flat_map(|b| hash_chunk(format!("{seed}/{b}").as_bytes()))
                .collect()
        };
        let mut all: Vec<(ChunkHash, Vec<u8>)> = Vec::new();
        for i in 0..GlobalStore::MERGE_MIN_PACKS {
            let mut like = noise(i % 8, 8192);
            like[4000..4032].copy_from_slice(&noise(1000 + i, 32));
            let pack: Vec<(ChunkHash, Vec<u8>)> = [like, noise(5000 + i, 320)]
                .into_iter()
                .map(|body| (hash_chunk(&body), body))
                .collect();
            let chunks = pack.iter().map(|(hash, body)| cavs_store::NewChunk {
                hash: *hash,
                stored: body.clone(),
                flags: 0,
                len_raw: body.len() as u32,
            });
            store.put_chunks(chunks.collect()).unwrap();
            store.flush_packs().unwrap();
            all.extend(pack);
        }
        let deltas = store.stats().delta_chunks;
        assert!(deltas > 100, "{deltas}");
        if reopen {
            // Nothing was published: make the ledger name the chunks.
            save(&mut store, 0);
            drop(store);
            store = open().unwrap();
        }
        let merged = store.merge_small_packs(3600).unwrap();
        assert!(merged.packs_rewritten as usize >= GlobalStore::MERGE_MIN_PACKS);
        assert!(merged.chunks_moved as usize >= all.len());
        store.merge_small_packs(0).unwrap();
        for (hash, body) in &all {
            let (stored, flags, len) = store.read_chunk_standalone(hash).unwrap();
            assert_eq!((stored.as_slice(), flags), (body.as_slice(), 0));
            assert_eq!(len as usize, body.len());
        }
        assert_eq!(store.stats().delta_chunks, deltas);
        store.verify().unwrap();
    }
}

/// A pack whose index is gone or damaged is left where it is by a handle that
/// has to read it.
#[test]
fn a_pack_without_a_sound_index_is_not_merged() {
    let dir = tempfile::tempdir().unwrap();
    let (store, hashes) = fill(dir.path(), GlobalStore::MERGE_MIN_PACKS);
    drop(store);
    let mut store = GlobalStore::open(dir.path()).unwrap();
    let all = packs(dir.path());
    std::fs::remove_file(all[0].with_extension("cavsindex")).unwrap();
    std::fs::write(all[1].with_extension("cavsindex"), b"CAVSIDX1 torn").unwrap();
    std::fs::copy(
        all[3].with_extension("cavsindex"),
        all[2].with_extension("cavsindex"),
    )
    .unwrap();
    let merged = store.merge_small_packs(3600).unwrap();
    assert_eq!(merged.packs_rewritten as usize, hashes.len() - 3);
    store.merge_small_packs(0).unwrap();
    assert_eq!(packs(dir.path()).len(), 4);
    assert_reads(&store, &hashes);
}

/// More packs than are kept open, read from several threads, and one that
/// was cut short: an error, not a panic or another chunk's bytes.
#[test]
fn reads_go_through_a_bounded_set_of_open_packs() {
    let dir = tempfile::tempdir().unwrap();
    let (store, hashes) = fill(dir.path(), 400);
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| assert_reads(&store, &hashes));
        }
    });
    let info = store.chunk_info(&hashes[7]).unwrap();
    let pack = info.pack.unwrap();
    let path = dir
        .path()
        .join("packs")
        .join(&pack[..2])
        .join(format!("{pack}.cavspack"));
    std::fs::write(&path, b"short").unwrap();
    store.close_pack_files();
    assert!(matches!(
        store.read_chunk_stored(&hashes[7]),
        Err(StoreError::PackCorrupt(_))
    ));
    std::fs::remove_file(&path).unwrap();
    store.close_pack_files();
    assert!(store.read_chunk_stored(&hashes[7]).is_err());
    assert_eq!(store.read_chunk_stored(&hashes[8]).unwrap().0, body(8));
}
