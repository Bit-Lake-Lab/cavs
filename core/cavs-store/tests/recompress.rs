//! Rewriting chunks in a smaller form.

use cavs_hash::hash_chunk;
use cavs_store::jpeg::{self, FLAG_JPEG};
use cavs_store::{
    AssetRecord, GlobalStore, NewChunk, RecompressOptions, StoreLayout, StoreTrack, FLAG_DELTA,
};

const IMAGE: &[u8] = include_bytes!("data/small.jpg");

/// The image without its metadata, as the chunker cuts it.
fn body() -> &'static [u8] {
    let at = IMAGE.windows(2).position(|w| w == [0xff, 0xdb]).unwrap();
    &IMAGE[at..]
}

#[test]
fn an_image_comes_back_bit_for_bit_with_and_without_its_opening() {
    for raw in [IMAGE, body()] {
        let coded = jpeg::encode(raw).unwrap();
        assert!(
            coded.len() * 100 < raw.len() * 92,
            "{} of {}",
            coded.len(),
            raw.len()
        );
        assert_eq!(jpeg::decode(&coded, raw.len() as u32).unwrap(), raw);
        assert!(jpeg::decode(&coded, raw.len() as u32 - 1).is_err());
    }
    assert!(jpeg::encode(b"not an image").is_none());
    assert!(jpeg::encode(&[0xff, 0xd8, 0xff, 0xe0, 1, 2, 3]).is_none());
    assert!(jpeg::decode(&[], 10).is_err());
}

#[test]
fn damage_is_an_error_or_a_wrong_chunk_never_a_crash() {
    let coded = jpeg::encode(body()).unwrap();
    for at in (0..coded.len()).step_by(397) {
        let mut bad = coded.clone();
        bad[at] ^= 0x55;
        let _ = jpeg::decode(&bad, body().len() as u32);
        let _ = jpeg::decode(&coded[..at], body().len() as u32);
    }
}

#[test]
fn recompress_shrinks_chunks_and_leaves_them_readable() {
    let dir = tempfile::tempdir().unwrap();
    let mut store =
        GlobalStore::open_with_layout(dir.path(), Some(StoreLayout::Packfiles)).unwrap();
    // zstd:1 text, a small edit of it, the image, and noise zstd cannot help.
    let text: Vec<u8> = (0..9000u32)
        .flat_map(|i| {
            format!("line {} of {}\n", i.wrapping_mul(2654435761) % 9973, i / 7).into_bytes()
        })
        .collect();
    let mut edited = text.clone();
    edited[70_000..70_600].copy_from_slice(&IMAGE[2000..2600]);
    let noise: Vec<u8> = body().iter().rev().copied().collect();
    let raws: Vec<Vec<u8>> = vec![text, edited, body().to_vec(), noise];
    let hashes: Vec<_> = raws.iter().map(|r| hash_chunk(r)).collect();
    for raw in &raws {
        let packed = zstd::bulk::compress(raw, 1).unwrap();
        let (stored, flags) = match packed.len() < raw.len() {
            true => (packed, 1),
            false => (raw.clone(), 0),
        };
        store
            .put_chunks(vec![NewChunk {
                hash: hash_chunk(raw),
                stored,
                flags,
                len_raw: raw.len() as u32,
            }])
            .unwrap();
    }
    let table: Vec<String> = hashes.iter().map(cavs_hash::to_hex).collect();
    store
        .publish_asset(&AssetRecord {
            name: "a".into(),
            asset_uuid: String::new(),
            tracks: vec![StoreTrack {
                track_id: 1,
                kind: 3,
                codec: String::new(),
                name: String::new(),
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
        })
        .unwrap();
    assert_eq!(store.stats().delta_chunks, 1);

    let opts = RecompressOptions::default();
    let before = store.stats().stored_bytes;
    let dry = RecompressOptions {
        dry_run: true,
        ..opts.clone()
    };
    let would = store.recompress(&dry, &|_| false).unwrap();
    assert_eq!(store.stats().stored_bytes, before);
    let did = store.recompress(&opts, &|h| *h == hashes[3]).unwrap();
    assert_eq!(did.jpeg_chunks, 1);
    assert_eq!((would.chunks_examined, did.chunks_examined), (4, 3));
    assert_eq!(would.bytes_after, did.bytes_after);
    assert_eq!(
        store.stats().stored_bytes,
        before - did.bytes_before + did.bytes_after
    );

    drop(store);
    let mut store = GlobalStore::open(dir.path()).unwrap();
    store.gc(0).unwrap();
    assert_eq!(store.verify().unwrap(), 4);
    for (raw, hash) in raws.iter().zip(&hashes) {
        assert_eq!(&store.read_chunk_raw(hash).unwrap(), raw);
        let (_, flags, _) = store.read_chunk_standalone(hash).unwrap();
        assert!(flags & !1 == 0);
    }
    let image = store.chunk_info(&hashes[2]).unwrap();
    assert_eq!(image.flags, FLAG_JPEG);
    assert_eq!(store.chunk_location(&hashes[2]), None);
    assert_eq!(store.standalone_info(&hashes[2]).unwrap().unwrap().flags, 0);
    let edit = store.chunk_info(&hashes[1]).unwrap();
    assert!(edit.flags & FLAG_DELTA != 0);
    // Nothing left to gain.
    let again = store.recompress(&opts, &|_| false).unwrap();
    assert_eq!(again.chunks_recompressed, 0);
}
