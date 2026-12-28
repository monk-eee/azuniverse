use std::fs::{self, File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::time::Duration;

use azuniverse_runtime::prepare_data_dir;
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

/// An exclusive advisory lock on a storage lock file. The OS lock is released
/// when this guard is dropped.
#[derive(Debug)]
pub struct DirectoryLock {
    path: PathBuf,
    _file: File,
}

impl DirectoryLock {
    /// Creates and checks `directory`, refuses links at `directory` or
    /// `lock_file`, acquires an exclusive non-blocking lock on
    /// `directory.join(lock_file)`, and syncs `directory`.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Link`], [`StoreError::NotADirectory`],
    /// [`StoreError::NotAFile`], [`StoreError::Locked`] or [`StoreError::Io`].
    pub fn acquire(directory: &Path, lock_file: &str) -> Result<Self, StoreError> {
        prepare_data_dir(directory)
            .map_err(crate::error::io_error("create the storage directory"))?;
        require_directory(directory)?;
        let lock_path = directory.join(lock_file);
        lock_file_checked(&lock_path, Some(directory))
    }

    /// The lock file path held by this guard.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Acquires an exclusive non-blocking lock at `lock_path`.
///
/// If `lock_path` has a non-empty parent directory, that directory is created
/// if absent, verified with [`require_directory`], and synced after acquiring
/// the lock. The lock file itself is verified with
/// [`require_file_if_present`]. The returned [`DirectoryLock`] holds the OS
/// lock until dropped.
///
/// # Errors
///
/// Returns [`StoreError::Link`], [`StoreError::NotADirectory`],
/// [`StoreError::NotAFile`], [`StoreError::Locked`] (when another process or
/// handle already holds the lock), or [`StoreError::Io`].
pub fn lock_directory(lock_path: &Path) -> Result<DirectoryLock, StoreError> {
    let parent = lock_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty());
    if let Some(parent) = parent {
        prepare_data_dir(parent).map_err(crate::error::io_error("create the storage directory"))?;
        require_directory(parent)?;
    }
    lock_file_checked(lock_path, parent)
}

fn lock_file_checked(
    lock_path: &Path,
    sync_parent: Option<&Path>,
) -> Result<DirectoryLock, StoreError> {
    require_file_if_present(lock_path)?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path)
        .map_err(crate::error::io_error("open the lock file"))?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            return Err(StoreError::Locked {
                path: lock_path.to_path_buf(),
            });
        }
        Err(TryLockError::Error(source)) => {
            return Err(StoreError::Io {
                action: "lock the storage directory",
                source,
            });
        }
    }
    if let Some(parent) = sync_parent {
        sync_directory(parent)?;
    }
    Ok(DirectoryLock {
        path: lock_path.to_path_buf(),
        _file: lock,
    })
}

/// Prepares a disk layout: creates and checks the directory, takes the
/// exclusive lock, and checks the database and side files. The returned guard
/// holds the lock until dropped.
pub(crate) fn lock_layout(layout: &DiskLayout) -> Result<DirectoryLock, StoreError> {
    let lock = DirectoryLock::acquire(&layout.directory, &layout.lock)?;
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
#[expect(
    clippy::disallowed_methods,
    reason = "the name only keeps separate in-memory databases apart within one process"
)]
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

/// Optional extra checks performed by [`inspect_with_options`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InspectOptions {
    /// Optional content directory (for stores keeping payloads beside SQLite)
    /// verified with [`require_directory`] when present.
    pub content_directory: Option<PathBuf>,
}

impl InspectOptions {
    /// Sets a content directory to inspect alongside the database.
    pub fn with_content_directory(mut self, path: impl Into<PathBuf>) -> Self {
        self.content_directory = Some(path.into());
        self
    }
}

/// Diagnostic summary returned by [`inspect_with_options`] for a sound disk
/// store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectionReport {
    /// Path to the inspected SQLite database file.
    pub database_path: PathBuf,
    /// `PRAGMA user_version` recorded in the database.
    pub found_version: i64,
    /// Newest schema version supported by the supplied [`Schema`].
    pub supported_version: i64,
}

impl InspectionReport {
    /// Returns `(found_version, supported_version)`.
    pub const fn schema_version(&self) -> (i64, i64) {
        (self.found_version, self.supported_version)
    }
}

/// What a `doctor` command can say about a disk store without writing,
/// optionally checking a sibling content directory and returning the database
/// path with its `(found, supported)` schema versions:
/// `Ok(None)` when the store was never used, `Ok(Some(report))` when sound,
/// and an error naming the first problem.
///
/// # Errors
///
/// Returns [`StoreError`] for a link or wrong file type, an unreadable or
/// newer database, or a failed `quick_check`.
pub fn inspect_with_options(
    layout: &DiskLayout,
    schema: &Schema,
    options: &InspectOptions,
) -> Result<Option<InspectionReport>, StoreError> {
    if fs::symlink_metadata(&layout.directory).is_err() {
        return Ok(None);
    }
    require_directory(&layout.directory)?;
    require_file_if_present(&layout.directory.join(&layout.lock))?;
    if let Some(content) = &options.content_directory
        && fs::symlink_metadata(content).is_ok()
    {
        require_directory(content)?;
    }
    require_database(&layout.directory, &layout.database)?;
    let database_path = layout.database_path();
    if fs::symlink_metadata(&database_path).is_err() {
        return Ok(None);
    }
    let db = Connection::open_with_flags(&database_path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let found_version = user_version(&db)?;
    schema.require_known(found_version)?;
    let check: String = db.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
    if check != "ok" {
        return Err(StoreError::Corrupt { detail: check });
    }
    Ok(Some(InspectionReport {
        database_path,
        found_version,
        supported_version: schema.supported(),
    }))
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
    inspect_with_options(layout, schema, &InspectOptions::default())
        .map(|report| report.map(|report| report.found_version))
}
