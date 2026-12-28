//! Whatever a container claims about itself, cutting it must never panic, OOM
//! or loop, and the pieces must be the input: contiguous, non-empty, complete.
#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Some(ranges) = cavs_chunker::split_media(data) {
        let mut at = 0;
        for r in &ranges {
            assert_eq!(r.start, at);
            assert!(r.end > r.start);
            at = r.end;
        }
        assert_eq!(at, data.len());
    }
});
