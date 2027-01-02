# azuniverse-identity

Identity primitives for local emulators: bearer challenges, JWT validation
with local or remote JWKS, and a local ES256 issuer. Products supply their own
audiences, challenge values, and optional role tables.

If a refresh for an unknown signing key fails, validation still rejects tokens
it cannot verify. The cache keeps the last valid keys and logs a warning with
the issuer origin (not the path or query) and failure reason, at most once per
configured miss interval. If the document exceeds 1 MiB, remove old signing
keys at the issuer.

Such a token is rejected with `Rejected::KeysUnavailable` rather than an
unknown key, and `JwksCache::last_refresh_error` returns the reason until a
refresh succeeds.

Claims-only validation is for loopback use and does not verify signatures.
The App Service-style managed-identity endpoint is experimental.

Licensed under either the [MIT license](LICENSE-MIT) or [Apache License 2.0](LICENSE-APACHE).
