//! Files that only the user who runs the product may open, such as keys and databases, and the
//! folder that holds them.
//!
//! Unix has file modes. On Windows a file gets the permissions of its folder, and `std` can't
//! change them, so this runs `icacls`, which is part of Windows. Accounts and groups that
//! someone granted access by name keep it; only groups that hold everybody are removed.
//!
//! No file is safe in a folder where others can add and rename files. [`prepare_data_dir`]
//! warns about that. The other functions make the best of it.

use std::collections::BTreeSet;
use std::fmt;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use tempfile::{NamedTempFile, TempDir, TempPath};

/// A file or folder that other users of this computer may be able to open.
#[derive(Debug)]
pub struct NotPrivate {
    file: PathBuf,
    reason: io::Error,
}

impl fmt::Display for NotPrivate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "other users of this computer may be able to open {}, and that could not be \
             changed: {}",
            self.file.display(),
            self.reason
        )
    }
}

impl std::error::Error for NotPrivate {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.reason)
    }
}

/// Creates the product's data folder if it doesn't exist. Call it at every start, before
/// anything else in the folder.
///
/// On Windows, only the current user can open a new folder and what is created in it. On Unix
/// it gets the usual permissions, with which others can't change it. A folder that exists stays
/// as it is. If others can add or rename files there, this logs a warning, once per process,
/// with the command that stops them.
///
/// Runs a program on Windows. Call it off the async threads.
///
/// # Errors
///
/// Returns the error if the folder can't be created or read, or if someone else put files into
/// it while it was created.
pub fn prepare_data_dir(path: &Path) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    match fs::create_dir(path) {
        Ok(()) => system::protect_new_folder(path)?,
        Err(_) if path.is_dir() => {}
        Err(error) => return Err(error),
    }
    static WARNED: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());
    let path = fs::canonicalize(path)?;
    let mut warned = WARNED.lock().unwrap_or_else(PoisonError::into_inner);
    if warned.contains(&path) {
        return Ok(());
    }
    if let Some(problem) = system::folder_problem(&path) {
        warn(&problem);
        warned.insert(path);
    }
    Ok(())
}

/// Creates a temporary folder that only the current user can open. Under a service account,
/// the usual place for them lets every user add files on Windows.
///
/// # Errors
///
/// Returns the error if the folder can't be created, or if someone else put files into it
/// meanwhile.
pub fn create_private_temp_dir(prefix: &str) -> io::Result<TempDir> {
    let folder = system::create_temp_dir(prefix)?;
    system::protect_new_folder(folder.path())?;
    Ok(folder)
}

/// Writes a file that only the current user may open, such as a key or token, and replaces an
/// existing one. Logs a warning if others can open it, for example on a drive without
/// permissions.
///
/// The file is complete or not there at all. Nobody else can open it while it is written.
/// Runs a program on Windows. Call it off the async threads.
///
/// # Errors
///
/// Returns the error if the file can't be written, or if someone replaced it meanwhile.
pub fn write_private_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write(path, bytes, Readers::Nobody, |temp| Ok(temp.persist(path)?))?;
    keep_private_or_warn(path);
    Ok(())
}

/// Like [`write_private_file`], but never replaces a file.
///
/// # Errors
///
/// Also returns [`io::ErrorKind::AlreadyExists`].
pub fn write_new_private_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write(path, bytes, Readers::Nobody, |temp| {
        Ok(temp.persist_noclobber(path)?)
    })?;
    keep_private_or_warn(path);
    Ok(())
}

/// Writes a file that others may read but not change, such as a public certificate, and
/// replaces an existing one. Someone who could change it could put in a certificate of their
/// own, and the user would trust it.
///
/// On Windows, others can read it only if its folder lets them. A file that is mounted on its own,
/// for example into a container, can't be replaced. This writes into it instead.
///
/// # Errors
///
/// Returns the error if the file can't be written, or if someone replaced it meanwhile.
pub fn write_public_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    const SHARING_VIOLATION: i32 = 32;
    write(path, bytes, Readers::Everybody, |temp| {
        match temp.persist(path) {
            Ok(()) => Ok(()),
            Err(error) if cfg!(unix) && error.error.kind() == io::ErrorKind::ResourceBusy => {
                write_into(path, bytes)
            }
            // A Windows reader can prevent replacing the certificate without preventing reads.
            Err(error)
                if cfg!(windows)
                    && (error.error.kind() == io::ErrorKind::PermissionDenied
                        || error.error.raw_os_error() == Some(SHARING_VIOLATION))
                    && is_link(path).is_ok_and(|link| !link)
                    && fs::metadata(path).is_ok_and(|metadata| metadata.is_file()) =>
            {
                if fs::read(path).is_ok_and(|old| old == bytes) {
                    Ok(())
                } else {
                    Err(error.into())
                }
            }
            Err(error) => Err(error.into()),
        }
    })?;
    if let Err(reason) = system::protect(path, Readers::Everybody) {
        warn(&format_args!(
            "other users of this computer may be able to change {}, and that could not be \
             stopped: {reason}",
            path.display()
        ));
    }
    Ok(())
}

/// Only for a file that is mounted on its own. Whoever mounted it chose the file.
fn write_into(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let write = || {
        if !fs::symlink_metadata(path)?.is_file() {
            return Err(io::Error::other("it isn't a regular file"));
        }
        let mut file = match fs::OpenOptions::new().write(true).open(path) {
            Ok(file) => file,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem
                ) && fs::read(path).is_ok_and(|old| old == bytes) =>
            {
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        file.write_all(bytes)?;
        file.set_len(bytes.len() as u64)?;
        file.sync_all()
    };
    write().map_err(|error| {
        let text = format!(
            "could not write {}, which is mounted as a file of its own: {error}",
            path.display()
        );
        io::Error::new(error.kind(), text)
    })
}

fn write(
    path: &Path,
    bytes: &[u8],
    readers: Readers,
    persist: impl FnOnce(TempPath) -> io::Result<()>,
) -> io::Result<()> {
    let directory = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temp = system::create_in(directory)?;
    // If this fails, the callers warn about the finished file.
    let _ = system::set_permissions(temp.path(), readers);
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    // Windows can't rename it while it is open and closed to others.
    let (file, temp) = temp.into_parts();
    drop(file);
    persist(temp)?;
    // Who can rename files in this folder could have put another one in its place.
    if fs::read(path)? == bytes {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "someone else replaced {} while it was written",
            path.display()
        )))
    }
}

/// Takes access to a file or folder away from other users of this computer. On Windows,
/// accounts and groups with access by name keep it. Does nothing if `path` doesn't exist.
///
/// Runs a program on Windows. Call it off the async threads.
///
/// # Errors
///
/// Returns [`NotPrivate`] if others can still open it, or if it is a link.
pub fn keep_private(path: &Path) -> Result<(), NotPrivate> {
    match fs::symlink_metadata(path) {
        Ok(_) => system::protect(path, Readers::Nobody),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
    .map_err(|reason| NotPrivate {
        file: path.to_owned(),
        reason,
    })
}

/// Like [`keep_private`], but logs a warning if others can still open `path`. Without a log,
/// it prints the warning to standard error.
pub fn keep_private_or_warn(path: &Path) {
    if let Err(problem) = keep_private(path) {
        warn(&problem);
    }
}

/// Lets only the current user open the SQLite database `path` and its `-wal` and `-shm` files,
/// or warns like [`keep_private_or_warn`]. Call it before SQLite opens the database, and only
/// while your process holds the product's lock.
///
/// Creates a missing database itself, closed to others from the start. On Unix, SQLite gives its
/// side files the mode of the database. On Windows it doesn't, and a clean stop deletes them, so
/// this creates them as well. If others can add files to the folder, it insists on replacing side
/// files that aren't needed.
///
/// Returns whether the database is new. SQLite replaces the side files of an empty database, so
/// then let it switch to write-ahead logging, close it, and call this again before you open it to
/// write data.
///
/// Runs a program on Windows. Call it off the async threads.
///
/// # Errors
///
/// On Windows, returns the error if the database cannot be opened for writing, or if another
/// program has a side file open that someone else could have put there.
pub fn keep_database_private(path: &Path) -> io::Result<bool> {
    let side_file = |suffix: &str| {
        let mut file = path.as_os_str().to_owned();
        file.push(suffix);
        PathBuf::from(file)
    };
    let side_files = [side_file("-wal"), side_file("-shm")];
    #[cfg(windows)]
    let new = match system::create(path) {
        Ok(()) => true,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            system::check_database(path)?;
            false
        }
        Err(error) => return Err(error),
    };
    #[cfg(unix)]
    let new = system::create(path).is_ok();
    let open_folder = system::others_can_add_files(path);
    if !new {
        // In a private folder, a program that has them open is the user's own. Files from before
        // the folder was private go away here as well.
        let removed = system::remove_unused(path, &side_files);
        if open_folder {
            removed?;
        }
    }
    system::create_side_files(&side_files);
    if cfg!(unix) {
        // Beside a database that others can open, private side files would only lock them out.
        match keep_private(path) {
            Ok(()) => side_files
                .iter()
                .for_each(|file| keep_private_or_warn(file)),
            Err(problem) => warn(&problem),
        }
    } else {
        std::thread::scope(|scope| {
            scope.spawn(|| keep_private_or_warn(path));
            for file in &side_files {
                scope.spawn(|| keep_private_or_warn(file));
            }
        });
    }
    if open_folder {
        for file in &side_files {
            system::take_over(file, path)?;
        }
    }
    Ok(new)
}

/// Who else may read a file. Nobody else may change it.
#[derive(Clone, Copy, PartialEq)]
enum Readers {
    Nobody,
    Everybody,
}

fn warn(problem: &dyn fmt::Display) {
    if tracing::enabled!(tracing::Level::WARN) {
        tracing::warn!("{problem}");
    } else {
        crate::print_error(format_args!("warning: {problem}"));
    }
}

fn is_link(path: &Path) -> io::Result<bool> {
    let metadata = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    {
        const REPARSE_POINT: u32 = 0x400;
        use std::os::windows::fs::MetadataExt as _;
        Ok(metadata.file_attributes() & REPARSE_POINT != 0)
    }
    #[cfg(not(windows))]
    Ok(metadata.is_symlink())
}

#[cfg(unix)]
mod system {
    use std::fs::Permissions;
    use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _};

    use super::{NamedTempFile, Path, PathBuf, Readers, TempDir, fs, io, is_link};

    pub(super) fn create_temp_dir(prefix: &str) -> io::Result<TempDir> {
        tempfile::Builder::new()
            .prefix(prefix)
            .permissions(Permissions::from_mode(0o700))
            .tempdir()
    }

    pub(super) fn create_in(directory: &Path) -> io::Result<NamedTempFile> {
        NamedTempFile::new_in(directory)
    }

    pub(super) fn create(file: &Path) -> io::Result<()> {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true).mode(0o600);
        options.open(file).map(drop)
    }

    pub(super) fn protect(path: &Path, readers: Readers) -> io::Result<()> {
        set_permissions(path, readers)
    }

    pub(super) fn set_permissions(path: &Path, readers: Readers) -> io::Result<()> {
        if is_link(path)? {
            return Err(io::Error::other("it is a link"));
        }
        let mode = fs::metadata(path)?.permissions().mode() & 0o7777;
        let wanted = match readers {
            Readers::Nobody => mode & !0o077,
            Readers::Everybody => (mode & !0o022) | 0o444,
        };
        if mode == wanted {
            return Ok(());
        }
        fs::set_permissions(path, Permissions::from_mode(wanted))?;
        // Some drives accept a new mode and ignore it.
        if fs::metadata(path)?.permissions().mode() & 0o7777 == wanted {
            Ok(())
        } else {
            Err(io::Error::other("this drive doesn't store permissions"))
        }
    }

    /// The usual permissions keep others from changing it.
    pub(super) fn protect_new_folder(_: &Path) -> io::Result<()> {
        Ok(())
    }

    pub(super) fn folder_problem(folder: &Path) -> Option<String> {
        let metadata = fs::metadata(folder).ok()?;
        let mode = metadata.mode();
        // Many systems give each user a group of their own, with the same number.
        let group = mode & 0o020 != 0 && metadata.gid() != metadata.uid();
        let shown = folder.display();
        if !group && mode & 0o002 == 0 {
            None
        } else if mode & 0o1000 != 0 {
            // Everybody needs such a folder, for example `/tmp`.
            Some(format!(
                "other users of this computer can add files to {shown}, so they could put keys and \
                 certificates there before you. Use a folder of your own inside it"
            ))
        } else {
            // A file without a name shows as whom this process creates files.
            let user = tempfile::tempfile_in(folder).and_then(|file| file.metadata());
            let user = user.ok().map(|metadata| metadata.uid());
            Some(format!(
                "other users of this computer can add and rename files in {shown}, so they could \
                 replace keys and certificates. {}",
                folder
                    .to_str()
                    .filter(|path| !path.chars().any(char::is_control))
                    .map_or_else(
                        || "Use a folder of your own or remove group and other write permissions \
                            from this folder after checking its owner"
                            .to_owned(),
                        |path| advice(path, metadata.uid(), user),
                    )
            ))
        }
    }

    /// Without its access for everybody, a folder of another user would lock out the product.
    ///
    pub(super) fn advice(folder: &str, owner: u32, user: Option<u32>) -> String {
        let Some(user) = user else {
            return format!(
                "The folder belongs to user {owner}, but the product's user could not be \
                 determined. Stop the product and check its user and the folder's ownership \
                 before removing group and other write permissions"
            );
        };
        let folder = quote(folder);
        let chmod = format!("chmod go-w {folder}");
        let container = "For a container, use the folder's path on the host.";
        let unshare = " With the default rootless Podman mapping, run it in the shell that \
                       `podman unshare` opens.";
        let other_mappings = " For custom user mappings, check the container's mapping before \
                              changing permissions or ownership.";
        if user == owner || user == 0 {
            let unshare = if owner == 0 { "" } else { unshare };
            return format!(
                "Stop the product and run as the folder's owner or an administrator: `{chmod}`. \
                 {container}{unshare}{other_mappings}"
            );
        }
        format!(
            "The folder belongs to user {owner}, but the product runs as user {user}. Stop the \
             product and run as an administrator: `chown {user} {folder} && {chmod}`. \
             {container}{unshare}{other_mappings}"
        )
    }

    /// Quotes a path for a POSIX shell, so that the command can be copied as it is.
    fn quote(text: &str) -> String {
        format!("'{}'", text.replace('\'', r"'\''"))
    }

    /// Not needed: SQLite gives its side files the mode of the database. And another program may
    /// have them open, which would then lose its changes.
    pub(super) fn others_can_add_files(_: &Path) -> bool {
        false
    }

    /// If this created them, they would belong to a user who then can't open the database, and
    /// lock out the one who can.
    pub(super) fn create_side_files(_: &[PathBuf]) {}

    /// Azuniverse 0.3.9 left empty side files behind that belong to another user and lock out the
    /// one who can open the database. Whoever can't open it must not delete them: its owner may
    /// be using them in another program.
    pub(super) fn remove_unused(database: &Path, side_files: &[PathBuf]) -> io::Result<()> {
        let open = |file: &Path| fs::OpenOptions::new().read(true).write(true).open(file);
        let useless = |file: &&PathBuf| {
            fs::symlink_metadata(file)
                .is_ok_and(|metadata| metadata.is_file() && metadata.len() == 0)
                && open(file).is_err_and(|error| error.kind() == io::ErrorKind::PermissionDenied)
        };
        let useless: Vec<_> = side_files.iter().filter(useless).collect();
        // Closing the database again would drop SQLite's locks if this process had it open.
        if !useless.is_empty()
            && fs::symlink_metadata(database).is_ok_and(|metadata| metadata.is_file())
            && open(database).is_ok()
        {
            for file in useless {
                fs::remove_file(file)?;
            }
        }
        Ok(())
    }

    pub(super) fn take_over(_: &Path, _: &Path) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(windows)]
#[path = "private_files_windows.rs"]
mod system;

#[cfg(test)]
#[path = "private_files_tests.rs"]
mod tests;
