use std::{path::Path, sync::Arc};

use p12_keystore::{
    Certificate, KeyStore, KeyStoreEntry, Pkcs12ImportPolicy, PrivateKey, PrivateKeyChain,
};
use rustls::{
    ServerConfig,
    crypto::{CryptoProvider, ring},
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, pem::PemObject as _},
};
use zeroize::Zeroizing;

use crate::{TlsError, files};

/// A leaf-first certificate chain and its private key. Does not expose key material in `Debug`.
pub struct Identity {
    pub(crate) chain: Vec<CertificateDer<'static>>,
    pub(crate) key: PrivateKeyDer<'static>,
}

impl Drop for Identity {
    fn drop(&mut self) {
        use zeroize::Zeroize as _;
        self.key.zeroize();
    }
}

impl Identity {
    pub fn load_pem(cert: &Path, key: &Path) -> Result<Self, TlsError> {
        Self::from_pem(&files::read(cert, false)?, &files::read(key, false)?)
    }

    pub fn from_pem(cert: &[u8], key: &[u8]) -> Result<Self, TlsError> {
        let chain = CertificateDer::pem_slice_iter(cert)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| TlsError::InvalidCertificate)?;
        if chain.is_empty() {
            return Err(TlsError::InvalidCertificate);
        }
        let mut keys = PrivateKeyDer::pem_slice_iter(key);
        let key = keys
            .next()
            .ok_or(TlsError::InvalidPrivateKey)?
            .map_err(|_| TlsError::InvalidPrivateKey)?;
        let identity = Self { chain, key };
        if keys.next().is_some() {
            return Err(TlsError::InvalidPrivateKey);
        }
        identity.validate()?;
        Ok(identity)
    }

    /// Loads a trusted local configuration file, not an untrusted upload. PKCS#12
    /// allows files to choose password-derivation work factors.
    pub fn load_pfx(path: &Path, password: &str) -> Result<Self, TlsError> {
        Self::from_pfx(&files::read(path, false)?, password)
    }

    /// Decodes a trusted PKCS#12 bundle using strict import rules.
    pub fn from_pfx(data: &[u8], password: &str) -> Result<Self, TlsError> {
        let store = KeyStore::from_pkcs12(data, password, Pkcs12ImportPolicy::Strict)
            .map_err(|_| TlsError::InvalidPfx)?;
        let mut identities = store.entries().filter_map(|(_, entry)| match entry {
            KeyStoreEntry::PrivateKeyChain(chain) => Some(chain),
            _ => None,
        });
        let chain = identities.next().ok_or(TlsError::MissingPfxIdentity)?;
        if identities.next().is_some() {
            return Err(TlsError::AmbiguousPfxIdentity);
        }
        let identity = Self {
            chain: chain
                .certs()
                .iter()
                .map(|cert| CertificateDer::from(cert.as_der().to_vec()))
                .collect(),
            key: PrivatePkcs8KeyDer::from(chain.key().as_der().to_vec()).into(),
        };
        identity.validate()?;
        Ok(identity)
    }

    pub fn certificates(&self) -> &[CertificateDer<'static>] {
        &self.chain
    }

    /// Public certificate chain only, in leaf-first order.
    pub fn certificate_pem(&self) -> String {
        self.chain
            .iter()
            .map(|cert| pem::encode(&pem::Pem::new("CERTIFICATE", cert.as_ref())))
            .collect()
    }

    /// Returns unencrypted private material. Protect the destination like a private key.
    pub fn private_key_pem(&self) -> Zeroizing<String> {
        let label = match &self.key {
            PrivateKeyDer::Pkcs1(_) => "RSA PRIVATE KEY",
            PrivateKeyDer::Sec1(_) => "EC PRIVATE KEY",
            _ => "PRIVATE KEY",
        };
        // Encode into a zeroizing string without constructing a second owned DER copy.
        encode_private(label, self.key.secret_der())
    }

    /// Exports a PKCS#8 identity (including locally issued leaves) with its chain.
    /// An empty password is supported for interoperability but does not protect the key.
    pub fn export_pfx(&self, password: &str) -> Result<Zeroizing<Vec<u8>>, TlsError> {
        let PrivateKeyDer::Pkcs8(key) = &self.key else {
            return Err(TlsError::PfxExport);
        };
        let key = PrivateKey::from_der(key.secret_pkcs8_der()).map_err(|_| TlsError::PfxExport)?;
        let chain = self
            .chain
            .iter()
            .map(|cert| Certificate::from_der(cert.as_ref()))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| TlsError::PfxExport)?;
        let mut store = KeyStore::new();
        store.add_entry(
            "server",
            KeyStoreEntry::PrivateKeyChain(PrivateKeyChain::new(vec![1u8], key, chain)),
        );
        store
            .writer(password)
            .write()
            .map(Zeroizing::new)
            .map_err(|_| TlsError::PfxExport)
    }

    pub fn server_config(&self) -> Result<ServerConfig, TlsError> {
        ServerConfig::builder_with_provider(Arc::new(provider()))
            .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
            .map_err(|_| TlsError::UnusableIdentity)?
            .with_no_client_auth()
            .with_single_cert(self.chain.clone(), self.key.clone_key())
            .map_err(|_| TlsError::UnusableIdentity)
    }

    pub(crate) fn validate(&self) -> Result<(), TlsError> {
        let cert = self.chain.first().ok_or(TlsError::InvalidCertificate)?;
        let signing_key = provider()
            .key_provider
            .load_private_key(self.key.clone_key())
            .map_err(|_| TlsError::InvalidPrivateKey)?;
        rustls::sign::CertifiedKey::new(vec![cert.clone()], signing_key)
            .keys_match()
            .map_err(|_| TlsError::UnusableIdentity)
    }
}

fn provider() -> CryptoProvider {
    ring::default_provider()
}

fn encode_private(label: &str, der: &[u8]) -> Zeroizing<String> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};

    let base64 = Zeroizing::new(STANDARD.encode(der));
    let mut output = Zeroizing::new(String::with_capacity(
        base64.len() + base64.len().div_ceil(64) + 2 * label.len() + 40,
    ));
    output.push_str(&format!("-----BEGIN {label}-----\n"));
    for chunk in base64.as_bytes().chunks(64) {
        output.extend(chunk.iter().copied().map(char::from));
        output.push('\n');
    }
    output.push_str(&format!("-----END {label}-----\n"));
    output
}
