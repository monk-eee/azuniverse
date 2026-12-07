#![forbid(unsafe_code)]

//! Bolero property and fuzz targets for `azuniverse-clock` ISO-8601 parsers.
//!
//! Under ordinary `cargo test`, each target replays any saved corpus and runs a
//! bounded random pass (`PR_ITERATIONS`). Under `cargo bolero test`, Bolero
//! ignores `with_iterations` and runs coverage-guided fuzzing.

use std::time::Duration;

use azuniverse_clock::{
    PORTABLE_MAX_MILLIS, PORTABLE_MIN_MILLIS, from_unix_millis, parse_duration, parse_instant,
    to_unix_millis,
};

const PR_ITERATIONS: usize = 256;
const MAX_INPUT_LEN: usize = 4096;
const SENTINEL: &str = "UNTRUSTED_CLOCK_SENTINEL_9f8e7d6c";

fn format_utc_millis(millis: i64) -> String {
    let millis_i128 = i128::from(millis);
    let seconds = millis_i128.div_euclid(1_000);
    let subsecond = millis_i128.rem_euclid(1_000);
    let days = seconds.div_euclid(86_400);
    let rest = seconds.rem_euclid(86_400);

    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    };
    let year = year_of_era + era * 400 + i128::from(month <= 2);
    let hour = rest / 3_600;
    let minute = (rest % 3_600) / 60;
    let second = rest % 60;

    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{subsecond:03}Z")
}

fn verify_instant_round_trip(instant: std::time::SystemTime) {
    let millis = to_unix_millis(instant);
    assert!(
        (PORTABLE_MIN_MILLIS..=PORTABLE_MAX_MILLIS).contains(&millis),
        "parsed instant millis {millis} out of portable bounds"
    );
    let Ok(from_ms) = from_unix_millis(millis) else {
        panic!("portable millis {millis} must convert back to SystemTime");
    };
    assert_eq!(to_unix_millis(from_ms), millis);

    let formatted = format_utc_millis(millis);
    let Ok(reparsed) = parse_instant(&formatted) else {
        panic!("formatted portable instant {formatted} must parse back");
    };
    assert_eq!(to_unix_millis(reparsed), millis);
}

#[test]
fn fuzz_parse_instant() {
    let span = i128::from(PORTABLE_MAX_MILLIS) - i128::from(PORTABLE_MIN_MILLIS) + 1;
    bolero::check!()
        .with_iterations(PR_ITERATIONS)
        .with_max_len(MAX_INPUT_LEN)
        .for_each(|input: &[u8]| {
            if let Ok(text) = std::str::from_utf8(input) {
                match parse_instant(text) {
                    Ok(instant) => verify_instant_round_trip(instant),
                    Err(err) => {
                        let rendered = err.to_string();
                        assert!(!rendered.is_empty());
                    }
                }
                let tainted = format!("{text}{SENTINEL}");
                if let Err(err) = parse_instant(&tainted) {
                    assert!(!err.to_string().contains(SENTINEL));
                }
            }

            if let Some(chunk) = input.get(..8)
                && let Ok(bytes) = <[u8; 8]>::try_from(chunk)
            {
                let raw = i128::from(i64::from_le_bytes(bytes));
                let millis = i64::try_from(i128::from(PORTABLE_MIN_MILLIS) + raw.rem_euclid(span))
                    .unwrap_or(0);
                let formatted = format_utc_millis(millis);
                let Ok(parsed) = parse_instant(&formatted) else {
                    panic!("in-range RFC 3339 instant {formatted} must parse");
                };
                verify_instant_round_trip(parsed);
                assert_eq!(to_unix_millis(parsed), millis);
            }
        });
}

#[test]
fn fuzz_parse_duration() {
    bolero::check!()
        .with_iterations(PR_ITERATIONS)
        .with_max_len(MAX_INPUT_LEN)
        .for_each(|input: &[u8]| {
            if let Ok(text) = std::str::from_utf8(input) {
                match parse_duration(text) {
                    Ok(duration) => {
                        assert!(duration <= Duration::MAX);
                        let canonical =
                            format!("PT{}.{:09}S", duration.as_secs(), duration.subsec_nanos());
                        assert_eq!(parse_duration(&canonical), Ok(duration));
                    }
                    Err(err) => {
                        let rendered = err.to_string();
                        assert!(!rendered.is_empty());
                    }
                }
                for tainted in [
                    format!("{text}{SENTINEL}"),
                    format!("P1D{text}{SENTINEL}"),
                    format!("PT{text}{SENTINEL}"),
                ] {
                    if let Err(err) = parse_duration(&tainted) {
                        let rendered = err.to_string();
                        assert!(
                            !rendered.contains(SENTINEL),
                            "ParseError leaked untrusted input: {rendered}"
                        );
                    }
                }
            }

            if let Some(chunk) = input.get(..12)
                && let Ok(sec_bytes) = <[u8; 8]>::try_from(&chunk[..8])
                && let Ok(nano_bytes) = <[u8; 4]>::try_from(&chunk[8..12])
            {
                let secs = u64::from_le_bytes(sec_bytes);
                let nanos = u32::from_le_bytes(nano_bytes) % 1_000_000_000;
                let expected = Duration::new(secs, nanos);
                let formatted = format!("PT{secs}.{nanos:09}S");
                assert_eq!(parse_duration(&formatted), Ok(expected));
            }
        });
}
