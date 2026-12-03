# Azuniverse governor rules

The [configuration](governor.json) adds repository checks to the externally
installed multi-agent governor. The installed skill owns orchestration and
its four core gates; this repository does not duplicate that framework.
Run its commands in an isolated Python environment.

## Evidence and boundaries

- No service semantics in platform code; no reverse dependency on products.
- No compatibility claim without scoped evidence. Product wire ledgers remain
  in products; copying Azuifer's operation counts here would invent evidence.
- Extraction must preserve fixtures, persisted data, help, ports, flags and
  benchmark bounds. The store concurrency change is a later PR.
- Planned crates, workflows and ADRs are not implementations. Missing tests
  and skipped checks are gaps, never passing evidence.

## Structure and documentation

- Review source and test LOC, duplicated concepts and dependency direction.
  Use the rule of three and schedule periodic net-negative-LOC consolidation.
- The source-size audit reports 1,000-1,999 lines informationally and fails
  at 2,000. Run it with `--base origin/main` when that Git ref is available
  to report growth in already-large files; snapshot mode explicitly says
  when growth was not evaluated.
- Keep ADR numbering consecutive, filenames unique, and index/status in sync.
  Proposals stay Proposed until reviewed implementation merges. Supersede
  rather than silently rewrite accepted decisions.
- Audit broken links, stale feature/release claims, README badges and
  cross-branch ADR number collisions. Do not add badges for nonexistent CI.

## Coordination, maintenance and Git

- Assign non-overlapping ownership before parallel work. Surface overlaps,
  base drift and blocked work promptly rather than leaving workers parked.
- Retained unmerged work needs a PR or explicit disposition. Clean only merged
  ephemeral worktrees and local/remote branches; preserve uncommitted work.
- Review dependency updates against actual diffs and tests before merging.
  Triage open issues, failed CI, superseded flaky runs and release/nightly health.
- Inspect each extension result, not only the governor's overall exit status.
  The snapshot audits cannot establish merge safety, four-gate conformance,
  downstream compatibility or hosted CI health.
