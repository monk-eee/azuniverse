# Onboarding to Azuniverse

## First-day mental model

Azuniverse is the shared Rust platform beneath the `az*` emulator family, not an
emulator itself. Azuifer owns Azure Storage semantics; Azcipher owns Key Vault.
Each product stays independently runnable as a single binary even once
Azuniverse adds its optional host.

The Cargo workspace currently contains fourteen platform libraries on `main`:
[`azuniverse-clock`](crates/azuniverse-clock),
[`azuniverse-runtime`](crates/azuniverse-runtime),
[`azuniverse-seed`](crates/azuniverse-seed),
[`azuniverse-trace`](crates/azuniverse-trace),
[`azuniverse-store`](crates/azuniverse-store),
[`azuniverse-faults`](crates/azuniverse-faults),
[`azuniverse-testkit`](crates/azuniverse-testkit),
[`azuniverse-http`](crates/azuniverse-http),
[`azuniverse-identity`](crates/azuniverse-identity),
[`azuniverse-tls`](crates/azuniverse-tls),
[`azuniverse-bench`](crates/azuniverse-bench),
[`azuniverse-discovery`](crates/azuniverse-discovery),
[`azuniverse-events`](crates/azuniverse-events), and
[`azuniverse-ui`](crates/azuniverse-ui).
No product consumes them yet, and no release tag has been published.
The optional `azuniverse` host binary is in progress and not yet on `main`. Check
[README](README.md#status) for the current crate matrix.

## Read in this order

1. [README](README.md): scope, crate status, pipelines, and local checks.
2. [Specification](docs/specs/azuniverse.md): target contracts, port registry, and roadmap.
3. [ADR index](docs/adr.d/README.md): accepted and proposed design decisions with verification criteria.
4. [Contributing](CONTRIBUTING.md#validation): Rust and Python validation commands.
5. [AGENTS.md](AGENTS.md): engineering, safety, and multi-agent rules.

## Where the code lives

| Area | Where to look |
| --- | --- |
| Workspace manifest, lints & MSRV | [Cargo.toml](Cargo.toml), [rust-toolchain.toml](rust-toolchain.toml), [deny.toml](deny.toml) |
| Clock & ISO-8601 parsing | [crates/azuniverse-clock](crates/azuniverse-clock), [ADR-0003](docs/adr.d/0003-workspace-and-clock-crate.md) |
| CLI skeleton, admin HTTP, shutdown & logging | [crates/azuniverse-runtime](crates/azuniverse-runtime), [ADR-0004](docs/adr.d/0004-runtime-crate.md) |
| Bounded TOML seed loader & idempotent apply | [crates/azuniverse-seed](crates/azuniverse-seed), [ADR-0005](docs/adr.d/0005-seed-crate.md) |
| Credential redaction, correlation & request log | [crates/azuniverse-trace](crates/azuniverse-trace) |
| Guarded SQLite WAL writer & reader pool | [crates/azuniverse-store](crates/azuniverse-store), [ADR-0006](docs/adr.d/0006-store-crate.md) |
| Deterministic FIFO & seeded fault rules | [crates/azuniverse-faults](crates/azuniverse-faults) |
| Cassettes, replay comparison & conformance evidence | [crates/azuniverse-testkit](crates/azuniverse-testkit) |
| Ring-only outbound HTTP & bounded GETs | [crates/azuniverse-http](crates/azuniverse-http), [ADR-0008](docs/adr.d/0008-adopt-microsoft-oxidizer-platform.md) |
| Bearer validation, remote JWKS & local issuer | [crates/azuniverse-identity](crates/azuniverse-identity), [ADR-0007](docs/adr.d/0007-identity-crate.md) |
| Local CA & TLS identity loading | [crates/azuniverse-tls](crates/azuniverse-tls) |
| Load, latency, startup & RSS measurement | [crates/azuniverse-bench](crates/azuniverse-bench) |
| Service registry & environment formatting | [crates/azuniverse-discovery](crates/azuniverse-discovery) |
| Event envelopes, outbound delivery & metadata-only dead letters | [crates/azuniverse-events](crates/azuniverse-events), [ADR-0009](docs/adr.d/0009-events-crate.md) |
| Embedded loopback admin UI | [crates/azuniverse-ui](crates/azuniverse-ui) |
| Docs/ADR, source-size & package-input audits (Python 3.11+ for the full suite) | [audit-docs.py](scripts/audit-docs.py), [audit-file-size.py](scripts/audit-file-size.py), [audit-packages.py](scripts/audit-packages.py), [test_audits.py](scripts/test_audits.py) |
| CI, coverage, release & nightly quality | [ci.yml](.github/workflows/ci.yml), [rust.yml](.github/workflows/rust.yml), [release.yml](.github/workflows/release.yml), [quality.yml](.github/workflows/quality.yml) |

All checks run offline with no Azure credentials or private feeds.

## First contribution

Run the [local validation commands](CONTRIBUTING.md#validation) first. Pick an
open crate or ADR, check the working reference implementation in
[Azuifer](https://github.com/monk-eee/azuifer), and follow
[the extraction plan](docs/specs/azuniverse.md#12-azuifer-extraction-plan).
Keep platform crates completely free of Azure service semantics.
