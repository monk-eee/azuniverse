use std::{
    collections::BTreeMap,
    error::Error,
    fmt,
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    path::Path,
};

use percent_encoding::percent_decode_str;
use serde::{Deserialize, Serialize};

/// Maximum encoded size of a fixture.
pub const MAX_CASSETTE_BYTES: usize = 16 * 1024;
const MASK: &str = "REDACTED";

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

fn sensitive_name(name: &str) -> bool {
    matches!(
        name,
        "authorization"
            | "proxy-authorization"
            | "cookie"
            | "set-cookie"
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
            | "x-ms-encryption-key"
            | "access-token"
            | "refresh-token"
            | "account-key"
            | "client-secret"
            | "private-key"
    )
}

fn credential_text(value: &str) -> bool {
    let text = percent_decode_str(value)
        .decode_utf8_lossy()
        .to_ascii_lowercase();
    if let Some((_, authority)) = text.split_once("://")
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
    ]
    .iter()
    .any(|marker| text.contains(marker))
    {
        return true;
    }
    text.split_inclusive(['=', ':']).any(|segment| {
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
    })
}
