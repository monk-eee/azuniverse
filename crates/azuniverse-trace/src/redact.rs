//! Adapted from Azuifer's `src/redact.rs` at 1cfb1c0368d561f20471798c17501e96d94a3efc.

use std::{fmt, ops::Range};

use base64::{Engine as _, engine::general_purpose::STANDARD};

use crate::privacy::{Credential, MASK};
const SENSITIVE_NAMES: [&str; 10] = [
    "sig",
    "signature",
    "sas",
    "sastoken",
    "token",
    "access_token",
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

    fn scheme_credential(&self, bytes: &[u8], start: usize) -> Option<Range<usize>> {
        let credential = match_scheme_prefix(bytes, start)?;
        let mut pos = credential;
        loop {
            if let Some(next) = match_scheme_prefix(bytes, pos) {
                pos = next;
                continue;
            }
            if let Some((next, _)) = self.match_assignment_prefix(bytes, pos) {
                pos = next;
                continue;
            }
            break;
        }
        if pos == credential
            && let Some(b'"' | b'\'') = bytes.get(pos)
        {
            return Some(pos + 1..quoted_end(bytes, pos));
        }
        let end = if let Some(b'"' | b'\'') = bytes.get(pos) {
            let close = quoted_end(bytes, pos);
            (close + 1).min(bytes.len())
        } else {
            scheme_credential_end(bytes, pos)
        };
        Some(credential..end)
    }

    fn field(&self, bytes: &[u8], index: usize, query: bool) -> Option<Range<usize>> {
        if (index == 0 || !bytes[index - 1].is_ascii_alphanumeric())
            && let Some(span) = self.scheme_credential(bytes, index)
        {
            return Some(span);
        }
        if index != 0 && is_name_byte(bytes[index - 1]) {
            return None;
        }
        let (start, separator) = self.match_assignment_prefix(bytes, index)?;
        let query_pair = query && (index == 0 || bytes[index - 1] == b'&');
        if query_pair && separator == b'=' {
            let len = bytes[start..].iter().take_while(|&&b| b != b'&').count();
            return Some(start..start + len);
        }
        if let Some(b'"' | b'\'') = bytes.get(start) {
            return Some(start + 1..quoted_end(bytes, start));
        }
        let end = self
            .scheme_credential(bytes, start)
            .map_or_else(|| value_end(bytes, start), |span| span.end);
        Some(start..end)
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
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b'%')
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
