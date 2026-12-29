use std::{
    fmt,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, SystemTime},
};

use rustls::{
    ServerConfig,
    server::{ClientHello, ResolvesServerCert},
    sign::CertifiedKey,
};

use crate::{Identity, LocalCa, TlsError, ca::normalize_san, identity::provider};

/// Most host patterns one [`HostCertificates`] serves. Each pattern holds one
/// cached leaf, so this also bounds the cache.
pub const MAX_HOST_PATTERNS: usize = 32;
const LOCAL_ZONE: &str = "localhost";
// A leaf lasts 30 days. Replacing it daily keeps every handshake well inside
// that, and replaces a leaf issued under a wall clock that has since moved back.
const REFRESH_AFTER: Duration = Duration::from_secs(24 * 60 * 60);

/// Wall-clock source for leaf issuance. Must be the real time, not a test clock.
pub type WallClock = Box<dyn Fn() -> SystemTime + Send + Sync>;

/// Chooses a server certificate by the TLS client's server name indication.
///
/// Each configured pattern is `localhost`, a name under `.localhost`, or a
/// wildcard such as `*.vault.example.localhost` that matches exactly one label.
/// The local CA issues one leaf per pattern, naming that pattern, and the leaf
/// is replaced once a day. A handshake without a server name, or for a name no
/// pattern matches, fails unless [`Self::with_fallback`] supplied a leaf for it.
/// Names outside `localhost` are refused because the local CA must not be able
/// to vouch for a real host.
pub struct HostCertificates {
    ca: LocalCa,
    patterns: Vec<HostPattern>,
    // One lock per pattern, so replacing one leaf never delays handshakes for another.
    leaves: Vec<Mutex<Leaf>>,
    fallback: Option<Arc<CertifiedKey>>,
    clock: WallClock,
}

struct HostPattern {
    name: String,
    wildcard_parent: Option<String>,
}

struct Leaf {
    key: Arc<CertifiedKey>,
    issued: SystemTime,
}

impl HostCertificates {
    /// Validates the patterns and issues a leaf for each one.
    ///
    /// # Errors
    ///
    /// [`TlsError::NonLocalName`] for a name outside `localhost`,
    /// [`TlsError::InvalidSan`] for a malformed name or a wildcard directly
    /// under `localhost`, [`TlsError::TooManyHostPatterns`] above
    /// [`MAX_HOST_PATTERNS`], and issuance errors from [`LocalCa::issue_server`].
    pub fn new(ca: LocalCa, patterns: &[&str], clock: WallClock) -> Result<Self, TlsError> {
        if patterns.len() > MAX_HOST_PATTERNS {
            return Err(TlsError::TooManyHostPatterns);
        }
        let mut parsed: Vec<HostPattern> = Vec::with_capacity(patterns.len());
        for pattern in patterns {
            let pattern = HostPattern::parse(pattern)?;
            if !parsed.iter().any(|known| known.name == pattern.name) {
                parsed.push(pattern);
            }
        }
        let now = clock();
        let leaves = parsed
            .iter()
            .map(|pattern| issue(&ca, &pattern.name, now).map(Mutex::new))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            ca,
            patterns: parsed,
            leaves,
            fallback: None,
            clock,
        })
    }

    /// Serves `identity` to clients that send no server name, such as those
    /// connecting by IP address, or a name no pattern matches. The client still
    /// checks that the fallback names the host it asked for. The caller chose
    /// the identity, so it isn't limited to names under `localhost`.
    ///
    /// # Errors
    ///
    /// Returns [`TlsError::InvalidPrivateKey`] if the key can't sign.
    pub fn with_fallback(mut self, identity: &Identity) -> Result<Self, TlsError> {
        self.fallback = Some(Arc::new(identity.certified_key()?));
        Ok(self)
    }

    /// Builds a TLS 1.2/1.3 server configuration that selects leaves by server name.
    ///
    /// # Errors
    ///
    /// Returns [`TlsError::UnusableIdentity`] if the provider can't be configured.
    pub fn server_config(self) -> Result<ServerConfig, TlsError> {
        Ok(ServerConfig::builder_with_provider(Arc::new(provider()))
            .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
            .map_err(|_| TlsError::UnusableIdentity)?
            .with_no_client_auth()
            .with_cert_resolver(Arc::new(self)))
    }

    /// The public CA certificate PEM, for explicit client trust.
    pub fn certificate_pem(&self) -> &str {
        self.ca.certificate_pem()
    }

    fn select(&self, server_name: &str) -> Option<usize> {
        let name = server_name.strip_suffix('.').unwrap_or(server_name);
        let name = name.to_ascii_lowercase();
        if let Some(index) = self.patterns.iter().position(|p| p.name == name) {
            return Some(index);
        }
        let (label, parent) = name.split_once('.')?;
        if label.is_empty() {
            return None;
        }
        self.patterns
            .iter()
            .position(|p| p.wildcard_parent.as_deref() == Some(parent))
    }
}

impl HostPattern {
    fn parse(raw: &str) -> Result<Self, TlsError> {
        let raw = raw.strip_suffix('.').unwrap_or(raw);
        if raw.parse::<std::net::IpAddr>().is_ok() {
            return Err(TlsError::NonLocalName);
        }
        let name = normalize_san(raw)?;
        let parent = name.strip_prefix("*.");
        let domain = parent.unwrap_or(&name);
        if domain != LOCAL_ZONE
            && !domain
                .strip_suffix(LOCAL_ZONE)
                .is_some_and(|prefix| prefix.ends_with('.'))
        {
            return Err(TlsError::NonLocalName);
        }
        if parent == Some(LOCAL_ZONE) {
            return Err(TlsError::InvalidSan);
        }
        let wildcard_parent = parent.map(str::to_owned);
        Ok(Self {
            name,
            wildcard_parent,
        })
    }
}

impl ResolvesServerCert for HostCertificates {
    fn resolve(&self, client_hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        let Some(index) = client_hello
            .server_name()
            .and_then(|name| self.select(name))
        else {
            return self.fallback.clone();
        };
        let now = (self.clock)();
        let mut slot = self
            .leaves
            .get(index)?
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let fresh = now
            .duration_since(slot.issued)
            .is_ok_and(|age| age < REFRESH_AFTER);
        if !fresh {
            // On failure keep serving the previous leaf; the client decides whether it's still valid.
            if let Ok(leaf) = issue(&self.ca, &self.patterns.get(index)?.name, now) {
                *slot = leaf;
            }
        }
        Some(slot.key.clone())
    }
}

impl fmt::Debug for HostCertificates {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.debug_struct("HostCertificates")
            .field(
                "patterns",
                &self.patterns.iter().map(|p| &p.name).collect::<Vec<_>>(),
            )
            .field("fallback", &self.fallback.is_some())
            .finish_non_exhaustive()
    }
}

fn issue(ca: &LocalCa, name: &str, now: SystemTime) -> Result<Leaf, TlsError> {
    let identity = ca.issue_server(&[name], now)?;
    Ok(Leaf {
        key: Arc::new(identity.certified_key()?),
        issued: now,
    })
}
