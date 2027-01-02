# Azuifer convention adoption

Reference: [Azuifer `v0.4.0` (`50c873c`)](https://github.com/monk-eee/azuifer/tree/50c873c82b95432bc7d24f5323f54ca3b3259294).
Azuniverse shares Azuifer `v0.4.0`'s contributor rules, Rust workspace hygiene,
Microsoft Oxidizer platform stack (`arty`, `anyspawn`, `tick`, `data_privacy`,
`observed`, `rallocator`, `seismograph`, ring-only `fetch`, `seatbelt`,
`uniflight`, `ohno`, `fundle`), audit tooling, and CI/release discipline while
keeping Azure service semantics out of the platform core.

## Active conventions

| Azuifer convention | Azuniverse source of truth |
| --- | --- |
| README layout, badges & honest status | [README](../README.md) |
| Engineering & safety rules | [AGENTS.md](../AGENTS.md) |
| Onboarding & contributor workflow | [Onboarding](../ONBOARDING.md), [Contributing](../CONTRIBUTING.md) |
| Spec plus indexed, verifiable ADRs | [Specification](specs/azuniverse.md), [ADR index](adr.d/README.md) |
| Default port blocks | [Port registry](../README.md#port-registry) |
| Dual licensing & DCO sign-off | [MIT](../LICENSE-MIT), [Apache-2.0](../LICENSE-APACHE), [Contributing](../CONTRIBUTING.md) |
| Private security & conduct reporting | [Security](../SECURITY.md), [Conduct](../CODE_OF_CONDUCT.md) |
| LF line endings & ignore rules | [Attributes](../.gitattributes), [Ignore rules](../.gitignore) |
| Pinned Rust 2024 toolchain & formatting | [Toolchain](../rust-toolchain.toml), [Formatting](../rustfmt.toml) |
| Cargo workspace, MSRV `1.101`, strict lints & lockfile | [Root manifest](../Cargo.toml), [ADR-0003](adr.d/0003-workspace-and-clock-crate.md) |
| Public-source dependency & license policy | [deny.toml](../deny.toml) |
| Portable stdlib docs/ADR, file-size & package-input audits | [Docs audit](../scripts/audit-docs.py), [File-size audit](../scripts/audit-file-size.py), [Package audit](../scripts/audit-packages.py), [Tests](../scripts/test_audits.py) |
| Isolated pre-commit hooks | [Hook configuration](../.pre-commit-config.yaml) |
| 3-OS CI, reusable Rust gate, `cargo-deny` & LLVM coverage | [Repository CI](../.github/workflows/ci.yml), [Reusable Rust](../.github/workflows/rust.yml) |
| Release verification, SPDX SBOM, checksums & provenance | [Release workflow](../.github/workflows/release.yml), [Release guide](releases.md) |
| Nightly scoped mutation testing (`--shard 0/1`) | [Nightly quality](../.github/workflows/quality.yml) |
| Bolero parser fuzzing & property tests | [Nightly quality](../.github/workflows/quality.yml), [clock](../crates/azuniverse-clock/tests/fuzz_parsers.rs), [trace](../crates/azuniverse-trace/tests/fuzz_parsers.rs), [identity](../crates/azuniverse-identity/tests/fuzz_parsers.rs), [testkit](../crates/azuniverse-testkit/tests/fuzz_parsers.rs) |
| Grouped GitHub Actions & weekly Cargo Dependabot updates | [Dependabot](../.github/dependabot.yml) |
| PR checklist & multi-agent governor extension | [PR template](../.github/PULL_REQUEST_TEMPLATE.md), [Governor](../.github/governor.md) |
| Conventional commits & changelog | [Contributing](../CONTRIBUTING.md), [Changelog](../CHANGELOG.md) |

Family versions live in one place. The [family table](../README.md#the-az-family)
is generated from [`family.toml`](family.toml), and product READMEs link to it
instead of copying sibling versions: they list the family without versions and
name a sibling release only as test evidence
([Contributing](../CONTRIBUTING.md#family-table)).

## Deliberate differences from Azuifer

- **No service semantics:** Azuifer's storage conformance manifests, wire
  discrepancy ledger, SDK probes, and storage dependencies stay in Azuifer.
- **Portable Cargo caching:** No committed Windows-only `.cargo/config.toml`
  target path; contributors set `CARGO_TARGET_DIR` locally.
- **Source-size policy:** Uses the `1,000–1,999`-line informational watch band,
  `2,000`-line hard ceiling, and large-file growth alerts rather than an
  800-line cliff.
- **Fixed mutation sharding:** [quality.yml](../.github/workflows/quality.yml)
  uses `cargo-mutants` 27.1.0's 0-indexed `--shard 0/1` (fixing Azuifer's
  `1/1` default).
- **Concise Code of Conduct:** Keeps Azuifer's standards and private reporting
  path without duplicating the full boilerplate text.

## Still ahead

The [workspace packages](../README.md#crates) are published on
[crates.io](https://crates.io/users/monk-eee) via GitHub OIDC Trusted Publishing.
[GitHub Releases](https://github.com/monk-eee/azuniverse/releases/latest)
provides the native host binary archives and `azuniverse.rb`; the
[family table](../README.md#the-az-family) summarizes distribution channels for the latest release
([ADR-0011](adr.d/0011-v020-downstream-adoption-contracts.md),
[ADR-0012](adr.d/0012-modern-lightweight-azuniverse-ui.md)).

1. **Remaining downstream adoption:** The [family table](../README.md#the-az-family)
   tracks current crate pins. The six Rust products support opt-in discovery
   through `AZUNIVERSE_ADMIN_URL`; Azredit, a Redis fork, doesn't. Use the
   [local stack guide](local-stack.md) for a standalone setup. The five-SDK `DefaultAzureCredential`
   managed-identity spike passes across .NET, Python, JavaScript, Java, and Go
   ([ADR-0007](adr.d/0007-identity-crate.md#verification-criteria)).
2. **External release automation:** Adopt `release-plz` automation and
   `monk-eee/homebrew-tap` auto-sync (6-target native host binary packaging,
   `cargo-binstall` metadata, and `azuniverse.rb` formula generation are active
   in [release.yml](../.github/workflows/release.yml); see
   [Releases](releases.md)).
3. **Separate MSRV CI lane:** Split a dedicated MSRV check job once
   `rust-version` diverges from the pinned development toolchain (Bolero
   parser fuzz targets and nightly fuzzing in
   [quality.yml](../.github/workflows/quality.yml) are active).
