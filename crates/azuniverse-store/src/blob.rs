//! Incremental SQLite BLOB I/O (`sqlite3_blob_open`) wrappers so products can
//! read or update byte ranges without materializing whole BLOB payloads.

use rusqlite::Connection;

pub use rusqlite::blob::Blob;

use crate::StoreError;

/// Identifies a SQLite `BLOB` cell for incremental I/O via `sqlite3_blob_open`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlobTarget<'a> {
    /// Attached database name (usually `"main"`).
    pub database: &'a str,
    /// Table name.
    pub table: &'a str,
    /// Column name.
    pub column: &'a str,
    /// Rowid of the target row.
    pub rowid: i64,
}

impl<'a> BlobTarget<'a> {
    /// Targets a BLOB cell in the `"main"` database.
    pub const fn main(table: &'a str, column: &'a str, rowid: i64) -> Self {
        Self {
            database: "main",
            table,
            column,
            rowid,
        }
    }
}

/// Opens `target` for incremental read-only BLOB I/O on `db`.
///
/// # Errors
///
/// Returns [`StoreError::Sqlite`] if the cell does not exist or is not a BLOB.
pub fn open_blob_read<'a>(
    db: &'a Connection,
    target: BlobTarget<'_>,
) -> Result<Blob<'a>, StoreError> {
    Ok(db.blob_open(
        target.database,
        target.table,
        target.column,
        target.rowid,
        true,
    )?)
}

/// Opens `target` for incremental read-write BLOB I/O on `db`.
///
/// # Errors
///
/// Returns [`StoreError::Sqlite`] if the cell does not exist, is not a BLOB, or
/// the connection is read-only.
pub fn open_blob_write<'a>(
    db: &'a Connection,
    target: BlobTarget<'_>,
) -> Result<Blob<'a>, StoreError> {
    Ok(db.blob_open(
        target.database,
        target.table,
        target.column,
        target.rowid,
        false,
    )?)
}

/// Incrementally reads `len` bytes starting at `offset` from `target` without
/// materializing the whole BLOB.
///
/// # Errors
///
/// Returns [`StoreError::BlobRangeOutOfBounds`] when `offset + len` exceeds the
/// stored BLOB length, or [`StoreError::Sqlite`] if opening or reading fails.
pub fn read_blob_range(
    db: &Connection,
    target: BlobTarget<'_>,
    offset: usize,
    len: usize,
) -> Result<Vec<u8>, StoreError> {
    let blob = open_blob_read(db, target)?;
    let blob_len = blob.len();
    if offset.checked_add(len).is_none_or(|end| end > blob_len) {
        return Err(StoreError::BlobRangeOutOfBounds {
            offset,
            len,
            blob_len,
        });
    }
    let mut bytes = vec![0u8; len];
    if len > 0 {
        blob.read_at_exact(&mut bytes, offset)?;
    }
    Ok(bytes)
}

/// Incrementally writes `data` starting at `offset` into `target`.
///
/// # Errors
///
/// Returns [`StoreError::BlobRangeOutOfBounds`] when `offset + data.len()`
/// exceeds the stored BLOB length, or [`StoreError::Sqlite`] if opening or
/// writing fails.
pub fn write_blob_at(
    db: &Connection,
    target: BlobTarget<'_>,
    offset: usize,
    data: &[u8],
) -> Result<(), StoreError> {
    let mut blob = open_blob_write(db, target)?;
    let blob_len = blob.len();
    if offset
        .checked_add(data.len())
        .is_none_or(|end| end > blob_len)
    {
        return Err(StoreError::BlobRangeOutOfBounds {
            offset,
            len: data.len(),
            blob_len,
        });
    }
    if !data.is_empty() {
        blob.write_at(data, offset)?;
    }
    Ok(())
}
