use std::fmt;
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use azuniverse_clock::Clock;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

use crate::jwt::{Claims, Jwt, JwtError, KeySet};

/// Entra's own clock-skew tolerance for `exp` and `nbf`.
pub const DEFAULT_TOLERANCE: Duration = Duration::from_secs(300);

/// How bearer tokens are validated.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ValidationMode {
    /// Bearer authentication is disabled: no challenge is required, and a
    /// presented token is rejected.
    #[default]
    Off,
    /// Claims only, without signature verification. Loopback only.
    Basic,
    /// Signature, issuer, audience and time window against a JWKS.
    Jwks,
}

impl ValidationMode {
    /// Whether requests must carry a bearer token.
    pub fn requires_authentication(self) -> bool {
        !matches!(self, Self::Off)
    }
}

/// Validator settings. Products supply issuers and audiences.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatorConfig {
    /// The mode.
    pub mode: ValidationMode,
    /// Accepted `iss` values, compared without a trailing slash. Required
    /// for `jwks`. When empty in `basic`, any Entra-shaped issuer is accepted.
    pub issuers: Vec<String>,
    /// Accepted `aud` values for [`Validator::validate`], compared
    /// case-insensitively without a trailing slash.
    pub audiences: Vec<String>,
    /// Allowed clock skew on `exp` and `nbf`.
    pub tolerance: Duration,
}

impl Default for ValidatorConfig {
    fn default() -> Self {
        Self {
            mode: ValidationMode::Off,
            issuers: Vec::new(),
            audiences: Vec::new(),
            tolerance: DEFAULT_TOLERANCE,
        }
    }
}

impl ValidatorConfig {
    /// Checks settings that depend on the listener: `basic` verifies no
    /// signatures and is refused unless every listener is loopback.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError`] naming the problem.
    pub fn check(&self, loopback: bool) -> Result<(), ConfigError> {
        match self.mode {
            ValidationMode::Basic if !loopback => Err(ConfigError::BasicRequiresLoopback),
            ValidationMode::Jwks if self.issuers.is_empty() => Err(ConfigError::JwksRequiresIssuer),
            _ => Ok(()),
        }
    }
}

/// Validator settings are unusable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConfigError {
    /// `basic` was chosen with a non-loopback listener.
    BasicRequiresLoopback,
    /// `jwks` was chosen without an accepted issuer.
    JwksRequiresIssuer,
    /// `jwks` was chosen without keys.
    JwksRequiresKeys,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::BasicRequiresLoopback => {
                "basic bearer validation does not verify signatures and requires loopback binding"
            }
            Self::JwksRequiresIssuer => "jwks bearer validation requires an accepted issuer",
            Self::JwksRequiresKeys => "jwks bearer validation requires at least one key",
        })
    }
}

impl std::error::Error for ConfigError {}

/// A token that failed validation. The reason is for diagnostics; clients
/// should receive one uniform error. It never contains the token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rejected(pub &'static str);

impl fmt::Display for Rejected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for Rejected {}

impl From<JwtError> for Rejected {
    fn from(error: JwtError) -> Self {
        Self(error.reason())
    }
}

/// The caller a validated token identifies.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Principal {
    /// Object id.
    pub oid: Option<String>,
    /// Tenant id.
    pub tid: Option<String>,
    /// Application id.
    pub appid: Option<String>,
    /// The `roles` claim, if present.
    pub roles: Option<Vec<String>>,
    /// Whether the signature was verified. Roles from an unverified token
    /// are caller-chosen and must not grant access.
    pub verified: bool,
}

impl Principal {
    /// Roles that may be trusted for authorization: those of a verified token.
    pub fn trusted_roles(&self) -> Option<&[String]> {
        self.roles.as_deref().filter(|_| self.verified)
    }
}

/// Validates bearer tokens with an injected clock.
pub struct Validator {
    config: ValidatorConfig,
    keys: RwLock<Arc<KeySet>>,
    clock: Arc<dyn Clock>,
}

impl fmt::Debug for Validator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Validator")
            .field("config", &self.config)
            .field("keys", &self.current_keys())
            .finish_non_exhaustive()
    }
}

impl Validator {
    /// A validator; `keys` may be empty except in `jwks` mode.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::JwksRequiresIssuer`] or
    /// [`ConfigError::JwksRequiresKeys`] for an unusable `jwks` setup.
    pub fn new(
        config: ValidatorConfig,
        keys: KeySet,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, ConfigError> {
        if config.mode == ValidationMode::Jwks {
            if config.issuers.is_empty() {
                return Err(ConfigError::JwksRequiresIssuer);
            }
            if keys.is_empty() {
                return Err(ConfigError::JwksRequiresKeys);
            }
        }
        Ok(Self {
            config,
            keys: RwLock::new(Arc::new(keys)),
            clock,
        })
    }

    /// The mode.
    pub fn mode(&self) -> ValidationMode {
        self.config.mode
    }

    /// Replaces the verification keys, for example after a key rotation.
    pub fn replace_keys(&self, keys: KeySet) {
        *self.keys.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(keys);
    }

    fn current_keys(&self) -> Arc<KeySet> {
        Arc::clone(&self.keys.read().unwrap_or_else(PoisonError::into_inner))
    }

    /// A `jwks` validator whose keys arrive later from a remote document.
    pub(crate) fn remote(
        config: ValidatorConfig,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, ConfigError> {
        if config.issuers.is_empty() {
            return Err(ConfigError::JwksRequiresIssuer);
        }
        Ok(Self {
            config: ValidatorConfig {
                mode: ValidationMode::Jwks,
                ..config
            },
            keys: RwLock::new(Arc::new(KeySet::default())),
            clock,
        })
    }

    pub(crate) fn configured_audience(&self, audience: &str) -> bool {
        self.config
            .audiences
            .iter()
            .any(|accepted| normalize(accepted) == normalize(audience))
    }

    /// Validates `token` against the configured audiences.
    ///
    /// # Errors
    ///
    /// Returns [`Rejected`] with a token-free reason.
    pub fn validate(&self, token: &str) -> Result<Principal, Rejected> {
        self.validate_with(token, |audience| self.configured_audience(audience))
    }

    /// Validates `token`, accepting an audience when `accept_audience`
    /// returns true, for audiences that depend on the request.
    ///
    /// # Errors
    ///
    /// Returns [`Rejected`] with a token-free reason.
    pub fn validate_with(
        &self,
        token: &str,
        accept_audience: impl Fn(&str) -> bool,
    ) -> Result<Principal, Rejected> {
        let mode = self.config.mode;
        if mode == ValidationMode::Off {
            return Err(Rejected("bearer tokens are disabled"));
        }
        let jwt = Jwt::parse(token)?;
        if mode == ValidationMode::Jwks {
            jwt.verify(&self.current_keys())?;
        }
        self.accept_verified(jwt, accept_audience)
    }

    /// The issuer, audience and time checks for a parsed token whose signature
    /// the caller has already verified (or, in `basic`, deliberately not).
    pub(crate) fn accept_verified(
        &self,
        jwt: Jwt<'_>,
        accept_audience: impl Fn(&str) -> bool,
    ) -> Result<Principal, Rejected> {
        let mode = self.config.mode;
        let claims = &jwt.claims;
        let issuer = claims.iss.as_deref().unwrap_or_default();
        let issuer_ok = if self.config.issuers.is_empty() {
            mode == ValidationMode::Basic && entra_issuer(issuer)
        } else {
            self.config
                .issuers
                .iter()
                .any(|accepted| accepted.trim_end_matches('/') == issuer.trim_end_matches('/'))
        };
        if !issuer_ok {
            return Err(Rejected("the token issuer is not accepted"));
        }
        if !claims
            .aud
            .values()
            .iter()
            .any(|audience| accept_audience(audience))
        {
            return Err(Rejected("the token audience is not accepted"));
        }
        self.check_window(claims)?;
        let claims = jwt.claims;
        Ok(Principal {
            oid: claims.oid,
            tid: claims.tid,
            appid: claims.appid,
            roles: claims.roles,
            verified: mode == ValidationMode::Jwks,
        })
    }

    fn check_window(&self, claims: &Claims) -> Result<(), Rejected> {
        let now = self.clock.now_millis() as f64 / 1000.0;
        let tolerance = self.config.tolerance.as_secs_f64();
        let expiry = claims.exp.ok_or(Rejected("the token has no exp claim"))?;
        if now > expiry + tolerance {
            return Err(Rejected("the token has expired"));
        }
        if claims.nbf.is_some_and(|start| now + tolerance < start) {
            return Err(Rejected("the token is not valid yet"));
        }
        Ok(())
    }
}

fn normalize(value: &str) -> String {
    value.trim_end_matches('/').to_ascii_lowercase()
}

/// `https://sts.windows.net/{tenant}/` or `https://login.microsoftonline.com/{tenant}/v2.0`.
fn entra_issuer(issuer: &str) -> bool {
    let tenant = issuer
        .strip_prefix("https://sts.windows.net/")
        .and_then(|rest| rest.strip_suffix('/'))
        .or_else(|| {
            issuer
                .strip_prefix("https://login.microsoftonline.com/")
                .and_then(|rest| rest.strip_suffix("/v2.0"))
        });
    tenant.is_some_and(|tenant| {
        !tenant.is_empty()
            && tenant
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.'))
    })
}

/// The token of an `Authorization: Bearer <token>` header value.
pub fn bearer(authorization: &str) -> Option<&str> {
    let (scheme, token) = authorization.split_once(' ')?;
    let token = token.trim();
    (scheme.eq_ignore_ascii_case("bearer") && !token.is_empty()).then_some(token)
}

/// What may be logged about a bearer token: a SHA-256 fingerprint and the
/// permitted claims, read without verification. The token itself is not kept.
#[derive(Clone, PartialEq)]
pub struct TokenAudit {
    fingerprint: String,
    claims: Option<Claims>,
}

impl TokenAudit {
    /// Audits `token`. Unparseable tokens keep only their fingerprint.
    pub fn of(token: &str) -> Self {
        let digest = ring::digest::digest(&ring::digest::SHA256, token.as_bytes());
        let fingerprint = digest
            .as_ref()
            .iter()
            .take(8)
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        Self {
            fingerprint: format!("sha256:{fingerprint}"),
            claims: Jwt::parse(token).ok().map(|jwt| jwt.claims),
        }
    }

    /// `sha256:` and the first 16 hex digits of the token's SHA-256.
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }
}

impl fmt::Debug for TokenAudit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl fmt::Display for TokenAudit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "token {}", self.fingerprint)?;
        let Some(claims) = &self.claims else {
            return f.write_str(" (unparsed)");
        };
        let text = |value: &Option<String>| value.clone().unwrap_or_else(|| "-".into());
        let seconds =
            |value: Option<f64>| value.map_or_else(|| "-".into(), |value| format!("{value}"));
        write!(
            f,
            " iss={} aud={:?} oid={} tid={} appid={} roles={:?} exp={} nbf={}",
            text(&claims.iss),
            claims.aud.values(),
            text(&claims.oid),
            text(&claims.tid),
            text(&claims.appid),
            claims.roles.as_deref().unwrap_or_default(),
            seconds(claims.exp),
            seconds(claims.nbf),
        )
    }
}

/// Encodes JSON as an unsigned (`alg: none`) compact token, for `basic`-mode
/// tests and examples.
pub fn unsigned_token(claims: &serde_json::Value) -> String {
    format!(
        "{}.{}.",
        URL_SAFE_NO_PAD.encode(r#"{"alg":"none","typ":"JWT"}"#),
        URL_SAFE_NO_PAD.encode(claims.to_string())
    )
}

#[cfg(test)]
#[path = "validate_tests.rs"]
mod tests;
