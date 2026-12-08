use std::{
    collections::BTreeMap,
    error::Error,
    fmt,
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    path::Path,
};

use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::sanitize::{Sanitizer, json_contains_unprojected_secret};

/// Maximum encoded size of a fixture.
pub const MAX_CASSETTE_BYTES: usize = 16 * 1024;
/// Default schema version written by [`ProjectedCassette::new`].
pub const PROJECTED_SCHEMA_VERSION: u16 = 1;
/// Schema versions accepted by default for [`ProjectedCassette`].
pub const PROJECTED_SCHEMA_VERSIONS: &[u16] = &[1, 2];

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum RecordingSource {
    Synthetic,
    Live,
    Azure,
}

impl RecordingSource {
    /// Returns `true` when the fixture claims a live service origin (`Live` or `Azure`).
    pub const fn is_live(self) -> bool {
        matches!(self, Self::Live | Self::Azure)
    }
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
        write_new_file(path, &bytes)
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

/// A typed, closed-projection cassette whose exchanges are caller-defined domain
/// projections rather than raw wire strings.
///
/// Accepts envelopes with `scope` + `sdk_name` + `sdk_version` or lightweight
/// projection metadata (`api_version`, `case`, `scenario`), and exchange payloads
/// keyed as `exchanges` (array), `responses` (array), or `response` (single object).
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
#[serde(
    try_from = "RawProjectedCassette<E>",
    bound(deserialize = "E: Deserialize<'de>")
)]
pub struct ProjectedCassette<E> {
    pub schema_version: u16,
    pub source: RecordingSource,
    pub scope: Option<Scope>,
    pub sdk_name: Option<String>,
    pub sdk_version: Option<String>,
    pub api_version: Option<String>,
    pub case: Option<String>,
    pub scenario: Option<String>,
    pub exchanges: Vec<E>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, bound(deserialize = "E: Deserialize<'de>"))]
struct RawProjectedCassette<E> {
    schema_version: u16,
    source: RecordingSource,
    #[serde(default)]
    scope: Option<Scope>,
    #[serde(default)]
    sdk_name: Option<String>,
    #[serde(default)]
    sdk_version: Option<String>,
    #[serde(default)]
    api_version: Option<String>,
    #[serde(default)]
    case: Option<String>,
    #[serde(default)]
    scenario: Option<String>,
    #[serde(default)]
    exchanges: Option<Vec<E>>,
    #[serde(default)]
    responses: Option<Vec<E>>,
    #[serde(default = "option_none")]
    response: Option<E>,
}

fn option_none<T>() -> Option<T> {
    None
}

impl<E> TryFrom<RawProjectedCassette<E>> for ProjectedCassette<E> {
    type Error = &'static str;

    fn try_from(raw: RawProjectedCassette<E>) -> Result<Self, Self::Error> {
        let exchanges = match (raw.exchanges, raw.responses, raw.response) {
            (Some(exchanges), None, None) => exchanges,
            (None, Some(responses), None) => responses,
            (None, None, Some(response)) => vec![response],
            (None, None, None) => return Err("missing exchanges, responses, or response field"),
            _ => return Err("projected cassette specifies multiple exchange fields"),
        };
        Ok(Self {
            schema_version: raw.schema_version,
            source: raw.source,
            scope: raw.scope,
            sdk_name: raw.sdk_name,
            sdk_version: raw.sdk_version,
            api_version: raw.api_version,
            case: raw.case,
            scenario: raw.scenario,
            exchanges,
        })
    }
}

#[derive(Serialize)]
struct EncodedProjectedCassette<'a, E> {
    schema_version: u16,
    source: RecordingSource,
    #[serde(skip_serializing_if = "Option::is_none")]
    scope: Option<&'a Scope>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sdk_name: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sdk_version: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    api_version: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    case: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    scenario: Option<&'a str>,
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
            scope: Some(scope),
            sdk_name: Some(sdk_name),
            sdk_version: Some(sdk_version),
            api_version: None,
            case: None,
            scenario: None,
            exchanges,
        }
    }

    /// Creates a lightweight projected cassette keyed by `api_version` rather than `Scope` + SDK.
    pub fn for_api_version(
        source: RecordingSource,
        api_version: String,
        exchanges: Vec<E>,
    ) -> Self {
        Self {
            schema_version: PROJECTED_SCHEMA_VERSION,
            source,
            scope: None,
            sdk_name: None,
            sdk_version: None,
            api_version: Some(api_version),
            case: None,
            scenario: None,
            exchanges,
        }
    }

    /// Overrides the schema version on this projected cassette.
    pub const fn with_schema_version(mut self, schema_version: u16) -> Self {
        self.schema_version = schema_version;
        self
    }

    /// Attaches a top-level `case` label to this projected cassette.
    pub fn with_case(mut self, case: String) -> Self {
        self.case = Some(case);
        self
    }

    /// Attaches a top-level `scenario` label to this projected cassette.
    pub fn with_scenario(mut self, scenario: String) -> Self {
        self.scenario = Some(scenario);
        self
    }

    /// Attaches a [`Scope`] to this projected cassette.
    pub fn with_scope(mut self, scope: Scope) -> Self {
        self.scope = Some(scope);
        self
    }
}

impl<E: DeserializeOwned> ProjectedCassette<E> {
    /// Reads bounded JSON for a typed projection fixture and validates the schema version
    /// against [`PROJECTED_SCHEMA_VERSIONS`].
    pub fn from_json(input: impl Read) -> Result<Self, CassetteError> {
        Self::from_json_with_versions(input, PROJECTED_SCHEMA_VERSIONS)
    }

    /// Reads bounded JSON for a typed projection fixture and validates that `schema_version`
    /// is contained in `supported_versions`.
    pub fn from_json_with_versions(
        mut input: impl Read,
        supported_versions: &[u16],
    ) -> Result<Self, CassetteError> {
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
        if !supported_versions.contains(&cassette.schema_version) {
            return Err(CassetteError::UnsupportedSchemaVersion);
        }
        Ok(cassette)
    }

    pub fn read(path: impl AsRef<Path>) -> Result<Self, CassetteError> {
        Self::from_json(File::open(path).map_err(CassetteError::Io)?)
    }

    pub fn read_with_versions(
        path: impl AsRef<Path>,
        supported_versions: &[u16],
    ) -> Result<Self, CassetteError> {
        Self::from_json_with_versions(
            File::open(path).map_err(CassetteError::Io)?,
            supported_versions,
        )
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
        self.sanitized_json_with_versions(sanitizer, PROJECTED_SCHEMA_VERSIONS)
    }

    /// Encodes a typed projection fixture with an explicit set of accepted schema versions.
    pub fn sanitized_json_with_versions(
        &self,
        sanitizer: &Sanitizer<'_>,
        supported_versions: &[u16],
    ) -> Result<Vec<u8>, CassetteError> {
        if !supported_versions.contains(&self.schema_version) {
            return Err(CassetteError::UnsupportedSchemaVersion);
        }
        if self.scope.is_none()
            && self.api_version.is_none()
            && self.case.is_none()
            && self.scenario.is_none()
        {
            return Err(CassetteError::UnapprovedMetadata);
        }
        if let Some(scope) = &self.scope {
            for value in [&scope.service, &scope.operation, &scope.api_version] {
                if value.trim().is_empty() || !sanitizer.public(value) {
                    return Err(CassetteError::UnapprovedMetadata);
                }
            }
        }
        for value in [
            self.sdk_name.as_deref(),
            self.sdk_version.as_deref(),
            self.api_version.as_deref(),
            self.case.as_deref(),
            self.scenario.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            if value.trim().is_empty() || !sanitizer.public(value) {
                return Err(CassetteError::UnapprovedMetadata);
            }
        }
        let empty = EncodedProjectedCassette::<E> {
            schema_version: self.schema_version,
            source: self.source,
            scope: self.scope.as_ref(),
            sdk_name: self.sdk_name.as_deref(),
            sdk_version: self.sdk_version.as_deref(),
            api_version: self.api_version.as_deref(),
            case: self.case.as_deref(),
            scenario: self.scenario.as_deref(),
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
            scope: self.scope.as_ref(),
            sdk_name: self.sdk_name.as_deref(),
            sdk_version: self.sdk_version.as_deref(),
            api_version: self.api_version.as_deref(),
            case: self.case.as_deref(),
            scenario: self.scenario.as_deref(),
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
