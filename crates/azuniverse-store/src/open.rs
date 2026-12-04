use std::fs::{self, File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags};

use crate::guard::{require_database, require_directory, require_file_if_present, sync_directory};
use crate::schema::user_version;
use crate::{Schema, StoreError};

/// Where a disk store keeps its files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskLayout {
    /// The store directory, created if missing.
    pub directory: PathBuf,
    /// Database file name within the directory, such as `"queue.sqlite3"`.
    pub database: String,
    /// Lock file name within the directory, such as `"queue.lock"`.
    pub lock: String,
}

impl DiskLayout {
    /// The database path.
    pub fn database_path(&self) -> PathBuf {
        self.directory.join(&self.database)
    }
}

/// SQLite `synchronous` level for the writer on disk.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Synchronous {
    /// Sync on every commit; Azuifer's durable default.
    #[default]
    Full,
    /// Sync at WAL checkpoints; a power loss can drop the latest commits.
    Normal,
}

impl Synchronous {
    fn pragma(self) -> &'static str {
        match self {
            Self::Full => "FULL",
            Self::Normal => "NORMAL",
        }
    }
}

/// Prepares a disk layout: creates and checks the directory, takes the
/// exclusive lock, and checks the database and side files. The returned file
/// holds the lock until dropped.
pub(crate) fn lock_directory(layout: &DiskLayout) -> Result<File, StoreError> {
    fs::create_dir_all(&layout.directory)
        .map_err(crate::error::io_error("create the storage directory"))?;
    require_directory(&layout.directory)?;
    let lock_path = layout.directory.join(&layout.lock);
    require_file_if_present(&lock_path)?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .map_err(crate::error::io_error("open the lock file"))?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Err(StoreError::Locked { path: lock_path }),
        Err(TryLockError::Error(source)) => {
            return Err(StoreError::Io {
                action: "lock the storage directory",
                source,
            });
        }
    }
    sync_directory(&layout.directory)?;
    require_database(&layout.directory, &layout.database)?;
    Ok(lock)
}

/// Opens the disk writer: WAL (refusing filesystems without it), the chosen
/// `synchronous` level, foreign keys and a busy timeout.
pub(crate) fn open_disk_writer(
    path: &Path,
    synchronous: Synchronous,
    busy_timeout: Duration,
) -> Result<Connection, StoreError> {
    let db = Connection::open(path)?;
    let mode: String = db.query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(StoreError::WalUnsupported);
    }
    db.pragma_update(None, "synchronous", synchronous.pragma())?;
    configure(&db, busy_timeout)?;
    Ok(db)
}

/// Opens a disk reader that cannot write.
pub(crate) fn open_disk_reader(
    path: &Path,
    busy_timeout: Duration,
) -> Result<Connection, StoreError> {
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    configure(&db, busy_timeout)?;
    db.pragma_update(None, "query_only", true)?;
    Ok(db)
}

/// The shared-cache URI that lets every connection reach one in-memory database.
pub(crate) fn memory_uri() -> String {
    format!(
        "file:azuniverse-{}?mode=memory&cache=shared",
        uuid::Uuid::new_v4().simple()
    )
}

/// Opens a connection to a shared-cache in-memory database.
pub(crate) fn open_memory(
    uri: &str,
    busy_timeout: Duration,
    reader: bool,
) -> Result<Connection, StoreError> {
    let db = Connection::open_with_flags(
        uri,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    configure(&db, busy_timeout)?;
    if reader {
        db.pragma_update(None, "query_only", true)?;
    }
    Ok(db)
}

fn configure(db: &Connection, busy_timeout: Duration) -> Result<(), StoreError> {
    db.pragma_update(None, "foreign_keys", true)?;
    db.busy_timeout(busy_timeout)?;
    Ok(())
}

/// What a `doctor` command can say about a disk store without writing:
/// `Ok(None)` when it was never used, `Ok(Some(version))` when it is sound,
/// and an error naming the first problem.
///
/// # Errors
///
/// Returns [`StoreError`] for a link or wrong file type, an unreadable or
/// newer database, or a failed `quick_check`.
pub fn inspect(layout: &DiskLayout, schema: &Schema) -> Result<Option<i64>, StoreError> {
    if fs::symlink_metadata(&layout.directory).is_err() {
        return Ok(None);
    }
    require_directory(&layout.directory)?;
    require_file_if_present(&layout.directory.join(&layout.lock))?;
    require_database(&layout.directory, &layout.database)?;
    let path = layout.database_path();
    if fs::symlink_metadata(&path).is_err() {
        return Ok(None);
    }
    let db = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let found = user_version(&db)?;
    schema.require_known(found)?;
    let check: String = db.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
    if check != "ok" {
        return Err(StoreError::Corrupt { detail: check });
    }
    Ok(Some(found))
}
