use std::{io, net::IpAddr, path::Path, time::SystemTime};

use p12_keystore::{Certificate as PfxCertificate, KeyStore, KeyStoreEntry};
use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose,
};
use rustls::pki_types::PrivatePkcs8KeyDer;
use time::{Duration, OffsetDateTime};
use x509_parser::prelude::parse_x509_certificate;

use crate::{Identity, TlsError, files};

/// One private, atomically published certificate-and-key bundle.
pub const CA_BUNDLE_NAME: &str = "local-ca.pem";
const DEFAULT_NAMES: [&str; 3] = ["localhost", "127.0.0.1", "::1"];
const MAX_EXTRA_SANS: usize = 64;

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
    /// do not protect against a concurrent hostile directory replacement. On Windows,
    /// the directory's ACL must restrict access to the private bundle.
    /// An invalid or expired existing bundle is never silently replaced.
    pub fn load_or_create(data_dir: &Path, now: SystemTime) -> Result<Self, TlsError> {
        files::require_directory(data_dir)?;
        let bundle = data_dir.join(CA_BUNDLE_NAME);
        match files::read(&bundle, true) {
            Ok(bytes) => Self::from_bundle(&bytes, now),
            Err(error) if files::is_missing(&error) => {
                let ca = Self::generate(now)?;
                let mut pem = ca.identity.private_key_pem();
                pem.push_str(ca.certificate_pem());
                match files::persist_new(&bundle, pem.as_bytes()) {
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
        if extra_sans.len() > MAX_EXTRA_SANS {
            return Err(TlsError::TooManySans);
        }
        let now = checked_now(now)?;
        if now < self.not_before || now >= self.not_after {
            return Err(TlsError::InvalidTime);
        }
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
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        params.not_before = (now - Duration::minutes(5)).max(self.not_before);
        params.not_after = (now + Duration::days(30)).min(self.not_after);
        let key = KeyPair::generate().map_err(|_| TlsError::CertificateGeneration)?;
        let cert = params
            .signed_by(&key, &self.issuer)
            .map_err(|_| TlsError::CertificateGeneration)?;
        Ok(Identity {
            chain: vec![cert.der().clone(), self.identity.chain[0].clone()],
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
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign];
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

fn normalize_san(name: &str) -> Result<String, TlsError> {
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
