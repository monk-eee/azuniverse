//! Real loopback sockets: assets, headers, the Host guard and remote opt-in.
#![cfg(all(feature = "ui", feature = "axum"))]

use std::{
    error::Error,
    net::{Ipv4Addr, SocketAddr},
};

use azuniverse_ui::{UiOptions, router};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

type TestResult = Result<(), Box<dyn Error>>;

struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Reply {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// Serves the UI on a loopback listener while `router` is told the admin bind is `claimed`.
async fn start(
    claimed: Option<SocketAddr>,
    options: UiOptions,
) -> Result<SocketAddr, Box<dyn Error>> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let addr = listener.local_addr()?;
    let app = router(claimed.unwrap_or(addr), options)?;
    tokio::spawn(async move { axum::serve(listener, app).await });
    Ok(addr)
}

async fn request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    host: &str,
) -> Result<Reply, Box<dyn Error>> {
    let mut stream = TcpStream::connect(addr).await?;
    let request = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await?;
    let text = String::from_utf8(raw)?;
    let (head, body) = text.split_once("\r\n\r\n").ok_or("no header terminator")?;
    let mut lines = head.lines();
    let status = lines
        .next()
        .and_then(|line| line.split(' ').nth(1))
        .ok_or("no status line")?
        .parse()?;
    let headers = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_owned(), value.trim().to_owned()))
        .collect();
    Ok(Reply {
        status,
        headers,
        body: body.to_owned(),
    })
}

fn assert_secured(reply: &Reply) {
    let policy = reply.header("content-security-policy").unwrap_or_default();
    assert!(policy.contains("default-src 'none'"), "{policy}");
    assert!(policy.contains("script-src 'self'"), "{policy}");
    assert!(policy.contains("connect-src 'self'"), "{policy}");
    assert!(policy.contains("frame-ancestors 'none'"), "{policy}");
    assert!(!policy.contains("http"), "{policy}");
    assert_eq!(reply.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(reply.header("x-frame-options"), Some("DENY"));
    assert_eq!(reply.header("referrer-policy"), Some("no-referrer"));
    assert_eq!(reply.header("cache-control"), Some("no-store"));
    assert_eq!(
        reply.header("cross-origin-resource-policy"),
        Some("same-origin")
    );
}

#[tokio::test]
async fn ui_and_assets_are_served_with_security_headers() -> TestResult {
    let addr = start(None, UiOptions::default()).await?;
    let host = addr.to_string();
    for (path, content_type, marker) in [
        ("/ui", "text/html", "<title>Azuniverse admin</title>"),
        ("/ui/", "text/html", r#"src="/ui/app.js""#),
        ("/ui/app.js", "text/javascript", "./views/api.js"),
        (
            "/ui/views/api.js",
            "text/javascript",
            "\"/discovery/services\"",
        ),
        ("/ui/views/workbench.js", "text/javascript", "renderFleet"),
        ("/ui/views/storage.js", "text/javascript", "renderStorage"),
        ("/ui/views/keyvault.js", "text/javascript", "renderKeyVault"),
        (
            "/ui/views/servicebus.js",
            "text/javascript",
            "renderServiceBus",
        ),
        ("/ui/views/entra.js", "text/javascript", "renderEntra"),
        ("/ui/views/registry.js", "text/javascript", "renderRegistry"),
        ("/ui/views/azforge.js", "text/javascript", "renderAzforge"),
        ("/ui/app.css", "text/css", "--border"),
    ] {
        let reply = request(addr, "GET", path, &host).await?;
        assert_eq!(reply.status, 200, "{path}");
        assert!(
            reply
                .header("content-type")
                .is_some_and(|value| value.starts_with(content_type)),
            "{path}: {:?}",
            reply.header("content-type")
        );
        assert!(reply.body.contains(marker), "{path}");
        assert!(!reply.body.contains("://"), "{path} names another origin");
        assert_secured(&reply);
    }
    Ok(())
}

async fn request_bytes(
    addr: SocketAddr,
    method: &str,
    path: &str,
    host: &str,
) -> Result<(u16, Vec<(String, String)>, Vec<u8>), Box<dyn Error>> {
    let mut stream = TcpStream::connect(addr).await?;
    let request = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await?;
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("no header terminator")?;
    let head = String::from_utf8(raw[..split].to_vec())?;
    let mut lines = head.lines();
    let status = lines
        .next()
        .and_then(|line| line.split(' ').nth(1))
        .ok_or("no status line")?
        .parse()?;
    let headers = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_owned(), value.trim().to_owned()))
        .collect();
    Ok((status, headers, raw[split + 4..].to_vec()))
}

#[tokio::test]
async fn binary_logo_is_served_with_security_headers_and_host_guard() -> TestResult {
    let addr = start(None, UiOptions::default()).await?;
    let host = addr.to_string();
    let (status, headers, body) = request_bytes(addr, "GET", "/ui/logo.png", &host).await?;
    assert_eq!(status, 200);
    let reply = Reply {
        status,
        headers,
        body: String::new(),
    };
    assert_eq!(reply.header("content-type"), Some("image/png"));
    assert!(body.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert_secured(&reply);

    let (bad_status, _, bad_body) = request_bytes(
        addr,
        "GET",
        "/ui/logo.png",
        &format!("evil.example:{}", addr.port()),
    )
    .await?;
    assert_eq!(bad_status, 403);
    assert!(!bad_body.starts_with(b"\x89PNG"));
    Ok(())
}

#[tokio::test]
async fn only_ui_routes_are_mounted_and_only_for_get() -> TestResult {
    let addr = start(None, UiOptions::default()).await?;
    let host = addr.to_string();
    assert_eq!(
        request(addr, "GET", "/ui/missing.js", &host).await?.status,
        404
    );
    assert_eq!(request(addr, "GET", "/status", &host).await?.status, 404);
    assert_eq!(request(addr, "POST", "/ui", &host).await?.status, 405);
    Ok(())
}

#[tokio::test]
async fn loopback_only_ui_refuses_foreign_host_names() -> TestResult {
    let addr = start(None, UiOptions::default()).await?;
    let port = addr.port();
    for host in [
        format!("localhost:{port}"),
        format!("[::1]:{port}"),
        addr.to_string(),
    ] {
        assert_eq!(
            request(addr, "GET", "/ui", &host).await?.status,
            200,
            "{host}"
        );
    }
    for host in [
        format!("rebind.example:{port}"),
        format!("192.168.1.10:{port}"),
    ] {
        let reply = request(addr, "GET", "/ui/app.js", &host).await?;
        assert_eq!(reply.status, 403, "{host}");
        assert!(!reply.body.contains("PATHS"), "{host} leaked the script");
        assert_secured(&reply);
    }
    Ok(())
}

#[tokio::test]
async fn remote_opt_in_mounts_on_any_address_and_accepts_any_host() -> TestResult {
    let unspecified = SocketAddr::from((Ipv4Addr::UNSPECIFIED, 7000));
    let refused = router(unspecified, UiOptions::default());
    assert!(refused.is_err(), "non-loopback bind must need opt-in");

    let addr = start(Some(unspecified), UiOptions { allow_remote: true }).await?;
    let reply = request(
        addr,
        "GET",
        "/ui",
        &format!("devbox.example:{}", addr.port()),
    )
    .await?;
    assert_eq!(reply.status, 200);
    assert_secured(&reply);
    Ok(())
}
