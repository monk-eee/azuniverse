use std::{
    borrow::Cow,
    collections::BTreeMap,
    error::Error,
    fmt,
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    path::Path,
};

use percent_encoding::percent_decode_str;
use serde::{Deserialize, Serialize, de::DeserializeOwned};

/// Maximum encoded size of a fixture.
pub const MAX_CASSETTE_BYTES: usize = 16 * 1024;
/// Supported schema version for [`ProjectedCassette`].
pub const PROJECTED_SCHEMA_VERSION: u16 = 1;
const MASK: &str = "REDACTED";
const MAX_PERCENT_DECODE_DEPTH: usize = 8;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum RecordingSource {
    Synthetic,
    Live,
}

#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    pub service: String,
    pub operation: String,
    pub api_version: String,
}

/// In-memory capture. Use [`Cassette::sanitized_json`] or [`Cassette::write`]
/// for export: a raw cassette does not implement `Serialize`.
///
/// ```compile_fail
/// # fn export(cassette: &azuniverse_testkit::Cassette) {
/// let _ = serde_json::to_vec(cassette);
/// # }
/// ```
#[derive(Clone, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Cassette {
    pub source: RecordingSource,
    pub scope: Scope,
    pub sdk_name: String,
    pub sdk_version: String,
    pub exchanges: Vec<Exchange>,
}

#[derive(Serialize)]
struct EncodedCassette<'a> {
    source: RecordingSource,
    scope: &'a Scope,
    sdk_name: &'a str,
    sdk_version: &'a str,
    exchanges: Vec<Exchange>,
}

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Exchange {
    pub request: RecordedRequest,
    pub response: RecordedResponse,
    pub timing: Timing,
}

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RecordedRequest {
    pub method: String,
    pub target: String,
    /// Header names must be lowercase ASCII tokens.
    pub headers: BTreeMap<String, String>,
    /// A UTF-8 body or a caller-projected public representation, not arbitrary binary data.
    pub body: Option<String>,
}

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RecordedResponse {
    pub status: u16,
    /// Header names must be lowercase ASCII tokens.
    pub headers: BTreeMap<String, String>,
    pub body: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Timing {
    pub elapsed_ms: u64,
}

/// A caller-owned public-data policy. Every retained free-text value and header name must
/// be explicitly approved. Use an allowlist or a reviewed projection, not a blanket approval.
/// The built-in checks are a backstop, not a detector for unlabelled or encoded secrets.
pub struct Sanitizer<'a> {
    pub approve_public: &'a dyn Fn(&str) -> bool,
    /// Product-known unlabelled confidential values, including their captured encodings.
    pub confidential: &'a [&'a str],
}

#[derive(Debug)]
pub enum CassetteError {
    Io(io::Error),
    InvalidJson { line: usize, column: usize },
    TooLarge,
    UnapprovedMetadata,
    InvalidHeaderName,
    UnsupportedSchemaVersion,
    UnprojectedSecret,
}

impl fmt::Display for CassetteError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(out, "cassette I/O: {error}"),
            Self::InvalidJson { line, column } => {
                write!(out, "invalid cassette JSON at {line}:{column}")
            }
            Self::TooLarge => write!(out, "cassette exceeds {MAX_CASSETTE_BYTES} bytes"),
            Self::UnapprovedMetadata => {
                out.write_str("cassette metadata is not approved for recording")
            }
            Self::InvalidHeaderName => {
                out.write_str("cassette header name is not a lowercase ASCII token")
            }
            Self::UnsupportedSchemaVersion => {
                out.write_str("unsupported projected cassette schema version")
            }
            Self::UnprojectedSecret => {
                out.write_str("projected cassette contains a sensitive or unapproved value")
            }
        }
    }
}

impl Error for CassetteError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl Cassette {
    /// Reads bounded JSON. Decoding a fixture is not a declaration that its contents are public.
    pub fn from_json(mut input: impl Read) -> Result<Self, CassetteError> {
        let mut bytes = Vec::new();
        input
            .by_ref()
            .take(MAX_CASSETTE_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(CassetteError::Io)?;
        if bytes.len() > MAX_CASSETTE_BYTES {
            return Err(CassetteError::TooLarge);
        }
        serde_json::from_slice(&bytes).map_err(json_error)
    }

    pub fn read(path: impl AsRef<Path>) -> Result<Self, CassetteError> {
        Self::from_json(File::open(path).map_err(CassetteError::Io)?)
    }

    /// Sanitizes and encodes in memory before opening a new file. Existing fixtures are never
    /// overwritten. On I/O failure, a partial file may contain only sanitized data.
    pub fn write(
        &self,
        path: impl AsRef<Path>,
        sanitizer: &Sanitizer<'_>,
    ) -> Result<(), CassetteError> {
        let bytes = self.sanitized_json(sanitizer)?;
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .and_then(|mut file| file.write_all(&bytes))
            .map_err(CassetteError::Io)
    }

    /// Encodes only the sanitized projection as JSON.
    pub fn sanitized_json(&self, sanitizer: &Sanitizer<'_>) -> Result<Vec<u8>, CassetteError> {
        for value in [
            &self.scope.service,
            &self.scope.operation,
            &self.scope.api_version,
            &self.sdk_name,
            &self.sdk_version,
        ] {
            if value.trim().is_empty() || !sanitizer.public(value) {
                return Err(CassetteError::UnapprovedMetadata);
            }
        }
        let mut safe = EncodedCassette {
            source: self.source,
            scope: &self.scope,
            sdk_name: &self.sdk_name,
            sdk_version: &self.sdk_version,
            exchanges: Vec::new(),
        };
        // Check the emitted size incrementally so an oversized input cannot build an
        // unbounded sanitized copy. Count one byte per exchange for JSON separators.
        let mut size = serde_json::to_vec(&safe).map_err(json_error)?.len();
        for exchange in &self.exchanges {
            let exchange = Exchange {
                request: RecordedRequest {
                    method: sanitizer.project(&exchange.request.method),
                    target: sanitizer.project(&exchange.request.target),
                    headers: sanitizer.headers(&exchange.request.headers)?,
                    body: exchange
                        .request
                        .body
                        .as_deref()
                        .map(|value| sanitizer.project(value)),
                },
                response: RecordedResponse {
                    status: exchange.response.status,
                    headers: sanitizer.headers(&exchange.response.headers)?,
                    body: exchange
                        .response
                        .body
                        .as_deref()
                        .map(|value| sanitizer.project(value)),
                },
                timing: exchange.timing,
            };
            if !safe.exchanges.is_empty() {
                size += 1;
            }
            size += serde_json::to_vec(&exchange).map_err(json_error)?.len();
            if size > MAX_CASSETTE_BYTES {
                return Err(CassetteError::TooLarge);
            }
            safe.exchanges.push(exchange);
        }
        let bytes = serde_json::to_vec(&safe).map_err(json_error)?;
        if bytes.len() > MAX_CASSETTE_BYTES {
            return Err(CassetteError::TooLarge);
        }
        Ok(bytes)
    }
}

fn json_error(error: serde_json::Error) -> CassetteError {
    CassetteError::InvalidJson {
        line: error.line(),
        column: error.column(),
    }
}

impl Sanitizer<'_> {
    fn public(&self, value: &str) -> bool {
        value.len() <= MAX_CASSETTE_BYTES
            && !self
                .confidential
                .iter()
                .any(|entry| !entry.is_empty() && value.contains(entry))
            && !credential_text(value)
            && (self.approve_public)(value)
    }

    fn project(&self, value: &str) -> String {
        if self.public(value) {
            value.to_owned()
        } else {
            MASK.to_owned()
        }
    }

    fn headers(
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

/// A typed, closed-projection cassette whose exchanges are caller-defined domain
/// projections rather than raw wire strings.
///
/// Use [`ProjectedCassette::to_json`], [`ProjectedCassette::sanitized_json`],
/// [`ProjectedCassette::write`], or [`ProjectedCassette::write_sanitized`] for export:
/// a projected cassette does not implement `Serialize` directly.
///
/// ```compile_fail
/// # fn export(cassette: &azuniverse_testkit::ProjectedCassette<u8>) {
/// let _ = serde_json::to_vec(cassette);
/// # }
/// ```
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ProjectedCassette<E> {
    pub schema_version: u16,
    pub source: RecordingSource,
    pub scope: Scope,
    pub sdk_name: String,
    pub sdk_version: String,
    pub exchanges: Vec<E>,
}

#[derive(Serialize)]
struct EncodedProjectedCassette<'a, E> {
    schema_version: u16,
    source: RecordingSource,
    scope: &'a Scope,
    sdk_name: &'a str,
    sdk_version: &'a str,
    exchanges: &'a [E],
}

impl<E> ProjectedCassette<E> {
    /// Creates a projected cassette pinned to [`PROJECTED_SCHEMA_VERSION`].
    pub fn new(
        source: RecordingSource,
        scope: Scope,
        sdk_name: String,
        sdk_version: String,
        exchanges: Vec<E>,
    ) -> Self {
        Self {
            schema_version: PROJECTED_SCHEMA_VERSION,
            source,
            scope,
            sdk_name,
            sdk_version,
            exchanges,
        }
    }
}

impl<E: DeserializeOwned> ProjectedCassette<E> {
    /// Reads bounded JSON for a typed projection fixture and validates the schema version.
    pub fn from_json(mut input: impl Read) -> Result<Self, CassetteError> {
        let mut bytes = Vec::new();
        input
            .by_ref()
            .take(MAX_CASSETTE_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(CassetteError::Io)?;
        if bytes.len() > MAX_CASSETTE_BYTES {
            return Err(CassetteError::TooLarge);
        }
        let cassette: Self = serde_json::from_slice(&bytes).map_err(json_error)?;
        if cassette.schema_version != PROJECTED_SCHEMA_VERSION {
            return Err(CassetteError::UnsupportedSchemaVersion);
        }
        Ok(cassette)
    }

    pub fn read(path: impl AsRef<Path>) -> Result<Self, CassetteError> {
        Self::from_json(File::open(path).map_err(CassetteError::Io)?)
    }
}

impl<E: Serialize> ProjectedCassette<E> {
    /// Encodes a typed projection fixture after verifying size bounds, metadata, and that
    /// no serialized field carries a built-in credential pattern or `confidential` literal.
    pub fn to_json(&self, confidential: &[&str]) -> Result<Vec<u8>, CassetteError> {
        let sanitizer = Sanitizer {
            approve_public: &|_| true,
            confidential,
        };
        self.sanitized_json(&sanitizer)
    }

    /// Encodes a typed projection fixture after applying `sanitizer` to metadata and every
    /// serialized string in `exchanges`. Refuses serialization on any unprojected secret.
    pub fn sanitized_json(&self, sanitizer: &Sanitizer<'_>) -> Result<Vec<u8>, CassetteError> {
        if self.schema_version != PROJECTED_SCHEMA_VERSION {
            return Err(CassetteError::UnsupportedSchemaVersion);
        }
        for value in [
            &self.scope.service,
            &self.scope.operation,
            &self.scope.api_version,
            &self.sdk_name,
            &self.sdk_version,
        ] {
            if value.trim().is_empty() || !sanitizer.public(value) {
                return Err(CassetteError::UnapprovedMetadata);
            }
        }
        let empty = EncodedProjectedCassette::<E> {
            schema_version: self.schema_version,
            source: self.source,
            scope: &self.scope,
            sdk_name: &self.sdk_name,
            sdk_version: &self.sdk_version,
            exchanges: &[],
        };
        let mut size = serde_json::to_vec(&empty).map_err(json_error)?.len();
        for (index, exchange) in self.exchanges.iter().enumerate() {
            if index != 0 {
                size += 1;
            }
            let encoded = serde_json::to_vec(exchange).map_err(json_error)?;
            size += encoded.len();
            if size > MAX_CASSETTE_BYTES {
                return Err(CassetteError::TooLarge);
            }
            let value: serde_json::Value = serde_json::from_slice(&encoded).map_err(json_error)?;
            if json_contains_unprojected_secret(&value, sanitizer) {
                return Err(CassetteError::UnprojectedSecret);
            }
        }
        let safe = EncodedProjectedCassette {
            schema_version: self.schema_version,
            source: self.source,
            scope: &self.scope,
            sdk_name: &self.sdk_name,
            sdk_version: &self.sdk_version,
            exchanges: &self.exchanges,
        };
        let bytes = serde_json::to_vec(&safe).map_err(json_error)?;
        if bytes.len() > MAX_CASSETTE_BYTES {
            return Err(CassetteError::TooLarge);
        }
        Ok(bytes)
    }

    /// Validates and encodes in memory before creating a new file. Existing fixtures are never
    /// overwritten.
    pub fn write(
        &self,
        path: impl AsRef<Path>,
        confidential: &[&str],
    ) -> Result<(), CassetteError> {
        let bytes = self.to_json(confidential)?;
        write_new_file(path, &bytes)
    }

    /// Validates with `sanitizer` and encodes in memory before creating a new file.
    pub fn write_sanitized(
        &self,
        path: impl AsRef<Path>,
        sanitizer: &Sanitizer<'_>,
    ) -> Result<(), CassetteError> {
        let bytes = self.sanitized_json(sanitizer)?;
        write_new_file(path, &bytes)
    }
}

fn write_new_file(path: impl AsRef<Path>, bytes: &[u8]) -> Result<(), CassetteError> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .and_then(|mut file| file.write_all(bytes))
        .map_err(CassetteError::Io)
}

fn json_contains_unprojected_secret(root: &serde_json::Value, sanitizer: &Sanitizer<'_>) -> bool {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        match node {
            serde_json::Value::String(text) => {
                if !sanitizer.public(text) {
                    return true;
                }
            }
            serde_json::Value::Array(items) => {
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
                    stack.push(value);
                }
            }
            serde_json::Value::Null | serde_json::Value::Bool(_) | serde_json::Value::Number(_) => {
            }
        }
    }
    false
}

fn sensitive_name(name: &str) -> bool {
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
            | "access-token"
            | "refresh-token"
            | "account-key"
            | "client-secret"
            | "private-key"
            | "skoid"
            | "sktid"
            | "signedoid"
            | "signedtid"
    )
}

/// Real Azure cloud host suffixes redacted as a backstop even under permissive allowlists.
const AZURE_HOST_SUFFIXES: &[&str] = &[
    ".core.windows.net",
    ".core.usgovcloudapi.net",
    ".core.chinacloudapi.cn",
    ".core.cloudapi.de",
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
        "bearer ",
        "bearer\t",
        "sharedkey ",
        "sharedkey\t",
        "sharedkeylite ",
        "sharedkeylite\t",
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
    contains_real_azure_hostname(lower) || contains_bare_base64_key(raw)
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

fn is_std_b64_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/')
}

fn is_urlsafe_b64_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')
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

fn is_high_entropy_b64_key(token: &[u8]) -> bool {
    if !(44..=512).contains(&token.len()) {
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
