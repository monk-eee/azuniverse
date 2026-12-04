use std::{
    fs::{self, File, Metadata},
    io::{self, Read, Write},
    path::{Component, Path},
};

use zeroize::Zeroizing;

use crate::TlsError;

const MAX_MATERIAL: usize = 1024 * 1024;

pub(crate) fn require_directory(path: &Path) -> Result<(), TlsError> {
    validate_path(path)?;
    let ancestors: Vec<_> = path
        .ancestors()
        .filter(|part| !part.as_os_str().is_empty())
        .collect();
    for ancestor in ancestors.into_iter().rev() {
        let metadata =
            fs::symlink_metadata(ancestor).map_err(TlsError::io("inspect TLS directory"))?;
        if is_link(&metadata) || !metadata.is_dir() {
            return Err(TlsError::UnsafePath);
        }
    }
    Ok(())
}

fn validate_path(path: &Path) -> Result<(), TlsError> {
    if path.as_os_str().is_empty() || (path.has_root() && !path.is_absolute()) {
        return Err(TlsError::UnsafePath);
    }
    for component in path.components() {
        match component {
            Component::ParentDir => return Err(TlsError::UnsafePath),
            Component::Prefix(prefix) => {
                use std::path::Prefix;
                if !path.is_absolute()
                    || !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
                {
                    return Err(TlsError::UnsafePath);
                }
            }
            #[cfg(windows)]
            Component::Normal(name) => {
                let text = name.to_string_lossy();
                let stem = text
                    .split('.')
                    .next()
                    .unwrap_or("")
                    .trim_end()
                    .to_ascii_uppercase();
                if text.contains([':', '<', '>', '"', '|', '?', '*', '\\', '/'])
                    || text.ends_with(['.', ' '])
                    || text.chars().any(char::is_control)
                    || matches!(
                        stem.as_str(),
                        "CON" | "NUL" | "PRN" | "AUX" | "CONIN$" | "CONOUT$"
                    )
                    || ["COM", "LPT"].into_iter().any(|prefix| {
                        stem.strip_prefix(prefix).is_some_and(|suffix| {
                            matches!(
                                suffix,
                                "0" | "1"
                                    | "2"
                                    | "3"
                                    | "4"
                                    | "5"
                                    | "6"
                                    | "7"
                                    | "8"
                                    | "9"
                                    | "\u{b9}"
                                    | "\u{b2}"
                                    | "\u{b3}"
                            )
                        })
                    })
                {
                    return Err(TlsError::UnsafePath);
                }
            }
            _ => {}
        }
    }
    Ok(())
}

pub(crate) fn is_missing(error: &TlsError) -> bool {
    matches!(error, TlsError::Io { source, .. } if source.kind() == io::ErrorKind::NotFound)
}

pub(crate) fn read(path: &Path, private: bool) -> Result<Zeroizing<Vec<u8>>, TlsError> {
    validate_path(path)?;
    let parent = path.parent().ok_or(TlsError::UnsafePath)?;
    require_directory(if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    })?;
    let metadata = fs::symlink_metadata(path).map_err(TlsError::io("inspect TLS material"))?;
    check_file(&metadata, private)?;
    let file = File::open(path).map_err(TlsError::io("open TLS material"))?;
    check_file(
        &file
            .metadata()
            .map_err(TlsError::io("inspect opened TLS material"))?,
        private,
    )?;
    let mut bytes = Zeroizing::new(Vec::new());
    file.take(MAX_MATERIAL as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(TlsError::io("read TLS material"))?;
    if bytes.len() > MAX_MATERIAL {
        return Err(TlsError::MaterialTooLarge);
    }
    Ok(bytes)
}

fn check_file(metadata: &Metadata, private: bool) -> Result<(), TlsError> {
    if is_link(metadata) || !metadata.is_file() {
        return Err(TlsError::UnsafePath);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        if private && (metadata.mode() & 0o077 != 0 || metadata.nlink() != 1) {
            return Err(TlsError::InsecurePrivateFile);
        }
    }
    #[cfg(not(unix))]
    let _ = private;
    Ok(())
}

pub(crate) fn persist_new(path: &Path, bytes: &[u8]) -> Result<(), TlsError> {
    let directory = path.parent().ok_or(TlsError::UnsafePath)?;
    require_directory(directory)?;
    let mut temp = tempfile::NamedTempFile::new_in(directory)
        .map_err(TlsError::io("create private CA staging file"))?;
    temp.write_all(bytes)
        .and_then(|()| temp.as_file().sync_all())
        .map_err(TlsError::io("write and sync CA bundle"))?;
    temp.persist_noclobber(path)
        .map_err(|error| TlsError::io("publish CA bundle")(error.error))?;
    #[cfg(unix)]
    File::open(directory)
        .and_then(|dir| dir.sync_all())
        .map_err(TlsError::io("sync CA directory"))?;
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
