# Security policy

## Private reporting

Report suspected vulnerabilities through
[GitHub private vulnerability reporting](https://github.com/monk-eee/azuniverse/security/advisories/new).
The repository owner must enable this channel before inviting public reports.
If the form is unavailable, do not disclose the issue publicly; request a
private reporting channel from the maintainer without including vulnerability
details. No response-time or support SLA is promised.

Include the affected revision, impact and a minimal synthetic reproduction.
Remove tokens, account keys, SAS signatures, secret values, private keys,
real account names and identifying data from attachments.

## Scope and support

This checkout has no published platform releases or running host. Planned
components are for local development and testing, not exposure to untrusted
networks or production authentication. Product vulnerabilities belong with
the relevant product maintainers.

## Requirements for future components

- Bind listeners to loopback unless explicitly configured otherwise.
- Keep faults, remote UI access, outbound service integrations and destructive
  operations opt-in. Do not change host networking or trust stores implicitly.
- Sanitize recordings before disk writes, and never log raw tokens or keys.
- Bound resource use and reject invalid configuration with explicit errors.
- Do not use real cloud credentials in ordinary tests.

The [release plan](docs/releases.md) lists future checksum, SBOM and provenance
requirements. None is a claim that signed or verified release artifacts exist.
