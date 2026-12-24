use super::*;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

#[cfg(windows)]
mod windows {
    use std::process::Command;

    use std::os::windows::fs::OpenOptionsExt as _;

    use super::super::system::{
        access, advice, create_in, current_user, folder_problem, protect_new_folder,
    };
    use super::*;

    const LOCAL_USERS: &str = "*S-1-5-32-545";
    const SIGNED_IN: &str = "*S-1-5-11";
    /// Stands in for another account.
    const STRANGER: &str = "*S-1-5-19";

    fn icacls(path: &Path, arguments: &[&str]) -> io::Result<()> {
        let output = Command::new("icacls").arg(path).args(arguments).output()?;
        if output.status.success() {
            Ok(())
        } else {
            let text = String::from_utf8_lossy(&output.stderr).into_owned();
            Err(io::Error::other(text))
        }
    }

    /// A folder with the permissions of a new one on a second drive.
    fn open_folder() -> io::Result<tempfile::TempDir> {
        let folder = tempfile::tempdir()?;
        let users = format!("{LOCAL_USERS}:(OI)(CI)RX");
        let signed_in = format!("{SIGNED_IN}:(OI)(CI)M");
        icacls(folder.path(), &["/grant", &users, &signed_in])?;
        Ok(folder)
    }

    /// The rights of `account`, given by its short name in a security descriptor.
    fn rights(file: &Path, account: &str) -> io::Result<Option<String>> {
        let folder = tempfile::tempdir()?;
        let saved = folder.path().join("saved");
        icacls(file, &["/save", &saved.to_string_lossy()])?;
        let text: Vec<u8> = fs::read(saved)?.into_iter().filter(|b| *b != 0).collect();
        let text = String::from_utf8_lossy(&text);
        assert!(text.contains("D:"), "{text}");
        let entry = text
            .split('(')
            .find(|e| e.contains(&format!(";;;{account})")));
        Ok(entry.and_then(|entry| Some(entry.split(';').nth(2)?.to_owned())))
    }

    fn open_to_others(file: &Path) -> io::Result<bool> {
        Ok(rights(file, "BU")?.is_some() || rights(file, "AU")?.is_some())
    }

    #[test]
    fn a_new_file_in_an_open_folder_is_private_and_a_public_one_read_only() -> TestResult {
        let folder = open_folder()?;
        let ordinary = folder.path().join("ordinary");
        fs::write(&ordinary, "x")?;
        assert!(open_to_others(&ordinary)?, "the folder must be open");

        let key = folder.path().join("key.pem");
        write_new_private_file(&key, b"secret")?;
        assert!(!open_to_others(&key)?);
        assert_eq!(fs::read(&key)?, b"secret");
        let again = write_new_private_file(&key, b"other").map_err(|error| error.kind());
        assert_eq!(again, Err(io::ErrorKind::AlreadyExists));
        write_private_file(&key, b"replaced")?;
        assert!(!open_to_others(&key)?);
        assert_eq!(fs::read(&key)?, b"replaced");

        // Someone else's certificate lies there already.
        let certificate = folder.path().join("ca.pem");
        fs::write(&certificate, "theirs")?;
        write_public_file(&certificate, b"ours")?;
        assert_eq!(fs::read(&certificate)?, b"ours");
        for account in ["BU", "AU"] {
            let rights = rights(&certificate, account)?;
            assert_eq!(rights.as_deref(), Some("FR"), "{account} may only read");
        }
        Ok(())
    }

    #[test]
    fn nobody_can_touch_a_file_while_it_is_written() -> TestResult {
        let folder = open_folder()?;
        let file = create_in(folder.path())?;
        let moved = folder.path().join("moved");
        assert!(fs::File::open(file.path()).is_err(), "opened");
        assert!(fs::rename(file.path(), &moved).is_err(), "renamed");
        assert!(fs::remove_file(file.path()).is_err(), "deleted");
        Ok(())
    }

    #[test]
    fn an_existing_file_is_tightened_but_named_accounts_stay() -> TestResult {
        let folder = open_folder()?;
        // One account by name on the file, and one through the folder.
        icacls(folder.path(), &["/grant", &format!("{STRANGER}:(OI)(CI)R")])?;
        // The products pass paths in this form.
        let file = fs::canonicalize(folder.path())?.join("d\u{e4}ta \u{6f22}.db");
        fs::write(&file, "x")?;
        let plain = folder.path().join("d\u{e4}ta \u{6f22}.db");
        icacls(
            &plain,
            &["/grant", "*S-1-5-20:R", "*S-1-1-0:R", "*S-1-5-113:R"],
        )?;

        keep_private(&file)?;
        assert!(!open_to_others(&plain)?);
        assert_eq!(rights(&plain, "WD")?, None);
        assert_eq!(rights(&plain, "S-1-5-113")?, None);
        for account in ["NS", "LS", "OW"] {
            assert!(rights(&plain, account)?.is_some(), "{account} keeps access");
        }
        fs::write(&plain, "still mine")?;
        keep_private(&file)?;
        Ok(())
    }

    #[test]
    fn what_cannot_be_changed_is_reported() -> TestResult {
        let folder = open_folder()?;
        let file = folder.path().join("locked");
        fs::write(&file, "x")?;
        // Nobody may change the permissions, not even the owner.
        icacls(
            &file,
            &["/inheritance:r", "/grant", "*S-1-1-0:R", "*S-1-3-4:R"],
        )?;
        let problem = keep_private(&file).err().ok_or("reported as private")?;
        let text = problem.to_string();
        assert!(text.contains(&*file.to_string_lossy()), "{text}");
        assert!(text.contains("os error 5"), "{text}");
        Ok(())
    }

    #[test]
    fn a_link_to_an_open_folder_is_not_reported_as_private() -> TestResult {
        let folder = open_folder()?;
        let (target, link) = (folder.path().join("target"), folder.path().join("link"));
        fs::create_dir(&target)?;
        let made = Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([&link, &target])
            .output()?;
        assert!(made.status.success());
        assert!(keep_private(&link).is_err());
        assert!(folder_problem(&fs::canonicalize(&link)?).is_some());
        fs::remove_dir(&link)?;
        Ok(())
    }

    #[test]
    fn a_new_data_folder_is_private_and_an_open_one_gets_a_command_that_works() -> TestResult {
        let folder = open_folder()?;
        let new = folder.path().join("parent").join("data");
        prepare_data_dir(&new)?;
        fs::write(new.join("file"), "x")?;
        assert!(!open_to_others(&new.join("file"))?);
        assert_eq!(folder_problem(&new), None);

        let existing = folder.path().join("my data");
        fs::create_dir(&existing)?;
        fs::write(existing.join("old"), "x")?;
        // Leaving out inherited entries doesn't end this one.
        icacls(&existing, &["/grant", &format!("{SIGNED_IN}:(OI)(CI)M")])?;
        prepare_data_dir(&existing)?;
        assert!(open_to_others(&existing)?, "an existing folder isn't ours");
        let problem = folder_problem(&existing).ok_or("no warning")?;
        let (_, command) = problem.split_once("folder: ").ok_or("no command")?;
        let script = folder.path().join("fix.cmd");
        fs::write(&script, format!("@{command}\r\n"))?;
        assert!(
            Command::new("cmd")
                .arg("/c")
                .arg(&script)
                .output()?
                .status
                .success()
        );
        assert_eq!(folder_problem(&existing), None);
        assert!(!open_to_others(&existing.join("old"))?);

        let drive = advice("D:\\", true, &BTreeSet::new());
        assert!(
            !drive.contains("icacls"),
            "never for a whole drive: {drive}"
        );

        // Others may read a folder without being able to change it.
        icacls(&existing, &["/grant", &format!("{LOCAL_USERS}:(OI)(CI)RX")])?;
        assert_eq!(folder_problem(&existing), None);
        Ok(())
    }

    #[test]
    fn side_files_that_someone_else_put_there_do_not_keep_their_access() -> TestResult {
        let folder = open_folder()?;
        // Someone who also has access to the database by name keeps it.
        icacls(folder.path(), &["/grant", "*S-1-5-20:(OI)(CI)R"])?;
        let path = |name: &str| folder.path().join(name);
        assert!(keep_database_private(&path("x.db"))?, "it is new");
        for (log, kept) in [("", false), ("content after a crash", true)] {
            for name in ["x.db-wal", "x.db-shm"] {
                fs::remove_file(path(name))?;
                fs::write(path(name), log)?;
                icacls(&path(name), &["/grant", &format!("{STRANGER}:F")])?;
            }
            assert!(!keep_database_private(&path("x.db"))?);
            assert_eq!(
                fs::read_to_string(path("x.db-wal"))?,
                if kept { log } else { "" }
            );
            for name in ["x.db", "x.db-wal", "x.db-shm"] {
                assert!(!open_to_others(&path(name))?, "{name}");
                assert_eq!(rights(&path(name), "LS")?, None, "{name}");
                assert!(rights(&path(name), "NS")?.is_some(), "{name}");
            }
        }
        Ok(())
    }

    #[test]
    fn who_cannot_open_the_database_leaves_side_files_untouched() -> TestResult {
        let folder = open_folder()?;
        let path = |name: &str| folder.path().join(name);
        fs::write(path("x.db"), "x")?;
        icacls(
            &path("x.db"),
            &["/inheritance:r", "/grant", &format!("{STRANGER}:F")],
        )?;
        assert!(fs::File::open(path("x.db")).is_err());
        assert!(keep_database_private(&path("x.db")).is_err());
        for name in ["x.db-wal", "x.db-shm"] {
            assert!(!path(name).exists(), "{name}");
            fs::write(path(name), b"")?;
        }
        fs::write(path("x.db-shm"), b"the owner's index")?;
        assert!(keep_database_private(&path("x.db")).is_err());
        assert_eq!(fs::read(path("x.db-wal"))?, b"");
        assert_eq!(fs::read(path("x.db-shm"))?, b"the owner's index");
        Ok(())
    }

    #[test]
    fn a_database_that_is_not_a_file_leaves_no_side_files_behind() -> TestResult {
        let folder = open_folder()?;
        let database = folder.path().join("x.db");
        fs::create_dir(&database)?;
        assert!(keep_database_private(&database).is_err());
        assert!(!folder.path().join("x.db-wal").exists());
        assert!(!folder.path().join("x.db-shm").exists());
        Ok(())
    }

    #[test]
    fn a_neighbour_that_nobody_may_read_does_not_stop_the_protection() -> TestResult {
        let folder = open_folder()?;
        let path = |name: &str| folder.path().join(name);
        fs::write(path("x.db"), "x")?;
        fs::write(path("x.db-zzz"), "x")?;
        icacls(
            &path("x.db-zzz"),
            &["/inheritance:r", "/grant", "*S-1-3-4:(D)"],
        )?;
        keep_database_private(&path("x.db"))?;
        for name in ["x.db", "x.db-wal", "x.db-shm"] {
            assert!(!open_to_others(&path(name))?, "{name}");
        }
        Ok(())
    }

    #[test]
    fn what_someone_puts_into_a_folder_while_it_is_created_stops_the_start() -> TestResult {
        let folder = open_folder()?;
        // Named access that the folder above gives as well may stay.
        icacls(folder.path(), &["/grant", "*S-1-5-20:(OI)(CI)R"])?;
        let new = folder.path().join("data");
        fs::create_dir(&new)?;
        icacls(&new, &["/grant", &format!("{STRANGER}:(OI)(CI)F")])?;
        protect_new_folder(&new)?;
        assert_eq!(rights(&new, "LS")?, None);
        assert!(rights(&new, "NS")?.is_some());
        assert!(!open_to_others(&new)?);

        let new = folder.path().join("other");
        fs::create_dir(&new)?;
        fs::write(new.join("local-ca.pem"), "theirs")?;
        let text = protect_new_folder(&new)
            .err()
            .ok_or("accepted")?
            .to_string();
        assert!(text.contains("someone else put files"), "{text}");
        Ok(())
    }

    #[test]
    fn a_new_folder_that_someone_swapped_stops_the_start() -> TestResult {
        let folder = open_folder()?;
        let (theirs, link) = (folder.path().join("theirs"), folder.path().join("link"));
        fs::create_dir(&theirs)?;
        let made = Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([&link, &theirs])
            .output()?;
        assert!(made.status.success());
        // The user may write to this one, but not change who else may.
        let locked = folder.path().join("locked");
        fs::create_dir(&locked)?;
        icacls(
            &locked,
            &["/inheritance:r", "/grant", "*S-1-1-0:RX", "*S-1-3-4:(RX,W)"],
        )?;
        for swapped in [&link, &locked] {
            let text = protect_new_folder(swapped)
                .err()
                .ok_or("accepted")?
                .to_string();
            assert!(text.contains(&*swapped.to_string_lossy()), "{text}");
        }
        fs::remove_dir(&link)?;
        Ok(())
    }

    #[test]
    fn side_files_from_before_the_folder_was_private_lose_their_access() -> TestResult {
        let folder = open_folder()?;
        let data = folder.path().join("data");
        prepare_data_dir(&data)?;
        keep_database_private(&data.join("x.db"))?;
        for name in ["x.db-wal", "x.db-shm"] {
            icacls(&data.join(name), &["/grant", &format!("{STRANGER}:F")])?;
        }
        keep_database_private(&data.join("x.db"))?;
        for name in ["x.db-wal", "x.db-shm"] {
            assert_eq!(rights(&data.join(name), "LS")?, None, "{name}");
        }
        Ok(())
    }

    /// The user may write there but not take ownership, and nobody else can interfere.
    #[test]
    fn a_new_folder_where_only_the_user_has_access_works() -> TestResult {
        let folder = tempfile::tempdir()?;
        let user = current_user()?;
        let entry = |rights: &str| format!("*{user}:(OI)(CI){rights}");
        icacls(folder.path(), &["/inheritance:r", "/grant:r", &entry("M")])?;
        let data = folder.path().join("data");
        prepare_data_dir(&data)?;
        keep_database_private(&data.join("x.db"))?;
        assert_eq!(folder_problem(&data), None);
        icacls(folder.path(), &["/grant:r", &entry("F")])?;
        Ok(())
    }

    #[test]
    fn the_user_is_recognized_by_a_short_name() -> TestResult {
        const SHORT: [&str; 4] = ["LA", "LG", "LS", "NS"];
        for (user, short) in [
            ("S-1-5-21-1-2-3-500", Some("LA")),
            ("S-1-5-21-1-2-3-501", Some("LG")),
            ("S-1-5-19", Some("LS")),
            ("S-1-5-20", Some("NS")),
            ("S-1-5-21-1-2-3-1500", None),
            ("S-1-12-1-2-3-4-500", None),
        ] {
            for account in SHORT {
                let found = access(&format!("(A;OICI;FA;;;{account})"), || Ok(user))?;
                let stranger = found.named.contains(account);
                assert_eq!(stranger, short != Some(account), "{account} for {user}");
            }
        }
        Ok(())
    }

    #[test]
    fn a_side_file_that_someone_else_keeps_open_stops_the_start() -> TestResult {
        const READ_AND_WRITE: u32 = 3;
        let folder = open_folder()?;
        let path = |name: &str| folder.path().join(name);
        keep_database_private(&path("x.db"))?;
        for (name, content) in [
            ("x.db-wal", ""),
            ("x.db-shm", ""),
            ("x.db-wal", "after a crash"),
        ] {
            for name in ["x.db-wal", "x.db-shm"] {
                fs::remove_file(path(name))?;
            }
            fs::write(path(name), content)?;
            let mut options = fs::OpenOptions::new();
            let theirs = options
                .read(true)
                .share_mode(READ_AND_WRITE)
                .open(path(name))?;
            let result = keep_database_private(&path("x.db"));
            let text = result.err().ok_or("started")?.to_string();
            assert!(text.contains(name), "{text}");
            drop(theirs);
            assert!(!keep_database_private(&path("x.db"))?, "{name}");
        }
        Ok(())
    }

    #[test]
    fn a_file_that_was_opened_before_it_was_protected_is_reported() -> TestResult {
        let folder = open_folder()?;
        let file = folder.path().join("key");
        fs::write(&file, "x")?;
        let theirs = fs::File::open(&file)?;
        let problem = keep_private(&file).err().ok_or("reported as private")?;
        assert!(problem.to_string().contains("another program"), "{problem}");
        assert!(!open_to_others(&file)?, "it is protected all the same");
        drop(theirs);
        Ok(())
    }

    #[test]
    fn in_a_private_folder_another_program_may_use_the_database() -> TestResult {
        let folder = open_folder()?;
        let data = folder.path().join("data");
        prepare_data_dir(&data)?;
        assert!(keep_database_private(&data.join("x.db"))?);
        let viewer = fs::File::open(data.join("x.db-shm"))?;
        assert!(!keep_database_private(&data.join("x.db"))?);
        drop(viewer);
        Ok(())
    }

    #[test]
    fn access_lists_are_read_correctly() -> TestResult {
        const USER: &str = "S-1-5-21-1-2-3-1001";
        let mine = format!("(A;ID;FA;;;{USER})");
        for (entries, everybody, changed, named, by_folder) in [
            (
                "PAI(A;;FA;;;OW)(A;;FA;;;S-1-12-1-5)(A;;FA;;;BA)",
                &[][..],
                false,
                &["S-1-12-1-5"][..],
                false,
            ),
            (
                "(A;ID;0x1301bf;;;AU)(A;ID;FR;;;BU)",
                &["S-1-5-11", "S-1-5-32-545"],
                true,
                &[],
                false,
            ),
            (
                "(A;;0x1200a9;;;BU)(A;;GRGX;;;WD)",
                &["S-1-1-0", "S-1-5-32-545"],
                false,
                &[],
                false,
            ),
            ("(A;;FRFW;;;BU)", &["S-1-5-32-545"], true, &[], false),
            ("(A;;??;;;BU)", &["S-1-5-32-545"], true, &[], false),
            (
                "(A;OICIIO;FA;;;WD)(A;OICI;FR;;;WD)",
                &["S-1-1-0"],
                false,
                &[],
                false,
            ),
            ("(A;;FR;;;DU)", &["S-1-5-21-1-2-3-513"], false, &[], false),
            (
                "(A;;FR;;;S-1-5-21-7-8-9-513)",
                &["S-1-5-21-7-8-9-513"],
                false,
                &[],
                false,
            ),
            (
                "(A;;FR;;;S-1-5-21-7-8-9-1513)",
                &[],
                false,
                &["S-1-5-21-7-8-9-1513"],
                false,
            ),
            (
                "(A;;FR;;;S-1-5-113)(A;;FR;;;S-1-5-15)",
                &["S-1-5-113", "S-1-5-15"],
                false,
                &[],
                false,
            ),
            // Refusing everybody and recording access give nobody access.
            ("(D;;FA;;;WD)S:(AU;IDFA;FA;;;WD)", &[], false, &[], false),
            (
                "(XA;;FR;;;AU;(@User.x==1))",
                &["S-1-5-11"],
                false,
                &[],
                false,
            ),
            ("NO_ACCESS_CONTROL", &["S-1-1-0"], true, &[], false),
            ("", &[], false, &[], false),
            (mine.as_str(), &[], false, &[], false),
            (
                "(A;ID;FR;;;NS)(A;ID;FR;;;BU)",
                &["S-1-5-32-545"],
                false,
                &["NS"],
                true,
            ),
        ] {
            let found = access(entries, || Ok(USER))?;
            let expected = |list: &[&str]| list.iter().map(ToString::to_string).collect();
            assert_eq!(found.everybody, expected(everybody), "{entries}");
            assert_eq!(found.changed_by_everybody, changed, "{entries}");
            assert_eq!(found.named, expected(named), "{entries}");
            assert_eq!(found.named_by_folder, by_folder, "{entries}");
            // FAT and exFAT look like this, also after `icacls` reported success.
            assert_eq!(
                found.unrestricted,
                entries == "NO_ACCESS_CONTROL",
                "{entries}"
            );
        }
        Ok(())
    }
}

#[cfg(unix)]
mod unix {
    use std::os::unix::fs::PermissionsExt as _;

    use super::super::system::{advice, folder_problem};
    use super::*;

    fn mode(path: &Path) -> io::Result<u32> {
        Ok(fs::metadata(path)?.permissions().mode() & 0o777)
    }

    fn set(path: &Path, mode: u32) -> io::Result<()> {
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
    }

    #[test]
    fn files_belong_to_one_user_and_public_ones_are_read_only_for_others() -> TestResult {
        let folder = tempfile::tempdir()?;
        let path = |name: &str| folder.path().join(name);
        write_new_private_file(&path("key"), b"secret")?;
        assert_eq!(mode(&path("key"))?, 0o600);
        let again = write_new_private_file(&path("key"), b"x").map_err(|error| error.kind());
        assert_eq!(again, Err(io::ErrorKind::AlreadyExists));
        write_public_file(&path("ca.pem"), b"theirs")?;
        set(&path("ca.pem"), 0o666)?;
        write_public_file(&path("ca.pem"), b"ours")?;
        assert_eq!(fs::read(path("ca.pem"))?, b"ours");
        assert_eq!(mode(&path("ca.pem"))?, 0o644);

        for (before, after) in [
            (0o644, 0o600),
            (0o666, 0o600),
            (0o440, 0o400),
            (0o600, 0o600),
        ] {
            let file = path(&format!("{before:o}"));
            fs::write(&file, "x")?;
            set(&file, before)?;
            keep_private(&file)?;
            assert_eq!(mode(&file)?, after, "{before:o}");
        }
        let link = path("link");
        std::os::unix::fs::symlink(path("ca.pem"), &link)?;
        assert!(keep_private(&link).is_err());
        assert_eq!(mode(&path("ca.pem"))?, 0o644);
        Ok(())
    }

    #[test]
    fn a_temporary_folder_is_private_and_a_data_folder_as_usual() -> TestResult {
        let folder = create_private_temp_dir("private-files-")?;
        assert_eq!(mode(folder.path())?, 0o700);
        let usual = folder.path().join("usual");
        fs::create_dir(&usual)?;
        prepare_data_dir(&folder.path().join("data"))?;
        assert_eq!(mode(&folder.path().join("data"))?, mode(&usual)?);
        Ok(())
    }

    #[test]
    fn a_database_and_its_side_files_are_private() -> TestResult {
        let folder = tempfile::tempdir()?;
        let path = |name: &str| folder.path().join(name);
        fs::write(path("x.db"), "x")?;
        fs::write(path("x.db-wal"), "content")?;
        set(&path("x.db"), 0o644)?;
        assert!(!keep_database_private(&path("x.db"))?);
        for name in ["x.db", "x.db-wal"] {
            assert_eq!(mode(&path(name))?, 0o600, "{name}");
        }
        assert_eq!(fs::read(path("x.db-wal"))?, b"content");
        Ok(())
    }

    /// Two users who take turns: whoever can't open the database must not leave side files behind.
    #[test]
    fn side_files_are_left_to_sqlite_and_only_useless_ones_go() -> TestResult {
        let folder = tempfile::tempdir()?;
        let path = |name: &str| folder.path().join(name);
        assert!(keep_database_private(&path("x.db"))?);
        assert!(!path("x.db-wal").exists() && !path("x.db-shm").exists());
        for (content, closed, stays) in [("", true, false), ("", false, true), ("x", true, true)] {
            fs::write(path("x.db-wal"), content)?;
            set(&path("x.db-wal"), if closed { 0 } else { 0o600 })?;
            // The administrator can open every file.
            let refused = fs::File::open(path("x.db-wal")).is_err();
            assert!(!keep_database_private(&path("x.db"))?);
            assert_eq!(
                path("x.db-wal").exists(),
                stays || !refused,
                "{content:?}, closed: {closed}"
            );
        }
        Ok(())
    }

    /// The owner may have the database open in another program, which uses the empty log.
    #[test]
    fn who_cannot_open_the_database_deletes_nothing() -> TestResult {
        let folder = tempfile::tempdir()?;
        let path = |name: &str| folder.path().join(name);
        for name in ["x.db", "x.db-wal", "x.db-shm"] {
            fs::write(path(name), "")?;
            set(&path(name), 0)?;
        }
        keep_database_private(&path("x.db"))?;
        for name in ["x.db", "x.db-wal", "x.db-shm"] {
            // The administrator can open the database.
            let allowed = fs::File::open(path("x.db")).is_ok();
            assert!(allowed || path(name).exists(), "{name} is gone");
        }
        Ok(())
    }

    #[test]
    fn side_files_stay_open_while_the_database_does() -> TestResult {
        let folder = tempfile::tempdir()?;
        let path = |name: &str| folder.path().join(name);
        fs::write(path("target"), "x")?;
        // Like the database of another user, a link can't be made private.
        std::os::unix::fs::symlink(path("target"), path("x.db"))?;
        fs::write(path("x.db-wal"), "content")?;
        set(&path("x.db-wal"), 0o666)?;
        keep_database_private(&path("x.db"))?;
        assert_eq!(mode(&path("x.db-wal"))?, 0o666);
        Ok(())
    }

    #[test]
    fn a_dangling_link_is_not_private() -> TestResult {
        let folder = tempfile::tempdir()?;
        let link = folder.path().join("key");
        std::os::unix::fs::symlink(folder.path().join("missing"), &link)?;
        assert!(keep_private(&link).is_err());
        Ok(())
    }

    #[test]
    fn the_advice_does_not_lock_out_the_product() {
        // With rootless Podman, only a folder of user 0 belongs to whoever reads the advice.
        for (owner, user, unshare) in [(1001, 1001, true), (1001, 0, true), (0, 0, false)] {
            let text = advice("/data", owner, Some(user));
            assert!(
                text.contains("an administrator: `chmod go-w '/data'`"),
                "{text}"
            );
            assert!(!text.contains("chown"), "{text}");
            assert_eq!(text.contains("podman unshare"), unshare, "{text}");
        }
        let text = advice("/data", 0, Some(65532));
        assert!(
            text.contains("chown 65532 '/data' && chmod go-w '/data'"),
            "{text}"
        );
        assert!(text.contains("podman unshare"), "{text}");
        let unknown_user = advice("/data", 1001, None);
        assert!(unknown_user.contains("user could not be determined"));
        assert!(!unknown_user.contains("chown") && !unknown_user.contains("chmod"));
    }

    #[test]
    fn the_advice_quotes_the_folder_for_the_shell() {
        let text = advice("/srv/it's", 1001, Some(65532));
        assert!(
            text.contains(r"chown 65532 '/srv/it'\''s' && chmod go-w '/srv/it'\''s'"),
            "{text}"
        );
    }

    #[test]
    fn a_folder_that_others_can_change_gets_a_warning() -> TestResult {
        let folder = tempfile::tempdir()?;
        let data = folder.path().join("parent").join("data");
        prepare_data_dir(&data)?;
        for (mode, warns) in [
            (0o755, false),
            (0o700, false),
            (0o757, true),
            (0o1777, true),
        ] {
            set(&data, mode)?;
            prepare_data_dir(&data)?;
            let problem = folder_problem(&data);
            assert_eq!(problem.is_some(), warns, "{mode:o}");
            let command = problem.is_some_and(|text| text.contains("chmod"));
            assert_eq!(
                command,
                mode == 0o757,
                "never for a folder like /tmp: {mode:o}"
            );
        }
        Ok(())
    }

    /// Nobody can change this file, not even the administrator.
    #[cfg(target_os = "linux")]
    #[test]
    fn what_cannot_be_changed_is_reported() -> TestResult {
        let problem = keep_private(Path::new("/proc/version"))
            .err()
            .ok_or("reported as private")?;
        assert!(problem.to_string().contains("/proc/version"), "{problem}");
        Ok(())
    }
}

#[test]
fn a_file_that_someone_swapped_while_it_was_written_is_refused() -> TestResult {
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("key");
    let result = write(&path, b"ours", Readers::Nobody, |temp| {
        // Who may rename files in the folder can do this once ours is closed.
        fs::rename(&temp, folder.path().join("taken"))?;
        fs::write(&temp, "theirs")?;
        Ok(temp.persist(&path)?)
    });
    let text = result.err().ok_or("accepted")?.to_string();
    assert!(text.contains("someone else replaced"), "{text}");
    Ok(())
}

#[test]
fn a_missing_file_needs_no_protection() -> TestResult {
    let folder = tempfile::tempdir()?;
    keep_private(&folder.path().join("missing"))?;
    Ok(())
}
