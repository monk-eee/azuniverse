# azuniverse-identity

Identity primitives for local emulators: bearer challenges, JWT validation
with local or remote JWKS, and a local ES256 issuer. Products supply their own
audiences, challenge values, and optional role tables.

Claims-only validation is for loopback use and does not verify signatures.
The App Service-style managed-identity endpoint is experimental.

Licensed under either the [MIT license](LICENSE-MIT) or [Apache License 2.0](LICENSE-APACHE).
