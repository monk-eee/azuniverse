# Azuniverse — Platform Specification (`v0.1.0` – `v0.4.0`)

**Repository:** `monk-eee/azuniverse`
**License:** `MIT OR Apache-2.0`
**Status:** Draft v1 (replaces the earlier Cosmos DB emulator spec; Cosmos is parked)
**One-line goal:** The shared Rust core that every `az*` emulator is built on, so that each product only has to implement its own Azure service, and all of them behave the same way: same CLI, same admin port, same test clock, same identity, same recordings.

> Personal open-source project. Not affiliated with, endorsed by, or supported by Microsoft. "Azure" and service names are used only to describe compatibility.

---

## 1. Why this exists

Azuifer (Storage) already contains roughly a platform's worth of non-storage code: clock, SQLite plumbing, admin/metrics server, CLI conventions, seeding, fault injection, and a recording harness. Azcipher (Key Vault) needs all of it plus TLS and identity. Copying it twice creates two diverging codebases; extracting it once creates a platform.

### What Azuniverse is

1. **A set of library crates** (`azuniverse-*`) that products depend on.
2. **An optional host binary** (`azuniverse`) that runs the shared services (identity endpoint, local CA, UI, discovery) and can launch products together.
3. **Shared CI and governance** (reusable workflows, lint/deny configs, file-size gates).

### What Azuniverse is not

- **Not an emulator.** It contains **no Azure service logic** (no blobs, secrets, or queues).
- **Not a requirement.** Every product must still run alone as a single binary with zero Azuniverse processes running.
- **Not a monorepo.** Products live in their own repos and pin Azuniverse versions.

---

## 2. Repository layout

| Repo | Contents | Depends on |
| --- | --- | --- |
| `monk-eee/azuniverse` | Platform crates, `azuniverse` host binary, UI, reusable CI | Nothing in the family |
| `monk-eee/azuifer` | Storage emulator (Blob, DFS, Files, Queue, Table) | `azuniverse-*` (pinned) |
| `monk-eee/azcipher` | Key Vault emulator (Secrets, Keys, Certificates) | `azuniverse-*` (pinned) |
| `monk-eee/azbus` | Service Bus emulator (AMQP 1.0, queues, topics/subscriptions, AtomPub) | `azuniverse-*` (pinned) |
| `monk-eee/azguard` | Microsoft Entra ID emulator (OIDC discovery, OAuth 2.0, RS256 JWKS, managed identity) | `azuniverse-*` (pinned) |
| `monk-eee/azcrate` | Azure Container Registry / OCI Distribution v2 emulator (images, charts, OCI artifacts, ACR OAuth2) | `azuniverse-*` (pinned) |
| *(future)* Event Grid product, name TBD | Event delivery for Blob events | `azuniverse-*` (pinned) |

### Design rules (non-negotiable)

1. **No service logic in the core.** If a type mentions a blob, secret, or queue, it does not belong here.
2. **Extract, don't invent.** Code moves into Azuniverse only after it exists and works in a product. Generic helpers follow the rule of three; the platform contracts in §3 (clock, runtime, identity) are designed up front because every product needs them.
3. **Products pin exact crates.io versions.** The [family table](../../README.md#the-az-family) lists each product's pins. Upgrading Azuniverse is a deliberate PR in each product, never automatic.
4. **Cross-product calls use the real Azure protocols.** Azuifer talks to Azcipher the way Azure Storage talks to Key Vault (HTTP + Bearer token), never through shared memory or private APIs. Every integration is opt-in.
5. **Same flags, same meaning, everywhere.** `--in-memory`, `--location`, `--bind`, `--test-clock`, `--fault-injection`, `--seed` behave identically in every product.
6. **Localhost-safe by default.** Everything binds to `127.0.0.1` unless the user explicitly says otherwise.

### Admin listener and authentication

[ADR-0018](../adr.d/0018-give-the-admin-listener-its-own-address.md) keeps the
admin listener on `127.0.0.1` when data uses a non-loopback `--bind`, unless the
operator selects `--admin-bind same` (or the matching `<PRODUCT>_ADMIN_BIND`
variable). It follows an IPv4 or IPv6 loopback data bind. Features needing an
explicit decision must reject the ambiguous configuration.

[ADR-0031](../adr.d/0031-authenticate-the-admin-api.md) proposes per-instance
bearer authentication in 0.4.0 on top of the Host and Origin policy.
`/healthz` and `/readyz` stay open; `/status`, metrics and extension routes
require the token. Use `--admin-token-file`, `<PRODUCT>_ADMIN_TOKEN_FILE` or
`<PRODUCT>_ADMIN_TOKEN`. Without an override, the runtime creates a private
`admin-token` file. Neither discovery snapshots nor environment exports carry
the admin token.

---

## 3. Crates

| Crate | Responsibility | Source |
| --- | --- | --- |
| `azuniverse-clock` | `Clock` trait, `SystemClock`, `TestClock` (set, advance, freeze, resume), injectable everywhere time is read | Extract from Azuifer (`src/clock.rs`) |
| `azuniverse-store` | SQLite plumbing: WAL setup, migrations, lock file, `:memory:` vs disk, **writer actor + read pool** (see §4) | Extract from Azuifer, then improve |
| `azuniverse-runtime` | CLI skeleton (`serve`, `status`, `doctor`, `reset`, `conformance export`), admin HTTP server (`/healthz`, `/readyz`, `/status`, `/metrics`), graceful shutdown, structured logging | Extract from Azuifer |
| `azuniverse-trace` | `x-ms-request-id`, `x-ms-client-request-id`, `traceparent` handling, credential redaction, bounded in-memory request log that feeds the UI | Extract from Azuifer, extend |
| `azuniverse-faults` | Fault injection rules: status codes (`429`, `500`, `503`), `Retry-After`, latency, connection reset; per-route, per-percentage, seeded for determinism | Extract from Azuifer |
| `azuniverse-seed` | Generic TOML seed loader (product supplies the schema), idempotent apply, `--seed` flag wiring, and a reported import of data from outside the machine (see §6) | Extract from Azuifer, extend |
| `azuniverse-tls` | Local CA (persisted under the data dir), leaf issuance with SANs, trust-store export (`PEM`, `PFX`), `--tls-generate`, `--tls-cert/--tls-key`, `--tls-pfx` | New (needed by Azcipher) |
| `azuniverse-identity` | Bearer challenge middleware, token validation modes (`off`, `basic`, `jwks`), local token issuer, JWKS document, managed-identity endpoint (see §5) | New (needed by Azcipher) |
| `azuniverse-events` | Event envelope types (Event Grid schema + CloudEvents 1.0), outbound publisher trait, retry/backoff, dead-letter to disk | New (needed by Event Grid product) |
| `azuniverse-discovery` | Service registry: each running product announces name, endpoints, ports, and connection strings to the admin API; `azuniverse env` prints them | New |
| `azuniverse-testkit` | Recording format (cassettes), sanitisers (secrets, tokens, account keys), structural matchers for nondeterministic fields, SDK test helpers, property/fuzz harness helpers | Extract from Azuifer, extend |
| `azuniverse-bench` | Shared load harness: startup time, RSS, p50/p99 latency at 1/8/32 parallel clients, comparison runner against another endpoint (e.g. Azurite) | New |
| `azuniverse-ui` | Embedded web UI assets + admin API routes (feature-gated, see §7) | New |

Each crate follows the repository safety and structure rules: `#![forbid(unsafe_code)]`, `clippy::unwrap_used` and `clippy::expect_used` denied outside tests, and source files kept under the `1,000–1,999`-line watch band (`2,000`-line hard ceiling; split by responsibility rather than chasing line counts).

---

## 4. Storage concurrency (fixing the known bottleneck)

Azuifer currently serialises every request through a single `Mutex<Connection>`. The platform store fixes this once, for everyone.

### Model

- **One writer task** owns the only write connection. Write operations are sent to it as closures over a bounded channel and executed in order. This keeps SQLite's single-writer rule explicit and gives products the same atomicity they have today.
- **N reader connections** (default `num_cpus`, min 2) in WAL mode serve read-only operations concurrently.
- **Read-your-writes:** a write returns only after commit, so a subsequent read on any reader sees it.
- **`:memory:` mode** uses a shared-cache named in-memory database (`file:azuniverse-<uuid>?mode=memory&cache=shared`) so readers and the writer see the same data.
- **Versioned entries:** products that opt in get a store-wide, never-reused version per entry (an ETag) and If-Match/If-None-Match writes that change nothing when they fail, checked in the same write transaction ([ADR-0025](../adr.d/0025-store-entry-versions-and-conditional-writes.md)).
- **Long operations** (DFS recursive rename/delete) are chunked by the product where Azure semantics allow; where Azure requires atomicity they stay a single write transaction and are documented as `O(subtree)`.

### Adoption rule

Azuifer adopts the new store in a **separate PR after extraction**, with before/after numbers from `azuniverse-bench`. Behaviour must not change; only throughput.

---

## 5. Identity

Goal: official Azure SDKs using `DefaultAzureCredential` work against the emulators **without code changes to how credentials are created**.

### 5.1 Bearer challenge middleware

- Unauthenticated request → `401` with the service-correct `WWW-Authenticate` header (product supplies `authorization` and `resource`/`scope` values).
- Validation modes:
  - `off`: no auth checks (fast local dev).
  - `basic` (default): any well-formed JWT accepted; claims (`oid`, `tid`, `appid`, `roles`) extracted for logging and optional RBAC.
  - `jwks`: signature, `iss`, `aud`, `exp`, `nbf` validated against a JWKS URI (the local issuer by default).
- Tokens are **never logged**; the request log shows a hash and the claims only.

### 5.2 Local token issuer

- Signs JWTs with a persisted local key; exposes `/.well-known/openid-configuration` and `/jwks`.
- Supports `client_credentials` for `ClientSecretCredential` pointed at the local authority.

### 5.3 Managed-identity endpoint (spike first)

- Emulate the **App Service-style** managed-identity contract: `IDENTITY_ENDPOINT` + `IDENTITY_HEADER` environment variables; `GET {endpoint}?resource=...&api-version=2019-08-01` with header `X-IDENTITY-HEADER` returns `access_token`, `expires_on`, `resource`, `token_type`.
- `azuniverse env` prints the two variables so a developer can `export` them and have `DefaultAzureCredential` pick up the local identity.
- **Spike acceptance:** .NET, Python, JS, Java, and Go `DefaultAzureCredential` acquire a token from the local endpoint with only environment variables set. Record which SDKs need extra settings. If any SDK refuses, document it rather than patching around it.
- The IMDS address (`169.254.169.254`) is out of scope: binding it needs admin rights and network changes.

### 5.4 Optional RBAC helper

A minimal role model products may opt into: role names mapped to allowed operations, roles taken from the token `roles` claim or the seed file. Default is off. Products own their role tables; Azuniverse only provides the evaluation helper.

---

## 6. Test clock, faults, recordings

### Test clock

- `--test-clock <ISO8601>` starts frozen at that instant.
- Admin API: `GET /clock`, `POST /clock/set?at=`, `POST /clock/advance?by=PT1H`,
  `POST /clock/freeze`, `POST /clock/resume`. The exact answers are in
  [ADR-0020](../adr.d/0020-share-one-set-of-test-clock-routes.md). Products use
  `TestClockRoutes` from `azuniverse-runtime`.
- The host forwards clock changes to registered product admin endpoints only.
  Running products side by side or launching them with `up` does not itself
  synchronize their clocks.

### Fault injection

- Off unless `--fault-injection` is passed.
- Rules via flag, seed file, or admin API: `{ route, method, percent, status, retry_after, latency_ms, reset }`.
- Seeded RNG (`--fault-seed`) so CI failures are reproducible.

### Recordings (`azuniverse-testkit`)

- One cassette format for every product (request, response, timing, api-version, SDK name/version).
- **Sanitisers run before anything is written to disk:** secret values, tokens, account keys, SAS signatures, certificate private keys.
- **Structural matchers** for fields that legitimately differ run-to-run: request IDs, ETags, timestamps, RSA-PSS/ECDSA signatures (verified by length and by verifying with the key, not byte equality).
- `conformance export` builds the per-product conformance table from cassette results.

### Operation IDs and coverage ledgers

[ADR-0024](../adr.d/0024-name-operations-and-generate-coverage-ledgers.md)
replaces hand-written "N of M operations" figures with ledgers built from code
and tests. The platform only names operations and guarantees the refusal
status; each product keeps its own error body, operation list and claims.

To adopt it, a product:

1. Declares one `azuniverse_runtime::OperationId` per operation its routes
   answer, using the REST specification's `operationId`, and calls
   `check_operation_ids` on that table from a test.
2. Refuses a recognized but unimplemented operation with
   `Unsupported::operation(id).respond(&envelope)`, where `envelope` renders
   the product's Azure error body. With `axum`, it calls
   `UnmatchedFallback::new(service, envelope).apply(router)` after adding its
   last route; other servers call `UnmatchedFallback::answer`. The default
   status is 501; `with_status` picks another 4xx or 5xx code.
3. Pins each service's operations in a JSON file (`service`, optional `spec`
   with `source`, `revision` and `api_version`, and `operations` with `id` and
   optional `method` and `path`).
4. Writes `// covers: <service> <operation>` directly above the attributes of
   each HTTP test that sends the operation. The marked test must not be
   skipped by `#[ignore]` or `#[cfg_attr(…, ignore)]`.
5. Adds one test that builds the ledger with
   `azuniverse_testkit::Ledger::build`, passing the pinned list, its
   `OperationId` table as `(id.service(), id.operation())` pairs and
   `scan_marker_dir("tests")`, then calls `Ledger::sync` with
   `LedgerSync::Update` and asserts that no file was stale. A change that
   leaves the ledger behind fails that test once, in CI and locally, and the
   rewritten ledger goes into the same pull request.
6. Replaces hand-written totals in its compatibility pages with a link to the
   generated ledger. Scoped `exact`/`compatible` conformance stays in the
   existing conformance manifests: a `covered` row means a marked test exists,
   not that the behaviour matches Azure.

### Seed import (`azuniverse-seed`)

Data exported from Azure carries real tenant IDs, public-cloud URLs and
sometimes secrets. [ADR-0029](../adr.d/0029-import-report-and-id-map.md)
decides how a product imports it:

- The product declares, by field path, which fields it models, which hold
  secrets and which hold foreign GUIDs. The platform knows paths, not meanings.
- Undeclared fields are dropped, secret values refused, and public-cloud URLs
  rewritten to loopback origins the product maps from the one
  `PUBLIC_CLOUD_HOSTS` table in `azuniverse-discovery`, which the test kit's
  sanitizer also reads. The table covers the public cloud, Azure Government,
  Azure operated by 21Vianet and Azure Germany. A URL with no mapping is
  refused, and so is a string that names a cloud host outside an `http` or
  `https` URL, such as an `sb://` endpoint or an `EndpointSuffix`, including
  percent-encoded host names.
- A string with a credential parameter, such as `sig`, `code`,
  `access_token` or `AccountKey`, or one the product declares, in a URL query
  or fragment or a connection string, is refused, even percent-encoded. The
  names come from `CREDENTIAL_NAMES` in `azuniverse-discovery`, the list the
  test kit's sanitizer also redacts.
- Each foreign GUID maps to the same local GUID on every import, through a
  bounded ID map saved privately to the user, also where the GUID sits inside
  a longer string such as a resource ID or an authority URL. Local GUIDs
  cannot alias another declared source GUID. A GUID inside a
  string that no declared field makes known is reported or refused, as the
  product declares.
- `azuniverse id-map list|purge <source>|purge --all` and the admin routes
  `GET`/`DELETE /id-map` and `DELETE /id-map/{source}` list and purge
  the map, with text or JSON output. Every change holds a file lock beside the
  map, so the CLI, the host and a product never lose each other's changes.
- An import report, returned with the seed, lists every dropped, rewritten,
  refused and unmapped field without secret values, parameter values or
  source GUIDs.

---

## 7. UI (optional)

- Served on the admin port under `/ui`, assets embedded in the binary (no Node runtime at run time).
- **Feature-gated** (`--features ui`, on in release builds) and **localhost-only**: refuses to serve if the admin port is bound to a non-loopback address unless `--ui-allow-remote` is given.
- Host panels:
  1. **Request inspector:** redacted host token-issuer requests, not product traffic.
  2. **Clock:** show, set, advance, freeze.
  3. **Faults:** toggle rules on and off.
  4. **Checkpoints:** save and restore the host test clock and fault rules, not product data.
  5. **Services:** discovery view with endpoints and copy-able connection strings.
- The static UI calls the authenticated admin API with a token held in page
  memory; anything the UI can do, an authenticated script can do.

---

## 8. Host binary: `azuniverse`

```sh
# Run the shared services only (identity, CA, UI, discovery)
azuniverse serve

# Launch Azbus from PATH and let it register with the host
azuniverse up --with azbus --in-memory

# Print environment for discovered services and enabled host features
azuniverse env --shell bash

# Export the local CA for trust stores
azuniverse ca export --format pem > azuniverse-ca.pem
```

`azuniverse up` finds compatible product binaries on `PATH` and supervises
them. It doesn't download or embed them. Azuifer, Azcipher, Azbus, Azguard,
Azcrate and Azforge support opt-in discovery through `AZUNIVERSE_ADMIN_URL`
and shutdown on stdin EOF. The host's local issuer is separate from the Azguard Entra ID
emulator.

A product that needs more than the common options has a launch entry in
`azuniverse-discovery`: the options that take a PEM certificate and key, the
names that certificate covers, and the settings the user passes with
`--product-setting PRODUCT.KEY=VALUE`. `up` applies every entry the same way.
It issues a 7-day leaf from the host's local CA, written with its key under
`product-tls.d/` in the host's data folder, and skips a product that lacks a
required setting. `--tls-name PRODUCT=NAME` adds a loopback or `.localhost`
name. The CA key never leaves the host's folder, and the Workbench, which
trusts only that CA, reaches the product over HTTPS. An entry can also name
the options that make the product validate tokens against a JWKS; `up` passes
the host's JWKS URL and issuer there. When a product `up` started answers a
loopback explorer request with a standard `Bearer` challenge and the caller
sent no token, the explorer retries once with a host token for the challenged
audience, which it never logs or returns
([ADR-0033](../adr.d/0033-issue-product-certificates-from-the-host-ca.md)).

---

## 9. Port registry

Use the [port registry](../../README.md#port-registry) when assigning new defaults.

---

## 10. Versioning, release and publishing

- SemVer. While `0.x`, a minor bump may break; patch never does.
- MSRV declared in `Cargo.toml` and tested in CI.
- Releases follow the [release plan](../releases.md). Adopting `release-plz` (changelog from conventional commits, not PR titles) is still ahead.
- **crates.io:** crates.io forbids git dependencies, so every `azuniverse-*` crate a product uses must be published before that product can publish. Reserve the crate names early.
- Binaries: GitHub Releases (all platforms + SBOM + provenance), `cargo-binstall` metadata, GHCR image for the host binary, Homebrew tap (`monk-eee/tap`).
- Licence metadata must say `MIT OR Apache-2.0` everywhere, including container labels. See [the release plan](../releases.md).

---

## 11. Shared CI and governance

- Reusable GitHub workflow (`rust.yml`): fmt, clippy, test and `cargo-deny`, which also checks RustSec advisories. The repository checks add the file-size gate; the nightly quality workflow runs Bolero fuzzing and scoped mutation testing.
- The [nightly quality workflow](../../.github/workflows/quality.yml) uses the zero-indexed `--shard 0/1` default.
- Shared `deny.toml`, `rustfmt.toml`, and `AGENTS.md` conventions across the family.
- Downstream build and test evidence is required for downstream compatibility
  claims. The [Azuniverse CI checks](../../README.md#ci-and-release-pipelines)
  do not run the full emulator stack on every PR.
- PR checklists must be complete before merge; phases merge in order.

---

## 12. Azuifer extraction plan

Azuifer's users must see **no change**. The extraction is a refactor, not a feature.

1. **ADR** in Azuifer: "Adopt Azuniverse platform crates" (scope, rules in §2, rollback plan).
2. **Extraction PRs**, one crate at a time (`clock` → `runtime` → `trace` → `faults` → `seed` → `testkit` → `store`). Each PR:
   - moves code into Azuniverse, tags a release, and switches Azuifer to the pinned version;
   - must show: all wire fixtures pass unchanged, existing on-disk data opens unchanged, `--help` output diff is empty, port and flag behaviour identical, benchmark within ±5%.
3. **Store upgrade PR** (writer actor + read pool) lands separately with benchmark evidence.
4. CI, release artefacts, image name, and install methods for Azuifer stay exactly as they are.

---

## 13. Roadmap

### `v0.1.0` — Extracted core

- `clock`, `runtime`, `trace`, `faults`, `seed`, `testkit` extracted from Azuifer.
- Azuifer on Azuniverse with zero behaviour change (evidence per §12).
- Reusable CI workflows; mutation shard fix.

### `v0.2.0` — Store, TLS and identity (unblocks Azcipher)

- `store` with writer actor + read pool; Azuifer benchmark before/after published.
- `tls` local CA and `--tls-generate`.
- `identity`: challenge middleware, `off`/`basic`/`jwks`, local issuer, managed-identity endpoint (after spike passes).
- `bench` harness, including Azurite vs Azuifer comparison.

### `v0.3.0` — Host binary and UI

- `azuniverse serve`, `up`, `env`, `ca export`.
- `discovery` and the v1 UI panels.
- Shared clock across products launched by `up`.

### `v0.4.0` — Events

- `events` crate (Event Grid schema + CloudEvents), publisher trait, retry, and dead-letter.
- Azuifer opt-in `BlobCreated`/`BlobDeleted` publishing (`--events-endpoint`), feeding the Event Grid product.

---

## 14. Success measures

| Measure | Target |
| --- | --- |
| Azuifer behaviour change after extraction | None (all fixtures green, empty help diff) |
| Azuifer throughput at 32 parallel clients after store upgrade | ≥ 4× the single-mutex baseline |
| New product bootstrap (CLI, admin, clock, faults, recordings working) | ≤ 1 day using a template repo |
| `DefaultAzureCredential` against local identity | Works in 5 SDKs with env vars only (or gaps documented) |
| Startup time per product | < 100 ms |

---

## 15. Risks and open questions

| Risk | Mitigation |
| --- | --- |
| Platform becomes a dumping ground | §2 rules; reviewer checklist item "does this mention a service?" |
| Version skew between products | Exact pins; downstream CI check; compatibility table in README |
| Managed-identity emulation does not satisfy every SDK | Spike first; document per-SDK gaps; never patch SDKs |
| UI exposes data on a shared machine | Loopback-only default; no secrets shown unsanitised |
| Employment / outside-activities position | Confirm the personal-project approval covers the platform and each new product **before** public launch; keep the disclaimer in every README |

**Open questions**

1. Should `azuniverse up` learn to download and verify pinned product releases? Today it only launches installed binaries.
2. Template repo (`cargo generate`) for new products: `v0.3` or later?
3. Event Grid product name.
