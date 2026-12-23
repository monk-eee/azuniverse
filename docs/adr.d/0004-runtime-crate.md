# ADR-0004: Extract the shared runtime crate

- **Status:** Accepted

## Context

[ADR-0002](0002-extract-service-independent-platform.md) puts the runtime
second in the extraction order. Azuifer has generic process plumbing that is
mixed with Storage-specific code:

- `admin.rs`: `/healthz`, `/readyz`, `/status` and optional Prometheus
  `/metrics`, next to immutability-policy routes and account status.
- `server.rs`: Ctrl+C/SIGTERM and stdin-EOF shutdown feeding axum graceful
  shutdown.
- `telemetry.rs`: JSON/text `tracing` output to stderr or a file, next to
  OTLP exporters and request metrics.
- `config.rs`: `--bind` (loopback default), `--admin-port`, `--location`,
  `--in-memory`, `--test-clock` and `--fault-injection` with the rule that
  the last two require loopback, next to Storage flags.
- `commands.rs` and `main.rs`: the `status` admin client and the `serve`,
  `status`, `doctor`, `reset` and `conformance export` subcommands.

The [specification](../specs/azuniverse.md) requires the same flags with the
same meaning in every product, a loopback-by-default admin listener, and
`--test-clock <ISO8601>` starting frozen.

## Decision and scope

Add `crates/azuniverse-runtime`, depending on the exact `=0.1.0` release of
`azuniverse-clock`:

- `RuntimeArgs` (clap `Args`) for `--bind`, `--admin-port`, `--location`,
  `--in-memory`, `--test-clock`, `--fault-injection`, `--fault-seed`,
  `--seed`, `--log-format` and `--log-file`. All flags are global and
  optional, so a product can layer its configuration file beneath them.
  `resolve` applies product defaults and `validate_bind_safety`.
- `--test-clock` keeps Azuifer's boolean form (`--test-clock`,
  `--test-clock=false`). `--test-clock=<RFC 3339>` starts a frozen
  `TestClock` at that instant.
- `RuntimeCommand`, a flattenable subcommand skeleton (`serve`, `status`,
  `doctor`, `reset`, `conformance export`). It carries Azuifer's arguments
  and help text. Products implement the commands and add environment
  variables or defaults with `clap::Command::mut_arg`.
- `Admin`, `bind_admin` and `serve_admin`, an axum admin router:
  - `/healthz` returns `ok`.
  - `/readyz` returns 200 `ready` or 503 `not ready` from a shared `Readiness`
    flag.
  - `/status` returns JSON with `product`, `version`, `admin_url`, `ready`,
    `uptime_seconds` and optional `clock_unix_ms`, plus product fields.
  - `/metrics` exists only when a product registers a renderer.
  - Product routes are attached as the fallback service, so they cannot
    shadow the shared routes or make axum panic over overlapping routes.
- `Shutdown`, a cloneable latch built on `tokio::sync::watch`, and
  `shutdown_on_signal`, which handles Ctrl+C, SIGTERM on Unix and optional
  stdin EOF.
- `init_logging`, which installs a JSON or text subscriber through `try_init`
  and returns errors instead of panicking. Since 0.3.6 it writes through
  `LogWriter`, so a pipe that nobody reads can't stop a server
  ([#103](https://github.com/monk-eee/azuniverse/issues/103)). `LogWriter` is
  public and doesn't need `tracing`, because Azforge and Azcipher don't use it.
- Since 0.3.7, a slow blocking job, such as writing a large file, holds up no other:
  `boot` starts another thread instead of using `arty`'s pool. Since 0.3.8 that is
  a pool of its own. Short jobs share one warm thread. If that thread has been busy
  with one job for 0.25 ms, or a job has waited that long, another one is woken or
  started. Idle threads end after ten seconds.
- `admin_get` and `format_uptime`, Azuifer's blocking HTTP/1.0 status client.
  Its response body is now capped at 1 MiB.

Out of scope: OTLP export, request instrumentation, request metrics,
configuration-file parsing, port-conflict checks across product listeners
and the implementations of `doctor`, `reset` and `conformance`. Those stay
in products, or wait for the later trace, faults and seed extractions. No
product is changed by this record.

## Alternatives and consequences

- Copy Azuifer's `Options` wholesale: this imports Storage flags and
  `AZUIFER_*` environment names into the shared core. Rejected. Products add
  their environment prefix with `mut_arg`.
- `tokio-util` `CancellationToken`: it works, but adds a dependency for a
  one-bit latch that `tokio::sync::watch` already provides.
- Logging straight to standard error: simple, but every thread that logs then
  waits for whoever reads the pipe. A non-blocking pipe isn't portable without
  `unsafe`. `tracing-appender` has a thread of its own too, but its limit counts
  lines rather than bytes, it treats errors like any other line, and it doesn't
  write how many it dropped to the log.
- `arty`'s own blocking pool: it starts with one thread and adds one only when more
  than five jobs per thread are waiting or running. In Azuifer, small downloads
  took five times as long beside one large upload. Starting four or more threads
  at once fixes that case, but as many slow jobs block everything again.
- Tokio's blocking pool, as in 0.3.7: it wakes another thread for each short job
  whenever one is idle. With several clients that cost more than it gained: Azguard
  handled up to 19% fewer sign-ins on Linux. Limiting the number of threads didn't
  help.
- An HTTP client such as `reqwest` for `status` and tests: a larger
  dependency surface. The extracted std-only client is reused by the
  integration tests.
- Merging product routes with `Router::merge`: panics on overlapping paths.
  The fallback design avoids this at the cost that a product cannot override
  a shared route.

Behavior differences an adopting product must accept or override:

- `/readyz` starts not ready, where Azuifer always answered `ready`. Products
  call `set_ready(true)` once their listeners serve.
- `/status` gains `product` and `ready` fields.
- Shared flag help text is generic, so a product needing an empty help diff
  restores its own text with `mut_arg`.

Dependencies are `axum` (http1, tokio), `tokio`, `clap` (derive, no default
features), `serde_json` and `tracing-subscriber` (fmt, json, ansi). All are
already used by Azuifer and pass [deny.toml](../../deny.toml).

## Verification criteria

- The four Cargo gates and the repository audits pass locally and in
  [repository CI](../../.github/workflows/ci.yml) on Linux, macOS and Windows.
- Integration tests bind the real server to `127.0.0.1:0` and use real TCP
  requests to show:
  - `/healthz` returns `ok`.
  - `/readyz` changes 503 → 200 → 503 as the flag changes.
  - `/status` reports the bound URL and frozen-clock milliseconds, and shared
    fields win over product fields of the same name.
  - `/metrics` returns 404 without a renderer and Prometheus text with one.
  - Product routes serve without shadowing `/healthz`.
  - After shutdown is triggered, `serve_admin` returns `Ok` and the port
    stops answering.
- CLI tests cover:
  - loopback defaults
  - global flags before and after the subcommand
  - `=`-only optional booleans
  - all three test-clock modes, with invalid instants rejected as value errors
  - `--test-clock` and `--fault-injection` refused on `0.0.0.0`, `::` and
    `192.0.2.1`, using Azuifer's exact messages
  - every subcommand
  - product-supplied defaults.
- A logging test shows a JSON line appended to a file, DEBUG filtered at the
  default level, an unopenable file returned as an error, and a second
  initialization returned as an error.
- A server that logs to a pipe nobody reads answers every request, stops when
  asked, and exits with the right code after a failed start or a panic. A late
  reader gets the errors and the number of dropped lines.
- No public type names a Storage, Key Vault or other service concept.
- Evidenced downstream at `=0.2.0`: `monk-eee/azuifer` (ADR-0083 Track I, PR
  `#269`) and `monk-eee/azcipher` (`default-features = false`, PR `#32`) both
  consume `azuniverse-runtime` from crates.io.

## Rollout and rollback

Merge, tag with the clock crate and adopt in Azuifer through its own ADR and
exact pin. Until then no consumer is affected. Roll back by reverting this
change. A product rolls back by restoring its previous pin and in-tree code.
