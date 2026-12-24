//! New folders outside the user's own, where the folder above may not name the user.

use std::error::Error;
use std::fs;

use azuniverse_runtime::{prepare_data_dir, write_new_private_file};

#[test]
fn a_new_data_folder_works_beside_the_build() -> Result<(), Box<dyn Error>> {
    let folder = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR"))?;
    let data = folder.path().join("data");
    for start in 0..2 {
        prepare_data_dir(&data)?;
        let key = data.join(format!("key-{start}.pem"));
        write_new_private_file(&key, b"secret")?;
        assert_eq!(fs::read(&key)?, b"secret");
    }
    Ok(())
}
