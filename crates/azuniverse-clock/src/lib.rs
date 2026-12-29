//! Injectable time for the `az*` emulator family.
//!
//! Products read time through [`Clock`] so expiry, visibility, lease and
//! signature-validity behavior can be tested without wall-clock sleeps.
//! [`SystemClock`] reads real time. [`TestClock`] adds a shared, signed
//! millisecond offset and can be set, advanced, frozen, resumed and reset.
//! [`parse_instant`] and [`parse_duration`] parse the ISO-8601 forms used by
//! `--test-clock <ISO8601>` and clock-advance requests.
//! [`answer_clock_request`] is the text side of the shared `/clock` admin routes;
//! `azuniverse-runtime` offers it to products with the access checks it needs.
//!
//! The crate has no HTTP types and knows nothing about services or persistence. Semantics are
//! extracted from Azuifer's `src/clock.rs` (`MIT OR Apache-2.0`). Time is read
//! through Microsoft Oxidizer's [`tick`], as in Azuifer v0.4.0's
//! `azuifer-core` clock; the `test-util` feature exposes
//! [`TestClock::controlled`] over a [`tick::ClockControl`].
//!
//! ```
//! use azuniverse_clock::{Clock, TestClock, parse_duration, parse_instant};
//!
//! # fn main() -> Result<(), azuniverse_clock::ParseError> {
//! let clock = TestClock::frozen(parse_instant("2026-01-01T00:00:00Z")?);
//! let expires_at = clock.now_millis() + 1_000;
//! clock.advance(parse_duration("PT999MS")?);
//! assert!(clock.now_millis() < expires_at);
//! clock.advance(parse_duration("PT0.001S")?);
//! assert_eq!(clock.now_millis(), expires_at);
//! # Ok(())
//! # }
//! ```

mod iso8601;
mod requests;
mod rfc3339;
mod test_clock;

use std::fmt;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub use iso8601::{ParseError, parse_duration, parse_instant};
pub use requests::{CLOCK_PATHS, ClockReply, answer_clock_request};
pub use rfc3339::rfc3339_millis;
pub use test_clock::{ClockState, TestClock};
pub use tick;

/// Earliest instant a [`TestClock`] reports: `1601-01-01T00:00:00Z`, in Unix
/// milliseconds. It is representable as a [`SystemTime`] on every supported
/// platform, so clamped results are identical on Linux, macOS and Windows.
pub const PORTABLE_MIN_MILLIS: i64 = -11_644_473_600_000;

/// Latest instant a [`TestClock`] reports: `9999-12-31T23:59:59.999Z`, in Unix
/// milliseconds.
pub const PORTABLE_MAX_MILLIS: i64 = 253_402_300_799_999;

/// A source of the current time.
pub trait Clock: Send + Sync {
    /// The current instant.
    fn now(&self) -> SystemTime;

    /// The current instant as Unix milliseconds, the form products persist.
    fn now_millis(&self) -> i64 {
        to_unix_millis(self.now())
    }
}

/// Real wall-clock time, read through [`tick::SimpleClock::new_system`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SystemClock;

impl Clock for SystemClock {
    #[expect(
        clippy::disallowed_methods,
        reason = "SystemClock is the platform's injected source of host wall-clock time"
    )]
    fn now(&self) -> SystemTime {
        tick::SimpleClock::new_system().system_time()
    }
}

/// A `tick` clock: operating-system time, or, with the `test-util` feature,
/// time driven by a [`tick::ClockControl`].
impl Clock for tick::SimpleClock {
    fn now(&self) -> SystemTime {
        self.system_time()
    }
}

/// Converts an instant to Unix milliseconds, truncating toward zero and
/// saturating at `i64::MAX` / `-i64::MAX`.
pub fn to_unix_millis(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(after) => i64::try_from(after.as_millis()).unwrap_or(i64::MAX),
        Err(before) => -i64::try_from(before.duration().as_millis()).unwrap_or(i64::MAX),
    }
}

/// Converts Unix milliseconds to an instant; the inverse of [`to_unix_millis`].
///
/// # Errors
///
/// Returns [`OutOfRangeError`] if this platform's [`SystemTime`] cannot
/// represent the instant.
pub fn from_unix_millis(millis: i64) -> Result<SystemTime, OutOfRangeError> {
    let shift = Duration::from_millis(millis.unsigned_abs());
    if millis >= 0 {
        UNIX_EPOCH.checked_add(shift)
    } else {
        UNIX_EPOCH.checked_sub(shift)
    }
    .ok_or(OutOfRangeError)
}

/// Clamps Unix milliseconds to the portable range and converts them.
pub(crate) fn portable_from_millis(millis: i64) -> SystemTime {
    let clamped = millis.clamp(PORTABLE_MIN_MILLIS, PORTABLE_MAX_MILLIS);
    // Every supported platform represents the portable range, so the epoch
    // fallback is unreachable in practice and avoids a panic path.
    from_unix_millis(clamped).unwrap_or(UNIX_EPOCH)
}

/// An instant cannot be represented by [`SystemTime`] on this platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutOfRangeError;

impl fmt::Display for OutOfRangeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("instant is out of the representable range")
    }
}

impl std::error::Error for OutOfRangeError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn millis_round_trip_on_both_sides_of_the_epoch() -> Result<(), OutOfRangeError> {
        for millis in [1_700_000_000_123, 1, 0, -1, -5] {
            assert_eq!(to_unix_millis(from_unix_millis(millis)?), millis);
        }
        Ok(())
    }

    #[test]
    fn conversion_truncates_submillisecond_parts_toward_zero() {
        let fraction = Duration::from_nanos(1_999_999);
        assert_eq!(to_unix_millis(UNIX_EPOCH + fraction), 1);
        assert_eq!(to_unix_millis(UNIX_EPOCH - fraction), -1);
    }

    #[test]
    fn portable_bounds_are_representable_and_clamped() -> Result<(), OutOfRangeError> {
        for bound in [PORTABLE_MIN_MILLIS, PORTABLE_MAX_MILLIS] {
            assert_eq!(to_unix_millis(from_unix_millis(bound)?), bound);
        }
        assert_eq!(
            to_unix_millis(portable_from_millis(i64::MAX)),
            PORTABLE_MAX_MILLIS
        );
        assert_eq!(
            to_unix_millis(portable_from_millis(i64::MIN)),
            PORTABLE_MIN_MILLIS
        );
        Ok(())
    }

    #[test]
    fn out_of_range_error_describes_the_failure() {
        assert_eq!(
            OutOfRangeError.to_string(),
            "instant is out of the representable range"
        );
    }

    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "checks SystemClock against the host clock it wraps"
    )]
    fn system_clock_reports_consistent_millis() {
        let clock = SystemClock;
        let before = to_unix_millis(SystemTime::now());
        let read = clock.now_millis();
        let after = to_unix_millis(SystemTime::now());
        assert!((before..=after).contains(&read));
    }
}
