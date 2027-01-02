//! Remote JWKS validation over `azuniverse-http`, extracted from Azuifer
//! v0.4.0's `azuifer-core/src/oauth.rs` and `oauth/jwks.rs`.
//!
//! - Concurrent refreshes coalesce into one upstream request (`uniflight`).
//! - A refresh whose caller saw older keys than are now installed does not
//!   fetch again.
//! - An unknown key id triggers at most one refresh per
//!   [`RemoteJwksOptions::miss_interval`], measured on the injected clock and
//!   counting failed refreshes. Key ids from tokens are never cached.
//! - Fetches use [`GetPolicy`]: a 1 MiB cap, per-attempt and total timeouts,
//!   and retries only for transport failures, timeouts, 429 and 5xx.
//! - A failed refresh keeps the last valid key set. Its reason stays
//!   available from [`JwksCache::last_refresh_error`] until a refresh
//!   succeeds, and a token whose key is unknown while the keys can't be
//!   refreshed is refused with [`Rejected::KeysUnavailable`].

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant, SystemTime};

use azuniverse_clock::Clock;
use azuniverse_http::{GetError, GetPolicy, HttpClient, Refresh, Uri};

use crate::jwt::{AllowedAlgorithms, Jwt, JwtError, KeySet};
use crate::validate::{
    ConfigError, Principal, Rejected, Validator, ValidatorConfig, system_time_seconds,
};

/// Azuifer's limit on a JWKS document.
pub const MAX_JWKS_BYTES: usize = 1024 * 1024;

/// Remote JWKS tuning. The defaults are Azuifer v0.4.0's (100 ms base backoff,
/// 1 s cap).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemoteJwksOptions {
    /// Timeout for one HTTP attempt.
    pub attempt_timeout: Duration,
    /// Timeout for the whole fetch, including retries and delays.
    pub total_timeout: Duration,
    /// Retries after the first attempt, for recoverable failures only.
    pub retries: u32,
    /// Base delay before the first retry. Set both `retry_delay` and
    /// `retry_max_delay` to `Duration::ZERO` for zero-delay retries.
    pub retry_delay: Duration,
    /// Maximum capped backoff delay between retries.
    pub retry_max_delay: Duration,
    /// Shortest time between refreshes triggered by unknown key ids.
    pub miss_interval: Duration,
    /// Signature algorithms and key types accepted when loading the JWKS.
    pub allowed_algorithms: AllowedAlgorithms,
}

impl Default for RemoteJwksOptions {
    fn default() -> Self {
        Self {
            attempt_timeout: Duration::from_secs(3),
            total_timeout: Duration::from_secs(10),
            retries: 2,
            retry_delay: Duration::from_millis(100),
            retry_max_delay: Duration::from_secs(1),
            miss_interval: Duration::from_secs(30),
            allowed_algorithms: AllowedAlgorithms::all(),
        }
    }
}

/// A JWKS refresh failed. The previous keys stay installed.
#[derive(Debug)]
#[non_exhaustive]
pub enum JwksFetchError {
    /// The HTTP fetch failed after any permitted retries.
    Fetch(GetError),
    /// The document is not a usable JWKS under the configured algorithm policy.
    InvalidDocument(JwtError),
    /// The coalesced refresh task panicked.
    Panicked,
}

impl fmt::Display for JwksFetchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Fetch(GetError::TooLarge) => write!(
                f,
                "the JWKS exceeds the {MAX_JWKS_BYTES}-byte limit; remove old signing keys at the issuer"
            ),
            Self::Fetch(error) => write!(f, "could not fetch the JWKS: {error}"),
            Self::InvalidDocument(error) => fmt::Display::fmt(error, f),
            Self::Panicked => f.write_str("the JWKS refresh task panicked"),
        }
    }
}

impl std::error::Error for JwksFetchError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Fetch(error) => Some(error),
            Self::InvalidDocument(error) => Some(error),
            Self::Panicked => None,
        }
    }
}

type RefreshResult = Result<(), Arc<JwksFetchError>>;

/// A cached remote JWKS document.
pub struct JwksCache {
    client: HttpClient,
    uri: Uri,
    policy: GetPolicy,
    clock: tick::Clock,
    miss_interval: Duration,
    allowed_algorithms: AllowedAlgorithms,
    keys: RwLock<Arc<KeySet>>,
    refresh: Refresh<(), RefreshResult>,
    last_miss: Mutex<Option<Instant>>,
    last_miss_warning: Mutex<Option<Instant>>,
    last_error: Mutex<Option<Arc<JwksFetchError>>>,
}

impl fmt::Debug for JwksCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JwksCache")
            .field("keys", &self.keys())
            .field("miss_interval", &self.miss_interval)
            .field("allowed_algorithms", &self.allowed_algorithms)
            .finish_non_exhaustive()
    }
}

impl JwksCache {
    /// An empty cache for the document at `uri`. Validate the URI against the
    /// product's outbound policy first; `client` decides how it is dialed.
    ///
    /// # Errors
    ///
    /// Returns [`GetError::InvalidPolicy`] for out-of-range options.
    pub fn new(
        client: HttpClient,
        uri: Uri,
        clock: tick::Clock,
        options: RemoteJwksOptions,
    ) -> Result<Self, GetError> {
        let base = GetPolicy::new(
            MAX_JWKS_BYTES,
            options.attempt_timeout,
            options.total_timeout,
        )?;
        let policy = if options.retry_delay.is_zero() && options.retry_max_delay.is_zero() {
            base.with_retries(options.retries, Duration::ZERO)?
        } else {
            base.with_exponential_backoff(
                options.retries,
                options.retry_delay,
                options.retry_max_delay,
            )?
        };
        Ok(Self {
            client,
            uri,
            policy,
            clock,
            miss_interval: options.miss_interval,
            allowed_algorithms: options.allowed_algorithms,
            keys: RwLock::new(Arc::new(KeySet::default())),
            refresh: Refresh::new(),
            last_miss: Mutex::new(None),
            last_miss_warning: Mutex::new(None),
            last_error: Mutex::new(None),
        })
    }

    /// The signature algorithm policy enforced when loading keys.
    pub fn allowed_algorithms(&self) -> AllowedAlgorithms {
        self.allowed_algorithms
    }

    /// The installed keys; empty until the first successful refresh.
    pub fn keys(&self) -> Arc<KeySet> {
        Arc::clone(&self.keys.read().unwrap_or_else(PoisonError::into_inner))
    }

    /// Why the most recent refresh failed, or `None` if it succeeded or none
    /// has run. A successful refresh clears it.
    pub fn last_refresh_error(&self) -> Option<Arc<JwksFetchError>> {
        self.last_error
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Fetches and installs the document, sharing one request with concurrent
    /// callers. Call at startup and periodically.
    ///
    /// # Errors
    ///
    /// Returns the shared [`JwksFetchError`]; the previous keys stay installed.
    pub async fn refresh(&self) -> RefreshResult {
        self.coalesced(false, self.keys()).await
    }

    async fn coalesced(&self, on_miss: bool, observed: Arc<KeySet>) -> RefreshResult {
        self.refresh
            .execute(&(), || async {
                if !Arc::ptr_eq(&observed, &self.keys()) {
                    return Ok(());
                }
                if on_miss {
                    let last = *self
                        .last_miss
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    let now = self.clock.instant();
                    if last.is_some_and(|at| now.saturating_duration_since(at) < self.miss_interval)
                    {
                        return Ok(());
                    }
                }
                let fetched = self.fetch().await;
                if on_miss {
                    *self
                        .last_miss
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner) = Some(self.clock.instant());
                }
                let keys = fetched.map_err(|error| self.record_failure(error))?;
                *self.keys.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(keys);
                *self
                    .last_error
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = None;
                Ok(())
            })
            .await
            .unwrap_or_else(|_| Err(self.record_failure(JwksFetchError::Panicked)))
    }

    /// Keeps `error` for [`Self::last_refresh_error`] and returns it shared.
    fn record_failure(&self, error: JwksFetchError) -> Arc<JwksFetchError> {
        let error = Arc::new(error);
        *self
            .last_error
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&error));
        error
    }

    async fn fetch(&self) -> Result<KeySet, JwksFetchError> {
        let document = self
            .policy
            .get(&self.client, self.uri.clone(), &self.clock)
            .await
            .map_err(JwksFetchError::Fetch)?;
        KeySet::from_jwks_with_algorithms(&document, self.allowed_algorithms)
            .map_err(JwksFetchError::InvalidDocument)
    }

    fn warn_on_miss_failure(&self, error: &JwksFetchError) {
        {
            let mut last = self
                .last_miss_warning
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let now = self.clock.instant();
            if last.is_some_and(|at| now.saturating_duration_since(at) < self.miss_interval) {
                return;
            }
            *last = Some(now);
        }
        let (base, _) = self.uri.clone().into_parts();
        tracing::warn!(
            issuer = base.as_ref().map(|base| tracing::field::display(base.origin())),
            reason = %error,
            "JWKS refresh failed; keeping the last valid signing keys"
        );
    }

    /// Verifies a parsed token under `allowed`, refreshing once on an unknown
    /// key id.
    async fn verify(&self, jwt: &Jwt<'_>, allowed: AllowedAlgorithms) -> Result<(), Rejected> {
        let keys = self.keys();
        match jwt.verify(&keys, allowed) {
            Err(JwtError::UnknownKey) => {
                let refreshed = self.coalesced(true, keys).await;
                if let Err(error) = &refreshed {
                    self.warn_on_miss_failure(error);
                }
                // A failed refresh keeps the old keys, so the retry can still
                // succeed. Otherwise report the failure, including one whose
                // retry the miss interval skipped, rather than an unknown key.
                match jwt.verify(&self.keys(), allowed) {
                    Err(JwtError::UnknownKey)
                        if refreshed.is_err() || self.last_refresh_error().is_some() =>
                    {
                        Err(Rejected::KeysUnavailable)
                    }
                    other => other.map_err(Rejected::from),
                }
            }
            other => other.map_err(Rejected::from),
        }
    }
}

/// `jwks` validation against a [`JwksCache`].
#[derive(Debug)]
pub struct RemoteJwksValidator {
    validator: Validator,
    cache: Arc<JwksCache>,
}

impl RemoteJwksValidator {
    /// A validator using `config`'s issuers, audiences, tolerance, and
    /// algorithm policy (intersected with `cache`'s policy); its mode is
    /// always `jwks`.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::JwksRequiresIssuer`] without an issuer, or
    /// [`ConfigError::IncompatibleAlgorithms`] if `config` and `cache` allow
    /// no signature algorithm in common.
    pub fn new(
        config: ValidatorConfig,
        cache: Arc<JwksCache>,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, ConfigError> {
        let allowed = config
            .allowed_algorithms
            .intersection(cache.allowed_algorithms())
            .ok_or(ConfigError::IncompatibleAlgorithms)?;
        Ok(Self {
            validator: Validator::remote(config, allowed, clock)?,
            cache,
        })
    }

    /// The shared cache.
    pub fn cache(&self) -> &Arc<JwksCache> {
        &self.cache
    }

    /// The effective signature algorithm policy.
    pub fn allowed_algorithms(&self) -> AllowedAlgorithms {
        self.validator.allowed_algorithms()
    }

    /// Validates `token` against the configured audiences at the configured
    /// clock's current time.
    ///
    /// # Errors
    ///
    /// Returns [`Rejected`] with a structured failure reason.
    pub async fn validate(&self, token: &str) -> Result<Principal, Rejected> {
        self.validate_with(token, |audience| {
            self.validator.configured_audience(audience)
        })
        .await
    }

    /// Validates `token` against the configured audiences at `now`.
    ///
    /// # Errors
    ///
    /// Returns [`Rejected::ClockBeforeEpoch`] when `now < UNIX_EPOCH`, or
    /// another [`Rejected`] variant on validation failure.
    pub async fn validate_at(&self, token: &str, now: SystemTime) -> Result<Principal, Rejected> {
        self.validate_at_with(token, now, |audience| {
            self.validator.configured_audience(audience)
        })
        .await
    }

    /// Validates `token` at the configured clock's current time with a
    /// per-request audience predicate. Malformed tokens and tokens failing a
    /// known key never trigger a fetch.
    ///
    /// # Errors
    ///
    /// Returns [`Rejected`] with a structured failure reason.
    pub async fn validate_with(
        &self,
        token: &str,
        accept_audience: impl Fn(&str) -> bool,
    ) -> Result<Principal, Rejected> {
        self.validate_internal(token, self.validator.clock_now_seconds(), accept_audience)
            .await
    }

    /// Validates `token` at `now` with a per-request audience predicate.
    /// Malformed tokens and tokens failing a known key never trigger a fetch.
    ///
    /// # Errors
    ///
    /// Returns [`Rejected::ClockBeforeEpoch`] when `now < UNIX_EPOCH`, or
    /// another [`Rejected`] variant on validation failure.
    pub async fn validate_at_with(
        &self,
        token: &str,
        now: SystemTime,
        accept_audience: impl Fn(&str) -> bool,
    ) -> Result<Principal, Rejected> {
        self.validate_internal(token, system_time_seconds(now), accept_audience)
            .await
    }

    async fn validate_internal(
        &self,
        token: &str,
        now_seconds: Result<f64, Rejected>,
        accept_audience: impl Fn(&str) -> bool,
    ) -> Result<Principal, Rejected> {
        let jwt = Jwt::parse(token)?;
        self.cache
            .verify(&jwt, self.validator.allowed_algorithms())
            .await?;
        self.validator
            .accept_verified_at(jwt, now_seconds, accept_audience)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_name_the_problem_without_the_document() {
        let invalid = JwksFetchError::InvalidDocument(JwtError::InvalidJwks);
        assert_eq!(invalid.to_string(), "invalid JWKS document");
        assert_eq!(
            JwksFetchError::InvalidDocument(JwtError::NoUsableKeys).to_string(),
            "the JWKS contains no usable signature key"
        );
        assert_eq!(
            JwksFetchError::Fetch(GetError::TooLarge).to_string(),
            "the JWKS exceeds the 1048576-byte limit; remove old signing keys at the issuer"
        );
    }
}
