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
//! - A failed refresh keeps the last valid key set.

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant};

use azuniverse_clock::Clock;
use azuniverse_http::{GetError, GetPolicy, HttpClient, Refresh, Uri};

use crate::jwt::{Jwt, JwtError, KeySet};
use crate::validate::{ConfigError, Principal, Rejected, Validator, ValidatorConfig};

/// Azuifer's limit on a JWKS document.
pub const MAX_JWKS_BYTES: usize = 1024 * 1024;

/// Remote JWKS tuning. The defaults are Azuifer v0.4.0's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemoteJwksOptions {
    /// Timeout for one HTTP attempt.
    pub attempt_timeout: Duration,
    /// Timeout for the whole fetch, including retries and delays.
    pub total_timeout: Duration,
    /// Retries after the first attempt, for recoverable failures only.
    pub retries: u32,
    /// Delay between retries.
    pub retry_delay: Duration,
    /// Shortest time between refreshes triggered by unknown key ids.
    pub miss_interval: Duration,
}

impl Default for RemoteJwksOptions {
    fn default() -> Self {
        Self {
            attempt_timeout: Duration::from_secs(3),
            total_timeout: Duration::from_secs(10),
            retries: 2,
            retry_delay: Duration::from_millis(100),
            miss_interval: Duration::from_secs(30),
        }
    }
}

/// A JWKS refresh failed. The previous keys stay installed.
#[derive(Debug)]
#[non_exhaustive]
pub enum JwksFetchError {
    /// The HTTP fetch failed after any permitted retries.
    Fetch(GetError),
    /// The document is not a usable JWKS.
    InvalidDocument(&'static str),
    /// The coalesced refresh task panicked.
    Panicked,
}

impl fmt::Display for JwksFetchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Fetch(error) => write!(f, "could not fetch the JWKS: {error}"),
            Self::InvalidDocument(reason) => f.write_str(reason),
            Self::Panicked => f.write_str("the JWKS refresh task panicked"),
        }
    }
}

impl std::error::Error for JwksFetchError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Fetch(error) => Some(error),
            _ => None,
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
    keys: RwLock<Arc<KeySet>>,
    refresh: Refresh<(), RefreshResult>,
    last_miss: Mutex<Option<Instant>>,
}

impl fmt::Debug for JwksCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JwksCache")
            .field("keys", &self.keys())
            .field("miss_interval", &self.miss_interval)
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
        let policy = GetPolicy::new(
            MAX_JWKS_BYTES,
            options.attempt_timeout,
            options.total_timeout,
        )?
        .with_retries(options.retries, options.retry_delay)?;
        Ok(Self {
            client,
            uri,
            policy,
            clock,
            miss_interval: options.miss_interval,
            keys: RwLock::new(Arc::new(KeySet::default())),
            refresh: Refresh::new(),
            last_miss: Mutex::new(None),
        })
    }

    /// The installed keys; empty until the first successful refresh.
    pub fn keys(&self) -> Arc<KeySet> {
        Arc::clone(&self.keys.read().unwrap_or_else(PoisonError::into_inner))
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
                let keys = fetched.map_err(Arc::new)?;
                *self.keys.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(keys);
                Ok(())
            })
            .await
            .unwrap_or_else(|_| Err(Arc::new(JwksFetchError::Panicked)))
    }

    async fn fetch(&self) -> Result<KeySet, JwksFetchError> {
        let document = self
            .policy
            .get(&self.client, self.uri.clone(), &self.clock)
            .await
            .map_err(JwksFetchError::Fetch)?;
        KeySet::from_jwks(&document).map_err(JwksFetchError::InvalidDocument)
    }

    /// Verifies a parsed token, refreshing once on an unknown key id.
    async fn verify(&self, jwt: &Jwt<'_>) -> Result<(), Rejected> {
        let keys = self.keys();
        match jwt.verify(&keys) {
            Err(JwtError::UnknownKey) => {
                // A failed refresh keeps the old keys; the retry below rejects.
                let _ = self.coalesced(true, keys).await;
                jwt.verify(&self.keys()).map_err(Rejected::from)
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
    /// A validator using `config`'s issuers, audiences and tolerance; its mode
    /// is always `jwks`.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::JwksRequiresIssuer`] without an issuer.
    pub fn new(
        config: ValidatorConfig,
        cache: Arc<JwksCache>,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, ConfigError> {
        Ok(Self {
            validator: Validator::remote(config, clock)?,
            cache,
        })
    }

    /// The shared cache.
    pub fn cache(&self) -> &Arc<JwksCache> {
        &self.cache
    }

    /// Validates `token` against the configured audiences.
    ///
    /// # Errors
    ///
    /// Returns [`Rejected`] with a token-free reason.
    pub async fn validate(&self, token: &str) -> Result<Principal, Rejected> {
        self.validate_with(token, |audience| {
            self.validator.configured_audience(audience)
        })
        .await
    }

    /// Validates `token` with a per-request audience predicate. Malformed
    /// tokens and tokens failing a known key never trigger a fetch.
    ///
    /// # Errors
    ///
    /// Returns [`Rejected`] with a token-free reason.
    pub async fn validate_with(
        &self,
        token: &str,
        accept_audience: impl Fn(&str) -> bool,
    ) -> Result<Principal, Rejected> {
        let jwt = Jwt::parse(token)?;
        self.cache.verify(&jwt).await?;
        self.validator.accept_verified(jwt, accept_audience)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_name_the_problem_without_the_document() {
        let invalid = JwksFetchError::InvalidDocument("invalid JWKS document");
        assert_eq!(invalid.to_string(), "invalid JWKS document");
        assert_eq!(
            JwksFetchError::Fetch(GetError::TooLarge).to_string(),
            "could not fetch the JWKS: outbound response exceeds the byte limit"
        );
    }
}
