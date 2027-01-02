# Release Azuniverse

The [release workflow](../.github/workflows/release.yml) verifies and packages
workspace releases for `monk-eee/azuniverse`, following Azuifer's checksum,
SPDX SBOM, and signed build-provenance conventions.

## Preview and publish

1. **Check the version:** Confirm `[workspace.package].version` in
   [Cargo.toml](../Cargo.toml), internal `azuniverse-*` path dependency pins
   across every workspace crate, [Cargo.lock](../Cargo.lock), and
   [CHANGELOG.md](../CHANGELOG.md). Run `python packaging/release.py version` to
   verify the workspace version and internal pins offline.
2. **Run a preview of the commit you will tag:** Once it's on `main`, run
   **Release** manually (`gh workflow run release.yml --ref main`). This builds and
   tests every file of the release and publishes nothing. It runs:
   - the docs, file-size, package, script and packaging checks, and the 3-OS
     [reusable Rust gate](../.github/workflows/rust.yml), which uses an Intel Mac
   - a build and smoke test of the `azuniverse` host binary on six native targets,
     each packaged with `LICENSE-MIT` and `LICENSE-APACHE`
   - a check that both Linux archives run on glibc 2.35
   - both Mac archives on one Intel Mac, checking their declared deployment
     targets against macOS 10.12 (Intel) and 11.0 (Apple silicon)
   - on an Apple silicon Mac, the binary from the finished archive and the Rust tests
     that the Intel Mac compiled for it, without the tests in the documentation
   - the [Workbench](workbench-container.md) image built from the two Linux
     archives, with a read-only, non-root smoke test on each architecture

   The `release-preview` bundle adds the workspace source, a Cargo SPDX 2.3 SBOM
   verified against every registry crate in `Cargo.lock`, `SHA256SUMS`, and
   `azuniverse.rb` for Homebrew. The image is in `image-candidate`.

   The preview may wait for an available Apple silicon runner.
   If a job is dropped, choose **Re-run failed jobs**; the finished
   ones are kept. After **Re-run all jobs** it's unclear which files were tested,
   so a tag refuses them. If `main` moves on, you can still tag the previewed commit.
3. **Tag that commit:** Push a tag matching the workspace version (such as
   `v0.2.0`). The tag builds nothing. It fetches the bundle and the image from the
   preview, checks them, signs GitHub build provenance for every file and
   publishes the GitHub Release. It needs no Mac. Versions with a prerelease
   suffix (such as `0.2.0-rc.1`) publish as prereleases.

   It copies the tested OCI index (including BuildKit SBOM and provenance) to GHCR
   as `ghcr.io/monk-eee/azuniverse:<version>`, attests that digest, and promotes it
   to `latest` only after a stable GitHub Release. For the first release, check
   package visibility and anonymous pulls on both platforms before announcing it.
   Verify the published index with
   `gh attestation verify oci://ghcr.io/monk-eee/azuniverse@sha256:<digest> --repo monk-eee/azuniverse`.
4. **Update the family table:** After publishing, update
   [family.toml](family.toml) and [regenerate the docs](../CONTRIBUTING.md#family-table).
   Track the released tag separately from the version in the workspace manifest.

The tag's run fails without publishing if:

- the tag doesn't match `Cargo.toml`, or the commit isn't on `main`
- no preview of that exact commit passed; pull requests and forks don't count
- all jobs of the preview were rerun after it had uploaded its files
- a file doesn't match the SHA-256 digest GitHub recorded for it, `SHA256SUMS`, or
  the version
- the version is already released, or its image exists with a different build.
  Rerunning a tag that stopped between the image and the release still works. If
  only the `latest` job failed, rerun the failed jobs. It never moves `latest` back
  to an older version
- the preview's files have expired. GitHub keeps them for 90 days. Run a new
  preview of that commit, then rerun the failed job:
  `gh workflow run release.yml --ref vX.Y.Z` previews a commit that is already
  tagged.

Verify any downloaded release artifact from the public repository:

```sh
sha256sum --check SHA256SUMS
gh attestation verify azuniverse-<version>-<target>.tar.gz --repo monk-eee/azuniverse
gh attestation verify azuniverse-<version>-src.tar.gz --repo monk-eee/azuniverse
```

GitHub build-provenance attestations are not operating-system code signatures.
They name the release workflow, the tag and its commit. The files were compiled by
the preview of that same commit, which the release page links to.

## Host binary distribution

The [release workflow](../.github/workflows/release.yml) builds and packages the
optional [`azuniverse`](../crates/azuniverse) host binary natively for six
targets using [packaging/release.py](../packaging/release.py):

| Target triple | Runner | Archive format | Notes |
| --- | --- | --- | --- |
| `x86_64-unknown-linux-gnu` | `ubuntu-22.04` | `.tar.gz` | glibc 2.35 or newer, such as Ubuntu 22.04 or Debian 12; `seismograph`'s `libc::backtrace` needs glibc |
| `aarch64-unknown-linux-gnu` | `ubuntu-22.04-arm` | `.tar.gz` | The same as x86-64 |
| `x86_64-apple-darwin` | `macos-15-intel` | `.tar.gz` | macOS Intel |
| `aarch64-apple-darwin` | `macos-15-intel`, tested on `macos-15` | `.tar.gz` | macOS Apple Silicon |
| `x86_64-pc-windows-msvc` | `windows-2025` | `.zip` | Windows x64 |
| `aarch64-pc-windows-msvc` | `windows-11-arm` | `.zip` | Windows ARM64 |

Each archive is deterministic (`mtime=0` for `.tar.gz`, fixed DOS timestamp for
`.zip`) and contains the host executable (`azuniverse` or `azuniverse.exe`)
alongside `LICENSE-MIT` and `LICENSE-APACHE`.

`azuniverse.exe` carries a Windows version resource, which code signing and
Windows security tools read. The [build script](../crates/azuniverse/build.rs)
embeds it for Windows targets only, using
[`winresource`](https://crates.io/crates/winresource) and the resource compiler of
the Windows SDK. It takes the file and product versions from the crate version and
the company and copyright from `LICENSE-MIT`, so they can't drift. The
[`version_resource` test](../crates/azuniverse/tests/version_resource.rs) reads
them back from the built executable in the Windows leg of the Rust gate. To check
a downloaded executable, run `(Get-Item azuniverse.exe).VersionInfo | Format-List`
in PowerShell.

- **`cargo-binstall`:** [`crates/azuniverse/Cargo.toml`](../crates/azuniverse/Cargo.toml)
  declares `[package.metadata.binstall]` pointing at the tagged GitHub Release
  archives (`.tar.gz` by default, `.zip` overrides for both Windows MSVC
  targets). Install the prebuilt binary with:

  ```sh
  cargo binstall azuniverse
  ```

- **Homebrew formula generation:** [packaging/homebrew.py](../packaging/homebrew.py)
  renders a deterministic `azuniverse.rb` formula targeting `monk-eee/tap` from
  `SHA256SUMS`, `crates/azuniverse/Cargo.toml` (`description`), and root
  `Cargo.toml` (`license = "MIT OR Apache-2.0"` → `license any_of: ["MIT", "Apache-2.0"]`),
  covering macOS ARM64/Intel and Linux ARM64/Intel archives with SHA-256
  checksums and a `test do` block asserting `azuniverse --version`. The release
  bundle attaches `azuniverse.rb`. Homebrew installs from the
  [tap formula](https://github.com/monk-eee/homebrew-tap/blob/main/Formula/azuniverse.rb),
  not directly from the release asset. Check both before announcing an update.

Run the packaging unit tests locally with stdlib Python 3.11+:

```sh
python -m unittest discover -s packaging -p "test_*.py"
```

### Update the Homebrew tap

For a stable release, wait for the release workflow to finish successfully,
including the Apple silicon tests. Compare the published formula with the
tap and check all four archive URLs and digests against the release's
`SHA256SUMS`. If the tap is behind, submit the verified formula as
`Formula/azuniverse.rb` in [monk-eee/homebrew-tap](https://github.com/monk-eee/homebrew-tap).
Do not overwrite a newer version. For example, the
[v0.3.3 release](https://github.com/monk-eee/azuniverse/releases/tag/v0.3.3)
needed a [separate tap update](https://github.com/monk-eee/homebrew-tap/commit/a01c2f7044ea4433dbf5346c210e00a54a826b16).

After the tap update lands, verify an existing installation with `brew update`,
`brew upgrade monk-eee/tap/azuniverse` and `azuniverse --version`. For a new
installation, use `brew install monk-eee/tap/azuniverse` instead of `brew upgrade`.

## crates.io publishing

The GitHub workflow above does not upload to crates.io. The
[workspace packages](../README.md#crates) (the libraries and the optional host
binary) are published on [crates.io](https://crates.io/users/monk-eee) via GitHub OIDC
Trusted Publishing. The stage order below applies to every workspace release.
Before approving a release, confirm the manifest, dependency graph, version
pins and changelog at the selected commit.

| Stage | Publish in this order | Workspace dependencies |
| --- | --- | --- |
| 1 | `azuniverse-bench`, `azuniverse-clock`, `azuniverse-discovery`, `azuniverse-faults`, `azuniverse-http`, `azuniverse-trace`, `azuniverse-ui` | None |
| 2 | `azuniverse-runtime`, `azuniverse-testkit` | Runtime needs clock; testkit needs discovery |
| 3 | `azuniverse-seed`, `azuniverse-store`, `azuniverse-tls`, `azuniverse-identity`, `azuniverse-events` | Seed needs discovery and runtime; store, TLS and identity need runtime; identity and events also need clock and HTTP |
| 4 | [`azuniverse`](../crates/azuniverse) | Direct: clock, discovery, faults, trace and UI (Stage 1), runtime (Stage 2), identity, seed and TLS (Stage 3). Transitive: HTTP (Stage 1) via identity. |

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
dependencies from crates.io. Stage 2 needs the exact clock and discovery versions in the index,
Stage 3 also the runtime and HTTP versions, and Stage 4 all of the host's
dependencies. Do not skip verification to work
around missing registry versions.

### Authenticate and publish

Manual workflow [Publish crates](../.github/workflows/publish-crates.yml) runs
the repository audits, then executes Stages 1 → 2 → 3 → 4 in the GitHub `release`
environment (`dry_run: true` by default).

- **To publish, wait for the tag's Release run to finish**, then start the
  workflow from that tag: `gh workflow run publish-crates.yml --ref vX.Y.Z -f dry_run=false`.
  It doesn't repeat the Rust checks. It stops unless the tag matches
  `Cargo.toml`, the commit is on `main`, and a successful Release run was started
  by pushing that tag at that commit. Previews don't count.
- **A dry run** can start from any branch and runs the full 3-OS Rust checks.

- **Use [Trusted Publishing](https://crates.io/docs/trusted-publishing) (GitHub
  OIDC) for current releases.** The workspace packages were bootstrapped in
  [the initial release](../CHANGELOG.md#010---2026-12-07); do not use
  `auth_mode: bootstrap_token` to update them. For a crate that already exists,
  open its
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

### Trusted Publishing across the family

Every family crate on crates.io publishes from its own repository's
`publish-crates.yml`, whose `auth_mode` defaults to `oidc`. The bootstrap
`CARGO_REGISTRY_TOKEN` secrets of the first six repositories were deleted on
2026-12-31. Azforge joined crates.io with 0.1.7 on 2027-01-02 through a
bootstrap token, and its Trusted Publishing entry was registered the same day;
the bootstrap secret still in Azforge's `release` environment is no longer
needed and is removed only at the owner's request.
Check these entries on each crate's crates.io **Settings → Trusted Publishing**
page before a release; if the environment differs, the sign-in fails with "No
Trusted Publishing config found".

| Repository | Crates | Environment |
| --- | --- | --- |
| [`azuniverse`](https://github.com/monk-eee/azuniverse) | the 15 [workspace packages](../README.md#crates) | `release` |
| [`azuifer`](https://github.com/monk-eee/azuifer) | `azuifer`, `azuifer-core`, `azuifer-blob`, `azuifer-queue`, `azuifer-table`, `azuifer-files` | `crates-io` |
| [`azcipher`](https://github.com/monk-eee/azcipher) | `azcipher-wire`, `azcipher-crypto`, `azcipher-store`, `azcipher-cert`, `azcipher-server` | `release` |
| [`azbus`](https://github.com/monk-eee/azbus) | `azbus-amqp`, `azbus` | `release` |
| [`azguard`](https://github.com/monk-eee/azguard) | `azguard-oidc`, `azguard` | `release` |
| [`azcrate`](https://github.com/monk-eee/azcrate) | `azcrate-oci`, `azcrate` | `release` |
| [`azforge`](https://github.com/monk-eee/azforge) | `azforge` | `release` |

Each entry uses repository owner `monk-eee`, that repository's name and
workflow filename `publish-crates.yml`.

`auth_mode: bootstrap_token` exists only to create a crate that isn't on
crates.io yet, because Trusted Publishing needs the crate to exist. Create a
short-lived token scoped to that crate, store it as `CARGO_REGISTRY_TOKEN` in
the repository's environment, publish once, register Trusted Publishing for the
new crate, then delete the secret and revoke the token.

## Next distribution phases

- **Registry automation:** `release-plz` is not active yet. Automating the
  platform release does not change the separate PRs that update exact pins in
  each product.
- **Homebrew tap sync:** The tap is live. Automate the
  [separate update](#update-the-homebrew-tap) after verified stable releases.
- **Workbench image:** The [non-root host image](workbench-container.md)
  uses a digest-pinned Debian slim base and the native Linux release
  binaries. Product images are distributed separately.

See [specification §10](specs/azuniverse.md#10-versioning-release-and-publishing)
and [conventions](conventions.md#still-ahead).
