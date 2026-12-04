//! Guarded SQLite storage for the `az*` emulator family.
//!
//! Products supply their own [`Schema`] of [`Migration`]s and their own SQL;
//! this crate knows nothing about what is stored.
//!
//! - **Guards** ([`require_directory`], [`require_file_if_present`],
//!   [`require_database`]): a data directory, lock file, database and its
//!   `-wal`/`-shm` files must be what they appear to be, never links or
//!   Windows reparse points.
//! - **Lock**: a disk store holds an exclusive lock on its lock file, so two
//!   instances cannot share a directory.
//! - **Schema**: migrations apply in order, each in a transaction with its
//!   `PRAGMA user_version` stamp. A database stamped newer than the build
//!   knows is refused and left unchanged.
//! - **[`Store`]**: one writer thread owns the only write connection and runs
//!   queued writes in order; a pool of `query_only` reader connections serves
//!   reads on Tokio's blocking pool.
//!
//! On disk the database uses WAL, so readers never block the writer.
//! [`Location::Memory`] uses a uniquely named shared-cache in-memory database
//! (`file:azuniverse-<uuid>?mode=memory&cache=shared`). That mode has no WAL:
//! shared cache uses table-level locks, so a reader waits for a write that
//! holds a table it needs, and the writer waits for readers of that table to
//! finish. The crate builds SQLite with unlock notification so these waits
//! block instead of failing with `SQLITE_LOCKED`. The database lives until
//! the store closes.
//!
//! Guards, schema checks and connection settings are extracted from Azuifer's
//! `sqlite.rs`, `store/guard.rs` and `store/schema.rs` (`MIT OR Apache-2.0`);
//! the writer thread and reader pool are new. Blocking handoff goes through
//! Microsoft Oxidizer's `anyspawn::Spawner` (Azuifer v0.4.0, ADR-0078), so a
//! product can pass its own spawner to [`Store::open_with`].

mod error;
mod guard;
mod open;
mod schema;
mod store;

pub use error::StoreError;
pub use guard::{require_database, require_directory, require_file_if_present};
pub use open::{DiskLayout, Synchronous, inspect};
pub use schema::{Migration, Schema, user_version};
pub use store::{Location, Store, StoreOptions};
pub use {anyspawn, rusqlite};
