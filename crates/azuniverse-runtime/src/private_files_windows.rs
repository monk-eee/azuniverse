//! `icacls` and `whoami`, because `std` has no permissions for Windows.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs::OpenOptions;
use std::os::windows::fs::OpenOptionsExt as _;
use std::os::windows::process::CommandExt as _;
use std::process::{Command, Output, Stdio};
use std::sync::OnceLock;
use std::time::Duration;

use super::{NamedTempFile, Path, PathBuf, Readers, TempDir, fs, io, is_link};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const SYSTEM: &str = "S-1-5-18";
const ADMINISTRATORS: &str = "S-1-5-32-544";
/// Whoever owns the file, so that a start by an administrator or a service doesn't lock out the
/// user who created it.
const OWNER: &str = "S-1-3-4";
/// Groups that hold everybody, or everybody who signed in in some way, with their short names in
/// a security descriptor.
const EVERYBODY: [(&str, &str); 14] = [
    ("WD", "S-1-1-0"),
    ("AU", "S-1-5-11"),
    ("BU", "S-1-5-32-545"),
    ("BG", "S-1-5-32-546"),
    ("AN", "S-1-5-7"),
    ("IU", "S-1-5-4"),
    ("NU", "S-1-5-2"),
    ("SU", "S-1-5-6"),
    ("-", "S-1-5-3"),
    ("-", "S-1-5-14"),
    ("-", "S-1-5-15"),
    ("-", "S-1-5-113"),
    ("-", "S-1-2-0"),
    ("-", "S-1-2-1"),
];
/// Domain Users and Domain Guests: the last part of the ID, after the domain's own.
const EVERYBODY_IN_DOMAIN: [(&str, &str); 2] = [("DU", "-513"), ("DG", "-514")];
/// Reading, running and waiting, in their specific and their generic form.
const READ: u32 = 0x0012_00a9 | 0x8000_0000 | 0x2000_0000;

pub(super) fn create_temp_dir(prefix: &str) -> io::Result<TempDir> {
    TempDir::with_prefix(prefix)
}

pub(super) fn create_in(directory: &Path) -> io::Result<NamedTempFile> {
    // Nobody else can open, rename or delete it while it is open.
    tempfile::Builder::new().make_in(directory, |path| {
        OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .share_mode(0)
            .open(path)
    })
}

/// Creates an empty file that nobody else can open, not even before its permissions are set.
pub(super) fn create(file: &Path) -> io::Result<()> {
    let mut options = OpenOptions::new();
    let _open = options
        .write(true)
        .create_new(true)
        .share_mode(0)
        .open(file)?;
    // If this fails, the caller's own check says so.
    let _ = set_permissions(file, Readers::Nobody);
    Ok(())
}

/// Check before changing any side files. They may belong to a user who can open the database.
pub(super) fn check_database(database: &Path) -> io::Result<()> {
    if is_link(database)? {
        return Err(io::Error::other("the database is a link"));
    }
    OpenOptions::new()
        .read(true)
        .write(true)
        .open(database)
        .map(drop)
}

pub(super) fn create_side_files(side_files: &[PathBuf]) {
    for file in side_files {
        let _ = create(file);
    }
}

/// Sets the permissions of an existing file or folder, and checks that nobody opened the file
/// before that.
pub(super) fn protect(path: &Path, readers: Readers) -> io::Result<()> {
    let changed = set_permissions(path, readers)?;
    if changed && !path.is_dir() && in_use(path) {
        return Err(io::Error::other(
            "another program opened it before it was protected. Close that program and start \
             again",
        ));
    }
    Ok(())
}

/// Returns whether they had to be changed. Starting a program takes about 50 ms, so a path that
/// is fine already needs only one.
pub(super) fn set_permissions(path: &Path, readers: Readers) -> io::Result<bool> {
    if is_link(path)? {
        return Err(io::Error::other("it is a link"));
    }
    let access = look(path)?;
    if access.allows(readers) {
        return Ok(false);
    }
    tighten(path, &access, readers, &BTreeSet::new())?;
    // `icacls` also reports success when an entry stayed, and on drives such as FAT and exFAT,
    // where nothing can be set.
    let access = look(path)?;
    if access.allows(readers) {
        Ok(true)
    } else if access.unrestricted {
        let reason = "this drive doesn't store permissions";
        Err(io::Error::new(io::ErrorKind::Unsupported, reason))
    } else {
        Err(io::Error::other("Windows kept the old permissions"))
    }
}

/// Whether another program has the file open. Waits a moment for programs that look at every new
/// file, such as virus scanners.
fn in_use(file: &Path) -> bool {
    const SHARING_VIOLATION: i32 = 32;
    (0..20).all(|attempt| {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(50));
        }
        OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(file)
            .is_err_and(|error| error.raw_os_error() == Some(SHARING_VIOLATION))
    })
}

/// Closes a folder that this process has just created. Until now, others could put files into it
/// or put a folder of their own in its place.
pub(super) fn protect_new_folder(path: &Path) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    // Not every user may see the permissions of the system's temporary folder. Expect others there.
    let parent = look(parent).ok();
    let others_were_able_to = parent
        .as_ref()
        .is_none_or(|parent| parent.changed_by_everybody);
    let result = match set_permissions(path, Readers::Nobody) {
        Ok(changed) if changed || others_were_able_to => {
            match_access(path, &parent.unwrap_or_default().named)
        }
        Ok(_) => Ok(()),
        // Nobody can be kept out on such a drive. `folder_problem` warns about it.
        Err(error) if error.kind() == io::ErrorKind::Unsupported => Ok(()),
        Err(error) => Err(error),
    };
    // `icacls` changes a link itself, not the folder behind it. From here on nobody else can put
    // one in its place.
    let result = result.and_then(|()| {
        if is_link(path)? {
            Err(io::Error::other("it is a link"))
        } else {
            Ok(())
        }
    });
    result.map_err(|error| {
        io::Error::other(format!(
            "could not close the new folder {} to other users: {error}. Create it yourself, or \
             use another one",
            path.display()
        ))
    })?;
    if fs::read_dir(path)?.next().is_none() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "someone else put files into {} while it was created. Delete the folder and start \
             again",
            path.display()
        )))
    }
}

pub(super) fn folder_problem(folder: &Path) -> Option<String> {
    let shown = folder.display().to_string();
    let shown = shown.strip_prefix(r"\\?\").unwrap_or(&shown);
    match look(folder) {
        Ok(access) if access.changed_by_everybody => Some(format!(
            "other users of this computer can add and rename files in {shown}, so they could \
             replace keys and certificates. {}{}",
            if access.unrestricted {
                "Many USB drives don't store permissions; then use a folder on another drive. \
                 Otherwise: "
            } else {
                ""
            },
            advice(shown, folder.parent().is_none(), &access.everybody)
        )),
        Ok(_) => None,
        Err(reason) => Some(format!(
            "could not find out whether other users of this computer can change files in \
             {shown}: {reason}"
        )),
    }
}

pub(super) fn advice(folder: &str, is_drive: bool, everybody: &BTreeSet<String>) -> String {
    if is_drive {
        return "Use a folder of its own on that drive. If it doesn't exist yet, it is created \
                so that only you can open it"
            .to_owned();
    }
    let user = current_user().unwrap_or("<your account>");
    let remove: String = everybody.iter().map(|sid| format!("\"*{sid}\" ")).collect();
    let grant = [user, SYSTEM, ADMINISTRATORS].map(|sid| format!("\"*{sid}:(OI)(CI)F\""));
    format!(
        "Stop the product and run the following command. Other accounts then lose access, except \
         administrators, the system and accounts that this folder itself names. To close the \
         folder: icacls \"{folder}\" /inheritance:r /remove:g {remove}/grant:r {}",
        grant.join(" ")
    )
}

pub(super) fn others_can_add_files(file: &Path) -> bool {
    file.parent()
        .is_none_or(|folder| look(folder).is_ok_and(|access| access.changed_by_everybody))
}

/// SQLite needs neither a log without content nor an index. Windows refuses to delete a file
/// that another program has open, unless that program allows it.
pub(super) fn remove_unused(_: &Path, side_files: &[PathBuf]) -> io::Result<()> {
    let mut result = Ok(());
    for file in side_files {
        let index = file.to_string_lossy().ends_with("-shm");
        if index || fs::symlink_metadata(file).is_ok_and(|metadata| metadata.len() == 0) {
            match fs::remove_file(file) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => {
                    result = Err(still_open(file, &error));
                }
                _ => {}
            }
        }
    }
    result
}

fn still_open(file: &Path, reason: &dyn std::fmt::Display) -> io::Error {
    io::Error::other(format!(
        "{} may belong to someone else, because others can add files to this folder. Close other \
         programs that use it, or delete it if you didn't create it ({reason})",
        file.display()
    ))
}

/// Makes sure that nobody else can use a side file, for example one with content after a crash.
pub(super) fn take_over(file: &Path, database: &Path) -> io::Result<()> {
    if !file.exists() {
        return Ok(());
    }
    look(database)
        .and_then(|database| match_access(file, &database.named))
        .map_err(|error| still_open(file, &error))?;
    if in_use(file) {
        return Err(still_open(file, &"another program has it open"));
    }
    Ok(())
}

/// Takes access by name from accounts that aren't `known`, and from another owner.
fn match_access(path: &Path, known: &BTreeSet<String>) -> io::Result<()> {
    let user = current_user()?;
    let access = look(path)?;
    let strangers: BTreeSet<_> = access.named.difference(known).cloned().collect();
    if !strangers.is_empty() {
        tighten(path, &access, Readers::Nobody, &strangers)?;
    }
    icacls(path, ["/setowner".to_owned(), format!("*{user}")])?;
    if look(path)?.named.is_subset(known) {
        Ok(())
    } else {
        Err(io::Error::other("Windows kept the old permissions"))
    }
}

fn tighten(
    path: &Path,
    access: &Access,
    readers: Readers,
    strangers: &BTreeSet<String>,
) -> io::Result<()> {
    let user = current_user()?;
    // Entries from the folder can't be removed one by one. Copy them to the file first if some
    // of them must stay. That takes a run of its own: in the same one, `icacls` would leave them
    // all in place.
    if access.named_by_folder {
        icacls(path, ["/inheritance:d"])?;
    }
    let inherit = if path.is_dir() { "(OI)(CI)" } else { "" };
    let sid = |sid: &String| format!("*{sid}");
    let mut arguments = vec!["/inheritance:r".to_owned()];
    if !access.everybody.is_empty() || !strangers.is_empty() {
        arguments.push("/remove:g".to_owned());
        arguments.extend(access.everybody.iter().chain(strangers).map(sid));
    }
    arguments.push("/grant:r".to_owned());
    arguments.extend([user, OWNER, SYSTEM, ADMINISTRATORS].map(|sid| format!("*{sid}:{inherit}F")));
    if readers == Readers::Everybody {
        arguments.extend(
            access
                .everybody
                .iter()
                .map(|sid| format!("*{sid}:{inherit}R")),
        );
    }
    icacls(path, arguments)
}

/// Who may use a file or folder, apart from the user, the owner, the system and administrators.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Access {
    /// The IDs of groups that hold everybody.
    pub(super) everybody: BTreeSet<String>,
    /// These groups may do more than read.
    pub(super) changed_by_everybody: bool,
    /// There is no access list at all, so everybody may do everything.
    pub(super) unrestricted: bool,
    /// The IDs or short names of other accounts and groups.
    pub(super) named: BTreeSet<String>,
    /// Some of them get their access from the folder.
    pub(super) named_by_folder: bool,
}

impl Access {
    fn allows(&self, readers: Readers) -> bool {
        match readers {
            Readers::Nobody => self.everybody.is_empty(),
            Readers::Everybody => !self.changed_by_everybody,
        }
    }
}

/// `icacls` writes the name of the file, and its security descriptor on the next line.
fn look(path: &Path) -> io::Result<Access> {
    let directory = tempfile::tempdir()?;
    let saved = directory.path().join("permissions");
    icacls(path, [OsStr::new("/save"), saved.as_os_str()])?;
    let text: Vec<u16> = fs::read(&saved)?
        .as_chunks()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    let text = String::from_utf16_lossy(&text);
    text.lines()
        .find_map(|line| line.strip_prefix("D:"))
        .map(|entries| access(entries, current_user))
        .ok_or_else(|| io::Error::other("Windows didn't show the permissions"))?
}

/// Reads the access list of a security descriptor, such as `PAI(A;;FA;;;SY)(A;;FR;;;BU)`.
pub(super) fn access(
    entries: &str,
    user: impl Fn() -> io::Result<&'static str>,
) -> io::Result<Access> {
    let mut found = Access::default();
    if entries.starts_with("NO_ACCESS_CONTROL") {
        found.everybody.insert("S-1-1-0".to_owned());
        found.changed_by_everybody = true;
        found.unrestricted = true;
    }
    for entry in entries.split('(').skip(1) {
        let entry = entry.split(')').next().unwrap_or_default();
        let fields: Vec<_> = entry.split(';').collect();
        let [kind, flags, rights, _, _, account, ..] = fields[..] else {
            continue;
        };
        let allows = matches!(kind, "A" | "OA" | "XA" | "ZA");
        if !allows && !matches!(kind, "D" | "OD" | "XD" | "ZD") {
            continue;
        }
        let known = EVERYBODY
            .iter()
            .find(|(short, sid)| account == *sid || account == *short);
        let in_domain = EVERYBODY_IN_DOMAIN.iter().find(|(short, id)| {
            account == *short || (account.starts_with("S-1-5-21-") && account.ends_with(id))
        });
        let everybody = if let Some((_, sid)) = known {
            Some((*sid).to_owned())
        } else if let Some((short, id)) = in_domain {
            Some(if account == *short {
                let user = user()?;
                let domain = user.rsplit_once('-').map_or(user, |(domain, _)| domain);
                format!("{domain}{id}")
            } else {
                account.to_owned()
            })
        } else {
            None
        };
        match everybody {
            Some(sid) if allows => {
                found.everybody.insert(sid);
                // An entry only for what is created inside doesn't open the folder itself.
                found.changed_by_everybody |= !flags.contains("IO") && mask(rights) & !READ != 0;
            }
            Some(_) => {}
            None => {
                if !["SY", "BA", "OW"].contains(&account) && !is_user(account, user()?) {
                    found.named.insert(account.to_owned());
                    found.named_by_folder |= flags.contains("ID");
                }
            }
        }
    }
    Ok(found)
}

/// Windows writes some accounts with two letters: the built-in Administrator and Guest, whose IDs
/// end in the same number on every computer, and two accounts for services.
fn is_user(account: &str, user: &str) -> bool {
    let built_in = |number| user.starts_with("S-1-5-21-") && user.ends_with(number);
    match account {
        "LA" => built_in("-500"),
        "LG" => built_in("-501"),
        "LS" => user == "S-1-5-19",
        "NS" => user == "S-1-5-20",
        _ => account == user,
    }
}

/// The rights in an entry, as a number or in pairs of letters. Unknown ones count as changes.
fn mask(rights: &str) -> u32 {
    if let Some(number) = rights.strip_prefix("0x") {
        return u32::from_str_radix(number, 16).unwrap_or(u32::MAX);
    }
    let (pairs, rest) = rights.as_bytes().as_chunks();
    let known = pairs.iter().map(|pair| match pair {
        b"FR" => 0x0012_0089,
        b"FX" => 0x0012_00a0,
        b"GR" => 0x8000_0000,
        b"GX" => 0x2000_0000,
        b"RC" => 0x0002_0000,
        b"CC" => 0x1,
        b"SW" => 0x8,
        b"WP" => 0x20,
        b"LO" => 0x80,
        _ => u32::MAX,
    });
    let rest = if rest.is_empty() { 0 } else { u32::MAX };
    known.fold(rest, |all, right| all | right)
}

fn icacls<A: Into<OsString>>(
    path: &Path,
    arguments: impl IntoIterator<Item = A>,
) -> io::Result<()> {
    let mut all = vec![path.as_os_str().to_owned()];
    all.extend(arguments.into_iter().map(Into::into));
    all.push("/q".into());
    run("icacls.exe", &all).map(drop)
}

/// The user's security ID. An administrator's new files belong to the group Administrators, so
/// the user needs an entry to read them later without those rights.
pub(super) fn current_user() -> io::Result<&'static str> {
    static USER: OnceLock<String> = OnceLock::new();
    if let Some(user) = USER.get() {
        return Ok(user);
    }
    let output = run(
        "whoami.exe",
        &["/user", "/fo", "csv", "/nh"].map(Into::into),
    )?;
    let text = String::from_utf8_lossy(&output.stdout);
    let user = text
        .rsplit('"')
        .find(|field| field.starts_with("S-1-"))
        .ok_or_else(|| io::Error::other("whoami didn't show who you are"))?;
    Ok(USER.get_or_init(|| user.to_owned()))
}

/// Runs a program from Windows' own folder, never one that `PATH` finds first.
fn run(program: &str, arguments: &[OsString]) -> io::Result<Output> {
    #[expect(
        clippy::disallowed_methods,
        reason = "Windows security tools must resolve under the absolute SystemRoot, never PATH"
    )]
    let windows = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| io::Error::other("the variable SystemRoot isn't set"))?;
    let output = Command::new(windows.join("System32").join(program))
        .args(arguments)
        .stdin(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|error| io::Error::other(format!("could not run {program}: {error}")))?;
    match output.status.code() {
        Some(0) => Ok(output),
        // The exit code is the Windows error, so the text is in the user's language.
        Some(code) => Err(io::Error::from_raw_os_error(code)),
        None => Err(io::Error::other(format!("{program} was stopped"))),
    }
}
