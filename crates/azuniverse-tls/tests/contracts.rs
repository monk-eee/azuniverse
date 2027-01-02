#![allow(clippy::unwrap_used)]

use std::{
    fs,
    io::{Cursor, ErrorKind, Read as _, Write as _},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, TcpListener},
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use azuniverse_tls::{
    CA_BUNDLE_NAME, FileLoadPolicy, GenerateMode, Identity, LoadOptions, LocalCa,
    SELF_SIGNED_BUNDLE_NAME, SelectionPolicy, SelfSignedLeaf, Settings, TlsError, TlsOptions,
};
use rustls::{
    ClientConfig, ClientConnection, RootCertStore, ServerConfig, ServerConnection, StreamOwned,
    pki_types::{CertificateDer, ServerName, pem::PemObject as _},
};
use x509_parser::{
    extensions::{GeneralName, ParsedExtension},
    oid_registry::{OID_X509_EXT_AUTHORITY_KEY_IDENTIFIER, OID_X509_EXT_SUBJECT_KEY_IDENTIFIER},
    prelude::parse_x509_certificate,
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
    #[allow(deprecated)] // Azuniverse uses a ring-only TLS policy without aws-lc-rs.
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config_client = ClientConfig::builder_with_details(provider, Arc::new(FixedTime))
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
fn a_leaf_lasts_only_its_requested_lifetime() {
    let (_temp, path) = directory();
    let ca = LocalCa::load_or_create(&path, now()).unwrap();
    let day = Duration::from_secs(24 * 60 * 60);
    let leaf = ca.issue_server_for(&[], now(), 7 * day).unwrap();
    let (_, decoded) = parse_x509_certificate(leaf.certificates()[0].as_ref()).unwrap();
    let issued = i64::try_from(now().duration_since(UNIX_EPOCH).unwrap().as_secs()).unwrap();
    assert_eq!(
        decoded.validity().not_after.timestamp() - issued,
        7 * 24 * 60 * 60
    );
    for lifetime in [Duration::ZERO, 31 * day] {
        assert!(matches!(
            ca.issue_server_for(&[], now(), lifetime),
            Err(TlsError::InvalidTime)
        ));
    }
}

#[test]
fn pem_and_pkcs12_round_trip_through_server_loader() {
    let (_temp, path) = directory();
    let ca = LocalCa::load_or_create(&path, now()).unwrap();
    let leaf = ca.issue_server(&["*.example.com"], now()).unwrap();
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
        let mut names = settings.certificate_names().unwrap();
        names.sort();
        match settings {
            Settings::Generate => assert!(names.is_empty()),
            _ => assert_eq!(names, ["*.example.com", "localhost"]),
        }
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

fn subject_key_id(cert: &x509_parser::certificate::X509Certificate<'_>) -> Vec<u8> {
    let ext = cert
        .get_extension_unique(&OID_X509_EXT_SUBJECT_KEY_IDENTIFIER)
        .unwrap()
        .unwrap();
    assert!(!ext.critical, "SKI should be non-critical per RFC 5280");
    match ext.parsed_extension() {
        ParsedExtension::SubjectKeyIdentifier(ski) => {
            assert!(!ski.0.is_empty(), "SKI must be non-empty");
            ski.0.to_vec()
        }
        other => panic!("unexpected SKI extension: {other:?}"),
    }
}

fn authority_key_id(cert: &x509_parser::certificate::X509Certificate<'_>) -> Vec<u8> {
    let ext = cert
        .get_extension_unique(&OID_X509_EXT_AUTHORITY_KEY_IDENTIFIER)
        .unwrap()
        .unwrap();
    assert!(!ext.critical, "AKI should be non-critical per RFC 5280");
    match ext.parsed_extension() {
        ParsedExtension::AuthorityKeyIdentifier(aki) => {
            aki.key_identifier.as_ref().unwrap().0.to_vec()
        }
        other => panic!("unexpected AKI extension: {other:?}"),
    }
}

#[test]
fn generated_ca_and_leaf_include_rfc5280_strict_extensions() {
    let (_temp, path) = directory();
    let ca = LocalCa::load_or_create(&path, now()).unwrap();
    let ca_der = CertificateDer::from_pem_slice(ca.certificate_pem().as_bytes()).unwrap();
    let (rem, ca_x509) = parse_x509_certificate(ca_der.as_ref()).unwrap();
    assert!(rem.is_empty());

    let ca_bc = ca_x509.basic_constraints().unwrap().unwrap();
    assert!(ca_bc.critical, "CA BasicConstraints must be critical");
    assert!(ca_bc.value.ca, "CA BasicConstraints must set CA:TRUE");
    assert_eq!(ca_bc.value.path_len_constraint, Some(0));

    let ca_ku = ca_x509.key_usage().unwrap().unwrap();
    assert!(ca_ku.critical, "CA KeyUsage must be critical");
    assert!(ca_ku.value.key_cert_sign(), "CA must have keyCertSign");
    assert!(ca_ku.value.crl_sign(), "CA must have cRLSign");

    let ca_ski = subject_key_id(&ca_x509);
    let ca_aki = authority_key_id(&ca_x509);
    assert_eq!(ca_aki, ca_ski, "self-signed CA AKI must match its SKI");

    let leaf = ca
        .issue_server(&["*.vault.localhost", "192.0.2.1"], now())
        .unwrap();
    let (rem, leaf_x509) = parse_x509_certificate(leaf.certificates()[0].as_ref()).unwrap();
    assert!(rem.is_empty());

    let leaf_bc = leaf_x509.basic_constraints().unwrap().unwrap();
    assert!(leaf_bc.critical, "leaf BasicConstraints must be critical");
    assert!(!leaf_bc.value.ca, "leaf BasicConstraints must set CA:FALSE");

    let leaf_ku = leaf_x509.key_usage().unwrap().unwrap();
    assert!(leaf_ku.critical, "leaf KeyUsage must be critical");
    assert!(
        leaf_ku.value.digital_signature(),
        "leaf must have digitalSignature"
    );

    let leaf_eku = leaf_x509.extended_key_usage().unwrap().unwrap();
    assert!(
        leaf_eku.value.server_auth,
        "leaf EKU must include serverAuth"
    );

    let leaf_ski = subject_key_id(&leaf_x509);
    let leaf_aki = authority_key_id(&leaf_x509);
    assert_eq!(leaf_aki, ca_ski, "leaf AKI must match CA SKI");
    assert_ne!(leaf_ski, ca_ski, "leaf SKI must differ from CA SKI");

    let san = leaf_x509.subject_alternative_name().unwrap().unwrap();
    let mut dns = Vec::new();
    let mut ips = Vec::new();
    for name in &san.value.general_names {
        match name {
            GeneralName::DNSName(host) => dns.push(*host),
            GeneralName::IPAddress(bytes) => match bytes.len() {
                4 => ips.push(IpAddr::V4(Ipv4Addr::new(
                    bytes[0], bytes[1], bytes[2], bytes[3],
                ))),
                16 => {
                    let octets: [u8; 16] = (*bytes).try_into().unwrap();
                    ips.push(IpAddr::V6(Ipv6Addr::from(octets)));
                }
                _ => {}
            },
            _ => {}
        }
    }
    assert!(dns.contains(&"localhost"));
    assert!(dns.contains(&"*.vault.localhost"));
    assert!(ips.contains(&IpAddr::V4(Ipv4Addr::LOCALHOST)));
    assert!(ips.contains(&IpAddr::V6(Ipv6Addr::LOCALHOST)));
    assert!(ips.contains(&IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1))));
}

#[test]
fn self_signed_leaf_persists_reuses_and_carries_strict_extensions() {
    let (_temp, path) = directory();
    let sans = [
        "*.blob.localhost",
        "*.queue.localhost",
        "*.table.localhost",
        "*.dfs.localhost",
        "*.file.localhost",
    ];
    let first = SelfSignedLeaf::load_or_create(&path, &sans, now()).unwrap();
    let public = first.certificate_pem().to_owned();
    assert!(!public.contains("PRIVATE KEY"));
    let bundle_bytes = fs::read(path.join(SELF_SIGNED_BUNDLE_NAME)).unwrap();

    let (rem, x509) = parse_x509_certificate(first.identity().certificates()[0].as_ref()).unwrap();
    assert!(rem.is_empty());
    let bc = x509.basic_constraints().unwrap().unwrap();
    assert!(bc.critical && !bc.value.ca);
    let ku = x509.key_usage().unwrap().unwrap();
    assert!(ku.critical && ku.value.digital_signature());
    assert!(
        x509.extended_key_usage()
            .unwrap()
            .unwrap()
            .value
            .server_auth
    );
    assert_eq!(subject_key_id(&x509), authority_key_id(&x509));

    let reloaded = SelfSignedLeaf::load_or_create(&path, &sans, now()).unwrap();
    assert_eq!(reloaded.certificate_pem(), public);
    assert_eq!(
        fs::read(path.join(SELF_SIGNED_BUNDLE_NAME)).unwrap(),
        bundle_bytes
    );

    let prepared = Settings::Generate
        .build_with(
            &path,
            &sans,
            now(),
            GenerateMode::SelfSignedLeaf,
            SelectionPolicy::StrictSingle,
        )
        .unwrap();
    assert_eq!(
        prepared.ca_certificate_pem.as_deref(),
        Some(public.as_str())
    );
    for name in [
        "localhost",
        "127.0.0.1",
        "::1",
        "devstoreaccount1.blob.localhost",
        "acct.file.localhost",
    ] {
        handshake(
            first.server_config().unwrap(),
            &public,
            name,
            &rustls::version::TLS13,
        )
        .unwrap();
    }

    // Corrupted persisted bundle is refused and never overwritten.
    let bundle = path.join(SELF_SIGNED_BUNDLE_NAME);
    fs::write(&bundle, b"corrupted").unwrap();
    assert!(matches!(
        SelfSignedLeaf::load_or_create(&path, &sans, now()),
        Err(TlsError::InvalidCertificate)
    ));
    assert_eq!(fs::read(&bundle).unwrap(), b"corrupted");
}

#[test]
fn selection_policy_controls_multi_key_pem_and_multi_identity_pfx() {
    let (_temp, path) = directory();
    let ca = LocalCa::load_or_create(&path, now()).unwrap();
    let first = ca.issue_server(&[], now()).unwrap();
    let second = ca.issue_server(&[], now()).unwrap();

    // Multi-key PEM: matching first, then matching second.
    let cert_path = path.join("cert.pem");
    let keys_first = path.join("keys-first.pem");
    let keys_second = path.join("keys-second.pem");
    let keys_wrong = path.join("keys-wrong.pem");
    fs::write(&cert_path, first.certificate_pem()).unwrap();
    fs::write(
        &keys_first,
        format!(
            "{}{}",
            first.private_key_pem().as_str(),
            second.private_key_pem().as_str()
        ),
    )
    .unwrap();
    fs::write(
        &keys_second,
        format!(
            "{}{}",
            second.private_key_pem().as_str(),
            first.private_key_pem().as_str()
        ),
    )
    .unwrap();
    fs::write(
        &keys_wrong,
        format!(
            "{}{}",
            second.private_key_pem().as_str(),
            second.private_key_pem().as_str()
        ),
    )
    .unwrap();

    assert!(matches!(
        Identity::load_pem(&cert_path, &keys_first),
        Err(TlsError::InvalidPrivateKey)
    ));
    for key_file in [&keys_first, &keys_second] {
        let loaded =
            Identity::load_pem_with_policy(&cert_path, key_file, SelectionPolicy::FirstValid)
                .unwrap();
        handshake(
            loaded.server_config().unwrap(),
            ca.certificate_pem(),
            "localhost",
            &rustls::version::TLS13,
        )
        .unwrap();
    }
    assert!(matches!(
        Identity::load_pem_with_policy(&cert_path, &keys_wrong, SelectionPolicy::FirstValid),
        Err(TlsError::UnusableIdentity)
    ));

    let prepared_pem = Settings::Pem {
        cert: cert_path,
        key: keys_first,
    }
    .build_with(
        &path,
        &[],
        now(),
        GenerateMode::LocalCa,
        SelectionPolicy::FirstValid,
    )
    .unwrap();
    handshake(
        prepared_pem.config,
        ca.certificate_pem(),
        "localhost",
        &rustls::version::TLS13,
    )
    .unwrap();

    // Multi-identity PFX.
    let mut store = p12_keystore::KeyStore::new();
    for (alias, id) in [("a-first", &first), ("b-second", &second)] {
        let key = p12_keystore::PrivateKey::from_der(&id.private_key_pem_der_for_test()).unwrap();
        let certs: Vec<_> = id
            .certificates()
            .iter()
            .map(|c| p12_keystore::Certificate::from_der(c.as_ref()).unwrap())
            .collect();
        store.add_entry(
            alias,
            p12_keystore::KeyStoreEntry::PrivateKeyChain(p12_keystore::PrivateKeyChain::new(
                alias.as_bytes().to_vec(),
                key,
                certs,
            )),
        );
    }
    let pfx_bytes = store.writer("pw").write().unwrap();
    let pfx_path = path.join("multi.pfx");
    fs::write(&pfx_path, &pfx_bytes).unwrap();

    assert!(matches!(
        Identity::from_pfx(&pfx_bytes, "pw"),
        Err(TlsError::AmbiguousPfxIdentity)
    ));
    let selected =
        Identity::load_pfx_with_policy(&pfx_path, "pw", SelectionPolicy::FirstValid).unwrap();
    assert_eq!(selected.certificates()[0], first.certificates()[0]);
    handshake(
        selected.server_config().unwrap(),
        ca.certificate_pem(),
        "localhost",
        &rustls::version::TLS13,
    )
    .unwrap();

    let prepared_pfx = Settings::Pfx {
        path: pfx_path,
        password: "pw".to_owned().into(),
    }
    .build_with(
        &path,
        &[],
        now(),
        GenerateMode::LocalCa,
        SelectionPolicy::FirstValid,
    )
    .unwrap();
    handshake(
        prepared_pfx.config,
        ca.certificate_pem(),
        "localhost",
        &rustls::version::TLS13,
    )
    .unwrap();
}

trait TestIdentityExt {
    fn private_key_pem_der_for_test(&self) -> Vec<u8>;
}

impl TestIdentityExt for Identity {
    fn private_key_pem_der_for_test(&self) -> Vec<u8> {
        let pem = self.private_key_pem();
        rustls::pki_types::PrivateKeyDer::from_pem_slice(pem.as_bytes())
            .unwrap()
            .secret_der()
            .to_vec()
    }
}

fn find_python_313_plus() -> Option<(String, Vec<&'static str>)> {
    for (program, prefix) in [("python3", vec![]), ("python", vec![]), ("py", vec!["-3"])] {
        let mut cmd = Command::new(program);
        cmd.args(&prefix);
        cmd.args(["-c", "import sys; assert sys.version_info >= (3, 13)"]);
        if cmd.output().is_ok_and(|out| out.status.success()) {
            return Some((program.to_owned(), prefix));
        }
    }
    None
}

fn verify_with_python_strict(
    python: &(String, Vec<&'static str>),
    config: ServerConfig,
    ca_pem: &str,
) {
    let (_temp, dir) = directory();
    let ca_file = dir.join("trust.pem");
    fs::write(&ca_file, ca_pem).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let conn = ServerConnection::new(Arc::new(config)).unwrap();
        let mut tls = StreamOwned::new(conn, stream);
        let mut buf = [0u8; 64];
        let _ = tls.read(&mut buf);
        tls.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
            .unwrap();
        tls.flush().unwrap();
    });

    let script = r#"
import socket, ssl, sys
assert sys.version_info >= (3, 13), sys.version
ctx = ssl.create_default_context(cafile=sys.argv[1])
assert ctx.verify_flags & ssl.VERIFY_X509_STRICT, "VERIFY_X509_STRICT not active"
ctx.verify_flags |= ssl.VERIFY_X509_STRICT
with socket.create_connection(("127.0.0.1", int(sys.argv[2])), timeout=5) as sock:
    with ctx.wrap_socket(sock, server_hostname="localhost") as tls:
        tls.sendall(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")
        body = tls.recv(1024)
        assert b"ok" in body, body
print("strict-ok")
"#;

    let mut cmd = Command::new(&python.0);
    cmd.args(&python.1);
    cmd.args(["-c", script]).arg(&ca_file).arg(port.to_string());
    let output = cmd.output().unwrap();
    server.join().unwrap();
    assert!(
        output.status.success(),
        "Python VERIFY_X509_STRICT handshake failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("strict-ok"));
}

#[test]
#[expect(
    clippy::disallowed_methods,
    reason = "Python checks the certificates against the host clock"
)]
fn python_313_strict_x509_handshake_accepts_generated_ca_leaf_and_self_signed_leaf() {
    let Some(python) = find_python_313_plus() else {
        return;
    };
    let wall_now = SystemTime::now();
    let (_temp, dir) = directory();
    let ca = LocalCa::load_or_create(&dir, wall_now).unwrap();
    let leaf = ca.issue_server(&["*.vault.localhost"], wall_now).unwrap();
    verify_with_python_strict(&python, leaf.server_config().unwrap(), ca.certificate_pem());

    let self_signed =
        SelfSignedLeaf::load_or_create(&dir, &["*.blob.localhost"], wall_now).unwrap();
    verify_with_python_strict(
        &python,
        self_signed.server_config().unwrap(),
        self_signed.certificate_pem(),
    );
}

fn assert_unsafe<T>(result: Result<T, TlsError>) {
    assert!(matches!(result, Err(TlsError::UnsafePath)));
}

fn make_dir_link(target: &std::path::Path, link: &std::path::Path) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_dir(target, link).is_ok()
            || Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (target, link);
        false
    }
}

#[test]
fn file_load_policy_strict_vs_allow_links_and_parent_components() {
    let (temp, root) = directory();
    let (real, sibling) = (root.join("real"), root.join("sibling"));
    fs::create_dir(&real).unwrap();
    fs::create_dir(&sibling).unwrap();

    let ca = LocalCa::load_or_create(&real, now()).unwrap();
    let leaf = ca.issue_server(&[], now()).unwrap();
    let (cert_real, key_real, pfx_real) = (
        real.join("server.pem"),
        real.join("server.key"),
        real.join("server.pfx"),
    );
    fs::write(&cert_real, leaf.certificate_pem()).unwrap();
    fs::write(&key_real, leaf.private_key_pem().as_bytes()).unwrap();
    fs::write(&pfx_real, leaf.export_pfx("pw").unwrap().as_slice()).unwrap();

    let ok = |cfg: ServerConfig| {
        handshake(
            cfg,
            ca.certificate_pem(),
            "localhost",
            &rustls::version::TLS13,
        )
        .unwrap()
    };
    let ok_id = |res: Result<Identity, TlsError>| ok(res.unwrap().server_config().unwrap());
    let via_parent = |f: &str| temp.path().join("sibling").join("..").join("real").join(f);
    let (c_rel, k_rel, p_rel) = (
        via_parent("server.pem"),
        via_parent("server.key"),
        via_parent("server.pfx"),
    );

    let strict = LoadOptions::default();
    assert_eq!(strict.file_policy, FileLoadPolicy::Strict);
    let allow = LoadOptions {
        selection: SelectionPolicy::StrictSingle,
        file_policy: FileLoadPolicy::AllowLinksAndParentComponents,
    };

    let mut cases = vec![(c_rel.clone(), k_rel.clone(), p_rel.clone())];
    let linked_dir = root.join("mounted");
    if make_dir_link(&real, &linked_dir) {
        cases.push((
            linked_dir.join("server.pem"),
            linked_dir.join("server.key"),
            linked_dir.join("server.pfx"),
        ));
        assert_unsafe(Identity::load_pem_with_options(
            &linked_dir,
            &key_real,
            allow,
        ));
    }
    for (c, k, p) in cases {
        assert_unsafe(Identity::load_pem(&c, &k));
        assert_unsafe(Identity::load_pfx(&p, "pw"));
        ok_id(Identity::load_pem_with_options(&c, &k, allow));
        ok_id(Identity::load_pfx_with_options(&p, "pw", allow));
    }

    let pem_cfg = Settings::Pem {
        cert: c_rel,
        key: k_rel,
    };
    assert_unsafe(pem_cfg.build_with_options(&real, &[], now(), GenerateMode::LocalCa, strict));
    for cfg in [
        pem_cfg,
        Settings::Pfx {
            path: p_rel,
            password: "pw".to_owned().into(),
        },
    ] {
        ok(cfg
            .build_with_options(&real, &[], now(), GenerateMode::LocalCa, allow)
            .unwrap()
            .config);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let (cl, kl) = (sibling.join("c.pem"), sibling.join("k.key"));
        symlink(&cert_real, &cl).unwrap();
        symlink(&key_real, &kl).unwrap();
        assert_unsafe(Identity::load_pem(&cl, &kl));
        ok_id(Identity::load_pem_with_options(&cl, &kl, allow));
    }
}

#[test]
fn self_signed_leaf_load_or_create_split_persists_validates_and_rejects_unsafe_inputs() {
    let (_temp, dir) = directory();
    let sans = ["*.blob.localhost", "*.queue.localhost", "*.dfs.localhost"];
    let split = |d: &std::path::Path, c: &str, k: &str, t: SystemTime| {
        SelfSignedLeaf::load_or_create_split(d, c, k, &sans, t)
    };
    let created = split(&dir, "azuifer-dev.crt", "azuifer-dev.key", now()).unwrap();
    let (cert_path, key_path) = (dir.join("azuifer-dev.crt"), dir.join("azuifer-dev.key"));
    assert!(
        cert_path.is_file() && key_path.is_file() && !dir.join(SELF_SIGNED_BUNDLE_NAME).exists()
    );
    let (cert_disk, key_disk) = (
        fs::read_to_string(&cert_path).unwrap(),
        fs::read_to_string(&key_path).unwrap(),
    );
    assert!(cert_disk.contains("BEGIN CERTIFICATE") && !cert_disk.contains("PRIVATE KEY"));
    assert!(key_disk.contains("BEGIN PRIVATE KEY") && !key_disk.contains("CERTIFICATE"));

    // RFC 5280 strict extensions + reload persistence + TLS 1.3 handshakes.
    let (rem, x509) =
        parse_x509_certificate(created.identity().certificates()[0].as_ref()).unwrap();
    let bc = x509.basic_constraints().unwrap().unwrap();
    let ku = x509.key_usage().unwrap().unwrap();
    let eku = x509.extended_key_usage().unwrap().unwrap();
    assert!(
        rem.is_empty()
            && bc.critical
            && !bc.value.ca
            && ku.critical
            && ku.value.digital_signature()
            && eku.value.server_auth
    );
    assert_eq!(subject_key_id(&x509), authority_key_id(&x509));

    let reloaded = split(&dir, "azuifer-dev.crt", "azuifer-dev.key", now()).unwrap();
    assert_eq!(reloaded.certificate_pem(), created.certificate_pem());
    assert_eq!(fs::read_to_string(&cert_path).unwrap(), cert_disk);
    assert_eq!(fs::read_to_string(&key_path).unwrap(), key_disk);
    for host in ["localhost", "127.0.0.1", "::1", "acct.blob.localhost"] {
        handshake(
            reloaded.server_config().unwrap(),
            reloaded.certificate_pem(),
            host,
            &rustls::version::TLS13,
        )
        .unwrap();
    }

    // Unsafe/duplicate filenames and expired cert refusal.
    for bad in ["", "..", "sub/a.crt", "sub\\a.crt"] {
        assert_unsafe(split(&dir, bad, "ok.key", now()));
        assert_unsafe(split(&dir, "ok.crt", bad, now()));
    }
    assert_unsafe(split(&dir, "same.pem", "same.pem", now()));
    let expired = now() + Duration::from_secs(4000 * 86_400);
    assert!(matches!(
        split(&dir, "azuifer-dev.crt", "azuifer-dev.key", expired),
        Err(TlsError::InvalidTime)
    ));

    // Corrupted, mismatched, and partial files are refused without overwriting.
    let sub = dir.join("invalid");
    fs::create_dir(&sub).unwrap();
    let (sc, sk) = (sub.join("s.crt"), sub.join("s.key"));
    let other = SelfSignedLeaf::generate(&[], now()).unwrap();
    let try_sub = || split(&sub, "s.crt", "s.key", now());
    fs::write(&sc, created.certificate_pem()).unwrap();
    fs::write(&sk, other.identity().private_key_pem().as_bytes()).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            fs::metadata(&key_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        fs::set_permissions(&sk, fs::Permissions::from_mode(0o600)).unwrap();
    }
    assert!(matches!(try_sub(), Err(TlsError::UnusableIdentity)));
    fs::write(&sc, b"bad cert").unwrap();
    assert!(matches!(try_sub(), Err(TlsError::InvalidCertificate)));
    assert_eq!(fs::read(&sc).unwrap(), b"bad cert");
    fs::write(&sc, cert_disk.as_bytes()).unwrap();
    fs::write(&sk, b"bad key").unwrap();
    assert!(matches!(try_sub(), Err(TlsError::InvalidPrivateKey)));
    assert_eq!(fs::read(&sk).unwrap(), b"bad key");
    fs::remove_file(&sk).unwrap();
    assert!(
        matches!(try_sub(), Err(TlsError::Io { source, .. }) if source.kind() == ErrorKind::NotFound)
    );
    assert!(!sk.exists());
}

#[test]
fn names_are_limited_by_what_clients_accept_not_by_count() {
    let (_temp, path) = directory();
    let ca = LocalCa::load_or_create(&path, now()).unwrap();
    let names: Vec<_> = (0..900)
        .map(|n| format!("service-{n:05}.region.example.invalid"))
        .collect();
    let names: Vec<_> = names.iter().map(String::as_str).collect();
    let size = |identity: &Identity| -> usize {
        identity.certificates().iter().map(|cert| cert.len()).sum()
    };

    let issued = ca.issue_server(&names[..800], now()).unwrap();
    assert!(size(&issued) <= 32 * 1024);
    let leaf = SelfSignedLeaf::generate(&names[..800], now()).unwrap();
    assert!(size(leaf.identity()) <= 32 * 1024);

    assert!(matches!(
        ca.issue_server(&names, now()),
        Err(TlsError::TooManySans)
    ));
    assert!(matches!(
        SelfSignedLeaf::load_or_create(&path, &names, now()),
        Err(TlsError::TooManySans)
    ));
    assert!(!path.join(SELF_SIGNED_BUNDLE_NAME).exists());
    assert!(ca.issue_server(&["test.localhost"; 900], now()).is_ok());
}

/// The permissions of `file`. `icacls` writes them with short names: `BU` for all local users
/// and `AU` for everyone who is signed in.
#[cfg(windows)]
fn permissions(file: &Path) -> String {
    let folder = tempfile::tempdir().unwrap();
    let saved = folder.path().join("saved");
    let status = std::process::Command::new("icacls")
        .args([file.as_os_str(), "/save".as_ref(), saved.as_os_str()])
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());
    let text: Vec<u8> = std::fs::read(saved).unwrap();
    let text: String = text
        .into_iter()
        .filter(|b| *b != 0)
        .map(char::from)
        .collect();
    assert!(text.contains("D:"), "{text}");
    text
}

#[cfg(windows)]
fn open_to_others(file: &Path) -> bool {
    let text = permissions(file);
    text.contains(";;;BU)") || text.contains(";;;AU)")
}

#[cfg(windows)]
fn changed_by_others(file: &Path) -> bool {
    let text = permissions(file);
    !(text.contains("(A;;FR;;;BU)") && text.contains("(A;;FR;;;AU)"))
}

#[cfg(unix)]
fn open_to_others(file: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::metadata(file).unwrap().permissions().mode() & 0o077 != 0
}

/// Gives `path` the permissions of something new on a second drive, or of umask 022.
fn open_up(path: &Path) {
    #[cfg(windows)]
    {
        let inherit = if path.is_dir() { "(OI)(CI)" } else { "" };
        let status = std::process::Command::new("icacls")
            .arg(path)
            .arg("/grant")
            .arg(format!("*S-1-5-32-545:{inherit}RX"))
            .arg(format!("*S-1-5-11:{inherit}M"))
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = if path.is_dir() { 0o755 } else { 0o644 };
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }
}

#[test]
fn only_the_user_can_open_a_generated_key() {
    let (_guard, directory) = directory();
    open_up(&directory);
    let ca = || LocalCa::load_or_create(&directory, now()).unwrap();
    let first = ca();
    let bundle = directory.join(CA_BUNDLE_NAME);
    assert!(!open_to_others(&bundle));
    let split = || SelfSignedLeaf::load_or_create_split(&directory, "a.crt", "a.key", &[], now());
    split().unwrap();
    assert!(!open_to_others(&directory.join("a.key")));
    // Others need the public certificate, but must not put theirs in its place.
    assert!(open_to_others(&directory.join("a.crt")));
    #[cfg(windows)]
    assert!(!changed_by_others(&directory.join("a.crt")));

    // Versions before this one left the permissions to the folder on Windows.
    #[cfg(windows)]
    {
        open_up(&bundle);
        assert!(open_to_others(&bundle));
        assert_eq!(ca().certificate_pem(), first.certificate_pem());
        assert!(!open_to_others(&bundle));
    }
    #[cfg(unix)]
    drop(first);
}
