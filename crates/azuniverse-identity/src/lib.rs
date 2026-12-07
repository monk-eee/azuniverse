//! Identity primitives for the `az*` emulator family.
//!
//! - [`BearerChallenge`]: `WWW-Authenticate: Bearer` from product-supplied
//!   parameters, in Key Vault (quoted) or Storage (bare) style.
//! - [`Validator`]: bearer tokens in [`ValidationMode::Off`], `Basic`
//!   (claims only, loopback only) or `Jwks` (RS256/ES256 signature, issuer,
//!   audience, `exp`/`nbf` on an injected [`azuniverse_clock::Clock`]).
//! - [`TokenAudit`]: what may be logged about a token, a SHA-256
//!   fingerprint and permitted claims, never the token.
//! - [`LocalIssuer`]: a persisted P-256 key minting ES256 tokens, with
//!   OpenID discovery, JWKS and `client_credentials` routes.
//! - An **experimental** App Service-style managed-identity endpoint,
//!   pending the SDK spike the specification requires.
//! - [`Rbac`]: optional evaluation of product-owned role tables.
//! - [`JwksCache`] and [`RemoteJwksValidator`]: remote JWKS over
//!   `azuniverse-http` with coalesced, rate-limited, bounded refreshes that
//!   keep the last valid keys (Azuifer v0.4.0's `oauth/jwks.rs`).
//!
//! The validator, JWKS parsing and challenge shape are extracted from
//! Azuifer's `jwt.rs` and `oauth.rs` (`MIT OR Apache-2.0`); products keep
//! their audiences, challenge values and role names.

mod challenge;
mod issuer;
mod jwt;
mod rbac;
mod remote;
mod routes;
mod validate;

pub use challenge::{BearerChallenge, ChallengeError, ChallengeStyle};
pub use issuer::{
    ClientPolicy, ClientRegistration, IssuerConfig, IssuerError, LocalIssuer,
    ManagedIdentityConfig, MintRequest, MintedToken, Secret, SigningKey,
};
pub use jwt::{
    AllowedAlgorithms, Audience, Claims, JwtError, KeySet, MAX_TOKEN_BYTES, SignatureAlgorithm,
};
pub use rbac::{ANY_OPERATION, Decision, Rbac};
pub use remote::{
    JwksCache, JwksFetchError, MAX_JWKS_BYTES, RemoteJwksOptions, RemoteJwksValidator,
};
pub use routes::{MANAGED_IDENTITY_API_VERSION, MANAGED_IDENTITY_PATH};
pub use validate::{
    ConfigError, DEFAULT_TOLERANCE, Principal, Rejected, TokenAudit, ValidationMode, Validator,
    ValidatorConfig, bearer, unsigned_token,
};
