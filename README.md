# Azuniverse

<p align="center">
  <img src="assets/azuniverse_logo.jpg" alt="Azuniverse logo" width="360">
</p>

[![CI](https://github.com/monk-eee/azuniverse/actions/workflows/ci.yml/badge.svg?branch=main&event=push)](https://github.com/monk-eee/azuniverse/actions/workflows/ci.yml)
[![Release](https://github.com/monk-eee/azuniverse/actions/workflows/release.yml/badge.svg?event=push)](https://github.com/monk-eee/azuniverse/actions/workflows/release.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue)](LICENSE-MIT)

**The shared Rust platform behind the `az*` local Azure emulator family.** Its libraries provide common CLI and admin server building blocks, a test clock, fault injection, local identity, a TLS CA, and a recording harness so each product can focus on its own Azure service.

Azuniverse is **not** an emulator and **not** a monorepo. It contains no Azure service logic (no blobs, queues, or secrets). Products are designed to run as standalone binaries; they don't require an Azuniverse process.

[Run the local stack](docs/local-stack.md) | [Status](#status) | [Architecture](#architecture) | [Crates](#crates) | [CI & release pipelines](#ci-and-release-pipelines) | [Port registry](#port-registry) | [Roadmap](#roadmap) | [Project docs](#project-docs)

## Status

**Active build-out (targeting Azuifer `v0.4.0` + Microsoft Oxidizer platform).**
All 15 workspace packages are on `main`: fourteen platform libraries and the
optional [`azuniverse` host binary](crates/azuniverse)
([ADR-0010](docs/adr.d/0010-host-binary.md)).
They use the Microsoft Oxidizer stack verified in Azuifer `v0.4.0`
([ADR-0008](docs/adr.d/0008-adopt-microsoft-oxidizer-platform.md)) and the
hardened `0.2.0` platform contracts
([ADR-0011](docs/adr.d/0011-v020-downstream-adoption-contracts.md)).
GitHub Release [`v0.2.1`](https://github.com/monk-eee/azuniverse/releases/tag/v0.2.1)
(with 6 native host binary archives and `azuniverse.rb`) and all 15 workspace
packages at `0.2.1` on [crates.io](https://crates.io/users/monk-eee) are
published via GitHub OIDC Trusted Publishing. The five-SDK
`DefaultAzureCredential` managed-identity spike passes across .NET, Python,
JavaScript, Java, and Go with environment variables only
([ADR-0007](docs/adr.d/0007-identity-crate.md#verification-criteria),
[spike harness](tests/managed-identity-spike/README.md)). See
[the emulator family](#the-az-family) for current downstream pins and the
[local stack guide](docs/local-stack.md) to try the products together. The
[end-to-end example](examples/local-stack/README.md) works in two modes:
**light mode** (Storage, Key Vault, Service Bus — ideal for CI) or
**Azguard mode** (adds Entra ID RS256 tokens and RBAC across all three).

## Architecture

<p align="center">
  <img src="assets/high_level_architecture.svg" alt="Clients connect directly to Azuifer, Azcipher, Azguard, Azcrate, and Azbus. Each emulator uses shared Azuniverse libraries and runs without the optional host." width="960">
</p>

1. **Library crates (`azuniverse-*`)** for products to adopt with exact version pins.
2. **Optional host binary (`azuniverse`)** that runs a local token issuer, CA, discovery, and optional admin UI. `up` launches compatible executables already on `PATH`; clock changes fan out only to registered products. Azbus supports opt-in discovery registration and shutdown on stdin EOF. Azuifer, Azcipher, Azguard, and Azcrate do not register with the host.
3. **Shared CI and governance** — reusable workflows, `deny.toml`, `rustfmt.toml`, and multi-agent audit checks.

The [platform contract](docs/specs/azuniverse.md#2-repository-layout) requires cross-product calls to use Azure protocols, not shared memory or private APIs. It defines loopback defaults and consistent CLI flags (`--in-memory`, `--location`, `--bind`, `--test-clock`, `--fault-injection`, `--seed`).

## The `az*` family

| Repository | What it owns | Azuniverse dependency |
| --- | --- | --- |
| [`monk-eee/azuniverse`](https://github.com/monk-eee/azuniverse) | Shared platform crates, optional `azuniverse` host binary, UI, reusable CI | Nothing in the family |
| [`monk-eee/azuifer`](https://github.com/monk-eee/azuifer) | Azure Storage emulator (Blob, DFS, Files, Queue, Table) | 10 workspace pins at `=0.2.1` (`clock`, `faults`, `http`, `identity`, `runtime`, `seed`, `store`, `testkit`, `tls`, `trace`) |
| [`monk-eee/azcipher`](https://github.com/monk-eee/azcipher) | Azure Key Vault emulator (Secrets, Keys, Certificates) | 8 crates pinned at `=0.2.0` (`clock`, `discovery`, `faults`, `identity`, `runtime`, `seed`, `store`, `tls`) |
| [`monk-eee/azbus`](https://github.com/monk-eee/azbus) | Azure Service Bus emulator (AMQP 1.0, queues, topics/subscriptions, AtomPub) | 8 crates pinned at `=0.2.1` (`clock`, `events`, `faults`, `identity`, `runtime`, `seed`, `store`, `tls`), plus `bench` for development |
| [`monk-eee/azguard`](https://github.com/monk-eee/azguard) | Microsoft Entra ID emulator (OIDC discovery, OAuth 2.0, RS256 JWKS, managed identity) | 7 crates pinned at `=0.2.1` (`clock`, `faults`, `identity`, `runtime`, `seed`, `store`, `tls`) |
| [`monk-eee/azcrate`](https://github.com/monk-eee/azcrate) | Azure Container Registry / OCI Distribution v2 compatibility facade (ORAS, streaming proxy, ACR data APIs, faults, local identity) | 7 crates pinned at `=0.2.1` (`clock`, `faults`, `identity`, `runtime`, `seed`, `tls`, `trace`), plus `testkit` for development |
| *(future)* Event Grid emulator | Local Event Grid delivery for Blob and custom events | Planned |

## Crates

| Crate | Status | Responsibility |
| --- | --- | --- |
| [`azuniverse-clock`](crates/azuniverse-clock) | On `main` | `Clock` trait, `SystemClock`, `TestClock` (`set`, `advance`, `freeze`, `resume`), RFC 3339 / ISO-8601 parsers |
| [`azuniverse-runtime`](crates/azuniverse-runtime) | On `main` | Shared CLI flags & subcommand skeleton, loopback admin HTTP (`/healthz`, `/readyz`, `/status`, `/metrics`), graceful shutdown, structured logging |
| [`azuniverse-trace`](crates/azuniverse-trace) | On `main` | Credential `Redactor`, `x-ms-request-id` / `x-ms-client-request-id` / W3C `traceparent`, bounded redacted `RequestLog` |
| [`azuniverse-faults`](crates/azuniverse-faults) | On `main` | Bounded FIFO fault rules, hit-count expiry, seeded deterministic probability, latency & reset decisions, resumable snapshots |
| [`azuniverse-seed`](crates/azuniverse-seed) | On `main` | Generic bounded TOML loader, symlink-safe contained payload reader, `SeedApplier` idempotent apply contract |
| [`azuniverse-store`](crates/azuniverse-store) | On `main` | Guarded SQLite WAL store: exclusive file lock, symlink & newer-schema refusal, dedicated writer thread + N WAL reader pool |
| [`azuniverse-testkit`](crates/azuniverse-testkit) | On `main` | Sanitized cassette recording, structural replay comparison, scoped conformance evidence |
| [`azuniverse-http`](crates/azuniverse-http) | On `main` | Ring-only outbound HTTP (`fetch`), bounded `GetPolicy` retries/timeouts/body cap, coalesced `Refresh` |
| [`azuniverse-identity`](crates/azuniverse-identity) | On `main` | Bearer challenge, `off`/`basic`/`jwks` validation, remote JWKS over `azuniverse-http`, local ES256 issuer, experimental managed-identity endpoint, optional RBAC |
| [`azuniverse-tls`](crates/azuniverse-tls) | On `main` | Local development CA and rustls server identity loading (PEM/PFX) |
| [`azuniverse-events`](crates/azuniverse-events) | On `main` | Event Grid and CloudEvents 1.0 envelopes, opt-in outbound delivery, bounded retries, metadata-only dead letters |
| [`azuniverse-discovery`](crates/azuniverse-discovery) | On `main` | Local service registry and shell environment formatters used by the host |
| [`azuniverse-bench`](crates/azuniverse-bench) | On `main` | Bounded parallel load harness, latency percentiles, startup/RSS measurements, and baseline comparisons |
| [`azuniverse-ui`](crates/azuniverse-ui) | On `main` | Feature-gated embedded web UI under `/ui` for a loopback admin server |
| [`azuniverse`](crates/azuniverse) | On `main` | Optional host binary: `serve`, `up`, `env`, and `ca export` |

## CI and release pipelines

| Workflow | Trigger | What it verifies |
| --- | --- | --- |
| [Repository checks](.github/workflows/ci.yml) | PRs, pushes to `main`, `workflow_dispatch` | Docs/ADR, source-size and package-input audits + Python tests on Linux/macOS/Windows; reusable Rust gate (`fmt`, `clippy -D warnings`, `cargo test`, `cargo-deny`); LLVM coverage (`coverage.lcov`) |
| [Reusable Rust checks](.github/workflows/rust.yml) | `workflow_call` | Workspace `cargo metadata --locked`, `fmt`, `clippy -D warnings`, `cargo test --locked --workspace --all-features` across Linux/macOS/Windows, and `cargo-deny` |
| [Release](.github/workflows/release.yml) | `v*` tags, manual `workflow_dispatch` preview | Runs docs, file-size, package-input, and `packaging/` audits + 3-OS Rust gate; builds 6 native `azuniverse` host binary archives (`linux-gnu`, `apple-darwin`, `windows-msvc` x64/ARM64), source archive, Cargo SPDX 2.3 SBOM, `SHA256SUMS`, and `azuniverse.rb` Homebrew formula; signs provenance and publishes GitHub Releases (manual runs preview only) |
| [Publish crates](.github/workflows/publish-crates.yml) | Manual `workflow_dispatch` (`dry_run: true` default) | Verifies audits + 3-OS Rust gate, checks `.crate` archive contents, and publishes all 15 packages in 3-stage dependency order via GitHub OIDC (`rust-lang/crates-io-auth-action`) with bounded HTTP `429` retry/backoff (`environment: release`) |
| [Nightly quality](.github/workflows/quality.yml) | Daily schedule, `workflow_dispatch` | Bolero parser fuzzing (`libFuzzer` + ASan across `clock`, `trace`, `identity`, `testkit`) and scoped `cargo-mutants` mutation testing (0-indexed `--shard 0/1`) |
| [Managed-identity 5-SDK spike](.github/workflows/managed-identity-spike.yml) | PRs touching identity/spike, `workflow_dispatch` | Runs unmodified `DefaultAzureCredential` probes across `.NET`, `Python`, `JavaScript`, `Java`, and `Go` against `azuniverse serve --in-memory --managed-identity` with `IDENTITY_ENDPOINT` + `IDENTITY_HEADER` only |

## Port registry

Every port can be overridden. Defaults are assigned in blocks of 10 so products never collide.

| Product | Default ports | Notes |
| --- | --- | --- |
| Azuifer | `10000` Blob, `10001` Queue, `10002` Table, `10003` DFS, `10004` Files, `10005` admin | Azurite-compatible defaults |
| Azuniverse | `10010` admin + UI, `10011` identity / token endpoint | Shared host |
| Azcipher | `10020` vault (HTTPS), `10021` admin | Key Vault |
| Event Grid product | `10030` delivery/API, `10031` admin | Reserved |
| Azbus | `10040` AMQP/AMQPS, `10041` HTTP/AtomPub/WebSockets, `10042` admin | Service Bus |
| Azguard | `10050` OIDC/OAuth 2.0/managed identity, `10051` admin | Microsoft Entra ID |
| Azcrate | `10060` OCI v2 / ACR registry, `10061` admin | Azure Container Registry |
| Future products | `10070+` in blocks of 10 | Reserved |

## Roadmap

These are design milestones, not published releases. Current package status is
in the [crate matrix](#crates).

| Release | Milestone |
| --- | --- |
| **`v0.1.0`** | Extract `clock`, `runtime`, `trace`, `faults`, `seed`, `testkit` from Azuifer with zero behaviour change; reusable CI workflows |
| **`v0.2.0`** | `store` writer actor + read pool (target >= 4x throughput at 32 clients), `tls`, `identity` (`DefaultAzureCredential` spike + local issuer), `bench` |
| **`v0.3.0`** | `azuniverse` host binary (`serve`, `up`, `env`, `ca export`), `discovery`, shared clock, optional `/ui` |
| **`v0.4.0`** | `events` crate + opt-in Azuifer `BlobCreated`/`BlobDeleted` publishing |

See the [platform specification](docs/specs/azuniverse.md) for the full design, extraction checklist, and success targets.

## Run checks locally

Rust workspace checks use the [pinned toolchain](rust-toolchain.toml) (Rust `1.100.0`, 2024 edition):

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
cargo test --locked --workspace --all-features
cargo deny --all-features --locked check
```

The full repository audit suite uses Python 3.11+ (stdlib only):

```sh
uv run scripts/audit-docs.py
uv run scripts/audit-file-size.py
uv run scripts/audit-packages.py
uv run scripts/test_audits.py
```

See [Contributing](CONTRIBUTING.md#validation) for virtualenv, `cargo-llvm-cov`, and `pre-commit` instructions.

## Project docs

| Start here | What you'll find |
| --- | --- |
| [Platform specification](docs/specs/azuniverse.md) | Full `v0.1.0`–`v0.4.0` design, crates, identity, storage concurrency, and extraction plan |
| [Onboarding](ONBOARDING.md) | How the workspace is organized and where to start |
| [Architecture decision records](docs/adr.d/README.md) | Design choices, alternatives, and verification criteria |
| [Contributing](CONTRIBUTING.md) | Validation commands, DCO sign-off, and extraction PR rules |
| [Convention adoption](docs/conventions.md) | How Azuniverse adopts and adapts Azuifer's repo conventions |
| [Releases](docs/releases.md) | Release preview, tagging, SPDX SBOM, checksums, and provenance verification |
| [Changelog](CHANGELOG.md) | Release history and unreleased changes |
| [Code of conduct](CODE_OF_CONDUCT.md) | Community standards and private reporting |
| [Security policy](SECURITY.md) | How to report a security issue privately |
| [Agent instructions](AGENTS.md) | Rust, safety, and multi-agent engineering rules |

Azuniverse is a personal open-source project and is not affiliated with, endorsed by, or supported by Microsoft. "Azure" and service names are used only to describe compatibility. Licensed under either the [MIT License](LICENSE-MIT) or the [Apache License 2.0](LICENSE-APACHE), at your option.
