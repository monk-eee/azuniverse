# Working on Azuniverse

> Azuniverse should contain the minimum code needed to share proven platform
> behavior without taking ownership of Azure service semantics.

When rules conflict, the [ranked family principles](docs/principles.md) decide.

Read the [specification](docs/specs/azuniverse.md),
[ADR index](docs/adr.d/README.md) and [convention adoption record](docs/conventions.md).
The workspace has 15 packages on `main`: fourteen platform libraries
(`azuniverse-clock`, `azuniverse-runtime`, `azuniverse-seed`,
`azuniverse-trace`, `azuniverse-store`, `azuniverse-faults`,
`azuniverse-testkit`, `azuniverse-http`, `azuniverse-identity`, `azuniverse-tls`,
`azuniverse-bench`, `azuniverse-discovery`, `azuniverse-events` and `azuniverse-ui`)
and the optional [`azuniverse` host binary](crates/azuniverse).
[GitHub Releases](https://github.com/monk-eee/azuniverse/releases/latest)
provides the six native host archives and `azuniverse.rb`. All 15 packages
are published on crates.io via GitHub OIDC Trusted Publishing
([ADR-0011](docs/adr.d/0011-v020-downstream-adoption-contracts.md),
[ADR-0012](docs/adr.d/0012-modern-lightweight-azuniverse-ui.md)). The
five-SDK `DefaultAzureCredential` managed-identity spike passes across .NET,
Python, JavaScript, Java, and Go
([ADR-0007](docs/adr.d/0007-identity-crate.md#verification-criteria)).
Use the [family table](README.md#the-az-family) for current downstream pins
and the [local stack guide](docs/local-stack.md) for running the emulators together.
A merged package or green docs check is not evidence that a downstream
integration works.

## Before writing

- Search the repository and the source product for the existing behavior.
  Extract rather than invent; do not create a parallel helper or rewrite
  working product code as part of extraction.
- Find the covering decision. Propose a bounded ADR for a new architectural,
  persistence, identity, security or distribution choice, including alternatives,
  consequences and falsifiable verification criteria.
- Keep each PR focused. Do not edit sibling product repositories implicitly.
  Preserve existing user changes and keep unrelated cleanup out of scope.

## Reuse and boundaries

- One concept, one implementation where semantics agree. Start with a function
  or module; introduce a type, generic, trait or crate only for a demonstrated
  boundary. Apply the rule of three to generic helpers, not mechanically to
  the specification's explicit clock/runtime/identity contracts.
- Platform crates must not know about blobs, queues, secrets or product
  operations. Products depend on the platform, never the reverse or each
  other's implementation. Cross-product integration uses real Azure protocols.
- Products run alone, pin exact platform releases, and opt into integration.
  Preserve flags, ports, help text, persisted data and observable behavior
  during extraction. Improve storage concurrency only in a subsequent PR.
- Keep functions focused and parsing, domain rules, persistence and HTTP
  response mapping separate. Use domain types and parse input once at the edge.
  Keep HTTP framework types out of otherwise reusable contracts.
- Preserve structured errors in libraries. Use application-level error context
  at CLI/startup seams; never match error strings, swallow persistence failures
  or turn unsupported operations into successful responses.

## Rust and safety

- Use the [pinned toolchain](rust-toolchain.toml), Rust 2024 edition, the
  declared MSRV, and the workspace-inherited metadata and lint policy in the
  [root manifest](Cargo.toml). Commit the lockfile.
- Forbid unsafe code in every crate. Deny `clippy::unwrap_used` and
  `clippy::expect_used` outside tests; do not use `panic!()` or `todo!()` on
  normal execution paths. Scope and explain any lint exception.
- Bound channels, buffers and streamed input. Keep blocking database and
  filesystem work off async executor threads. Inject time where behavior
  depends on it; test exact boundaries without wall-clock sleeps.
- The root [clippy.toml](clippy.toml) disallows host time, global randomness,
  random UUIDs and `std::env` reads ([ADR-0023](docs/adr.d/0023-enforce-injected-time-randomness-and-configuration.md)).
  Use the source each entry's reason names; a genuine host read takes the
  narrowest `#[expect(clippy::disallowed_methods, reason = "...")]` (or
  `disallowed_types`). A new entry needs one use marked `// lint` in the
  `disallowed_methods` fixture.
- Prefer the standard library and existing workspace dependencies. Azuniverse
  targets **Azuifer `v0.4.0`** and adopts the **Microsoft Oxidizer** platform
  stack verified in Azuifer's `ADR-0078`: `arty` / `arty_tokio` / `anyspawn`
  (runtime and centralized spawning), `tick` (clock), `data_privacy`
  (`Sensitive` behind private `Credential`, zero unsafe), `observed`
  (default-redacting typed events), `rallocator` (`backend = dynamic, default = system`)
  and `seismograph` (monitor disabled by default), ring-only `fetch` /
  `fetch_hyper` / `fetch_tls` + `seatbelt` / `seatbelt_http` / `recoverable` /
  `layered` / `templated_uri` / `uniflight` (outbound HTTP and JWKS coalescing),
  `ohno` (`app-err`), `fundle`, and dev-only `future_assert`. Apply
  [deny.toml](deny.toml) and keep `Cargo.lock` on public crates.io sources only.
- Source files at 1,000-1,999 lines are an informational review band;
  2,000 or more is a hard failure. Report growth in already-large files.
  Split by responsibility, not to manufacture many files just under a limit.
  Review duplication and periodically consolidate for a net reduction in LOC.

## Local safety and public content

- Bind to loopback by default. Faults, remote UI access, outbound integrations
  and destructive operations require explicit opt-in.
- Sanitize before recording or logging: tokens, account keys, secret values,
  SAS signatures and private keys must not reach public artifacts.
- Use portable tooling and public inputs on Linux, macOS and Windows. Python
  tooling is stdlib-only and runs in a virtualenv or through `uv run`;
  do not install packages globally or commit machine-local cache paths.
- Do not add credentials, private links, identifying datasets or cloud-account
  requirements to ordinary tests. Follow [SECURITY.md](SECURITY.md).

## Tests and completion

| Change | Evidence |
| --- | --- |
| Bug | Focused regression that fails before the fix and passes after it |
| Shared contract | Observable behavior, boundary and failure-path tests |
| CLI or host behavior | Real binary exit, state and wire behavior, not just help output |
| Extraction | Unchanged product fixtures, existing data opens, empty help diff, same ports/flags, benchmark within +/-5% |
| Compatibility claim | Scoped and sanitized Azure differential evidence; product claims stay with the product |
| Python tooling | Focused stdlib tests and the complete affected script suite |
| Documentation | Link/anchor and ADR audits; no implemented-feature or CI claims without evidence |

Test outcomes rather than internal call counts; reserve mocks for real external
boundaries. Fuzz and mutation results measure test strength, not Azure parity.
Keep ordinary checks offline.

Run the [current validation commands](CONTRIBUTING.md#validation). The Rust
merge gate is:

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
cargo test --locked --workspace --all-features
cargo deny --all-features --locked check
```

[Repository CI](.github/workflows/ci.yml) runs these checks through the
[reusable workflow](.github/workflows/rust.yml) plus LLVM coverage on every PR
and push to `main`. [Nightly quality](.github/workflows/quality.yml) runs
scoped `cargo-mutants` (`--shard 0/1`), and [Release](.github/workflows/release.yml)
verifies and packages tagged releases with SPDX SBOM, `SHA256SUMS`, and signed
build provenance. Do not report unrun checks as passed. See the
[adoption record](docs/conventions.md#still-ahead) for downstream and
crates.io publishing gates.

## Governance and Git hygiene

Use the [governor extension](.github/governor.json) and
[repository rules](.github/governor.md) for multi-agent audits. Coordinate file
ownership before parallel work, keep ADR numbering/index/status in sync, and
review large-file growth, source/test LOC and rule-of-three duplication.
Rebase and rerun affected checks after integration.

Use focused branches from `main`, conventional commits and DCO sign-off.
Every retained unmerged branch needs an open PR or an explicit reason.
After merge, remove only the merged branch and its ephemeral worktree;
do not discard unrelated work. On Windows, keep new worktrees and large
build caches on drive D: through local configuration, never a committed path.
Triage dependency PRs, open issues and failed or flaky CI alongside feature
work. Do not claim a four-gate governor pass from documentation checks alone.
