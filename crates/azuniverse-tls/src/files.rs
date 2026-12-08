use std::{
    fs::{self, File, Metadata},
    io::{self, Read, Write},
    path::{Component, Path},
};

use zeroize::Zeroizing;

use crate::TlsError;

const MAX_MATERIAL: usize = 1024 * 1024;

/// How filesystem paths for caller-supplied TLS material are validated.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum FileLoadPolicy {
    /// Refuse symlinks, Windows reparse points, device paths, and `..` parent
    /// components (default).
    #[default]
    Strict,
    /// Permit symlinks and `..` parent components (for example Kubernetes
    /// secret mounts or macOS `/var` -> `/private/var`), while still enforcing
    /// the regular-file target check, refusing device paths, and enforcing the
    /// encoded-material size cap.
    AllowLinksAndParentComponents,
}

pub(crate) fn require_directory(path: &Path) -> Result<(), TlsError> {
    validate_path(path, false)?;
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

pub(crate) fn validate_filename(name: &str) -> Result<(), TlsError> {
    if name.is_empty() || name.contains(['/', '\\']) || name.chars().any(char::is_control) {
        return Err(TlsError::UnsafePath);
    }
    let path = Path::new(name);
    let mut components = path.components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(_)), None) => validate_path(path, false),
        _ => Err(TlsError::UnsafePath),
    }
}

fn validate_path(path: &Path, allow_parent_dir: bool) -> Result<(), TlsError> {
    if path.as_os_str().is_empty() || (path.has_root() && !path.is_absolute()) {
        return Err(TlsError::UnsafePath);
    }
    for component in path.components() {
        match component {
            Component::ParentDir if !allow_parent_dir => return Err(TlsError::UnsafePath),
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
    read_with_policy(path, private, FileLoadPolicy::Strict)
}

pub(crate) fn read_with_policy(
    path: &Path,
    private: bool,
    policy: FileLoadPolicy,
) -> Result<Zeroizing<Vec<u8>>, TlsError> {
    let allow_links = matches!(policy, FileLoadPolicy::AllowLinksAndParentComponents);
    validate_path(path, allow_links)?;
    if !allow_links {
        let parent = path.parent().ok_or(TlsError::UnsafePath)?;
        require_directory(if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        })?;
    }
    let metadata = if allow_links {
        fs::metadata(path).map_err(TlsError::io("inspect TLS material"))?
    } else {
        fs::symlink_metadata(path).map_err(TlsError::io("inspect TLS material"))?
    };
    check_file(&metadata, private, allow_links)?;
    let file = File::open(path).map_err(TlsError::io("open TLS material"))?;
    check_file(
        &file
            .metadata()
            .map_err(TlsError::io("inspect opened TLS material"))?,
        private,
        allow_links,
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

fn check_file(metadata: &Metadata, private: bool, allow_links: bool) -> Result<(), TlsError> {
    if (!allow_links && is_link(metadata)) || !metadata.is_file() {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_filename_accepts_single_normal_names_and_refuses_unsafe_ones() {
        for ok in ["azuifer-dev.crt", "azuifer-dev.key", "local-ca.pem"] {
            assert!(validate_filename(ok).is_ok(), "{ok:?}");
        }
        for bad in [
            "",
            ".",
            "..",
            "sub/cert.crt",
            "sub\\cert.crt",
            "/abs.crt",
            "\\abs.crt",
            "bad\0.crt",
        ] {
            assert!(
                matches!(validate_filename(bad), Err(TlsError::UnsafePath)),
                "{bad:?}"
            );
        }
        #[cfg(windows)]
        for bad in ["NUL", "CON.crt", "COM1", "trailing."] {
            assert!(
                matches!(validate_filename(bad), Err(TlsError::UnsafePath)),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn allow_links_policy_still_enforces_size_cap_and_device_refusal() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let oversized = dir.path().join("big.pem");
        fs::write(&oversized, vec![b'x'; MAX_MATERIAL + 1])?;
        assert!(matches!(
            read_with_policy(
                &oversized,
                false,
                FileLoadPolicy::AllowLinksAndParentComponents
            ),
            Err(TlsError::MaterialTooLarge)
        ));
        assert!(matches!(
            read_with_policy(
                dir.path(),
                false,
                FileLoadPolicy::AllowLinksAndParentComponents
            ),
            Err(TlsError::UnsafePath)
        ));
        #[cfg(windows)]
        for dev in [Path::new(r"\\.\NUL"), &dir.path().join("CON")] {
            assert!(matches!(
                read_with_policy(dev, false, FileLoadPolicy::AllowLinksAndParentComponents),
                Err(TlsError::UnsafePath)
            ));
        }
        #[cfg(unix)]
        assert!(matches!(
            read_with_policy(
                Path::new("/dev/null"),
                false,
                FileLoadPolicy::AllowLinksAndParentComponents
            ),
            Err(TlsError::UnsafePath)
        ));
        Ok(())
    }
}
