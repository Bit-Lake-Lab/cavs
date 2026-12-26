//! Post-quantum key exchange against a real server on the internet.
//!
//! Cloudflare's trace endpoint reports the key exchange group of the
//! connection it was asked over (`kex=`). Needs network access, so it only
//! runs by hand:
//!
//! ```text
//! cargo test -p cavs-fetch --test live_tls -- --ignored --nocapture
//! ```

#[test]
#[ignore = "reaches www.cloudflare.com; run it by hand"]
fn http_agent_negotiates_x25519mlkem768_with_cloudflare() {
    let body = cavs_fetch::http_agent()
        .get("https://www.cloudflare.com/cdn-cgi/trace")
        .call()
        .expect("GET /cdn-cgi/trace")
        .into_body()
        .read_to_string()
        .expect("reading the trace");
    println!("{body}");
    let kex = body.lines().find_map(|line| line.strip_prefix("kex="));
    assert_eq!(kex, Some("X25519MLKEM768"), "trace:\n{body}");
}
