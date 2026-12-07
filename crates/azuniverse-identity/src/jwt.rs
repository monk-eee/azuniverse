//! Compact JWS parsing and signature verification, extracted from Azuifer's
//! `jwt.rs` and extended with ES256 for the local issuer.
//!
//! An algorithm is accepted only with the key type that implements it: RS256
//! with RSA keys, ES256 with P-256 keys. `none`, HMAC and every other
//! algorithm are refused, so a token cannot choose a downgrade.

use std::fmt;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::signature::{
    ECDSA_P256_SHA256_FIXED, RSA_PKCS1_2048_8192_SHA256, RsaPublicKeyComponents, UnparsedPublicKey,
};
use serde::Deserialize;

/// Entra access tokens are a few kilobytes; anything larger is not one.
pub const MAX_TOKEN_BYTES: usize = 16 * 1024;

/// Supported JWT signature algorithms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SignatureAlgorithm {
    /// RSASSA-PKCS1-v1_5 using SHA-256 (`RS256`).
    Rs256,
    /// ECDSA using P-256 and SHA-256 (`ES256`).
    Es256,
}

impl SignatureAlgorithm {
    /// The JWS `alg` header value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rs256 => "RS256",
            Self::Es256 => "ES256",
        }
    }
}

impl fmt::Display for SignatureAlgorithm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Which JWT signature algorithms and corresponding JWKS key types are accepted.
///
/// Always non-empty by construction. Defaults to [`AllowedAlgorithms::all`]
/// (`RS256` and `ES256`); products requiring strict Entra `RS256`-only
/// verification should choose [`AllowedAlgorithms::rs256_only`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AllowedAlgorithms {
    rs256: bool,
    es256: bool,
}

impl AllowedAlgorithms {
    /// Accept only `RS256` tokens and RSA signing keys.
    pub const fn rs256_only() -> Self {
        Self {
            rs256: true,
            es256: false,
        }
    }

    /// Accept only `ES256` tokens and P-256 signing keys.
    pub const fn es256_only() -> Self {
        Self {
            rs256: false,
            es256: true,
        }
    }

    /// Accept both `RS256` and `ES256` tokens with their matching key types.
    pub const fn all() -> Self {
        Self {
            rs256: true,
            es256: true,
        }
    }

    /// Explicit alias for [`AllowedAlgorithms::all`].
    pub const fn rs256_and_es256() -> Self {
        Self::all()
    }

    /// Whether `algorithm` is permitted by this policy.
    pub const fn allows(self, algorithm: SignatureAlgorithm) -> bool {
        match algorithm {
            SignatureAlgorithm::Rs256 => self.rs256,
            SignatureAlgorithm::Es256 => self.es256,
        }
    }

    /// Whether `RS256` (RSA) is permitted.
    pub const fn allows_rs256(self) -> bool {
        self.rs256
    }

    /// Whether `ES256` (P-256) is permitted.
    pub const fn allows_es256(self) -> bool {
        self.es256
    }

    /// Returns the algorithms permitted by both policies, or `None` if disjoint.
    pub const fn intersection(self, other: Self) -> Option<Self> {
        let rs256 = self.rs256 && other.rs256;
        let es256 = self.es256 && other.es256;
        if rs256 || es256 {
            Some(Self { rs256, es256 })
        } else {
            None
        }
    }
}

impl Default for AllowedAlgorithms {
    fn default() -> Self {
        Self::all()
    }
}

impl fmt::Display for AllowedAlgorithms {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.rs256, self.es256) {
            (true, true) => f.write_str("RS256 or ES256"),
            (true, false) => f.write_str("RS256"),
            (false, true) => f.write_str("ES256"),
            (false, false) => f.write_str("none"),
        }
    }
}

/// Why a token or JWKS could not be parsed or verified. Never contains token
/// or key material.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum JwtError {
    /// Not three base64url segments of JSON, or too large.
    Malformed,
    /// Not signed with an algorithm permitted by the active policy.
    UnsupportedAlgorithm,
    /// No key of the right type matches the token's key id.
    UnknownKey,
    /// The signature does not verify.
    BadSignature,
    /// The JWKS document is not valid JSON matching the JWKS structure.
    InvalidJwks,
    /// A permitted key in the JWKS lacks required fields, is not base64url,
    /// or has invalid coordinate lengths.
    InvalidKeyMaterial,
    /// The JWKS contains no usable signature key for the allowed algorithms.
    NoUsableKeys,
}

impl JwtError {
    /// A fixed, token-free description.
    pub fn reason(&self) -> &'static str {
        match self {
            Self::Malformed => "the token is not a well-formed JWT",
            Self::UnsupportedAlgorithm => "the token is not signed with an allowed algorithm",
            Self::UnknownKey => "no configured key matches the token's key id",
            Self::BadSignature => "the token signature does not verify",
            Self::InvalidJwks => "invalid JWKS document",
            Self::InvalidKeyMaterial => "a key in the JWKS has invalid or incomplete material",
            Self::NoUsableKeys => "the JWKS contains no usable signature key",
        }
    }
}

impl fmt::Display for JwtError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.reason())
    }
}

impl std::error::Error for JwtError {}

#[derive(Deserialize)]
struct Header {
    alg: String,
    #[serde(default)]
    kid: Option<String>,
}

/// `aud` is a string or an array of strings.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum Audience {
    /// Absent.
    #[default]
    None,
    /// A single audience.
    One(String),
    /// Several audiences.
    Many(Vec<String>),
}

impl Audience {
    /// Every audience value.
    pub fn values(&self) -> &[String] {
        match self {
            Self::None => &[],
            Self::One(value) => std::slice::from_ref(value),
            Self::Many(values) => values,
        }
    }
}

/// The claims this crate reads. Other claims are ignored.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
pub struct Claims {
    /// Issuer.
    #[serde(default)]
    pub iss: Option<String>,
    /// Audience.
    #[serde(default)]
    pub aud: Audience,
    /// Expiry, in Unix seconds.
    #[serde(default)]
    pub exp: Option<f64>,
    /// Not-before, in Unix seconds.
    #[serde(default)]
    pub nbf: Option<f64>,
    /// Object id of the principal.
    #[serde(default)]
    pub oid: Option<String>,
    /// Tenant id.
    #[serde(default)]
    pub tid: Option<String>,
    /// Application (client) id.
    #[serde(default)]
    pub appid: Option<String>,
    /// Application roles.
    #[serde(default)]
    pub roles: Option<Vec<String>>,
}

pub(crate) struct Jwt<'a> {
    header: Header,
    pub(crate) claims: Claims,
    signing_input: &'a str,
    signature: &'a str,
}

impl<'a> Jwt<'a> {
    /// Splits and decodes a compact token. The signature segment is not
    /// decoded here, so an unsigned token still parses for `basic` mode.
    pub(crate) fn parse(token: &'a str) -> Result<Self, JwtError> {
        if token.len() > MAX_TOKEN_BYTES {
            return Err(JwtError::Malformed);
        }
        let mut parts = token.split('.');
        let (Some(header), Some(claims), Some(signature), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(JwtError::Malformed);
        };
        let decode = |segment: &str| {
            URL_SAFE_NO_PAD
                .decode(segment)
                .map_err(|_| JwtError::Malformed)
        };
        Ok(Self {
            header: serde_json::from_slice(&decode(header)?).map_err(|_| JwtError::Malformed)?,
            claims: serde_json::from_slice(&decode(claims)?).map_err(|_| JwtError::Malformed)?,
            signing_input: token
                .get(..header.len() + 1 + claims.len())
                .ok_or(JwtError::Malformed)?,
            signature,
        })
    }

    /// Verifies the signature under `allowed` with the key named by `kid`, or
    /// with every key of the right type when the token names none.
    pub(crate) fn verify(&self, keys: &KeySet, allowed: AllowedAlgorithms) -> Result<(), JwtError> {
        let algorithm = match self.header.alg.as_str() {
            "RS256" => SignatureAlgorithm::Rs256,
            "ES256" => SignatureAlgorithm::Es256,
            _ => return Err(JwtError::UnsupportedAlgorithm),
        };
        if !allowed.allows(algorithm) {
            return Err(JwtError::UnsupportedAlgorithm);
        }
        let kind = match algorithm {
            SignatureAlgorithm::Rs256 => KeyKind::Rsa,
            SignatureAlgorithm::Es256 => KeyKind::P256,
        };
        let signature = URL_SAFE_NO_PAD
            .decode(self.signature)
            .map_err(|_| JwtError::Malformed)?;
        let mut candidates = keys
            .keys
            .iter()
            .filter(|key| key.kind() == kind)
            .filter(|key| self.header.kid.is_none() || key.kid == self.header.kid)
            .peekable();
        if candidates.peek().is_none() {
            return Err(JwtError::UnknownKey);
        }
        let input = self.signing_input.as_bytes();
        if candidates.any(|key| key.verify(input, &signature)) {
            Ok(())
        } else {
            Err(JwtError::BadSignature)
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum KeyKind {
    Rsa,
    P256,
}

#[derive(Clone)]
enum Material {
    Rsa {
        modulus: Vec<u8>,
        exponent: Vec<u8>,
    },
    /// An uncompressed SEC1 point: `0x04 || x || y`.
    P256(Vec<u8>),
}

#[derive(Clone)]
struct Jwk {
    kid: Option<String>,
    material: Material,
}

impl Jwk {
    fn kind(&self) -> KeyKind {
        match self.material {
            Material::Rsa { .. } => KeyKind::Rsa,
            Material::P256(_) => KeyKind::P256,
        }
    }

    fn verify(&self, input: &[u8], signature: &[u8]) -> bool {
        match &self.material {
            Material::Rsa { modulus, exponent } => RsaPublicKeyComponents {
                n: modulus,
                e: exponent,
            }
            .verify(&RSA_PKCS1_2048_8192_SHA256, input, signature)
            .is_ok(),
            Material::P256(point) => UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, point)
                .verify(input, signature)
                .is_ok(),
        }
    }
}

/// The RSA and P-256 signature keys of a JWKS document.
#[derive(Clone, Default)]
pub struct KeySet {
    keys: Vec<Jwk>,
}

impl fmt::Debug for KeySet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kids: Vec<_> = self.keys.iter().map(|key| key.kid.as_deref()).collect();
        f.debug_struct("KeySet").field("kids", &kids).finish()
    }
}

#[derive(Deserialize)]
struct JwkSet {
    keys: Vec<RawJwk>,
}

#[derive(Deserialize)]
struct RawJwk {
    kty: String,
    #[serde(default)]
    kid: Option<String>,
    #[serde(default, rename = "use")]
    usage: Option<String>,
    #[serde(default)]
    crv: Option<String>,
    #[serde(default)]
    n: Option<String>,
    #[serde(default)]
    e: Option<String>,
    #[serde(default)]
    x: Option<String>,
    #[serde(default)]
    y: Option<String>,
}

impl KeySet {
    /// Reads the RSA and P-256 signature keys of a JWKS document. Equivalent to
    /// [`KeySet::from_jwks_with_algorithms`] with [`AllowedAlgorithms::all`].
    ///
    /// # Errors
    ///
    /// Returns [`JwtError::InvalidJwks`], [`JwtError::InvalidKeyMaterial`], or
    /// [`JwtError::NoUsableKeys`].
    pub fn from_jwks(document: &[u8]) -> Result<Self, JwtError> {
        Self::from_jwks_with_algorithms(document, AllowedAlgorithms::all())
    }

    /// Reads only the signature keys permitted by `allowed` from a JWKS
    /// document. Disallowed key types, other curves and encryption keys are
    /// ignored; a document without any permitted key is an error.
    ///
    /// # Errors
    ///
    /// Returns [`JwtError::InvalidJwks`], [`JwtError::InvalidKeyMaterial`], or
    /// [`JwtError::NoUsableKeys`].
    pub fn from_jwks_with_algorithms(
        document: &[u8],
        allowed: AllowedAlgorithms,
    ) -> Result<Self, JwtError> {
        let set: JwkSet = serde_json::from_slice(document).map_err(|_| JwtError::InvalidJwks)?;
        let decode = |value: &str| {
            URL_SAFE_NO_PAD
                .decode(value)
                .map_err(|_| JwtError::InvalidKeyMaterial)
        };
        let mut keys = Vec::new();
        for raw in set.keys {
            if raw.usage.as_deref().is_some_and(|usage| usage != "sig") {
                continue;
            }
            let material = match (raw.kty.as_str(), raw.crv.as_deref()) {
                ("RSA", _) if allowed.allows_rs256() => {
                    let (Some(n), Some(e)) = (raw.n, raw.e) else {
                        return Err(JwtError::InvalidKeyMaterial);
                    };
                    Material::Rsa {
                        modulus: strip_leading_zeros(decode(&n)?),
                        exponent: strip_leading_zeros(decode(&e)?),
                    }
                }
                ("EC", Some("P-256")) if allowed.allows_es256() => {
                    let (Some(x), Some(y)) = (raw.x, raw.y) else {
                        return Err(JwtError::InvalidKeyMaterial);
                    };
                    let (x, y) = (decode(&x)?, decode(&y)?);
                    if x.len() != 32 || y.len() != 32 {
                        return Err(JwtError::InvalidKeyMaterial);
                    }
                    Material::P256([&[0x04][..], &x, &y].concat())
                }
                _ => continue,
            };
            keys.push(Jwk {
                kid: raw.kid,
                material,
            });
        }
        if keys.is_empty() {
            return Err(JwtError::NoUsableKeys);
        }
        Ok(Self { keys })
    }

    /// Returns a copy containing only keys permitted by `allowed`.
    pub fn filter_algorithms(&self, allowed: AllowedAlgorithms) -> Self {
        let keys = self
            .keys
            .iter()
            .filter(|key| match key.kind() {
                KeyKind::Rsa => allowed.allows_rs256(),
                KeyKind::P256 => allowed.allows_es256(),
            })
            .cloned()
            .collect();
        Self { keys }
    }

    pub(crate) fn p256(kid: String, point: Vec<u8>) -> Self {
        Self {
            keys: vec![Jwk {
                kid: Some(kid),
                material: Material::P256(point),
            }],
        }
    }

    /// The number of usable keys.
    pub fn len(&self) -> usize {
        self.keys.len()
    }

    /// Whether there are no keys.
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }
}

fn strip_leading_zeros(mut bytes: Vec<u8>) -> Vec<u8> {
    let start = bytes
        .iter()
        .position(|byte| *byte != 0)
        .unwrap_or(bytes.len());
    bytes.drain(..start);
    bytes
}

#[cfg(test)]
#[path = "jwt_tests.rs"]
pub(crate) mod tests;
