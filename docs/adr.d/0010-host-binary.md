# ADR-0010: Add the optional `azuniverse` host binary

- **Status:** Accepted
- **Implementation:** [PR #22](https://github.com/monk-eee/azuniverse/pull/22)

## Context

[Specification §8](../specs/azuniverse.md#8-host-binary-azuniverse) calls for
an optional `azuniverse` binary. It runs shared local services and launches
products together. [§7](../specs/azuniverse.md#7-ui-optional) requires the
admin UI to use only a public admin API on the admin port, and
[§9](../specs/azuniverse.md#9-port-registry) reserves ports `10010` (admin and
UI) and `10011` (identity). Before this decision, the platform crates covered
the identity issuer, local CA, discovery registry, test clock, faults, request
log and UI, but no process composed them. No product registers with the host
yet.

## Decision and scope

- Add the `crates/azuniverse` package with one binary, `azuniverse`. It
  inherits workspace metadata and lints, pins internal crates at `=0.1.0`,
  ships `LICENSE-MIT`, `LICENSE-APACHE` and its own `README.md`, and adds no
  crate beyond the existing lockfile. The `ui` feature, on by default, embeds
  `azuniverse-ui`.
- Bootstrap through the Oxidizer spine in `azuniverse-runtime`
  ([ADR-0008](0008-adopt-microsoft-oxidizer-platform.md)): install
  `rallocator` (`backend = dynamic, default = system`) in `main.rs`, run under
  `boot::block_on` with Seismograph recording disabled, spawn listener and
  child-watcher tasks through `exec` (`anyspawn`), report through
  `HealthRegistry`, and return `ohno::AppError` at the CLI seam.
- **`serve`** runs, until a signal or (with `--shutdown-on-stdin-eof`) closed
  standard input:
  - the shared admin server (`/healthz`, `/readyz`, `/status`) with `/ui`;
  - the public admin API: `/requests`, `/checkpoints`,
    `/discovery/services`, `/discovery/register` and `/env`, plus `/clock*`
    only with `--test-clock` and `/faults` only with `--fault-injection`;
  - the `LocalIssuer` on the identity port, with the experimental
    managed-identity endpoint only with `--managed-identity`;
  - a local CA persisted under `--location`, or in a private temporary
    directory with `--in-memory`, whose public certificate is written as
    `ca-cert.pem`.
- **`env --shell bash|powershell|cmd|dotenv`** asks the running host's `/env`
  for the `azuniverse-discovery` export: product connection strings,
  `IDENTITY_ENDPOINT` and `IDENTITY_HEADER` when the managed identity is
  enabled, and `SSL_CERT_FILE` for the public certificate.
- **`ca export --format pem|pfx`** writes only the public certificate of an
  existing CA under `--location`, to standard output or a new `--output` file.
- **`up --with <names>`** starts the same services, then launches each named
  executable from `PATH` as `<name> serve --shutdown-on-stdin-eof` with
  `--in-memory` or `--location <location>/<name>`, the test-clock and
  fault-injection flags, and `AZUNIVERSE_ADMIN_URL` and
  `AZUNIVERSE_IDENTITY_URL`. It only launches; there is no `--fetch` download
  and no restart policy. If one product exits, `up` stops the rest and fails.
  To stop, it closes each product's standard input, waits for
  `--shutdown-timeout-secs` (default 10), and then kills any product still
  running.
- After a clock change, the host sends the same call to each registered
  product's loopback admin URL and reports each result.
- **Security defaults:**
  - Every listener binds `127.0.0.1` unless `--bind` says otherwise.
  - Ports `10010` and `10011` can be overridden, and `0` picks an ephemeral
    port.
  - `/ui` refuses a non-loopback admin address without `--ui-allow-remote`.
  - The issuer, which accepts any client, refuses a non-loopback bind.
  - `--test-clock` and `--fault-injection` stay loopback-only.
  - Every admin mutation needs the `x-azuniverse-ui` header.
  - `/env` is served only on a loopback admin address.
  - Registered admin URLs must be loopback `http://` URLs.
  - Request bodies are capped at 64 KiB.
  - The request log and `/status` never contain tokens or the identity header.
- **Out of scope:**
  - Checkpoints cover host state only: the test clock and fault rules. They
    don't snapshot product data directories.
  - Fault rules apply to the identity listener only. Connection-reset rules
    are refused.
  - The request log covers host requests only, not product requests.
  - Products don't register with the host yet.

## Alternatives and consequences

- **Embed products in the host.** This was rejected because §8 forbids it, and
  it would couple product releases and Azure semantics to the platform.
- **Download pinned releases with `--fetch`.** Deferred, because it needs
  release signing, checksum pinning and network access.
- **Signal-based child shutdown.** Rejected: on Unix it needs `unsafe` or a
  signal crate, and on Windows it doesn't exist. Closing standard input is
  portable and matches the shared `ServeArgs::shutdown_on_stdin_eof` flag.
- **Return secrets from `GET /env`.** Rejected: a header-gated `POST` can't
  be sent cross-site from a browser without a CORS preflight, so the header
  gate protects it, and the export stays local and explicit.
- **Consequences accepted:**
  - A product must register itself to receive clock fan-out.
  - Fan-out is sequential, with a 2-second timeout per product.
  - `ca-cert.pem` is rewritten atomically on every start.
  - An in-memory CA disappears when the host exits.

## Verification criteria

Real-binary tests in `crates/azuniverse/tests/host.rs` and `tests/up.rs`, run on loopback
ephemeral ports. Each of these would fail if the invariant broke:

- `/healthz`, `/readyz`, `/status`, `/ui` and `/discovery/services` respond.
  `/clock` and `/faults` return `404` while their flags are off.
- Clock calls:
  - A clock change without `x-azuniverse-ui` returns `403` and changes
    nothing.
  - `set`, `advance`, `freeze` and `resume` produce exact millisecond results.
  - Restoring a checkpoint returns the clock to the saved frozen instant.
- Identity:
  - OpenID discovery, `/jwks` and `client_credentials` mint a three-part JWT.
  - The managed-identity endpoint rejects a request without the header and
    succeeds with the exported `IDENTITY_HEADER`.
- Faults and the request log:
  - A one-shot `503` rule with `Retry-After` hits `/jwks` exactly once.
  - A reset rule returns `400`.
  - The request log lists `200, 503, 200`, newest first.
  - Neither `/requests` nor `/status` contains the token or the identity
    header.
- `env` prints each shell syntax with `IDENTITY_ENDPOINT` and `SSL_CERT_FILE`,
  and fails when no host is running.
- `ca export`:
  - It fails before a CA exists.
  - It then prints a PEM certificate with no private key that is
    byte-identical across restarts.
  - It refuses to overwrite an existing `--output` file.
- `serve` exits non-zero before listening for each of these: a non-loopback
  bind without `--ui-allow-remote`, the issuer on a non-loopback bind, and
  `--test-clock` on a non-loopback bind.
- `up`, tested with an offline stand-in product (the `up` test binary itself):
  - It launches the product with the expected flags.
  - The product registers with the host.
  - A clock advance reaches the product's admin API.
  - Closing the host's standard input stops the product gracefully.
  - It fails for a product that isn't on `PATH` or that exits early.

Not yet verified: `--ui-allow-remote` on a real non-loopback listener (the
`azuniverse-ui` tests cover its logic), the kill-after-timeout path, and SDK
use of the managed-identity endpoint (§5.3 spike).

## Rollout and rollback

The binary is optional, and no product depends on it, so removing the package
and its workspace member reverts this decision. Product registration and
`--fetch` downloads need follow-up decisions before `azuniverse up` can be
documented as the default way to run several products.
