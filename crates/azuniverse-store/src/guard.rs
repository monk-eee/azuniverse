//! Checks a store makes on its data directory before trusting it. A link
//! would let another path decide where data lands, so links are refused at
//! the directory, lock file, database and SQLite side files.

use std::fs::{self, Metadata};
use std::io;
use std::path::Path;

use crate::StoreError;

/// The files SQLite keeps beside a database in write-ahead logging mode.
pub(crate) const SIDE_FILES: [&str; 2] = ["-wal", "-shm"];

/// Requires `path` to be a real directory, not a link.
///
/// # Errors
///
/// Returns [`StoreError::Link`], [`StoreError::NotADirectory`] or an I/O
/// error (including not found).
pub fn require_directory(path: &Path) -> Result<(), StoreError> {
    let metadata = fs::symlink_metadata(path)
        .map_err(crate::error::io_error("inspect a storage directory"))?;
    if is_link(&metadata) {
        return Err(StoreError::Link { path: path.into() });
    }
    if !metadata.is_dir() {
        return Err(StoreError::NotADirectory { path: path.into() });
    }
    Ok(())
}

/// Passes a file that does not exist yet; one that exists must be a regular
/// file, not a link.
///
/// # Errors
///
/// Returns [`StoreError::Link`], [`StoreError::NotAFile`] or an I/O error.
pub fn require_file_if_present(path: &Path) -> Result<(), StoreError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if is_link(&metadata) => Err(StoreError::Link { path: path.into() }),
        Ok(metadata) if metadata.is_file() => Ok(()),
        Ok(_) => Err(StoreError::NotAFile { path: path.into() }),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(StoreError::Io {
            action: "inspect a storage file",
            source,
        }),
    }
}

/// Checks a database file and its `-wal` and `-shm` side files.
///
/// # Errors
///
/// Returns the first [`require_file_if_present`] failure.
pub fn require_database(directory: &Path, file_name: &str) -> Result<(), StoreError> {
    require_file_if_present(&directory.join(file_name))?;
    for suffix in SIDE_FILES {
        require_file_if_present(&directory.join(format!("{file_name}{suffix}")))?;
    }
    Ok(())
}

/// Makes a new directory entry durable where the platform allows it.
///
/// # Errors
///
/// Returns [`StoreError::Io`] on Unix if the directory cannot be opened or
/// synced. On non-Unix platforms this is a no-op and returns `Ok(())`.
pub fn sync_directory(path: &Path) -> Result<(), StoreError> {
    #[cfg(unix)]
    {
        fs::File::open(path)
            .and_then(|directory| directory.sync_all())
            .map_err(crate::error::io_error("sync the storage directory"))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

/// Returns whether `metadata` (from [`fs::symlink_metadata`]) describes a
/// symbolic link or Windows reparse point (such as a junction or symlink).
pub fn is_link(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    metadata.is_symlink()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::error::Error;

    type TestResult = Result<(), Box<dyn Error>>;

    #[test]
    fn directories_files_and_missing_files_are_told_apart() -> TestResult {
        let root = tempfile::tempdir()?;
        let file = root.path().join("plain");
        fs::write(&file, b"x")?;
        require_directory(root.path())?;
        assert!(matches!(
            require_directory(&file),
            Err(StoreError::NotADirectory { .. })
        ));
        require_file_if_present(&file)?;
        require_file_if_present(&root.path().join("absent"))?;
        assert!(matches!(
            require_file_if_present(root.path()),
            Err(StoreError::NotAFile { .. })
        ));
        assert!(matches!(
            require_directory(&root.path().join("absent")),
            Err(StoreError::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound
        ));
        let message = require_directory(&file)
            .err()
            .map(|error| error.to_string());
        assert!(message.is_some_and(|message| message.contains("plain")));
        Ok(())
    }

    #[test]
    fn a_database_and_its_side_files_are_each_checked() -> TestResult {
        let root = tempfile::tempdir()?;
        require_database(root.path(), "x.sqlite3")?;
        fs::create_dir(root.path().join("x.sqlite3-shm"))?;
        let error = require_database(root.path(), "x.sqlite3").err();
        assert!(
            matches!(&error, Some(StoreError::NotAFile { path }) if path.ends_with("x.sqlite3-shm")),
            "{error:?}"
        );
        Ok(())
    }
}
