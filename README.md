# Azuniverse

[Onboarding](ONBOARDING.md) | [Contributing](CONTRIBUTING.md) | [Engineering rules](AGENTS.md) | [Specification](docs/specs/azuniverse.md) | [Decisions](docs/adr.d/README.md)

![Azuniverse logo](assets/azuniverse_logo.jpg)

The shared Rust foundation for the `az*` emulator family: common runtime,
clock, persistence plumbing, identity, recordings and development tooling.
Products implement their own Azure service semantics and remain independently
runnable. Azuniverse is not itself an Azure service emulator or a product monorepo.

> Personal open-source project. Not affiliated with, endorsed by, or supported
> by Microsoft. "Azure" and service names describe compatibility only.

## Status

**Repository foundation; no platform crates, host executable or published
releases yet.** The [v0.1.0-v0.4.0 specification](docs/specs/azuniverse.md)
describes the target, not working features.

[Azuifer](https://github.com/monk-eee/azuifer) is the reference for engineering
and repository conventions. See the [adoption record](docs/conventions.md)
for what is present, deliberately different, or still pending. No Azuifer or
Azcipher code has been changed by this bootstrap.

## Intended family

| Repository | Responsibility |
| --- | --- |
| [Azuniverse](https://github.com/monk-eee/azuniverse) | Shared libraries, optional host and reusable tooling |
| [Azuifer](https://github.com/monk-eee/azuifer) | Azure Storage emulator |
| [Azcipher](https://github.com/monk-eee/azcipher) | Azure Key Vault emulator |

These are intended dependency relationships, not an assertion that either
product already uses Azuniverse. Product upgrades will use exact version pins
and independently reviewed extraction PRs.

## Working locally

Start with [onboarding](ONBOARDING.md). Current checks need only Python 3.10+
in an isolated environment; they need no Azure account, private feed or Rust
installation. [Contributing](CONTRIBUTING.md#validation) owns the commands.
The [repository CI](.github/workflows/ci.yml) runs those checks on Linux, macOS
and Windows when this checkout is hosted on GitHub.

The [reusable Rust workflow](.github/workflows/rust.yml),
[toolchain pin](rust-toolchain.toml), [format settings](rustfmt.toml) and
[dependency policy](deny.toml) prepare for the first extraction. They do not
constitute a tested Cargo workspace. There is intentionally no placeholder
crate, successful no-op Rust job, download command or installation claim.

## Design and delivery

Read the [platform specification](docs/specs/azuniverse.md) and
[ADR index](docs/adr.d/README.md) before proposing a boundary.
Extract working product behavior one crate at a time; do not build speculative
frameworks or move service logic into the core. The first intended extraction
is the clock. Persistence extraction and the writer/read-pool upgrade are
separate changes.

## License and participation

Licensed under either [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your
option (`MIT OR Apache-2.0`). Retain upstream notices when moving product code.
Contributions require DCO sign-off; see [Contributing](CONTRIBUTING.md).
Participation follows the [Code of Conduct](CODE_OF_CONDUCT.md).
Report vulnerabilities privately using the [security policy](SECURITY.md).
