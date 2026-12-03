# ADR-0003: Introduce the Cargo workspace and extract the clock crate

- **Status:** Proposed

## Context

[ADR-0002](0002-extract-service-independent-platform.md) orders extraction as
clock first. Azuifer's `src/clock.rs` (reference: the local checkout used for
this change) holds a shared, signed millisecond offset over a system or fixed
base, `advance`, `reset`, `offset`/`set_offset`, and millisecond conversions.
It also mixes in its Axum admin routes and Azuifer error types, so it cannot
be shared as-is. The [specification](../specs/azuniverse.md#6-clock-faults-and-recordings)
adds set/freeze/resume controls, `--test-clock <ISO8601>` and ISO-8601
advance durations such as `PT1H`.

No Cargo workspace exists yet, so the reusable Rust gate has nothing to check.

## Decision and scope

Add a root Cargo workspace (resolver 3) with inherited `0.1.0`, Rust 2024,
MSRV `1.100`, `MIT OR Apache-2.0`, repository/readme metadata and lint policy:
`unsafe_code = "forbid"`, `clippy::unwrap_used` and `clippy::expect_used`
denied. Commit `Cargo.lock`. Its only member is `crates/azuniverse-clock`:

- `Clock` trait (`now`, `now_millis`) and `SystemClock`.
- `TestClock`: `new_system`, `at` (running from an instant), `frozen`, `set`,
  `advance`, `freeze`, `resume`, `reset`, `offset_millis`,
  `set_offset_millis`, `is_frozen`. Clones share one mutex-guarded state.
- `to_unix_millis`/`from_unix_millis`, preserving Azuifer's truncation.
- `parse_instant` (RFC 3339 with required `Z` or offset) and `parse_duration`
  (days, hours, minutes, fractional seconds and the `MS` extension), with a
  structured `ParseError`.

Azuifer semantics are kept: whole-millisecond offsets, sub-millisecond
`advance` remainders discarded, frozen bases truncated to the millisecond and
`reset` restoring the construction state. Deliberate differences: offsets
saturate instead of wrapping; reported instants clamp to
`1601-01-01T00:00:00Z..=9999-12-31T23:59:59.999Z`, which every supported
platform's `SystemTime` represents; and freeze/resume are new.

The crate has no dependencies and no HTTP types. Admin routes, flag parsing
and product errors stay with products or a later runtime extraction. This
record changes no product and does not adopt the crate in Azuifer.

## Alternatives and consequences

- Depend on `tick`, as Azuifer does: brings an Oxidizer-specific dependency
  for a few lines of offset arithmetic. Rejected for the shared core.
- Use `chrono`, `time` or `jiff` for parsing: complete, but a large API and
  dependency surface for two fixed formats. A small parser is cheaper to
  review; a future need for formatting or calendar arithmetic can revisit it.
- Atomics instead of a mutex: Azuifer's single `AtomicI64` suffices for
  offsets only. Freeze/resume update base and offset together, so a mutex
  keeps those transitions atomic; contention is negligible for a test clock.
- Copy the Axum routes: violates the no-HTTP-in-core rule and Azuifer's
  `seconds=`/`ms=` query contract differs from the specified `by=PT1H`.

Clamping changes the result only for instants Azuifer would have panicked on
or wrapped. MSRV equals the pinned development toolchain, so one CI run
covers both until they diverge.

## Verification criteria

- `cargo fmt --all -- --check`, `cargo clippy --locked --workspace
  --all-targets --all-features -- -D warnings`, `cargo test --locked
  --workspace --all-features` and `cargo deny --all-features --locked check`
  pass locally and in the [repository CI](../../.github/workflows/ci.yml).
- Ported Azuifer tests pass unchanged in meaning: frozen advance/reset,
  signed offsets across the epoch and sub-millisecond truncation.
- Boundary tests distinguish -1 ms, 0 ms and +1 ms from an expiry; set,
  freeze/resume and reset preserve or restore the shown millisecond; offsets
  saturate at `i64` limits and instants clamp at both portable bounds.
- Eight threads advancing concurrently while toggling freeze/resume lose no
  milliseconds. No test sleeps; running-clock tests drive an injected source.
- The parsers reject leap seconds, invalid calendar dates, missing offsets,
  out-of-order or repeated designators, years/months/weeks and overflow,
  each with a structured error.
- `cargo tree -p azuniverse-clock` lists no dependency; the public API names
  no HTTP, service or storage type.
- Not yet evidenced: an Azuifer build consuming this crate with unchanged
  fixtures, help output and benchmarks, as required by ADR-0002.

## Rollout and rollback

Merge the workspace and crate, then propose Azuifer's adoption ADR and pin
an exact tagged version in a separate Azuifer PR. Until then no consumer is
affected. Rollback is reverting this change; a product rolls back by
restoring its previous pin and in-tree clock.
