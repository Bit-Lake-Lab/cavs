//! Timestamps written to the database and sent to the frontend.
//!
//! Every stored timestamp is UTC with exactly six fractional digits, e.g.
//! `2026-12-26T22:50:00.123456Z`. The fixed width and the single offset make
//! text order the same as time order, so `ORDER BY created_at` sorts
//! correctly, and the string is still RFC 3339, so the frontend reads it with
//! `new Date(iso)`.
//!
//! Six digits (microseconds) is the finest resolution the system clock has on
//! every platform the app ships on: macOS counts microseconds, Windows 100 ns
//! ticks and Linux nanoseconds. So nothing macOS measured is thrown away, no
//! digits are made up, and the width is the same everywhere.

use jiff::{Timestamp, ZonedDateTime};

/// SQLite `GLOB` pattern matching the stored form, so already converted rows
/// can be skipped without reading them into Rust.
pub const SQL_GLOB: &str = "[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]T\
                            [0-9][0-9]:[0-9][0-9]:[0-9][0-9].[0-9][0-9][0-9][0-9][0-9][0-9]Z";

/// The current time in the stored form.
pub fn now_utc() -> String {
    format_utc(Timestamp::now())
}

/// Any RFC 3339 timestamp with an offset (`Z` or `±HH:MM`, any number of
/// fractional digits) in the stored form, or `None` if `value` is not one.
/// Fractional digits beyond the sixth are truncated.
pub fn normalize(value: &str) -> Option<String> {
    value.parse::<Timestamp>().ok().map(format_utc)
}

/// The local wall-clock time of day, e.g. `14:03:27`. For display only:
/// never store it.
pub fn local_time_of_day() -> String {
    ZonedDateTime::now().strftime("%H:%M:%S").to_string()
}

fn format_utc(ts: Timestamp) -> String {
    format!("{ts:.6}")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Length of a stored timestamp: `YYYY-MM-DDTHH:MM:SS.ffffffZ`.
    const LEN: usize = 27;

    fn is_stored_form(s: &str) -> bool {
        let b = s.as_bytes();
        b.len() == LEN
            && b.iter().enumerate().all(|(i, &c)| match i {
                4 | 7 => c == b'-',
                10 => c == b'T',
                13 | 16 => c == b':',
                19 => c == b'.',
                26 => c == b'Z',
                _ => c.is_ascii_digit(),
            })
    }

    #[test]
    fn now_is_fixed_width_utc() {
        let s = now_utc();
        assert!(is_stored_form(&s), "{s}");
        assert!(s.ends_with('Z'));
        let back: Timestamp = s.parse().unwrap();
        let drift = Timestamp::now().duration_since(back);
        assert!(drift.as_secs() < 60, "{s} is not now");
    }

    #[test]
    fn whole_seconds_keep_six_digits() {
        let ts = Timestamp::from_second(1_798_325_400).unwrap();
        assert_eq!(format_utc(ts), "2026-12-26T22:50:00.000000Z");
    }

    #[test]
    fn text_order_is_time_order() {
        let base = 1_798_325_400_i64;
        let mut stamps: Vec<Timestamp> = [
            (base, 0),
            (base, 1_000),            // 1 µs later
            (base, 999_999_000),      // last µs of the second
            (base + 1, 0),            // next second
            (base + 1, 100_000_000),  // .1
            (base + 1, 10_000_000),   // .01 sorts before .1
            (base - 86_400 * 400, 5), // over a year earlier
            (base + 86_400 * 365, 0), // a year later
            (0, 0),                   // the epoch
            (253_402_128_000, 0),     // 9999-12-30, near the end of the range
        ]
        .iter()
        .map(|&(s, ns)| Timestamp::new(s, ns).unwrap())
        .collect();
        let mut texts: Vec<String> = stamps.iter().copied().map(format_utc).collect();
        assert!(texts.iter().all(|t| is_stored_form(t)), "{texts:?}");
        stamps.sort();
        texts.sort();
        let sorted: Vec<String> = stamps.into_iter().map(format_utc).collect();
        assert_eq!(texts, sorted);
    }

    #[test]
    fn sql_glob_matches_the_stored_form() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        let matches = |s: &str| -> bool {
            conn.query_row("SELECT ?1 GLOB ?2", [s, SQL_GLOB], |r| r.get(0))
                .unwrap()
        };
        assert!(matches(&now_utc()));
        assert!(matches("2026-12-26T22:50:00.000000Z"));
        assert!(!matches("2026-12-26T22:50:00.000Z"));
        assert!(!matches("2026-12-26T22:50:00.000000+00:00"));
        assert!(!matches("2026-12-26T23:50:00.123456789+01:00"));
        assert!(!matches("2026-12-26T22:50:00.000000Zx"));
    }

    #[test]
    fn normalize_reads_any_offset_and_precision() {
        let cases = [
            ("2026-12-26T23:50:00+01:00", "2026-12-26T22:50:00.000000Z"),
            ("2026-12-26T23:50:00.5+01:00", "2026-12-26T22:50:00.500000Z"),
            (
                "2026-12-26T23:50:00.123+01:00",
                "2026-12-26T22:50:00.123000Z",
            ),
            (
                "2026-12-26T18:50:00.123456-04:00",
                "2026-12-26T22:50:00.123456Z",
            ),
            (
                "2026-12-27T04:20:00.123456789+05:30",
                "2026-12-26T22:50:00.123456Z",
            ),
            ("2026-12-26T22:50:00+00:00", "2026-12-26T22:50:00.000000Z"),
            ("2026-12-26T22:50:00Z", "2026-12-26T22:50:00.000000Z"),
            ("2026-12-26T22:50:00.123456Z", "2026-12-26T22:50:00.123456Z"),
        ];
        for (input, want) in cases {
            assert_eq!(normalize(input).as_deref(), Some(want), "{input}");
        }
    }

    #[test]
    fn normalize_rejects_what_is_not_an_instant() {
        for input in [
            "",
            "not a date",
            "2026-12-26",
            "2026-12-26T22:50:00", // no offset: the instant is unknown
            "2026-12-26 22:50",
        ] {
            assert_eq!(normalize(input), None, "{input:?}");
        }
    }

    #[test]
    fn local_time_of_day_is_hh_mm_ss() {
        let s = local_time_of_day();
        let b = s.as_bytes();
        assert_eq!(b.len(), 8, "{s}");
        assert!(b.iter().enumerate().all(|(i, &c)| if i == 2 || i == 5 {
            c == b':'
        } else {
            c.is_ascii_digit()
        }));
    }
}
