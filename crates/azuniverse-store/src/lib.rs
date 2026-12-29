//! Guarded SQLite storage for the `az*` emulator family.
//!
//! Products supply their own [`Schema`] of [`Migration`]s and their own SQL;
//! this crate knows nothing about what is stored.
//!
//! - **Guards & fsync** ([`is_link`], [`require_directory`],
//!   [`require_file_if_present`], [`require_database`], [`sync_directory`]):
//!   a data directory, lock file, database and its `-wal`/`-shm` files must be
//!   what they appear to be, never links or Windows reparse points.
//! - **Lock** ([`DirectoryLock`], [`lock_directory`]): a disk store holds an
//!   exclusive lock on its lock file, so two instances cannot share a
//!   directory.
//! - **Inspection** ([`inspect`], [`inspect_with_options`],
//!   [`InspectOptions`], [`InspectionReport`]): read-only health and schema
//!   version checks for `doctor` commands, optionally validating a sibling
//!   content directory.
//! - **Schema**: migrations apply in order, each in a transaction with its
//!   `PRAGMA user_version` stamp. A database stamped newer than the build
//!   knows is refused and left unchanged.
//! - **Incremental BLOB I/O** ([`Blob`], [`BlobTarget`], [`open_blob_read`],
//!   [`open_blob_write`], [`read_blob_range`], [`write_blob_at`]): range reads
//!   and writes through `sqlite3_blob_open` without buffering whole payloads.
//! - **[`Store`]**: spawner-agnostic writer thread and pooled `query_only`
//!   readers driven by Microsoft Oxidizer's [`anyspawn::Spawner`] (`arty` or
//!   Tokio), with [`Store::write_then`] / [`Store::write_then_deferred`] /
//!   [`PostCommit`] for off-writer and reader-generation-deferred post-commit
//!   work, [`Store::drain_deferred`] for awaiting pending deferred hooks, and
//!   [`Store::reopen_readers`] for checkpoint restores.
//! - **Versions & preconditions** ([`Version`], [`Precondition`],
//!   [`PreconditionFailed`], [`Store::write_if`], [`Store::delete_if`],
//!   [`Store::versions`], [`versions_migration`]): opt-in entry versions, usable as HTTP `ETag`s,
//!   from one counter that only rises, and conditional writes that change
//!   nothing when their precondition fails. Products choose the keys.
//!
//! On disk the database uses WAL, so readers never block the writer.
//! [`Location::Memory`] uses a uniquely named shared-cache in-memory database
//! (`file:azuniverse-<uuid>?mode=memory&cache=shared`). That mode has no WAL
//! and locks whole tables, and SQLite fails a transaction that would deadlock.
//! So reads run beside each other, but a write waits for all of them and runs
//! alone. Never wait for another call to the same store inside a read or write.
//! The database lives until the store closes or its last clone is dropped.
//!
//! Guards, schema checks and connection settings are extracted from Azuifer's
//! `sqlite.rs`, `store/guard.rs` and `store/schema.rs` (`MIT OR Apache-2.0`);
//! the writer thread and reader pool are spawner-agnostic.

mod blob;
mod error;
mod guard;
mod open;
mod schema;
mod store;
mod sync;
mod versions;

pub use blob::{Blob, BlobTarget, open_blob_read, open_blob_write, read_blob_range, write_blob_at};
pub use error::StoreError;
pub use guard::{
    is_link, require_database, require_directory, require_file_if_present, sync_directory,
};
pub use open::{
    DirectoryLock, DiskLayout, InspectOptions, InspectionReport, Synchronous, inspect,
    inspect_with_options, lock_directory,
};
pub use schema::{Migration, Schema, user_version};
pub use store::{Location, PostCommit, Store, StoreOptions};
pub use versions::{
    Precondition, PreconditionFailed, Refused, VERSIONS_SQL, Version, Versioned, current_version,
    delete_version, list_versions, put_version, versions_migration,
};
pub use {anyspawn, rusqlite};
