# ADR-0002: Extract a service-independent platform without changing products

- **Status:** Accepted

## Context

Azuifer has working cross-cutting infrastructure; Azcipher needs related
capabilities. The [platform draft](../specs/azuniverse.md) proposes sharing it
without coupling the products or requiring a host process.

## Decision and scope

Extract working behavior one crate at a time: clock, runtime, trace, faults,
seed, testkit, then store. Product-specific types and semantics remain in
products. Generic helpers follow the rule of three; explicitly specified
platform contracts can be designed before three consumers exist.

Products pin exact releases and keep running alone. Cross-product calls use
real Azure protocols and remain opt-in. Bind to loopback by default.
Introduce the writer actor/read pool only after storage extraction, in a
separate benchmarked change.

This record authorizes no implicit sibling-repository edit and declares no
crate implemented. Each extraction needs its own bounded design and review.

## Alternatives and consequences

- Copying infrastructure into each product allows semantic drift.
- A monorepo or mandatory host breaks independent distribution.
- A speculative framework increases API commitments before behavior is known.

Small extraction releases cost more coordination but make consumer regressions,
version skew and rollback easier to isolate.

## Verification criteria

- Unchanged downstream fixtures, help output, flags and ports pass.
- Existing product data opens unchanged; benchmarks stay within +/-5%.
- Real downstream builds/tests consume the platform revision under review.
- The product works with no Azuniverse process running.
- Dependency direction and public types contain no service-specific contracts.
- The later store upgrade measures the specified 32-client improvement
  independently of extraction.
- **Downstream adoption evidenced at `=0.2.0`:** `monk-eee/azuifer` adopts 7
  pinned `=0.2.0` crates (`clock`, `faults`, `http`, `runtime`, `seed`,
  `store`, `tls`; ADR-0083 PRs `#258`–`#262`, `#269`, `#271`) and
  `monk-eee/azcipher` adopts 8 pinned `=0.2.0` crates (`clock`, `discovery`,
  `faults`, `identity`, `runtime`, `seed`, `store`, `tls`; PR `#32`, running
  all five official Azure SDKs on `--tls-generate`), both running standalone
  with no `azuniverse` host process. Remaining optional crates (`trace`,
  `testkit`, `ui`, `bench`, `events`) adopt per product as their contracts align.

## Rollout and rollback

Propose the corresponding adoption ADR in Azuifer before extraction.
Release and pin one crate at a time; revert the consumer pin to the previous
known-good version if evidence fails. Keep schema/behavior upgrades out of
the refactor so rollback does not require downgrading persisted data.
