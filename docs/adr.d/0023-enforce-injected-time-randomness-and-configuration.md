# ADR-0023: Enforce injected time, randomness and configuration with Clippy

- **Status:** Accepted

## Context

[AGENTS.md](../../AGENTS.md#rust-and-safety) asks code to inject time, and the
[specification](../specs/azuniverse.md) makes `azuniverse-clock`
"injectable everywhere time is read". Nothing checked it. On `main` at v0.3.9,
before this change, the workspace read the host in places a reviewer could miss:

- `SystemTime::now()` in `azuniverse ca` (twice), the identity request log, and
  the explorer's fallback when no test clock is set.
- `tick::SimpleClock::new_system()` in `TestClock`'s source as well as in
  `SystemClock`, so two paths read the wall clock.
- `std::env::var` per request in the explorer's storage signing, and
  `std::env::temp_dir` plus a `SystemTime` nonce in test scratch directories.
- `uuid::Uuid::new_v4()` for request, trace and span IDs and in-memory database
  names; `ring::rand::SystemRandom::new()` for keys, secrets and signatures.

A product that adopts the platform repeats the problem: Azforge's
`src/main.rs` builds `SystemClock` at startup, which is correct, but no check
tells a later change that a `SystemTime::now()` inside a handler is not.

Azure Double, the MIT-licensed emulator at `github.com/Azure/double`, enforces
the same rule with a root `clippy.toml`: `disallowed-methods` names each host
source, each entry's `reason` names the source to use instead, and the few
genuine host reads carry a scoped `#[expect]`. This record adopts the idea, not
its list: Azure Double also bans `Mutex` and `RwLock`, which Azuniverse's SQLite
writer design uses on purpose.

## Decision and scope

A root [clippy.toml](../../clippy.toml) disallows these methods and types in
every workspace crate, target and feature:

| Source | Disallowed | Use instead |
| --- | --- | --- |
| Time | `SystemTime::now`, `std` and `tokio::time` `Instant::now` and their `elapsed`; `time::OffsetDateTime::now_utc`/`now_local`, `time::UtcDateTime::now`, `time::Instant::now`; `chrono::Utc::now`/`today`, `chrono::Local::now`/`today`; `tick::SimpleClock::new_system`, `tick::Clock::new_tokio`, `tick::runtime::InactiveClock::new_isolated`/`new_shared` | an `azuniverse_clock::Clock` or a `tick::Clock` the caller passes (`SystemClock` at a startup seam, `TestClock` in tests) |
| Time zone | `time::UtcOffset::current_local_offset`/`local_offset_at` | an offset from configuration |
| Randomness | `rand::rng`, `rand::thread_rng`, `rand::random`, `random_iter`, `random_range`, `random_bool`, `random_ratio`, `rand::fill`; `rand_core::SeedableRng::from_os_rng`/`try_from_os_rng`; `getrandom::fill`, `fill_uninit`, `u32`, `u64`, `getrandom`; `ring::rand::SystemRandom::new`; the types `rand_core::OsRng` and `getrandom::SysRng` | a generator the caller passes; only key material reads the operating system |
| Identifiers | `uuid::Uuid::new_v4`, `now_v1`, `now_v6`, `now_v7`; `uuid::Timestamp::now` | an identifier the caller supplies; `azuniverse-trace` supplies random correlation IDs |
| Configuration | `std::env::{var, var_os, vars, vars_os, args, args_os, temp_dir, home_dir, current_dir}` | values `main` or the CLI reads once and passes; test harness scratch directories |

Entries for crates a package does not depend on use `allow-invalid = true`, so
the list is valid in every package. `chrono` and `rand` are not workspace
dependencies; their entries guard against them arriving.

Call sites move to injected sources:

- `HostState.now` is the host's service clock: the test clock with
  `--test-clock`, otherwise `SystemClock`. The identity request log and the
  explorer's storage signing read it, so under `--test-clock` request-log
  timestamps now follow the test clock, like the rest of the host's service time.
- `azuniverse ca` reads `SystemClock`, because certificate validity is checked
  against real time.
- `TestClock`'s system source is `SystemClock`, so service clocks share one
  implementation of the wall-time source.
- Seed and logging tests take scratch directories from `tempfile` rather
  than reading the temp directory and constructing names themselves.
- The explorer's storage signing key: `main` reads `AZUIFER_ACCOUNT_KEY` once at
  startup into `storage_auth::AccountKey` and passes it to `host::start`
  (through `up::run` for `azuniverse up`); `HostState` carries it to each
  request, so no request handler reads the environment or decodes the key.
  Changing the startup value requires a restart. A missing, blank or invalid
  value still signs with the public emulator key, and the upstream status
  passes through unchanged.
- `azuniverse up` reads `PATH` once before it resolves the products, and
  `find_on_path` takes that value instead of reading it again for each product.

Genuine host reads keep a `#[expect(clippy::disallowed_methods, reason = "...")]`
on the narrowest item, and an unfulfilled `expect` fails the build, so a stale
exception is removed with its call:

- `azuniverse-clock` reads wall time through `SystemClock::now`; its tests
  compare against the clock it wraps. `azuniverse-trace` stamps operator events
  with real wall time so they correlate with host logs even during time travel.
- The runtime blocking pool ages real threads; admin `/status` and `/metrics`
  share one monotonic uptime source. Explorer probes, identity request
  durations and `azuniverse-bench` measure real latency. Moving any of these
  onto a frozen or rewindable service clock would misreport the host.
- TLS handshake grace and explorer stream idle resets use `tokio::time::Instant`
  because their deadlines must be on the same timeline as Tokio's sleeps.
  The listener no longer reads time when no handshake needs eviction. The
  stream regression checks the paused timer; TLS and Linux socket tests
  measure real elapsed time to detect head-of-line blocking or delays.
- `azuniverse-events`, `azuniverse-http` and `azuniverse-identity` loopback
  tests create `Clock::new_tokio` only where wiring clients to real I/O and
  runtime timeouts, then pass the clock in. Retry and cache policy tests can
  drive a controlled clock instead. Product startup may wire real timers;
  request paths and library constructors should receive the clock.
- Request, trace and span IDs must remain unique across processes. SQLite's
  named in-memory databases must not collide with another open store. Keep
  the random calls inside those sources rather than seeding them from a test
  clock or a global constant.
- `azuniverse-identity` uses OS entropy for key generation/checking, ECDSA
  signing and client secrets, including tests exercising the real algorithms.
  Deterministic service inputs must not make those values predictable.
- Startup configuration: `PATH` in `azuniverse up` and the one
  `AZUIFER_ACCOUNT_KEY` read in `main`.
- `SystemRoot` on Windows, which locates the operating system's own tools when
  private files are protected. Keep the existing absolute-path check and
  refusal behavior; don't resolve security tools through `PATH`.
- Test harnesses read fixture directories or roles from their launching
  environment, and may measure real processes, scheduled tasks and threads.
  Test CA material that Python or a native TLS client validates uses real
  time; ordinary service-time tests use fixed instants or `TestClock`.

These stay allowed, each for a stated reason:

- `std::env::current_exe` names the running program, not configuration.
- `std::thread::sleep` and `tokio::time::sleep` read no value; AGENTS.md already
  rules out wall-clock sleeps in tests, and production waits run on Tokio's
  timer clock, which tests pause.
- `HashMap`'s random hasher seed changes only iteration order, and Clippy cannot
  see the default hasher behind `HashMap::new`. Code that depends on order uses
  `BTreeMap`.
- `Mutex` and `RwLock`: the store's writer thread and the test clock use them by
  design.
- A value of the unit struct `rand_core::OsRng` or `getrandom::SysRng`, written
  inline as `&mut rand_core::OsRng`, is not caught: Clippy's `disallowed_types`
  checks type positions and imports, not unit-struct values. `rand_core` and
  `getrandom` are not workspace dependencies, so adding either is a reviewed
  manifest change, and naming the type in a `use` or a signature fires.
  Banning the trait methods instead would flag every seeded generator.

## Alternatives and consequences

- **Keep the convention in AGENTS.md only.** Rejected: the call sites above
  passed review.
- **Copy Azure Double's list, including `Mutex` and `RwLock`.** Rejected: the
  store's writer thread and the test clock use them by design.
- **Leave `tokio::time::Instant` and `Clock::new_tokio` allowed** because tests
  can pause Tokio's clock. Rejected: outside a paused test both read host time,
  and a handler that measured with them would pass review unseen. Each use now
  states why host time is right there.
- **Read the account key through a hidden clap `env` argument.** Rejected: it
  adds a flag that must then be refused on the command line, and the parser
  would still be the one place that reads the environment. `main` is a plainer
  seam.
- **A crate-level `#![expect]` per crate.** Rejected: it would hide every new
  call in that crate.
- **A custom lint or a grep script.** Rejected: Clippy already resolves paths
  through imports and re-exports, and CI runs it.
- **Rely on CI's `-D warnings` alone.** Rejected: it shows that the
  workspace has no banned calls, not that each ban still matches a real path.
  An `allow-invalid` entry that stops resolving would pass silently. The
  fixture crate `crates/azuniverse-testkit/tests/disallowed_methods_fixture`,
  excluded from the workspace with its own lockfile, uses every banned method
  and type once, and the `disallowed_methods` test in `azuniverse-testkit`
  lints it with the root `clippy.toml`. It checks each configured API produces
  exactly one matching diagnostic, at a distinct source line marked `// lint`.
  This catches either a stale rule or a fixture site left behind by a removed
  rule, without maintaining a separate copy of the policy.
- **Lint macOS by cross-compiling from Linux.** Rejected: `ring` and the bundled
  SQLite build C code, which needs the macOS SDK. CI runs Clippy alone on an
  Apple silicon runner for every run that skips the full Mac checks, so code
  that only macOS compiles is linted on each pull request.

Consequences: a new host read needs a written reason in review. A dependency
upgrade that renames a banned path fails the fixture test instead of silently
dropping the ban. Adding a ban means adding one marked use to the fixture,
or the test fails. The fixture keeps `chrono`, `rand`, `rand_core` and its
`getrandom` versions in its standalone lockfile. The test harness reuses the
workspace's TOML dependency to read the policy. Linux CI runs the fixture
explicitly with the pinned Clippy, so packaged test binaries and ordinary
workspace tests need no nested Cargo invocation. The fixture subprocess does
not inherit build flags or wrappers from the outer compilation.

## Verification criteria

- `cargo clippy --locked --workspace --all-targets --all-features -- -D warnings`
  passes with the list in place on Linux, macOS and Windows, including
  `cfg(unix)`, `cfg(target_os = "linux")` and `cfg(target_os = "macos")` code.
- `cargo test --locked -p azuniverse-testkit --test disallowed_methods -- --ignored` passes, and fails
  when an entry is removed from `clippy.toml` or a use from the fixture.
- `cargo test -p azuniverse --test explore_proxy` shows the explorer signs with
  a key set in `AZUIFER_ACCOUNT_KEY` at startup, and with the emulator key when
  the variable is missing, blank or invalid, with status 200 in each case.
- `cargo test -p azuniverse --test host` shows that a request logged under
  `--test-clock` carries the test clock's time.
- Adding `std::time::SystemTime::now()`, `std::time::Instant::now().elapsed()` or
  `std::env::var("X")` to a library such as `azuniverse-faults`, or
  `uuid::Uuid::new_v4()` or `tick::SimpleClock::new_system()` to
  `azuniverse-trace`, fails that command with `use of a disallowed method`.
- Removing a disallowed call under an `#[expect]` fails the same command with an
  unfulfilled lint expectation.
- `azuniverse ca export` and `/status` behave as before:
  `cargo test --locked --workspace --all-features` passes.

## Rollout and rollback

Ships with the next platform release; no public API, flag, port or persisted data
changes. Request-log timestamps under `--test-clock` follow the test clock.
Azuifer, Azcipher, Azbus, Azguard, Azcrate and Azforge adopt the same
`clippy.toml` in their own pull requests. `SystemClock` in a product's
startup code does not need an exception; direct host source calls do.
Rollback removes the lint configuration, fixture gate and `#[expect]`
attributes together.