# ADR-0006: Extract guarded SQLite storage and add a writer thread with a WAL reader pool

- **Status:** Accepted

## Context

[ADR-0002](0002-extract-service-independent-platform.md) orders storage last
and requires the writer/read-pool upgrade to stay separate from the
extraction. The [specification](../specs/azuniverse.md) (§3, §4) describes
`azuniverse-store` as SQLite WAL, migrations, lock file, disk and memory
modes, and later a single writer task with N WAL readers.

Every Azuifer store (Blob and DFS, Files, Queue, Table) repeats the same
plumbing:

- `store/guard.rs` refuses links and Windows reparse points at the store
  directory, lock file, database and its `-wal`/`-shm` files. It also syncs
  new directory entries and inspects stores for `doctor`.
- The stores take an exclusive lock file with std `File::try_lock`.
- `sqlite.rs` opens disk databases with WAL (refusing filesystems without
  it), `synchronous = FULL` and foreign keys.
- `store/schema.rs` applies forward-only migrations keyed by
  `PRAGMA user_version`, allowing gaps, each in a transaction with its stamp.
  It refuses a database a newer release wrote and leaves it unchanged
  (Azuifer ADR-0034).
- Each store then serializes all reads and writes through one
  `Mutex<Connection>`.

## Decision and scope

Add `crates/azuniverse-store`, depending on `rusqlite` 0.43 (`bundled`,
`unlock_notify`), `tokio` and `uuid`. The crate is in two layers.

**Extracted plumbing**, adoptable first and with no behavior change:

- `require_directory`, `require_file_if_present`, `require_database` and
  `inspect`.
- Exclusive lock-file acquisition through std `File::try_lock`. Azuifer uses
  `fs4` only for free-space checks, so `fs4` is not needed.
- WAL disk connections. `synchronous` defaults to `FULL`, as in Azuifer;
  `Synchronous::Normal` is an explicit option.
- `Schema { product, store, migrations }` with `Migration::sql` and
  `Migration::function`. Versions must be positive and strictly increasing.
  Only versions above the stored one run, each in its own transaction with
  its stamp. A newer database is refused, with the same wording Azuifer uses
  once a product supplies its name.

**New `Store`**, to be adopted separately:

- One OS thread owns the only write connection and runs jobs from a bounded
  `tokio::sync::mpsc` queue in order. Each job runs in an immediate
  transaction: `Ok` commits before the caller resumes and `Err` rolls back.
  Panics are caught and the writer keeps running.
- N reader connections (the available parallelism, at least 2) with
  `query_only = ON` and a busy timeout serve reads on Tokio's blocking pool,
  each inside a read transaction. A reader returns its connection to the
  pool inside the blocking task, so a cancelled read cannot leak it.
- Once a write future returns `Ok`, every later read observes it.
- `close()` stops new work, drains queued writes, waits for in-flight reads,
  closes every connection and releases the lock. `available_write_slots()`
  exposes queue headroom.
- `Location::Memory` uses `file:azuniverse-<uuid>?mode=memory&cache=shared`.

Product SQL, schemas and content-file handling stay in products.

## Alternatives and consequences

- **Keep Azuifer's single mutex.** This is simplest, but the specification
  identifies it as the concurrency bottleneck. Products may still adopt
  only the plumbing layer.
- **`r2d2`/`deadpool` pools.** They add dependencies and do not provide the
  single ordered writer the specification requires.
- **Running the writer on `spawn_blocking` per job.** Jobs could then run out
  of order, and the blocking pool would be held for the writer's lifetime.
  A dedicated thread is simpler.
- **`fs4` locks**, as originally suggested. Std `try_lock` is what Azuifer
  uses and needs no dependency.

Consequences:

- **Shared-cache memory mode is not WAL.** SQLite's shared cache uses
  table-level locks: readers wait for a write holding a table they need, and
  the writer waits for readers of that table. Waits return `SQLITE_LOCKED`,
  which `busy_timeout` does not cover, so the crate enables rusqlite's
  `unlock_notify` and the waits block instead. Memory mode is correct and
  read-your-writes, but readers and the writer contend more than on disk.
  Azuifer's memory stores use private `open_in_memory` connections, so this
  is a behavior change in the upgrade PR, not in the extraction.
- **Cancelling a queued write does not cancel it.** A write whose future is
  dropped after queueing still commits. Products must treat writes as
  submitted, as with any database.
- **Dropping without `close()`.** Dropping the last handle releases the lock
  when the file closes, while the writer thread may still finish queued
  jobs. `close()` is the deterministic path.
- **Public `rusqlite` types.** Closures receive `rusqlite::Transaction`, and
  the crate re-exports `rusqlite` so products use the same version.
- **Neutral link message.** The link-refusal message no longer names
  Azuifer. A product that needs identical output maps `StoreError::Link`.

## Verification criteria

- The four Cargo gates and the repository audits pass locally and in
  [repository CI](../../.github/workflows/ci.yml) on Linux, macOS and Windows.
- Unit tests:
  - guards tell directories, files and missing paths apart, and check side
    files
  - migrations apply once, across gaps, and only above the stored version
  - a failing migration rolls back together with its stamp
  - unordered or zero versions are rejected before any change
  - a newer database is refused with its version unchanged.
- Integration tests on real databases, none of which sleep:
  - Disk mode reports `journal_mode = wal`. Migrations do not rerun after a
    restart and data survives. `inspect` reports the version.
  - A newer `user_version` is refused by both `open` and `inspect`.
  - A second open of a held directory returns `Locked` until the first store
    closes.
  - A linked store directory is refused: a symlink on Unix, a junction on
    unprivileged Windows. Nothing is written through it.
  - Read-your-writes holds on every reader after each write, on disk and in
    memory, and failed writes roll back.
  - Memory stores are private to their handle.
  - 32 tasks each interleave 40 writes with reads, on disk and in memory,
    with no `BUSY`/`LOCKED` errors, and every task sees its own rows. Locally
    the integration suite passed 20 consecutive runs.
  - With the writer blocked and a one-slot queue full, a third write stays
    pending while there are zero free slots, then completes.
  - `close` commits all 50 queued writes before returning, and later
    operations return `Closed`.
  - Panicking reads and writes return `Panicked`, and every reader stays
    pooled.
- No public type names a Storage, Key Vault or other service concept.
- Evidenced downstream: `monk-eee/azuifer` (ADR-0083 Tracks D & I, PRs `#262`
  and `#269`) and `monk-eee/azcipher` (`=0.2.0`, PR `#32`) consume
  `azuniverse-store` from crates.io with existing data opening unchanged.
- Not yet evidenced:
  - A standalone 32-client benchmark comparison against the pre-extraction
    mutex baseline in Azuifer.

## Rollout and rollback

1. Azuifer adopts the plumbing layer through its own ADR and exact pin, with
   no behavior change. Existing data directories must open unchanged.
2. A separate Azuifer PR moves each store to `Store`, with before/after
   benchmarks.

Each step reverts independently by restoring the previous pin. Neither step
changes the on-disk format: WAL, `user_version` and the lock-file names stay
the same.
