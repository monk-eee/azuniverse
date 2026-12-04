use std::{
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Write},
    path::{Component, Path, PathBuf},
    sync::Arc,
};

use serde::Serialize;
use thiserror::Error;

use crate::DeliveryFailure;

pub const MAX_DEAD_LETTERS: usize = 10_000;
const MAX_RECORD_BYTES: usize = 256;
const LOCK: &str = ".lock";
const STAGING: &str = ".pending";

#[derive(Debug, Error)]
pub enum DeadLetterError {
    #[error("dead-letter capacity is outside supported bounds")]
    InvalidCapacity,
    #[error(
        "dead-letter directory must be dedicated, absolute, and contain no links or unexpected entries"
    )]
    UnsafePath,
    #[error("dead-letter store is full")]
    Full,
    #[error("dead-letter record exceeds its byte limit")]
    TooLarge,
    #[error("could not encode dead-letter record")]
    Encoding,
    #[error("dead-letter filesystem operation failed")]
    Io(#[from] io::Error),
    #[error("dead-letter worker did not complete")]
    Worker(#[source] anyspawn::JoinError),
}

/// Bounded failure metadata in an existing, dedicated, host-owned directory.
/// All writers must use this store with the same capacity. Do not grant unrelated
/// processes write access to this directory or its ancestors.
#[derive(Clone)]
pub struct DeadLetterStore {
    directory: Arc<Path>,
    capacity: usize,
}

impl DeadLetterStore {
    pub fn open(directory: impl Into<PathBuf>, capacity: usize) -> Result<Self, DeadLetterError> {
        if !(1..=MAX_DEAD_LETTERS).contains(&capacity) {
            return Err(DeadLetterError::InvalidCapacity);
        }
        let directory = directory.into();
        check_directory(&directory)?;
        let store = Self {
            directory: directory.into(),
            capacity,
        };
        let _lock = store.lock()?;
        store.scan()?;
        Ok(store)
    }

    pub(crate) fn record(
        &self,
        schema: Schema,
        failed_at_unix_ms: i64,
        failure: DeliveryFailure,
    ) -> Result<usize, DeadLetterError> {
        let (failure, status) = match failure {
            DeliveryFailure::Status(status) => ("http_status", Some(status)),
            DeliveryFailure::Timeout => ("timeout", None),
            DeliveryFailure::Transport => ("transport", None),
        };
        let record = Record {
            version: 1,
            schema,
            failed_at_unix_ms,
            failure,
            status,
        };
        let bytes = serde_json::to_vec(&record).map_err(|_| DeadLetterError::Encoding)?;
        if bytes.len() > MAX_RECORD_BYTES {
            return Err(DeadLetterError::TooLarge);
        }

        check_directory(&self.directory)?;
        let _lock = self.lock()?;
        let slot = self.scan()?.ok_or(DeadLetterError::Full)?;
        let staging = self.directory.join(STAGING);
        match fs::remove_file(&staging) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error.into()),
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&staging)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(staging, self.directory.join(format!("{slot}.json")))?;
        #[cfg(unix)]
        File::open(&self.directory)?.sync_all()?;
        Ok(slot)
    }

    fn lock(&self) -> Result<File, DeadLetterError> {
        let path = self.directory.join(LOCK);
        let file = match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                check_file(&fs::symlink_metadata(&path)?, 0)?;
                OpenOptions::new().write(true).open(path)?
            }
            Err(error) => return Err(error.into()),
        };
        check_file(&file.metadata()?, 0)?;
        file.lock()?;
        Ok(file)
    }

    // Called with the directory lock held. Fixed names bound the entry count even after a crash.
    fn scan(&self) -> Result<Option<usize>, DeadLetterError> {
        let mut used = vec![false; self.capacity];
        for entry in fs::read_dir(&self.directory)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_str().ok_or(DeadLetterError::UnsafePath)?;
            let max_bytes = match name {
                LOCK => 0,
                STAGING => MAX_RECORD_BYTES,
                _ => {
                    let slot: usize = name
                        .strip_suffix(".json")
                        .and_then(|stem| stem.parse().ok())
                        .filter(|&slot| slot < self.capacity)
                        .ok_or(DeadLetterError::UnsafePath)?;
                    if name != format!("{slot}.json") || used[slot] {
                        return Err(DeadLetterError::UnsafePath);
                    }
                    used[slot] = true;
                    MAX_RECORD_BYTES
                }
            };
            check_file(&fs::symlink_metadata(entry.path())?, max_bytes)?;
        }
        Ok(used.iter().position(|&occupied| !occupied))
    }
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Schema {
    EventGrid,
    CloudEvents,
}

// Only crate-owned enums and numbers are persisted; never copy envelope or URL text.
#[derive(Serialize)]
struct Record {
    version: u8,
    schema: Schema,
    failed_at_unix_ms: i64,
    failure: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<u16>,
}

fn check_directory(directory: &Path) -> Result<(), DeadLetterError> {
    if !directory.is_absolute() || directory.parent().is_none() {
        return Err(DeadLetterError::UnsafePath);
    }
    for component in directory.components() {
        match component {
            Component::ParentDir => return Err(DeadLetterError::UnsafePath),
            #[cfg(windows)]
            Component::Prefix(prefix)
                if !matches!(
                    prefix.kind(),
                    std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)
                ) =>
            {
                return Err(DeadLetterError::UnsafePath);
            }
            #[cfg(windows)]
            Component::Normal(name) => {
                let name = name.to_str().ok_or(DeadLetterError::UnsafePath)?;
                if name.contains([':', '/', '\\']) || name.ends_with(['.', ' ']) {
                    return Err(DeadLetterError::UnsafePath);
                }
            }
            _ => (),
        }
    }
    for ancestor in directory.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let metadata = fs::symlink_metadata(ancestor)?;
        if is_link(&metadata) || !metadata.is_dir() {
            return Err(DeadLetterError::UnsafePath);
        }
    }
    Ok(())
}

fn check_file(metadata: &Metadata, max_bytes: usize) -> Result<(), DeadLetterError> {
    if is_link(metadata) || !metadata.is_file() {
        return Err(DeadLetterError::UnsafePath);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        if metadata.nlink() != 1 {
            return Err(DeadLetterError::UnsafePath);
        }
    }
    if metadata.len() > max_bytes as u64 {
        return Err(DeadLetterError::TooLarge);
    }
    Ok(())
}

fn is_link(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    metadata.is_symlink()
}
