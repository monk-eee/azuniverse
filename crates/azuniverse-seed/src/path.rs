use std::fs::{self, File, Metadata};
use std::io::Read as _;
use std::path::Path;

use crate::PayloadError;

/// Whether `part` is a file-name component that is safe on every platform:
/// not empty, `.` or `..`, no separators, drive or wildcard characters, no
/// trailing dot or space, and no Windows device name (even with an extension).
pub(crate) fn portable_component(part: &str) -> bool {
    if part.is_empty()
        || part.ends_with(['.', ' '])
        || part
            .chars()
            .any(|c| c.is_control() || matches!(c, '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*'))
    {
        return false;
    }
    let stem = part
        .split_once('.')
        .map_or(part, |(stem, _)| stem)
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    let numbered_device = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|number| {
            matches!(
                number,
                "1" | "2"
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
        });
    !numbered_device
        && !matches!(
            stem.as_str(),
            "CON" | "NUL" | "AUX" | "PRN" | "CONIN$" | "CONOUT$"
        )
}

/// Reads `name`, a `/`-separated relative path, from beneath `root`.
///
/// Every component must be portable, no component may be a symbolic link or
/// Windows reparse point, and the canonical result must stay under the
/// canonical root. At most `limit` bytes are read.
pub(crate) fn read_contained(
    root: &Path,
    name: &str,
    limit: usize,
) -> Result<Vec<u8>, PayloadError> {
    if !name.split('/').all(portable_component) {
        return Err(PayloadError::UnsafePath);
    }
    let mut parts = name.split('/').peekable();
    let mut path = root.to_path_buf();
    while let Some(part) = parts.next() {
        path.push(part);
        let metadata = fs::symlink_metadata(&path).map_err(PayloadError::Io)?;
        if is_link(&metadata) {
            return Err(PayloadError::Link);
        }
        let last = parts.peek().is_none();
        if (last && !metadata.is_file()) || (!last && !metadata.is_dir()) {
            return Err(PayloadError::NotAFile);
        }
    }
    let root = if root.as_os_str().is_empty() {
        Path::new(".")
    } else {
        root
    };
    let canonical = path.canonicalize().map_err(PayloadError::Io)?;
    if !canonical.starts_with(root.canonicalize().map_err(PayloadError::Io)?) {
        return Err(PayloadError::OutsideRoot);
    }
    let file = File::open(&canonical).map_err(PayloadError::Io)?;
    let metadata = file.metadata().map_err(PayloadError::Io)?;
    if !metadata.is_file() {
        return Err(PayloadError::NotAFile);
    }
    let limit_u64 = u64::try_from(limit).unwrap_or(u64::MAX);
    let too_large = PayloadError::TooLarge { limit };
    if metadata.len() > limit_u64 {
        return Err(too_large);
    }
    let mut bytes = Vec::new();
    file.take(limit_u64.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(PayloadError::Io)?;
    if bytes.len() > limit {
        return Err(too_large);
    }
    Ok(bytes)
}

fn is_link(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    metadata.is_symlink()
}

/// Creates a symbolic link for tests, or `None` where the platform or the
/// current user cannot (unprivileged Windows).
#[cfg(test)]
pub(crate) fn try_symlink(target: &Path, link: &Path) -> std::io::Result<Option<()>> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).map(Some)
    }
    #[cfg(windows)]
    {
        let created = if target.is_dir() {
            std::os::windows::fs::symlink_dir(target, link)
        } else {
            std::os::windows::fs::symlink_file(target, link)
        };
        match created {
            Ok(()) => Ok(Some(())),
            Err(error)
                if error.kind() == std::io::ErrorKind::PermissionDenied
                    || error.raw_os_error() == Some(1314) =>
            {
                try_junction(target, link)
            }
            Err(error) => Err(error),
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (target, link);
        Ok(None)
    }
}

/// Unprivileged Windows users can still create directory junctions, which
/// are reparse points too.
#[cfg(all(test, windows))]
fn try_junction(target: &Path, link: &Path) -> std::io::Result<Option<()>> {
    if !target.is_dir() {
        return Ok(None);
    }
    let status = std::process::Command::new("cmd")
        .arg("/C")
        .arg("mklink")
        .arg("/J")
        .arg(link)
        .arg(target)
        .stdout(std::process::Stdio::null())
        .status()?;
    Ok(status.success().then_some(()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portable_components_reject_traversal_drives_and_devices() {
        for part in ["data.bin", "a b", "nested_1", "COM10", "console", "LPT0"] {
            assert!(portable_component(part), "{part}");
        }
        for part in [
            "",
            ".",
            "..",
            "x.",
            "x ",
            "C:",
            "a\\b",
            "a*b",
            "a?b",
            "a|b",
            "CON",
            "nul.txt",
            "Com1",
            "lpt\u{b9}.log",
            "CONIN$",
            "tab\there",
        ] {
            assert!(!portable_component(part), "{part:?}");
        }
    }
}
