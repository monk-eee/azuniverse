use std::fmt;
use std::io;
use std::path::PathBuf;

/// A store could not be opened or used.
#[derive(Debug)]
#[non_exhaustive]
pub enum StoreError {
    /// A filesystem operation failed.
    Io {
        /// What was being done.
        action: &'static str,
        /// The underlying error.
        source: io::Error,
    },
    /// A data path is a symbolic link or Windows reparse point.
    Link {
        /// The refused path.
        path: PathBuf,
    },
    /// A data path exists but is not a directory.
    NotADirectory {
        /// The refused path.
        path: PathBuf,
    },
    /// A data path exists but is not a regular file.
    NotAFile {
        /// The refused path.
        path: PathBuf,
    },
    /// Another process or store already holds the directory's lock file.
    Locked {
        /// The lock file.
        path: PathBuf,
    },
    /// The filesystem cannot provide SQLite write-ahead logging.
    WalUnsupported,
    /// The database was written by a newer release.
    NewerSchema {
        /// The product, such as `"Azuifer"`.
        product: &'static str,
        /// The store, such as `"Queue"`.
        store: &'static str,
        /// `PRAGMA user_version` found on disk.
        found: i64,
        /// The newest version this build knows.
        supported: i64,
    },
    /// Migrations are not in strictly increasing, positive version order.
    InvalidMigrations,
    /// The database failed `PRAGMA quick_check`.
    Corrupt {
        /// SQLite's first finding.
        detail: String,
    },
    /// A requested SQLite BLOB byte range exceeds the stored BLOB length.
    BlobRangeOutOfBounds {
        /// Requested starting byte offset.
        offset: usize,
        /// Requested byte length.
        len: usize,
        /// Actual BLOB length in bytes.
        blob_len: usize,
    },
    /// SQLite reported an error.
    Sqlite(rusqlite::Error),
    /// The store has been closed, or its writer stopped.
    Closed,
    /// A read or write closure panicked.
    Panicked,
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { action, source } => write!(f, "could not {action}: {source}"),
            Self::Link { path } => write!(
                f,
                "storage path {} is a link; links are not followed in data directories",
                path.display()
            ),
            Self::NotADirectory { path } => {
                write!(f, "storage path {} must be a directory", path.display())
            }
            Self::NotAFile { path } => {
                write!(f, "storage path {} must be a regular file", path.display())
            }
            Self::Locked { path } => write!(
                f,
                "the storage directory is already in use (lock {})",
                path.display()
            ),
            Self::WalUnsupported => f.write_str("storage does not support SQLite WAL"),
            Self::NewerSchema {
                product,
                store,
                found,
                supported,
            } => write!(
                f,
                "the {store} storage was written by a newer {product} (schema {found}; this build \
                 reads up to {supported}); run that release, or use another --location"
            ),
            Self::InvalidMigrations => {
                f.write_str("migrations must have positive, strictly increasing versions")
            }
            Self::Corrupt { detail } => write!(f, "the database is corrupt: {detail}"),
            Self::BlobRangeOutOfBounds {
                offset,
                len,
                blob_len,
            } => write!(
                f,
                "blob range {offset}..+{len} exceeds blob length {blob_len}"
            ),
            Self::Sqlite(error) => write!(f, "SQLite error: {error}"),
            Self::Closed => f.write_str("the store is closed"),
            Self::Panicked => f.write_str("a storage operation panicked"),
        }
    }
}

impl std::error::Error for StoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Sqlite(error) => Some(error),
            _ => None,
        }
    }
}

impl From<rusqlite::Error> for StoreError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

pub(crate) fn io_error(action: &'static str) -> impl FnOnce(io::Error) -> StoreError {
    move |source| StoreError::Io { action, source }
}
