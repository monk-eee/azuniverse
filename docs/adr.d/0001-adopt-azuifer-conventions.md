# ADR-0001: Adopt Azuifer repository conventions

- **Status:** Proposed

## Context

Azuniverse starts with artwork and a platform draft. Azuifer already has
contributor rules, ADRs, public evidence discipline, dual licensing, portable
audit scripts, pinned CI actions and release verification. Maintaining an
unrelated convention set would make family contributions harder.

## Decision and scope

Adopt those conventions with platform-specific boundaries as recorded in
[the adoption map](../conventions.md). Establish docs, audits, local hooks,
cross-platform repository CI and a callable Rust check workflow.
Keep planned crates and release automation explicitly pending.

Use the current source-size policy: a 1,000-1,999-line informational review
band, 2,000-line hard ceiling, and large-file growth alerts. This intentionally
replaces the reference's earlier 800-line rule. Do not fragment modules to
game the limit; review duplication and periodic net-negative-LOC opportunities.

## Alternatives and consequences

- Blind copying imports storage-specific evidence and a machine-local build
  path, and creates workflows with missing inputs.
- Documentation alone leaves link/ADR drift unchecked.
- Creating empty crates makes Rust CI green without proving extraction.

Adapting only runnable foundation checks keeps claims honest, but requires
explicitly tracked follow-up gates when the first crate and host arrive.

## Verification criteria

- Docs audits reject broken/case-mismatched paths, missing anchors, unindexed
  or duplicate/gapped ADRs and inconsistent statuses.
- Source-size tests cover 999, 1,000, 1,999 and 2,000 lines, plus growth reporting.
- Audits and their behavior tests run on Linux, macOS and Windows in hosted CI.
- Public docs distinguish files present from implemented platform features.
- CI actions are SHA-pinned with read-only default permissions.

## Rollout and rollback

Review this foundation as one focused change. Leave this record Proposed until
that change merges. No product dependency or runtime behavior is changed.
Reverting this bootstrap cannot require a product data migration.
