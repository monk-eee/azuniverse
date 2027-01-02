# Azuniverse

<p align="center">
  <img src="assets/azuniverse_logo.jpg" alt="Azuniverse logo" width="360">
</p>

[![CI](https://github.com/monk-eee/azuniverse/actions/workflows/ci.yml/badge.svg?branch=main&event=push)](https://github.com/monk-eee/azuniverse/actions/workflows/ci.yml)
[![Release](https://github.com/monk-eee/azuniverse/actions/workflows/release.yml/badge.svg?event=push)](https://github.com/monk-eee/azuniverse/actions/workflows/release.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue)](LICENSE-MIT)

**The shared Rust platform behind the `az*` local Azure emulator family.** Its libraries provide common CLI and admin server building blocks, a test clock, fault injection, local identity, a TLS CA, and a recording harness so each product can focus on its own Azure service.

Azuniverse is **not** an emulator and **not** a monorepo. It contains no Azure service logic (no blobs, queues, or secrets). Products are designed to run as standalone binaries; they don't require an Azuniverse process.

[Standalone usage](#standalone-host-usage) | [Run the local stack](docs/local-stack.md) | [Workbench UI](#workbench-ui) | [Interoperability](#interoperability) | [Subservices](#the-az-family) | [CI (GitHub & ADO)](#use-the-az-stack-in-ci-github-actions--azure-devops) | [Crates](#crates) | [Port registry](#port-registry) | [Project docs](#project-docs)

## Standalone host usage

Install the optional `azuniverse` host binary (no orchestrator is required to run any individual emulator):

```sh
# Homebrew (macOS & Linux)
brew install monk-eee/tap/azuniverse

# Or crates.io
cargo install azuniverse --locked

# Start the host + embedded Workbench UI at http://127.0.0.1:10010/ui
azuniverse serve --in-memory
```

**Upgrading with Homebrew?** Stop the host, run `brew update` and
`brew upgrade monk-eee/tap/azuniverse`, then compare `azuniverse --version`
with the [latest release](https://github.com/monk-eee/azuniverse/releases/latest)
before restarting. If the tap is behind, use the release archive to get the
latest admin request checks. For containers or remote access, see the
[admin host settings](docs/local-stack.md#connecting-to-the-host-admin-api).

Export shell environment variables for registered services or export the host's local dev CA:

```sh
eval "$(azuniverse env --shell bash)"
# The CA lives in the data directory, so start the host with --location ./data first
azuniverse --location ./data ca export --format pem --output ./azuniverse-ca.pem
```

For an authenticated host, the Workbench prompts for the token named at
startup. With `--in-memory`, give `azuniverse env` the reported
`--admin-token-file` path; with persistent state, use the same `--location`
as `serve`. Readiness probes still need no token.

To check that the host answers, probe its health endpoints. The [docs replay](CONTRIBUTING.md#docs-replay)
runs this block against the workspace build:

<!-- replay -->
```console
$ azuniverse --version
azuniverse [version]
$ azuniverse serve --in-memory &
admin: http://127.0.0.1:10010
admin token file: <run>/[..]
identity: http://127.0.0.1:10011
ready
$ curl -fsS http://127.0.0.1:10010/readyz
ready
$ curl -fsS http://127.0.0.1:10010/healthz
ok
```

`[version]` stands for the version you installed.

To run several emulators together, see the [local stack guide](docs/local-stack.md).
For separate product containers see [Workbench in a container](docs/workbench-container.md).
Publish the browser port **only on `127.0.0.1`**.

## Status

The [workspace packages](#crates) are the `azuniverse-*` platform libraries
and the optional [`azuniverse` host binary](crates/azuniverse)
([ADR-0010](docs/adr.d/0010-host-binary.md)).
They use the Microsoft Oxidizer stack verified in Azuifer `v0.4.0`
([ADR-0008](docs/adr.d/0008-adopt-microsoft-oxidizer-platform.md)), the
hardened `0.2.0` platform contracts
([ADR-0011](docs/adr.d/0011-v020-downstream-adoption-contracts.md)), and the
accepted lightweight modern Workbench UI
([ADR-0012](docs/adr.d/0012-modern-lightweight-azuniverse-ui.md)).
Find the native host archives and `azuniverse.rb` on
[GitHub Releases](https://github.com/monk-eee/azuniverse/releases/latest)
and the published packages on [crates.io](https://crates.io/users/monk-eee).
The five-SDK `DefaultAzureCredential` managed-identity spike passes across
.NET, Python, JavaScript, Java, and Go with environment variables only
([ADR-0007](docs/adr.d/0007-identity-crate.md#verification-criteria),
[spike harness](tests/managed-identity-spike/README.md)). See
[the emulator family](#the-az-family) for each subservice and current
downstream pins, and the [local stack guide](docs/local-stack.md) to run the
products together. The [end-to-end example](examples/local-stack/README.md)
works in two modes: **light mode** (Storage, Key Vault, Service Bus — ideal for
CI) or **Azguard mode** (adds Entra ID RS256 tokens and RBAC across all three).

## Workbench UI

The optional `azuniverse` host binary embeds a fast, zero-build web workbench
at `http://127.0.0.1:10010/ui` ([ADR-0012](docs/adr.d/0012-modern-lightweight-azuniverse-ui.md)).

To open `/ui` by another name, such as `workbench.test` pointing to `127.0.0.1`,
start the host with both flags:

```sh
azuniverse serve --allow-admin-host workbench.test --ui-allow-remote
```

`--allow-admin-host` trusts that name for the entire admin API, including
writes. A product may need API access without anyone opening the Workbench,
so the pages require a separate opt-in: `--ui-allow-remote`. Neither flag
changes the bind address, replaces the admin token, or sets up DNS.

<p align="center">
  <img src="assets/ui_workbench.png" alt="Azuniverse Workbench UI showing Fleet Overview, live health probes, persistent TestClock bar, Command Palette, and product navigation" width="960">
</p>

- **No frontend build step:** The host embeds vanilla ES modules and a `60×60` PNG logo for a 30-pixel display slot. [Workbench checks](crates/azuniverse-ui/README.md#workbench-checks) report asset growth and measure time to the first usable screen in Chromium.
- **Control plane in one view:** Fleet health overview with live `/readyz`/`/status` probes and one-line launch commands for stopped emulators, persistent top-bar `TestClock` (`-1h`, `+5m`, `+1h`, `+1d`, Freeze/Resume, Set), `Ctrl/Cmd+K` command palette, dark/light themes, Fault Studio (`RuleSpec` presets + builder), Checkpoints (snapshot/restore), and a merged redacted Unified Trace Stream.
- **Built-in protocol explorers:** Browse **Storage** (`azuifer`: blobs/queues/tables), **Key Vault** (`azcipher`: masked click-to-reveal secrets, keys, certs), **Service Bus** (`azbus`: queues, topics, subscriptions, send/peek/DLQ requeue), **Entra ID** (`azguard`: OIDC/JWKS, RS256 token mint, in-memory JWT decoder, key rotation, CAE revocation), and **Container Registry** (`azcrate`: OCI v2 catalog, tags, manifests, layers) through the host's loopback-only `/ui/api/explore/{service}/{*path}` proxy.
- **[Git Explorer](crates/azuniverse-ui/README.md#git-explorer):** Azforge runs sample GitHub and Azure Repos repositories on your machine. With Git and `azforge` on your `PATH`, run `azuniverse up --with azforge --in-memory` and [open Git Explorer](http://127.0.0.1:10010/ui/#azforge) to see what changed in a commit.
- **Security by construction:** Strict CSP (`default-src 'none'; script-src 'self'; connect-src 'self'`), `textContent`-only DOM rendering, loopback-only targets with redirects blocked, `x-azuniverse-ui: 1` mutation header, and zero secret persistence in browser storage.

## Interoperability

**Interoperability is the core point of the `az*` family.** Each emulator is an independent, single-binary Rust server that speaks the real Azure wire protocol—so products never call private Rust APIs, never share a database, and never require an orchestrator to run. When you run two or more together (manually, via Docker/FSTOP, or under `azuniverse up`), they compose just like real Azure:

| Shared seam | How it works across emulators | Real-world workflow it unlocks |
| --- | --- | --- |
| **Entra ID RS256 OIDC & Managed Identity** (`azguard` + `azuniverse-identity`) | `Azguard` publishes standard `/{tid}/v2.0/.well-known/openid-configuration` and `/{tid}/discovery/v2.0/keys` JWKS endpoints plus an App Service/IMDS-compatible token endpoint. Unmodified Azure SDKs (`DefaultAzureCredential` in .NET, Python, JS, Java, Go) and MISE 2.x fetch real RS256 JWTs with `oid`, `tid`, `idtyp`, `aud`, `roles`, and `groups`. | Authenticate one app identity against `Azuifer`, `Azcipher`, `Azbus`, `Azcrate`, and your own APIs simultaneously; test `401`/`403` RBAC, live JWKS key rotation, and CAE instant revocation offline. |
| **Local HTTPS certificates** (`azuniverse-tls`) | Creates a local development root CA and signs server certificates with it, with strict RFC 5280 extensions (`BasicConstraints`, `KeyUsage`, SKI/AKI) that pass Python 3.13+ `VERIFY_X509_STRICT`, .NET, Go, Java, and Node. | Use HTTPS in local tests without turning certificate checks off. Each product creates its own CA, even though they have the same name, so trust each product's `<product>-ca.pem`. `Azuifer` uses a self-signed certificate instead. |
| **Shared `TestClock`** (`azuniverse-clock`) | `azuniverse serve --test-clock` has a clock you can set, advance, freeze and resume. It forwards each change to the registered products. | In the current releases, `Azbus` and `Azuifer` follow all four controls. `Azguard` follows advance, freeze and resume for JWT `exp`/`nbf`, but not `set`. `Azcrate` follows freeze and resume. For the other products, see their guides. |
| **Deterministic Faults & Checkpoints** (`azuniverse-faults` + `/checkpoints`) | Products can opt into the shared `RuleSpec` fault engine (`service`, `method`, `path_prefix`, `status`, `delay_ms`, `percent`, `remaining`) and checkpoint contract. | Inject a `429` + `500 ms` delay on Key Vault or a `503` on Blob Storage to test SDK retry/circuit-breaker behaviour, then restore a clean baseline checkpoint in milliseconds. |
| **Discovery & Private Env Export** (`azuniverse-discovery` + `azuniverse env`) | Registered emulators announce loopback endpoints and private connection-string env var names. Connection-string values never enter `/discovery/services` or `/ui`. | Run `eval "$(azuniverse env --shell bash)"` (or `powershell`, `cmd`, `dotenv`) to wire endpoints, `SSL_CERT_FILE`, and `IDENTITY_ENDPOINT` into any local test runner. |
| **Cross-Service Event Delivery** (`azuniverse-events`) | Emits standard Azure Event Grid and CloudEvents 1.0 HTTP webhooks with bounded retries and metadata-only dead letters. | Trigger downstream consumers or local webhook handlers when resources change without coupling emulator internals. |
| **Unified Redacted Observability** (`azuniverse-trace` + `/ui/api/traces`) | Shared W3C `traceparent` / `x-ms-request-id` correlation and credential redaction (`Authorization`, SAS `sig`, account keys, cookies) across all services. | Follow one request from token mint (`Azguard`) → secret lookup (`Azcipher`) → blob write (`Azuifer`) → queue message (`Azbus`) in one merged, redacted timeline. |

### End-to-end local flow

```text
Your Service (unmodified Azure SDK / MISE 2.x / DefaultAzureCredential)
  ├── 1. Acquires RS256 Bearer token ──────────▶ Azguard  (:10050)  [OIDC / OAuth 2.0 / JWKS]
  ├── 2. Fetches secret over local-CA HTTPS ───▶ Azcipher (:10020)  [Key Vault v7.4]
  ├── 3. Reads/writes Blobs, Queues, Tables ───▶ Azuifer  (:10000)  [Azure Storage REST]
  ├── 4. Publishes/consumes AMQP/HTTP msgs ────▶ Azbus    (:10040)  [Service Bus + DLQ]
  ├── 5. Pulls/pushes OCI container images ────▶ Azcrate  (:10060)  [OCI v2 / ACR APIs]
  └── 6. Clones/pushes Git repositories ───────▶ Azforge  (:10070)  [Git smart HTTP / GitHub + Azure Repos]
                                                     ▲
  Azuniverse Host (:10010 /ui) ── loopback explorer proxy, TestClock fan-out, Fault Studio, Traces
```

## Architecture

<p align="center">
  <img src="assets/high_level_architecture.svg" alt="Clients connect directly to Azuifer, Azcipher, Azguard, Azcrate, Azbus, Azredit, and Azforge. Azcipher can ask Azguard for group membership over Microsoft Graph. Each emulator uses shared Azuniverse libraries (Azredit only in its token checker) and runs without the optional host, which can launch products and accept authenticated registrations." width="960">
</p>

1. **Library crates (`azuniverse-*`)** for products to adopt with exact version pins.
2. **Optional host binary (`azuniverse`)** that runs a local token issuer, CA, discovery, and optional admin UI. `up` can start Azuifer, Azbus, Azguard and Azforge from `PATH`. The six Rust products below support opt-in discovery registration through `AZUNIVERSE_ADMIN_URL` and shutdown on stdin EOF; Azredit, a Redis fork, does not.
3. **Shared CI and governance** — reusable workflows, `deny.toml`, `rustfmt.toml`, and multi-agent audit checks.

The [platform contract](docs/specs/azuniverse.md#2-repository-layout) requires cross-product calls to use Azure protocols, not shared memory or private APIs. It defines loopback defaults and consistent CLI flags (`--in-memory`, `--location`, `--bind`, `--test-clock`, `--fault-injection`, `--seed`).

## The `az*` family

Each product runs as a standalone Rust binary with loopback defaults. Storage and optional controls vary by product. Azforge uses native Git repositories rather than SQLite and does not implement `--test-clock` or `--fault-injection`.

### Why Azredit is different, and why it belongs

[Azredit](https://github.com/monk-eee/azredit) emulates Azure's Redis services
in two container images. Use `amr-` for **Azure Managed Redis**, the service
new Azure customers get; it runs Valkey 9.0. Use the plain version for **Azure
Cache for Redis**, which Azure no longer offers to new customers and retires in
September 2028; it runs Redis 6.0.20.

It is not a Rust server, because no Redis you can run locally behaves like
Azure's. Stock Redis, Valkey and Memurai speak the protocol but can't check a
Microsoft Entra token. Microsoft's Garnet can, but it is a different engine, and
none of them reproduces the rest of Azure's behaviour. Azredit:

- signs a client in with an Entra token, as Azure does: Azure Managed Redis
  signs in as the token's own identity, and Azure Cache for Redis requires the
  token's object ID as the username;
- closes the connection when that token expires, which is the code path that
  breaks in production when a client forgets to refresh;
- refuses what Azure refuses, and applies Azure's access policies, access keys
  and limits.

Writing a new server that speaks the Redis protocol would mean reproducing every
command. Each image takes them from its engine and keeps Azure's changes in one
file, off unless `azure-mode` is on (Azredit
[ADR-0001](https://github.com/monk-eee/azredit/blob/main/azredit/docs/adr.d/0001-fork-redis.md)
and [ADR-0002](https://github.com/monk-eee/azredit/blob/main/azredit/docs/adr.d/0002-amr-on-valkey.md)).

It belongs to the family for the same reason the others do: it emulates an Azure
service over its real protocol, and it signs clients in with the family's Entra
emulator. A small Rust program beside `redis-server` checks each token with
`azuniverse-identity`, the same validator the Rust products use, against an Entra
tenant's signing keys, such as Azguard's. Redis itself links no Azuniverse code.

Because it runs on Redis's own server, Azredit has no admin port, does not
register with the host, and `azuniverse up` cannot start it. It listens on
Azure's own TLS port inside a Linux container, `10000` for Azure Managed Redis
and `6380` for Azure Cache for Redis, not a block of ten. Every Azredit build
signs in with tokens from a real Azguard container and replays
[recordings from a real Azure Managed Redis cache](https://github.com/monk-eee/azredit/tree/main/azredit/tests/recordings):
the Azure Managed Redis image matches 290 of its 300 probes, and each remaining
difference is listed with its reason.

`azuniverse up` starts Azcipher 0.3.0 and Azcrate 0.2.0 over HTTPS on
loopback. It issues each a short-lived certificate from the host's local CA
that also names Azcipher's vault hosts, so the Workbench opens both, and SDKs
do once they trust that CA as `azuniverse env` sets up. Azcrate mirrors an
upstream OCI registry that only you can choose, so pass its origin; without
it, `up` skips Azcrate with a message and starts the rest. `up` also sets
Azcipher to check sign-in tokens against the host's local issuer. When the
vault challenges the Workbench, the Workbench signs in once with a token from
that issuer, so the Key Vault page opens with sign-in on.
The host and both products share one private admin token, which the Workbench
asks for: create the file once, then run the commands in a POSIX shell.
Replace `http://127.0.0.1:5000` with your running local registry.

```sh
(umask 077 && openssl rand -hex 32 > azuniverse-admin-token)
export AZUNIVERSE_ADMIN_TOKEN_FILE="$PWD/azuniverse-admin-token"
azuniverse up --with azcipher,azcrate --in-memory --product-setting azcrate.registry=http://127.0.0.1:5000
```

See [`up`](crates/azuniverse/README.md#up) for the settings each product takes
and how to add certificate names
([ADR-0033](docs/adr.d/0033-issue-product-certificates-from-the-host-ca.md)).

See [product host names and admin requests](docs/local-stack.md#product-host-names-and-admin-requests)
if a custom name gets `403` or an Azguard admin POST gets `415`.

Upgrading the host does not change the libraries already compiled into a product.

<!-- family-table:start: generated from docs/family.toml, see CONTRIBUTING.md -->
The table lists direct Azuniverse pins from the tagged manifests for
[Azuifer 0.7.0](https://github.com/monk-eee/azuifer/blob/v0.7.0/Cargo.toml),
[Azcipher 0.3.0](https://github.com/monk-eee/azcipher/blob/v0.3.0/Cargo.toml),
[Azbus 0.3.0](https://github.com/monk-eee/azbus/blob/v0.3.0/Cargo.toml),
[Azguard 0.4.1](https://github.com/monk-eee/azguard/blob/v0.4.1/Cargo.toml),
[Azcrate 0.2.0](https://github.com/monk-eee/azcrate/blob/v0.2.0/Cargo.toml),
[Azforge 0.1.7](https://github.com/monk-eee/azforge/blob/v0.1.7/Cargo.toml) and
[Azredit 0.2.0](https://github.com/monk-eee/azredit/blob/v0.2.0/azredit/token-checker/Cargo.toml).

| Subservice | Azure service emulated | Protocol & feature surface | Default ports | Latest release | Azuniverse pins at that release |
| --- | --- | --- | --- | --- | --- |
| **[`azuniverse`](https://github.com/monk-eee/azuniverse)** *(this repo)* | Optional shared host & platform libraries | `azuniverse-*` libraries + optional `azuniverse` host (`serve`, `up`, `env`, `ca export`), local CA, dev token issuer, service discovery, loopback explorer proxy, and embedded `/ui` Workbench | `10010` admin/UI, `10011` identity | [0.4.2](https://github.com/monk-eee/azuniverse/releases/tag/v0.4.2): 15 of 15 packages on crates.io, 6 native archives, Homebrew (`monk-eee/tap/azuniverse`), `ghcr.io` image | No dependency on product crates |
| **[`azuifer`](https://github.com/monk-eee/azuifer)** | **Azure Storage** | Blob (block/append/page, leases, snapshots, SAS, conditional headers), Queue (peek/enqueue/visibility TTL), Table (OData query/batch), DFS (ADLS Gen2), and Azure Files — drop-in Azurite-compatible replacement built on `arty` + SQLite WAL | `10000` Blob, `10001` Queue, `10002` Table, `10003` DFS, `10004` Files, `10005` admin | [0.7.0](https://github.com/monk-eee/azuifer/releases/tag/v0.7.0): crates.io, 6 native archives, Homebrew (`monk-eee/tap/azuifer`), `ghcr.io` image | `=0.4.0`: `clock`, `faults`, `http`, `identity`, `runtime`, `seed`, `store`, `tls`, `trace`; dev `=0.4.0`: `testkit` |
| **[`azcipher`](https://github.com/monk-eee/azcipher)** | **Azure Key Vault** | Secrets (versioning, soft-delete, purge, expiry), Cryptographic Keys (RSA/EC generate, sign/verify, wrap/unwrap, encrypt/decrypt), and Certificates over HTTPS using its own local dev CA | `10020` vault (HTTPS), `10021` admin | [0.3.0](https://github.com/monk-eee/azcipher/releases/tag/v0.3.0): crates.io (`azcipher-server`), 6 native archives, Homebrew (`monk-eee/tap/azcipher`), `ghcr.io` image | `=0.4.0`: `clock`, `discovery`, `faults`, `http`, `identity`, `runtime`, `seed`, `store`, `tls` |
| **[`azbus`](https://github.com/monk-eee/azbus)** | **Azure Service Bus** | Native AMQP 1.0 + HTTP/AtomPub management & WebSockets: queues, topics, subscriptions, SQL/correlation filter rules, sessions, PeekLock/ReceiveAndDelete, scheduled delivery, and Dead-Letter Queues (DLQ) with host discovery opt-in | `10040` AMQP/AMQPS, `10041` HTTP/AtomPub/WS, `10042` admin | [0.3.0](https://github.com/monk-eee/azbus/releases/tag/v0.3.0): crates.io, 6 native archives, Homebrew (`monk-eee/tap/azbus`), `ghcr.io` image | `=0.4.0`: `clock`, `events`, `faults`, `http`, `identity`, `runtime`, `seed`, `store`, `tls`; dev `=0.4.0`: `bench` |
| **[`azguard`](https://github.com/monk-eee/azguard)** | **Microsoft Entra ID** | Pure-Rust `ring` RS256 OIDC discovery & JWKS, OAuth 2.0 (client credentials, auth code + PKCE `S256` with persona picker, rotating refresh tokens, device code, On-Behalf-Of `jwt-bearer`), App Service/IMDS Managed Identity, group overage + opt-in Graph shim, CAE instant revocation, live key rotation — verified with MISE 2.7.0 and all 5 official Azure SDKs | `10050` OIDC/OAuth/MI, `10051` admin | [0.4.1](https://github.com/monk-eee/azguard/releases/tag/v0.4.1): crates.io, 6 native archives, Homebrew (`monk-eee/tap/azguard`), `ghcr.io` image | `=0.4.0`: `clock`, `faults`, `runtime`, `seed`, `store`, `tls`; dev `=0.4.0`: `bench`, `identity` |
| **[`azcrate`](https://github.com/monk-eee/azcrate)** | **Azure Container Registry (ACR)** | OCI Distribution v2 (`/v2/*` push/pull, chunked uploads, referrers/ORAS artifacts, multi-arch image indexes), ACR data APIs (`/acr/v1/*`), streaming upstream proxy, seeding, faults, and bearer auth against `Azguard` | `10060` OCI v2 / ACR, `10061` admin | [0.2.0](https://github.com/monk-eee/azcrate/releases/tag/v0.2.0): crates.io, 6 native archives, Homebrew (`monk-eee/tap/azcrate`), `ghcr.io` image | `=0.4.0`: `clock`, `faults`, `http`, `identity`, `runtime`, `seed`, `tls`, `trace`; dev `=0.4.0`: `testkit` |
| **[`azforge`](https://github.com/monk-eee/azforge)** | **GitHub and Azure Repos** | Clone, fetch and push with Git. [Browse files and commits](docs/local-stack.md#optional-local-git-with-azforge) in Azuniverse. | `10070` Git and APIs, `10071` admin | [0.1.7](https://github.com/monk-eee/azforge/releases/tag/v0.1.7): crates.io, 6 native archives, Homebrew (`monk-eee/tap/azforge`), `ghcr.io` image | `=0.4.0`: `clock`, `discovery`, `identity`, `runtime`, `seed`, `tls` |
| **[`azredit`](https://github.com/monk-eee/azredit)** | **Azure Managed Redis and Azure Cache for Redis** | Two container images with Azure's Redis behaviour: `amr-` emulates Azure Managed Redis on Valkey 9.0, `X.Y.Z` emulates Azure Cache for Redis on Redis 6.0.20. Microsoft Entra sign-in, access policies, optional access keys, Azure's refusals and limits, TLS only, and connections that close when their token expires; tested with Azguard tokens and replayed against recordings from a real Azure Managed Redis cache | `10000` TLS (Azure Managed Redis), `6380` TLS (Azure Cache for Redis): Azure's own ports | [0.2.0](https://github.com/monk-eee/azredit/releases/tag/v0.2.0): `ghcr.io` image | `=0.4.1`: `clock`, `http`, `identity`, `runtime` |
| *(future)* Event Grid emulator | **Azure Event Grid** | Dedicated local Event Grid broker for Blob and custom topic subscriptions (delivery envelopes already live in `azuniverse-events`) | `10030` API, `10031` admin *(reserved)* | Not released | Planned |
<!-- family-table:end -->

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

## Use the `az*` stack in CI (GitHub Actions & Azure DevOps)

Choose the services your tests need and pin each image separately. Distribution
channels vary by product; the [family table](#the-az-family) lists each
release's channels.

Use isolated runners: both examples publish admin ports, and Azuifer uses the
public development account key. The `env` settings are required. Without them
the Azuifer image listens only inside its own container, and Azbus keeps its
admin API on the container's loopback, where the readiness check can't reach it.

### GitHub Actions (multi-service example: Storage + Service Bus + Entra ID)

```yaml
jobs:
  integration:
    runs-on: ubuntu-latest
    services:
      azuifer:
        image: ghcr.io/monk-eee/azuifer:0.7.0
        env:
          AZUIFER_BIND: 0.0.0.0
          AZUIFER_IN_MEMORY: "true"
          AZUIFER_SKIP_API_VERSION_CHECK: "true"
          AZUIFER_ALLOW_DEV_KEY_ON_BIND: "true"
        ports: [10000:10000, 10001:10001, 10002:10002, 10005:10005]
      azbus:
        image: ghcr.io/monk-eee/azbus:0.3.0
        env:
          AZBUS_ADMIN_BIND: same
        ports: [10040:10040, 10041:10041, 10042:10042]
      azguard:
        image: ghcr.io/monk-eee/azguard:0.4.1
        ports: [10050:10050, 10051:10051]
    steps:
      - uses: actions/checkout@v4
      - name: Wait for emulators
        run: |
          for port in 10005 10042 10051; do
            curl --noproxy 127.0.0.1 --fail --retry 15 --retry-connrefused "http://127.0.0.1:$port/readyz"
          done
      - name: Run integration tests
        env:
          AZURE_STORAGE_CONNECTION_STRING: UseDevelopmentStorage=true
          SERVICEBUS_CONNECTION_STRING: "Endpoint=sb://127.0.0.1:10040;SharedAccessKeyName=RootManageSharedAccessKey;SharedAccessKey=SAS_KEY_VALUE;UseDevelopmentEmulator=true;"
          IDENTITY_ENDPOINT: http://127.0.0.1:10050/metadata/identity/oauth2/token
          IDENTITY_HEADER: azguard-local-identity-secret
        run: dotnet test
```

### Azure DevOps Pipelines (`azure-pipelines.yml`)

```yaml
trigger:
  - main

pool:
  vmImage: ubuntu-latest

resources:
  containers:
    - container: azuifer
      image: ghcr.io/monk-eee/azuifer:0.7.0
      env:
        AZUIFER_BIND: 0.0.0.0
        AZUIFER_IN_MEMORY: "true"
        AZUIFER_SKIP_API_VERSION_CHECK: "true"
        AZUIFER_ALLOW_DEV_KEY_ON_BIND: "true"
      ports: [10000:10000, 10001:10001, 10002:10002, 10005:10005]
    - container: azbus
      image: ghcr.io/monk-eee/azbus:0.3.0
      env:
        AZBUS_ADMIN_BIND: same
      ports: [10040:10040, 10041:10041, 10042:10042]
    - container: azguard
      image: ghcr.io/monk-eee/azguard:0.4.1
      ports: [10050:10050, 10051:10051]

services:
  azuifer: azuifer
  azbus: azbus
  azguard: azguard

steps:
  - script: |
      for port in 10005 10042 10051; do
        curl --noproxy 127.0.0.1 --fail --retry 15 --retry-connrefused "http://127.0.0.1:$port/readyz"
      done
    displayName: Wait for az* emulators
  - script: dotnet test
    displayName: Run integration tests
    env:
      AZURE_STORAGE_CONNECTION_STRING: UseDevelopmentStorage=true
      SERVICEBUS_CONNECTION_STRING: "Endpoint=sb://127.0.0.1:10040;SharedAccessKeyName=RootManageSharedAccessKey;SharedAccessKey=SAS_KEY_VALUE;UseDevelopmentEmulator=true;"
      IDENTITY_ENDPOINT: http://127.0.0.1:10050/metadata/identity/oauth2/token
      IDENTITY_HEADER: azguard-local-identity-secret
```

For native GitHub Actions, use `monk-eee/azuifer@v0.7.0` or `monk-eee/azcipher@v0.3.0`
and set the `version` input to the matching release. See the tagged examples for
[Key Vault CA mounting](https://github.com/monk-eee/azcipher/blob/v0.3.0/README.md)
(`ghcr.io/monk-eee/azcipher:0.3.0`) and
[Container Registry](https://github.com/monk-eee/azcrate/blob/v0.2.0/README.md)
(`ghcr.io/monk-eee/azcrate:0.2.0` + `registry:3.0.0`).

## CI and release pipelines

| Workflow | Trigger | What it verifies |
| --- | --- | --- |
| [Repository checks](.github/workflows/ci.yml) | PRs, pushes to `main`, nightly on macOS if `main` changed, `workflow_dispatch` | Docs/ADR, source-size and package-input audits + Python tests on Linux/Windows, and on macOS at night; reusable Rust gate (`fmt`, `clippy -D warnings`, `cargo test`, `cargo-deny`); LLVM coverage (`coverage.lcov`) |
| [Reusable Rust checks](.github/workflows/rust.yml) | `workflow_call` | Workspace metadata, formatting, Clippy and tests on Linux/Windows, the determinism lint fixture and `cargo-deny` on Linux, and Clippy on macOS (full Rust checks at night and in release previews) |
| [Release](.github/workflows/release.yml) | `v*` tags, manual `workflow_dispatch` preview | A preview runs docs, file-size, package-input, and `packaging/` audits + 3-OS Rust gate and builds 6 native `azuniverse` host binary archives (`linux-gnu`, `apple-darwin`, `windows-msvc` x64/ARM64), source archive, Cargo SPDX 2.3 SBOM, `SHA256SUMS`, and `azuniverse.rb` Homebrew formula; a tag signs provenance for the files its commit's preview tested and publishes them |
| [Publish crates](.github/workflows/publish-crates.yml) | Manual `workflow_dispatch` (`dry_run: true` default) | Runs the audits; a dry run repeats the 3-OS Rust gate, a real publish requires the tag's own successful Release run. Checks `.crate` archive contents, and publishes every workspace package in 4-stage dependency order via GitHub OIDC (`rust-lang/crates-io-auth-action`) with bounded HTTP `429` retry/backoff (`environment: release`) |
| [Nightly quality](.github/workflows/quality.yml) | Daily schedule, `workflow_dispatch` | Bolero parser fuzzing (`libFuzzer` + ASan across `clock`, `trace`, `identity`, `testkit`) and scoped `cargo-mutants` mutation testing (0-indexed `--shard 0/1`) |
| [Nightly docs test](.github/workflows/docs-test.yml) | Daily schedule, `workflow_dispatch` | Follows this README, the local stack guide's order example and Git Explorer with the released products they name. The Workbench check builds the host from the commit when its source differs from the latest release. Opens, updates or closes one issue |
| [Managed-identity 5-SDK spike](.github/workflows/managed-identity-spike.yml) | PRs touching identity/spike, `workflow_dispatch` | Runs unmodified `DefaultAzureCredential` probes across `.NET`, `Python`, `JavaScript`, `Java`, and `Go` against `azuniverse serve --in-memory --managed-identity` with `IDENTITY_ENDPOINT` + `IDENTITY_HEADER` only |

## Port registry

The [family table](#the-az-family) lists each product's default and reserved
ports. Defaults are assigned in blocks of ten. Blocks starting at `10080`
are reserved for future products. Every port can be overridden. Azredit is the
exception: inside its container it uses Azure's own TLS ports, `10000` for Azure
Managed Redis and `6380` for Azure Cache for Redis.

## Roadmap

The design milestones in the
[platform specification](docs/specs/azuniverse.md#13-roadmap) ran ahead of the
releases: `0.1.0` already shipped every workspace package, including `events`,
`discovery`, the host and the `/ui` crate. The [changelog](CHANGELOG.md) and
[GitHub releases](https://github.com/monk-eee/azuniverse/releases) record what
each release shipped, and the [family table](#the-az-family) shows which
releases each product pins.

Still ahead: Azuifer's opt-in `BlobCreated`/`BlobDeleted` publishing through
`azuniverse-events`, feeding the planned Event Grid product. Azuifer does not
pin `azuniverse-events` yet; the [family table](#the-az-family) lists its pins.

See the [platform specification](docs/specs/azuniverse.md) for the full design, extraction checklist, and success targets.

## Run checks locally

Rust workspace checks use the [pinned toolchain](rust-toolchain.toml) (Rust `1.101.0`, 2024 edition):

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
| [Family principles](docs/principles.md) | Ranked principles that settle design conflicts across the family |
| [Architecture decision records](docs/adr.d/README.md) | Design choices, alternatives, and verification criteria |
| [Contributing](CONTRIBUTING.md) | Validation commands, DCO sign-off, and extraction PR rules |
| [Convention adoption](docs/conventions.md) | How Azuniverse adopts and adapts Azuifer's repo conventions |
| [Releases](docs/releases.md) | Release preview, tagging, SPDX SBOM, checksums, and provenance verification |
| [Changelog](CHANGELOG.md) | Release history and unreleased changes |
| [Code of conduct](CODE_OF_CONDUCT.md) | Community standards and private reporting |
| [Security policy](SECURITY.md) | How to report a security issue privately |
| [Agent instructions](AGENTS.md) | Rust, safety, and multi-agent engineering rules |

Azuniverse is a personal open-source project and is not affiliated with, endorsed by, or supported by Microsoft. "Azure" and service names are used only to describe compatibility. Licensed under either the [MIT License](LICENSE-MIT) or the [Apache License 2.0](LICENSE-APACHE), at your option.
