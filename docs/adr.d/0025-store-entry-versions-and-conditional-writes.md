# ADR-0025: Give store entries versions and conditional writes

- **Status:** Accepted

## Context

Azure services answer `If-Match` and `If-None-Match` with `412 Precondition
Failed`, and return an `ETag` on each write. Products on `azuniverse-store`
each need the same thing: a version per entry that changes on every write, a
check of the caller's expectation in the same transaction as the write, and a
refusal that changes nothing. Today [`Store`](../../crates/azuniverse-store)
gives products a transaction and nothing more, so each product would invent
its own version column, counter and check, and could get one of them wrong:

- A version computed as `MAX(version) + 1` or kept per row is reused after a
  delete, so a client holding an old `ETag` can overwrite a new entry with the
  same key (an ABA problem).
- A check run in a read, then a write in a later transaction, lets two
  writers both pass `If-Match` on the same version.
- A refusal that returns `Ok` from the write closure commits whatever the
  closure changed first.

Azure Double's state engine (`azure-double-state`, MIT) solves this for an
in-memory map: one counter for every key, versions that are opaque and map to
an `ETag`, a `Precondition::check` used by every write, a plain-Rust reference
model, generated operation sequences that compare the store with the model,
and a `shuttle` test that checks concurrent histories for linearizability.
This ADR takes those ideas, not its storage.

## Decision and scope

Add a `versions` module to `azuniverse-store`, built on SQLite and the
existing single writer:

- **Opt-in schema.** `versions_migration(n)` returns a `Migration` that
  creates `azuniverse_entry_versions (key, version)` and a one-row
  `azuniverse_version_clock`. A product adds it to its own `Schema` at the
  `user_version` it chooses, so the store never changes a database by itself
  and an older build refuses a database that has versions (`NewerSchema`)
  instead of writing to it without updating them.
- **`Version`.** A non-zero number from the store-wide clock, which only
  rises, so a version is never issued twice in a store and a key deleted and
  written again gets a new one. Callers see only equality, `etag()` (a quoted
  strong tag) and `parse_etag()`, which accepts exactly what `etag()` gives.
- **`Precondition`.** `Any`, `IfMatch(v)`, `IfMatchAny`, `IfNoneMatch(v)` and
  `IfNoneMatchAny`, with `check(current)` as the one definition of their
  meaning. `PreconditionFailed { current }` reports what the write found.
- **`Store::write_if`, `Store::delete_if`, `Store::version`, `Store::versions`.** Each runs in
  one write (or read) transaction on the existing writer thread and reader
  pool: read the current version, check, run the product's closure, then
  issue or remove the version. A failed precondition skips the closure; an
  error from the closure rolls back. Either way nothing changes and no
  version is consumed. Products that compose inside their own `Store::write`
  use `current_version`, `put_version`, `delete_version` and `list_versions`.

Keys are product strings. The store gives them no meaning, so no service
concept enters the platform. Disk and memory locations run the same SQL
through the same writer, so their semantics are identical by construction;
the tests run every check on both.

Existing APIs, the on-disk format of databases that don't add the migration,
and `Store`'s ordering and read-your-writes guarantees are unchanged.

## Alternatives and consequences

- **A lock-free map behind an atomic pointer, as in Azure Double.** Fast
  snapshots and resets, but it replaces SQLite. Products need durable,
  migratable state, WAL readers and incremental BLOB I/O, which ADR-0006
  provides; a second store would be a second way to do the same job.
- **Row versions in each product table.** No shared tables, but every product
  repeats the counter and check, and a per-row counter reuses versions after
  a delete. The shared clock costs one extra row update per versioned write.
- **Leave it as is.** No platform change, but the three failure modes in
  Context stay possible in every product, and there is no shared test that
  catches them.
- **Create the tables automatically on open.** Simpler adoption, but it
  changes every product's database without a `user_version` stamp, so an
  older build would write to it without keeping versions current.

Consequences:

- Rows written before a product adds the migration have no version, so
  `IfNoneMatchAny` passes on them until their first versioned write. A
  product that needs otherwise uses a `Migration::function` that calls
  `put_version` for each row; a test shows this.
- Versions are only as correct as the writes that use them: a plain
  `Store::write` that changes a versioned row without `put_version` leaves
  its version stale, and deleting a row that way leaves its version behind,
  so `IfNoneMatchAny` refuses to re-create it. This is a product rule,
  documented on the API; `Store::versions` lists every version so a product
  can find leftovers, and `delete_version` removes them.
- Restoring an older database copy through `with_writer` and
  `reopen_readers` rewinds the clock with the data, so versions issued after
  the copy was taken can be issued again. Products that restore checkpoints
  must treat `ETag`s handed out since the checkpoint as invalid.
- The in-memory location is SQLite with a shared cache, so `shuttle`, which
  explores schedules only of code built on its own primitives, cannot control
  SQLite's locks or the store's writer thread. The linearizability test runs
  concurrent programs on real threads instead, many times, and checks each
  recorded history against the model. It finds fewer interleavings than
  `shuttle` would; `shuttle` is not added.
- `bolero`, already a workspace dev-dependency under [deny.toml](../../deny.toml),
  generates the operation sequences; `proptest` is not added.

## Verification criteria

In `crates/azuniverse-store/src/versions/tests.rs`, each of which fails if
the invariant it names is broken:

- The pure model follows the precondition table for every condition against
  an absent entry, the expected version and another version.
- `etag()` round-trips, and weak, unquoted, zero, signed, padded, upper-case
  and non-hex tags parse to `None`.
- Generated sequences of get, put, refused put, delete and list, with stale,
  current and future versions, give the model's outcome and the model's full
  listing after every step, in memory and on disk. A final write shows that
  no refusal consumed a version.
- 32 concurrent `IfMatch` writers on one version: exactly one wins, the other
  31 get `PreconditionFailed` naming the winner's version, the stored value
  is the winner's, and the next version is 2, on disk and in memory.
- Concurrent histories of conditional writes, refusals and deletes are
  linearizable against the model, in memory and on disk.
- A delete followed by a re-create never brings back the old version, and a
  write with the old `ETag` fails.
- A database from the current product schema opens unchanged (no
  `azuniverse_` tables), `write_if` on it fails with `StoreError::Sqlite`,
  adding `versions_migration` keeps its rows, and versions survive a reopen.
  A backfilling migration gives existing rows versions.
- A version left behind by a row deleted outside `delete_if` is listed by
  `Store::versions`, refuses `IfNoneMatchAny`, and once removed with
  `delete_version` no longer does.
- The four Cargo gates pass on Linux, macOS and Windows in CI.

## Rollout and rollback

Additive within `azuniverse-store`; ships in the next platform release.
Products adopt it by adding `versions_migration` to their schema and moving
conditional writes to `write_if`/`delete_if`, each under its own pin and
ADR. Rolling a product back to a pin without this code is blocked by
`NewerSchema` once its database has the migration, which is the intended
protection; the product's rollback must restore a pre-migration backup.
Removing the feature from the platform is a breaking change for products that
adopted it.
