# ADR-0014: Run GitHub and Azure Repos locally with Azforge

- **Status:** Accepted
- **Decision:** Lyndon Swan accepted the design on 2026-12-22, ahead of
  implementation as an exception to the usual merge requirement. The
  verification tracks below still need implementation and evidence.

## Context

A documentation build can get a repository URL from one service, request
access through another, then hand the checkout to a worker running Git.
A stub that returns a commit ID can't tell us whether the worker checked out
the right tree or whether the next reader can see a pushed change.

The compatibility test is whether those clients work unchanged. They may
use supported deployment settings and a private trust store. They must not
need an emulator SDK, changes to their binaries, disabled TLS checks, or a
special authentication path.

## Decision and scope

Build [Azforge](https://github.com/monk-eee/azforge) as a separate Rust
executable and Linux image with its own release cycle. Keep Git processes,
repository data, authorization rules and provider APIs in Azforge. No
Azforge dependency in the Azuniverse workspace. Use pinned platform releases
for shared runtime, TLS, clock, identity, fixtures and discovery where the
contracts fit. Neither the Azuniverse host nor FSTOP is required to run it.

### One Git store, two API surfaces

Start with a fixture containing a small documentation site, two branches
and known commits. Map a provider-scoped repository ID to a managed bare
repository. Use native Git Smart HTTP for clone, fetch and push. Read refs,
commits, trees and file contents from that same repository. A REST read
after a push must agree with a fresh clone. Keep provider identities,
permissions and namespaces distinct even when two repositories have the
same name. Support disposable data and an explicit persistent data directory.

* **GitHub.** Support repository installation lookup, synthetic GitHub App
  authentication, scoped installation token issuance and the repository
  reads the client uses. Return a numeric installation `id`. For
  `POST /app/installations/{id}/access_tokens`, handle `repositories` and
  `repository_ids` as distinct selectors, including string IDs from existing
  clients. Return `201` with `token` and `expires_at` for an allowed request.
  Test `contents:write` separately from read. Never silently widen or
  downgrade the request. Check authorization at each use, including Git
  requests, even when a caller caches an earlier response.
* **Azure Repos.** Model organizations, projects, service principals and
  project membership. Start with project enumeration at
  `/{organization}/_apis/projects?api-version=7.0` and the legacy
  `/defaultcollection/_apis/projects` organization-host form. Return
  `value` entries with `id` and `name`. Exercise repository discovery and
  `/{organization}/{project}/_git/{repository}` through Git. Verify access
  for an authorized project and deny another project in the same organization.
  Project visibility alone must not grant repository write access.

Use local test identities and synthetic keys only. Keep administration
separate from the data plane. Never forward requests to public services,
accept upstream credentials as authority, log authentication material or
expose private keys in the explorer. Restrict Git execution to managed
repositories and fixed operations. Don't run fixture-supplied hooks or
derive filesystem paths or shell commands from URLs.

Some clients validate the provider hostname independently of their API base
address. Test both paths in an isolated network with private DNS and TLS.
Don't change host-wide DNS or trust. Report unsupported bindings rather
than substituting a patched client. A connected proxy is outside this ADR.

### Integration

Use the existing discovery and [explorer](0013-live-storage-explorer-and-queue-visibility.md)
contracts for optional read-only browsing of repositories, branches, commits
and installation metadata. Keep domain behavior out of platform libraries.
Ship a versioned FSTOP provider pack and sibling Smokey suite with Azforge.
The pack owns startup and fixtures; the consuming environment owns the build
and preview. Don't add hardcoded GitHub or Azure Repos behavior to FSTOP.

## Alternatives and consequences

Two emulators would duplicate Git storage and process handling. One common
authorization model would obscure differences between installation scope
and project membership. Share Git operations, not provider policy. Native
Git adds a runtime dependency and requires bounded process lifetimes and
cleanup, but lets us test real pack negotiation and ref updates.

V1 covers the paths needed for a documentation build. Pull requests, reviews,
policies, webhooks, work items and pipeline execution wait for a concrete
consumer. Track unsupported operations explicitly rather than claiming full
GitHub or Azure DevOps compatibility.

## Verification criteria

| Track | Prerequisite | Evidence required | Status |
| --- | --- | --- | --- |
| A. Standalone Git | None | Seed, clone, fetch, push, fresh clone and restart against a real binary. Verify exact commit and file bytes. | Pending |
| B. GitHub | A | App lookup and issuance, REST/Git agreement, denial for expired, revoked, wrong-repository and read-only writes. | Pending |
| C. Azure Repos | A, independent of B | Both project URL forms, scoped access, Git round trip and cross-project denial. | Pending |
| D. Packaging and discovery | A | Linux container, private startup probe, isolated test runs, optional host discovery and read-only explorer. | Pending |
| E. Consumer proof | B, C, D | Run unchanged clients against each provider without internet access. Correlate the selected commit with rendered output and a local preview. | Pending |

Keep a compatibility matrix tied to reproducible tests. Record client,
Git and emulator versions. A fixture passing its own HTTP tests is not proof
of the downstream build. Report downstream runtime or dependency blockers
separately. Keep private application sources and configuration out of public
fixtures, logs and CI.

## Rollout and rollback

Release and pin Azforge independently. Add the family listing only once a
usable release exists. Consumers opt in by selecting a pack version. Roll
back by restoring the prior pin and compatible data snapshot; never
automatically rewrite a developer's repositories or shared environment.
