# Release Azuniverse

The [release workflow](../.github/workflows/release.yml) verifies and packages
workspace releases for `monk-eee/azuniverse`, following Azuifer's checksum,
SPDX SBOM, and signed build-provenance conventions.

## Preview and publish

1. **Preview first:** Run **Release** manually (`workflow_dispatch`) from
   `main` to build a `release-preview` artifact bundle without creating a GitHub
   Release. The workflow runs all repository audits and the full 3-OS
   [reusable Rust gate](../.github/workflows/rust.yml) first.
2. **Check the version:** Confirm `[workspace.package].version` in
   [Cargo.toml](../Cargo.toml), [Cargo.lock](../Cargo.lock), and
   [CHANGELOG.md](../CHANGELOG.md).
3. **Tag and publish:** Push a tag matching the workspace version (such as
   `v0.1.0`). A tag/manifest mismatch fails the workflow immediately. On a valid
   tag, the workflow packages the workspace source tarball, both license texts
   (`LICENSE-MIT`, `LICENSE-APACHE`), a Cargo SPDX 2.3 SBOM verified against
   every registry crate in `Cargo.lock`, and `SHA256SUMS`, signs GitHub build
   provenance for every artifact, and publishes the GitHub Release. Versions
   with a prerelease suffix (such as `0.1.0-rc.1`) publish as prereleases.

Verify any downloaded release artifact from the public repository:

```sh
sha256sum --check SHA256SUMS
gh attestation verify azuniverse-<version>-src.tar.gz --repo monk-eee/azuniverse
```

GitHub build-provenance attestations are not operating-system code signatures.

## Next distribution phases

- **crates.io (`v0.1.0`+):** Publish `azuniverse-*` crates in dependency order
  (starting with leaf crates like `azuniverse-clock`) via `release-plz` so
  downstream products can pin exact registry versions instead of git tags.
- **Host binary & container (`v0.3.0`+):** Once the `azuniverse` host binary
  exists, extend [release.yml](../.github/workflows/release.yml) with Azuifer
  `v0.4.0`'s six native target archives (Linux glibc `x86_64-unknown-linux-gnu`
  and `aarch64-unknown-linux-gnu` — required by `seismograph`'s
  `libc::backtrace` — plus macOS and Windows on x64 and ARM64),
  `cargo-binstall` metadata, `monk-eee/tap` Homebrew formula, and non-root
  multi-arch Azure Linux `distroless/base` GHCR images labelled
  `MIT OR Apache-2.0`.

See [specification §10](specs/azuniverse.md#10-versioning-release-and-publishing)
and [conventions](conventions.md#still-ahead).
