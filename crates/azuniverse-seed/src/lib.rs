//! Product-neutral seeding for the `az*` emulator family.
//!
//! - [`load_seed_file`] and [`parse_seed_str`] read a bounded TOML document
//!   into the product's own schema.
//! - [`PayloadReader`] turns a [`PayloadSource`] (inline text, inline base64
//!   or a file relative to the seed file) into bytes. It keeps files inside
//!   the seed directory and enforces per-payload, total and count budgets.
//! - [`SeedApplier`], [`apply_all`] and [`ApplyReport`] describe idempotent
//!   startup application: existing state is reported as unchanged, never
//!   overwritten.
//!
//! - [`import_seed_str`] and [`import_seed_file`] import a document from
//!   outside this machine. The product's [`ImportDeclaration`] names the
//!   fields it models, its secrets and its foreign GUIDs, and maps
//!   [`PUBLIC_CLOUD_HOSTS`] to loopback origins. Strings with a
//!   credential parameter in a URL query or fragment or a connection string
//!   are refused. An [`ImportReport`] lists
//!   every dropped, rewritten and refused field and every unmapped GUID,
//!   without secret values or source GUIDs, and an [`IdMap`] maps each
//!   foreign GUID, also inside strings, to the same local GUID on every import.
//!
//! What a seed entry means stays with each product. Behavior is extracted from
//! Azuifer's `config/file.rs`, `seed.rs`, `seed/fixtures.rs` and
//! `store/guard.rs` (`MIT OR Apache-2.0`).

mod apply;
mod cloud;
mod declaration;
mod ids;
mod import;
mod load;
mod path;
mod payload;
mod scan;

pub use apply::{ApplyError, ApplyOutcome, ApplyReport, SeedApplier, apply_all};
pub use cloud::{PUBLIC_CLOUD_HOSTS, UrlRewrite, UrlRewriteError};
pub use declaration::{
    DeclarationError, FieldPath, ImportDeclaration, MAX_DECLARED_FIELDS, MAX_PARAMETER_NAME_LEN,
    PathSegment, UnmappedGuids,
};
pub use ids::{
    DEFAULT_MAX_ID_MAPPINGS, ID_MAP_FILE_NAME, ID_MAP_LOCK_FILE_NAME, IdMap, IdMapError, IdMapLock,
    IdMapping, IdSource, SeededIds, id_map_path,
};
pub use import::{
    DropReason, ImportEntry, ImportError, ImportReport, Imported, MAX_REPORT_ENTRIES,
    RefusalReason, RewriteKind, import_seed_file, import_seed_str,
};
pub use load::{DEFAULT_MAX_SEED_FILE_BYTES, SeedError, load_seed_file, parse_seed_str};
pub use payload::{PayloadError, PayloadLimits, PayloadReader, PayloadSource, PayloadSpec};

#[cfg(test)]
mod test_dir;
