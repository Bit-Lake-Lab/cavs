//! A stored audio chunk may hold anything: decoding it must give the length
//! the ledger says or an error, and what is coded must come back.
#![no_main]
use cavs_store::audio;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((len, rest)) = data.split_first_chunk::<3>() else {
        return;
    };
    let len = u32::from_le_bytes([len[0], len[1], len[2], 0]);
    if let Ok(raw) = audio::decode(rest, len) {
        assert_eq!(raw.len(), len as usize);
    }
    if let Some(stored) = audio::encode(rest, usize::MAX) {
        assert_eq!(audio::decode(&stored, rest.len() as u32).unwrap(), rest);
    }
});
