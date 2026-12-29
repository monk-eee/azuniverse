# ADR-0022: Adopt ranked principles for the Azuniverse family

- **Status:** Accepted

## Context

The family's rules are spread across the
[specification's design rules](../specs/azuniverse.md#design-rules-non-negotiable),
the [agent instructions](../../AGENTS.md) and individual ADRs. They say what to
do but not which rule wins when two disagree. Recent work produced such
conflicts: the .NET Key Vault challenge check against local addresses,
SQLite persistence against fast test reset, and outbound integrations such as
remote JWKS ([ADR-0008](0008-adopt-microsoft-oxidizer-platform.md)) against
loopback-by-default.

Azure Double (MIT, `github.com/Azure/double`) publishes a ranked principles
document in which each principle has a statement, a reason, a bending rule and
one test question, plus a table of resolved conflicts. Its format makes review
answers short and repeatable for people and agents.

## Decision and scope

Adopt [docs/principles.md](../principles.md) as the family's ranked
constitution, applying to this repository and to every product that pins it.
Lower numbers win. It restates Azuniverse's existing rules (no service logic in
the core, extract don't invent, cross-product calls use real Azure protocols,
localhost-safe by default, evidence over claims) and adopts these Azure Double
ideas that fit a federated family: no telemetry leaves the machine; support
only proven behaviour with named unsupported errors and evidence-citing
conformance tables; work with the clients customers ship, with no code-only
client option that weakens a security check such as
`DisableChallengeResourceVerification`, even behind a flag; tests control every
input; evidence decides; and fix causes, not symptoms.

Ideas are taken, not text verbatim. Not adopted: Azure Double's single
process, in-memory-only state, single container runtime, Linux-only support,
no-locks rule and separate values document. Azuniverse deliberately keeps
SQLite persistence with a single writer, native binaries on Linux, macOS and
Windows, and separately released products.

The [specification](../specs/azuniverse.md) and [AGENTS.md](../../AGENTS.md)
remain the home of detailed rules; the principles link to them rather than
repeating them. A product may add lower-ranked principles for its service but
does not reorder or weaken these. Changing the ranking or a principle needs a
reviewed change to `docs/principles.md` and a superseding or amending ADR.

## Alternatives and consequences

- **Keep the unranked rules.** No cost now, but conflicts are resolved
  case by case and agents get inconsistent answers.
- **Copy Azure Double's principles whole.** Rejected: its container-only,
  in-memory and Linux-only choices contradict accepted ADRs
  ([ADR-0006](0006-store-crate.md), [ADR-0010](0010-host-binary.md)).
- **One constitution per product.** Rejected: shared rules would drift, and
  cross-product conflicts would have no common tie-breaker.

Consequences: reviews and ADRs can cite a principle and its test answer. P2
constrains logging: an OpenTelemetry destination stays operator-configured and
off by default. P4 forbids any sample or test that sets a code-only option
weakening a client security check; a product that cannot serve a client as
shipped records the gap instead. Some existing product docs may need follow-up
changes in their own repositories to match.

## Verification criteria

- `uv run scripts/audit-docs.py` passes: every link and `#pN-...` anchor in
  `docs/principles.md`, this ADR, AGENTS.md and README.md resolves.
- Each principle in `docs/principles.md` has exactly one **Why**, one
  **When it may bend** and one **Test** line, and the test is a question.
- A search of the family's repositories finds no sample, test or document
  that sets `DisableChallengeResourceVerification` or another code-only
  option that weakens a client security check. A match falsifies P4
  conformance and needs a fix in that repository.
- With default flags and outbound traffic blocked, each product's test suite
  passes unchanged (P1, P2); a run that needs network access by default
  falsifies the decision's assumptions.
- A product operation that the conformance table does not list returns a
  named unsupported error, not a success (P3).

Acceptance records the decision; it does not mean every criterion has been
checked across the family.

## Rollout and rollback

Land the document with links from AGENTS.md and README.md. Products adopt it by
linking to it from their own agent instructions in separate changes. Rollback
removes the document and links and marks this record Deprecated; no code or
data depends on it.
