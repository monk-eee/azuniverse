#![allow(clippy::unwrap_used)]

use std::sync::{Arc, Barrier};

use azuniverse_discovery::{
    ConnectionStringEntry, DiscoveryError, EndpointEntry, EnvironmentOptions, IdentityEnvironment,
    Secret, ServiceAnnouncement, ServiceRegistry, ServicesSnapshot, Shell, ports,
};

const VALUE: &str = " a\"b's $HOME &|<>()^!\\tail ";

fn announcement(name: &str, env: &str, value: &str) -> ServiceAnnouncement {
    ServiceAnnouncement {
        name: name.into(),
        admin_url: "http://localhost:10005".into(),
        endpoints: vec![
            EndpointEntry {
                name: "queue".into(),
                url: "http://localhost:10001".into(),
                port: 10001,
            },
            EndpointEntry {
                name: "blob".into(),
                url: "http://localhost:10000".into(),
                port: 10000,
            },
        ],
        connection_strings: vec![ConnectionStringEntry::new(env, value)],
        admin_token: None,
    }
}

#[test]
fn registration_json_replaces_one_product_and_snapshot_has_no_secrets() {
    let registry = ServiceRegistry::new();
    let original = serde_json::from_str::<ServiceAnnouncement>(
        r#"{
        "name":"demo","admin_url":"http://localhost:18000",
        "connection_strings":[{"env":"DEMO_CONNECTION_STRING","value":"private-fixture"}]
    }"#,
    )
    .unwrap();
    assert!(!format!("{original:?}").contains("private-fixture"));
    assert!(!registry.register(original).unwrap());
    assert!(
        !registry
            .register(announcement(
                "alpha",
                "ALPHA_CONNECTION_STRING",
                "other-fixture"
            ))
            .unwrap()
    );
    let mut updated = announcement("demo", "DEMO_V2_CONNECTION_STRING", "replacement-fixture");
    updated.connection_strings.push(ConnectionStringEntry::new(
        "DEMO_A_CONNECTION_STRING",
        "first-fixture",
    ));
    assert!(registry.register(updated).unwrap());
    let snapshot = registry.snapshot().unwrap();
    assert_eq!(
        snapshot
            .services
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>(),
        ["alpha", "demo"]
    );
    assert_eq!(snapshot.services[1].endpoints[0].name, "blob");
    assert!(ports::AZUIFER.contains(&snapshot.services[1].endpoints[0].port));
    assert_eq!(
        snapshot.services[1].connection_string_env,
        ["DEMO_A_CONNECTION_STRING", "DEMO_V2_CONNECTION_STRING"]
    );
    let json = serde_json::to_string(&snapshot).unwrap();
    assert!(!json.contains("-fixture"));
    assert_eq!(
        serde_json::from_str::<ServicesSnapshot>(&json).unwrap(),
        snapshot
    );
    assert!(registry.deregister("demo").unwrap());
    assert!(!registry.deregister("demo").unwrap());
    assert_eq!(registry.snapshot().unwrap().services.len(), 1);
}

#[test]
fn invalid_overwrite_and_cross_product_conflict_are_atomic() {
    let registry = ServiceRegistry::new();
    registry
        .register(announcement("demo", "DEMO_CONNECTION_STRING", "initial"))
        .unwrap();
    let mut invalid = announcement("demo", "DEMO_CONNECTION_STRING", "replacement");
    invalid.endpoints[0].port = 10002;
    assert_eq!(
        registry.register(invalid),
        Err(DiscoveryError::PortMismatch)
    );
    assert_eq!(
        registry.register(announcement("other", "DEMO_CONNECTION_STRING", "conflict")),
        Err(DiscoveryError::DuplicateEnvironment)
    );
    assert_eq!(
        registry.register(announcement("other", "BASH_ENV", "bad")),
        Err(DiscoveryError::InvalidEnvironmentName)
    );
    assert_eq!(
        registry.register(announcement("other", "PATH", "/tmp/evil")),
        Err(DiscoveryError::InvalidEnvironmentName)
    );
    for allowed in [
        ("azcipher", "AZCIPHER_VAULT_URL", "https://127.0.0.1:10020"),
        (
            "azguard",
            "IDENTITY_ENDPOINT",
            "http://127.0.0.1:10050/metadata/identity/oauth2/token",
        ),
        ("azcrate", "AZCRATE_REGISTRY_URL", "https://127.0.0.1:10060"),
    ] {
        assert!(
            registry
                .register(announcement(allowed.0, allowed.1, allowed.2))
                .is_ok(),
            "expected {} to be accepted",
            allowed.1
        );
        assert!(registry.deregister(allowed.0).unwrap());
    }
    let safe = registry
        .export(Shell::Bash, &EnvironmentOptions::default())
        .unwrap();
    assert_eq!(safe.expose(), "export DEMO_CONNECTION_STRING='initial'\n");
    assert!(!format!("{safe:?}").contains("initial"));
    let mut invalid = announcement("other", "OTHER_CONNECTION_STRING", "other");
    invalid.admin_url = "https://user:credential@localhost:10010".into();
    assert_eq!(
        registry.register(invalid),
        Err(DiscoveryError::InvalidEndpoint)
    );
    assert_eq!(registry.snapshot().unwrap().services.len(), 1);
}

#[test]
fn concurrent_claims_make_one_registration_visible() {
    let registry = Arc::new(ServiceRegistry::new());
    let start = Arc::new(Barrier::new(2));
    let outcomes = std::thread::scope(|scope| {
        let run = |name| {
            let registry = Arc::clone(&registry);
            let start = Arc::clone(&start);
            scope.spawn(move || {
                start.wait();
                registry.register(announcement(name, "DUP_CONNECTION_STRING", name))
            })
        };
        let a = run("first");
        let b = run("second");
        [a.join().unwrap(), b.join().unwrap()]
    });
    assert!(outcomes.contains(&Ok(false)));
    assert!(outcomes.contains(&Err(DiscoveryError::DuplicateEnvironment)));
    assert_eq!(registry.snapshot().unwrap().services.len(), 1);
}

#[test]
fn shell_outputs_quote_values_and_sort_environment_names() {
    let registry = ServiceRegistry::new();
    registry
        .register(announcement("demo", "Z_CONNECTION_STRING", VALUE))
        .unwrap();
    let options = EnvironmentOptions {
        identity: Some(
            IdentityEnvironment::new("http://localhost:10011/token", "header-fixture").unwrap(),
        ),
        ca_bundle: Some(r"C:\sample path\ca.pem".into()),
    };
    assert!(!format!("{options:?}").contains("header-fixture"));
    let babel = [
        (
            Shell::Bash,
            r#"export Z_CONNECTION_STRING=' a"b'\''s $HOME &|<>()^!\tail '"#,
        ),
        (
            Shell::PowerShell,
            r#"$env:Z_CONNECTION_STRING = ' a"b''s $HOME &|<>()^!\tail '"#,
        ),
        (
            Shell::Cmd,
            r#"set Z_CONNECTION_STRING= a^"b's $HOME ^&^|^<^>^(^)^^!\tail "#,
        ),
    ];
    for (shell, last_line) in babel {
        let export = registry.export(shell, &options).unwrap();
        let lines: Vec<_> = export.expose().lines().collect();
        assert!(lines[0].contains("IDENTITY_ENDPOINT"));
        assert!(lines[1].contains("IDENTITY_HEADER"));
        assert!(lines[2].contains("SSL_CERT_FILE"));
        assert_eq!(lines[3], last_line);
    }
    let dotenv = registry.export(Shell::Dotenv, &options).unwrap();
    let values = dotenvy::from_read_iter(dotenv.expose().as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(
        values,
        [
            (
                "IDENTITY_ENDPOINT".into(),
                "http://localhost:10011/token".into()
            ),
            ("IDENTITY_HEADER".into(), "header-fixture".into()),
            ("SSL_CERT_FILE".into(), r"C:\sample path\ca.pem".into()),
            ("Z_CONNECTION_STRING".into(), VALUE.into()),
        ]
    );
}

#[test]
fn rejects_line_breaks_and_refuses_cmd_percent_expansion() {
    let registry = ServiceRegistry::new();
    assert_eq!(
        registry.register(announcement(
            "demo",
            "DEMO_CONNECTION_STRING",
            "safe\nnot-a-command"
        )),
        Err(DiscoveryError::InvalidEnvironmentValue)
    );
    registry
        .register(announcement(
            "demo",
            "DEMO_CONNECTION_STRING",
            "literal %PATH%",
        ))
        .unwrap();
    assert!(matches!(
        registry.export(Shell::Cmd, &EnvironmentOptions::default()),
        Err(DiscoveryError::CmdUnsupportedValue)
    ));
    assert!(
        registry
            .export(Shell::Bash, &EnvironmentOptions::default())
            .unwrap()
            .expose()
            .contains("%PATH%")
    );
}

#[test]
fn the_admin_token_reaches_only_the_host() {
    let registry = ServiceRegistry::new();
    let original = serde_json::from_str::<ServiceAnnouncement>(
        r#"{"name":"demo","admin_url":"http://localhost:18000","admin_token":"azadm_fixture"}"#,
    )
    .unwrap();
    assert!(!format!("{original:?}").contains("azadm_fixture"));
    registry.register(original).unwrap();
    let target = registry.admin_target("DEMO").unwrap();
    assert_eq!(target.admin_url, "http://localhost:18000");
    assert_eq!(target.bearer().as_deref(), Some("Bearer azadm_fixture"));
    assert!(!format!("{target:?}").contains("azadm_fixture"));
    assert_eq!(registry.admin_targets().len(), 1);
    let snapshot = serde_json::to_string(&registry.snapshot().unwrap()).unwrap();
    assert!(!snapshot.contains("azadm_fixture"), "{snapshot}");
    let export = registry
        .export(Shell::Dotenv, &EnvironmentOptions::default())
        .unwrap();
    assert!(!export.expose().contains("azadm_fixture"));

    let mut without = announcement("other", "OTHER_CONNECTION_STRING", "x");
    without.admin_token = None;
    registry.register(without).unwrap();
    assert_eq!(registry.admin_target("other").unwrap().bearer(), None);
    let mut broken = announcement("third", "THIRD_CONNECTION_STRING", "x");
    broken.admin_token = Some(Secret::new("line\nbreak"));
    assert_eq!(
        registry.register(broken),
        Err(DiscoveryError::InvalidEnvironmentValue)
    );
}
