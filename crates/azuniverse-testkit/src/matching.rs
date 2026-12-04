use serde::Serialize;
use serde_json::Value;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use crate::{Cassette, Exchange};

/// A structural rule for a string field within a request or response.
pub struct FieldRule<'a> {
    /// JSON Pointer relative to the exchange, e.g. `/response/headers/etag`.
    pub pointer: &'a str,
    pub matcher: Matcher<'a>,
}

pub enum Matcher<'a> {
    /// Compact or canonical hyphenated nonzero hexadecimal UUID shape.
    RequestId,
    /// A valid quoted HTTP entity tag. Strong and weak tags are distinct.
    ETag,
    Rfc1123,
    Rfc3339,
    /// Check wire length and call the product verifier on each exchange. The
    /// verifier owns decoding, selection of signed data, and key verification.
    Signature {
        encoded_len: usize,
        verify: &'a dyn Fn(&Exchange, &str) -> bool,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Difference {
    pub exchange: Option<usize>,
    pub field: String,
    pub kind: DifferenceKind,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum DifferenceKind {
    ExchangeCount { expected: usize, actual: usize },
    Changed,
    MissingExpected,
    MissingActual,
    InvalidExpected,
    InvalidActual,
    InvalidRule,
    ProjectionFailed,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
pub struct MatchReport {
    pub differences: Vec<Difference>,
}

impl MatchReport {
    pub fn is_match(&self) -> bool {
        self.differences.is_empty()
    }

    fn push(&mut self, exchange: Option<usize>, field: &str, kind: DifferenceKind) {
        self.differences.push(Difference {
            exchange,
            field: field.to_owned(),
            kind,
        });
    }
}

/// Compare scope and request/response data. SDK, source and elapsed time are
/// descriptive metadata, not wire expectations. Reports never include field values.
pub fn compare(expected: &Cassette, actual: &Cassette, rules: &[FieldRule<'_>]) -> MatchReport {
    let mut report = MatchReport::default();
    for (index, rule) in rules.iter().enumerate() {
        if !(rule.pointer.starts_with("/request/") || rule.pointer.starts_with("/response/"))
            || rules[..index]
                .iter()
                .any(|prior| overlaps(prior.pointer, rule.pointer))
        {
            report.push(None, rule.pointer, DifferenceKind::InvalidRule);
        }
    }
    if !report.is_match() {
        return report;
    }
    if expected.scope != actual.scope {
        report.push(None, "scope", DifferenceKind::Changed);
    }
    if expected.exchanges.len() != actual.exchanges.len() {
        report.push(
            None,
            "exchanges",
            DifferenceKind::ExchangeCount {
                expected: expected.exchanges.len(),
                actual: actual.exchanges.len(),
            },
        );
    }
    for (index, (expected, actual)) in expected.exchanges.iter().zip(&actual.exchanges).enumerate()
    {
        let (Ok(mut left), Ok(mut right)) =
            (serde_json::to_value(expected), serde_json::to_value(actual))
        else {
            report.push(Some(index), "exchange", DifferenceKind::ProjectionFailed);
            continue;
        };
        for rule in rules {
            let left = left.pointer_mut(rule.pointer);
            let right = right.pointer_mut(rule.pointer);
            let left = check(left, &rule.matcher, expected).map_err(|error| error.kind(true));
            let right = check(right, &rule.matcher, actual).map_err(|error| error.kind(false));
            match (left, right) {
                (Ok(left), Ok(right)) if left != right => {
                    report.push(Some(index), rule.pointer, DifferenceKind::Changed);
                }
                (left, right) => {
                    for error in [left.err(), right.err()].into_iter().flatten() {
                        report.push(Some(index), rule.pointer, error);
                    }
                }
            }
        }
        for field in [
            "/request/method",
            "/request/target",
            "/request/headers",
            "/request/body",
            "/response/status",
            "/response/headers",
            "/response/body",
        ] {
            if left.pointer(field) != right.pointer(field) {
                report.push(Some(index), field, DifferenceKind::Changed);
            }
        }
    }
    report
}

fn overlaps(a: &str, b: &str) -> bool {
    a == b
        || a.strip_prefix(b).is_some_and(|tail| tail.starts_with('/'))
        || b.strip_prefix(a).is_some_and(|tail| tail.starts_with('/'))
}

enum CheckError {
    Missing,
    Invalid,
}

impl CheckError {
    fn kind(&self, expected: bool) -> DifferenceKind {
        match (self, expected) {
            (Self::Missing, true) => DifferenceKind::MissingExpected,
            (Self::Missing, false) => DifferenceKind::MissingActual,
            (Self::Invalid, true) => DifferenceKind::InvalidExpected,
            (Self::Invalid, false) => DifferenceKind::InvalidActual,
        }
    }
}

fn check(
    field: Option<&mut Value>,
    matcher: &Matcher<'_>,
    exchange: &Exchange,
) -> Result<bool, CheckError> {
    let field = field.ok_or(CheckError::Missing)?;
    let result = field.as_str().ok_or(CheckError::Invalid).and_then(|text| {
        let (valid, variant) = match matcher {
            Matcher::RequestId => (uuid_shape(text), false),
            Matcher::ETag => {
                let weak = text.strip_prefix("W/");
                let opaque = weak.unwrap_or(text);
                let valid = opaque
                    .strip_prefix('"')
                    .and_then(|s| s.strip_suffix('"'))
                    .is_some_and(|tag| {
                        tag.bytes()
                            .all(|b| b == b'!' || (b'#'..=b'~').contains(&b) || b >= 0x80)
                    });
                (valid, weak.is_some())
            }
            Matcher::Rfc1123 => (
                httpdate::parse_http_date(text)
                    .is_ok_and(|value| httpdate::HttpDate::from(value).to_string() == text),
                false,
            ),
            Matcher::Rfc3339 => (OffsetDateTime::parse(text, &Rfc3339).is_ok(), false),
            Matcher::Signature {
                encoded_len,
                verify,
            } => (
                *encoded_len != 0 && text.len() == *encoded_len && verify(exchange, text),
                false,
            ),
        };
        valid.then_some(variant).ok_or(CheckError::Invalid)
    });
    *field = Value::Null;
    result
}

fn uuid_shape(text: &str) -> bool {
    let bytes = text.as_bytes();
    matches!(bytes.len(), 32 | 36)
        && bytes.iter().enumerate().all(|(index, b)| {
            if bytes.len() == 36 && matches!(index, 8 | 13 | 18 | 23) {
                *b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
        && bytes.iter().any(|&b| b != b'-' && b != b'0')
}
