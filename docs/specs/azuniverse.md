# Azuniverse platform specification: v0.1.0-v0.4.0

- **Repository:** `monk-eee/azuniverse`
- **License:** `MIT OR Apache-2.0`
- **Status:** Draft v1, transcribed from the supplied platform proposal.
  This replaces the earlier Cosmos DB emulator direction; Cosmos is parked.
- **Implementation status:** repository foundation only. Everything below
  describing crates, endpoints, host commands or releases is a target unless
  separately backed by code and reviewed evidence.

> Personal open-source project. Not affiliated with, endorsed by, or supported
> by Microsoft. "Azure" and service names describe compatibility only.

The goal is a shared Rust core so each `az*` product implements only its Azure
service while sharing CLI, administration, time, identity and recordings.
This document preserves the supplied proposal, with the current source-size
policy reconciled in [the adoption record](../conventions.md).

## 1. Why this exists

Azuifer has working clock, SQLite plumbing, admin/metrics, CLI, seeding,
fault injection and recordings. Azcipher needs related infrastructure plus
TLS and identity. Extract proven implementations rather than fork them.

Azuniverse is a set of `azuniverse-*` library crates, an optional host for
shared services, and reusable CI/governance. It is not an emulator, mandatory
runtime or product monorepo. No blobs, secrets, queues or other Azure service
semantics belong in platform code.

## 2. Repository layout and design rules

| Repository | Responsibility | Intended dependency |
| --- | --- | --- |
| `monk-eee/azuniverse` | Platform crates, optional host, UI, reusable CI | No family product |
| `monk-eee/azuifer` | Storage: Blob, DFS, Files, Queue, Table | Exact platform pins |
| `monk-eee/azcipher` | Key Vault: Secrets, Keys, Certificates | Exact platform pins |
| Future Event Grid product, name undecided | Event delivery for Blob events | Exact platform pins |

Non-negotiable rules:

1. No service logic in the core. A platform type must not encode a product operation.
2. Extract working product behavior, not speculative generic frameworks.
   Generic helpers follow the rule of three; explicitly shared clock, runtime
   and identity contracts can be designed up front.
3. Products pin exact versions, such as `=0.2.3`, or a specific Git tag before
   crates.io publication. Every upgrade is a deliberate product PR.
4. Cross-product calls use real Azure HTTP protocols and Bearer tokens,
   never shared memory or private APIs. Integration is opt-in.
5. Same flags, same meaning: `--in-memory`, `--location`, `--bind`,
   `--test-clock`, `--fault-injection` and `--seed`.
6. Bind to `127.0.0.1` by default; broader binding requires explicit configuration.

## 3. Planned crates

These are responsibilities, not a requirement to create empty packages now.

| Crate | Responsibility | Origin |
| --- | --- | --- |
| `azuniverse-clock` | `Clock`, `SystemClock`, set/advance/freeze/resume `TestClock`; injectable time | Extract Azuifer's clock implementation; verify current paths at extraction |
| `azuniverse-store` | SQLite WAL, migrations, lock file, disk/memory and later writer/read pool | Extract, then improve separately |
| `azuniverse-runtime` | CLI skeleton, admin HTTP, graceful shutdown, structured logs | Extract |
| `azuniverse-trace` | Request/client IDs, `traceparent`, bounded request log | Extract and extend |
| `azuniverse-faults` | Deterministic scoped fault rules and seeded RNG | Extract |
| `azuniverse-seed` | Generic TOML loading, product-owned schema, idempotent application | Extract |
| `azuniverse-tls` | Persisted local CA, SAN leaf certificates, PEM/PFX export and TLS flags | New, driven by Azcipher |
| `azuniverse-identity` | Bearer challenge/validation, issuer, JWKS and managed identity | New, driven by Azcipher |
| `azuniverse-events` | Event Grid/CloudEvents envelopes, outbound publisher, retry, dead-letter | New, driven by event product |
| `azuniverse-discovery` | Product names, endpoints, ports and connection-string registry | New |
| `azuniverse-testkit` | Sanitized cassettes, structural matching, SDK and property/fuzz helpers | Extract and extend |
| `azuniverse-bench` | Startup, RSS, p50/p99, 1/8/32-client load and endpoint comparison | New |
| `azuniverse-ui` | Embedded feature-gated UI and public admin API routes | New |

Forbid unsafe code in every crate; deny unwrap/expect outside tests.
The source-size watch band is 1,000-1,999 lines; 2,000 or more is a hard
failure. Report growth and decompose by responsibility, not arbitrary line
counts. These thresholds supersede the supplied draft's older 800/1,500 rule.

The target runtime commands are `serve`, `status`, `doctor`, `reset` and
`conformance export`. Admin routes include `/healthz`, `/readyz`, `/status`
and `/metrics`. TLS options include `--tls-generate`, `--tls-cert`,
`--tls-key` and `--tls-pfx`. Their final contracts require bounded designs.

## 4. Storage concurrency

The proposal identifies Azuifer's single `Mutex<Connection>` as a bottleneck;
reconfirm that baseline against the source revision used for extraction.

- One writer task owns a write connection. Closures arrive over a bounded
  channel and execute in order, preserving explicit single-writer atomicity.
- N read-only reader connections use WAL; default to CPU count with a minimum
  of two. Validate the memory-mode locking and concurrency trade-offs before
  promising the same behavior as an on-disk WAL database.
- A write returns after commit; a subsequent read on any reader sees it.
- The proposed shared-cache in-memory URI is
  `file:azuniverse-<uuid>?mode=memory&cache=shared`, keeping all connections on
  the same database. Named in-memory SQLite does not imply on-disk WAL support.
- Products chunk long operations only where Azure permits. Atomic recursive
  operations stay one transaction and document O(subtree) cost.

Azuifer adopts the writer/read pool in a separate post-extraction PR with
before/after benchmarks. Behavior must not change.

## 5. Identity

Target: official SDK `DefaultAzureCredential` usage needs no changes to
credential construction, with documented environment-only configuration.

### Bearer challenge and validation

Unauthenticated requests receive `401` with a product-supplied service-correct
`WWW-Authenticate` challenge and authorization/resource/scope values.

| Mode | Intended behavior |
| --- | --- |
| `off` | No authentication checks |
| `basic` (default) | Accept well-formed JWTs; extract `oid`, `tid`, `appid`, `roles` |
| `jwks` | Validate signature, issuer, audience, expiry and not-before against configured JWKS |

Basic mode is not production authentication. Never log tokens; show a hash
and permitted claims only, with privacy review of those claims.

### Local issuer

Sign JWTs with a persisted local key. Expose
`/.well-known/openid-configuration` and `/jwks`, and support
`client_credentials` for `ClientSecretCredential` using the local authority.

### Managed identity: spike before commitment

Emulate App Service-style `IDENTITY_ENDPOINT` and `IDENTITY_HEADER`.
`GET {endpoint}?resource=...&api-version=2019-08-01` with `X-IDENTITY-HEADER`
returns `access_token`, `expires_on`, `resource` and `token_type`.

The future `azuniverse env` prints those variables. Spike acceptance requires
.NET, Python, JS, Java and Go `DefaultAzureCredential` token acquisition with
environment variables only. Record additional settings or refusal per SDK;
never patch SDKs to hide a gap. Binding IMDS `169.254.169.254` is out of scope.

Optional RBAC maps product-owned roles to operations using token/seed roles.
It is off by default; the platform supplies evaluation, not product role tables.

## 6. Clock, faults and recordings

`--test-clock <ISO8601>` starts frozen. Planned admin controls:
`POST /clock/set`, `/clock/advance?by=PT1H`, `/clock/freeze` and `/clock/resume`.
A future host coordinates one clock across launched products through their
admin APIs so expiry tests align.

Fault injection is off unless `--fault-injection` is passed. Rules from flags,
seed or admin API describe route, method, percentage, status, Retry-After,
latency and connection reset. Include 429/500/503 scenarios and a reproducible
`--fault-seed`.

Use one cassette format: request, response, timing, API version and SDK
name/version. Sanitize secrets, tokens, account keys, SAS signatures and
certificate private keys **before any disk write**. Match inherently variable
IDs, ETags, timestamps and signatures structurally; RSA-PSS/ECDSA checks
include shape/length and verification with the key, not byte equality.
The future `conformance export` derives product tables from scoped results.

## 7. Optional UI

Serve embedded assets under `/ui` on the admin port; no Node runtime.
Use a Cargo `ui` feature, enabled in release builds. Refuse UI on a
non-loopback admin bind unless `--ui-allow-remote` is explicit.

Initial panels: sanitized live request inspection/filtering, clock controls,
fault rules, coordinated data-directory checkpoints, and discovered services
with connection strings. The UI uses only the public admin API.
Design authorization, sanitization and checkpoint consistency before delivery.

## 8. Optional host

The following are proposed commands, not runnable quick-start instructions:

```text
azuniverse serve
azuniverse up --with azuifer,azcipher --in-memory
azuniverse env --shell bash
azuniverse ca export --format pem
```

`serve` runs shared identity/CA/UI/discovery. `up` supervises separate product
binaries found on PATH; it never embeds their service code. Downloading pinned
releases with `--fetch` remains an open, later option, not default behavior.

## 9. Port registry

Every port is overridable; reserve blocks of ten for future products.

| Product | Ports | Notes |
| --- | --- | --- |
| Azuifer | 10000 Blob, 10001 Queue, 10002 Table, 10003 DFS, 10004 Files, 10005 admin | Preserve existing defaults |
| Azuniverse | 10010 admin/UI, 10011 identity | Planned |
| Azcipher | 10020 vault HTTPS, 10021 admin | Target replaces earlier 8443/8444 draft; not an applied migration |
| Event Grid product | 10030 API/delivery, 10031 admin | Reserved |
| Future products | 10040 onward, blocks of ten | Reserved |

## 10. Versioning, release and publishing

Use SemVer: while `0.x`, a minor bump may break; patches never do.
Declare MSRV in Cargo metadata and test it in CI. Plan release-plz using
conventional commits for changelogs.

Publish required platform crates before their consumers; crates.io packages
cannot depend on unpublished Git-only platform code. Reserve names early
through an intentional publishing plan. Target GitHub native releases with
SBOM/provenance, cargo-binstall metadata, a GHCR host image and
`monk-eee/tap` Homebrew distribution. All license metadata, including OCI
labels, says `MIT OR Apache-2.0`. See [the release plan](../releases.md).

## 11. Shared CI and governance

Target reusable fmt, clippy, tests, cargo-deny/advisory checking, a dedicated
cargo-audit policy where needed, file-size checks, fuzz smoke and nightly scoped
mutation testing. Reuse shared dependency, formatting, lint and contributor
rules without importing machine-local configuration.

The supplied draft requests mutation shard `0/1` instead of Azuifer's `1/1`.
Treat that as a reported defect to verify against the pinned cargo-mutants
version before enabling a campaign, not as a tested fix from this bootstrap.

Every platform PR must ultimately build/test Azuifer and Azcipher against
the proposed platform revision. A failing applicable downstream blocks merge;
an unintegrated consumer is an explicit adoption gap, not a passing test.
Complete PR checklists and merge dependent phases in order.

## 12. Azuifer extraction plan

This is a refactor, not a product feature:

1. Propose an Azuifer adoption ADR with boundaries and rollback.
2. Extract one crate at a time: clock, runtime, trace, faults, seed, testkit,
   store. Release/tag it and switch Azuifer to an exact pin in coordinated PRs.
3. For each extraction, require unchanged wire fixtures, existing data opening
   unchanged, empty help-output diff, identical flags/ports and benchmarks
   within +/-5%.
4. Land writer/read-pool adoption separately with independent benchmark evidence.
5. Preserve Azuifer's CI, release artifacts, image name and install methods.

## 13. Roadmap

| Target | Scope |
| --- | --- |
| v0.1.0 | Extract clock/runtime/trace/faults/seed/testkit; adopt in Azuifer unchanged; reusable CI; verify mutation-shard fix |
| v0.2.0 | Store writer/read pool and measurements; TLS; identity after SDK spike; benchmark harness |
| v0.3.0 | Host serve/up/env/CA commands, discovery, optional UI and shared clock |
| v0.4.0 | Event Grid and CloudEvents envelopes/publisher, retry/dead-letter; opt-in Azuifer Blob events |

The v0.4.0 product integration proposes `BlobCreated`/`BlobDeleted` publishing
through `--events-endpoint`. No service-specific event production belongs
in the shared core.

## 14. Success measures

| Measure | Target, not current result |
| --- | --- |
| Azuifer behavior after extraction | No change: fixtures pass and help diff is empty |
| 32-client store throughput | At least 4x measured single-mutex baseline |
| New product bootstrap | At most one day for CLI/admin/clock/faults/recordings using a template |
| DefaultAzureCredential | Five SDKs with env-only configuration, or explicit documented gaps |
| Product startup | Under 100 ms |

Benchmarks need recorded hardware, build profile, workload and repeated
measurements; a single fast run does not establish a target.

## 15. Risks and open questions

| Risk | Mitigation |
| --- | --- |
| Platform becomes a dumping ground | Service-independent boundary and reviewer checklist |
| Version skew | Exact pins, real downstream checks and eventual README compatibility table |
| Managed-identity SDK refusal | Spike first, document gaps, no SDK patches |
| UI leaks on shared machines | Loopback default, explicit remote opt-in, sanitization |
| Public project approval/scope | Confirm applicable approvals for platform/products before public launch; retain disclaimer |

Open decisions:

1. Should `up` download products or launch installed ones only? Proposed:
   launch only; `--fetch` later.
2. Does a `cargo generate` product template belong in v0.3.0 or later?
3. What is the Event Grid product name?
