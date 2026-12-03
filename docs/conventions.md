# Azuifer convention adoption

Reference: [Azuifer revision 1cfb1c0](https://github.com/monk-eee/azuifer/tree/1cfb1c0368d561f20471798c17501e96d94a3efc).
The baseline was inspected locally, including unmodified contributor docs,
Cargo metadata, audit tooling, governance, CI and release definitions.
This is a scoped adaptation, not a claim that every reference feature exists here.

## Adopted now

| Azuifer convention | Azuniverse source of truth |
| --- | --- |
| README navigation and honest support claims | [README](../README.md) |
| Human/agent engineering rules; minimal code, typed boundaries, structured errors | [AGENTS.md](../AGENTS.md) |
| First-day guide and contributor workflow | [Onboarding](../ONBOARDING.md), [Contributing](../CONTRIBUTING.md) |
| Spec plus indexed, verifiable ADRs | [Specification](specs/azuniverse.md), [ADR index](adr.d/README.md) |
| Dual licensing and DCO contributions | [MIT](../LICENSE-MIT), [Apache-2.0](../LICENSE-APACHE), [Contributing](../CONTRIBUTING.md) |
| Security reporting and participation policy | [Security](../SECURITY.md), [Conduct](../CODE_OF_CONDUCT.md) |
| LF text and ignored build/local outputs | [Attributes](../.gitattributes), [Ignore rules](../.gitignore) |
| Pinned Rust 2024 development baseline | [Toolchain](../rust-toolchain.toml), [Formatting](../rustfmt.toml) |
| Cargo workspace with inherited metadata, MSRV, lints and committed lockfile | [Root manifest](../Cargo.toml), [ADR-0003](adr.d/0003-workspace-and-clock-crate.md) |
| Public-source dependency and license policy | [deny.toml](../deny.toml) |
| Stdlib-only portable documentation/ADR audits and regressions | [Docs audit](../scripts/audit-docs.py), [Tests](../scripts/test_audits.py) |
| Informational large-file review and hard ceiling | [File-size audit](../scripts/audit-file-size.py) |
| Isolated local pre-commit hooks | [Hook configuration](../.pre-commit-config.yaml) |
| Cross-platform CI, SHA-pinned actions, read-only default permissions | [Repository CI](../.github/workflows/ci.yml) |
| Fmt/clippy/test/dependency CI, called from repository CI | [Reusable Rust workflow](../.github/workflows/rust.yml) |
| Grouped GitHub Actions and weekly Cargo minor/patch maintenance | [Dependabot](../.github/dependabot.yml) |
| Evidence-focused PR checklist and governor extension | [PR template](../.github/PULL_REQUEST_TEMPLATE.md), [Governor](../.github/governor.md) |
| Conventional commits and unreleased changelog | [Contributing](../CONTRIBUTING.md), [Changelog](../CHANGELOG.md) |

"Adopted" means files and rules are present, not that hosted settings are
configured or every prepared toolchain has been exercised. Repository CI now
calls the Rust workflow for the workspace; no hosted run is claimed here.

## Deliberate adaptations

- No Azuifer service manifests, wire ledgers, SDK probes, storage dependency
  tree or operation counts: those belong to the emulator, not the platform.
- No copy of Azuifer's machine-specific Cargo target directory. Contributors
  choose local caches; builds and CI remain portable.
- Replace the old 800-line rule and the draft specification's 1,500-line ceiling
  with the current 1,000-1,999 informational band and 2,000-line hard ceiling.
  Growth alerts prompt responsibility review, not threshold-driven fragmentation.
- Keep MSRV separate from the development toolchain. The workspace declares
  MSRV 1.100, equal to the 1.100.0 development pin, so one toolchain run
  covers both; a separate MSRV job is needed once they diverge.
- Keep the documentation audit's generic link/anchor/ADR behavior, not its
  product-specific conformance assertions. Adapted functions retain attribution
  in the [script](../scripts/audit-docs.py).
- Use a concise participation policy instead of copying the entire covenant.
- Do not duplicate the installed multi-agent coordination framework.

## Pending before platform code or release

These are explicit delivery prerequisites, not silently passing jobs:

1. **First crate:** done for the clock in
   [ADR-0003](adr.d/0003-workspace-and-clock-crate.md): Cargo workspace,
   inherited metadata, MSRV, lints, lockfile, repository CI calling the Rust
   gate and weekly grouped Cargo minor/patch Dependabot updates (major bumps
   remain separately reviewed). Internal platform dependencies use exact
   versions with a path, as `azuniverse-runtime` does for `azuniverse-clock`
   (`=0.1.0`, [ADR-0004](adr.d/0004-runtime-crate.md)). Still pending: the
   remaining planned crates; the [ADR index](adr.d/README.md) records which
   extractions have landed.
2. **Downstream evidence:** design real Azuifer and Azcipher builds/tests
   against each platform PR. Test the changed crates, not a product's unchanged
   dependency graph. Define behavior for products not yet consuming the
   platform explicitly; do not label a skipped consumer as compatible.
3. **Test strength:** add coverage reporting, bounded Bolero fuzz smoke tests,
   scoped nightly mutation campaigns, corpora and deterministic regressions
   when there are actual Rust targets. Confirm the installed cargo-mutants
   shard contract before enabling it; the supplied platform draft requests
   `0/1`, whereas the reference workflow says `1/1`.
4. **Publishing:** implement and exercise release-plz, publishable crate ordering,
   native artifacts, SBOM/checksum/provenance validation, cargo-binstall,
   GHCR and Homebrew only as code becomes releasable. See [the release plan](releases.md).
5. **Repository hosting:** initialize/connect Git intentionally, then enable
   Actions, private vulnerability reporting, required checks and tag protection.
   Local files do not configure hosted branch protection, guarantee DCO
   enforcement, or prove that any CI run passed.

There are no release, Docker, SDK-language dependency, nightly or deployment
jobs yet because their required inputs do not exist. The supplied roadmap
remains the delivery target; this foundation does not complete v0.1.0.
