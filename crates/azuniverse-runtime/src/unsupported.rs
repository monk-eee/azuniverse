//! Stable operation names and the refusal for operations a product doesn't
//! perform (ADR-0024).
//!
//! The platform names operations and guarantees the refusal status; each
//! product renders the body in its own Azure error format.

use std::collections::BTreeSet;
use std::error::Error;
use std::fmt;

use hyper::header::{CONTENT_TYPE, HeaderMap, HeaderValue};
use hyper::{Method, Response, StatusCode, Uri};

/// The longest request path, in characters, that an unrecognized-operation
/// refusal repeats back to the caller.
pub const MAX_NAMED_PATH_CHARS: usize = 256;

/// One operation of one service, such as Key Vault's `GetSecret`.
///
/// `operation` is the stable ID a product's routes, tests and ledgers share.
/// Use the `operationId` from the service's REST specification when it has
/// one. `spec` optionally says where that ID comes from, such as a file in
/// `azure-rest-api-specs`.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct OperationId {
    service: &'static str,
    operation: &'static str,
    spec: Option<&'static str>,
}

impl OperationId {
    /// The operation `operation` of `service`. Check a product's table with
    /// [`check_operation_ids`].
    pub const fn new(service: &'static str, operation: &'static str) -> Self {
        Self {
            service,
            operation,
            spec: None,
        }
    }

    /// The same operation, with where its ID is specified.
    #[must_use]
    pub const fn with_spec(self, spec: &'static str) -> Self {
        Self {
            spec: Some(spec),
            ..self
        }
    }

    pub const fn service(&self) -> &'static str {
        self.service
    }

    pub const fn operation(&self) -> &'static str {
        self.operation
    }

    pub const fn spec(&self) -> Option<&'static str> {
        self.spec
    }
}

impl fmt::Display for OperationId {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "{} {}", self.service, self.operation)
    }
}

/// Why a table of operation IDs can't serve as stable names.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum InvalidOperationIds {
    /// A service or operation name is empty or has a character other than an
    /// ASCII letter, digit, `_`, `-` or `.`.
    BadName(OperationId),
    /// Two entries name the same operation of the same service.
    Duplicate(OperationId),
}

impl fmt::Display for InvalidOperationIds {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadName(id) => write!(
                out,
                "operation '{id}' needs non-empty names of ASCII letters, digits, '_', '-' or '.'"
            ),
            Self::Duplicate(id) => write!(out, "operation '{id}' is listed twice"),
        }
    }
}

impl Error for InvalidOperationIds {}

/// Checks that every ID in a product's operation table is a usable, unique name.
///
/// A product calls this from a test over the table its routes use, so a
/// renamed or duplicated operation fails before it reaches a ledger.
pub fn check_operation_ids(ids: &[OperationId]) -> Result<(), InvalidOperationIds> {
    let mut seen = BTreeSet::new();
    for id in ids {
        if !is_name(id.service) || !is_name(id.operation) {
            return Err(InvalidOperationIds::BadName(*id));
        }
        if !seen.insert((id.service, id.operation)) {
            return Err(InvalidOperationIds::Duplicate(*id));
        }
    }
    Ok(())
}

fn is_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

/// A refusal status: always a client or server error, never a success.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UnsupportedStatus(StatusCode);

impl UnsupportedStatus {
    /// `501 Not Implemented`, the default.
    pub const NOT_IMPLEMENTED: Self = Self(StatusCode::NOT_IMPLEMENTED);

    /// `status`, or `None` unless it is a 4xx or 5xx status.
    pub fn new(status: StatusCode) -> Option<Self> {
        (status.is_client_error() || status.is_server_error()).then_some(Self(status))
    }

    pub const fn get(self) -> StatusCode {
        self.0
    }
}

impl Default for UnsupportedStatus {
    fn default() -> Self {
        Self::NOT_IMPLEMENTED
    }
}

/// What the caller asked for that the product doesn't do.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Requested {
    /// A recognized operation the product doesn't implement.
    Operation(OperationId),
    /// A request no route recognized, named by its method and path. The query
    /// is left out because it can carry signatures.
    Unrecognized { method: String, path: String },
}

/// The outcome for a request the product won't perform. It never succeeds:
/// [`Unsupported::respond`] always answers with a 4xx or 5xx status.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Unsupported {
    service: &'static str,
    requested: Requested,
    status: UnsupportedStatus,
}

impl Unsupported {
    /// A refusal of `operation`, which the product recognizes but doesn't do.
    pub fn operation(operation: OperationId) -> Self {
        Self {
            service: operation.service,
            requested: Requested::Operation(operation),
            status: UnsupportedStatus::default(),
        }
    }

    /// A refusal of a request to `service` that matched no route.
    pub fn unrecognized(service: &'static str, method: &str, path: &str) -> Self {
        let path = path.split_once('?').map_or(path, |(path, _)| path);
        Self {
            service,
            requested: Requested::Unrecognized {
                method: printable(method),
                path: printable(path),
            },
            status: UnsupportedStatus::default(),
        }
    }

    /// The same refusal with another 4xx or 5xx status.
    #[must_use]
    pub fn with_status(self, status: UnsupportedStatus) -> Self {
        Self { status, ..self }
    }

    pub const fn service(&self) -> &'static str {
        self.service
    }

    pub const fn requested(&self) -> &Requested {
        &self.requested
    }

    pub const fn status(&self) -> StatusCode {
        self.status.get()
    }

    /// The operation's name: its ID, or `METHOD /path` when no route
    /// recognized the request.
    pub fn name(&self) -> String {
        match &self.requested {
            Requested::Operation(id) => id.operation.to_owned(),
            Requested::Unrecognized { method, path } => format!("{method} {path}"),
        }
    }

    /// An English sentence that names the operation, for an error body.
    pub fn message(&self) -> String {
        match &self.requested {
            Requested::Operation(_) => format!(
                "The {} emulator doesn't support the operation '{}'.",
                self.service,
                self.name()
            ),
            Requested::Unrecognized { .. } => format!(
                "The {} emulator doesn't recognize the operation '{}'.",
                self.service,
                self.name()
            ),
        }
    }

    /// The reply, with this refusal's status and the body `envelope` renders.
    pub fn respond(&self, envelope: &impl ErrorEnvelope) -> Response<String> {
        let ErrorBody {
            content_type,
            headers,
            body,
        } = envelope.render(self);
        let mut response = Response::new(body);
        *response.status_mut() = self.status();
        *response.headers_mut() = headers;
        response.headers_mut().insert(CONTENT_TYPE, content_type);
        response
    }
}

impl fmt::Display for Unsupported {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(&self.message())
    }
}

impl Error for Unsupported {}

/// An error body in the product's Azure error format.
#[derive(Clone, Debug)]
pub struct ErrorBody {
    pub content_type: HeaderValue,
    /// Extra headers, such as `x-ms-error-code`.
    pub headers: HeaderMap,
    pub body: String,
}

impl ErrorBody {
    /// A body of type `content_type` with no extra headers.
    pub fn new(content_type: &'static str, body: String) -> Self {
        Self {
            content_type: HeaderValue::from_static(content_type),
            headers: HeaderMap::new(),
            body,
        }
    }
}

/// Renders a refusal in a product's own error format. The platform supplies
/// no Azure error body. A closure `Fn(&Unsupported) -> ErrorBody` is one.
///
/// [`Unsupported::name`] and [`Unsupported::message`] can repeat the request
/// path, which the caller chose, so escape them for the body's format.
pub trait ErrorEnvelope {
    fn render(&self, unsupported: &Unsupported) -> ErrorBody;
}

impl<F: Fn(&Unsupported) -> ErrorBody> ErrorEnvelope for F {
    fn render(&self, unsupported: &Unsupported) -> ErrorBody {
        self(unsupported)
    }
}

/// The answer for every request that matched none of a product's routes.
#[derive(Clone, Debug)]
pub struct UnmatchedFallback<E> {
    service: &'static str,
    status: UnsupportedStatus,
    envelope: E,
}

impl<E: ErrorEnvelope> UnmatchedFallback<E> {
    /// Refuses unmatched requests to `service` with 501 and `envelope`'s body.
    pub fn new(service: &'static str, envelope: E) -> Self {
        Self {
            service,
            status: UnsupportedStatus::default(),
            envelope,
        }
    }

    /// Refuses with `status` instead, such as 400 where Azure answers an
    /// unknown path with a bad-request error.
    #[must_use]
    pub fn with_status(self, status: UnsupportedStatus) -> Self {
        Self { status, ..self }
    }

    /// The refusal of a request to `method` and `uri`.
    ///
    /// The body is ignored. A server that hasn't read it passes it to
    /// [`discard_body`](crate::discard_body) before replying.
    pub fn answer(&self, method: &Method, uri: &Uri) -> Response<String> {
        Unsupported::unrecognized(self.service, method.as_str(), uri.path())
            .with_status(self.status)
            .respond(&self.envelope)
    }
}

#[cfg(feature = "axum")]
impl<E: ErrorEnvelope + Send + Sync + 'static> UnmatchedFallback<E> {
    /// `router` with this refusal for every request that matches no route, and
    /// for a known path with a method it doesn't route. Call it after adding
    /// the last route, because `axum` applies the method fallback only to
    /// routes that exist when it is set.
    pub fn apply(self, router: axum::Router) -> axum::Router {
        let unmatched = std::sync::Arc::new(self);
        let wrong_method = std::sync::Arc::clone(&unmatched);
        router
            .fallback(move |request: axum::extract::Request| handle(unmatched, request))
            .method_not_allowed_fallback(move |request: axum::extract::Request| {
                handle(wrong_method, request)
            })
    }
}

#[cfg(feature = "axum")]
async fn handle<E: ErrorEnvelope + Send + Sync + 'static>(
    fallback: std::sync::Arc<UnmatchedFallback<E>>,
    request: axum::extract::Request,
) -> axum::response::Response {
    use axum::response::IntoResponse as _;

    let reply = fallback.answer(request.method(), request.uri());
    crate::discard_body(request.into_body()).await;
    reply.into_response()
}

fn printable(text: &str) -> String {
    let mut chars = text.chars();
    let mut out: String = chars
        .by_ref()
        .take(MAX_NAMED_PATH_CHARS)
        .map(|c| if c.is_control() { '?' } else { c })
        .collect();
    if chars.next().is_some() {
        out.pop();
        out.push('…');
    }
    out
}

#[cfg(test)]
#[path = "unsupported_tests.rs"]
mod tests;
