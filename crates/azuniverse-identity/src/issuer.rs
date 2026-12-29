use std::fmt;
use std::fs;
use std::io::{self, Read as _};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use azuniverse_clock::Clock;
use azuniverse_runtime::{keep_private_or_warn, write_new_private_file};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::rand::{SecureRandom as _, SystemRandom};
use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair as _};
use serde_json::{Map, Value, json};

use crate::jwt::KeySet;

const MAX_KEY_FILE_BYTES: u64 = 16 * 1024;
/// Claims the issuer sets itself; [`MintRequest::extra`] cannot replace them.
const RESERVED_CLAIMS: [&str; 11] = [
    "iss", "aud", "iat", "nbf", "exp", "sub", "oid", "tid", "appid", "roles", "ver",
];

/// The issuer's P-256 signing key. Only its key id is ever displayed.
pub struct SigningKey {
    pair: EcdsaKeyPair,
    kid: String,
}

impl fmt::Debug for SigningKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SigningKey")
            .field("kid", &self.kid)
            .finish_non_exhaustive()
    }
}

impl SigningKey {
    /// Parses a PKCS#8 P-256 key.
    ///
    /// # Errors
    ///
    /// Returns [`IssuerError::InvalidKey`].
    #[expect(
        clippy::disallowed_methods,
        reason = "ring needs the operating system's RNG to check a private key"
    )]
    pub fn from_pkcs8(der: &[u8]) -> Result<Self, IssuerError> {
        let pair =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, der, &SystemRandom::new())
                .map_err(|_| IssuerError::InvalidKey)?;
        let digest = ring::digest::digest(&ring::digest::SHA256, pair.public_key().as_ref());
        let kid = URL_SAFE_NO_PAD.encode(digest.as_ref().get(..12).unwrap_or_default());
        Ok(Self { pair, kid })
    }

    /// Generates a key and returns it with its PKCS#8 encoding.
    ///
    /// # Errors
    ///
    /// Returns [`IssuerError::Random`] if the system RNG fails.
    #[expect(
        clippy::disallowed_methods,
        reason = "a private signing key must come from the operating system's RNG"
    )]
    pub fn generate() -> Result<(Self, Vec<u8>), IssuerError> {
        let der =
            EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new())
                .map_err(|_| IssuerError::Random)?;
        let der = der.as_ref().to_vec();
        Ok((Self::from_pkcs8(&der)?, der))
    }

    /// Loads the PKCS#8 key at `path`, or generates one and writes it there
    /// for the current user only. A link or non-file at `path` is refused, and an
    /// existing file is never overwritten.
    ///
    /// # Errors
    ///
    /// Returns [`IssuerError`] for links, I/O failures, oversized files or
    /// invalid keys.
    pub fn load_or_generate(path: &Path) -> Result<Self, IssuerError> {
        match fs::symlink_metadata(path) {
            Ok(metadata) if metadata.file_type().is_symlink() || is_reparse_point(&metadata) => {
                return Err(IssuerError::Link);
            }
            Ok(metadata) if !metadata.is_file() => return Err(IssuerError::NotAFile),
            Ok(_) => {
                keep_private_or_warn(path);
                return Self::from_pkcs8(&read_bounded(path)?);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(IssuerError::Io(error)),
        }
        let (key, der) = Self::generate()?;
        write_new_private_file(path, &der).map_err(IssuerError::Io)?;
        Ok(key)
    }

    /// The key id published in the JWKS and token headers.
    pub fn kid(&self) -> &str {
        &self.kid
    }

    fn point(&self) -> &[u8] {
        self.pair.public_key().as_ref()
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "an ECDSA signature nonce must come from the operating system's RNG"
    )]
    fn sign(&self, claims: &Value) -> Result<String, IssuerError> {
        let header = json!({ "alg": "ES256", "typ": "JWT", "kid": self.kid });
        let input = format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(header.to_string()),
            URL_SAFE_NO_PAD.encode(claims.to_string())
        );
        let signature = self
            .pair
            .sign(&SystemRandom::new(), input.as_bytes())
            .map_err(|_| IssuerError::Random)?;
        Ok(format!(
            "{input}.{}",
            URL_SAFE_NO_PAD.encode(signature.as_ref())
        ))
    }
}

fn read_bounded(path: &Path) -> Result<Vec<u8>, IssuerError> {
    let file = fs::File::open(path).map_err(IssuerError::Io)?;
    let mut der = Vec::new();
    file.take(MAX_KEY_FILE_BYTES + 1)
        .read_to_end(&mut der)
        .map_err(IssuerError::Io)?;
    if u64::try_from(der.len()).unwrap_or(u64::MAX) > MAX_KEY_FILE_BYTES {
        return Err(IssuerError::InvalidKey);
    }
    Ok(der)
}

fn is_reparse_point(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        let _ = metadata;
        false
    }
}

/// A secret that is never displayed.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    /// Wraps a secret.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// 32 random bytes, base64url-encoded.
    ///
    /// # Errors
    ///
    /// Returns [`IssuerError::Random`] if the system RNG fails.
    #[expect(
        clippy::disallowed_methods,
        reason = "a secret must come from the operating system's RNG"
    )]
    pub fn generate() -> Result<Self, IssuerError> {
        let mut bytes = [0_u8; 32];
        SystemRandom::new()
            .fill(&mut bytes)
            .map_err(|_| IssuerError::Random)?;
        Ok(Self(URL_SAFE_NO_PAD.encode(bytes)))
    }

    /// The secret, for handing to the process that must present it.
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Compares in time independent of where the inputs differ.
    pub fn matches(&self, candidate: &str) -> bool {
        let (left, right) = (self.0.as_bytes(), candidate.as_bytes());
        left.len() == right.len()
            && left
                .iter()
                .zip(right)
                .fold(0_u8, |difference, (a, b)| difference | (a ^ b))
                == 0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

/// A client allowed to use `client_credentials`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientRegistration {
    /// The `client_id`.
    pub client_id: String,
    /// The `client_secret`.
    pub secret: Secret,
    /// Roles placed in the client's tokens.
    pub roles: Vec<String>,
}

/// Which clients may obtain tokens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientPolicy {
    /// Any `client_id` with any secret, for loopback development only.
    AnyClient,
    /// Only these clients, with their exact secrets.
    Registered(Vec<ClientRegistration>),
}

/// The experimental App Service-style managed identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedIdentityConfig {
    /// The `X-IDENTITY-HEADER` value callers must present (`IDENTITY_HEADER`).
    pub header_secret: Secret,
    /// The identity's application id, returned as `client_id`.
    pub client_id: String,
    /// The identity's object id.
    pub object_id: String,
    /// Roles placed in its tokens.
    pub roles: Vec<String>,
}

/// Local issuer settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssuerConfig {
    /// Where the issuer is served, without a trailing slash, such as
    /// `http://127.0.0.1:10011`.
    pub base_url: String,
    /// The tenant id placed in `tid` and the issuer URL.
    pub tenant: String,
    /// Token lifetime.
    pub token_ttl: Duration,
    /// Allowed `client_credentials` clients.
    pub clients: ClientPolicy,
    /// The managed identity, if its endpoint is enabled.
    pub managed_identity: Option<ManagedIdentityConfig>,
}

/// What to put in a token.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MintRequest {
    /// The `aud` claim.
    pub audience: String,
    /// The `oid` and `sub` claims.
    pub object_id: String,
    /// The `appid` claim.
    pub app_id: Option<String>,
    /// The `roles` claim; omitted when empty.
    pub roles: Vec<String>,
    /// Further claims. Reserved names are ignored.
    pub extra: Map<String, Value>,
}

/// A minted token. Only its expiry is displayed.
#[derive(Clone, PartialEq, Eq)]
pub struct MintedToken {
    /// The compact JWT.
    pub access_token: String,
    /// Expiry in Unix seconds.
    pub expires_on: i64,
    /// Lifetime in seconds.
    pub expires_in: u64,
}

impl fmt::Debug for MintedToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MintedToken")
            .field("access_token", &"<redacted>")
            .field("expires_on", &self.expires_on)
            .field("expires_in", &self.expires_in)
            .finish()
    }
}

/// A local OpenID issuer that signs ES256 tokens with an injected clock.
pub struct LocalIssuer {
    pub(crate) key: SigningKey,
    pub(crate) config: IssuerConfig,
    clock: Arc<dyn Clock>,
}

impl fmt::Debug for LocalIssuer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalIssuer")
            .field("key", &self.key)
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl LocalIssuer {
    /// An issuer signing with `key`.
    pub fn new(key: SigningKey, config: IssuerConfig, clock: Arc<dyn Clock>) -> Self {
        Self { key, config, clock }
    }

    /// The `iss` value: `{base_url}/{tenant}/v2.0`.
    pub fn issuer(&self) -> String {
        format!("{}/{}/v2.0", self.config.base_url, self.config.tenant)
    }

    /// The verification keys, for an in-process [`crate::Validator`].
    pub fn key_set(&self) -> KeySet {
        KeySet::p256(self.key.kid.clone(), self.key.point().to_vec())
    }

    /// The JWKS document served at `/jwks`.
    pub fn jwks(&self) -> Value {
        let point = self.key.point();
        let coordinate = |range: std::ops::Range<usize>| {
            URL_SAFE_NO_PAD.encode(point.get(range).unwrap_or_default())
        };
        json!({ "keys": [{
            "kty": "EC", "crv": "P-256", "use": "sig", "alg": "ES256",
            "kid": self.key.kid, "x": coordinate(1..33), "y": coordinate(33..65),
        }] })
    }

    /// The OpenID configuration document.
    pub fn openid_configuration(&self) -> Value {
        let base = &self.config.base_url;
        let tenant = &self.config.tenant;
        json!({
            "issuer": self.issuer(),
            "jwks_uri": format!("{base}/jwks"),
            "token_endpoint": format!("{base}/{tenant}/oauth2/v2.0/token"),
            "grant_types_supported": ["client_credentials"],
            "token_endpoint_auth_methods_supported": ["client_secret_post"],
            "id_token_signing_alg_values_supported": ["ES256"],
            "response_types_supported": ["token"],
            "subject_types_supported": ["public"],
            "tenant_region_scope": null,
        })
    }

    /// Mints a token valid from now for the configured lifetime.
    ///
    /// # Errors
    ///
    /// Returns [`IssuerError::Random`] if signing fails.
    pub fn mint(&self, request: &MintRequest) -> Result<MintedToken, IssuerError> {
        let now = self.clock.now_millis().div_euclid(1000);
        let ttl = self.config.token_ttl.as_secs();
        let expires_on = now.saturating_add(i64::try_from(ttl).unwrap_or(i64::MAX));
        let mut claims: Map<String, Value> = request
            .extra
            .iter()
            .filter(|(name, _)| !RESERVED_CLAIMS.contains(&name.as_str()))
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect();
        claims.insert("iss".into(), self.issuer().into());
        claims.insert("aud".into(), request.audience.clone().into());
        claims.insert("iat".into(), now.into());
        claims.insert("nbf".into(), now.into());
        claims.insert("exp".into(), expires_on.into());
        claims.insert("sub".into(), request.object_id.clone().into());
        claims.insert("oid".into(), request.object_id.clone().into());
        claims.insert("tid".into(), self.config.tenant.clone().into());
        claims.insert("ver".into(), "2.0".into());
        if let Some(app_id) = &request.app_id {
            claims.insert("appid".into(), app_id.clone().into());
        }
        if !request.roles.is_empty() {
            claims.insert("roles".into(), request.roles.clone().into());
        }
        Ok(MintedToken {
            access_token: self.key.sign(&Value::Object(claims))?,
            expires_on,
            expires_in: ttl,
        })
    }
}

/// The issuer could not be set up or sign.
#[derive(Debug)]
#[non_exhaustive]
pub enum IssuerError {
    /// The key file is a link or reparse point.
    Link,
    /// The key path is not a regular file.
    NotAFile,
    /// The key is not a PKCS#8 P-256 key.
    InvalidKey,
    /// The system random number generator failed.
    Random,
    /// Reading or writing the key file failed.
    Io(io::Error),
}

impl fmt::Display for IssuerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Link => f.write_str("the signing key path is a link; links are not followed"),
            Self::NotAFile => f.write_str("the signing key path is not a regular file"),
            Self::InvalidKey => f.write_str("the signing key is not a PKCS#8 P-256 key"),
            Self::Random => f.write_str("the system random number generator failed"),
            Self::Io(error) => write!(f, "could not read or write the signing key: {error}"),
        }
    }
}

impl std::error::Error for IssuerError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

#[cfg(test)]
#[path = "issuer_tests.rs"]
mod tests;
