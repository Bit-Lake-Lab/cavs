//! Retry with exponential backoff and jitter (v0.5.0 hardening).
//!
//! Only transient failures are retried: transport errors (connection
//! reset, timeout, DNS) and 429/5xx responses. Anything the server meant
//! (404, 400, …) and anything that failed *verification* is never retried
//! unchanged — a hash mismatch on identical bytes stays a mismatch.

use anyhow::{anyhow, Result};
use cavs_proto::errors::ErrorCode;
use std::time::Duration;

pub const MAX_ATTEMPTS: u32 = 5;
const INITIAL_BACKOFF_MS: u64 = 250;
const MAX_BACKOFF_MS: u64 = 8_000;

/// Whether an HTTP failure is worth retrying unchanged.
///
/// A bad URL, a certificate that does not verify, a redirect loop or an
/// oversized body fails the same way every time, so those are not retried.
pub fn is_retryable(err: &ureq::Error) -> bool {
    match err {
        ureq::Error::StatusCode(code) => matches!(code, 429 | 500 | 502 | 503 | 504),
        ureq::Error::Io(_)
        | ureq::Error::Timeout(_)
        | ureq::Error::HostNotFound
        | ureq::Error::ConnectionFailed
        | ureq::Error::Protocol(_) => true,
        _ => false,
    }
}

/// Run `op` with up to [`MAX_ATTEMPTS`] tries and exponential backoff
/// (250 ms → 8 s, ±25% jitter). Exhausted retryable failures surface as
/// `CAVS-E-NETWORK`; non-retryable failures return immediately untouched.
pub fn with_retry<T>(
    what: &str,
    mut op: impl FnMut() -> std::result::Result<T, ureq::Error>,
) -> Result<T> {
    let mut backoff = INITIAL_BACKOFF_MS;
    let mut last: Option<ureq::Error> = None;
    for attempt in 1..=MAX_ATTEMPTS {
        match op() {
            Ok(v) => return Ok(v),
            Err(e) if is_retryable(&e) && attempt < MAX_ATTEMPTS => {
                let wait = jittered(backoff);
                eprintln!(
                    "[retry] {what}: {e} (attempt {attempt}/{MAX_ATTEMPTS}, retrying in {wait} ms)"
                );
                std::thread::sleep(Duration::from_millis(wait));
                backoff = (backoff * 2).min(MAX_BACKOFF_MS);
                last = Some(e);
            }
            Err(e) => {
                last = Some(e);
                break;
            }
        }
    }
    let e = last.expect("loop always records an error before breaking");
    if is_retryable(&e) {
        Err(anyhow!(ErrorCode::Network.msg(format!(
            "{what}: {e} (gave up after {MAX_ATTEMPTS} attempts)"
        ))))
    } else {
        Err(anyhow!("{what}: {e}"))
    }
}

/// ±25% jitter without a rand dependency: the clock's sub-second nanos are
/// plenty to de-synchronize a fleet of retrying clients.
fn jittered(base: u64) -> u64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64)
        .unwrap_or(0);
    let spread = (base / 2).max(1);
    base - base / 4 + nanos % spread
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jitter_stays_within_bounds() {
        for _ in 0..100 {
            let w = jittered(1000);
            assert!((750..1250).contains(&w), "{w}");
        }
    }

    #[test]
    fn non_retryable_fails_immediately() {
        let mut calls = 0;
        let r: Result<()> = with_retry("op", || {
            calls += 1;
            Err(ureq::Error::StatusCode(404))
        });
        assert!(r.is_err());
        assert_eq!(calls, 1);
        // A 404 is not a network failure: no CAVS-E-NETWORK tag.
        assert_eq!(
            cavs_proto::errors::error_code_of(&format!("{:#}", r.unwrap_err())),
            None
        );
    }

    #[test]
    fn retryable_retries_then_tags_network() {
        let mut calls = 0;
        let started = std::time::Instant::now();
        let r: Result<()> = with_retry("op", || {
            calls += 1;
            Err(ureq::Error::StatusCode(503))
        });
        assert_eq!(calls, MAX_ATTEMPTS);
        // Four backoffs of 250/500/1000/2000 ms, each jittered down to 75%.
        assert!(started.elapsed() >= Duration::from_millis(2812));
        assert_eq!(
            cavs_proto::errors::error_code_of(&format!("{:#}", r.unwrap_err())),
            Some(cavs_proto::errors::ErrorCode::Network)
        );
    }

    #[test]
    fn success_after_transient_failures() {
        let mut calls = 0;
        let r = with_retry("op", || {
            calls += 1;
            if calls < 3 {
                Err(ureq::Error::StatusCode(502))
            } else {
                Ok(42)
            }
        });
        assert_eq!(r.unwrap(), 42);
        assert_eq!(calls, 3);
    }

    #[test]
    fn transient_transport_errors_retry_and_permanent_ones_do_not() {
        assert!(is_retryable(&ureq::Error::ConnectionFailed));
        assert!(is_retryable(&ureq::Error::HostNotFound));
        assert!(is_retryable(&ureq::Error::Io(std::io::Error::from(
            std::io::ErrorKind::ConnectionReset
        ))));
        assert!(!is_retryable(&ureq::Error::BadUri("nope".into())));
        assert!(!is_retryable(&ureq::Error::TooManyRedirects));
        assert!(!is_retryable(&ureq::Error::BodyExceedsLimit(1)));
        assert!(!is_retryable(&ureq::Error::StatusCode(404)));
    }
}
