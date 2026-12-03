# Onboarding to Azuniverse

## First-day mental model

This repository is the intended shared foundation beneath the `az*` emulator
family, not another emulator. Azuifer owns Storage behavior; Azcipher owns
Key Vault behavior. Each product must remain a standalone binary even when
Azuniverse eventually offers an optional host.

**Today there is no platform runtime to start.** This checkout contains the
specification, repository rules, audit scripts, CI definitions, artwork and a
Cargo workspace with one library crate, [`azuniverse-clock`](crates/azuniverse-clock).
No product consumes it yet, and the other planned crates do not exist.
Read [README](README.md#status) before interpreting the architecture artwork
or roadmap as a support claim.

## Read in this order

1. [README](README.md): scope, family and current status.
2. [Specification](docs/specs/azuniverse.md): intended contracts and phased delivery.
3. [Convention adoption record](docs/conventions.md): which Azuifer practices
   are active and which need actual platform code.
4. [ADR index](docs/adr.d/README.md): decisions, review status and verification criteria.
5. [Contributing](CONTRIBUTING.md#validation): isolated local setup and runnable checks.
6. [AGENTS.md](AGENTS.md): engineering and safety constraints for people and agents.

## Where to start

| Area | Source |
| --- | --- |
| Target architecture and extraction sequence | [Platform specification](docs/specs/azuniverse.md) |
| Architecture rationale | [Decision records](docs/adr.d/README.md) |
| Local Markdown and ADR validation | [Docs audit](scripts/audit-docs.py) |
| Source-size watch band and ceiling | [File-size audit](scripts/audit-file-size.py) |
| Audit regressions | [Script tests](scripts/test_audits.py) |
| Clock crate and its tests | [azuniverse-clock](crates/azuniverse-clock), [ADR-0003](docs/adr.d/0003-workspace-and-clock-crate.md) |
| Current cross-platform checks | [Repository CI](.github/workflows/ci.yml) |
| Cargo fmt/clippy/test/deny gate, called from repository CI | [Reusable Rust workflow](.github/workflows/rust.yml) |
| Release prerequisites, not installation instructions | [Release plan](docs/releases.md) |

The audit tools and the Cargo workspace's tests are the only executable
entry points at this stage. They need no Azure credentials, cloud services or
private feeds. Follow [Contributing](CONTRIBUTING.md#validation) to run them;
there is no deployment environment, running admin endpoint or published
package to configure.

## First contribution

Review a proposed ADR against the specification, fix a documentation gap, or
add a regression for an audit behavior. For platform work, first identify the
working Azuifer implementation and the behavior-preservation evidence required
by [the extraction plan](docs/specs/azuniverse.md#12-azuifer-extraction-plan).
Do not create all planned crates as empty scaffolding.

The reference material is the public
[Azuifer repository](https://github.com/monk-eee/azuifer) at the revision
recorded in [the adoption record](docs/conventions.md). Enterprise wikis,
tenant access and private organizational knowledge are not prerequisites.
