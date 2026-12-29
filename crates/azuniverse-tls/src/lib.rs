//! Development CA and TLS identity loading. No listeners or trust-store mutation.
//!
//! The PEM/PFX loader and explicit ring provider are adapted from Azuifer's
//! `src/tls.rs` at revision 1cfb1c0. File operations are synchronous; call them
//! off async executor threads.

mod ca;
mod files;
mod identity;
mod sni;

use std::{
    error::Error,
    fmt, io,
    path::{Path, PathBuf},
    time::SystemTime,
};

use serde::Deserialize;
use zeroize::Zeroizing;

pub use ca::{CA_BUNDLE_NAME, LocalCa, SELF_SIGNED_BUNDLE_NAME, SelfSignedLeaf};
pub use files::FileLoadPolicy;
pub use identity::{Identity, LoadOptions, SelectionPolicy};
pub use sni::{HostCertificates, MAX_HOST_PATTERNS, WallClock};

/// Which kind of development certificate [`Settings::Generate`] creates.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum GenerateMode {
    /// Persistent local root CA issuing short-lived server leaves (default).
    #[default]
    LocalCa,
    /// Persistent self-signed server leaf certificate.
    SelfSignedLeaf,
}

/// CLI/config values before applying CLI precedence. The host owns argument parsing.
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TlsOptions {
    pub cert: Option<PathBuf>,
    pub key: Option<PathBuf>,
    pub pfx: Option<PathBuf>,
    pub pfx_password: Option<String>,
    pub generate: Option<bool>,
}

pub enum Settings {
    Pem {
        cert: PathBuf,
        key: PathBuf,
    },
    Pfx {
        path: PathBuf,
        password: Zeroizing<String>,
    },
    Generate,
}

impl Settings {
    /// DNS names in the leaf certificate the operator supplied, so a listener can
    /// answer them. Empty for [`Self::Generate`], whose names the caller chose.
    ///
    /// Reads the files with the same rules as [`Self::build`]. Call it off async
    /// executor threads.
    ///
    /// # Errors
    ///
    /// Returns the loading or decoding error.
    pub fn certificate_names(&self) -> Result<Vec<String>, TlsError> {
        match self {
            Self::Pem { cert, key } => Identity::load_pem(cert, key)?.dns_names(),
            Self::Pfx { path, password } => Identity::load_pfx(path, password)?.dns_names(),
            Self::Generate => Ok(Vec::new()),
        }
    }

    /// CLI values take precedence field by field. `None` means TLS is disabled.
    pub fn resolve(cli: TlsOptions, file: TlsOptions) -> Result<Option<Self>, TlsError> {
        let cert = cli.cert.or(file.cert);
        let key = cli.key.or(file.key);
        let pfx = cli.pfx.or(file.pfx);
        let cli_password = cli.pfx_password.map(Zeroizing::new);
        let file_password = file.pfx_password.map(Zeroizing::new);
        let password = cli_password.or(file_password);
        let generate = cli.generate.or(file.generate).unwrap_or(false);
        if password.is_some() && pfx.is_none() {
            return Err(TlsError::PasswordWithoutPfx);
        }
        if usize::from(cert.is_some() || key.is_some())
            + usize::from(pfx.is_some())
            + usize::from(generate)
            > 1
        {
            return Err(TlsError::ConflictingSources);
        }
        match (generate, cert, key, pfx) {
            (true, _, _, _) => Ok(Some(Self::Generate)),
            (_, Some(cert), Some(key), _) => Ok(Some(Self::Pem { cert, key })),
            (_, _, _, Some(path)) => Ok(Some(Self::Pfx {
                path,
                password: password.unwrap_or_default(),
            })),
            (_, None, None, None) => Ok(None),
            _ => Err(TlsError::IncompletePem),
        }
    }

    /// Loads the selected identity and builds a TLS 1.2/1.3 server configuration.
    /// Generated identities return the public CA PEM for explicit client trust.
    /// `now` must be the real time, not a test clock. See [`LocalCa::load_or_create`].
    pub fn build(
        &self,
        data_dir: &Path,
        extra_sans: &[&str],
        now: SystemTime,
    ) -> Result<PreparedTls, TlsError> {
        self.build_with(
            data_dir,
            extra_sans,
            now,
            GenerateMode::LocalCa,
            SelectionPolicy::StrictSingle,
        )
    }

    /// Loads the selected identity using explicit generation and key-selection
    /// policies and builds a TLS 1.2/1.3 server configuration.
    ///
    /// Generated identities return the public trust PEM (the CA certificate for
    /// [`GenerateMode::LocalCa`], or the self-signed certificate for
    /// [`GenerateMode::SelfSignedLeaf`]).
    pub fn build_with(
        &self,
        data_dir: &Path,
        extra_sans: &[&str],
        now: SystemTime,
        generate_mode: GenerateMode,
        selection_policy: SelectionPolicy,
    ) -> Result<PreparedTls, TlsError> {
        self.build_with_options(
            data_dir,
            extra_sans,
            now,
            generate_mode,
            LoadOptions {
                selection: selection_policy,
                file_policy: FileLoadPolicy::Strict,
            },
        )
    }

    /// Loads the selected identity using explicit generation, key-selection,
    /// and file-loading options and builds a TLS 1.2/1.3 server configuration.
    ///
    /// Generated identities return the public trust PEM (the CA certificate for
    /// [`GenerateMode::LocalCa`], or the self-signed certificate for
    /// [`GenerateMode::SelfSignedLeaf`]).
    pub fn build_with_options(
        &self,
        data_dir: &Path,
        extra_sans: &[&str],
        now: SystemTime,
        generate_mode: GenerateMode,
        load_options: LoadOptions,
    ) -> Result<PreparedTls, TlsError> {
        let (identity, ca_certificate_pem) = match self {
            Self::Pem { cert, key } => (
                Identity::load_pem_with_options(cert, key, load_options)?,
                None,
            ),
            Self::Pfx { path, password } => (
                Identity::load_pfx_with_options(path, password, load_options)?,
                None,
            ),
            Self::Generate => match generate_mode {
                GenerateMode::LocalCa => {
                    let ca = LocalCa::load_or_create(data_dir, now)?;
                    (
                        ca.issue_server(extra_sans, now)?,
                        Some(ca.certificate_pem().to_owned()),
                    )
                }
                GenerateMode::SelfSignedLeaf => {
                    let leaf = SelfSignedLeaf::load_or_create(data_dir, extra_sans, now)?;
                    let public_pem = leaf.certificate_pem().to_owned();
                    (leaf.into_identity(), Some(public_pem))
                }
            },
        };
        Ok(PreparedTls {
            config: identity.server_config()?,
            ca_certificate_pem,
        })
    }
}

pub struct PreparedTls {
    pub config: rustls::ServerConfig,
    pub ca_certificate_pem: Option<String>,
}

#[derive(Debug)]
pub enum TlsError {
    Io {
        operation: &'static str,
        source: io::Error,
    },
    UnsafePath,
    InsecurePrivateFile,
    MaterialTooLarge,
    PasswordWithoutPfx,
    ConflictingSources,
    IncompletePem,
    InvalidCertificate,
    InvalidPrivateKey,
    InvalidCa,
    InvalidTime,
    InvalidSan,
    TooManySans,
    InvalidPfx,
    MissingPfxIdentity,
    AmbiguousPfxIdentity,
    PfxExport,
    CertificateGeneration,
    UnusableIdentity,
    NonLocalName,
    TooManyHostPatterns,
}

impl TlsError {
    fn io(operation: &'static str) -> impl FnOnce(io::Error) -> Self {
        move |source| Self::Io { operation, source }
    }
}

impl fmt::Display for TlsError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Self::Io { operation, source } = self {
            return write!(out, "could not {operation}: {source}");
        }
        out.write_str(match self {
            Self::Io { .. } => "TLS file I/O failed",
            Self::UnsafePath => {
                "TLS paths must not traverse links, device paths, or parent components"
            }
            Self::InsecurePrivateFile => "the local CA bundle is not a private regular file",
            Self::MaterialTooLarge => "TLS material exceeds the maximum encoded size",
            Self::PasswordWithoutPfx => "--tls-pfx-password requires --tls-pfx",
            Self::ConflictingSources => {
                "choose PEM, --tls-pfx, or --tls-generate, not a combination"
            }
            Self::IncompletePem => "--tls-cert and --tls-key must be given together",
            Self::InvalidCertificate => "expected a valid PEM certificate chain",
            Self::InvalidPrivateKey => "expected one supported PEM private key",
            Self::InvalidCa => {
                "local CA must be a valid self-signed signing CA with its matching key"
            }
            Self::InvalidTime => {
                "the certificate isn't valid at this time. If it was generated while a test clock \
                 was set, stop the product, delete the generated file (such as local-ca.pem) \
                 and trust the new certificate"
            }
            Self::InvalidSan => "invalid DNS or IP subject alternative name",
            Self::TooManySans => {
                "too many names: the certificate would be larger than the 32 KiB that Windows \
                 clients accept; a wildcard such as *.example.com covers many"
            }
            Self::InvalidPfx => "invalid PKCS#12 bundle or password",
            Self::MissingPfxIdentity => "PKCS#12 contains no private key with a certificate chain",
            Self::AmbiguousPfxIdentity => "PKCS#12 contains more than one private-key identity",
            Self::PfxExport => "could not encode PKCS#12 material",
            Self::CertificateGeneration => "could not generate certificate material",
            Self::UnusableIdentity => "certificate and private key do not match or are unusable",
            Self::NonLocalName => {
                "host certificates are issued only for localhost and names under .localhost"
            }
            Self::TooManyHostPatterns => "too many host certificate patterns",
        })
    }
}

impl Error for TlsError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}
