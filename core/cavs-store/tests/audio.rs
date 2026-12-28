//! Uncompressed audio stored as FLAC.

use cavs_hash::hash_chunk;
use cavs_store::audio::{self, FLAG_AUDIO};
use cavs_store::{AssetRecord, GlobalStore, NewChunk, RecompressOptions, StoreLayout, StoreTrack};

/// A few drifting tones over a little noise, as interleaved samples.
fn sound(samples: usize, channels: usize, width: usize, big_endian: bool) -> Vec<u8> {
    let mut noise = 7u32;
    let mut out = Vec::with_capacity(samples * channels * width);
    let scale = if width == 3 { 256.0 } else { 1.0 };
    for i in 0..samples {
        for c in 0..channels {
            noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let t = i as f64 / 44100.0;
            let tone = (t * 1382.0 + c as f64).sin() * 9000.0 + (t * 4100.0).sin() * 2500.0;
            let v = ((tone + (noise >> 27) as f64) * scale) as i32;
            match big_endian {
                true => out.extend_from_slice(&v.to_be_bytes()[4 - width..]),
                false => out.extend_from_slice(&v.to_le_bytes()[..width]),
            }
        }
    }
    out
}

fn wav(samples: usize) -> Vec<u8> {
    let data = sound(samples, 2, 2, false);
    let mut out = b"RIFF".to_vec();
    out.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x02\0");
    out.extend_from_slice(&44100u32.to_le_bytes());
    out.extend_from_slice(&176_400u32.to_le_bytes());
    out.extend_from_slice(b"\x04\0\x10\0data");
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&data);
    out
}

#[test]
fn audio_comes_back_whatever_its_layout_and_wherever_it_is_cut() {
    for width in [2, 3] {
        for channels in [1, 2] {
            for big_endian in [false, true] {
                let whole = sound(9000, channels, width, big_endian);
                for cut in 0..width * channels {
                    // Every length of head and of tail, not every pair.
                    let tail = width * channels - 1 - cut;
                    let raw = &whole[cut..whole.len() - tail];
                    let packed = zstd::bulk::compress(raw, 19).unwrap().len();
                    let coded = audio::encode(raw, packed).unwrap();
                    assert!(
                        coded.len() * 100 < packed * 90,
                        "{} of {packed}",
                        coded.len()
                    );
                    let len = raw.len() as u32;
                    assert_eq!(audio::decode(&coded, len).unwrap(), raw);
                    assert!(audio::decode(&coded, len - 1).is_err());
                    assert!(audio::decode(&coded, len + 1).is_err());
                }
            }
        }
    }
}

/// The last FLAC frame has a shortest length; around it, the samples left over
/// go with the tail.
#[test]
fn every_length_around_a_frame_comes_back() {
    let whole = sound(4096 * 2 + 40, 2, 2, false);
    for frames in (4090..4120).chain(8185..8232) {
        let raw = &whole[..frames * 4 + frames % 4];
        let coded = audio::encode(raw, raw.len()).unwrap();
        assert_eq!(audio::decode(&coded, raw.len() as u32).unwrap(), raw);
    }
}

#[test]
fn extreme_samples_come_back() {
    for width in [2usize, 3] {
        // Silence between runs of the largest and the smallest sample.
        let mut raw = vec![0u8; 60_000 * width];
        for (i, s) in raw.chunks_exact_mut(width).enumerate() {
            let top = match i / 700 % 4 {
                1 => 0x7f,
                3 => 0x80,
                _ => continue,
            };
            s.fill(if top == 0x7f { 0xff } else { 0 });
            s[width - 1] = top;
        }
        let coded = audio::encode(&raw, raw.len()).unwrap();
        assert_eq!(audio::decode(&coded, raw.len() as u32).unwrap(), raw);
    }
}

#[test]
fn what_is_not_audio_is_left_alone() {
    let text: Vec<u8> = (0..9000u32)
        .flat_map(|i| format!("line {} of {}\n", i.wrapping_mul(2_654_435_761), i).into_bytes())
        .collect();
    let mut state = 1u64;
    let noise: Vec<u8> = (0..100_000)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state as u8
        })
        .collect();
    for raw in [&text[..], &noise, b"", b"short", &[0u8; 3000]] {
        let packed = zstd::bulk::compress(raw, 19).unwrap().len();
        assert!(audio::encode(raw, packed.min(raw.len())).is_none());
    }
}

#[test]
fn damage_is_an_error_or_a_wrong_chunk_never_a_crash() {
    let raw = sound(9000, 2, 2, false);
    let coded = audio::encode(&raw[1..], raw.len()).unwrap();
    let len = raw.len() as u32 - 1;
    for at in (0..60).chain((60..coded.len()).step_by(97)) {
        for flip in [0x55, 0xff, 1] {
            let mut bad = coded.clone();
            bad[at] ^= flip;
            if let Ok(out) = audio::decode(&bad, len) {
                assert_eq!(out.len(), len as usize);
            }
        }
        assert!(audio::decode(&coded[..at], len).is_err());
    }
    assert!(audio::decode(&coded, u32::MAX).is_err());
}

#[test]
fn a_store_keeps_audio_as_flac_and_gives_it_to_any_client() {
    let dir = tempfile::tempdir().unwrap();
    let mut store =
        GlobalStore::open_with_layout(dir.path(), Some(StoreLayout::Packfiles)).unwrap();
    let file = wav(40_000);
    // Cut in the middle of a sample; the middle piece is byte-grouped, as Git
    // LFS uploads are. The last one is an edit of the first.
    let mut edited = file[..60_001].to_vec();
    edited[30_000..30_100].fill(9);
    let raws = [
        &file[..60_001],
        &file[60_001..110_003],
        &file[110_003..],
        &edited,
    ];
    let hashes: Vec<_> = raws.iter().map(|r| hash_chunk(r)).collect();
    for (i, raw) in raws.iter().enumerate() {
        let (bytes, flags) = match i {
            1 => (
                (0..4)
                    .flat_map(|k| raw.iter().skip(k).step_by(4).copied())
                    .collect(),
                3,
            ),
            _ => (raw.to_vec(), 1),
        };
        let chunk = NewChunk {
            hash: hashes[i],
            stored: zstd::bulk::compress(&bytes, 3).unwrap(),
            flags,
            len_raw: raw.len() as u32,
        };
        store.put_chunks(vec![chunk]).unwrap();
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

    let off = RecompressOptions {
        audio: false,
        dry_run: true,
        ..RecompressOptions::default()
    };
    assert_eq!(store.recompress(&off, &|_| false).unwrap().audio_chunks, 0);
    let opts = RecompressOptions::default();
    let did = store.recompress(&opts, &|_| false).unwrap();
    assert_eq!((did.audio_chunks, did.jpeg_chunks), (3, 0));
    assert!(did.bytes_after < did.bytes_before);

    drop(store);
    let mut store = GlobalStore::open(dir.path()).unwrap();
    store.gc(0).unwrap();
    assert_eq!(store.verify().unwrap(), 4);
    for (raw, hash) in raws.iter().zip(&hashes) {
        assert_eq!(&store.read_chunk_raw(hash).unwrap(), raw);
        let (_, flags, _) = store.read_chunk_standalone(hash).unwrap();
        assert_eq!(flags & !1, 0);
    }
    for hash in &hashes[..3] {
        assert_eq!(store.chunk_info(hash).unwrap().flags, FLAG_AUDIO);
        assert_eq!(store.chunk_location(hash), None);
        assert_eq!(store.standalone_info(hash).unwrap().unwrap().flags, 0);
    }
    let again = store.recompress(&opts, &|_| false).unwrap();
    assert_eq!(again.chunks_recompressed, 0);
}
