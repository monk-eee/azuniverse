//! Transport-agnostic UI asset, header and host-validation contract (no `axum` required).
#![cfg(feature = "ui")]

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};

use azuniverse_ui::{
    ASSETS, BINARY_ASSETS, CONTENT_SECURITY_POLICY, FORBIDDEN_BODY, FORBIDDEN_CONTENT_TYPE,
    MUTATION_HEADER, SECURITY_HEADERS, UiError, UiOptions, asset, binary_asset, is_loopback_host,
    paths, validate_bind, validate_host,
};

#[test]
fn embedded_assets_and_security_headers_are_available_without_axum() {
    let expected = [
        (
            "/ui",
            "text/html; charset=utf-8",
            "<title>Azuniverse admin</title>",
        ),
        ("/ui/", "text/html; charset=utf-8", r#"src="/ui/app.js""#),
        (
            "/ui/app.js",
            "text/javascript; charset=utf-8",
            "./views/api.js",
        ),
        (
            "/ui/download.js",
            "text/javascript; charset=utf-8",
            "event.respondWith",
        ),
        (
            "/ui/views/api.js",
            "text/javascript; charset=utf-8",
            paths::SERVICES,
        ),
        (
            "/ui/views/workbench.js",
            "text/javascript; charset=utf-8",
            "renderFleet",
        ),
        (
            "/ui/views/storage.js",
            "text/javascript; charset=utf-8",
            "renderStorage",
        ),
        (
            "/ui/views/keyvault.js",
            "text/javascript; charset=utf-8",
            "renderKeyVault",
        ),
        (
            "/ui/views/servicebus.js",
            "text/javascript; charset=utf-8",
            "renderServiceBus",
        ),
        (
            "/ui/views/entra.js",
            "text/javascript; charset=utf-8",
            "renderEntra",
        ),
        (
            "/ui/views/registry.js",
            "text/javascript; charset=utf-8",
            "renderRegistry",
        ),
        (
            "/ui/views/azforge.js",
            "text/javascript; charset=utf-8",
            "renderAzforge",
        ),
        ("/ui/app.css", "text/css; charset=utf-8", "--border"),
    ];
    assert_eq!(ASSETS.len(), expected.len());
    for (path, content_type, marker) in expected {
        let entry = asset(path);
        assert!(entry.is_some(), "missing asset {path}");
        if let Some(entry) = entry {
            assert_eq!(entry.path, path);
            assert_eq!(entry.content_type, content_type);
            assert!(entry.body.contains(marker), "{path}");
        }
    }
    assert_eq!(BINARY_ASSETS.len(), 1);
    let logo = binary_asset("/ui/logo.png");
    assert!(logo.is_some());
    if let Some(logo) = logo {
        assert_eq!(logo.content_type, "image/png");
        assert!(logo.bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    }
    assert!(asset("/ui/missing.js").is_none());
    assert!(asset(paths::STATUS).is_none());
    assert_eq!(MUTATION_HEADER, "x-azuniverse-ui");

    assert!(
        SECURITY_HEADERS
            .iter()
            .any(|&(k, v)| k == "content-security-policy" && v == CONTENT_SECURITY_POLICY)
    );
    assert!(
        SECURITY_HEADERS
            .iter()
            .any(|&(k, v)| k == "x-content-type-options" && v == "nosniff")
    );
    assert!(
        SECURITY_HEADERS
            .iter()
            .any(|&(k, v)| k == "x-frame-options" && v == "DENY")
    );
    assert_eq!(FORBIDDEN_CONTENT_TYPE, "text/plain; charset=utf-8");
    assert!(FORBIDDEN_BODY.contains("loopback"));
}

#[test]
fn host_and_bind_guards_work_without_axum() {
    assert!(is_loopback_host("127.0.0.1:7000"));
    assert!(validate_host(None, false));
    assert!(validate_host(Some("localhost:7000"), false));
    assert!(!validate_host(Some("rebind.example:7000"), false));
    assert!(validate_host(Some("rebind.example:7000"), true));

    let loopback_v4 = SocketAddr::from((Ipv4Addr::LOCALHOST, 7000));
    let loopback_v6 = SocketAddr::from((Ipv6Addr::LOCALHOST, 7000));
    let remote = SocketAddr::from((Ipv4Addr::UNSPECIFIED, 7000));
    assert_eq!(validate_bind(loopback_v4, UiOptions::default()), Ok(()));
    assert_eq!(validate_bind(loopback_v6, UiOptions::default()), Ok(()));
    assert_eq!(
        validate_bind(remote, UiOptions::default()),
        Err(UiError::RemoteBind { addr: remote })
    );
    assert_eq!(
        validate_bind(remote, UiOptions { allow_remote: true }),
        Ok(())
    );
}
