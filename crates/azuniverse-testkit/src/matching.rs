use std::collections::BTreeSet;

use serde::Serialize;
use serde_json::Value;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use crate::{Cassette, Exchange, ProjectedCassette};

/// A structural rule for a string field within a request, response, or projected exchange.
pub struct FieldRule<'a> {
    /// JSON Pointer relative to the exchange, e.g. `/response/headers/etag` or `/headers/etag`.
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
    /// Check wire length and call the product verifier on each raw exchange. The
    /// verifier owns decoding, selection of signed data, and key verification.
    Signature {
        encoded_len: usize,
        verify: &'a dyn Fn(&Exchange, &str) -> bool,
    },
    /// Call a product predicate on a matched string field in either raw or projected exchanges.
    Custom {
        verify: &'a dyn Fn(&str) -> bool,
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
            let left = check(left, &rule.matcher, Some(expected)).map_err(|error| error.kind(true));
            let right =
                check(right, &rule.matcher, Some(actual)).map_err(|error| error.kind(false));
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

/// Compare two [`ProjectedCassette`] fixtures and their exchanges. `source`, `sdk_name`,
/// and `sdk_version` are descriptive metadata, not wire expectations. Reports never
/// include field values.
pub fn compare_projected<E: Serialize>(
    expected: &ProjectedCassette<E>,
    actual: &ProjectedCassette<E>,
    rules: &[FieldRule<'_>],
) -> MatchReport {
    let mut report = MatchReport::default();
    validate_projected_rules(rules, &mut report);
    if !report.is_match() {
        return report;
    }
    if expected.schema_version != actual.schema_version {
        report.push(None, "schema_version", DifferenceKind::Changed);
    }
    if expected.scope != actual.scope {
        report.push(None, "scope", DifferenceKind::Changed);
    }
    if expected.api_version != actual.api_version {
        report.push(None, "api_version", DifferenceKind::Changed);
    }
    if expected.case != actual.case {
        report.push(None, "case", DifferenceKind::Changed);
    }
    if expected.scenario != actual.scenario {
        report.push(None, "scenario", DifferenceKind::Changed);
    }
    append_exchange_diffs(&expected.exchanges, &actual.exchanges, rules, &mut report);
    report
}

/// Compare two slices of projected exchanges with optional JSON Pointer rules relative
/// to each exchange. Reports never include field values.
pub fn compare_exchanges<E: Serialize>(
    expected: &[E],
    actual: &[E],
    rules: &[FieldRule<'_>],
) -> MatchReport {
    let mut report = MatchReport::default();
    validate_projected_rules(rules, &mut report);
    if !report.is_match() {
        return report;
    }
    append_exchange_diffs(expected, actual, rules, &mut report);
    report
}

fn validate_projected_rules(rules: &[FieldRule<'_>], report: &mut MatchReport) {
    for (index, rule) in rules.iter().enumerate() {
        let valid_pointer = rule.pointer.starts_with('/') && rule.pointer.len() > 1;
        let supported_matcher = !matches!(rule.matcher, Matcher::Signature { .. });
        let duplicate = rules[..index]
            .iter()
            .any(|prior| overlaps(prior.pointer, rule.pointer));
        if !valid_pointer || !supported_matcher || duplicate {
            report.push(None, rule.pointer, DifferenceKind::InvalidRule);
        }
    }
}

fn append_exchange_diffs<E: Serialize>(
    expected: &[E],
    actual: &[E],
    rules: &[FieldRule<'_>],
    report: &mut MatchReport,
) {
    if expected.len() != actual.len() {
        report.push(
            None,
            "exchanges",
            DifferenceKind::ExchangeCount {
                expected: expected.len(),
                actual: actual.len(),
            },
        );
    }
    for (index, (expected_item, actual_item)) in expected.iter().zip(actual).enumerate() {
        let (Ok(mut left), Ok(mut right)) = (
            serde_json::to_value(expected_item),
            serde_json::to_value(actual_item),
        ) else {
            report.push(Some(index), "exchange", DifferenceKind::ProjectionFailed);
            continue;
        };
        for rule in rules {
            let left_field = left.pointer_mut(rule.pointer);
            let right_field = right.pointer_mut(rule.pointer);
            let left_result =
                check(left_field, &rule.matcher, None).map_err(|error| error.kind(true));
            let right_result =
                check(right_field, &rule.matcher, None).map_err(|error| error.kind(false));
            match (left_result, right_result) {
                (Ok(left_variant), Ok(right_variant)) if left_variant != right_variant => {
                    report.push(Some(index), rule.pointer, DifferenceKind::Changed);
                }
                (left_result, right_result) => {
                    for error in [left_result.err(), right_result.err()]
                        .into_iter()
                        .flatten()
                    {
                        report.push(Some(index), rule.pointer, error);
                    }
                }
            }
        }
        if left != right {
            match (&left, &right) {
                (Value::Object(left_map), Value::Object(right_map)) => {
                    let keys: BTreeSet<&str> = left_map
                        .keys()
                        .chain(right_map.keys())
                        .map(String::as_str)
                        .collect();
                    for key in keys {
                        let pointer = format!("/{}", escape_pointer_token(key));
                        match (left_map.get(key), right_map.get(key)) {
                            (Some(_), None) => {
                                report.push(Some(index), &pointer, DifferenceKind::MissingActual);
                            }
                            (None, Some(_)) => {
                                report.push(Some(index), &pointer, DifferenceKind::MissingExpected);
                            }
                            (Some(lv), Some(rv)) if lv != rv => {
                                report.push(Some(index), &pointer, DifferenceKind::Changed);
                            }
                            _ => {}
                        }
                    }
                }
                _ => report.push(Some(index), "exchange", DifferenceKind::Changed),
            }
        }
    }
}

fn escape_pointer_token(token: &str) -> String {
    token.replace('~', "~0").replace('/', "~1")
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
    exchange: Option<&Exchange>,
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
                exchange.is_some_and(|raw| {
                    *encoded_len != 0 && text.len() == *encoded_len && verify(raw, text)
                }),
                false,
            ),
            Matcher::Custom { verify } => (verify(text), false),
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
