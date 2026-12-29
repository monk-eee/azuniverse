//! New folders where the folder above doesn't name the user, such as a second drive.

use std::error::Error;
use std::fs;

use azuniverse_runtime::{keep_database_private, prepare_data_dir, write_new_private_file};

/// On hosted runners the user is the built-in Administrator, whose name Windows shortens. The
/// user's own temporary folder names them, and what is created there would too.
#[test]
fn a_new_data_folder_works_in_a_folder_that_names_only_groups() -> Result<(), Box<dyn Error>> {
    let folder = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR"))?;
    #[cfg(windows)]
    {
        let changed = std::process::Command::new("icacls")
            .arg(folder.path())
            .args(["/inheritance:r", "/grant:r"])
            .args(["*S-1-5-32-544:(OI)(CI)F", "*S-1-5-11:(OI)(CI)M"])
            .output()?;
        assert!(changed.status.success());
    }
    let data = folder.path().join("data");
    for start in 0..2 {
        prepare_data_dir(&data)?;
        let key = data.join(format!("key-{start}.pem"));
        write_new_private_file(&key, b"secret")?;
        assert_eq!(fs::read(&key)?, b"secret");
        assert_eq!(keep_database_private(&data.join("x.db"))?, start == 0);
    }
    Ok(())
}

/// Containers often get only the certificate as a file of the host.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "needs sudo without a password; CI runs it"]
fn a_certificate_that_is_mounted_as_a_single_file_is_written() -> Result<(), Box<dyn Error>> {
    use std::path::Path;
    use std::process::Command;

    use azuniverse_runtime::{write_private_file, write_public_file};

    struct Mounted<'a>(&'a Path);
    impl Drop for Mounted<'_> {
        fn drop(&mut self) {
            let _ = Command::new("sudo")
                .args(["-n", "umount"])
                .arg(self.0)
                .status();
        }
    }
    let folder = tempfile::tempdir()?;
    let host = folder.path().join("host.pem");
    let data = folder.path().join("data");
    fs::create_dir(&data)?;
    let certificate = data.join("ca.pem");
    fs::write(&certificate, "")?;
    fs::write(&host, "")?;
    let mount = |options: &str| -> Result<(), Box<dyn Error>> {
        let done = Command::new("sudo")
            .args(["-n", "mount", "-o", options])
            .args([&host, &certificate])
            .status()?;
        assert!(done.success(), "mount -o {options}");
        Ok(())
    };
    mount("bind")?;
    let mounted = Mounted(&certificate);
    for old in ["", "something else that is longer than the certificate"] {
        fs::write(&host, old)?;
        write_public_file(&certificate, b"certificate")?;
        assert_eq!(fs::read(&host)?, b"certificate");
    }
    // A key is never written into a file that someone else may have open.
    assert!(write_private_file(&certificate, b"key").is_err());
    assert_eq!(fs::read(&host)?, b"certificate");
    assert_eq!(fs::read_dir(&data)?.count(), 1, "no temporary file stays");

    drop(mounted);
    mount("bind,ro")?;
    let _mounted = Mounted(&certificate);
    write_public_file(&certificate, b"certificate")?;
    let error = write_public_file(&certificate, b"other").err();
    let text = error.ok_or("written")?.to_string();
    assert!(text.contains("ca.pem"), "{text}");
    Ok(())
}
