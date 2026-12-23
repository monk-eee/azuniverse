# Onboarding to Azuniverse

## First-day mental model

Azuniverse is the shared Rust platform beneath the `az*` emulator family, not an
emulator itself. Azuifer owns Storage, Azcipher owns Key Vault, Azbus owns
Service Bus, Azguard owns Entra ID, and Azcrate owns Container Registry (OCI v2)
behavior. Each runs standalone without the optional host. The host's local token
issuer is separate from Azguard.

The Cargo workspace has 15 packages on `main`: the optional
[`azuniverse` host binary](crates/azuniverse) and fourteen platform libraries:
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
See [GitHub Releases](https://github.com/monk-eee/azuniverse/releases/latest)
for native downloads and [crates.io](https://crates.io/users/monk-eee) for all 15 packages
([ADR-0011](docs/adr.d/0011-v020-downstream-adoption-contracts.md),
[ADR-0012](docs/adr.d/0012-modern-lightweight-azuniverse-ui.md)). The
five-SDK `DefaultAzureCredential` managed-identity spike passes across .NET,
Python, JavaScript, Java, and Go
([ADR-0007](docs/adr.d/0007-identity-crate.md#verification-criteria)).
For current downstream pins, see the [emulator family](README.md#the-az-family).

## Read in this order

1. [README](README.md): scope, crate status, pipelines, and local checks.
2. [Local stack](docs/local-stack.md): start the emulators together and check their endpoints.
   Then run the [end-to-end example](examples/local-stack/README.md) to see them working together.
3. [Specification](docs/specs/azuniverse.md): target contracts, port registry, and roadmap.
4. [ADR index](docs/adr.d/README.md): accepted and proposed design decisions with verification criteria.
5. [Contributing](CONTRIBUTING.md#validation): Rust and Python validation commands.
6. [AGENTS.md](AGENTS.md): engineering, safety, and multi-agent rules.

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
| Optional host and child-process launcher | [crates/azuniverse](crates/azuniverse), [ADR-0010](docs/adr.d/0010-host-binary.md) |
| Docs/ADR, source-size & package-input audits (Python 3.11+ for the full suite) | [audit-docs.py](scripts/audit-docs.py), [audit-file-size.py](scripts/audit-file-size.py), [audit-packages.py](scripts/audit-packages.py), [test_audits.py](scripts/test_audits.py) |
| CI, coverage, release & nightly quality | [ci.yml](.github/workflows/ci.yml), [rust.yml](.github/workflows/rust.yml), [release.yml](.github/workflows/release.yml), [quality.yml](.github/workflows/quality.yml) |

All checks run offline with no Azure credentials or private feeds.

## First contribution

Run the [local validation commands](CONTRIBUTING.md#validation) first. For a
new extraction, check the working reference implementation in
[Azuifer](https://github.com/monk-eee/azuifer), and follow
[the extraction plan](docs/specs/azuniverse.md#12-azuifer-extraction-plan).
Keep platform crates completely free of Azure service semantics.
