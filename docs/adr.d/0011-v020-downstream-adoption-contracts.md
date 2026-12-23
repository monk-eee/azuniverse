# ADR-0011: Harden 0.2.0 platform contracts for Azuifer and Azcipher adoption

- **Status:** Accepted

## Context

Downstream adoption of Azuniverse `0.1.0` in Azuifer (`monk-eee/azuifer`,
ADR-0082 and ADR-0083) and Azcipher (`monk-eee/azcipher`, running 8 published
`0.1.0` crates against a 5-language Azure SDK matrix) uncovered concrete
security, compatibility, and runtime-coupling blockers:

1. **`azuniverse-trace`:** Differential testing over ~4M inputs found 12,458
   cases where `Redactor` left scheme credentials visible (`&`/`<`/`>` early
   termination and chained scheme words), while `RequestLog` truncated by bytes
   rather than characters and supported only single-value filters.
2. **`azuniverse-identity` & `azuniverse-http`:** `Validator`/`KeySet`
   unconditionally accepted `ES256` with P-256 keys (preventing `RS256`-only
   enforcement), lacked per-request `now` validation with pre-1970 refusal, used
   fixed retry delays instead of capped exponential backoff, and surfaced
   unstructured rejection strings.
3. **`azuniverse-runtime` & `azuniverse-ui`:** `azuniverse-runtime` booted a
   single `arty` worker delegating work to Tokio via `axum::serve` (updating
   [ADR-0008](0008-adopt-microsoft-oxidizer-platform.md)'s initial Track A
   single-worker `boot::block_on` wiring), and both `azuniverse-runtime` and
   `azuniverse-ui` unconditionally pulled `axum`, blocking `arty` + `routerama`
   consumers such as Azcipher (`#30`).
4. **`azuniverse-tls`:** Generated CA and leaf certificates omitted RFC 5280
   strict X.509 extensions (notably leaf `BasicConstraints CA:FALSE`, SKI, AKI,
   and CA `cRLSign`/AKI), causing Python 3.13+ (`ssl.VERIFY_X509_STRICT`) to
   fail with `Missing Authority Key Identifier` (`#29`). Azuifer also needed a
   reusable self-signed leaf mode and first-valid multi-key PEM / multi-identity
   PFX selection options.
5. **`azuniverse-store`:** `Store` depended on Tokio channels on the storage
   path, lacked incremental SQLite BLOB I/O (`blob_open`), off-writer
   post-commit hooks, and cached reader reopen after checkpoint restore, and
   kept `is_link`, `sync_directory`, and directory locking private.
6. **`azuniverse-testkit`:** Under a permissive allowlist, the backstop
   sanitizer could retain `skoid`/`sktid`, double-percent-encoded `sig`, bare
   base64 keys, real Azure cloud hostnames, and
   `x-ms-copy-source-authorization`, and `Cassette` supported only raw
   request/response text rather than typed closed-projection fixtures.

## Decision and scope

Ship all rectifications as **Azuniverse `0.2.0`** across three independent
implementation PRs (`#31`, `#32`, `#33`) with zero new external crates in
`Cargo.lock` and no product-specific Azure service semantics:

- **Security & UI decoupling (PR `#32`):**
  - `azuniverse-trace`: harden `Redactor` scheme boundaries and chained-scheme
    consumption; switch `RequestLog` truncation to 1,024 characters plus `...`;
    add `StatusMatch`, multi-service/status-class `Filter`, and strict
    `Filter::parse_query`.
  - `azuniverse-testkit`: harden backstop `Sanitizer` with bounded iterative
    percent-decoding, `skoid`/`sktid`/`x-ms-copy-source-authorization`, bare
    base64 key, and Azure cloud hostname redaction; add `ProjectedCassette<E>`.
  - `azuniverse-ui`: gate `axum` behind optional feature `axum`
    (`default = ["ui", "axum"]`) and export a transport-agnostic asset,
    security-header, and loopback host-validation API.
- **Identity, HTTP backoff & TLS RFC 5280 (PR `#33`, fixes `#29`):**
  - `azuniverse-http`: add `GetPolicy::with_exponential_backoff` (preserving
    `with_retries` and ring-only `rustls 0.23.47+`).
  - `azuniverse-identity`: add `SignatureAlgorithm` / `AllowedAlgorithms`
    (`RS256`-only support across `KeySet`, `Validator`, `JwksCache`, and
    `RemoteJwksValidator`), `validate_at` with `Rejected::ClockBeforeEpoch`,
    capped exponential backoff defaults (100 ms base, 1 s cap), and structured
    error enums.
  - `azuniverse-tls`: emit full RFC 5280 strict extensions (critical
    `BasicConstraints`, critical `KeyUsage`, `ExtendedKeyUsage`, SKI, and AKI
    matching issuer SKI) on both CA-issued and reusable `SelfSignedLeaf`
    certificates; add `GenerateMode` and `SelectionPolicy` (`StrictSingle`
    default, `FirstValid`).
- **Thread-per-core `arty` runtime & spawner-agnostic store (PR `#31`, `#30`):**
  - `azuniverse-runtime`: supersede [ADR-0008](0008-adopt-microsoft-oxidizer-platform.md)'s
    single-worker `boot::block_on` wiring with `WorkersPolicy::all()`, opt-in
    `MonitorPolicy` (default `MonitorPolicy::disabled()`, `--seismograph-monitor`),
    1-thread passive Tokio reactor, `anyspawn` `arty`+`observed`+`tokio`
    backends, `exec::install_arty` / `spawn_balanced` / `ArtyExecutor`, Hyper
    accept loop preserving `ConnectInfo<Peer>`, and optional `axum` feature
    (`default = ["axum"]`). Update `crates/azuniverse` host binary to match.
  - `azuniverse-store`: replace Tokio channels with pure-`std` spawner-agnostic
    async primitives, add incremental `blob_open` I/O, `write_then` off-writer
    post-commit hooks, `reopen_readers`, `inspect_with_options`, and public
    `is_link`, `sync_directory`, `DirectoryLock`, and `lock_directory`.

### Tracks & Dependencies

| Track | Scope | PR | Explicit prerequisites | Status |
| --- | --- | --- | --- | --- |
| 1 | `azuniverse-trace`, `azuniverse-testkit`, `azuniverse-ui` (`#30` part 1) | `#32` | None (independent) | Merged |
| 2 | `azuniverse-http`, `azuniverse-identity`, `azuniverse-tls` (`#29`) | `#33` | None (independent) | Merged |
| 3 | `azuniverse-runtime` (`#30` part 2), `azuniverse-store`, `azuniverse` host | `#31` | None (independent) | Merged |
| 4 | This record, `0.2.0` workspace bump, `CHANGELOG.md`, release prep | Release PR | Tracks 1–3 | Implementing |

## Alternatives and consequences

- **Keep strict `0.1.0` contracts and force downstream workarounds.** Rejected:
  leaves real security redaction/sanitization leaks unfixed, forces OpenSSL
  certificate workarounds on Python 3.13+, and blocks both Azuifer and Azcipher
  from sharing runtime/UI/store foundations.
- **Add `routerama` directly to `azuniverse-runtime` now.** Deferred: gating
  `axum` behind an optional feature unblocks `routerama` consumers immediately
  with zero lockfile growth while keeping `azuniverse` host and `axum`
  consumers working by default.

Consequences: while `0.x`, minor version `0.2.0` carries additive and targeted
contract improvements (such as typed `Rejected` variants and `0.2.0` internal
pins). Downstream products upgrade intentionally via exact `=0.2.0` pins once
published.

## Verification criteria

- All three implementing PRs (`#31`, `#32`, `#33`) passed 8/8 hosted CI checks
  on Linux, macOS, and Windows plus `cargo-deny` and LLVM coverage.
- `cargo check -p azuniverse-ui --locked --no-default-features --features ui`
  and `cargo check -p azuniverse-runtime --locked --no-default-features`
  succeed with zero `axum` dependency.
- `azuniverse-tls` verifies strict RFC 5280 extensions via `x509-parser` and
  real loopback TLS handshakes with Python 3.13+ `ssl.VERIFY_X509_STRICT`.
- `azuniverse-runtime` proves root futures, `spawn`, `spawn_balanced`,
  `spawn_blocking`, and HTTP admin requests execute on `arty` workers
  (`<name>-async-*`) or blocking threads (`<name>-blocking-*`), never on the
  Tokio reactor's thread.
- `cargo test --locked --workspace` (default features), `--all-features`,
  `cargo clippy -D warnings`, `cargo deny check`, and all repository Python
  audits pass at `0.2.0`.
- **Evidenced downstream at `=0.2.0`:** `monk-eee/azuifer` upgraded to `=0.2.0`
  across 7 crates (`clock`, `faults`, `http`, `runtime`, `seed`, `store`, `tls`
  — PRs `#269` and `#271`, with `trace` still evaluated separately) and
  `monk-eee/azcipher` upgraded to `=0.2.0` across 8 crates (`clock`,
  `discovery`, `faults`, `identity`, `runtime`, `seed`, `store`, `tls` — PR
  `#32`, running all five official Azure SDKs on `--tls-generate`).

## Rollout and rollback

Bump all 15 workspace packages to `0.2.0`, verify the `Release` workflow
preview, tag `v0.2.0` on GitHub Releases, and publish `0.2.0` to crates.io in
3-stage topological order. Downstream products roll back simply by retaining
their exact `=0.1.0` crates.io pins.
