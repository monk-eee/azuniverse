#![allow(clippy::unwrap_used)]

use std::{
    io::Cursor,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, UNIX_EPOCH},
};

use azuniverse_tls::{HostCertificates, LocalCa, MAX_HOST_PATTERNS, TlsError};
use rustls::{
    ClientConfig, ClientConnection, RootCertStore, ServerConfig, ServerConnection,
    pki_types::{CertificateDer, ServerName, UnixTime, pem::PemObject as _},
};
use x509_parser::{extensions::GeneralName, prelude::parse_x509_certificate};

const START: u64 = 1_800_000_000;
const PATTERNS: [&str; 2] = ["*.vault.example.localhost", "vault.example.localhost"];

#[derive(Debug)]
struct SharedTime(Arc<AtomicU64>);

impl rustls::time_provider::TimeProvider for SharedTime {
    fn current_time(&self) -> Option<UnixTime> {
        Some(UnixTime::since_unix_epoch(Duration::from_secs(
            self.0.load(Ordering::SeqCst),
        )))
    }
}

struct Fixture {
    _temp: tempfile::TempDir,
    ca_pem: String,
    clock: Arc<AtomicU64>,
    config: Arc<ServerConfig>,
}

fn fixture(patterns: &[&str]) -> Fixture {
    fixture_with_fallback(patterns, &[])
}

/// A fixture whose fallback leaf, when `fallback` isn't empty, names `fallback`.
fn fixture_with_fallback(patterns: &[&str], fallback: &[&str]) -> Fixture {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().canonicalize().unwrap();
    let now = UNIX_EPOCH + Duration::from_secs(START);
    let ca = LocalCa::load_or_create(&path, now).unwrap();
    let ca_pem = ca.certificate_pem().to_owned();
    let fallback = (!fallback.is_empty()).then(|| ca.issue_server(fallback, now).unwrap());
    let clock = Arc::new(AtomicU64::new(START));
    let source = clock.clone();
    let mut hosts = HostCertificates::new(
        ca,
        patterns,
        Box::new(move || UNIX_EPOCH + Duration::from_secs(source.load(Ordering::SeqCst))),
    )
    .unwrap();
    if let Some(identity) = &fallback {
        hosts = hosts.with_fallback(identity).unwrap();
    }
    Fixture {
        _temp: temp,
        ca_pem,
        clock,
        config: Arc::new(hosts.server_config().unwrap()),
    }
}

/// Completes an in-memory handshake trusting only the local CA and returns the
/// chain the server presented.
fn handshake(fixture: &Fixture, name: &str) -> Result<Vec<CertificateDer<'static>>, rustls::Error> {
    let mut roots = RootCertStore::empty();
    roots
        .add(CertificateDer::from_pem_slice(fixture.ca_pem.as_bytes()).unwrap())
        .unwrap();
    #[allow(deprecated)] // Azuniverse uses a ring-only TLS policy without aws-lc-rs.
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let client_config =
        ClientConfig::builder_with_details(provider, Arc::new(SharedTime(fixture.clock.clone())))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
    let mut client = ClientConnection::new(
        Arc::new(client_config),
        ServerName::try_from(name.to_owned()).unwrap(),
    )?;
    let mut server = ServerConnection::new(fixture.config.clone())?;
    for _ in 0..8 {
        let mut wire = Vec::new();
        client.write_tls(&mut wire).unwrap();
        let mut wire = Cursor::new(wire.as_slice());
        while wire.position() < wire.get_ref().len() as u64 {
            server.read_tls(&mut wire).unwrap();
            server.process_new_packets()?;
        }
        let mut wire = Vec::new();
        server.write_tls(&mut wire).unwrap();
        let mut wire = Cursor::new(wire.as_slice());
        while wire.position() < wire.get_ref().len() as u64 {
            client.read_tls(&mut wire).unwrap();
            client.process_new_packets()?;
        }
        if !client.is_handshaking() && !server.is_handshaking() {
            return Ok(client.peer_certificates().unwrap().to_vec());
        }
    }
    Err(rustls::Error::General("handshake did not finish".into()))
}

fn dns_names(certificate: &CertificateDer<'_>) -> Vec<String> {
    let (_, leaf) = parse_x509_certificate(certificate.as_ref()).unwrap();
    leaf.subject_alternative_name()
        .unwrap()
        .unwrap()
        .value
        .general_names
        .iter()
        .filter_map(|name| match name {
            GeneralName::DNSName(name) => Some((*name).to_owned()),
            _ => None,
        })
        .collect()
}

#[test]
fn matching_names_get_a_leaf_for_their_pattern_that_chains_to_the_ca() {
    let fixture = fixture(&PATTERNS);
    let ca = CertificateDer::from_pem_slice(fixture.ca_pem.as_bytes()).unwrap();

    let chain = handshake(&fixture, "orders.vault.example.localhost").unwrap();
    assert_eq!(chain.len(), 2);
    assert_eq!(chain[1], ca);
    assert!(dns_names(&chain[0]).contains(&"*.vault.example.localhost".to_owned()));

    let exact = handshake(&fixture, "Vault.Example.Localhost").unwrap();
    assert_eq!(exact[1], ca);
    let names = dns_names(&exact[0]);
    assert!(names.contains(&"vault.example.localhost".to_owned()));
    assert!(!names.iter().any(|name| name.starts_with("*.")));
}

#[test]
fn names_no_pattern_matches_fail_the_handshake() {
    let fixture = fixture(&PATTERNS);
    for name in [
        "orders.blob.example.localhost",
        "localhost",
        "vault.example.com",
    ] {
        assert!(handshake(&fixture, name).is_err(), "{name}");
    }
}

#[test]
fn a_wildcard_covers_exactly_one_label() {
    let fixture = fixture(&["*.vault.example.localhost"]);
    assert!(handshake(&fixture, "a.vault.example.localhost").is_ok());
    assert!(handshake(&fixture, "vault.example.localhost").is_err());
    assert!(handshake(&fixture, "a.b.vault.example.localhost").is_err());
}

#[test]
fn only_names_under_localhost_are_accepted_as_patterns() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().canonicalize().unwrap();
    let now = UNIX_EPOCH + Duration::from_secs(START);
    let new = |patterns: &[&str]| {
        let ca = LocalCa::load_or_create(&path, now).unwrap();
        HostCertificates::new(ca, patterns, Box::new(move || now))
    };
    for pattern in [
        "vault.azure.net",
        "*.vault.azure.net",
        "notlocalhost",
        "example.notlocalhost",
        "127.0.0.1",
    ] {
        assert!(
            matches!(new(&[pattern]), Err(TlsError::NonLocalName)),
            "{pattern}"
        );
    }
    for pattern in [
        "*.localhost",
        "*.*.example.localhost",
        "a*.example.localhost",
    ] {
        assert!(
            matches!(new(&[pattern]), Err(TlsError::InvalidSan)),
            "{pattern}"
        );
    }
    let many: Vec<String> = (0..=MAX_HOST_PATTERNS)
        .map(|index| format!("host{index}.localhost"))
        .collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    assert!(matches!(new(&many), Err(TlsError::TooManyHostPatterns)));
    assert!(new(&["localhost", "a.localhost", "*.a.localhost."]).is_ok());
}

#[test]
fn leaves_are_reused_within_a_day_and_replaced_after_it() {
    let fixture = fixture(&PATTERNS);
    let first = handshake(&fixture, "a.vault.example.localhost").unwrap();
    let again = handshake(&fixture, "b.vault.example.localhost").unwrap();
    assert_eq!(first[0], again[0]);

    fixture.clock.fetch_add(24 * 60 * 60, Ordering::SeqCst);
    let replaced = handshake(&fixture, "a.vault.example.localhost").unwrap();
    assert_ne!(first[0], replaced[0]);
}

#[test]
fn a_fallback_leaf_serves_clients_without_a_matching_server_name() {
    let fixture = fixture_with_fallback(&PATTERNS, &["localhost", "127.0.0.1"]);

    // A client connecting by IP address sends no server name.
    let by_ip = handshake(&fixture, "127.0.0.1").unwrap();
    assert_eq!(dns_names(&by_ip[0]), ["localhost"]);
    assert!(handshake(&fixture, "localhost").is_ok());

    // Patterns still win, and the client still rejects a fallback that doesn't name its host.
    let named = handshake(&fixture, "orders.vault.example.localhost").unwrap();
    assert!(dns_names(&named[0]).contains(&"*.vault.example.localhost".to_owned()));
    assert!(handshake(&fixture, "orders.blob.example.localhost").is_err());

    // Without a fallback, a client connecting by IP address fails.
    assert!(handshake(&fixture_with_fallback(&PATTERNS, &[]), "127.0.0.1").is_err());
}
