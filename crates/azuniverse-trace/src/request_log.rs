//! Adapted from Azuifer's `src/request_log.rs` at 1cfb1c0368d561f20471798c17501e96d94a3efc.

use std::{
    collections::VecDeque,
    error::Error,
    fmt,
    str::FromStr,
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde::Serialize;

use crate::Redactor;

pub const MAX_ENTRIES: usize = 10_000;
/// Maximum characters retained per text field before appending `...`.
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

    /// Configured ring-buffer capacity.
    pub fn capacity(&self) -> usize {
        self.capacity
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
        let entry = Entry {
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
        self.push(entry).map(Some)
    }

    /// Appends a request whose text fields have already been redacted by the caller.
    ///
    /// Text fields are still clipped to [`MAX_TEXT`] characters (appending `...` when truncated)
    /// without re-running the log's [`Redactor`]. Use [`Self::record`] whenever any field may
    /// still contain unredacted credentials.
    pub fn record_redacted(
        &self,
        seen: &Seen<'_>,
        time: SystemTime,
    ) -> Result<Option<u64>, RequestLogError> {
        if self.capacity == 0 {
            return Ok(None);
        }
        let entry = Entry {
            sequence: 0,
            timestamp: timestamp(time)?,
            request_id: clip(seen.request_id),
            client_request_id: clip(seen.client_request_id),
            service: clip(seen.service),
            operation: clip(seen.operation),
            method: clip(seen.method),
            path: clip(seen.path),
            query: clip(seen.query),
            status: seen.status,
            error_code: (!seen.error_code.is_empty()).then(|| clip(seen.error_code)),
            duration_ms: seen.elapsed.as_secs_f64() * 1000.0,
        };
        self.push(entry).map(Some)
    }

    fn push(&self, mut entry: Entry) -> Result<u64, RequestLogError> {
        let mut inner = self.lock();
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
        Ok(sequence)
    }

    /// Stays usable after a panic: the count is raised last, once the entry is stored.
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Returns matching entries newest first. All text comparisons use the stored redacted view.
    pub fn read(&self, filter: &Filter<'_>) -> Result<Report, RequestLogError> {
        let inner = self.lock();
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
    /// No longer returned: the log stays usable after a panic.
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

/// Matches an HTTP status code either exactly or by its `1xx`–`5xx` class.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StatusMatch {
    /// An exact 3-digit HTTP status code (`100..=599`).
    Exact(u16),
    /// An HTTP status class (`1..=5`, matching `1xx`..=`5xx`).
    Class(u16),
}

impl StatusMatch {
    /// Returns whether `status` matches this rule.
    pub fn matches(self, status: u16) -> bool {
        match self {
            Self::Exact(code) => status == code,
            Self::Class(class) => status / 100 == class,
        }
    }
}

impl FromStr for StatusMatch {
    type Err = FilterQueryError;

    fn from_str(token: &str) -> Result<Self, Self::Err> {
        let trimmed = token.trim();
        let bytes = trimmed.as_bytes();
        if bytes.len() == 3 && bytes[1..].eq_ignore_ascii_case(b"xx") {
            return match bytes[0] {
                b'1'..=b'5' => Ok(Self::Class(u16::from(bytes[0] - b'0'))),
                _ => Err(FilterQueryError::InvalidStatus(trimmed.to_owned())),
            };
        }
        match trimmed.parse::<u16>() {
            Ok(code) if bytes.len() == 3 && (100..=599).contains(&code) => Ok(Self::Exact(code)),
            _ => Err(FilterQueryError::InvalidStatus(trimmed.to_owned())),
        }
    }
}

/// Errors returned when parsing a raw request-log query string.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FilterQueryError {
    InvalidUtf8(String),
    DuplicateParameter(String),
    UnknownParameter(String),
    InvalidService { value: String, allowed: Vec<String> },
    InvalidStatus(String),
    InvalidLimit { value: String, max: usize },
}

impl fmt::Display for FilterQueryError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUtf8(value) => {
                write!(out, "query parameter `{value}` must be valid UTF-8")
            }
            Self::DuplicateParameter(name) => {
                write!(out, "query parameter `{name}` was given twice")
            }
            Self::UnknownParameter(name) => write!(
                out,
                "unknown query parameter `{name}`; expected service, status or limit"
            ),
            Self::InvalidService { value, allowed } => {
                if allowed.is_empty() {
                    write!(out, "unknown service `{value}`")
                } else {
                    write!(
                        out,
                        "unknown service `{value}`; expected one of {}",
                        allowed.join(", ")
                    )
                }
            }
            Self::InvalidStatus(token) => write!(
                out,
                "invalid status `{token}`; expected a code such as 404 or a class 1xx to 5xx"
            ),
            Self::InvalidLimit { value, max } => write!(
                out,
                "invalid `limit` value `{value}`; expected a number from 1 to {max}"
            ),
        }
    }
}

impl Error for FilterQueryError {}

/// Optional predicates combined with AND. The default limit is 100; zero returns no entries.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Filter<'a> {
    pub service: Option<&'a str>,
    /// Multi-service filter (case-insensitive, OR-ed together).
    pub services: Vec<String>,
    pub status: Option<u16>,
    /// Multi-status and status-class filter (OR-ed together).
    pub statuses: Vec<StatusMatch>,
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
            services: Vec::new(),
            status: None,
            statuses: Vec::new(),
            path_prefix: None,
            request_id: None,
            after_sequence: None,
            limit: DEFAULT_LIMIT,
        }
    }
}

impl Filter<'static> {
    /// Parses a raw request-log query string (`service`, `status`, `limit`) with strict
    /// rejection of invalid values, unknown parameters, and repeated parameters.
    ///
    /// When `allowed_services` is `Some`, each comma-separated service token must match one of
    /// the listed names case-insensitively. When `None`, any non-empty service token is accepted.
    pub fn parse_query(
        raw: Option<&str>,
        capacity: usize,
        allowed_services: Option<&[&str]>,
    ) -> Result<Self, FilterQueryError> {
        let mut filter = Self {
            limit: DEFAULT_LIMIT.min(capacity),
            ..Self::default()
        };
        let mut seen = Vec::new();
        for pair in raw.unwrap_or_default().split('&').filter(|p| !p.is_empty()) {
            let (raw_name, raw_value) = pair.split_once('=').unwrap_or((pair, ""));
            let name = percent_decode_utf8(raw_name)?;
            let value = percent_decode_utf8(raw_value)?;
            if seen.contains(&name) {
                return Err(FilterQueryError::DuplicateParameter(name));
            }
            match name.as_str() {
                "service" => filter.services = parse_services(&value, allowed_services)?,
                "status" => filter.statuses = parse_statuses(&value)?,
                "limit" => filter.limit = parse_limit(&value, capacity)?,
                _ => return Err(FilterQueryError::UnknownParameter(name)),
            }
            seen.push(name);
        }
        Ok(filter)
    }
}

impl Filter<'_> {
    /// Returns whether `entry` satisfies all predicates in this filter.
    pub fn accepts(&self, entry: &Entry) -> bool {
        self.service
            .is_none_or(|value| entry.service.eq_ignore_ascii_case(value))
            && (self.services.is_empty()
                || self
                    .services
                    .iter()
                    .any(|value| entry.service.eq_ignore_ascii_case(value)))
            && self.status.is_none_or(|value| entry.status == value)
            && (self.statuses.is_empty()
                || self
                    .statuses
                    .iter()
                    .any(|wanted| wanted.matches(entry.status)))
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

fn parse_services(
    value: &str,
    allowed_services: Option<&[&str]>,
) -> Result<Vec<String>, FilterQueryError> {
    let allowed_list = || {
        allowed_services
            .map(|list| list.iter().map(|&service| service.to_owned()).collect())
            .unwrap_or_default()
    };
    value
        .split(',')
        .map(|token| {
            let name = token.trim();
            if name.is_empty() {
                return Err(FilterQueryError::InvalidService {
                    value: String::new(),
                    allowed: allowed_list(),
                });
            }
            match allowed_services {
                Some(allowed) => allowed
                    .iter()
                    .find(|service| service.eq_ignore_ascii_case(name))
                    .map(|service| (*service).to_owned())
                    .ok_or_else(|| FilterQueryError::InvalidService {
                        value: name.to_owned(),
                        allowed: allowed_list(),
                    }),
                None => Ok(name.to_owned()),
            }
        })
        .collect()
}

fn parse_statuses(value: &str) -> Result<Vec<StatusMatch>, FilterQueryError> {
    value.split(',').map(str::parse).collect()
}

fn parse_limit(value: &str, capacity: usize) -> Result<usize, FilterQueryError> {
    match value.parse::<usize>() {
        Ok(limit) if (1..=capacity).contains(&limit) => Ok(limit),
        _ => Err(FilterQueryError::InvalidLimit {
            value: value.to_owned(),
            max: capacity,
        }),
    }
}

fn percent_decode_utf8(input: &str) -> Result<String, FilterQueryError> {
    let bytes = input.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let (Some(&hi), Some(&lo)) = (bytes.get(i + 1), bytes.get(i + 2))
            && let (Some(hi), Some(lo)) = (hex_nibble(hi), hex_nibble(lo))
        {
            decoded.push((hi << 4) | lo);
            i += 3;
        } else {
            decoded.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(decoded).map_err(|_| FilterQueryError::InvalidUtf8(input.to_owned()))
}

fn clip(text: &str) -> String {
    match text.char_indices().nth(MAX_TEXT) {
        Some((end, _)) => format!("{}...", &text[..end]),
        None => text.to_owned(),
    }
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};

    #[test]
    fn requests_are_still_logged_after_a_panic_under_the_lock() -> Result<(), RequestLogError> {
        let log = RequestLog::new(2, Redactor::default())?;
        let seen = Seen {
            service: "blob",
            operation: "Get",
            method: "GET",
            path: "/",
            query: "",
            request_id: "1",
            client_request_id: "",
            status: 200,
            error_code: "",
            elapsed: Duration::ZERO,
        };
        assert_eq!(log.record(&seen, UNIX_EPOCH)?, Some(1));
        let panicked = catch_unwind(AssertUnwindSafe(|| {
            let _inner = log.inner.lock();
            resume_unwind(Box::new("expected"));
        }));
        assert!(panicked.is_err() && log.inner.is_poisoned());

        assert_eq!(log.record(&seen, UNIX_EPOCH)?, Some(2));
        assert_eq!(log.read(&Filter::default())?.returned, 2);
        Ok(())
    }
}
