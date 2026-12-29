//! Versioned entries and conditional writes.
//!
//! A product names each entry with a key of its choosing. The store keeps one
//! version per key in its own table, issued from one counter that only rises,
//! so a key that is deleted and written again never gets an old version back.
//! A [`Precondition`] compares the caller's expectation with the current
//! version, and a write that fails it changes nothing and consumes no version.

use std::fmt;
use std::num::NonZeroU64;

use rusqlite::{OptionalExtension as _, Transaction, params};

use crate::{Migration, Store, StoreError};

#[cfg(test)]
mod model;
#[cfg(test)]
mod tests;

/// The tables that hold entry versions. Products add them to their schema
/// with [`versions_migration`].
pub const VERSIONS_SQL: &str = "
CREATE TABLE azuniverse_entry_versions (
    key TEXT PRIMARY KEY NOT NULL,
    version INTEGER NOT NULL CHECK (version > 0)
) WITHOUT ROWID;
CREATE TABLE azuniverse_version_clock (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    issued INTEGER NOT NULL CHECK (issued >= 0)
);
INSERT INTO azuniverse_version_clock (id, issued) VALUES (1, 0);
";

/// A migration that adds the version tables at the product's chosen
/// `user_version`. Rows written before it have no version until their first
/// versioned write; a [`Migration::function`] that calls [`put_version`] for
/// each row gives them one.
pub const fn versions_migration(version: u32) -> Migration {
    Migration::sql(version, VERSIONS_SQL)
}

/// The version of one write to an entry. Versions are unique within a store
/// and never reused, and their only meaning is equality: compare them, or
/// send them as an HTTP `ETag`, but don't read an order into them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Version(NonZeroU64);

impl Version {
    #[cfg(test)]
    pub(crate) const fn from_sequence(sequence: NonZeroU64) -> Self {
        Self(sequence)
    }

    /// The version as a strong HTTP entity tag, quotes included.
    pub fn etag(&self) -> String {
        format!("\"{:x}\"", self.0)
    }

    /// Parses an entity tag that [`Self::etag`] produced. Weak tags and any
    /// other spelling return `None`.
    pub fn parse_etag(etag: &str) -> Option<Self> {
        let hex = etag.strip_prefix('"')?.strip_suffix('"')?;
        if hex.is_empty() || hex.len() > 16 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let version = u64::from_str_radix(hex, 16)
            .ok()
            .and_then(NonZeroU64::new)
            .map(Self)?;
        (version.etag() == etag).then_some(version)
    }

    fn from_column(value: i64) -> rusqlite::Result<Self> {
        u64::try_from(value)
            .ok()
            .and_then(NonZeroU64::new)
            .map(Self)
            .ok_or(rusqlite::Error::IntegralValueOutOfRange(0, value))
    }

    fn to_column(self) -> rusqlite::Result<i64> {
        i64::try_from(self.0.get())
            .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.etag())
    }
}

/// What a conditional write expects of the entry's current version, as the
/// HTTP `If-Match` and `If-None-Match` headers do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Precondition {
    /// No condition.
    Any,
    /// `If-Match: <etag>`: the entry exists at exactly this version.
    IfMatch(Version),
    /// `If-Match: *`: the entry exists at any version.
    IfMatchAny,
    /// `If-None-Match: <etag>`: the entry is absent or at another version.
    IfNoneMatch(Version),
    /// `If-None-Match: *`: the entry is absent.
    IfNoneMatchAny,
}

impl Precondition {
    /// Tests the condition against the current version, `None` for an absent
    /// entry.
    ///
    /// # Errors
    ///
    /// Returns [`PreconditionFailed`] with `current` when the condition fails.
    pub fn check(self, current: Option<Version>) -> Result<(), PreconditionFailed> {
        let holds = match self {
            Self::Any => true,
            Self::IfMatch(expected) => current == Some(expected),
            Self::IfMatchAny => current.is_some(),
            Self::IfNoneMatch(unwanted) => current != Some(unwanted),
            Self::IfNoneMatchAny => current.is_none(),
        };
        if holds {
            Ok(())
        } else {
            Err(PreconditionFailed { current })
        }
    }
}

/// A conditional write's precondition failed, and nothing changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreconditionFailed {
    /// The version the write found, `None` for an absent entry.
    pub current: Option<Version>,
}

impl fmt::Display for PreconditionFailed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.current {
            Some(version) => write!(f, "precondition failed: the entry is at {version}"),
            None => f.write_str("precondition failed: the entry does not exist"),
        }
    }
}

impl std::error::Error for PreconditionFailed {}

/// Why a conditional write changed nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused<E> {
    /// The precondition failed, so the write's closure didn't run.
    PreconditionFailed(PreconditionFailed),
    /// The write's closure returned this error and its transaction rolled back.
    Op(E),
}

/// A committed write's value and the entry's new version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Versioned<T> {
    /// What the write's closure returned.
    pub value: T,
    /// The version the write gave the entry.
    pub version: Version,
}

/// The entry's current version, `None` if it has none.
///
/// # Errors
///
/// Returns the SQLite error, such as a missing table when the schema lacks
/// [`versions_migration`].
pub fn current_version(tx: &Transaction<'_>, key: &str) -> rusqlite::Result<Option<Version>> {
    tx.query_row(
        "SELECT version FROM azuniverse_entry_versions WHERE key = ?1",
        [key],
        |row| row.get::<_, i64>(0),
    )
    .optional()?
    .map(Version::from_column)
    .transpose()
}

/// Every entry that has a version, ordered by key. A product that deletes
/// rows outside [`Store::delete_if`] can compare this with its own rows and
/// remove leftover versions with [`delete_version`]; until it does, a leftover
/// version makes `IfNoneMatchAny` refuse a write to the absent entry.
///
/// # Errors
///
/// Returns the SQLite error, such as a missing table when the schema lacks
/// [`versions_migration`].
pub fn list_versions(tx: &Transaction<'_>) -> rusqlite::Result<Vec<(String, Version)>> {
    tx.prepare("SELECT key, version FROM azuniverse_entry_versions ORDER BY key")?
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, Version::from_column(row.get(1)?)?))
        })?
        .collect()
}

/// Checks `precondition` and, if it holds, gives the entry a new version.
/// Inside [`Store::write`], return an error on `Ok(Err(PreconditionFailed))`
/// so the transaction rolls back; [`Store::write_if`] does that for you.
///
/// # Errors
///
/// Returns the SQLite error.
pub fn put_version(
    tx: &Transaction<'_>,
    key: &str,
    precondition: Precondition,
) -> rusqlite::Result<Result<Version, PreconditionFailed>> {
    if let Err(failed) = precondition.check(current_version(tx, key)?) {
        return Ok(Err(failed));
    }
    issue(tx, key).map(Ok)
}

/// Checks `precondition` and, if it holds, removes the entry's version.
/// Returns whether the entry had one.
///
/// # Errors
///
/// Returns the SQLite error.
pub fn delete_version(
    tx: &Transaction<'_>,
    key: &str,
    precondition: Precondition,
) -> rusqlite::Result<Result<bool, PreconditionFailed>> {
    let current = current_version(tx, key)?;
    if let Err(failed) = precondition.check(current) {
        return Ok(Err(failed));
    }
    if current.is_some() {
        forget(tx, key)?;
    }
    Ok(Ok(current.is_some()))
}

fn issue(tx: &Transaction<'_>, key: &str) -> rusqlite::Result<Version> {
    let issued: i64 = tx.query_row(
        "UPDATE azuniverse_version_clock SET issued = issued + 1 WHERE id = 1 RETURNING issued",
        [],
        |row| row.get(0),
    )?;
    let version = Version::from_column(issued)?;
    tx.execute(
        "INSERT INTO azuniverse_entry_versions (key, version) VALUES (?1, ?2)
         ON CONFLICT (key) DO UPDATE SET version = excluded.version",
        params![key, version.to_column()?],
    )?;
    Ok(version)
}

fn forget(tx: &Transaction<'_>, key: &str) -> rusqlite::Result<()> {
    tx.execute(
        "DELETE FROM azuniverse_entry_versions WHERE key = ?1",
        [key],
    )
    .map(drop)
}

enum Attempt<E> {
    Refused(Refused<E>),
    Store(rusqlite::Error),
}

impl<E> From<rusqlite::Error> for Attempt<E> {
    fn from(error: rusqlite::Error) -> Self {
        Self::Store(error)
    }
}

fn settle<T, E>(attempt: Result<T, Attempt<E>>) -> Result<Result<T, Refused<E>>, StoreError> {
    match attempt {
        Ok(value) => Ok(Ok(value)),
        Err(Attempt::Refused(refused)) => Ok(Err(refused)),
        Err(Attempt::Store(error)) => Err(error.into()),
    }
}

fn require<E>(precondition: Precondition, current: Option<Version>) -> Result<(), Attempt<E>> {
    precondition
        .check(current)
        .map_err(|failed| Attempt::Refused(Refused::PreconditionFailed(failed)))
}

impl Store {
    /// The entry's current version, read on a pooled reader.
    ///
    /// # Errors
    ///
    /// As for [`Self::read`], or a SQLite error such as a missing table when
    /// the schema lacks [`versions_migration`].
    pub async fn version(&self, key: impl Into<String>) -> Result<Option<Version>, StoreError> {
        let key = key.into();
        Ok(self.read(move |tx| current_version(tx, &key)).await??)
    }

    /// Every entry's version, read on a pooled reader. See [`list_versions`].
    ///
    /// # Errors
    ///
    /// As for [`Self::version`].
    pub async fn versions(&self) -> Result<Vec<(String, Version)>, StoreError> {
        Ok(self.read(list_versions).await??)
    }

    /// Runs `op` in a write transaction only if `precondition` holds for the
    /// entry `key`, and gives the entry a new version. `op` receives the
    /// current version and the version the entry has once the write commits.
    ///
    /// A failed precondition skips `op`; an error from `op` rolls the write
    /// back. Either way nothing changes and no version is consumed.
    ///
    /// # Errors
    ///
    /// As for [`Self::write`], or a SQLite error such as a missing table when
    /// the schema lacks [`versions_migration`].
    pub async fn write_if<T, E, F>(
        &self,
        key: impl Into<String>,
        precondition: Precondition,
        op: F,
    ) -> Result<Result<Versioned<T>, Refused<E>>, StoreError>
    where
        F: FnOnce(&Transaction<'_>, Option<Version>, Version) -> Result<T, E> + Send + 'static,
        T: Send + 'static,
        E: Send + 'static,
    {
        let key = key.into();
        settle(
            self.write(move |tx| {
                let current = current_version(tx, &key)?;
                require(precondition, current)?;
                let version = issue(tx, &key)?;
                let value =
                    op(tx, current, version).map_err(|e| Attempt::Refused(Refused::Op(e)))?;
                Ok(Versioned { value, version })
            })
            .await?,
        )
    }

    /// Runs `op` in a write transaction only if `precondition` holds for the
    /// entry `key`, and removes the entry's version. `op` receives the current
    /// version, `None` for an absent entry, so it can tell whether there was
    /// anything to delete. Consumes no version.
    ///
    /// # Errors
    ///
    /// As for [`Self::write_if`].
    pub async fn delete_if<T, E, F>(
        &self,
        key: impl Into<String>,
        precondition: Precondition,
        op: F,
    ) -> Result<Result<T, Refused<E>>, StoreError>
    where
        F: FnOnce(&Transaction<'_>, Option<Version>) -> Result<T, E> + Send + 'static,
        T: Send + 'static,
        E: Send + 'static,
    {
        let key = key.into();
        settle(
            self.write(move |tx| {
                let current = current_version(tx, &key)?;
                require(precondition, current)?;
                let value = op(tx, current).map_err(|e| Attempt::Refused(Refused::Op(e)))?;
                if current.is_some() {
                    forget(tx, &key)?;
                }
                Ok(value)
            })
            .await?,
        )
    }
}
