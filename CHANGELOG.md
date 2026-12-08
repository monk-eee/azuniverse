# Changelog

Changes follow Semantic Versioning. While `0.x`, a minor release may break APIs;
a patch release never does.

## Unreleased

## [0.2.1] - 2026-12-08

- **`azuniverse-trace` redactor & `RequestLog` hardening (`#43`):** Closed `%`-prefixed parameter/header leaks (`%token=SECRET`) and chained sensitive name/scheme assignment leaks (`accountkey= :-SharedKeyLite SECRET`, `sig\t=cachebust:\tSECRET`, `pop%72eceipt=%bearer SECRET`), added `RequestLog::record_redacted` for pre-redacted entries, made `Filter::accepts` public, and surfaced structured `FilterQueryError` diagnostics (`valid_services`, `1xx..5xx`, invalid UTF-8 parameter names).
- **`azuniverse-testkit` projected envelopes, prose-safe backstop & conformance (`#44`):** Added `RecordingSource::Azure` (`is_live()`), `PROJECTED_SCHEMA_VERSIONS` (`1` and `2`), optional `scope`/`sdk_*`, top-level `api_version`/`case`/`scenario`, and `exchanges`/`responses`/`response` decoding (decoding 187/187 Azuifer live-Azure cassettes); eliminated `"bearer token"` prose and CPK XML-path false positives while scrubbing bare non-zero GUIDs, `*.storage.azure.net` hosts, and `objectId`/`tenantId`/`account`/`copySourceAuthorization` keys; added `compare_projected`, `compare_exchanges`, `Matcher::Custom`, and `VerifiedLiveEvidence::verify_projected`.
- **`azuniverse-store` deferred reader-generation hooks & `azuniverse-tls` flexible loading (`#45`):** Added monotonic commit-generation + active reader-generation tracking with `Store::write_then_deferred` / `drain_deferred` / `commit_generation` (panic-isolated off-writer execution that never starves behind post-commit readers), plus opt-in `FileLoadPolicy::AllowLinksAndParentComponents`, `LoadOptions`, `Identity::load_{pem,pfx}_with_options`, `Settings::build_with_options`, and `SelfSignedLeaf::load_or_create_split`.
- **Distribution, 5-SDK managed-identity verification & fuzzing (`#38`, `#39`, `#40`, `#41`, `#42`):** Added 6-target native `azuniverse` host binary packaging (`binstall` metadata + `azuniverse.rb` Homebrew formula), verified all 5 official Azure SDKs (`.NET`, `Python`, `JavaScript`, `Java`, `Go`) against `azuniverse serve --in-memory --managed-identity` ([ADR-0007](docs/adr.d/0007-identity-crate.md)), added 6 nightly Bolero parser fuzz targets + `serde_json 1.0.157` (`RUSTSEC-2026-0649`/`0650`), accepted `ADR-0002`, and disabled push-event cancellation in `ci.yml` so back-to-back merges to `main` keep the CI badge green.

## [0.2.0] - 2026-12-07

- **Security hardening (`azuniverse-trace`, `azuniverse-testkit`, `azuniverse-identity`):** Fixed `Redactor` scheme-boundary (`&`, `<`, `>`) and chained-scheme masking leaks, closed `Sanitizer` backstop gaps (`skoid`/`sktid`, double-percent-encoded `sig`, bare base64 keys, real Azure cloud hostnames, `x-ms-copy-source-authorization`), and added explicit `AllowedAlgorithms` (including `RS256`-only enforcement) plus per-request `now` validation with pre-1970 refusal and typed errors.
- **RFC 5280 strict TLS & flexible loading (`azuniverse-tls`, fixes `#29`):** Emitted full RFC 5280 extensions (critical `BasicConstraints`, critical `KeyUsage` including CA `cRLSign`, `ExtendedKeyUsage`, SKI, and AKI matching issuer SKI) passing Python 3.13+ `ssl.VERIFY_X509_STRICT`, plus reusable `SelfSignedLeaf` generation and `SelectionPolicy::FirstValid` for multi-key PEM / multi-identity PFX bundles.
- **Thread-per-core `arty` runtime & `axum` decoupling (`azuniverse-runtime`, `azuniverse-ui`, `azuniverse`, `#30`):** Upgraded `boot`/`exec` to `WorkersPolicy::all()` on `arty` with opt-in `--seismograph-monitor` (`MonitorPolicy::disabled()` default), 1-thread passive Tokio reactor, `ArtyExecutor` + Hyper accept loop preserving `ConnectInfo<Peer>`, and optional `axum` feature gates on both `azuniverse-runtime` and `azuniverse-ui` (with transport-agnostic UI asset/header/host helpers).
- **Spawner-agnostic store & `ADR-0080` hooks (`azuniverse-store`, `azuniverse-http`, `azuniverse-testkit`):** Removed Tokio channels from `Store` in favor of pure-`std` spawner-agnostic async primitives, added incremental `blob_open` I/O, `write_then` off-writer post-commit hooks, `reopen_readers`, public `is_link`/`sync_directory`/`DirectoryLock`/`lock_directory`, `inspect_with_options`, `GetPolicy::with_exponential_backoff`, 1,024-char/multi-filter `RequestLog`, and `ProjectedCassette<E>` ([ADR-0011](docs/adr.d/0011-v020-downstream-adoption-contracts.md)).

## [0.1.0] - 2026-12-07

- Initial `0.1.0` release of all 15 workspace packages (fourteen `azuniverse-*` platform libraries and the optional `azuniverse` host binary), published on crates.io under `MIT OR Apache-2.0`.
- Aligned runtime, clock, privacy, observability, and outbound HTTP plumbing with the Microsoft Oxidizer stack verified in Azuifer `v0.4.0` (`arty`/`anyspawn`, `tick`, `data_privacy`, `observed`, `rallocator`, `seismograph`, ring-only `fetch`/`seatbelt`/`uniflight`, `ohno`, `fundle`).
- Shipped 3-OS CI (`fmt`, `clippy -D warnings`, `cargo test`, `cargo-deny`, LLVM coverage), nightly scoped `cargo-mutants` testing, OIDC crates.io publishing, and tagged release bundles with verified Cargo SPDX 2.3 SBOMs, `SHA256SUMS`, and signed build provenance.
- Scope note: Azuifer and Azcipher do not yet consume these crates or register with the host, and the five-SDK `DefaultAzureCredential` managed-identity spike ([ADR-0007](docs/adr.d/0007-identity-crate.md)) remains open.

### Platform packages
- `azuniverse-clock`: `Clock` trait, `SystemClock`, `TestClock` (`set`, `advance`, `freeze`, `resume`, `reset`), Unix-millisecond conversions, and RFC 3339 / ISO-8601 duration parsers ([ADR-0003](docs/adr.d/0003-workspace-and-clock-crate.md)).
- `azuniverse-runtime`: shared `clap` CLI flags & subcommand skeleton, loopback bind-safety guard, `axum` admin server (`/healthz`, `/readyz`, `/status`, optional `/metrics`, non-shadowing product routes), watch-based shutdown latch, logging initializer, and std-only admin client ([ADR-0004](docs/adr.d/0004-runtime-crate.md)).
- `azuniverse-seed`: bounded TOML loader with byte-offset-only errors, symlink-safe contained payload reader with per-item/total budgets, and `SeedApplier` idempotent apply contract ([ADR-0005](docs/adr.d/0005-seed-crate.md)).
- `azuniverse-trace`: credential `Redactor`, `RequestId`/`ClientRequestId`/W3C `Traceparent` types, and bounded redacted `RequestLog`.
- `azuniverse-store`: guarded SQLite WAL store with exclusive file locking, symlink & newer-schema refusal, dedicated writer thread, and WAL reader pool ([ADR-0006](docs/adr.d/0006-store-crate.md)).
- `azuniverse-faults`: bounded FIFO fault rules, hit-count auto-expiry, seeded deterministic probability, latency & reset decisions, and resumable snapshots.
- `azuniverse-testkit`: sanitized cassette recording, structural replay comparison, and scoped conformance evidence.
- `azuniverse-http`: ring-only outbound HTTP over `fetch`, bounded `GetPolicy` (body cap, timeouts, opt-in retries) and coalesced `Refresh` ([ADR-0008](docs/adr.d/0008-adopt-microsoft-oxidizer-platform.md)).
- `azuniverse-identity`: bearer challenges, `off`/`basic`/`jwks` validation, remote JWKS over `azuniverse-http`, local ES256 issuer, experimental managed-identity endpoint and optional RBAC. The five-SDK `DefaultAzureCredential` spike remains open ([ADR-0007](docs/adr.d/0007-identity-crate.md)).
- `azuniverse-tls`: local development CA and rustls server identity loading.
- `azuniverse-bench`: bounded parallel workload runner, latency percentiles, startup/RSS measurements, and baseline comparison reports.
- `azuniverse-discovery`: local service registry and shell environment formatters used by the host.
- `azuniverse-events`: Event Grid and CloudEvents 1.0 envelopes, opt-in HTTP publishing with bounded retries, and metadata-only dead letters ([ADR-0009](docs/adr.d/0009-events-crate.md)).
- `azuniverse-ui`: embedded assets for a feature-gated `/ui` on a loopback admin server.
- `azuniverse`: optional host with `serve`, `env`, and `ca export` for local shared services, plus `up` to launch compatible executables from `PATH`. Product launch and clock fan-out were tested with a stand-in, not a downstream emulator ([ADR-0010](docs/adr.d/0010-host-binary.md)).
- Microsoft Oxidizer platform alignment with Azuifer `v0.4.0`: `tick` clock, `arty`/`anyspawn` runtime spine, component health, `data_privacy`/`observed` privacy and events ([ADR-0008](docs/adr.d/0008-adopt-microsoft-oxidizer-platform.md)).

### CI, governance & releases
- Cross-platform `Repository checks` workflow (docs, source-size and package audits plus their tests), reusable 3-OS `Rust checks` + `cargo-deny`, and LLVM coverage (`coverage.lcov`).
- The package audit checks that all fifteen workspace packages have a package-local README and both license texts.
- `Release` workflow (`v*` tags + manual `workflow_dispatch` preview) with Cargo SPDX 2.3 SBOM verification against `Cargo.lock`, `SHA256SUMS`, and signed GitHub build provenance.
- Manual `Publish crates` workflow (`publish-crates.yml`, `dry_run: true` default) supporting GitHub OIDC Trusted Publishing and 3-stage topological publishing; documented in [crates.io publishing](docs/releases.md#cratesio-publishing). All 15 workspace packages are published at `0.1.0` on crates.io.
- `Nightly quality` workflow running scoped `cargo-mutants` with the fixed 0-indexed `--shard 0/1` flag.
- Contributor rules, ADR index, dual `MIT OR Apache-2.0` licensing, Dependabot, and multi-agent governor extension.
