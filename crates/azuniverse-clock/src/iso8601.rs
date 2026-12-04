use std::fmt;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::{PORTABLE_MAX_MILLIS, PORTABLE_MIN_MILLIS};

/// Why ISO-8601 text was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ParseError {
    /// The input did not match the grammar at byte offset `at`.
    Syntax {
        /// Byte offset of the unexpected input or end of input.
        at: usize,
        /// What the parser expected there.
        expected: &'static str,
    },
    /// A calendar or clock field is outside its valid range.
    FieldOutOfRange {
        /// The field name, such as `"month"`.
        field: &'static str,
    },
    /// A calendar-dependent duration unit (years, months or weeks).
    UnsupportedDesignator {
        /// The rejected designator.
        designator: char,
    },
    /// A duration exceeds [`Duration::MAX`].
    Overflow,
    /// An instant is outside the portable range
    /// [`PORTABLE_MIN_MILLIS`]..=[`PORTABLE_MAX_MILLIS`].
    InstantOutOfRange,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax { at, expected } => write!(f, "expected {expected} at byte {at}"),
            Self::FieldOutOfRange { field } => write!(f, "{field} is out of range"),
            Self::UnsupportedDesignator { designator } => write!(
                f,
                "unsupported duration designator '{designator}'; \
                 use days, hours, minutes, seconds or milliseconds"
            ),
            Self::Overflow => f.write_str("duration is too large"),
            Self::InstantOutOfRange => {
                f.write_str("instant is outside 1601-01-01T00:00:00Z to 9999-12-31T23:59:59.999Z")
            }
        }
    }
}

impl std::error::Error for ParseError {}

/// Parses an RFC 3339 instant, such as `2026-01-02T03:04:05.678Z` or
/// `2026-01-02T13:04:05+10:00`, as used by `--test-clock <ISO8601>`.
///
/// A `Z` or numeric UTC offset is required. Fractional seconds keep up to
/// nanosecond precision; further digits are truncated. Leap seconds are
/// rejected.
///
/// # Errors
///
/// Returns [`ParseError`] for malformed text, invalid fields, or an instant
/// outside the portable range.
pub fn parse_instant(input: &str) -> Result<SystemTime, ParseError> {
    let mut cursor = Cursor::new(input);
    let year = cursor.fixed(4, "four-digit year")?;
    cursor.consume_byte(b'-', "'-'")?;
    let month = cursor.fixed(2, "two-digit month")?;
    cursor.consume_byte(b'-', "'-'")?;
    let day = cursor.fixed(2, "two-digit day")?;
    if !(cursor.eat(b'T') || cursor.eat(b't')) {
        return Err(cursor.error("'T'"));
    }
    let hour = cursor.fixed(2, "two-digit hour")?;
    cursor.consume_byte(b':', "':'")?;
    let minute = cursor.fixed(2, "two-digit minute")?;
    cursor.consume_byte(b':', "':'")?;
    let second = cursor.fixed(2, "two-digit second")?;
    let nanos = if cursor.eat(b'.') {
        let digits = cursor.digits();
        if digits.is_empty() {
            return Err(cursor.error("fraction digits"));
        }
        fraction_nanos(digits)
    } else {
        0
    };
    let offset_seconds = utc_offset_seconds(&mut cursor)?;
    cursor.finish()?;

    check(month, 1..=12, "month")?;
    check(day, 1..=days_in_month(year, month), "day")?;
    check(hour, 0..=23, "hour")?;
    check(minute, 0..=59, "minute")?;
    check(second, 0..=59, "second")?;

    let seconds = days_from_civil(year, month, day) * 86_400 + hour * 3_600 + minute * 60 + second
        - offset_seconds;
    let millis = seconds * 1_000 + i64::from(nanos / 1_000_000);
    if !(PORTABLE_MIN_MILLIS..=PORTABLE_MAX_MILLIS).contains(&millis) {
        return Err(ParseError::InstantOutOfRange);
    }
    let whole = Duration::from_secs(seconds.unsigned_abs());
    if seconds >= 0 {
        UNIX_EPOCH.checked_add(whole)
    } else {
        UNIX_EPOCH.checked_sub(whole)
    }
    .and_then(|time| time.checked_add(Duration::from_nanos(u64::from(nanos))))
    .ok_or(ParseError::InstantOutOfRange)
}

/// Parses an ISO-8601 duration such as `PT1H`, `PT30S`, `PT1.5S` or `P1DT2H`,
/// as used by clock-advance requests.
///
/// Supported designators are days (`D`) and, after `T`, hours (`H`), minutes
/// (`M`), seconds (`S`, optionally fractional) and the `MS` milliseconds
/// extension, as in `PT500MS`. Each appears at most once, in that order.
/// Years, months and weeks are rejected because their length depends on the
/// calendar. Signs and lowercase designators are not accepted.
///
/// # Errors
///
/// Returns [`ParseError`] for malformed text, calendar-dependent units or a
/// total that overflows [`Duration`].
pub fn parse_duration(input: &str) -> Result<Duration, ParseError> {
    let mut cursor = Cursor::new(input);
    cursor.consume_byte(b'P', "'P'")?;
    let mut total = Duration::ZERO;
    let mut in_time = false;
    let mut last_rank = 0;
    while cursor.peek().is_some() {
        if !in_time && cursor.eat(b'T') {
            in_time = true;
            continue;
        }
        let whole = cursor.digits();
        if whole.is_empty() {
            return Err(cursor.error("a number"));
        }
        let fraction_at = cursor.pos;
        let fraction = if cursor.eat(b'.') {
            let digits = cursor.digits();
            if digits.is_empty() {
                return Err(cursor.error("fraction digits"));
            }
            Some(digits)
        } else {
            None
        };
        let designator_at = cursor.pos;
        let designator = cursor.next();
        let rank = match (in_time, designator) {
            (false, Some(b'D')) => 1,
            (false, Some(unit @ (b'Y' | b'M' | b'W'))) => {
                return Err(ParseError::UnsupportedDesignator {
                    designator: char::from(unit),
                });
            }
            (true, Some(b'H')) => 2,
            (true, Some(b'M')) if cursor.eat(b'S') => 5,
            (true, Some(b'M')) => 3,
            (true, Some(b'S')) => 4,
            _ => return Err(syntax(designator_at, "a duration designator")),
        };
        if rank <= last_rank {
            return Err(syntax(
                designator_at,
                "designators in order without repeats",
            ));
        }
        if fraction.is_some() && rank != 4 {
            return Err(syntax(
                fraction_at,
                "a designator; only seconds take a fraction",
            ));
        }
        last_rank = rank;
        let value = parse_u64(whole).ok_or(ParseError::Overflow)?;
        let part = match rank {
            1 => seconds_of(value, 86_400)?,
            2 => seconds_of(value, 3_600)?,
            3 => seconds_of(value, 60)?,
            4 => Duration::new(value, fraction.map_or(0, fraction_nanos)),
            _ => Duration::from_millis(value),
        };
        total = total.checked_add(part).ok_or(ParseError::Overflow)?;
    }
    if last_rank == 0 || (in_time && last_rank < 2) {
        return Err(cursor.error("a duration component"));
    }
    Ok(total)
}

fn utc_offset_seconds(cursor: &mut Cursor<'_>) -> Result<i64, ParseError> {
    if cursor.eat(b'Z') || cursor.eat(b'z') {
        return Ok(0);
    }
    let sign = if cursor.eat(b'+') {
        1
    } else if cursor.eat(b'-') {
        -1
    } else {
        return Err(cursor.error("'Z' or a UTC offset"));
    };
    let hours = cursor.fixed(2, "two-digit offset hour")?;
    cursor.consume_byte(b':', "':'")?;
    let minutes = cursor.fixed(2, "two-digit offset minute")?;
    check(hours, 0..=23, "offset hour")?;
    check(minutes, 0..=59, "offset minute")?;
    Ok(sign * (hours * 3_600 + minutes * 60))
}

fn check(
    value: i64,
    range: std::ops::RangeInclusive<i64>,
    field: &'static str,
) -> Result<(), ParseError> {
    if range.contains(&value) {
        Ok(())
    } else {
        Err(ParseError::FieldOutOfRange { field })
    }
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days since 1970-01-01 in the proleptic Gregorian calendar, from Howard
/// Hinnant's public-domain `days_from_civil` algorithm.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// Nanoseconds from fraction digits, truncating beyond nine digits.
fn fraction_nanos(digits: &[u8]) -> u32 {
    (0..9).fold(0, |nanos, index| {
        nanos * 10 + digits.get(index).map_or(0, |digit| u32::from(digit - b'0'))
    })
}

fn parse_u64(digits: &[u8]) -> Option<u64> {
    digits.iter().try_fold(0_u64, |value, digit| {
        value.checked_mul(10)?.checked_add(u64::from(digit - b'0'))
    })
}

fn seconds_of(value: u64, unit: u64) -> Result<Duration, ParseError> {
    value
        .checked_mul(unit)
        .map(Duration::from_secs)
        .ok_or(ParseError::Overflow)
}

fn syntax(at: usize, expected: &'static str) -> ParseError {
    ParseError::Syntax { at, expected }
}

struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn next(&mut self) -> Option<u8> {
        let byte = self.peek()?;
        self.pos += 1;
        Some(byte)
    }

    fn eat(&mut self, byte: u8) -> bool {
        let matched = self.peek() == Some(byte);
        if matched {
            self.pos += 1;
        }
        matched
    }

    fn consume_byte(&mut self, byte: u8, expected: &'static str) -> Result<(), ParseError> {
        if self.eat(byte) {
            Ok(())
        } else {
            Err(self.error(expected))
        }
    }

    fn digits(&mut self) -> &'a [u8] {
        let rest = self.bytes.get(self.pos..).unwrap_or_default();
        let len = rest.iter().take_while(|byte| byte.is_ascii_digit()).count();
        self.pos += len;
        rest.get(..len).unwrap_or_default()
    }

    fn fixed(&mut self, width: usize, expected: &'static str) -> Result<i64, ParseError> {
        let start = self.pos;
        let mut value = 0;
        for _ in 0..width {
            match self.peek() {
                Some(byte) if byte.is_ascii_digit() => {
                    value = value * 10 + i64::from(byte - b'0');
                    self.pos += 1;
                }
                _ => return Err(syntax(start, expected)),
            }
        }
        Ok(value)
    }

    fn finish(&self) -> Result<(), ParseError> {
        if self.peek().is_none() {
            Ok(())
        } else {
            Err(self.error("end of input"))
        }
    }

    fn error(&self, expected: &'static str) -> ParseError {
        syntax(self.pos, expected)
    }
}

#[cfg(test)]
#[path = "iso8601_tests.rs"]
mod tests;
