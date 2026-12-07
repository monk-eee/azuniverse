# Release Azuniverse

The [release workflow](../.github/workflows/release.yml) verifies and packages
workspace releases for `monk-eee/azuniverse`, following Azuifer's checksum,
SPDX SBOM, and signed build-provenance conventions.

## Preview and publish

1. **Preview first:** Run **Release** manually (`workflow_dispatch`) from
   `main` to build a `release-preview` artifact bundle without creating a GitHub
   Release. The workflow runs the docs and file-size audits, audit unit
   tests, and the full 3-OS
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

## crates.io publishing

The GitHub workflow above does not upload to crates.io. GitHub Release
[`v0.2.0`](https://github.com/monk-eee/azuniverse/releases/tag/v0.2.0) is
published; all 15 workspace packages (fourteen libraries and the optional host
binary) are live at `0.1.0` on [crates.io](https://crates.io/users/monk-eee)
with `0.2.0` dry-run verified and awaiting upload via Trusted Publishing. The
stage order below applies to every workspace release. Before approving a
release, confirm the manifest, dependency graph, version pins and changelog at
the selected commit.

| Stage | Publish in this order | Workspace dependencies |
| --- | --- | --- |
| 1 | `azuniverse-bench`, `azuniverse-clock`, `azuniverse-discovery`, `azuniverse-faults`, `azuniverse-http`, `azuniverse-seed`, `azuniverse-store`, `azuniverse-testkit`, `azuniverse-tls`, `azuniverse-trace`, `azuniverse-ui` | None |
| 2 | `azuniverse-runtime`, `azuniverse-identity`, `azuniverse-events` | Runtime needs clock; identity and events need clock and HTTP |
| 3 | [`azuniverse`](../crates/azuniverse) | Direct: clock, discovery, faults, TLS, trace and UI (Stage 1), plus identity and runtime (Stage 2). Transitive: HTTP (Stage 1) via identity. |

### Package checks

Run the [package-input audit](../scripts/audit-packages.py) with Python 3.11+
to check the README, metadata, license copies and dependency versions offline.
This does not inspect Cargo's generated archives or contact the registry.

Run these commands from the workspace root for every package, substituting
its name for `azuniverse-clock`. No registry write credentials are needed.

```sh
cargo metadata --locked --format-version 1 --no-deps
cargo package -p azuniverse-clock --locked --allow-dirty --list
cargo package -p azuniverse-clock --locked --allow-dirty
cargo publish -p azuniverse-clock --registry crates-io --dry-run --locked
```

`--allow-dirty` is for packaging inspection only; run the publish dry run and
any real publish from a clean checkout. Inspect the archive for the intended
README, both license texts (`LICENSE-MIT` and `LICENSE-APACHE`), and only
public inputs. A passing Cargo check alone does not prove that the archive
contains the license texts. If a package lacks either license text or the
intended README, fix the package before approving its upload. Confirm that each
internal path dependency has a registry version matching its own release.
Verifying an archive or running a publish dry run resolves internal
dependencies from crates.io. Stage 2 needs the exact clock and HTTP versions
in the index; Stage 3 also needs the host's other Stage 1 dependencies and the
Stage 2 identity and runtime versions. Do not skip verification to work
around missing registry versions.

### Authenticate and publish

Manual workflow [Publish crates](../.github/workflows/publish-crates.yml) runs
the repository audits and 3-OS Rust checks first, then executes Stages 1 → 2 → 3
inside the protected GitHub `release` environment (`dry_run: true` by default).

- **Bootstrap `0.1.0` with the `monk-eee` account (one-time API token).**
  crates.io requires a crate to exist before Trusted Publishing can be
  configured. For the initial `0.1.0` publish, create a short-lived
  [scoped API token](https://crates.io/settings/tokens/new) with
  **Publish new crates** limited to the 15 `azuniverse*` names. Store it
  temporarily as `CARGO_REGISTRY_TOKEN` in the GitHub `release` environment (or
  inject it locally in your shell; never put it in a command argument, file,
  log, chat, or commit), then run **Publish crates** with
  `auth_mode: bootstrap_token` and `dry_run: false`. Immediately delete
  `CARGO_REGISTRY_TOKEN` from GitHub and revoke the bootstrap token on crates.io
  once `0.1.0` is live.
- **Use [Trusted Publishing](https://crates.io/docs/trusted-publishing) (GitHub
  OIDC) for all subsequent versions.** Once each crate exists, open its
  crates.io **Settings → Trusted Publishing** page and register:
  - Repository owner: `monk-eee`
  - Repository name: `azuniverse`
  - Workflow filename: `publish-crates.yml`
  - Environment: `release`
  Then enable **Enforce Trusted Publishing** to disable API tokens permanently.
  Future releases run **Publish crates** with `auth_mode: oidc` and
  `dry_run: false`; only the `publish` job holds `id-token: write`, and
  `rust-lang/crates-io-auth-action` exchanges OIDC for a 30-minute token that is
  automatically revoked on job completion.

Keep GitHub Releases in [release.yml](../.github/workflows/release.yml) when
adopting `release-plz`; the registry publisher must not create a second GitHub
Release for the same tag.

## Next distribution phases

- **Registry automation:** Adopt `release-plz` after validating the first
  release so downstream products can pin exact registry versions.
- **Host binary distribution:** The host builds from source on `main`, but
  the release workflow packages source, not native binaries. Extend
  [release.yml](../.github/workflows/release.yml) with Azuifer
  `v0.4.0`'s six native target archives (Linux glibc `x86_64-unknown-linux-gnu`
  and `aarch64-unknown-linux-gnu` — required by `seismograph`'s
  `libc::backtrace` — plus macOS and Windows on x64 and ARM64),
  `cargo-binstall` metadata, and a `monk-eee/tap` Homebrew formula. Non-root
  multi-arch Azure Linux `distroless/base` GHCR images labelled
  `MIT OR Apache-2.0` can be offered as an optional distribution.

See [specification §10](specs/azuniverse.md#10-versioning-release-and-publishing)
and [conventions](conventions.md#still-ahead).
