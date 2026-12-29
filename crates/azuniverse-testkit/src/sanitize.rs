use std::{borrow::Cow, collections::BTreeMap};

use percent_encoding::percent_decode_str;

use crate::cassette::{CassetteError, MAX_CASSETTE_BYTES};

pub(crate) const MASK: &str = "REDACTED";
const MAX_PERCENT_DECODE_DEPTH: usize = 8;

/// A caller-owned public-data policy. Every retained free-text value and header name must
/// be explicitly approved. Use an allowlist or a reviewed projection, not a blanket approval.
/// The built-in checks are a backstop, not a detector for unlabelled or encoded secrets.
pub struct Sanitizer<'a> {
    pub approve_public: &'a dyn Fn(&str) -> bool,
    /// Product-known unlabelled confidential values, including their captured encodings.
    pub confidential: &'a [&'a str],
}

impl Sanitizer<'_> {
    pub(crate) fn public(&self, value: &str) -> bool {
        value.len() <= MAX_CASSETTE_BYTES
            && !self
                .confidential
                .iter()
                .any(|entry| !entry.is_empty() && value.contains(entry))
            && !credential_text(value)
            && (self.approve_public)(value)
    }

    pub(crate) fn public_sha256_digest(&self, value: &str) -> bool {
        value.len() <= MAX_CASSETTE_BYTES
            && is_base64_sha256_digest(value)
            && !self
                .confidential
                .iter()
                .any(|entry| !entry.is_empty() && value.contains(entry))
            && (self.approve_public)(value)
    }

    pub(crate) fn project(&self, value: &str) -> String {
        if self.public(value) {
            value.to_owned()
        } else {
            MASK.to_owned()
        }
    }

    pub(crate) fn headers(
        &self,
        headers: &BTreeMap<String, String>,
    ) -> Result<BTreeMap<String, String>, CassetteError> {
        let mut public = BTreeMap::new();
        let mut size = 0;
        for (name, value) in headers {
            if name.is_empty()
                || !name.bytes().all(|byte| {
                    byte.is_ascii_lowercase()
                        || byte.is_ascii_digit()
                        || b"!#$%&'*+-.^_`|~".contains(&byte)
                })
            {
                return Err(CassetteError::InvalidHeaderName);
            }
            if self.public(name) {
                let value = if sensitive_name(name) {
                    MASK.to_owned()
                } else if is_public_sha256_label(name) && is_base64_sha256_digest(value) {
                    if self.public_sha256_digest(value) {
                        value.clone()
                    } else {
                        MASK.to_owned()
                    }
                } else {
                    self.project(value)
                };
                size += name.len() + value.len();
                if size > MAX_CASSETTE_BYTES {
                    return Err(CassetteError::TooLarge);
                }
                public.insert(name.clone(), value);
            }
        }
        Ok(public)
    }
}

pub(crate) fn json_contains_unprojected_secret(
    root: &serde_json::Value,
    sanitizer: &Sanitizer<'_>,
) -> bool {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        match node {
            serde_json::Value::String(text) => {
                if !sanitizer.public(text) {
                    return true;
                }
            }
            serde_json::Value::Array(items) => {
                if let [
                    serde_json::Value::String(label),
                    serde_json::Value::String(text),
                ] = items.as_slice()
                    && is_public_sha256_label(label)
                    && is_base64_sha256_digest(text)
                {
                    if !sanitizer.public(label) || !sanitizer.public_sha256_digest(text) {
                        return true;
                    }
                    continue;
                }
                stack.extend(items.iter());
            }
            serde_json::Value::Object(map) => {
                for (key, value) in map {
                    if !sanitizer.public(key) {
                        return true;
                    }
                    let lower = key.to_ascii_lowercase();
                    if sensitive_name(&lower)
                        && let serde_json::Value::String(text) = value
                        && !text.is_empty()
                        && text != MASK
                    {
                        return true;
                    }
                    if let serde_json::Value::String(text) = value
                        && is_public_sha256_label(key)
                        && is_base64_sha256_digest(text)
                    {
                        if !sanitizer.public_sha256_digest(text) {
                            return true;
                        }
                        continue;
                    }
                    stack.push(value);
                }
            }
            serde_json::Value::Null | serde_json::Value::Bool(_) | serde_json::Value::Number(_) => {
            }
        }
    }
    false
}

pub(crate) fn sensitive_name(name: &str) -> bool {
    matches!(
        name,
        "authorization"
            | "proxy-authorization"
            | "proxy_authorization"
            | "cookie"
            | "set-cookie"
            | "set_cookie"
            | "sig"
            | "signature"
            | "sas"
            | "sastoken"
            | "token"
            | "access_token"
            | "admin_token"
            | "admin-token"
            | "x-azuniverse-upstream-authorization"
            | "refresh_token"
            | "accountkey"
            | "account_key"
            | "key"
            | "secret"
            | "client_secret"
            | "password"
            | "private_key"
            | "popreceipt"
            | "x-api-key"
            | "x_api_key"
            | "x-ms-encryption-key"
            | "x_ms_encryption_key"
            | "x-ms-copy-source-authorization"
            | "x_ms_copy_source_authorization"
            | "copysourceauthorization"
            | "copy_source_authorization"
            | "copy-source-authorization"
            | "access-token"
            | "refresh-token"
            | "account-key"
            | "client-secret"
            | "private-key"
            | "skoid"
            | "sktid"
            | "signedoid"
            | "signedtid"
            | "objectid"
            | "object_id"
            | "object-id"
            | "tenantid"
            | "tenant_id"
            | "tenant-id"
            | "account"
            | "accountname"
            | "account_name"
            | "account-name"
    )
}

/// Real Azure cloud host suffixes redacted as a backstop even under permissive allowlists.
const AZURE_HOST_SUFFIXES: &[&str] = &[
    ".core.windows.net",
    ".core.usgovcloudapi.net",
    ".core.chinacloudapi.cn",
    ".core.cloudapi.de",
    ".storage.azure.net",
    ".storage.usgovcloudapi.net",
    ".storage.chinacloudapi.cn",
    ".vault.azure.net",
    ".vault.usgovcloudapi.net",
    ".vault.azure.cn",
    ".managedhsm.azure.net",
    ".azurecr.io",
    ".azurecr.us",
    ".azurecr.cn",
    ".servicebus.windows.net",
    ".servicebus.usgovcloudapi.net",
    ".servicebus.chinacloudapi.cn",
    ".documents.azure.com",
    ".documents.azure.us",
    ".documents.azure.cn",
    ".table.cosmos.azure.com",
    ".azconfig.io",
    ".eventgrid.azure.net",
    ".azurewebsites.net",
    ".database.windows.net",
    ".redis.cache.windows.net",
    ".openai.azure.com",
    ".cognitiveservices.azure.com",
    ".search.windows.net",
    ".azure-api.net",
    ".azure-devices.net",
    ".service.signalr.net",
];

/// Plain English words that commonly follow `bearer` / `sharedkey` / `sharedkeylite`
/// in error prose and test step titles without carrying a credential value.
const SCHEME_PROSE_WORDS: &[&str] = &[
    "access",
    "account",
    "accounts",
    "allowed",
    "and",
    "are",
    "as",
    "at",
    "auth",
    "authentication",
    "authorization",
    "based",
    "by",
    "can",
    "cannot",
    "challenge",
    "challenges",
    "client",
    "clients",
    "credential",
    "credentials",
    "denied",
    "did",
    "disabled",
    "do",
    "does",
    "enabled",
    "error",
    "errors",
    "expired",
    "flow",
    "flows",
    "for",
    "forbidden",
    "format",
    "from",
    "had",
    "has",
    "have",
    "header",
    "headers",
    "identities",
    "identity",
    "if",
    "in",
    "instead",
    "invalid",
    "is",
    "jwt",
    "key",
    "keys",
    "may",
    "missing",
    "mode",
    "modes",
    "must",
    "not",
    "oauth",
    "of",
    "on",
    "only",
    "or",
    "permission",
    "permissions",
    "policies",
    "policy",
    "present",
    "principal",
    "principals",
    "rbac",
    "rejected",
    "request",
    "requests",
    "required",
    "role",
    "roles",
    "sas",
    "scheme",
    "schemes",
    "scope",
    "scopes",
    "service",
    "services",
    "should",
    "signature",
    "signatures",
    "signing",
    "support",
    "supported",
    "that",
    "this",
    "to",
    "token",
    "tokens",
    "type",
    "user",
    "users",
    "using",
    "valid",
    "via",
    "was",
    "when",
    "will",
    "with",
    "without",
];

fn credential_text(value: &str) -> bool {
    let mut current = Cow::Borrowed(value);
    for depth in 0..=MAX_PERCENT_DECODE_DEPTH {
        let lower = current.to_ascii_lowercase();
        if credential_text_layer(&current, &lower) {
            return true;
        }
        if !current.contains('%') {
            return false;
        }
        let next = percent_decode_str(&current)
            .decode_utf8_lossy()
            .into_owned();
        if next == current.as_ref() {
            return false;
        }
        if depth == MAX_PERCENT_DECODE_DEPTH {
            return true;
        }
        current = Cow::Owned(next);
    }
    false
}

fn credential_text_layer(raw: &str, lower: &str) -> bool {
    if lower
        .match_indices(azuniverse_runtime::ADMIN_TOKEN_PREFIX)
        .any(|(start, prefix)| {
            lower
                .as_bytes()
                .get(start + prefix.len()..start + prefix.len() + 64)
                .is_some_and(|value| value.iter().all(u8::is_ascii_hexdigit))
        })
    {
        return true;
    }
    if let Some((_, authority)) = lower.split_once("://")
        && authority
            .split(['/', '?', '#'])
            .next()
            .is_some_and(|s| s.contains('@'))
    {
        return true;
    }
    if [
        "private key-----",
        "<signedoid>",
        "<signedtid>",
        "<signedoid ",
        "<signedtid ",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
    {
        return true;
    }
    if contains_auth_scheme_credential(raw, lower) {
        return true;
    }
    if lower.split_inclusive(['=', ':']).any(|segment| {
        let Some((separator, prefix)) = segment.as_bytes().split_last() else {
            return false;
        };
        matches!(separator, b'=' | b':')
            && std::str::from_utf8(prefix).is_ok_and(|prefix| {
                let name = prefix
                    .trim_end_matches(|c: char| c.is_ascii_whitespace() || c == '"' || c == '\'')
                    .rsplit(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '-'))
                    .next();
                name.is_some_and(sensitive_name)
            })
    }) {
        return true;
    }
    contains_real_azure_hostname(lower)
        || contains_bare_guid(lower)
        || contains_bare_base64_key(raw)
}

fn contains_auth_scheme_credential(raw: &str, lower: &str) -> bool {
    let raw_bytes = raw.as_bytes();
    for scheme in ["bearer", "sharedkey", "sharedkeylite"] {
        for (pos, _) in lower.match_indices(scheme) {
            if pos > 0 && (raw_bytes[pos - 1].is_ascii_alphanumeric() || raw_bytes[pos - 1] == b'_')
            {
                continue;
            }
            let after_scheme = pos + scheme.len();
            if !matches!(raw_bytes.get(after_scheme), Some(b' ' | b'\t')) {
                continue;
            }
            let tail = raw[after_scheme..].trim_start_matches([' ', '\t']);
            let Some(token) = tail.split(|c: char| c.is_ascii_whitespace()).next() else {
                continue;
            };
            let trimmed = token
                .trim_start_matches(['"', '\'', '(', '[', '{', '<'])
                .trim_end_matches(['"', '\'', ')', ']', '}', '>', ',', ';', '.', '!', '?']);
            if trimmed.is_empty() {
                continue;
            }
            if !is_prose_word_after_scheme(trimmed) {
                return true;
            }
        }
    }
    false
}

fn is_prose_word_after_scheme(raw_token: &str) -> bool {
    let bytes = raw_token.as_bytes();
    if bytes.is_empty() || bytes.len() >= 20 {
        return false;
    }
    if !bytes[0].is_ascii_alphabetic() || !bytes[1..].iter().all(u8::is_ascii_lowercase) {
        return false;
    }
    let lower = raw_token.to_ascii_lowercase();
    SCHEME_PROSE_WORDS.contains(&lower.as_str())
}

fn contains_real_azure_hostname(lower: &str) -> bool {
    let bytes = lower.as_bytes();
    AZURE_HOST_SUFFIXES.iter().any(|suffix| {
        lower.match_indices(suffix).any(|(pos, _)| {
            let has_label = pos > 0 && bytes[pos - 1].is_ascii_alphanumeric();
            let end = pos + suffix.len();
            let at_end =
                end == bytes.len() || !(bytes[end].is_ascii_alphanumeric() || bytes[end] == b'-');
            has_label && at_end
        })
    })
}

/// Detects non-zero canonical RFC 4122 UUIDs (`8-4-4-4-12` hex), such as bare tenant or
/// object GUIDs, while permitting the all-zero nil UUID sentinel.
fn contains_bare_guid(lower: &str) -> bool {
    let bytes = lower.as_bytes();
    if bytes.len() < 36 {
        return false;
    }
    for start in 0..=bytes.len() - 36 {
        if start > 0 && bytes[start - 1].is_ascii_alphanumeric() {
            continue;
        }
        if start + 36 < bytes.len() && bytes[start + 36].is_ascii_alphanumeric() {
            continue;
        }
        let slice = &bytes[start..start + 36];
        if slice[8] != b'-' || slice[13] != b'-' || slice[18] != b'-' || slice[23] != b'-' {
            continue;
        }
        let mut all_hex = true;
        let mut any_nonzero = false;
        for (offset, &byte) in slice.iter().enumerate() {
            if matches!(offset, 8 | 13 | 18 | 23) {
                continue;
            }
            if !byte.is_ascii_hexdigit() {
                all_hex = false;
                break;
            }
            if byte != b'0' {
                any_nonzero = true;
            }
        }
        if all_hex && any_nonzero {
            return true;
        }
    }
    false
}

fn is_std_b64_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/')
}

fn is_urlsafe_b64_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')
}

pub(crate) fn is_public_sha256_label(label: &str) -> bool {
    let last = label.rsplit('/').next().unwrap_or(label);
    let lower = last.to_ascii_lowercase();
    !sensitive_name(&lower)
        && (lower.ends_with("sha256") || lower.ends_with("sha-256") || lower.ends_with("sha_256"))
}

pub(crate) fn is_base64_sha256_digest(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 44 || bytes[43] != b'=' {
        return false;
    }
    let body = &bytes[..43];
    let valid_alphabet =
        body.iter().all(|&b| is_std_b64_byte(b)) || body.iter().all(|&b| is_urlsafe_b64_byte(b));
    valid_alphabet && b"AEIMQUYcgkosw048".contains(&bytes[42])
}

fn contains_bare_base64_key(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    // 1. 64-byte / 88-character base64 account keys ending with `==`.
    for (pos, _) in raw.match_indices("==") {
        if pos < 86 {
            continue;
        }
        let right_ok = pos + 2 == bytes.len()
            || !(bytes[pos + 2].is_ascii_alphanumeric()
                || matches!(bytes[pos + 2], b'+' | b'/' | b'-' | b'_' | b'='));
        if !right_ok {
            continue;
        }
        let left_ok = pos == 86 || !bytes[pos - 87].is_ascii_alphanumeric();
        if !left_ok {
            continue;
        }
        let body = &bytes[pos - 86..pos];
        let valid_alphabet = body.iter().all(|&b| is_std_b64_byte(b))
            || body.iter().all(|&b| is_urlsafe_b64_byte(b));
        if valid_alphabet
            && body.first() != Some(&b'/')
            && body.iter().filter(|&&b| b == b'/').count() <= 10
        {
            return true;
        }
    }

    // 2. High-entropy base64 key shapes (e.g. 32-byte 44-char `=` keys, 48-byte 64-char keys,
    //    and unpadded 64-byte 86-char keys), including keys nested inside URL paths.
    scan_high_entropy_b64_tokens(bytes, is_std_b64_byte)
        || scan_high_entropy_b64_tokens(bytes, is_urlsafe_b64_byte)
}

fn scan_high_entropy_b64_tokens(bytes: &[u8], is_body_byte: fn(u8) -> bool) -> bool {
    let mut index = 0;
    while index < bytes.len() {
        while index < bytes.len() && !is_body_byte(bytes[index]) {
            index += 1;
        }
        let start = index;
        while index < bytes.len() && (is_body_byte(bytes[index]) || bytes[index] == b'=') {
            index += 1;
        }
        let token = &bytes[start..index];
        if token.len() >= 44 && is_high_entropy_b64_key(token) {
            return true;
        }
        // Also inspect suffixes after `/` in case a key is embedded in a URL path.
        if token.len() > 44 && token.contains(&b'/') {
            for (offset, &byte) in token.iter().enumerate() {
                if byte == b'/' && offset + 1 < token.len() {
                    let suffix = &token[offset + 1..];
                    if suffix.len() >= 44 && is_high_entropy_b64_key(suffix) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Returns `true` for slash-separated CamelCase/identifier paths such as XML
/// element paths (`EnumerationResults/Blobs/Blob/Properties/CustomerProvidedKeySha256`)
/// so they are not misclassified as bare unpadded base64 keys.
fn is_identifier_path(token: &[u8]) -> bool {
    if token.contains(&b'+') || token.contains(&b'=') {
        return false;
    }
    let mut segments = 0usize;
    let mut lowercase = 0usize;
    let mut digits = 0usize;
    let mut total_non_slash = 0usize;
    for segment in token.split(|&b| b == b'/') {
        if segment.is_empty() || segment.len() >= 44 || !segment[0].is_ascii_alphabetic() {
            return false;
        }
        if !segment.iter().all(u8::is_ascii_alphanumeric) {
            return false;
        }
        for &byte in segment {
            total_non_slash += 1;
            if byte.is_ascii_lowercase() {
                lowercase += 1;
            } else if byte.is_ascii_digit() {
                digits += 1;
            }
        }
        segments += 1;
    }
    segments >= 3
        && total_non_slash > 0
        && lowercase * 100 >= total_non_slash * 60
        && digits * 100 <= total_non_slash * 15
}

fn is_high_entropy_b64_key(token: &[u8]) -> bool {
    if !(44..=512).contains(&token.len()) || is_identifier_path(token) {
        return false;
    }
    let pad_len = token.iter().rev().take_while(|&&b| b == b'=').count();
    if pad_len > 2 {
        return false;
    }
    let body = &token[..token.len() - pad_len];
    if body.is_empty() || body.contains(&b'=') {
        return false;
    }
    if pad_len > 0 {
        if !token.len().is_multiple_of(4) {
            return false;
        }
    } else if token.len() < 64 {
        return false;
    }
    if body.first() == Some(&b'/') || body.iter().filter(|&&b| b == b'/').count() > body.len() / 8 {
        return false;
    }
    let mut counts = [0u16; 128];
    let mut has_upper = false;
    let mut has_lower = false;
    let mut has_digit = false;
    for &byte in body {
        if byte >= 128 {
            return false;
        }
        has_upper |= byte.is_ascii_uppercase();
        has_lower |= byte.is_ascii_lowercase();
        has_digit |= byte.is_ascii_digit();
        counts[usize::from(byte)] += 1;
    }
    if !(has_upper && has_lower && has_digit) {
        return false;
    }
    let distinct = counts.iter().filter(|&&c| c > 0).count();
    if distinct < 20 {
        return false;
    }
    let len = body.len() as f64;
    let entropy: f64 = counts
        .iter()
        .filter(|&&c| c > 0)
        .map(|&c| {
            let p = f64::from(c) / len;
            -p * p.log2()
        })
        .sum();
    entropy >= 4.0
}
