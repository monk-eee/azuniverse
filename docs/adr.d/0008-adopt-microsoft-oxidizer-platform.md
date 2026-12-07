# ADR-0008: Adopt the Microsoft Oxidizer platform stack verified by Azuifer v0.4.0

- **Status:** Accepted

## Context

Azuifer `v0.4.0` (`50c873c`) completed a phased migration to Microsoft
Oxidizer crates in its ADR-0078. Each phase was pre-flighted on `rustc 1.100.0`
against an identical `deny.toml` and kept `unsafe_code = "forbid"`. The
[engineering rules](../../AGENTS.md) now direct Azuniverse to target that
release and stack.

The platform crates extracted under
[ADR-0003](0003-workspace-and-clock-crate.md) to
[ADR-0007](0007-identity-crate.md) came from Azuifer before that migration:

- direct `SystemTime` reads
- direct `tokio` spawning
- no runtime bootstrap or component health
- hand-rolled credential and event plumbing.

Products adopting both would carry two runtime, clock and HTTP stacks.

## Decision and scope

Adopt the stack in two zero-overlap tracks, using Azuifer v0.4.0's exact crate
versions and minimal features. The workspace manifest lists the shared versions
under `[workspace.dependencies]`; the HTTP and trace crates pin the same
versions inline.

**Track A: runtime, clock and store.**

- **`azuniverse-clock`.** `SystemClock` and every `TestClock` constructor read
  time through `tick::SimpleClock`.
  - A `test-util` feature adds `TestClock::controlled` over a
    `tick::ClockControl`.
  - The public API is otherwise unchanged.
- **`azuniverse-runtime`.**
  - `boot::block_on` runs one `arty` worker on an `arty_tokio` compatibility
    runtime, with `MonitorPolicy::disabled()`. Startup errors are
    `ohno::AppError`.
  - `exec` spawns through `anyspawn::Spawner`.
  - `health` is a `process_health`-shaped registry. `Admin::with_health`
    connects it to `/healthz`, `/readyz` and `/status`. Without a registry,
    the endpoints behave as before.
  - `rallocator`, `seismograph`, `ohno`, `fundle` and `anyspawn` are
    re-exported. Products install `rallocator!(backend = dynamic,
    default = system)`.
  - The `#[fundle::bundle]` and `#[ohno::error]` macros expand to
    `::fundle`/`::ohno` paths, so products using them depend on those crates
    directly.
- **`azuniverse-store`.**
  - Open, read and writer-join handoff goes through `anyspawn::Spawner`, with
    `Store::open_with` for a product spawner. The writer stays on its own OS
    thread.
  - Tests use `future_assert`.

**Track B: privacy, events and outbound HTTP.**

- **`azuniverse-trace`.**
  - Credentials are `data_privacy::Sensitive` values behind a private
    `Credential`. The classification proc-macro is not used, because it
    emits `unsafe`.
  - Events use `observed` with a redaction engine, a tracing bridge and
    stdout and OpenTelemetry log destinations.
- **`azuniverse-http`.**
  - Outbound HTTP uses `fetch` without default TLS features, on
    `fetch_hyper` and `fetch_tls` over ring-backed rustls with native roots.
  - `GetPolicy` caps bodies and applies timeouts and opt-in retries, using
    `seatbelt`/`seatbelt_http`, `recoverable` and `layered`.
  - `templated_uri` provides URIs, and `uniflight` provides coalescing
    (`Refresh`).
- **`azuniverse-identity` remote JWKS** (follow-up on this track, extracted
  from Azuifer v0.4.0's `oauth/jwks.rs`). [ADR-0007](0007-identity-crate.md)
  left remote fetching out of scope; it now runs over `azuniverse-http`.
  - `JwksCache` and `RemoteJwksValidator` fetch the JWKS through `GetPolicy`:
    1 MiB cap, 3 s per attempt, 10 s in total, and at most 2 retries, only
    for transport failures, timeouts, 429 and 5xx.
  - Concurrent refreshes share one request through `Refresh`.
  - An unknown key id refreshes at most once per 30 s on the injected `tick`
    clock, including after failures. Key ids from tokens are never cached.
  - A failed refresh keeps the last valid keys.

Out of scope:

- Azuifer's Phase 4 routing (`routerama`), `http_headers` and
  `http_telemetry`, which Azuifer itself declined.
- `bytesbuf`, `cachet` and `internity`, which Azuifer declined under its
  benchmark gate.
- Any `deny.toml` change.

## Alternatives and consequences

- **Keep the pre-migration extractions.** Products would carry two stacks, and
  `azuniverse-*` would drift from the reference.
- **A git dependency for `process_health`.** It is unpublished, and
  `deny.toml` denies git sources. The local registry keeps its shape so it can
  be swapped in once the crate is published.
- **Enable `fetch/rustls,tokio`.** This pulls `aws-lc-rs` and
  `webpki-root-certs` (`CDLA-Permissive-2.0`) and fails unfiltered
  `cargo deny`. Ring-only wiring avoids both.

Consequences:

- **No Linux musl.** `seismograph 0.6`, which `arty` requires, calls
  `libc::backtrace` and does not compile against musl (Azuifer ADR-0078
  Phase 1). Linux builds and release targets must use **glibc**
  (`*-unknown-linux-gnu`). Alpine and static musl binaries are not supported
  while `arty` is in the dependency graph. Current CI runs Ubuntu (glibc),
  macOS and Windows.
- **`rallocator` must keep `default = system`.** Its snmalloc backend assumes
  4 KiB pages and returns null on 16 KiB or 64 KiB ARM64 Linux kernels. Other
  backends stay opt-in through `RALLOCATOR_DYNAMIC_PERSONALITY`.
- **More locked crates.** The lockfile grows substantially. Every Oxidizer
  crate is MIT-licensed and comes from crates.io.

## Verification criteria

- The Cargo gates and repository audits pass locally and in
  [repository CI](../../.github/workflows/ci.yml), including coverage, with
  `deny.toml` unchanged.
- `Cargo.lock` lists only crates.io sources and contains no `aws-lc-rs` and no
  `webpki-root-certs`.
- `unsafe_code = "forbid"` holds in every crate. A runtime integration test
  installs `rallocator!` through the re-export under that lint.
- Track A tests:
  - The clock keeps its exact-millisecond tests and follows a
    `tick::ClockControl`.
  - `boot` runs Tokio I/O, `anyspawn` tasks, blocking offload and non-`Send`
    futures.
  - `exec` reports panics as `JoinError::is_panic`.
  - Health responds correctly to healthy, degraded and unhealthy states over
    real loopback HTTP, including recovery.
  - The store passes its existing concurrency suite through `anyspawn`.
- Track B tests: credential redaction, `observed` events and a ring-only
  loopback HTTP client.
- Evidenced downstream: `monk-eee/azuifer` (`=0.2.0`, 7 crates including
  `clock`, `runtime`, `store`, `http`) and `monk-eee/azcipher` (`=0.2.0`, 8
  crates) consume both Oxidizer tracks from crates.io.
- Not yet evidenced: a musl build (which is expected to fail) and multi-kernel
  ARM64 allocator checks.

## Rollout and rollback

Track B merged in #10 (with the remote JWKS follow-up in #12), and Track A
merged in #9. Products adopt through their own ADRs and exact pins, and must
build on glibc Linux. Rolling back either track reverts its crate changes, and
the other track stays independent. Neither track changes persisted formats.
