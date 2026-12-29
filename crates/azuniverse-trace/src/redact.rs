//! Adapted from Azuifer's `src/redact.rs` at 1cfb1c0368d561f20471798c17501e96d94a3efc.

use std::{fmt, ops::Range};

use base64::{Engine as _, engine::general_purpose::STANDARD};

use crate::privacy::{Credential, MASK};
const SENSITIVE_NAMES: [&str; 13] = [
    "sig",
    "signature",
    "sas",
    "sastoken",
    "token",
    "access_token",
    "admin_token",
    "admin-token",
    "x-azuniverse-upstream-authorization",
    "accountkey",
    "key",
    "popreceipt",
    "x-ms-encryption-key",
];
const SENSITIVE_SCHEMES: [&str; 3] = ["sharedkeylite", "sharedkey", "bearer"];

/// Masks configured credentials and recognized credential-shaped text.
///
/// Unlabelled credentials must be configured explicitly. Redaction is not a
/// substitute for excluding bodies and unrestricted headers from telemetry.
#[derive(Default)]
pub struct Redactor {
    literals: Vec<Literal>,
    names: Vec<String>,
}

enum Literal {
    Text(Credential<String>),
    Binary(Credential<Vec<u8>>),
}

impl Literal {
    fn bytes(&self) -> &[u8] {
        match self {
            Self::Text(value) => value.expose().as_bytes(),
            Self::Binary(value) => value.expose(),
        }
    }
}

impl fmt::Debug for Redactor {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.debug_struct("Redactor").finish_non_exhaustive()
    }
}

impl Redactor {
    /// Configures nonempty credentials in raw UTF-8, Base64, and percent-encoded forms.
    pub fn new<'a>(secrets: impl IntoIterator<Item = &'a [u8]>) -> Self {
        let mut redactor = Self::default();
        for secret in secrets.into_iter().filter(|secret| !secret.is_empty()) {
            redactor.literals.push(match str::from_utf8(secret) {
                Ok(text) => Literal::Text(Credential::new(text.to_owned())),
                Err(_) => Literal::Binary(Credential::new(secret.to_vec())),
            });
            redactor
                .literals
                .push(Literal::Text(Credential::new(STANDARD.encode(secret))));
        }
        redactor
    }

    /// Adds case-insensitive field/parameter names to the built-in set.
    #[must_use]
    pub fn masking<'a>(mut self, names: impl IntoIterator<Item = &'a str>) -> Self {
        self.names.extend(
            names
                .into_iter()
                .filter(|name| !name.is_empty())
                .map(str::to_ascii_lowercase),
        );
        self
    }

    /// Masks recognized credentials in text, including embedded query strings.
    pub fn text(&self, input: &str) -> String {
        self.redact(input, false, usize::MAX)
    }

    /// Masks recognized credentials in a raw query (without the leading `?`).
    pub fn query(&self, input: &str) -> String {
        self.redact(input, true, usize::MAX)
    }

    pub(crate) fn redact(&self, input: &str, query: bool, max_chars: usize) -> String {
        let bytes = input.as_bytes();
        let mut literals = input
            .char_indices()
            .take(if self.literals.is_empty() {
                0
            } else {
                usize::MAX
            })
            .filter_map(|(index, _)| {
                self.literal_len(&input[index..])
                    .map(|len| index..index + len)
            })
            .peekable();
        let mut cursor = 0;
        let mut fields = std::iter::from_fn(|| {
            while cursor < bytes.len() {
                let index = cursor;
                cursor += 1;
                if let Some(span) = self.field(bytes, index, query) {
                    cursor = span.end;
                    return Some(span);
                }
            }
            None
        })
        .peekable();

        // Match both kinds against the original text so neither pass can hide the other's
        // delimiters or leave part of an overlapping credential in the output.
        let mut output = String::new();
        let mut char_count = 0;
        let mut copied = 0;
        loop {
            let span = match (literals.peek(), fields.peek()) {
                (Some(literal), Some(field)) if literal.start <= field.start => literals.next(),
                (_, Some(_)) => fields.next(),
                (Some(_), None) => literals.next(),
                (None, None) => break,
            };
            if let Some(span) = span {
                if span.start >= copied
                    && (!append_chars(
                        &mut output,
                        &mut char_count,
                        &input[copied..span.start],
                        max_chars,
                    ) || !append_chars(&mut output, &mut char_count, MASK, max_chars))
                {
                    return output;
                }
                copied = copied.max(span.end);
            }
        }
        append_chars(&mut output, &mut char_count, &input[copied..], max_chars);
        output
    }

    fn literal_len(&self, input: &str) -> Option<usize> {
        self.literals
            .iter()
            .map(Literal::bytes)
            .flat_map(|literal| {
                [
                    input
                        .as_bytes()
                        .starts_with(literal)
                        .then_some(literal.len()),
                    encoded_literal_len(input.as_bytes(), literal),
                ]
                .into_iter()
                .flatten()
            })
            .filter(|&end| input.is_char_boundary(end))
            .max()
    }

    fn match_assignment_prefix(&self, bytes: &[u8], index: usize) -> Option<(usize, u8)> {
        let first = bytes.get(index).copied()?;
        let quote = matches!(first, b'"' | b'\'').then_some(first);
        let name_start = index + usize::from(quote.is_some());
        SENSITIVE_NAMES
            .into_iter()
            .chain(self.names.iter().map(String::as_str))
            .find_map(|name| {
                let mut end = name_end(bytes, name_start, name)?;
                if let Some(quote) = quote {
                    if bytes.get(end) != Some(&quote) {
                        return None;
                    }
                    end += 1;
                }
                end = skip_horizontal_space(bytes, end);
                let separator = *bytes.get(end)?;
                if !matches!(separator, b'=' | b':') {
                    return None;
                }
                let start = skip_horizontal_space(bytes, end + 1);
                Some((start, separator))
            })
    }

    fn extend_chained_end(
        &self,
        bytes: &[u8],
        mut scan: usize,
        mut end: usize,
        query: bool,
        kind: SpanKind,
    ) -> usize {
        while scan < end && end < bytes.len() {
            if (scan == 0 || !bytes[scan - 1].is_ascii_alphanumeric())
                && let Some(cred) = match_scheme_prefix(bytes, scan)
            {
                let nested_end = if cred >= end {
                    if let Some(b'"' | b'\'') = bytes.get(cred) {
                        (quoted_end(bytes, cred) + 1).min(bytes.len())
                    } else {
                        scheme_credential_end(bytes, cred)
                    }
                } else if matches!(bytes[end], b'&' | b'<' | b'>')
                    && !bytes[cred..end]
                        .iter()
                        .any(|b| b.is_ascii_whitespace() || matches!(b, b'"' | b'\''))
                {
                    scheme_credential_end(bytes, end)
                } else {
                    end
                };
                if nested_end > end {
                    end = kind.align_end(bytes, nested_end);
                }
            }
            if (scan == 0 || !is_name_byte(bytes[scan - 1]))
                && let Some((val_start, separator)) = self.match_assignment_prefix(bytes, scan)
            {
                let query_pair = query && (scan == 0 || bytes[scan - 1] == b'&');
                let nested_end = if val_start >= end {
                    if query_pair && separator == b'=' {
                        val_start
                            + bytes[val_start..]
                                .iter()
                                .take_while(|&&b| b != b'&')
                                .count()
                    } else if let Some(b'"' | b'\'') = bytes.get(val_start) {
                        (quoted_end(bytes, val_start) + 1).min(bytes.len())
                    } else {
                        value_end(bytes, val_start)
                    }
                } else if query_pair && separator == b'=' && !bytes[val_start..end].contains(&b'&')
                {
                    end + bytes[end..].iter().take_while(|&&b| b != b'&').count()
                } else {
                    end
                };
                if nested_end > end {
                    end = kind.align_end(bytes, nested_end);
                }
            }
            scan += 1;
        }
        end
    }

    fn field(&self, bytes: &[u8], index: usize, query: bool) -> Option<Range<usize>> {
        if let Some(hex) = bytes[index..].strip_prefix(b"azadm_")
            && hex
                .get(..64)
                .is_some_and(|value| value.iter().all(u8::is_ascii_hexdigit))
        {
            return Some(index..index + 70);
        }
        if (index == 0 || !bytes[index - 1].is_ascii_alphanumeric())
            && let Some(credential) = match_scheme_prefix(bytes, index)
        {
            if let Some(b'"' | b'\'') = bytes.get(credential) {
                return Some(credential + 1..quoted_end(bytes, credential));
            }
            let end = self.extend_chained_end(
                bytes,
                credential,
                scheme_credential_end(bytes, credential),
                query,
                SpanKind::Scheme,
            );
            return Some(credential..end);
        }
        if index != 0 && is_name_byte(bytes[index - 1]) {
            return None;
        }
        let (start, separator) = self.match_assignment_prefix(bytes, index)?;
        let query_pair = query && (index == 0 || bytes[index - 1] == b'&');
        if query_pair && separator == b'=' {
            let len = bytes[start..].iter().take_while(|&&b| b != b'&').count();
            let end =
                self.extend_chained_end(bytes, start, start + len, query, SpanKind::QueryPair);
            return Some(start..end);
        }
        if let Some(b'"' | b'\'') = bytes.get(start) {
            return Some(start + 1..quoted_end(bytes, start));
        }
        let end = self.extend_chained_end(
            bytes,
            start,
            value_end(bytes, start),
            query,
            SpanKind::Assignment,
        );
        Some(start..end)
    }
}

#[derive(Clone, Copy)]
enum SpanKind {
    Scheme,
    QueryPair,
    Assignment,
}

impl SpanKind {
    fn align_end(self, bytes: &[u8], pos: usize) -> usize {
        match self {
            Self::Scheme => scheme_credential_end(bytes, pos),
            Self::QueryPair => pos + bytes[pos..].iter().take_while(|&&b| b != b'&').count(),
            Self::Assignment => value_end(bytes, pos),
        }
    }
}

fn append_chars(output: &mut String, char_count: &mut usize, text: &str, max_chars: usize) -> bool {
    if max_chars == usize::MAX {
        output.push_str(text);
        return true;
    }
    if text.is_empty() {
        return true;
    }
    let remaining = max_chars - *char_count;
    if remaining == 0 {
        output.push_str("...");
        return false;
    }
    match text.char_indices().nth(remaining) {
        Some((end, _)) => {
            output.push_str(&text[..end]);
            output.push_str("...");
            *char_count = max_chars;
            false
        }
        None => {
            output.push_str(text);
            *char_count += text.chars().count();
            true
        }
    }
}

fn encoded_literal_len(input: &[u8], literal: &[u8]) -> Option<usize> {
    let mut end = 0;
    for &wanted in literal {
        if percent_byte(&input[end..]) == Some(wanted) {
            end += 3;
        } else if input.get(end) == Some(&wanted) {
            end += 1;
        } else {
            return None;
        }
    }
    Some(end)
}

fn percent_byte(input: &[u8]) -> Option<u8> {
    if let [b'%', high, low, ..] = input {
        let high = char::from(*high).to_digit(16)?;
        let low = char::from(*low).to_digit(16)?;
        Some((high * 16 + low) as u8)
    } else {
        None
    }
}

fn is_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.')
}

fn name_end(bytes: &[u8], mut index: usize, name: &str) -> Option<usize> {
    for wanted in name.bytes() {
        let next = bytes.get(index..)?;
        let (byte, width) = match percent_byte(next) {
            Some(byte) => (byte, 3),
            None => (*next.first()?, 1),
        };
        index += width;
        if !byte.eq_ignore_ascii_case(&wanted) {
            return None;
        }
    }
    Some(index)
}

fn skip_horizontal_space(bytes: &[u8], start: usize) -> usize {
    start
        + bytes[start..]
            .iter()
            .take_while(|&&b| matches!(b, b' ' | b'\t'))
            .count()
}

fn match_scheme_prefix(bytes: &[u8], start: usize) -> Option<usize> {
    SENSITIVE_SCHEMES.into_iter().find_map(|scheme| {
        let end = start + scheme.len();
        let prefix = bytes.get(start..end)?;
        if !prefix.eq_ignore_ascii_case(scheme.as_bytes()) {
            return None;
        }
        let credential = skip_horizontal_space(bytes, end);
        (credential > end).then_some(credential)
    })
}

fn scheme_credential_end(bytes: &[u8], start: usize) -> usize {
    bytes[start..]
        .iter()
        .position(|byte| byte.is_ascii_whitespace() || matches!(byte, b'"' | b'\''))
        .map_or(bytes.len(), |offset| start + offset)
}

fn quoted_end(bytes: &[u8], start: usize) -> usize {
    let mut escaped = false;
    for (offset, &byte) in bytes[start + 1..].iter().enumerate() {
        if !escaped && byte == bytes[start] {
            return start + 1 + offset;
        }
        escaped = !escaped && byte == b'\\';
    }
    bytes.len()
}

fn value_end(bytes: &[u8], start: usize) -> usize {
    bytes[start..]
        .iter()
        .position(|byte| {
            byte.is_ascii_whitespace() || matches!(byte, b'&' | b'"' | b'\'' | b'>' | b'<')
        })
        .map_or(bytes.len(), |offset| start + offset)
}
