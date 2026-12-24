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
