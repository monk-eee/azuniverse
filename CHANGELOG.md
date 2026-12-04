# Changelog

Changes follow Semantic Versioning. While `0.x`, a minor release may break APIs;
a patch release never does.

## Unreleased

### Platform crates
- `azuniverse-clock`: `Clock` trait, `SystemClock`, `TestClock` (`set`, `advance`, `freeze`, `resume`, `reset`), Unix-millisecond conversions, and RFC 3339 / ISO-8601 duration parsers ([ADR-0003](docs/adr.d/0003-workspace-and-clock-crate.md)).
- `azuniverse-runtime`: shared `clap` CLI flags & subcommand skeleton, loopback bind-safety guard, `axum` admin server (`/healthz`, `/readyz`, `/status`, optional `/metrics`, non-shadowing product routes), watch-based shutdown latch, logging initializer, and std-only admin client ([ADR-0004](docs/adr.d/0004-runtime-crate.md)).
- `azuniverse-seed`: bounded TOML loader with byte-offset-only errors, symlink-safe contained payload reader with per-item/total budgets, and `SeedApplier` idempotent apply contract ([ADR-0005](docs/adr.d/0005-seed-crate.md)).
- `azuniverse-trace`: credential `Redactor`, `RequestId`/`ClientRequestId`/W3C `Traceparent` types, and bounded redacted `RequestLog`.
- `azuniverse-store`: guarded SQLite WAL store with exclusive file locking, symlink & newer-schema refusal, dedicated writer thread, and WAL reader pool ([ADR-0006](docs/adr.d/0006-store-crate.md)).
- `azuniverse-faults`: bounded FIFO fault rules, hit-count auto-expiry, seeded deterministic probability, latency & reset decisions, and resumable snapshots.

### CI, governance & releases
- Cross-platform `Repository checks` workflow (`audit-docs.py`, `audit-file-size.py`, `test_audits.py`), reusable 3-OS `Rust checks` + `cargo-deny`, and LLVM coverage (`coverage.lcov`).
- `Release` workflow (`v*` tags + manual `workflow_dispatch` preview) with Cargo SPDX 2.3 SBOM verification against `Cargo.lock`, `SHA256SUMS`, and signed GitHub build provenance.
- `Nightly quality` workflow running scoped `cargo-mutants` with the fixed 0-indexed `--shard 0/1` flag.
- Contributor rules, ADR index, dual `MIT OR Apache-2.0` licensing, Dependabot, and multi-agent governor extension.
