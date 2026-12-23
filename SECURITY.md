# Security policy

## Private reporting

Use [GitHub's private vulnerability reporting form](https://github.com/monk-eee/azuniverse/security/advisories/new)
for suspected vulnerabilities in Azuniverse. Do not disclose a security issue in
a public issue or pull request.

Include the affected crate or revision, the observed impact, and a minimal
synthetic reproduction. Remove tokens, account keys, SAS signatures, secret
values, private keys, real account names, and identifying data from attachments.

## Scope and support

Azuniverse crates and planned local services are for local development and
testing, not exposure to untrusted networks or production authentication. Report
product-specific vulnerabilities to the relevant product maintainers.

## Security invariants

- Bind listeners to loopback (`127.0.0.1`) by default; non-loopback binds,
  faults, remote UI access, outbound integrations, and destructive operations
  require explicit opt-in.
- Refuse admin requests that another website sends. On loopback, answer only
  loopback names and names the operator added. Listeners on other addresses
  also answer IP addresses, single-label names and private suffixes. This is
  not authentication: anyone who can reach such a listener can use its whole
  admin API.
- Sanitize recordings and logs before writing: never emit raw bearer tokens,
  account keys, SAS signatures, or private keys.
- Refuse symlinks and path traversal in seed and storage directories.
- Bound request bodies, buffers, channels, and file reads; never use `unsafe`
  Rust.

## Release verification

The [release workflow](.github/workflows/release.yml) checks that the SPDX 2.3
SBOM covers every registry package and version pinned in `Cargo.lock` before
creating `SHA256SUMS` and signing GitHub build provenance. See the
[release guide](docs/releases.md) for verification commands. GitHub attestations
are not operating-system code signatures.
