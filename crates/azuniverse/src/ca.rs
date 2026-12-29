//! The local CA under the data directory, and `ca export`.

use std::{
    fs,
    io::{self, Write as _},
    path::{Path, PathBuf},
};

use azuniverse_clock::{Clock as _, SystemClock};
use azuniverse_runtime::{create_private_temp_dir, write_public_file};
use azuniverse_tls::{CA_BUNDLE_NAME, LocalCa};
use ohno::{AppError, IntoAppError as _};
use tempfile::TempDir;

use crate::cli::CaFormat;

/// The public certificate written next to the private CA bundle for SDK trust.
pub const PUBLIC_CERT_NAME: &str = "ca-cert.pem";

/// The prepared data directory: a persistent location or a temporary one for `--in-memory`.
pub struct DataDir {
    pub path: PathBuf,
    _temporary: Option<TempDir>,
}

impl DataDir {
    /// Creates `location` if needed, or a private temporary directory without one.
    ///
    /// # Errors
    ///
    /// Fails for a linked location or an I/O error.
    pub fn open(location: Option<&Path>) -> Result<Self, AppError> {
        match location {
            Some(path) => {
                create_private_dir(path)?;
                refuse_link(path)?;
                Ok(Self {
                    path: resolve(path)?,
                    _temporary: None,
                })
            }
            None => {
                let temporary = create_private_temp_dir("azuniverse-")
                    .into_app_err("could not create a temporary data directory")?;
                Ok(Self {
                    path: resolve(temporary.path())?,
                    _temporary: Some(temporary),
                })
            }
        }
    }
}

/// Loads or creates the CA in `dir` and publishes its public certificate,
/// returning the certificate path.
///
/// # Errors
///
/// Fails when the CA cannot be loaded or created, or the certificate cannot be written.
pub fn prepare(dir: &Path) -> Result<PathBuf, AppError> {
    let ca = LocalCa::load_or_create(dir, SystemClock.now())
        .into_app_err_with(|| format!("could not load the local CA in {}", dir.display()))?;
    let public = dir.join(PUBLIC_CERT_NAME);
    refuse_existing_link(&public)?;
    write_public_file(&public, ca.certificate_pem().as_bytes())
        .into_app_err("could not write the CA certificate")?;
    Ok(public)
}

/// Writes the existing CA's public certificate from `dir`.
///
/// # Errors
///
/// Fails without a CA, for links, for an existing output path, or on I/O errors.
pub fn export(
    dir: &Path,
    format: CaFormat,
    output: Option<&Path>,
    password: &str,
) -> Result<(), AppError> {
    refuse_link(dir)?;
    let dir = &resolve(dir)?;
    let bundle = dir.join(CA_BUNDLE_NAME);
    match fs::symlink_metadata(&bundle) {
        Ok(metadata) if metadata.file_type().is_file() => {}
        Ok(_) => {
            return Err(ohno::app_err!(
                "refusing {}: not a regular file",
                bundle.display()
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(ohno::app_err!(
                "no local CA under {}; run `azuniverse serve --location {}` first",
                dir.display(),
                dir.display()
            ));
        }
        Err(error) => {
            return Err(ohno::app_err!(
                "could not read {}: {error}",
                bundle.display()
            ));
        }
    }
    let ca = LocalCa::load_or_create(dir, SystemClock.now())
        .into_app_err_with(|| format!("could not load the local CA in {}", dir.display()))?;
    let bytes = match format {
        CaFormat::Pem => ca.certificate_pem().as_bytes().to_vec(),
        CaFormat::Pfx => ca
            .export_pfx(password)
            .into_app_err("could not build the PFX trust bundle")?,
    };
    match output {
        Some(path) => fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .and_then(|mut file| file.write_all(&bytes))
            .into_app_err_with(|| format!("could not create {}", path.display())),
        None => io::stdout()
            .lock()
            .write_all(&bytes)
            .into_app_err("could not write the certificate"),
    }
}

fn create_private_dir(path: &Path) -> Result<(), AppError> {
    #[cfg(unix)]
    let created = {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(path)
    };
    #[cfg(not(unix))]
    let created = azuniverse_runtime::prepare_data_dir(path);
    created.into_app_err_with(|| format!("could not create {}", path.display()))
}

/// Resolves ancestor links, such as macOS's /var -> /private/var, after the
/// caller refused a linked final component; the CA refuses any linked component.
/// Windows only makes the path absolute, because its canonical form is a verbatim
/// \\?\ device path; a relative path would otherwise reach SSL_CERT_FILE and
/// /status, and mean a different file once a client runs from another directory.
fn resolve(path: &Path) -> Result<PathBuf, AppError> {
    #[cfg(unix)]
    {
        fs::canonicalize(path).into_app_err_with(|| format!("could not resolve {}", path.display()))
    }
    #[cfg(not(unix))]
    {
        std::path::absolute(path)
            .into_app_err_with(|| format!("could not resolve {}", path.display()))
    }
}

fn refuse_link(path: &Path) -> Result<(), AppError> {
    let metadata = fs::symlink_metadata(path)
        .into_app_err_with(|| format!("could not read {}", path.display()))?;
    if metadata.file_type().is_dir() {
        Ok(())
    } else {
        Err(ohno::app_err!(
            "refusing {}: not a directory (links are not followed)",
            path.display()
        ))
    }
}

fn refuse_existing_link(path: &Path) -> Result<(), AppError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if !metadata.file_type().is_file() => Err(ohno::app_err!(
            "refusing {}: not a regular file",
            path.display()
        )),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepare_publishes_only_the_public_certificate() -> Result<(), AppError> {
        let dir = DataDir::open(None)?;
        let public = prepare(&dir.path)?;
        let text = fs::read_to_string(&public).into_app_err("read")?;
        assert!(text.starts_with("-----BEGIN CERTIFICATE-----"));
        assert!(!text.contains("PRIVATE KEY"));
        assert_eq!(prepare(&dir.path)?, public, "reopening reuses the CA");
        Ok(())
    }

    #[test]
    fn export_requires_an_existing_ca_and_a_new_output() -> Result<(), AppError> {
        let dir = DataDir::open(None)?;
        let missing = export(&dir.path, CaFormat::Pem, None, "");
        assert!(missing.is_err_and(|error| error.to_string().contains("no local CA")));
        prepare(&dir.path)?;
        let output = dir.path.join("trust.pfx");
        export(&dir.path, CaFormat::Pfx, Some(&output), "")?;
        assert!(fs::metadata(&output).into_app_err("stat")?.len() > 0);
        assert!(export(&dir.path, CaFormat::Pfx, Some(&output), "").is_err());
        Ok(())
    }
}
