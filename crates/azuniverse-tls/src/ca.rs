use std::{io, net::IpAddr, path::Path, time::SystemTime};

use p12_keystore::{Certificate as PfxCertificate, KeyStore, KeyStoreEntry};
use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer,
    KeyIdMethod, KeyPair, KeyUsagePurpose,
};
use rustls::{
    ServerConfig,
    pki_types::{CertificateDer, PrivatePkcs8KeyDer},
};
use time::{Duration, OffsetDateTime};
use x509_parser::prelude::parse_x509_certificate;

use crate::{Identity, TlsError, files};

/// One private, atomically published CA certificate-and-key bundle.
pub const CA_BUNDLE_NAME: &str = "local-ca.pem";
/// One private, atomically published self-signed leaf certificate-and-key bundle.
pub const SELF_SIGNED_BUNDLE_NAME: &str = "local-leaf.pem";
const DEFAULT_NAMES: [&str; 3] = ["localhost", "127.0.0.1", "::1"];
// Windows' Schannel refuses a certificate message larger than 32 KiB. OpenSSL
// allows about 100 KB. The rest of the message needs a few bytes per certificate.
const MAX_CHAIN_DER: usize = 32 * 1024 - 64;

/// A persistent self-signed development root. Export only its public certificate for trust.
pub struct LocalCa {
    identity: Identity,
    issuer: Issuer<'static, KeyPair>,
    public_pem: String,
    not_before: OffsetDateTime,
    not_after: OffsetDateTime,
}

impl LocalCa {
    /// Loads or creates a CA inside an existing, caller-controlled local data directory.
    ///
    /// Use a directory whose ancestors cannot be renamed or written by untrusted users.
    /// Existing links and Windows reparse points are refused, but portable path checks
    /// do not protect against a concurrent hostile directory replacement. Only the user
    /// who runs this may open the bundle. A log warning says so if that can't be arranged.
    /// An invalid or expired existing bundle is never silently replaced.
    ///
    /// `now` must be the real time, not a test clock: clients compare the certificate
    /// with their own clock, and a CA from the future stops the next start.
    pub fn load_or_create(data_dir: &Path, now: SystemTime) -> Result<Self, TlsError> {
        files::check_data_dir(data_dir)?;
        let bundle = data_dir.join(CA_BUNDLE_NAME);
        match files::read(&bundle, true) {
            Ok(bytes) => Self::from_bundle(&bytes, now),
            Err(error) if files::is_missing(&error) => {
                let ca = Self::generate(now)?;
                let mut pem = ca.identity.private_key_pem();
                pem.push_str(ca.certificate_pem());
                match files::persist_new(&bundle, pem.as_bytes(), true) {
                    Ok(()) => Ok(ca),
                    Err(TlsError::Io { source, .. })
                        if source.kind() == io::ErrorKind::AlreadyExists =>
                    {
                        Self::from_bundle(&files::read(&bundle, true)?, now)
                    }
                    Err(error) => Err(error),
                }
            }
            Err(error) => Err(error),
        }
    }

    pub fn certificate_pem(&self) -> &str {
        &self.public_pem
    }

    /// Exports a certificate-only PKCS#12 trust bundle. No CA key is exported.
    pub fn export_pfx(&self, password: &str) -> Result<Vec<u8>, TlsError> {
        let certificate = PfxCertificate::from_der(self.identity.chain[0].as_ref())
            .map_err(|_| TlsError::PfxExport)?;
        let mut store = KeyStore::new();
        store.add_entry("local-ca", KeyStoreEntry::Certificate(certificate));
        store
            .writer(password)
            .write()
            .map_err(|_| TlsError::PfxExport)
    }

    /// Issues an ECDSA server leaf for loopback and optional caller-supplied DNS/IP SANs.
    pub fn issue_server(&self, extra_sans: &[&str], now: SystemTime) -> Result<Identity, TlsError> {
        self.issue_server_for(
            extra_sans,
            now,
            std::time::Duration::from_secs(30 * 24 * 60 * 60),
        )
    }

    /// Issues a server leaf like [`Self::issue_server`] that expires `lifetime` after `now`,
    /// or with the CA if that is sooner.
    ///
    /// # Errors
    ///
    /// Returns [`TlsError::InvalidTime`] for a zero lifetime, one over 30 days, or a `now`
    /// outside the CA's validity, and [`TlsError::InvalidSan`] for an invalid name.
    pub fn issue_server_for(
        &self,
        extra_sans: &[&str],
        now: SystemTime,
        lifetime: std::time::Duration,
    ) -> Result<Identity, TlsError> {
        let now = checked_now(now)?;
        let lifetime = Duration::try_from(lifetime).map_err(|_| TlsError::InvalidTime)?;
        if now < self.not_before
            || now >= self.not_after
            || lifetime <= Duration::ZERO
            || lifetime > Duration::days(30)
        {
            return Err(TlsError::InvalidTime);
        }
        let mut params = server_leaf_params(extra_sans)?;
        params.not_before = (now - Duration::minutes(5)).max(self.not_before);
        params.not_after = (now + lifetime).min(self.not_after);
        let key = KeyPair::generate().map_err(|_| TlsError::CertificateGeneration)?;
        let cert = params
            .signed_by(&key, &self.issuer)
            .map_err(|_| TlsError::CertificateGeneration)?;
        let chain = vec![cert.der().clone(), self.identity.chain[0].clone()];
        check_size(&chain)?;
        Ok(Identity {
            chain,
            key: PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
        })
    }

    fn generate(now: SystemTime) -> Result<Self, TlsError> {
        let now = checked_now(now)?;
        let mut params = CertificateParams::default();
        params
            .distinguished_name
            .push(DnType::CommonName, "Azuniverse Local CA");
        params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        params.key_identifier_method = KeyIdMethod::Sha256;
        params.use_authority_key_identifier_extension = true;
        params.not_before = now - Duration::minutes(5);
        params.not_after = now + Duration::days(3650);
        let key = KeyPair::generate().map_err(|_| TlsError::CertificateGeneration)?;
        let cert = params
            .self_signed(&key)
            .map_err(|_| TlsError::CertificateGeneration)?;
        let identity = Identity {
            chain: vec![cert.der().clone()],
            key: PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
        };
        Self::from_identity(identity, now)
    }

    fn from_bundle(bundle: &[u8], now: SystemTime) -> Result<Self, TlsError> {
        let identity = Identity::from_pem(bundle, bundle).map_err(|_| TlsError::InvalidCa)?;
        Self::from_identity(identity, checked_now(now)?)
    }

    fn from_identity(identity: Identity, now: OffsetDateTime) -> Result<Self, TlsError> {
        let [certificate] = identity.chain.as_slice() else {
            return Err(TlsError::InvalidCa);
        };
        let (remaining, decoded) =
            parse_x509_certificate(certificate.as_ref()).map_err(|_| TlsError::InvalidCa)?;
        if !remaining.is_empty()
            || !decoded.is_ca()
            || decoded.subject() != decoded.issuer()
            || !decoded
                .key_usage()
                .is_ok_and(|usage| usage.is_some_and(|usage| usage.value.key_cert_sign()))
            || decoded.verify_signature(None).is_err()
        {
            return Err(TlsError::InvalidCa);
        }
        let not_before = decoded.validity().not_before.to_datetime();
        let not_after = decoded.validity().not_after.to_datetime();
        if now < not_before || now >= not_after {
            return Err(TlsError::InvalidTime);
        }
        let key = KeyPair::try_from(&identity.key).map_err(|_| TlsError::InvalidCa)?;
        let issuer = Issuer::from_ca_cert_der(certificate, key).map_err(|_| TlsError::InvalidCa)?;
        let public_pem = identity.certificate_pem();
        Ok(Self {
            identity,
            issuer,
            public_pem,
            not_before,
            not_after,
        })
    }
}

/// A persistent self-signed ECDSA server certificate and private key, suitable
/// for products whose `--tls-generate` reuses one self-signed leaf across runs.
pub struct SelfSignedLeaf {
    identity: Identity,
    public_pem: String,
}

impl SelfSignedLeaf {
    /// Loads or creates a self-signed server leaf inside an existing,
    /// caller-controlled local data directory. An invalid or expired bundle is
    /// never silently replaced.
    pub fn load_or_create(
        data_dir: &Path,
        extra_sans: &[&str],
        now: SystemTime,
    ) -> Result<Self, TlsError> {
        files::check_data_dir(data_dir)?;
        let bundle = data_dir.join(SELF_SIGNED_BUNDLE_NAME);
        match files::read(&bundle, true) {
            Ok(bytes) => Self::from_bundle(&bytes, now),
            Err(error) if files::is_missing(&error) => {
                let leaf = Self::generate(extra_sans, now)?;
                let mut pem = leaf.identity.private_key_pem();
                pem.push_str(leaf.certificate_pem());
                match files::persist_new(&bundle, pem.as_bytes(), true) {
                    Ok(()) => Ok(leaf),
                    Err(TlsError::Io { source, .. })
                        if source.kind() == io::ErrorKind::AlreadyExists =>
                    {
                        Self::from_bundle(&files::read(&bundle, true)?, now)
                    }
                    Err(error) => Err(error),
                }
            }
            Err(error) => Err(error),
        }
    }

    /// Loads or creates a self-signed server leaf stored as separate
    /// certificate and private-key PEM files inside an existing,
    /// caller-controlled local data directory.
    ///
    /// Both filenames must be distinct single normal path components (no `/`,
    /// `\`, `..`, control characters, or empty strings). Existing invalid,
    /// partial, mismatched, or expired files are never silently replaced.
    pub fn load_or_create_split(
        data_dir: &Path,
        cert_filename: &str,
        key_filename: &str,
        extra_sans: &[&str],
        now: SystemTime,
    ) -> Result<Self, TlsError> {
        files::validate_filename(cert_filename)?;
        files::validate_filename(key_filename)?;
        if cert_filename == key_filename
            || (cfg!(windows) && cert_filename.eq_ignore_ascii_case(key_filename))
        {
            return Err(TlsError::UnsafePath);
        }
        files::check_data_dir(data_dir)?;
        let cert_path = data_dir.join(cert_filename);
        let key_path = data_dir.join(key_filename);
        match (files::read(&cert_path, false), files::read(&key_path, true)) {
            (Ok(cert_bytes), Ok(key_bytes)) => Self::from_split_pem(&cert_bytes, &key_bytes, now),
            (Err(cert_err), Err(key_err))
                if files::is_missing(&cert_err) && files::is_missing(&key_err) =>
            {
                let leaf = Self::generate(extra_sans, now)?;
                let key_pem = leaf.identity.private_key_pem();
                match files::persist_new(&key_path, key_pem.as_bytes(), true) {
                    Ok(()) => {
                        if let Err(err) =
                            files::persist_new(&cert_path, leaf.certificate_pem().as_bytes(), false)
                        {
                            if !matches!(
                                &err,
                                TlsError::Io { source, .. }
                                    if source.kind() == io::ErrorKind::AlreadyExists
                            ) {
                                let _ = std::fs::remove_file(&key_path);
                            }
                            return Err(err);
                        }
                        Ok(leaf)
                    }
                    Err(TlsError::Io { source, .. })
                        if source.kind() == io::ErrorKind::AlreadyExists =>
                    {
                        Self::from_split_pem(
                            &files::read(&cert_path, false)?,
                            &files::read(&key_path, true)?,
                            now,
                        )
                    }
                    Err(err) => Err(err),
                }
            }
            (Ok(_), Err(err)) | (Err(err), Ok(_)) => Err(err),
            (Err(cert_err), Err(key_err)) => {
                if !files::is_missing(&cert_err) {
                    Err(cert_err)
                } else {
                    Err(key_err)
                }
            }
        }
    }

    /// Generates an in-memory self-signed ECDSA server leaf with RFC 5280
    /// extensions for loopback and optional caller-supplied DNS/IP SANs.
    pub fn generate(extra_sans: &[&str], now: SystemTime) -> Result<Self, TlsError> {
        let now = checked_now(now)?;
        let mut params = server_leaf_params(extra_sans)?;
        params.not_before = now - Duration::minutes(5);
        params.not_after = now + Duration::days(3650);
        let key = KeyPair::generate().map_err(|_| TlsError::CertificateGeneration)?;
        let cert = params
            .self_signed(&key)
            .map_err(|_| TlsError::CertificateGeneration)?;
        let chain = vec![cert.der().clone()];
        check_size(&chain)?;
        let identity = Identity {
            chain,
            key: PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
        };
        Self::from_identity(identity, now)
    }

    /// Public certificate PEM only, for explicit client trust.
    pub fn certificate_pem(&self) -> &str {
        &self.public_pem
    }

    pub fn identity(&self) -> &Identity {
        &self.identity
    }

    pub fn into_identity(self) -> Identity {
        self.identity
    }

    pub fn server_config(&self) -> Result<ServerConfig, TlsError> {
        self.identity.server_config()
    }

    fn from_bundle(bundle: &[u8], now: SystemTime) -> Result<Self, TlsError> {
        let identity =
            Identity::from_pem(bundle, bundle).map_err(|_| TlsError::InvalidCertificate)?;
        Self::from_identity(identity, checked_now(now)?)
    }

    fn from_split_pem(
        cert_bytes: &[u8],
        key_bytes: &[u8],
        now: SystemTime,
    ) -> Result<Self, TlsError> {
        let identity = Identity::from_pem(cert_bytes, key_bytes)?;
        Self::from_identity(identity, checked_now(now)?)
    }

    fn from_identity(identity: Identity, now: OffsetDateTime) -> Result<Self, TlsError> {
        let [certificate] = identity.chain.as_slice() else {
            return Err(TlsError::InvalidCertificate);
        };
        let (remaining, decoded) = parse_x509_certificate(certificate.as_ref())
            .map_err(|_| TlsError::InvalidCertificate)?;
        if !remaining.is_empty()
            || decoded.is_ca()
            || decoded.subject() != decoded.issuer()
            || decoded.verify_signature(None).is_err()
        {
            return Err(TlsError::InvalidCertificate);
        }
        let not_before = decoded.validity().not_before.to_datetime();
        let not_after = decoded.validity().not_after.to_datetime();
        if now < not_before || now >= not_after {
            return Err(TlsError::InvalidTime);
        }
        let public_pem = identity.certificate_pem();
        Ok(Self {
            identity,
            public_pem,
        })
    }
}

fn server_leaf_params(extra_sans: &[&str]) -> Result<CertificateParams, TlsError> {
    let mut names = DEFAULT_NAMES.map(str::to_owned).to_vec();
    for &name in extra_sans {
        let name = normalize_san(name)?;
        if !names.contains(&name) {
            names.push(name);
        }
    }
    let mut params = CertificateParams::new(names).map_err(|_| TlsError::InvalidSan)?;
    params
        .distinguished_name
        .push(DnType::CommonName, "localhost");
    params.is_ca = IsCa::ExplicitNoCa;
    params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    params.key_identifier_method = KeyIdMethod::Sha256;
    params.use_authority_key_identifier_extension = true;
    Ok(params)
}

fn check_size(chain: &[CertificateDer<'_>]) -> Result<(), TlsError> {
    if chain.iter().map(|cert| cert.len()).sum::<usize>() > MAX_CHAIN_DER {
        return Err(TlsError::TooManySans);
    }
    Ok(())
}

fn checked_now(now: SystemTime) -> Result<OffsetDateTime, TlsError> {
    use std::time::UNIX_EPOCH;
    let seconds = now
        .duration_since(UNIX_EPOCH)
        .map_err(|_| TlsError::InvalidTime)?
        .as_secs();
    let seconds = i64::try_from(seconds).map_err(|_| TlsError::InvalidTime)?;
    let now = OffsetDateTime::from_unix_timestamp(seconds).map_err(|_| TlsError::InvalidTime)?;
    if now.year() > 9989 {
        return Err(TlsError::InvalidTime);
    }
    Ok(now)
}

pub(crate) fn normalize_san(name: &str) -> Result<String, TlsError> {
    if let Ok(ip) = name.parse::<IpAddr>() {
        return Ok(ip.to_string());
    }
    let domain = name.strip_prefix("*.").unwrap_or(name);
    if name.len() > 253
        || (domain != name && !domain.contains('.'))
        || !domain.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
    {
        return Err(TlsError::InvalidSan);
    }
    Ok(name.to_ascii_lowercase())
}
