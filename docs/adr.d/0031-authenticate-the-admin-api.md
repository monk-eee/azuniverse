# ADR-0031: Authenticate the admin API

- **Status:** Accepted

## Context

[ADR-0018](0018-give-the-admin-listener-its-own-address.md) limits who can
connect, and [ADR-0017](0017-check-host-and-origin-on-admin-listeners.md) rejects
untrusted browser origins and hosts. Neither authenticates a program that can
reach the listener. Even locally, discovery exports, detailed status, and admin
routes that read data, mutate state or mint tokens are not public diagnostics.

## Decision and scope

- Require `Authorization: Bearer <admin token>` on every admin API route and
  method except exact `/healthz` and `/readyz`. Keep `AdminAccess` first. Missing,
  malformed and incorrect credentials return `401` with `WWW-Authenticate:
  Bearer`; incorrect credentials add `error="invalid_token"`. Duplicate
  Authorization fields are refused. Use `subtle` for a constant-time comparison
  across the expected bytes; never return at the first incorrect byte.
- Protect `/status`: its dynamic fields can contain detailed health, filesystem
  locations, feature state and endpoint information. Readiness integrations use
  `/readyz` instead. Unauthenticated Workbench HTML, scripts and images are
  static, not API routes; the page asks for the token and keeps it in memory.
  Azure wire endpoints (including Azcipher managed identity, with its own
  identity header) are not admin APIs, even if an existing product serves one
  on the same socket. Route it explicitly with its existing security checks;
  never exempt an admin route or prefix from the guard.
- Source order: `--admin-token-file` overrides environment; otherwise use
  `<PRODUCT>_ADMIN_TOKEN` or `<PRODUCT>_ADMIN_TOKEN_FILE`, never both.
  Explicit values must contain 32–512 visible ASCII characters with no
  spaces after trimming. Operators must supply high-entropy values, not
  passwords. Use a distinct credential per deployment and product. Blank or
  invalid configuration, unreadable files and malformed persisted tokens stop
  startup. Nothing disables authentication.
- Without an external credential, create an OS-random 256-bit token in
  `<data-dir>/admin-token`. Reuse ADR-0021's private-file code without changing
  its database behavior. Create without replacement and refuse to serve if
  the generated file cannot be made private. Check the same file at restart;
  never overwrite it on failure. Persisting lets local CLI and independently
  launched callers reconnect; rotate by stopping, deleting the generated file
  and restarting. In-memory instances generate into a private temporary directory
  for the lifetime of the instance, so they rotate on restart.
- The server reports only the file path or variable name. Never export the
  token via discovery snapshots or `azuniverse env`. Use redacted types, never
  record credential-bearing headers or registration bodies, and include
  configured credentials in downstream redactors. Generated values have an
  `azadm_` prefix so recording tools can recognize them as well.
- Apps call `RuntimeConfig::load_admin_token` before serving, then pass the
  result to `Admin::new` or use `AdminAuth::check`/`protect` on their complete
  custom admin API. Use `RuntimeConfig::admin_client` or `admin_client_at` in
  commands and `azuniverse_testkit::admin_client` in a harness. Do not generate
  credentials from the client. A harness can read the path from startup output
  or pass an explicit file when testing an in-memory instance.
- `azuniverse up` passes the host credential source to child processes alongside
  `AZUNIVERSE_ADMIN_URL`. A product registers over loopback using the host token
  and supplies its own token in the registration body; only the host's internal
  admin callers (status, clock, trace and admin explorer forwarding) use it.
  Data explorer proxying must never forward the incoming host Authorization
  header. Existing releases can still be registered by an authenticated
  coordinator with no downstream token.
- Images keep ADR-0018's bind defaults. Do not bake credentials into images.
  For external callers, provision a private mounted secret and set
  `<PRODUCT>_ADMIN_TOKEN_FILE` at deployment time. FSTOP mounts the same
  per-instance secret into the service and its authorized client, not into
  unrelated components. Probes need only the URL. The bearer is not transport
  encryption; cross-machine calls require a trusted TLS endpoint or tunnel.

## Alternatives and consequences

- Loopback and Host/Origin checks alone leave reachable local and container
  callers unauthenticated. Keep those controls, but not as a substitute.
- Azure OAuth or mTLS as the default would add a dependency on identity
  bootstrap or certificate provisioning to standalone emulators. A private
  per-product bearer keeps bootstrap independent; anyone with it has full
  admin access.
- Rotating a persisted file by default breaks separately launched CLI clients
  and registrations across restarts. Persistent instances have an explicit
  rotation procedure; ephemeral instances naturally rotate.
- No unauthenticated compatibility mode. Probes and Azure wire protocols
  serve their existing callers; scripts and other admin clients must migrate.

## Verification criteria

- On the real listener, no token and the wrong token return 401 with the
  bearer challenge; the correct token works for reads and mutations. Host and
  Origin rejection still returns 403 first. Probes work without a credential.
- First, middle, last and length mismatches fail; the comparison uses
  `ConstantTimeEq` with no credential-byte-dependent early exit. Functional
  assertions are not a timing proof; review the comparison and its dependency.
- A generated file has owner-only Unix permissions or ADR-0021's Windows
  protection. Restart keeps the persisted value; deleting the file rotates it.
  A temporary token disappears after normal shutdown. Invalid files do not
  cause regeneration. Run the existing ADR-0021 suite without changing it.
- Testkit and the standalone host CLI read the same generated token and make a
  successful wire call. A supervised product authenticates registration and
  receives authenticated fan-out. Logs, 401 responses, exported environments
  and discovery snapshots do not contain the token.
- Each adopted image passes credential-free readiness and refuses unauthenticated
  admin access. A separate FSTOP component with the mounted token succeeds;
  without it, the same request fails. Verify Workbench login and downloads in
  a browser on loopback.

## Acceptance

Accepted on 2026-12-31. The platform part shipped in 0.4.0 with ADR-0018. Azuifer
0.7.0, Azbus 0.3.0 and Azcrate 0.2.0 adopted it, and Azcipher's adoption is on its
`main` for 0.3.0. Azforge ([monk-eee/azforge#81](https://github.com/monk-eee/azforge/issues/81))
and Azguard are adopting it now. The FSTOP component and browser checks in the
last criterion aren't recorded here yet.

## Rollout and rollback

Target platform 0.4.0 with ADR-0018. Adopt Azguard first, then Azcipher,
Azbus, Azuifer, Azcrate and Azforge. In the same change per product, update the
runtime pin, CLI clients, container examples, CI and FSTOP contracts. Roll back
by reverting the binary and client deployment together and keeping admin
loopback-only while the old binary is running. Existing product data does not
need a migration. Remove unused credential files and secret mounts after
rollback; do not restore remote unauthenticated access.
