use std::fmt;
use std::sync::{Arc, PoisonError, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use azuniverse_clock::Clock;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

use crate::jwt::{AllowedAlgorithms, Claims, Jwt, JwtError, KeySet};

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
    /// Allowed signature algorithms in `jwks` mode. Defaults to both `RS256`
    /// and `ES256`.
    pub allowed_algorithms: AllowedAlgorithms,
}

impl Default for ValidatorConfig {
    fn default() -> Self {
        Self {
            mode: ValidationMode::Off,
            issuers: Vec::new(),
            audiences: Vec::new(),
            tolerance: DEFAULT_TOLERANCE,
            allowed_algorithms: AllowedAlgorithms::all(),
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
    /// `jwks` was chosen without keys permitted by the algorithm policy.
    JwksRequiresKeys,
    /// The validator and JWKS cache allow no signature algorithm in common.
    IncompatibleAlgorithms,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::BasicRequiresLoopback => {
                "basic bearer validation does not verify signatures and requires loopback binding"
            }
            Self::JwksRequiresIssuer => "jwks bearer validation requires an accepted issuer",
            Self::JwksRequiresKeys => "jwks bearer validation requires at least one usable key",
            Self::IncompatibleAlgorithms => {
                "validator and JWKS cache allow no signature algorithm in common"
            }
        })
    }
}

impl std::error::Error for ConfigError {}

/// Why a bearer token failed validation. Structured so callers can map
/// failure modes without matching strings; clients should still receive one
/// uniform error. Never contains the token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Rejected {
    /// Bearer token authentication is disabled (`ValidationMode::Off`).
    Disabled,
    /// Token parsing or signature verification failed.
    Jwt(JwtError),
    /// The `iss` claim is missing or not accepted.
    InvalidIssuer,
    /// The `aud` claim is missing or not accepted.
    InvalidAudience,
    /// The validation timestamp is before the Unix epoch (1970-01-01T00:00:00Z).
    ClockBeforeEpoch,
    /// The `exp` claim is missing or non-finite.
    MissingExpiry,
    /// The token has expired (`now > exp + tolerance`).
    Expired,
    /// The token is not valid yet (`now + tolerance < nbf`).
    NotYetValid,
    /// The token's key is not installed and the remote JWKS could not be
    /// refreshed; `JwksCache::last_refresh_error` says why.
    KeysUnavailable,
}

impl Rejected {
    /// A fixed, token-free diagnostic description.
    pub fn reason(&self) -> &'static str {
        match self {
            Self::Disabled => "bearer tokens are disabled",
            Self::Jwt(error) => error.reason(),
            Self::InvalidIssuer => "the token issuer is not accepted",
            Self::InvalidAudience => "the token audience is not accepted",
            Self::ClockBeforeEpoch => "the clock is before 1970",
            Self::MissingExpiry => "the token has no exp claim",
            Self::Expired => "the token has expired",
            Self::NotYetValid => "the token is not valid yet",
            Self::KeysUnavailable => "the signing keys could not be refreshed",
        }
    }
}

impl fmt::Display for Rejected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.reason())
    }
}

impl std::error::Error for Rejected {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Jwt(error) => Some(error),
            _ => None,
        }
    }
}

impl From<JwtError> for Rejected {
    fn from(error: JwtError) -> Self {
        Self::Jwt(error)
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
    /// A validator; `keys` may be empty except in `jwks` mode, where keys are
    /// filtered to `config.allowed_algorithms` and at least one usable key is
    /// required.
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
        let keys = if config.mode == ValidationMode::Jwks {
            if config.issuers.is_empty() {
                return Err(ConfigError::JwksRequiresIssuer);
            }
            let filtered = keys.filter_algorithms(config.allowed_algorithms);
            if filtered.is_empty() {
                return Err(ConfigError::JwksRequiresKeys);
            }
            filtered
        } else {
            keys
        };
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

    /// The configured signature algorithm policy.
    pub fn allowed_algorithms(&self) -> AllowedAlgorithms {
        self.config.allowed_algorithms
    }

    /// Replaces the verification keys, filtering out any key types excluded by
    /// the configured algorithm policy.
    pub fn replace_keys(&self, keys: KeySet) {
        let filtered = keys.filter_algorithms(self.config.allowed_algorithms);
        *self.keys.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(filtered);
    }

    fn current_keys(&self) -> Arc<KeySet> {
        Arc::clone(&self.keys.read().unwrap_or_else(PoisonError::into_inner))
    }

    /// A `jwks` validator whose keys arrive later from a remote document.
    pub(crate) fn remote(
        config: ValidatorConfig,
        allowed_algorithms: AllowedAlgorithms,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, ConfigError> {
        if config.issuers.is_empty() {
            return Err(ConfigError::JwksRequiresIssuer);
        }
        Ok(Self {
            config: ValidatorConfig {
                mode: ValidationMode::Jwks,
                allowed_algorithms,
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

    /// Validates `token` against the configured audiences at the configured
    /// clock's current time.
    ///
    /// # Errors
    ///
    /// Returns [`Rejected`] with a structured failure reason.
    pub fn validate(&self, token: &str) -> Result<Principal, Rejected> {
        self.validate_with(token, |audience| self.configured_audience(audience))
    }

    /// Validates `token` against the configured audiences at `now`.
    ///
    /// # Errors
    ///
    /// Returns [`Rejected::ClockBeforeEpoch`] when `now < UNIX_EPOCH`, or
    /// another [`Rejected`] variant on validation failure.
    pub fn validate_at(&self, token: &str, now: SystemTime) -> Result<Principal, Rejected> {
        self.validate_at_with(token, now, |audience| self.configured_audience(audience))
    }

    /// Validates `token` at the configured clock's current time, accepting an
    /// audience when `accept_audience` returns true, for request-dependent
    /// audiences.
    ///
    /// # Errors
    ///
    /// Returns [`Rejected`] with a structured failure reason.
    pub fn validate_with(
        &self,
        token: &str,
        accept_audience: impl Fn(&str) -> bool,
    ) -> Result<Principal, Rejected> {
        self.validate_internal(token, self.clock_now_seconds(), accept_audience)
    }

    /// Validates `token` at `now` with a per-request audience predicate.
    ///
    /// # Errors
    ///
    /// Returns [`Rejected::ClockBeforeEpoch`] when `now < UNIX_EPOCH`, or
    /// another [`Rejected`] variant on validation failure.
    pub fn validate_at_with(
        &self,
        token: &str,
        now: SystemTime,
        accept_audience: impl Fn(&str) -> bool,
    ) -> Result<Principal, Rejected> {
        self.validate_internal(token, system_time_seconds(now), accept_audience)
    }

    fn validate_internal(
        &self,
        token: &str,
        now_seconds: Result<f64, Rejected>,
        accept_audience: impl Fn(&str) -> bool,
    ) -> Result<Principal, Rejected> {
        let mode = self.config.mode;
        if mode == ValidationMode::Off {
            return Err(Rejected::Disabled);
        }
        let jwt = Jwt::parse(token)?;
        if mode == ValidationMode::Jwks {
            jwt.verify(&self.current_keys(), self.config.allowed_algorithms)?;
        }
        self.accept_verified_at(jwt, now_seconds, accept_audience)
    }

    pub(crate) fn clock_now_seconds(&self) -> Result<f64, Rejected> {
        let millis = self.clock.now_millis();
        if millis < 0 {
            return Err(Rejected::ClockBeforeEpoch);
        }
        Ok(millis as f64 / 1000.0)
    }

    /// The issuer, audience and time checks for a parsed token whose signature
    /// the caller has already verified (or, in `basic`, deliberately not).
    pub(crate) fn accept_verified_at(
        &self,
        jwt: Jwt<'_>,
        now_seconds: Result<f64, Rejected>,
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
            return Err(Rejected::InvalidIssuer);
        }
        if !claims
            .aud
            .values()
            .iter()
            .any(|audience| accept_audience(audience))
        {
            return Err(Rejected::InvalidAudience);
        }
        self.check_window(claims, now_seconds?)?;
        let claims = jwt.claims;
        Ok(Principal {
            oid: claims.oid,
            tid: claims.tid,
            appid: claims.appid,
            roles: claims.roles,
            verified: mode == ValidationMode::Jwks,
        })
    }

    fn check_window(&self, claims: &Claims, now: f64) -> Result<(), Rejected> {
        let tolerance = self.config.tolerance.as_secs_f64();
        let expiry = claims
            .exp
            .filter(|value| value.is_finite())
            .ok_or(Rejected::MissingExpiry)?;
        if now > expiry + tolerance {
            return Err(Rejected::Expired);
        }
        if claims
            .nbf
            .filter(|value| value.is_finite())
            .is_some_and(|start| now + tolerance < start)
        {
            return Err(Rejected::NotYetValid);
        }
        Ok(())
    }
}

pub(crate) fn system_time_seconds(now: SystemTime) -> Result<f64, Rejected> {
    now.duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs_f64())
        .map_err(|_| Rejected::ClockBeforeEpoch)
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
