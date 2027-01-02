//! The explorer reaches products registered under RFC 6761 `*.localhost` names,
//! such as Azcipher's vault hosts, which many system resolvers do not know.

mod common;

use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    sync::Arc,
    thread::{self, JoinHandle},
};

use common::{Host, TestResult, WAIT};
use serde_json::json;

const NAME: &str = "svc.example.localhost";

/// Answers one request on `listener` with `ok`, returning the request head.
fn serve_once<S: Read + Write + 'static>(
    listener: TcpListener,
    wrap: impl FnOnce(TcpStream) -> Result<S, String> + Send + 'static,
) -> JoinHandle<Result<String, String>> {
    thread::spawn(move || {
        let (tcp, _) = listener.accept().map_err(|e| e.to_string())?;
        tcp.set_read_timeout(Some(WAIT))
            .map_err(|e| e.to_string())?;
        let mut stream = wrap(tcp)?;
        let mut head = Vec::new();
        let mut byte = [0; 1];
        while !head.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).map_err(|e| e.to_string())?;
            head.push(byte[0]);
        }
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
            .and_then(|()| stream.flush())
            .map_err(|e| e.to_string())?;
        Ok(String::from_utf8_lossy(&head).into_owned())
    })
}

/// Registers `url` as Azcipher's vault and reads a secret through the explorer.
fn explore(host: &Host, url: &str, port: u16) -> TestResult<common::Reply> {
    let registration = json!({
        "name": "azcipher", "admin_url": format!("http://127.0.0.1:{port}"),
        "endpoints": [{"name": "vault", "url": url, "port": port}]
    })
    .to_string();
    let registered = common::post(&host.admin, "/discovery/register", &registration)?;
    assert_eq!(registered.status, 200, "{}", registered.body);
    common::get(
        &host.admin,
        "/ui/api/explore/azcipher/secrets?api-version=7.4",
    )
}

fn host_header(head: &str) -> Option<&str> {
    head.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("host").then(|| value.trim())
    })
}

#[test]
fn explorer_reaches_products_registered_under_localhost_names() -> TestResult {
    let host = Host::start(common::SERVE, &[])?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let server = serve_once(listener, Ok);
    let authority = format!("{NAME}:{port}");
    let reply = explore(&host, &format!("http://{authority}"), port)?;
    // Assert before joining: a refused target never connects to the stub.
    assert_eq!((reply.status, reply.body.as_str()), (200, "ok"));
    let head = server.join().map_err(|_| "stub panicked")??;
    assert!(head.starts_with("GET /secrets?api-version=7.4 HTTP/1.1\r\n"));
    assert_eq!(host_header(&head), Some(authority.as_str()));
    assert!(host.stop()?.success());
    Ok(())
}

#[test]
fn explorer_verifies_localhost_name_tls_targets_against_the_host_ca() -> TestResult {
    let data = tempfile::tempdir()?;
    let location = data.path().to_str().ok_or("non-UTF-8 data directory")?;
    let host = Host::start(
        &[
            "serve",
            "--location",
            location,
            "--admin-port",
            "0",
            "--no-identity",
            "--shutdown-on-stdin-eof",
        ],
        &[],
    )?;
    #[expect(
        clippy::disallowed_methods,
        reason = "the host verifies the leaf against its real clock"
    )]
    let now = std::time::SystemTime::now();
    // The CA refuses a path through a link, such as macOS's /var -> /private/var.
    let ca_dir = data.path().canonicalize()?;
    let leaf = azuniverse_tls::LocalCa::load_or_create(&ca_dir, now)?.issue_server(&[NAME], now)?;
    let config = Arc::new(leaf.server_config()?);
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let server = serve_once(listener, move |tcp| {
        let connection = rustls::ServerConnection::new(config).map_err(|e| e.to_string())?;
        Ok(rustls::StreamOwned::new(connection, tcp))
    });
    let authority = format!("{NAME}:{port}");
    let reply = explore(&host, &format!("https://{authority}"), port)?;
    assert_eq!((reply.status, reply.body.as_str()), (200, "ok"));
    let head = server.join().map_err(|_| "TLS stub panicked")??;
    assert_eq!(host_header(&head), Some(authority.as_str()));
    assert!(host.stop()?.success());
    Ok(())
}
