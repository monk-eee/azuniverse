# ADR-0026: Select local leaves by server name

- **Status:** Accepted

## Context

Key Vault SDKs check that the resource in a 401 Bearer challenge names a host
that is a suffix of the request host. A product that serves every vault at
`127.0.0.1` or `localhost` can't pass that check, so Azcipher documents a
code-only SDK option, `DisableChallengeResourceVerification`, which weakens a
production security check (Azcipher ADR-0003). Azure Double avoids the option
by serving each vault at `<vault>.vault.<suffix>` with a certificate for that
name and advertising `https://vault.<suffix>` in the challenge, so the
unmodified check passes. A product can only do that if its listener presents a
leaf valid for the name the client asked for.

`azuniverse-tls` issues one leaf per start with a caller-chosen SAN list. It has
no way to choose a leaf by the TLS server name indication (SNI), and nothing
stops a product asking the local CA, which has no name constraints, to vouch
for a real host.

## Decision and scope

Add `HostCertificates`, a service-independent rustls `ResolvesServerCert`:

- It owns a `LocalCa`, a list of at most 32 host patterns, and an injected wall
  clock. Each pattern is `localhost`, a DNS name under `.localhost`, or a
  wildcard `*.<name>` whose `<name>` is under `.localhost` (`*.localhost`
  itself is refused). IP addresses and every other name are refused with
  `TlsError::NonLocalName`.
- At construction the CA issues one leaf per pattern through the existing
  `LocalCa::issue_server`, so leaf parameters, lifetime and size limits stay in
  one place. The cache holds one leaf per pattern and is therefore bounded by
  the pattern count. A leaf older than a day, or issued under a clock that has
  since moved back, is replaced on the next matching handshake; if replacement
  fails the previous leaf is served.
- SNI matching is case-insensitive and ignores a trailing dot. An exact pattern
  wins over a wildcard; a wildcard matches exactly one label, following
  [RFC 9525 section 6.3](https://www.rfc-editor.org/rfc/rfc9525#section-6.3).
  A handshake without SNI, or for a name no pattern matches, fails unless the
  caller supplied a fallback identity with `HostCertificates::with_fallback`.
  The fallback serves clients that connect by IP address, which send no SNI;
  the client still verifies that the fallback names the host it asked for. The
  caller chose that identity, so the `localhost` restriction doesn't apply to it.
- Each pattern's leaf has its own lock, so replacing one leaf never delays a
  handshake for another pattern.
- `HostCertificates::server_config` returns a TLS 1.2/1.3 ring configuration
  with no client authentication, like `Identity::server_config`.

The crate stays free of product semantics: it knows `localhost`, not vaults.
Which patterns to serve, and what a product advertises, stay with the product.
`Settings`, `LocalCa::issue_server` and existing products are unchanged.

## Alternatives and consequences

- **One leaf with every name as a SAN.** Works today for a fixed wildcard, but
  every product start reissues a larger leaf, the 32 KiB chain limit caps the
  names, and the leaf would vouch for unrelated product hosts. Products can
  still do this; the resolver is for those that serve several names.
- **Name constraints on the CA.** Would also stop the CA vouching for real
  hosts, but existing persisted CAs have none and replacing them breaks every
  trust a user has already installed. The pattern check limits what this API
  issues without touching stored CAs.
- **Issue per requested name instead of per pattern.** Gives each vault its own
  leaf, but makes the cache grow with client input. Per-pattern leaves keep the
  bound fixed.
- **No fallback, so a product runs a second listener for clients without SNI.**
  Clients that connect by IP send none. A second port changes every documented
  address and splits one service in two. An opt-in fallback keeps one listener
  and, by default, unmatched handshakes still fail.
- **A fallback the CA issues by itself.** Would have to name IP addresses and
  any extra hosts the product already serves, which the `localhost`
  restriction refuses. Taking a caller's `Identity` keeps the restriction on
  what this API issues.

Key generation happens at construction and at most once a day per pattern
during a handshake, which is short ECDSA work on the handshake thread.

## Verification criteria

- `crates/azuniverse-tls/tests/sni.rs`:
  - a rustls client trusting only the local CA completes a handshake for
    `orders.vault.example.localhost`; the chain is the leaf then the CA, and the
    leaf names the wildcard pattern;
  - an exact pattern is chosen over a wildcard, case-insensitively;
  - names no pattern matches, including `localhost` when it isn't configured,
    fail the handshake;
  - `*.vault.example.localhost` matches `a.vault.example.localhost` but neither
    `vault.example.localhost` nor `a.b.vault.example.localhost`;
  - `vault.azure.net`, `*.vault.azure.net`, `notlocalhost`, IP addresses,
    `*.localhost` and more than 32 patterns are refused;
  - a leaf is reused within a day and replaced after one;
  - with a fallback, a client connecting by IP address (no SNI) gets the
    fallback leaf, patterns still win, and a fallback that doesn't name the
    requested host fails the client's check; without one, the IP client fails.
- A downstream product serving `<vault>.vault.<suffix>` through this resolver
  passes an SDK challenge check without `DisableChallengeResourceVerification`:
  Azcipher ADR-0013, which serves every vault that way, validated against this
  worktree before release.

## Rollout and rollback

Additive public API in the next `azuniverse-tls` release; no persisted format,
flag or default changes. Products adopt it by pinning that release. Rollback
removes the module and its error variants before any product depends on them.
