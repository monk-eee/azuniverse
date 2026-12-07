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
| Dual licensing & DCO sign-off | [MIT](../LICENSE-MIT), [Apache-2.0](../LICENSE-APACHE), [Contributing](../CONTRIBUTING.md) |
| Private security & conduct reporting | [Security](../SECURITY.md), [Conduct](../CODE_OF_CONDUCT.md) |
| LF line endings & ignore rules | [Attributes](../.gitattributes), [Ignore rules](../.gitignore) |
| Pinned Rust 2024 toolchain & formatting | [Toolchain](../rust-toolchain.toml), [Formatting](../rustfmt.toml) |
| Cargo workspace, MSRV `1.100`, strict lints & lockfile | [Root manifest](../Cargo.toml), [ADR-0003](adr.d/0003-workspace-and-clock-crate.md) |
| Public-source dependency & license policy | [deny.toml](../deny.toml) |
| Portable stdlib docs/ADR, file-size & package-input audits | [Docs audit](../scripts/audit-docs.py), [File-size audit](../scripts/audit-file-size.py), [Package audit](../scripts/audit-packages.py), [Tests](../scripts/test_audits.py) |
| Isolated pre-commit hooks | [Hook configuration](../.pre-commit-config.yaml) |
| 3-OS CI, reusable Rust gate, `cargo-deny` & LLVM coverage | [Repository CI](../.github/workflows/ci.yml), [Reusable Rust](../.github/workflows/rust.yml) |
| Release verification, SPDX SBOM, checksums & provenance | [Release workflow](../.github/workflows/release.yml), [Release guide](releases.md) |
| Nightly scoped mutation testing (`--shard 0/1`) | [Nightly quality](../.github/workflows/quality.yml) |
| Grouped GitHub Actions & weekly Cargo Dependabot updates | [Dependabot](../.github/dependabot.yml) |
| PR checklist & multi-agent governor extension | [PR template](../.github/PULL_REQUEST_TEMPLATE.md), [Governor](../.github/governor.md) |
| Conventional commits & changelog | [Contributing](../CONTRIBUTING.md), [Changelog](../CHANGELOG.md) |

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

All 15 workspace packages are on `main` at `0.2.0` and tagged as
[`v0.2.0`](https://github.com/monk-eee/azuniverse/releases/tag/v0.2.0) on
GitHub Releases ([ADR-0011](adr.d/0011-v020-downstream-adoption-contracts.md)):
fourteen libraries and the optional `azuniverse` host binary (see the
[crate matrix](../README.md#crates)). All 15 packages are published at `0.1.0`
on crates.io, with `0.2.0` dry-run verified and awaiting crates.io upload once
OIDC Trusted Publishing is registered.

1. **Downstream `0.2.0` adoption and verification:** Azuifer and Azcipher have
   begun phased `0.1.0` adoption; verify full `0.2.0` adoption once `0.2.0` is
   published on crates.io. The five-SDK `DefaultAzureCredential`
   managed-identity spike in
   [ADR-0007](adr.d/0007-identity-crate.md#verification-criteria) remains open.
2. **Trusted Publishing, crates.io `0.2.0` publish & host binary distribution:**
   Register crates.io Trusted Publishing (GitHub OIDC) for `publish-crates.yml`
   on each published crate, publish `0.2.0` to crates.io, adopt `release-plz`
   automation, and package the host for native distribution. See
   [Releases](releases.md).
3. **Optional fuzzing & separate MSRV lane:** Add Bolero fuzz targets for wire/protocol
   parsers and split MSRV CI once `rust-version` diverges from the pinned
   development toolchain.
