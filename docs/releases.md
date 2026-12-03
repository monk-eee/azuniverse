# Release plan

**No release artifacts or packages exist from this foundation.** This page
records the prerequisites for adopting Azuifer's distribution conventions
and the platform specification's crate publishing model.

## Crates first

Use SemVer with exact product pins. During `0.x`, minor versions may break;
patch versions must not. Declare and test an MSRV for each release.
The planned release-plz workflow must derive the changelog from conventional
commits and publish dependencies before dependent crates. Registry packages
must not depend on Git-only packages. Reserve names intentionally rather
than publishing empty crates.

Every package must declare `MIT OR Apache-2.0`, repository and readme metadata.
Retain source notices when extracting Azuifer code. Link extraction releases
to downstream behavior-preservation evidence and a rollback version.

## Host distribution, when implemented

Follow Azuifer's six-target archive pattern: Linux, macOS and Windows on x64
and ARM64. Validate a real host executable before packaging it. Test Linux
portability and upgrades rather than assuming compilation proves either.

Tagged releases must match Cargo versions and pass merge/downstream gates
before publication. Provide both license texts, checksums, a complete Cargo
SBOM and signed build provenance. Verify SBOM coverage against the lockfile.
Attestations are not macOS notarization or Windows Authenticode signatures.

Plan cargo-binstall metadata, a Homebrew formula/tap and non-root
multi-architecture GHCR images when a host exists. Container license labels
must say `MIT OR Apache-2.0`. A manual preview should produce inspectable
artifacts without publishing images or packages; publishing permissions
belong only in dedicated jobs.

## Before enabling publication

- Confirm the personal-project disclaimer and applicable project approvals.
- Configure protected tags and least-privilege publishing credentials or
  trusted publishing, without committing secrets.
- Exercise a preview and artifact/checksum/SBOM/provenance verification.
- Require the relevant downstream compatibility checks and upgrade evidence.
- Add install commands and release badges only after their targets exist.

See the [specification](specs/azuniverse.md#10-versioning-release-and-publishing)
and [adoption gaps](conventions.md#pending-before-platform-code-or-release).
