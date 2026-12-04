use super::*;
use crate::to_unix_millis;

fn millis(input: &str) -> Result<i64, ParseError> {
    parse_instant(input).map(to_unix_millis)
}

fn duration_millis(input: &str) -> Result<u128, ParseError> {
    parse_duration(input).map(|duration| duration.as_millis())
}

#[test]
fn instants_parse_in_utc_with_millisecond_precision() {
    assert_eq!(millis("1970-01-01T00:00:00Z"), Ok(0));
    assert_eq!(millis("1970-01-01T00:00:00.001Z"), Ok(1));
    assert_eq!(millis("1969-12-31T23:59:59.999Z"), Ok(-1));
    assert_eq!(millis("2023-11-14T22:13:20.123Z"), Ok(1_700_000_000_123));
    assert_eq!(millis("2023-11-14t22:13:20.123z"), Ok(1_700_000_000_123));
}

#[test]
fn instants_apply_utc_offsets() {
    let utc = millis("2026-01-02T03:04:05Z");
    assert_eq!(millis("2026-01-02T13:04:05+10:00"), utc);
    assert_eq!(millis("2026-01-01T21:34:05-05:30"), utc);
    assert_eq!(millis("2026-01-02T03:04:05-00:00"), utc);
}

#[test]
fn instant_fractions_keep_nanoseconds_and_truncate_extra_digits() -> Result<(), ParseError> {
    let epoch = UNIX_EPOCH;
    assert_eq!(
        parse_instant("1970-01-01T00:00:00.5Z")?,
        epoch + Duration::from_millis(500)
    );
    assert_eq!(
        parse_instant("1970-01-01T00:00:00.1234567899Z")?,
        epoch + Duration::from_nanos(123_456_789)
    );
    assert_eq!(
        parse_instant("1969-12-31T23:59:59.0005Z")?,
        epoch - Duration::from_nanos(999_500_000)
    );
    Ok(())
}

#[test]
fn calendar_rules_are_enforced() {
    assert_eq!(millis("2024-02-29T00:00:00Z"), Ok(1_709_164_800_000));
    assert_eq!(millis("2000-02-29T00:00:00Z"), Ok(951_782_400_000));
    let day = Err(ParseError::FieldOutOfRange { field: "day" });
    assert_eq!(millis("2023-02-29T00:00:00Z"), day);
    assert_eq!(millis("1900-02-29T00:00:00Z"), day);
    assert_eq!(millis("2026-04-31T00:00:00Z"), day);
    assert_eq!(millis("2026-01-00T00:00:00Z"), day);
    for (input, field) in [
        ("2026-00-01T00:00:00Z", "month"),
        ("2026-13-01T00:00:00Z", "month"),
        ("2026-01-01T24:00:00Z", "hour"),
        ("2026-01-01T00:60:00Z", "minute"),
        ("2016-12-31T23:59:60Z", "second"),
        ("2026-01-01T00:00:00+24:00", "offset hour"),
        ("2026-01-01T00:00:00+00:60", "offset minute"),
    ] {
        assert_eq!(
            millis(input),
            Err(ParseError::FieldOutOfRange { field }),
            "{input}"
        );
    }
}

#[test]
fn instants_outside_the_portable_range_are_rejected() {
    assert_eq!(millis("1601-01-01T00:00:00Z"), Ok(PORTABLE_MIN_MILLIS));
    assert_eq!(millis("9999-12-31T23:59:59.999Z"), Ok(PORTABLE_MAX_MILLIS));
    for input in [
        "1600-12-31T23:59:59.999Z",
        "1601-01-01T00:00:00+00:01",
        "0000-01-01T00:00:00Z",
        "9999-12-31T23:59:59-00:01",
    ] {
        assert_eq!(millis(input), Err(ParseError::InstantOutOfRange), "{input}");
    }
}

#[test]
fn fractions_count_toward_the_portable_range_in_whole_milliseconds() {
    // Subtracting the fraction would push this below the minimum.
    assert_eq!(
        millis("1601-01-01T00:00:00.5Z"),
        Ok(PORTABLE_MIN_MILLIS + 500)
    );
    assert_eq!(
        millis("1601-01-01T00:00:00.001Z"),
        Ok(PORTABLE_MIN_MILLIS + 1)
    );
    // Sub-millisecond digits must not be read as whole milliseconds.
    assert_eq!(
        millis("9999-12-31T23:59:59.000999999Z"),
        Ok(PORTABLE_MAX_MILLIS - 999)
    );
    assert_eq!(
        millis("9999-12-31T23:59:59.9999999Z"),
        Ok(PORTABLE_MAX_MILLIS)
    );
    assert_eq!(
        millis("1600-12-31T23:59:59.999999999Z"),
        Err(ParseError::InstantOutOfRange)
    );
}

#[test]
fn fraction_digits_are_consumed_up_to_the_first_non_digit() {
    assert_eq!(
        parse_instant("1970-01-01T00:00:00.25+00:00"),
        Ok(UNIX_EPOCH + Duration::from_millis(250))
    );
    assert_eq!(
        millis("1970-01-01T00:00:00.12x"),
        Err(ParseError::Syntax {
            at: 22,
            expected: "'Z' or a UTC offset"
        })
    );
}

#[test]
fn malformed_instants_report_where_parsing_stopped() {
    for (input, at) in [
        ("", 0),
        ("26-01-01T00:00:00Z", 0),
        ("2026/01/01T00:00:00Z", 4),
        ("2026-01-01 00:00:00Z", 10),
        ("2026-01-01T00:00:00", 19),
        ("2026-01-01T00:00:00.Z", 20),
        ("2026-01-01T00:00:00+1000", 22),
        ("2026-01-01T00:00:00Z ", 20),
        ("2026-01-01T00:00Z", 16),
        ("２026-01-01T00:00:00Z", 0),
    ] {
        assert!(
            matches!(millis(input), Err(ParseError::Syntax { at: actual, .. }) if actual == at),
            "{input}: {:?}",
            millis(input)
        );
    }
}

#[test]
fn durations_parse_each_supported_designator() {
    for (input, expected) in [
        ("PT0S", 0),
        ("PT500MS", 500),
        ("PT30S", 30_000),
        ("PT1M", 60_000),
        ("PT1H", 3_600_000),
        ("P1D", 86_400_000),
        ("P1DT2H3M4.5S", 93_784_500),
        ("PT1S500MS", 1_500),
        ("PT1.5S", 1_500),
        ("PT0.001S", 1),
        ("PT90M", 5_400_000),
    ] {
        assert_eq!(duration_millis(input), Ok(expected), "{input}");
    }
    assert_eq!(
        parse_duration("PT0.000000001S"),
        Ok(Duration::from_nanos(1))
    );
    assert_eq!(
        parse_duration("PT0.0000000019S"),
        Ok(Duration::from_nanos(1))
    );
}

#[test]
fn calendar_dependent_duration_units_are_unsupported() {
    for (input, designator) in [("P1Y", 'Y'), ("P1M", 'M'), ("P1W", 'W')] {
        assert_eq!(
            parse_duration(input),
            Err(ParseError::UnsupportedDesignator { designator }),
            "{input}"
        );
    }
}

#[test]
fn malformed_durations_are_rejected_with_positions() {
    for (input, at) in [
        ("", 0),
        ("1H", 0),
        ("-PT1S", 0),
        ("P", 1),
        ("PT", 2),
        ("P1DT", 4),
        ("PT1", 3),
        ("PTS", 2),
        ("pt1s", 0),
        ("PT1h", 3),
        ("P1H", 2),
        ("PT1D", 3),
        ("PT1S1H", 5),
        ("PT1H1H", 5),
        ("PT1MS1S", 6),
        ("PT1.5H", 3),
        ("PT1.S", 4),
        ("PT.5S", 2),
        ("PTT1S", 2),
        ("PT1S ", 4),
        ("PT1500msX", 6),
    ] {
        assert!(
            matches!(parse_duration(input), Err(ParseError::Syntax { at: actual, .. }) if actual == at),
            "{input}: {:?}",
            parse_duration(input)
        );
    }
}

#[test]
fn oversized_durations_overflow_instead_of_wrapping() {
    assert_eq!(
        parse_duration("PT18446744073709551616S"),
        Err(ParseError::Overflow)
    );
    assert_eq!(
        parse_duration("P18446744073709551615D"),
        Err(ParseError::Overflow)
    );
    assert_eq!(
        parse_duration("PT18446744073709551615.9995S1MS"),
        Err(ParseError::Overflow)
    );
    assert_eq!(
        parse_duration("PT18446744073709551615.999999999S"),
        Ok(Duration::MAX)
    );
}

#[test]
fn errors_describe_the_problem_without_echoing_input() {
    let rendered = [
        ParseError::Syntax {
            at: 3,
            expected: "'P'",
        }
        .to_string(),
        ParseError::FieldOutOfRange { field: "month" }.to_string(),
        ParseError::UnsupportedDesignator { designator: 'Y' }.to_string(),
        ParseError::Overflow.to_string(),
        ParseError::InstantOutOfRange.to_string(),
    ];
    assert_eq!(rendered[0], "expected 'P' at byte 3");
    assert_eq!(rendered[1], "month is out of range");
    assert!(rendered[2].starts_with("unsupported duration designator 'Y'"));
    assert!(rendered.iter().all(|message| !message.is_empty()));
}
