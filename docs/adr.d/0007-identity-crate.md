# ADR-0007: Extract bearer validation and add a local issuer for the identity crate

- **Status:** Accepted

## Context

The [specification](../specs/azuniverse.md#5-identity) (§5) needs official SDK
`DefaultAzureCredential` to work unchanged against family products. It asks for:

- a product-supplied `WWW-Authenticate` challenge
- `off`/`basic`/`jwks` validation that never logs tokens
- a local issuer with OpenID discovery, JWKS and `client_credentials`
- optional role-based access control (RBAC) over product-owned role tables
- a managed-identity endpoint, explicitly marked "spike before commitment".

Azuifer has working validation in `jwt.rs` and `oauth.rs`:

- RS256-only compact JWS verification against RSA JWKS keys. `none` and HMAC
  are refused, tokens are capped at 16 KiB, and a token without a key id
  tries every key.
- `exp` is required. `exp` and `nbf` allow Entra's 300-second tolerance,
  measured on a passed-in clock.
- `basic` mode accepts only an Entra-shaped issuer and is refused on a
  non-loopback bind. `off` rejects every presented token.
- Roles count only for signature-verified tokens.
- A bare `Bearer authorization_uri=... resource_id=...` challenge.

Storage audiences, Storage role names and the remote JWKS fetcher (built on
`reqwest` and resilience crates) are product-specific or outbound integrations.

## Decision and scope

Add `crates/azuniverse-identity`. It depends on `azuniverse-clock` `=0.1.0`,
`ring`, `base64` 0.23, `serde`, `serde_json` and `axum` (http1, tokio, form,
query).

- **Validation.** `Validator` with `ValidationMode::{Off, Basic, Jwks}`.
  - Issuers and audiences are product-supplied. `validate_with` accepts a
    per-request audience predicate, and the tolerance is configurable.
  - Time comes from an injected `Clock`, compared as Azuifer does: expired
    when `now > exp + tolerance`, not yet valid when `now + tolerance < nbf`.
  - `ValidatorConfig::check` refuses `basic` off loopback. `jwks` requires an
    issuer and keys.
  - `Principal::trusted_roles` returns roles only from verified tokens.
- **Algorithms.** RS256 and ES256 are each accepted only with a matching JWK
  type (RSA, or EC P-256). The local issuer needs ES256, because `ring`
  cannot generate RSA keys. Binding the algorithm to the key type keeps the
  downgrade protection.
- **Token privacy.** `TokenAudit` shows `sha256:` plus 16 hex digits and the
  permitted claims (`iss`, `aud`, `oid`, `tid`, `appid`, `roles`, `exp`,
  `nbf`), never the token. `Rejected`, `JwtError`, `KeySet`, `Secret`,
  `SigningKey` and `MintedToken` never print secrets or tokens.
- **Challenge.** `BearerChallenge` produces quoted (Key Vault) or bare
  (Storage) parameters and refuses header-injection characters. The bare
  style reproduces Azuifer's header exactly.
- **Local issuer.**
  - `SigningKey::load_or_generate` persists a PKCS#8 P-256 key. It refuses
    links and reparse points, never overwrites an existing key, writes the
    file owner-only on Unix, and derives a stable key id from the public key.
  - `LocalIssuer` mints ES256 tokens with an injected clock, and extra claims
    cannot replace the reserved ones.
  - Its router serves OpenID discovery (root and tenant paths), `/jwks`, and
    `client_credentials` token endpoints with OAuth2-shaped errors and a
    64 KiB body limit.
  - `ClientPolicy` must be chosen explicitly: `AnyClient` for loopback
    development, or `Registered` with constant-time secret comparison.
- **Managed identity (experimental).** `GET /metadata/identity/oauth2/token`
  checks `X-IDENTITY-HEADER` (401 when missing, 403 when wrong), accepts
  only `api-version=2019-08-01`, requires `resource` (400 otherwise), and
  returns App Service JSON with `expires_on` as a string.
- **RBAC.** `Rbac` is off by default. Products supply role → operation
  tables with an optional `*` wildcard. Role names match case-insensitively,
  operation names exactly.

Out of scope: remote JWKS fetching and refresh, Storage audience and role
rules, `azuniverse env`, IMDS, and product middleware.

## Alternatives and consequences

- **`jsonwebtoken` or `josekit`.** Larger surfaces with more algorithms to
  configure safely. The extracted verifier is small and already
  downgrade-tested.
- **Minting RS256** would need a further RSA dependency or a committed key.
  ES256 with `ring` needs neither, but validators must accept ES256 for
  local tokens.
- **Defaulting to `AnyClient`** would let any loopback process mint tokens.
  The policy is required instead.
- **Keeping `sha2`.** `ring` already provides SHA-256, so `sha2` is not used.

Consequences:

- **Inclusive expiry.** At the exact `exp` instant (with no tolerance) a
  token is still valid, as in Azuifer. RFC 7519 rejects at `exp`.
- **Managed identity is a server-side spike only.** Products must not
  advertise it until the five-SDK acceptance spike passes.
- **Off-mode semantics.** In `off` mode products require no authentication,
  and a token that is presented is rejected rather than ignored.

## Verification criteria

- The Cargo gates and repository audits pass locally and in
  [repository CI](../../.github/workflows/ci.yml) on Linux, macOS and Windows.
- **Unit tests:**
  - Ported Azuifer JWT cases, plus ES256 and algorithm/key-type confusion
    (`ES256` header with an RSA key, `RS256` header with an EC key).
  - Exact −1 s / 0 / +1 ms / +1 s `exp` and −1 s / 0 / +1 s `nbf` boundaries
    on a frozen `TestClock`, and the 299/300/301-second default tolerance.
  - `jwks` rejects tampered payloads, unknown keys, unsigned tokens, wrong
    issuers or audiences, missing `exp` and malformed tokens.
  - `basic` accepts Entra-shaped issuers without trusting their roles.
  - `off` rejects every token.
  - Configuration checks, challenge shapes and injection refusals, and RBAC
    off/allow/deny.
  - No `Debug` or `Display` output of audits, validators, errors, secrets or
    minted tokens contains token segments or secrets.
- **Real-socket integration tests** on `127.0.0.1:0`:
  - Discovery → JWKS → `client_credentials` → a JWKS-mode `Validator`
    accepts the token until its clock expiry and rejects it one second
    later.
  - OAuth2 errors for an unsupported grant, a bad client or secret, an
    invalid scope, an unknown tenant and an oversized body (413).
  - The managed-identity endpoint returns a verifiable token, 401 without
    the header, 403 with the wrong header, and 400 without `resource` or
    with another `api-version`.
- **Managed-identity acceptance spike (evidenced in PR #39):**
  - `.NET` (`Azure.Identity 1.21.0`), `Python` (`azure-identity 1.27.1`),
    `JavaScript` (`@azure/identity 4.14.1`), `Java` (`com.azure:azure-identity 1.19.0`),
    and `Go` (`azidentity v1.15.0`) unmodified `DefaultAzureCredential` probes
    all acquired valid local `ES256` JWTs from `azuniverse serve --in-memory --managed-identity`
    using only `IDENTITY_ENDPOINT` and `IDENTITY_HEADER` in a scrubbed
    environment ([managed-identity-spike.yml](../../.github/workflows/managed-identity-spike.yml),
    [tests/managed-identity-spike](../../tests/managed-identity-spike/README.md)).
- **Not yet evidenced:**
  - Azuifer adopting the validator with unchanged OAuth fixtures (ready on `0.2.0`).

## Rollout and rollback

1. Merge as experimental.
2. Azuifer adopts the validator and challenge through its own ADR, keeping
   its Storage audiences, roles and remote JWKS fetcher.
3. Azcipher adopts the issuer.
4. Run the SDK spike before any product documents managed identity.

Roll back by reverting this change, or by restoring a product's previous pin.
Persisted signing keys are standard PKCS#8 files that can be deleted to rotate
the key.
