//! Adapted from Azuifer's `src/request_log.rs` at 1cfb1c0368d561f20471798c17501e96d94a3efc.

use std::{
    collections::VecDeque,
    error::Error,
    fmt,
    sync::Mutex,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde::Serialize;

use crate::Redactor;

pub const MAX_ENTRIES: usize = 10_000;
/// Maximum UTF-8 bytes retained per text field, including the truncation marker.
pub const MAX_TEXT: usize = 1024;
const DEFAULT_LIMIT: usize = 100;

/// One recorded request. Text is already redacted and bounded.
#[derive(Clone, Debug, Serialize)]
pub struct Entry {
    pub sequence: u64,
    pub timestamp: String,
    pub request_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub client_request_id: String,
    pub service: String,
    pub operation: String,
    pub method: String,
    pub path: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub query: String,
    pub status: u16,
    pub error_code: Option<String>,
    pub duration_ms: f64,
}

/// The metadata available after a request has completed. Query is supplied without `?`.
pub struct Seen<'a> {
    pub service: &'a str,
    pub operation: &'a str,
    pub method: &'a str,
    pub path: &'a str,
    pub query: &'a str,
    pub request_id: &'a str,
    pub client_request_id: &'a str,
    pub status: u16,
    pub error_code: &'a str,
    pub elapsed: Duration,
}

#[derive(Default)]
struct Inner {
    recorded: u64,
    entries: VecDeque<Entry>,
}

/// Thread-safe FIFO request log with a fixed capacity and mandatory redaction.
pub struct RequestLog {
    capacity: usize,
    redactor: Redactor,
    inner: Mutex<Inner>,
}

impl RequestLog {
    /// A zero capacity disables recording. Capacities above [`MAX_ENTRIES`] are rejected.
    pub fn new(capacity: usize, redactor: Redactor) -> Result<Self, RequestLogError> {
        if capacity > MAX_ENTRIES {
            return Err(RequestLogError::CapacityExceeded);
        }
        Ok(Self {
            capacity,
            redactor,
            inner: Mutex::new(Inner::default()),
        })
    }

    /// Appends a request using the caller's time. Returns its sequence, or `None` if disabled.
    /// The timestamp is expressed in UTC, rounded down to the containing millisecond.
    pub fn record(
        &self,
        seen: &Seen<'_>,
        time: SystemTime,
    ) -> Result<Option<u64>, RequestLogError> {
        if self.capacity == 0 {
            return Ok(None);
        }
        let text = |value| self.redactor.redact(value, false, MAX_TEXT);
        let mut entry = Entry {
            sequence: 0,
            timestamp: timestamp(time)?,
            request_id: text(seen.request_id),
            client_request_id: text(seen.client_request_id),
            service: text(seen.service),
            operation: text(seen.operation),
            method: text(seen.method),
            path: text(seen.path),
            query: self.redactor.redact(seen.query, true, MAX_TEXT),
            status: seen.status,
            error_code: (!seen.error_code.is_empty()).then(|| text(seen.error_code)),
            duration_ms: seen.elapsed.as_secs_f64() * 1000.0,
        };
        let mut inner = self.inner.lock().map_err(|_| RequestLogError::Poisoned)?;
        let sequence = inner
            .recorded
            .checked_add(1)
            .ok_or(RequestLogError::SequenceExhausted)?;
        entry.sequence = sequence;
        if inner.entries.len() == self.capacity {
            inner.entries.pop_front();
        }
        inner.entries.push_back(entry);
        inner.recorded = sequence;
        Ok(Some(sequence))
    }

    /// Returns matching entries newest first. All text comparisons use the stored redacted view.
    pub fn read(&self, filter: &Filter<'_>) -> Result<Report, RequestLogError> {
        let inner = self.inner.lock().map_err(|_| RequestLogError::Poisoned)?;
        let requests: Vec<_> = inner
            .entries
            .iter()
            .rev()
            .filter(|entry| filter.accepts(entry))
            .take(filter.limit.min(self.capacity))
            .cloned()
            .collect();
        Ok(Report {
            capacity: self.capacity,
            recorded: inner.recorded,
            evicted: inner.recorded - inner.entries.len() as u64,
            returned: requests.len(),
            requests,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RequestLogError {
    CapacityExceeded,
    TimestampOutOfRange,
    SequenceExhausted,
    Poisoned,
}

impl fmt::Display for RequestLogError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(match self {
            Self::CapacityExceeded => "request log capacity exceeds MAX_ENTRIES",
            Self::TimestampOutOfRange => "request timestamp is outside UTC years 0000 to 9999",
            Self::SequenceExhausted => "request log sequence exhausted",
            Self::Poisoned => "request log lock poisoned",
        })
    }
}

impl Error for RequestLogError {}

/// Snapshot of the matching requests and counters for the whole log.
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub capacity: usize,
    pub recorded: u64,
    pub evicted: u64,
    pub returned: usize,
    pub requests: Vec<Entry>,
}

/// Optional predicates combined with AND. The default limit is 100; zero returns no entries.
pub struct Filter<'a> {
    pub service: Option<&'a str>,
    pub status: Option<u16>,
    pub path_prefix: Option<&'a str>,
    pub request_id: Option<&'a str>,
    /// Exclusive lower bound on sequence.
    pub after_sequence: Option<u64>,
    pub limit: usize,
}

impl Default for Filter<'_> {
    fn default() -> Self {
        Self {
            service: None,
            status: None,
            path_prefix: None,
            request_id: None,
            after_sequence: None,
            limit: DEFAULT_LIMIT,
        }
    }
}

impl Filter<'_> {
    fn accepts(&self, entry: &Entry) -> bool {
        self.service
            .is_none_or(|value| entry.service.eq_ignore_ascii_case(value))
            && self.status.is_none_or(|value| entry.status == value)
            && self
                .path_prefix
                .is_none_or(|value| entry.path.starts_with(value))
            && self
                .request_id
                .is_none_or(|value| entry.request_id == value)
            && self
                .after_sequence
                .is_none_or(|value| entry.sequence > value)
    }
}

fn timestamp(time: SystemTime) -> Result<String, RequestLogError> {
    let nanos = match time.duration_since(UNIX_EPOCH) {
        Ok(duration) => duration.as_nanos() as i128,
        Err(before) => -(before.duration().as_nanos() as i128),
    };
    let millis = nanos.div_euclid(1_000_000);
    let seconds = millis.div_euclid(1_000);
    let days = seconds.div_euclid(86_400);
    let rest = seconds.rem_euclid(86_400);

    // Howard Hinnant's civil-from-days algorithm, as used in Azuifer.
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
    if !(0..=9999).contains(&year) {
        return Err(RequestLogError::TimestampOutOfRange);
    }
    let hour = rest / 3600;
    let minute = rest % 3600 / 60;
    let second = rest % 60;
    let subsecond = millis.rem_euclid(1_000);
    Ok(format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{subsecond:03}Z"
    ))
}
