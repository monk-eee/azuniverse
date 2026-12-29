//! The bearer token every admin route except the probes requires (ADR-0031).
//!
//! [`AdminAccess`](crate::AdminAccess) keeps other websites out. The token keeps
//! out every program that can't read the product's data folder or environment:
//! other containers, other machines, and other users of this computer.

use std::fmt;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use hyper::header::{AUTHORIZATION, HeaderMap, HeaderValue};
use hyper::{Response, StatusCode};
use subtle::{Choice, ConstantTimeEq as _};
use tempfile::TempDir;

/// The file a product writes its generated token to, in its data folder.
pub const ADMIN_TOKEN_FILE: &str = "admin-token";

/// Every generated token starts with this, so that redactors and secret
/// scanners recognise one in free text.
pub const ADMIN_TOKEN_PREFIX: &str = "azadm_";

/// The paths that answer without a token, so that health checks and
/// orchestrators need no secret.
pub const OPEN_ADMIN_PATHS: [&str; 2] = ["/healthz", "/readyz"];

const MIN_LEN: usize = 32;
const MAX_LEN: usize = 512;
const MAX_FILE_BYTES: u64 = 4096;
const RANDOM_BYTES: usize = 32;

/// An admin token. Its `Debug` output never shows the value, and comparing two
/// tokens takes the same time wherever they differ.
#[derive(Clone)]
pub struct AdminToken(Arc<str>);

impl AdminToken {
    /// A new token with 256 random bits from the operating system.
    ///
    /// # Errors
    ///
    /// Returns the error if the operating system has no random numbers.
    pub fn generate() -> io::Result<Self> {
        let mut bytes = [0_u8; RANDOM_BYTES];
        #[expect(
            clippy::disallowed_methods,
            reason = "the admin token is key material, so it reads the operating system's random source"
        )]
        let filled = getrandom::fill(&mut bytes);
        filled.map_err(io::Error::other)?;
        let mut value = String::with_capacity(ADMIN_TOKEN_PREFIX.len() + 2 * RANDOM_BYTES);
        value.push_str(ADMIN_TOKEN_PREFIX);
        for byte in bytes {
            value.push(char::from(HEX[usize::from(byte >> 4)]));
            value.push(char::from(HEX[usize::from(byte & 0xf)]));
        }
        Ok(Self(value.into()))
    }

    /// A token someone chose. Surrounding white space is removed, so a file may
    /// end with a line break.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidAdminToken`] unless the token has 32 to 512 visible
    /// ASCII characters and no spaces.
    pub fn parse(value: &str) -> Result<Self, InvalidAdminToken> {
        let value = value.trim();
        if !(MIN_LEN..=MAX_LEN).contains(&value.len())
            || !value.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err(InvalidAdminToken);
        }
        Ok(Self(value.into()))
    }

    /// Reads a token from a file someone chose, such as a container secret.
    /// The file keeps its permissions.
    ///
    /// # Errors
    ///
    /// Returns [`AdminTokenError::Read`] or [`AdminTokenError::Invalid`]
    /// naming the file.
    pub fn read_file(path: &Path) -> Result<Self, AdminTokenError> {
        let mut raw = Vec::new();
        std::fs::metadata(path)
            .and_then(|metadata| {
                if metadata.is_file() {
                    std::fs::File::open(path)
                } else {
                    Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "expected a regular file",
                    ))
                }
            })
            .and_then(|file| file.take(MAX_FILE_BYTES + 1).read_to_end(&mut raw))
            .map_err(|source| AdminTokenError::Read {
                path: path.to_owned(),
                source: Arc::new(source),
            })?;
        let invalid = || AdminTokenError::Invalid {
            source: path.display().to_string(),
        };
        if u64::try_from(raw.len()).unwrap_or(u64::MAX) > MAX_FILE_BYTES {
            return Err(invalid());
        }
        let text = std::str::from_utf8(&raw).map_err(|_| invalid())?;
        Self::parse(text).map_err(|_| invalid())
    }

    /// The value, for a client that sends it. Never log it.
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// The `Authorization` header value: `Bearer <token>`. Never log it.
    pub fn bearer(&self) -> String {
        format!("Bearer {}", self.0)
    }

    /// Whether `presented` is this token. Takes the same time for every
    /// presented value of the same length, whichever byte differs; a different
    /// length takes as long as this token's length.
    pub fn matches(&self, presented: &[u8]) -> bool {
        constant_time_eq(self.0.as_bytes(), presented)
    }
}

impl PartialEq for AdminToken {
    fn eq(&self, other: &Self) -> bool {
        self.matches(other.0.as_bytes())
    }
}

impl Eq for AdminToken {}

impl fmt::Debug for AdminToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AdminToken(REDACTED)")
    }
}

const HEX: &[u8; 16] = b"0123456789abcdef";

/// Compares every byte of `expected`, so that the time depends on its length
/// and on nothing else.
fn constant_time_eq(expected: &[u8], presented: &[u8]) -> bool {
    let length = u64::try_from(expected.len())
        .unwrap_or(u64::MAX)
        .ct_eq(&u64::try_from(presented.len()).unwrap_or(u64::MAX));
    let bytes = expected
        .iter()
        .enumerate()
        .fold(Choice::from(1), |same, (index, byte)| {
            same & byte.ct_eq(presented.get(index).unwrap_or(&!byte))
        });
    bool::from(length & bytes)
}

/// The value is not a usable admin token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidAdminToken;

impl fmt::Display for InvalidAdminToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an admin token needs 32 to 512 visible ASCII characters and no spaces")
    }
}

impl std::error::Error for InvalidAdminToken {}

/// The admin token could not be read or created.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum AdminTokenError {
    /// The file could not be read.
    Read {
        /// The file.
        path: PathBuf,
        /// Why.
        source: Arc<io::Error>,
    },
    /// The file or variable doesn't hold a usable token.
    Invalid {
        /// The file or variable.
        source: String,
    },
    /// The generated token could not be written.
    Write {
        /// The file.
        path: PathBuf,
        /// Why.
        source: Arc<io::Error>,
    },
}

impl fmt::Display for AdminTokenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read { path, source } => {
                write!(
                    f,
                    "could not read the admin token from {}: {source}",
                    path.display()
                )
            }
            Self::Invalid { source } => write!(f, "{source}: {InvalidAdminToken}"),
            Self::Write { path, source } => {
                write!(
                    f,
                    "could not write the admin token to {}: {source}",
                    path.display()
                )
            }
        }
    }
}

impl std::error::Error for AdminTokenError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Read { source, .. } | Self::Write { source, .. } => Some(source.as_ref()),
            Self::Invalid { .. } => None,
        }
    }
}

/// Where the admin token of a running product comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum AdminTokenSource {
    /// The value of a variable, such as `AZCRATE_ADMIN_TOKEN`.
    Variable {
        /// The variable.
        name: String,
        /// Its value.
        token: AdminToken,
    },
    /// A file someone chose with `--admin-token-file` or
    /// `<PRODUCT>_ADMIN_TOKEN_FILE`.
    File(PathBuf),
    /// Generated at the first start into [`ADMIN_TOKEN_FILE`] in the data
    /// folder, and read from there at every later start; in a private
    /// temporary folder when state is in memory.
    Generated,
}

/// A product's admin token, checked on every admin request.
///
/// Get one from [`RuntimeConfig::load_admin_token`](crate::RuntimeConfig::load_admin_token)
/// and pass it to [`Admin::new`](crate::Admin::new) and
/// [`TestClockRoutes::new`](crate::TestClockRoutes::new). A server that isn't
/// built with [`Admin`](crate::Admin) calls [`Self::check`] for every request.
#[derive(Clone)]
pub struct AdminAuth(Arc<Inner>);

struct Inner {
    token: AdminToken,
    realm: String,
    variable: String,
    file: Option<PathBuf>,
    _temporary: Option<TempDir>,
}

impl AdminAuth {
    /// Checks `token` on behalf of `product`, whose name is used in
    /// `WWW-Authenticate` and in the variable a refusal names.
    pub fn new(product: &str, token: AdminToken) -> Self {
        Self::build(product, token, None, None)
    }

    pub(crate) fn build(
        product: &str,
        token: AdminToken,
        file: Option<PathBuf>,
        temporary: Option<TempDir>,
    ) -> Self {
        Self(Arc::new(Inner {
            token,
            realm: format!("{product} admin"),
            variable: product_variable(product, "ADMIN_TOKEN"),
            file,
            _temporary: temporary,
        }))
    }

    /// The token, for a client in the same process.
    pub fn token(&self) -> &AdminToken {
        &self.0.token
    }

    /// The file that holds the token, if there is one.
    pub fn file(&self) -> Option<&Path> {
        self.0.file.as_deref()
    }

    /// Accepts [`OPEN_ADMIN_PATHS`] and requests with
    /// `Authorization: Bearer <token>`.
    ///
    /// # Errors
    ///
    /// Returns [`AdminUnauthorized`] for a missing or wrong token.
    pub fn check(&self, path: &str, headers: &HeaderMap) -> Result<(), AdminUnauthorized> {
        if OPEN_ADMIN_PATHS.contains(&path) {
            return Ok(());
        }
        let mut values = headers.get_all(AUTHORIZATION).iter();
        let (Some(value), None) = (values.next(), values.next()) else {
            return Err(self.refuse(false));
        };
        let Some(presented) = bearer(value.as_bytes()) else {
            return Err(self.refuse(false));
        };
        if self.0.token.matches(presented) {
            Ok(())
        } else {
            Err(self.refuse(true))
        }
    }

    fn refuse(&self, wrong: bool) -> AdminUnauthorized {
        AdminUnauthorized {
            wrong,
            realm: self.0.realm.clone(),
            variable: self.0.variable.clone(),
        }
    }

    /// Requires the token on every request to `router` except
    /// [`OPEN_ADMIN_PATHS`], before it is routed. The body of a refused
    /// request is read and dropped first.
    #[cfg(feature = "axum")]
    pub fn protect(&self, router: axum::Router) -> axum::Router {
        router.layer(axum::middleware::from_fn_with_state(self.clone(), guard))
    }
}

impl fmt::Debug for AdminAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AdminAuth")
            .field("token", &self.0.token)
            .field("realm", &self.0.realm)
            .field("file", &self.0.file)
            .finish()
    }
}

/// The token after `Bearer `, with the scheme in any case.
fn bearer(value: &[u8]) -> Option<&[u8]> {
    let (scheme, rest) = value.split_at_checked(7)?;
    if !scheme.eq_ignore_ascii_case(b"bearer ") {
        return None;
    }
    let start = rest.iter().position(|b| *b != b' ')?;
    let token = &rest[start..];
    let end = token.iter().rposition(|b| *b != b' ')?;
    Some(&token[..=end])
}

#[cfg(feature = "axum")]
async fn guard(
    axum::extract::State(auth): axum::extract::State<AdminAuth>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::response::IntoResponse as _;

    match auth.check(request.uri().path(), request.headers()) {
        Ok(()) => next.run(request).await,
        Err(refusal) => {
            crate::discard_body(request.into_body()).await;
            refusal.into_response().into_response()
        }
    }
}

/// A request without the right admin token. Answer it with
/// [`Self::into_response`]: 401 with `WWW-Authenticate: Bearer`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdminUnauthorized {
    wrong: bool,
    realm: String,
    variable: String,
}

impl AdminUnauthorized {
    /// Whether a token was sent but was wrong.
    pub fn wrong_token(&self) -> bool {
        self.wrong
    }

    /// The `WWW-Authenticate` value from RFC 6750.
    pub fn challenge(&self) -> String {
        if self.wrong {
            format!(r#"Bearer realm="{}", error="invalid_token""#, self.realm)
        } else {
            format!(r#"Bearer realm="{}""#, self.realm)
        }
    }

    /// The response body: `error` is `unauthorized`, `error_description` says
    /// where the token is.
    pub fn to_json(&self) -> String {
        serde_json::json!({ "error": "unauthorized", "error_description": self.to_string() })
            .to_string()
    }

    /// The complete 401 response.
    pub fn into_response(self) -> Response<String> {
        let mut response = Response::new(self.to_json());
        *response.status_mut() = StatusCode::UNAUTHORIZED;
        let headers = response.headers_mut();
        headers.insert(
            hyper::header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        let challenge = HeaderValue::from_str(&self.challenge())
            .unwrap_or_else(|_| HeaderValue::from_static("Bearer"));
        headers.insert(hyper::header::WWW_AUTHENTICATE, challenge);
        headers.insert(
            hyper::header::CACHE_CONTROL,
            HeaderValue::from_static("no-store"),
        );
        response
    }
}

impl fmt::Display for AdminUnauthorized {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let lead = if self.wrong {
            "The admin token is wrong."
        } else {
            "This admin API needs the header Authorization: Bearer <admin token>."
        };
        write!(
            f,
            "{lead} The token is the value of {variable}, the file named by \
             --admin-token-file or {variable}_FILE, or the file {ADMIN_TOKEN_FILE} \
             in the data folder.",
            variable = self.variable
        )
    }
}

impl std::error::Error for AdminUnauthorized {}

/// `AZCRATE_ADMIN_TOKEN` for `azcrate` and `ADMIN_TOKEN`.
pub(crate) fn product_variable(product: &str, suffix: &str) -> String {
    let mut name: String = product
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect();
    name.push('_');
    name.push_str(suffix);
    name
}

/// Reads the generated token from `path`, or creates it there. Never replaces
/// a file; a second process that loses the race reads the winner's token.
pub(crate) fn load_or_generate(path: &Path) -> Result<AdminToken, AdminTokenError> {
    let write_err = |source: io::Error| AdminTokenError::Write {
        path: path.to_owned(),
        source: Arc::new(source),
    };
    if !path.exists() {
        let token = AdminToken::generate().map_err(write_err)?;
        match crate::write_new_private_file(path, token.expose().as_bytes()) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(write_err(error)),
        }
    }
    crate::keep_private(path).map_err(|error| write_err(io::Error::other(error)))?;
    AdminToken::read_file(path)
}

/// Writes a fresh token into a new private temporary folder, for a product
/// that keeps its state in memory.
pub(crate) fn generate_temporary() -> Result<(AdminToken, PathBuf, TempDir), AdminTokenError> {
    let folder = crate::create_private_temp_dir("azuniverse-admin-").map_err(|source| {
        AdminTokenError::Write {
            path: PathBuf::from("azuniverse-admin-*"),
            source: Arc::new(source),
        }
    })?;
    let path = folder.path().join(ADMIN_TOKEN_FILE);
    let token = AdminToken::generate().map_err(|source| AdminTokenError::Write {
        path: path.clone(),
        source: Arc::new(source),
    })?;
    crate::write_new_private_file(&path, token.expose().as_bytes()).map_err(|source| {
        AdminTokenError::Write {
            path: path.clone(),
            source: Arc::new(source),
        }
    })?;
    crate::keep_private(&path).map_err(|source| AdminTokenError::Write {
        path: path.clone(),
        source: Arc::new(io::Error::other(source)),
    })?;
    Ok((token, path, folder))
}

#[cfg(test)]
#[path = "admin_token_tests.rs"]
mod tests;
