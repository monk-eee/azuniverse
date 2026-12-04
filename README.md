# Azuniverse

<p align="center">
  <img src="assets/azuniverse_logo.jpg" alt="Azuniverse logo" width="360">
</p>

[![CI](https://github.com/monk-eee/azuniverse/actions/workflows/ci.yml/badge.svg?branch=main&event=push)](https://github.com/monk-eee/azuniverse/actions/workflows/ci.yml)
[![Release](https://github.com/monk-eee/azuniverse/actions/workflows/release.yml/badge.svg?event=push)](https://github.com/monk-eee/azuniverse/actions/workflows/release.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue)](LICENSE-MIT)

**The shared Rust core behind the `az*` local Azure emulator family.** Azuniverse gives every emulator the same CLI, admin port, test clock, fault injection, local identity, TLS CA, and recording harness so each product only implements its own Azure service.

Azuniverse is **not** an emulator and **not** a monorepo. It contains zero Azure service logic (no blobs, queues, or secrets), and every product still runs as a single standalone binary with no Azuniverse process required.

[Status](#status) | [Architecture](#architecture) | [Crates](#crates) | [CI & release pipelines](#ci-and-release-pipelines) | [Port registry](#port-registry) | [Roadmap](#roadmap) | [Project docs](#project-docs)

## Status

**Active build-out (targeting Azuifer `v0.4.0` + Microsoft Oxidizer platform).** Ten platform crates are on `main`: [`azuniverse-clock`](crates/azuniverse-clock), [`azuniverse-runtime`](crates/azuniverse-runtime), [`azuniverse-seed`](crates/azuniverse-seed), [`azuniverse-trace`](crates/azuniverse-trace), [`azuniverse-store`](crates/azuniverse-store), [`azuniverse-faults`](crates/azuniverse-faults), [`azuniverse-testkit`](crates/azuniverse-testkit), [`azuniverse-http`](crates/azuniverse-http), [`azuniverse-identity`](crates/azuniverse-identity) and [`azuniverse-tls`](crates/azuniverse-tls), built on the Microsoft Oxidizer stack Azuifer `v0.4.0` verified ([ADR-0008](docs/adr.d/0008-adopt-microsoft-oxidizer-platform.md)). `azuniverse-bench`, `azuniverse-discovery`, `azuniverse-events`, `azuniverse-ui` and the `azuniverse` host binary are not yet on `main`. No product consumes the crates yet, and no release tag has been published.

## Architecture

<p align="center">
  <img src="assets/high_level_architecture.jpg" alt="Azuniverse high-level architecture across Azuifer, Azcipher, and shared platform crates" width="760">
</p>

1. **Library crates (`azuniverse-*`)** that products depend on with exact version pins.
2. **Optional host binary (`azuniverse`)** that runs shared local services (identity endpoint, local CA, discovery, optional UI) and can launch products together with one clock (`azuniverse up --with azuifer,azcipher --in-memory`).
3. **Shared CI and governance** — reusable workflows, `deny.toml`, `rustfmt.toml`, and multi-agent audit checks.

Cross-product calls always use the real Azure HTTP protocols and Bearer tokens — never shared memory or private APIs. Every product binds to `127.0.0.1` by default, and flags (`--in-memory`, `--location`, `--bind`, `--test-clock`, `--fault-injection`, `--seed`) mean the same thing everywhere.

## The `az*` family

| Repository | What it owns | Depends on |
| --- | --- | --- |
| [`monk-eee/azuniverse`](https://github.com/monk-eee/azuniverse) | Shared platform crates, optional `azuniverse` host binary, UI, reusable CI | Nothing in the family |
| [`monk-eee/azuifer`](https://github.com/monk-eee/azuifer) | Azure Storage emulator (Blob, DFS, Files, Queue, Table) | `azuniverse-*` (pinned) |
| [`monk-eee/azcipher`](https://github.com/monk-eee/azcipher) | Azure Key Vault emulator (Secrets, Keys, Certificates) | `azuniverse-*` (pinned) |
| *(future)* Event Grid emulator | Local Event Grid delivery for Blob and custom events | `azuniverse-*` (pinned) |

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
| `azuniverse-events` | Planned (`v0.4.0`) | Event Grid + CloudEvents 1.0 envelopes, outbound publisher, retry/backoff, dead-letter |
| `azuniverse-discovery` | Planned (`v0.3.0`) | Local service registry (`endpoints`, ports, connection strings) + `azuniverse env` |
| `azuniverse-bench` | Planned (`v0.2.0`) | Startup, RSS, and 1/8/32-client p50/p99 load harness (including Azurite comparison) |
| `azuniverse-ui` | Planned (`v0.3.0`) | Feature-gated embedded web UI served under `/ui` on loopback admin port |

## CI and release pipelines

| Workflow | Trigger | What it verifies |
| --- | --- | --- |
| [Repository checks](.github/workflows/ci.yml) | PRs, pushes to `main`, `workflow_dispatch` | Docs/ADR & source-size audits + Python tests on Linux/macOS/Windows; reusable Rust gate (`fmt`, `clippy -D warnings`, `cargo test`, `cargo-deny`); LLVM coverage (`coverage.lcov`) |
| [Reusable Rust checks](.github/workflows/rust.yml) | `workflow_call` | Workspace `cargo metadata --locked`, `fmt`, `clippy -D warnings`, `cargo test --locked --workspace --all-features` across Linux/macOS/Windows, and `cargo-deny` |
| [Release](.github/workflows/release.yml) | `v*` tags, manual `workflow_dispatch` preview | Runs repo audits + full Rust gate, packages source archive + dual licenses, generates and verifies the Cargo SPDX 2.3 SBOM against `Cargo.lock`, signs GitHub build provenance, and publishes the GitHub Release (`workflow_dispatch` previews without publishing) |
| [Nightly quality](.github/workflows/quality.yml) | Daily schedule, `workflow_dispatch` | Scoped `cargo-mutants` mutation testing (0-indexed `--shard 0/1`), rotating across workspace crates |

## Port registry

Every port can be overridden. Defaults are assigned in blocks of 10 so products never collide.

| Product | Default ports | Notes |
| --- | --- | --- |
| Azuifer | `10000` Blob, `10001` Queue, `10002` Table, `10003` DFS, `10004` Files, `10005` admin | Azurite-compatible defaults |
| Azuniverse | `10010` admin + UI, `10011` identity / token endpoint | Shared host |
| Azcipher | `10020` vault (HTTPS), `10021` admin | Key Vault |
| Event Grid product | `10030` delivery/API, `10031` admin | Reserved |
| Future products | `10040+` in blocks of 10 | Reserved |

## Roadmap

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

Repository audits use Python 3.10+ (stdlib only):

```sh
uv run scripts/audit-docs.py
uv run scripts/audit-file-size.py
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
