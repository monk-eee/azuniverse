# Azuniverse

<p align="center">
  <img src="assets/azuniverse_logo.jpg" alt="Azuniverse logo" width="360">
</p>

[![CI](https://github.com/monk-eee/azuniverse/actions/workflows/ci.yml/badge.svg?branch=main&event=push)](https://github.com/monk-eee/azuniverse/actions/workflows/ci.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue)](LICENSE-MIT)

**The shared Rust core behind the `az*` local Azure emulator family.** Azuniverse gives every emulator the same CLI, admin port, test clock, fault injection, local identity, TLS CA, and recording harness so each product only implements its own Azure service.

Azuniverse is **not** an emulator and **not** a monorepo. It contains zero Azure service logic (no blobs, queues, or secrets), and every product still runs as a single standalone binary with no Azuniverse process required.

[Status](#status) | [Architecture](#architecture) | [The `az*` family](#the-az-family) | [Crates](#crates) | [Port registry](#port-registry) | [Roadmap](#roadmap) | [Project docs](#project-docs)

## Status

**Early build-out (`v0.1.0` in progress).** Repository conventions, architecture decisions, and cross-platform CI are in place. The Cargo workspace exists with its first crate, [`azuniverse-clock`](crates/azuniverse-clock) ([ADR-0003](docs/adr.d/0003-workspace-and-clock-crate.md)), which no product consumes yet. The remaining platform crates are still being extracted from [Azuifer](https://github.com/monk-eee/azuifer) one crate at a time. No binaries or crates.io releases are published yet.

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

| Crate | Responsibility | Source |
| --- | --- | --- |
| `azuniverse-clock` | `Clock` trait, `SystemClock`, `TestClock` (`set`, `advance`, `freeze`, `resume`) | Extract from Azuifer |
| `azuniverse-store` | SQLite WAL plumbing, migrations, lock file, writer actor + read pool | Extract from Azuifer, then upgrade |
| `azuniverse-runtime` | CLI skeleton (`serve`, `status`, `doctor`, `reset`, `conformance export`), admin HTTP server, graceful shutdown | Extract from Azuifer |
| `azuniverse-trace` | `x-ms-request-id`, `x-ms-client-request-id`, `traceparent`, credential redaction, bounded request log | Extract from Azuifer, extend |
| `azuniverse-faults` | Deterministic per-route fault injection (`429`/`500`/`503`, `Retry-After`, latency, reset) | Extract from Azuifer |
| `azuniverse-seed` | Generic TOML seed loader with product-owned schema and idempotent apply | Extract from Azuifer |
| `azuniverse-tls` | Local CA under data dir, leaf certs with SANs, PEM/PFX export, `--tls-generate` | New (for Azcipher) |
| `azuniverse-identity` | Bearer challenge middleware (`off`/`basic`/`jwks`), local token issuer, JWKS, managed-identity endpoint | New (for Azcipher) |
| `azuniverse-events` | Event Grid + CloudEvents 1.0 envelopes, outbound publisher, retry/backoff, dead-letter | New (for Event Grid) |
| `azuniverse-discovery` | Local service registry (`endpoints`, ports, connection strings) + `azuniverse env` | New |
| `azuniverse-testkit` | Shared cassette format, pre-disk sanitisers, structural matchers, SDK & fuzz helpers | Extract from Azuifer, extend |
| `azuniverse-bench` | Startup, RSS, and 1/8/32-client p50/p99 load harness (including Azurite comparison) | New |
| `azuniverse-ui` | Feature-gated embedded web UI served under `/ui` on loopback admin port | New |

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

Current repository checks use Python 3.10+ (stdlib only):

```sh
uv run scripts/audit-docs.py
uv run scripts/audit-file-size.py
uv run scripts/test_audits.py
```

See [Contributing](CONTRIBUTING.md#validation) for virtualenv and `pre-commit` instructions, and [AGENTS.md](AGENTS.md#tests-and-completion) for the Cargo workspace merge gates.

## Project docs

| Start here | What you'll find |
| --- | --- |
| [Platform specification](docs/specs/azuniverse.md) | Full `v0.1.0`–`v0.4.0` design, crates, identity, storage concurrency, and extraction plan |
| [Onboarding](ONBOARDING.md) | How the family fits together and where to start |
| [Architecture decision records](docs/adr.d/README.md) | Design choices, alternatives, and verification criteria |
| [Contributing](CONTRIBUTING.md) | Validation commands, DCO sign-off, and extraction PR rules |
| [Convention adoption](docs/conventions.md) | How Azuniverse adopts and adapts Azuifer's repo conventions |
| [Releases](docs/releases.md) | Planned crate publishing, native archives, SBOM/provenance, GHCR, and Homebrew |
| [Changelog](CHANGELOG.md) | Release history and unreleased changes |
| [Code of conduct](CODE_OF_CONDUCT.md) | Community standards and private reporting |
| [Security policy](SECURITY.md) | How to report a security issue privately |
| [Agent instructions](AGENTS.md) | Rust, safety, and multi-agent engineering rules |

Azuniverse is a personal open-source project and is not affiliated with, endorsed by, or supported by Microsoft. "Azure" and service names are used only to describe compatibility. Licensed under either the [MIT License](LICENSE-MIT) or the [Apache License 2.0](LICENSE-APACHE), at your option.
