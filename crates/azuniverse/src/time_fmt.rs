/// Formats Unix milliseconds as an RFC 3339 UTC instant with millisecond precision.
pub fn rfc3339_millis(millis: i64) -> String {
    let days = millis.div_euclid(86_400_000);
    let of_day = millis.rem_euclid(86_400_000);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        of_day / 3_600_000,
        of_day / 60_000 % 60,
        of_day / 1_000 % 60,
        of_day % 1_000
    )
}

/// Howard Hinnant's days-to-civil conversion for the proleptic Gregorian calendar.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;
    use azuniverse_clock::{
        PORTABLE_MAX_MILLIS, PORTABLE_MIN_MILLIS, parse_instant, to_unix_millis,
    };

    #[test]
    fn formats_round_trip_through_the_parser() -> Result<(), azuniverse_clock::ParseError> {
        for millis in [
            0,
            -1,
            1,
            951_782_400_000,
            1_709_164_800_123,
            PORTABLE_MIN_MILLIS,
            PORTABLE_MAX_MILLIS,
        ] {
            let text = rfc3339_millis(millis);
            assert_eq!(to_unix_millis(parse_instant(&text)?), millis, "{text}");
        }
        assert_eq!(rfc3339_millis(-1), "1969-12-31T23:59:59.999Z");
        assert_eq!(rfc3339_millis(951_782_400_000), "2000-02-29T00:00:00.000Z");
        Ok(())
    }
}
