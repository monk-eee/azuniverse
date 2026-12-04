#![allow(clippy::unwrap_used)]

use std::{
    fs,
    io::{Cursor, ErrorKind},
    path::PathBuf,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use azuniverse_tls::{CA_BUNDLE_NAME, Identity, LocalCa, Settings, TlsError, TlsOptions};
use rustls::{
    ClientConfig, ClientConnection, RootCertStore, ServerConfig, ServerConnection,
    pki_types::{CertificateDer, ServerName, pem::PemObject as _},
};

fn now() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_800_000_000)
}

fn directory() -> (tempfile::TempDir, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().canonicalize().unwrap();
    (temp, path)
}

#[derive(Debug)]
struct FixedTime;

impl rustls::time_provider::TimeProvider for FixedTime {
    fn current_time(&self) -> Option<rustls::pki_types::UnixTime> {
        Some(rustls::pki_types::UnixTime::since_unix_epoch(
            now().duration_since(UNIX_EPOCH).unwrap(),
        ))
    }
}

fn handshake(
    config: ServerConfig,
    ca: &str,
    name: &str,
    protocol: &'static rustls::SupportedProtocolVersion,
) -> Result<(), rustls::Error> {
    let mut roots = RootCertStore::empty();
    roots
        .add(CertificateDer::from_pem_slice(ca.as_bytes()).unwrap())
        .unwrap();
    let config_client = ClientConfig::builder_with_details(
        Arc::new(rustls::crypto::ring::default_provider()),
        Arc::new(FixedTime),
    )
    .with_protocol_versions(&[protocol])
    .unwrap()
    .with_root_certificates(roots)
    .with_no_client_auth();
    let mut client = ClientConnection::new(
        Arc::new(config_client),
        ServerName::try_from(name.to_owned()).unwrap(),
    )?;
    let mut server = ServerConnection::new(Arc::new(config))?;
    for _ in 0..8 {
        let mut wire = Vec::new();
        client.write_tls(&mut wire).unwrap();
        if !wire.is_empty() {
            let mut wire = Cursor::new(wire.as_slice());
            while wire.position() < wire.get_ref().len() as u64 {
                server.read_tls(&mut wire).unwrap();
                server.process_new_packets()?;
            }
        }
        let mut wire = Vec::new();
        server.write_tls(&mut wire).unwrap();
        if !wire.is_empty() {
            let mut wire = Cursor::new(wire.as_slice());
            while wire.position() < wire.get_ref().len() as u64 {
                client.read_tls(&mut wire).unwrap();
                client.process_new_packets()?;
            }
        }
        if !client.is_handshaking() && !server.is_handshaking() {
            assert_eq!(server.protocol_version(), client.protocol_version());
            return Ok(());
        }
    }
    Err(rustls::Error::General(
        "in-memory handshake did not finish".into(),
    ))
}

#[test]
fn restarts_keep_root_identity_and_issue_verifiable_leaves() {
    let (_temp, path) = directory();
    let ca = LocalCa::load_or_create(&path, now()).unwrap();
    let public = ca.certificate_pem().to_owned();
    let bundle = fs::read(path.join(CA_BUNDLE_NAME)).unwrap();
    let first = ca.issue_server(&[], now()).unwrap();
    drop(ca);
    let ca = LocalCa::load_or_create(&path, now()).unwrap();
    assert_eq!(ca.certificate_pem(), public);
    assert_eq!(fs::read(path.join(CA_BUNDLE_NAME)).unwrap(), bundle);
    assert!(!public.contains("PRIVATE KEY"));
    let leaf = ca
        .issue_server(&["*.vault.localhost", "192.0.2.1"], now())
        .unwrap();
    assert_ne!(first.certificates()[0], leaf.certificates()[0]);
    for name in [
        "localhost",
        "127.0.0.1",
        "::1",
        "demo.vault.localhost",
        "192.0.2.1",
    ] {
        handshake(
            leaf.server_config().unwrap(),
            &public,
            name,
            &rustls::version::TLS13,
        )
        .unwrap();
    }
    handshake(
        leaf.server_config().unwrap(),
        &public,
        "localhost",
        &rustls::version::TLS12,
    )
    .unwrap();
    assert!(matches!(
        handshake(
            leaf.server_config().unwrap(),
            &public,
            "nested.demo.vault.localhost",
            &rustls::version::TLS13
        ),
        Err(rustls::Error::InvalidCertificate(_))
    ));
}

#[test]
fn pem_and_pkcs12_round_trip_through_server_loader() {
    let (_temp, path) = directory();
    let ca = LocalCa::load_or_create(&path, now()).unwrap();
    let leaf = ca.issue_server(&[], now()).unwrap();
    let cert = path.join("server.pem");
    let key = path.join("server.key");
    let pfx = path.join("server.pfx");
    fs::write(&cert, leaf.certificate_pem()).unwrap();
    fs::write(&key, leaf.private_key_pem().as_bytes()).unwrap();
    fs::write(
        &pfx,
        leaf.export_pfx("fixture-password").unwrap().as_slice(),
    )
    .unwrap();
    for settings in [
        Settings::Pem { cert, key },
        Settings::Pfx {
            path: pfx.clone(),
            password: "fixture-password".to_owned().into(),
        },
        Settings::Generate,
    ] {
        let tls = settings.build(&path, &[], now()).unwrap();
        handshake(
            tls.config,
            ca.certificate_pem(),
            "localhost",
            &rustls::version::TLS13,
        )
        .unwrap();
    }
    let trust = ca.export_pfx("fixture-password").unwrap();
    let store = p12_keystore::KeyStore::from_pkcs12(
        &trust,
        "fixture-password",
        p12_keystore::Pkcs12ImportPolicy::Raw,
    )
    .unwrap();
    assert_eq!(store.entries_len(), 1);
    assert!(
        store
            .entries()
            .all(|(_, entry)| matches!(entry, p12_keystore::KeyStoreEntry::Certificate(_)))
    );
    assert!(matches!(
        Identity::load_pfx(&pfx, "wrong"),
        Err(TlsError::InvalidPfx)
    ));
}

#[test]
fn invalid_configuration_and_material_fail_without_key_details() {
    let none = TlsOptions::default;
    assert!(Settings::resolve(none(), none()).unwrap().is_none());
    assert!(
        Settings::resolve(
            TlsOptions {
                generate: Some(false),
                ..none()
            },
            TlsOptions {
                generate: Some(true),
                ..none()
            }
        )
        .unwrap()
        .is_none()
    );
    assert!(matches!(
        Settings::resolve(
            TlsOptions {
                cert: Some("cert.pem".into()),
                ..none()
            },
            none()
        ),
        Err(TlsError::IncompletePem)
    ));
    assert!(matches!(
        Settings::resolve(
            TlsOptions {
                pfx_password: Some("synthetic-value".into()),
                ..none()
            },
            none()
        ),
        Err(TlsError::PasswordWithoutPfx)
    ));
    assert!(matches!(
        Settings::resolve(
            TlsOptions {
                pfx: Some("server.pfx".into()),
                generate: Some(true),
                ..none()
            },
            none()
        ),
        Err(TlsError::ConflictingSources)
    ));
    let (_temp, path) = directory();
    let ca = LocalCa::load_or_create(&path, now()).unwrap();
    for name in [
        "",
        "http://localhost",
        "bad..localhost",
        "*.*.localhost",
        "-bad.test",
        "*.localhost",
    ] {
        assert!(matches!(
            ca.issue_server(&[name], now()),
            Err(TlsError::InvalidSan)
        ));
    }
    assert!(matches!(
        ca.issue_server(&["test.localhost"; 65], now()),
        Err(TlsError::TooManySans)
    ));
    let first = ca.issue_server(&[], now()).unwrap();
    let other = ca.issue_server(&[], now()).unwrap();
    assert!(matches!(
        Identity::from_pem(
            first.certificate_pem().as_bytes(),
            other.private_key_pem().as_bytes()
        ),
        Err(TlsError::UnusableIdentity)
    ));
    let bundle = path.join(CA_BUNDLE_NAME);
    fs::write(&bundle, b"broken fixture").unwrap();
    assert!(matches!(
        LocalCa::load_or_create(&path, now()),
        Err(TlsError::InvalidCa)
    ));
    assert_eq!(fs::read(&bundle).unwrap(), b"broken fixture");
}

#[test]
fn concurrent_first_open_converges_on_one_root() {
    let (_temp, path) = directory();
    let barrier = std::sync::Barrier::new(4);
    let roots = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..4)
            .map(|_| {
                scope.spawn(|| {
                    barrier.wait();
                    LocalCa::load_or_create(&path, now())
                        .unwrap()
                        .certificate_pem()
                        .to_owned()
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert!(roots.iter().all(|root| root == &roots[0]));
    assert_eq!(fs::read_dir(path).unwrap().count(), 1);
}

#[test]
fn paths_refuse_traversal_and_nonregular_files() {
    let (_temp, path) = directory();
    let child = path.join("child");
    fs::create_dir(&child).unwrap();
    // PathBuf::join normalizes ".." on Windows verbatim paths.
    let mut traversal = child.into_os_string();
    traversal.push(std::path::MAIN_SEPARATOR_STR);
    traversal.push("..");
    assert!(matches!(
        LocalCa::load_or_create(&PathBuf::from(traversal), now()),
        Err(TlsError::UnsafePath)
    ));
    assert!(!path.join(CA_BUNDLE_NAME).exists());
    assert!(
        matches!(LocalCa::load_or_create(&path.join("missing"), now()), Err(TlsError::Io { source, .. }) if source.kind() == ErrorKind::NotFound)
    );
    fs::create_dir(path.join(CA_BUNDLE_NAME)).unwrap();
    assert!(matches!(
        LocalCa::load_or_create(&path, now()),
        Err(TlsError::UnsafePath)
    ));
}

#[cfg(unix)]
#[test]
fn refuses_symlinks_and_weak_ca_permissions() {
    use std::os::unix::fs::{PermissionsExt as _, symlink};
    let (_temp, path) = directory();
    let data = path.join("real");
    let linked = path.join("linked");
    fs::create_dir(&data).unwrap();
    symlink(&data, &linked).unwrap();
    assert!(matches!(
        LocalCa::load_or_create(&linked, now()),
        Err(TlsError::UnsafePath)
    ));
    let bundle = data.join(CA_BUNDLE_NAME);
    symlink(path.join("absent"), &bundle).unwrap();
    assert!(matches!(
        LocalCa::load_or_create(&data, now()),
        Err(TlsError::UnsafePath)
    ));
    fs::remove_file(&bundle).unwrap();
    LocalCa::load_or_create(&data, now()).unwrap();
    assert_eq!(
        fs::metadata(&bundle).unwrap().permissions().mode() & 0o777,
        0o600
    );
    fs::set_permissions(&bundle, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(matches!(
        LocalCa::load_or_create(&data, now()),
        Err(TlsError::InsecurePrivateFile)
    ));
}
