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
//! What a seed entry means stays with each product. Behavior is extracted from
//! Azuifer's `config/file.rs`, `seed.rs`, `seed/fixtures.rs` and
//! `store/guard.rs` (`MIT OR Apache-2.0`).

mod apply;
mod load;
mod path;
mod payload;

pub use apply::{ApplyError, ApplyOutcome, ApplyReport, SeedApplier, apply_all};
pub use load::{DEFAULT_MAX_SEED_FILE_BYTES, SeedError, load_seed_file, parse_seed_str};
pub use payload::{PayloadError, PayloadLimits, PayloadReader, PayloadSource, PayloadSpec};

#[cfg(test)]
mod test_dir;
