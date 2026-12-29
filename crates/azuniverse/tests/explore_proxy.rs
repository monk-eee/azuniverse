//! Integration tests for the ADR-0012 Track T1 explorer proxy, fleet health, and trace stream.

mod common;

use std::{
    io::{Read as _, Write as _},
    net::{TcpListener, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

use common::{Host, TestResult, UI, WAIT};
use serde_json::{Value, json};

/// Minimal single-threaded loopback HTTP stub for testing explorer proxy invariants.
struct StubServer {
    base_url: String,
    port: u16,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl StubServer {
    fn start<F>(responder: F) -> TestResult<Self>
    where
        F: Fn(&str, &str, &str, &str) -> (u16, &'static str, Vec<u8>) + Send + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);

        let handle = thread::spawn(move || {
            while !flag.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        // macOS/BSD inherits non-blocking mode from the listener; restore blocking I/O
                        // so large (>1 MiB) test payloads write completely without WouldBlock truncation.
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(WAIT));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
                        let mut buf = [0u8; 8192];
                        let mut n = 0;
                        while n < buf.len() && !buf[..n].windows(4).any(|w| w == b"\r\n\r\n") {
                            match stream.read(&mut buf[n..]) {
                                Ok(0) => break,
                                Ok(read) => n += read,
                                Err(error) => {
                                    eprintln!("explorer stub could not read request: {error}");
                                    break;
                                }
                            }
                        }
                        let req = String::from_utf8_lossy(&buf[..n]);
                        let Some((headers, prefix)) = req.split_once("\r\n\r\n") else {
                            continue;
                        };
                        let first_line = headers.lines().next().unwrap_or("");
                        let mut parts = first_line.split_whitespace();
                        let method = parts.next().unwrap_or("GET");
                        let path = parts.next().unwrap_or("/");
                        let length = request_header(headers, "content-length")
                            .and_then(|value| value.parse::<usize>().ok())
                            .unwrap_or(0);
                        let mut body = prefix.as_bytes().to_vec();
                        let remaining = length.saturating_sub(body.len());
                        if (&mut stream)
                            .take(remaining as u64)
                            .read_to_end(&mut body)
                            .is_err()
                        {
                            continue;
                        }
                        let (status, extra_headers, payload) =
                            responder(method, path, headers, &String::from_utf8_lossy(&body));
                        let head = format!(
                            "HTTP/1.1 {status} OK\r\nContent-Length: {}\r\nConnection: close\r\n{extra_headers}\r\n",
                            payload.len()
                        );
                        let _ = stream.write_all(head.as_bytes());
                        let _ = stream.write_all(&payload);
                        let _ = stream.flush();
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        Ok(Self {
            base_url: format!("http://127.0.0.1:{port}"),
            port,
            stop,
            handle: Some(handle),
        })
    }
}

impl Drop for StubServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn request_header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.eq_ignore_ascii_case(name).then(|| value.trim())
    })
}

fn send_raw(
    base: &str,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> TestResult<(u16, String, Vec<u8>)> {
    let authority = base.strip_prefix("http://").ok_or("expected http://")?;
    let mut stream = std::net::TcpStream::connect(authority)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    req.push_str(&format!("{}: {}\r\n", common::BEARER.0, common::BEARER.1));
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes())?;
    stream.write_all(body)?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw)?;
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("missing header terminator")?;
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    let status: u16 = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .ok_or("missing status")?;
    Ok((status, head, raw[split + 4..].to_vec()))
}

#[test]
fn explorer_cancels_stalled_downloads_and_reports_cut_off_bodies() -> TestResult {
    let host = Host::start(
        &[
            "serve",
            "--in-memory",
            "--admin-port",
            "0",
            "--no-identity",
            "--shutdown-on-stdin-eof",
        ],
        &[],
    )?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?;
    let url = format!("http://{address}");
    let registration = json!({
        "name": "azcipher", "admin_url": url,
        "endpoints": [{"name":"vault","url":url,"port":address.port()}]
    });
    assert_eq!(
        send_raw(
            &host.admin,
            "POST",
            "/discovery/register",
            &[UI, ("content-type", "application/json")],
            registration.to_string().as_bytes()
        )?
        .0,
        200
    );
    let authority = host.admin.trim_start_matches("http://").to_owned();
    let start = || -> TestResult<(TcpStream, TcpStream)> {
        let mut browser = TcpStream::connect(&authority)?;
        browser.set_read_timeout(Some(Duration::from_secs(5)))?;
        write!(
            browser,
            "GET /ui/api/explore/azcipher/slow HTTP/1.1\r\nHost: {authority}\r\n{}: {}\r\nConnection: close\r\n\r\n",
            common::BEARER.0,
            common::BEARER.1
        )?;
        let (mut service, _) = listener.accept()?;
        service.set_read_timeout(Some(Duration::from_secs(5)))?;
        let mut buf = [0; 4096];
        assert!(service.read(&mut buf)? > 0);
        service.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100000000\r\n\r\nprefix")?;
        let mut seen = Vec::new();
        while !seen.ends_with(b"prefix") {
            let n = browser.read(&mut buf)?;
            assert_ne!(n, 0);
            seen.extend_from_slice(&buf[..n]);
        }
        assert!(seen.starts_with(b"HTTP/1.1 200"));
        assert!(
            String::from_utf8_lossy(&seen)
                .to_lowercase()
                .contains("content-length: 100000000")
        );
        Ok((browser, service))
    };
    let (mut browser, service) = start()?;
    drop(service);
    let mut tail = Vec::new();
    match browser.read_to_end(&mut tail) {
        Ok(n) => assert_eq!(n, 0),
        Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::ConnectionReset),
    }
    let (browser, mut service) = start()?;
    drop(browser);
    match service.read(&mut [0]) {
        Ok(n) => assert_eq!(n, 0),
        Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::ConnectionReset),
    }
    let (_paused_browser, _service) = start()?;
    assert!(host.stop()?.success());
    Ok(())
}

#[test]
fn explore_proxy_enforces_security_boundaries_and_serves_fleet_and_traces() -> TestResult {
    let stub = StubServer::start(|method, path, _, body| {
        static LONG: std::sync::LazyLock<String> =
            std::sync::LazyLock::new(|| format!("X-Long: {}\r\n", "x".repeat(16 * 1024)));
        match path {
        "/readyz" | "/healthz" => (200, "Content-Type: application/json\r\n", b"{\"ok\":true}".to_vec()),
        "/status" => (
            200,
            "Content-Type: application/json\r\n",
            b"{\"version\":\"0.1.1\",\"ready\":true}".to_vec(),
        ),
        "/requests?limit=200" => (
            200,
            "Content-Type: application/json\r\n",
            br#"[{"timestamp_unix_ms":2000,"method":"GET","path":"/secrets/db-pass","status":200,"duration_ms":3}]"#
                .to_vec(),
        ),
        "/redirect" => (
            302,
            "Location: http://169.254.169.254/latest/meta-data/\r\n",
            Vec::new(),
        ),
        "/huge" => (
            200,
            "Content-Type: application/octet-stream\r\n",
            vec![b'x'; 1024 * 1024 + 64],
        ),
        "/oversize-head" => (200, LONG.as_str(), Vec::new()),
        "/secrets/db-pass?api-version=7.4" => (
            200,
            "Content-Type: application/json\r\nX-Ms-Request-Id: req-42\r\n",
            br#"{"value":"SUPER-SECRET-SHOULD-NOT-LOG"}"#.to_vec(),
        ),
        "/echo" => (
            201,
            "Content-Type: application/json\r\n",
            format!("{{\"method\":\"{method}\",\"body\":\"{body}\"}}").into_bytes(),
        ),
        _ => (404, "Content-Type: text/plain\r\n", b"not found".to_vec()),
    }
    })?;

    let host = Host::start(
        &[
            "serve",
            "--in-memory",
            "--admin-port",
            "0",
            "--identity-port",
            "0",
            "--shutdown-on-stdin-eof",
        ],
        &[],
    )?;

    // 1. Unregistered service -> 404.
    let (status, _, _) = send_raw(
        &host.admin,
        "GET",
        "/ui/api/explore/unknown/status",
        &[],
        &[],
    )?;
    assert_eq!(status, 404, "unregistered service must return 404");

    // Register a loopback stub service (azcipher) and a service with a non-loopback endpoint (SSRF test).
    let reg_good = json!({
        "name": "azcipher",
        "admin_url": stub.base_url,
        "endpoints": [
            { "name": "vault", "url": stub.base_url, "port": stub.port }
        ]
    })
    .to_string();
    let (status, _, _) = send_raw(
        &host.admin,
        "POST",
        "/discovery/register",
        &[UI, ("content-type", "application/json")],
        reg_good.as_bytes(),
    )?;
    assert_eq!(status, 200);

    let reg_ssrf = json!({
        "name": "evil",
        "admin_url": stub.base_url,
        "endpoints": [
            { "name": "cloud", "url": "http://169.254.169.254:80", "port": 80 }
        ]
    })
    .to_string();
    let (status, _, _) = send_raw(
        &host.admin,
        "POST",
        "/discovery/register",
        &[UI, ("content-type", "application/json")],
        reg_ssrf.as_bytes(),
    )?;
    assert_eq!(status, 200);

    // 2. Non-loopback SSRF target -> 403.
    let (status, _, _) = send_raw(
        &host.admin,
        "GET",
        "/ui/api/explore/evil/latest/meta-data",
        &[],
        &[],
    )?;
    assert_eq!(status, 403, "non-loopback target must be refused with 403");

    // 3. Path traversal -> 400.
    let (status, _, _) = send_raw(
        &host.admin,
        "GET",
        "/ui/api/explore/azcipher/../etc/passwd",
        &[],
        &[],
    )?;
    assert_eq!(status, 400, "path traversal must return 400");

    // 4. Mutating POST without x-azuniverse-ui header -> 403.
    let (status, _, _) = send_raw(
        &host.admin,
        "POST",
        "/ui/api/explore/azcipher/echo",
        &[],
        b"hi",
    )?;
    assert_eq!(
        status, 403,
        "mutating explore request without header must return 403"
    );

    // 5. Upstream 3xx redirect -> 502 (no redirect following!).
    let (status, _, _) = send_raw(
        &host.admin,
        "GET",
        "/ui/api/explore/azcipher/redirect",
        &[],
        &[],
    )?;
    assert_eq!(status, 502, "upstream redirect must be refused with 502");

    // 6. An explorer transfer isn't an admin JSON document.
    let (status, _, large) = send_raw(
        &host.admin,
        "GET",
        "/ui/api/explore/azcipher/huge",
        &[],
        &[],
    )?;
    assert_eq!(status, 200);
    assert_eq!(large.len(), 1024 * 1024 + 64);
    let (status, _, _) = send_raw(
        &host.admin,
        "GET",
        "/ui/api/explore/azcipher/oversize-head",
        &[],
        &[],
    )?;
    assert_eq!(status, 502, "streaming must not relax the header limit");

    // 7. Valid GET with query string & __endpoint selector preserves safe headers and does NOT log secrets.
    let (status, head, body) = send_raw(
        &host.admin,
        "GET",
        "/ui/api/explore/azcipher/secrets/db-pass?__endpoint=vault&api-version=7.4",
        &[(
            "x-azuniverse-upstream-authorization",
            "Bearer SHOULD-NEVER-LOG",
        )],
        &[],
    )?;
    assert_eq!(status, 200);
    assert!(
        head.to_ascii_lowercase()
            .contains("x-ms-request-id: req-42")
    );
    assert!(
        head.to_ascii_lowercase()
            .contains("x-content-type-options: nosniff")
    );
    assert!(String::from_utf8_lossy(&body).contains("SUPER-SECRET-SHOULD-NOT-LOG"));

    // 8. Valid POST with x-azuniverse-ui header succeeds.
    let (status, _, body) = send_raw(
        &host.admin,
        "POST",
        "/ui/api/explore/azcipher/echo?__endpoint=admin",
        &[UI, ("content-type", "text/plain")],
        &large,
    )?;
    assert_eq!(status, 201);
    let echoed: Value = serde_json::from_slice(&body)?;
    assert_eq!(echoed["method"], "POST");
    assert_eq!(
        echoed["body"].as_str().map(str::as_bytes),
        Some(large.as_slice())
    );

    // 9. Verify revealed secret and Authorization bearer never appeared in host /requests or /ui/api/traces.
    let (status, _, req_body) = send_raw(&host.admin, "GET", "/requests", &[], &[])?;
    assert_eq!(status, 200);
    let req_text = String::from_utf8_lossy(&req_body);
    assert!(!req_text.contains("SUPER-SECRET-SHOULD-NOT-LOG"));
    assert!(!req_text.contains("SHOULD-NEVER-LOG"));
    assert!(!req_text.contains(common::TOKEN));

    // 10. /ui/api/fleet returns live health for azcipher and the family catalog.
    let (status, _, fleet_body) = send_raw(&host.admin, "GET", "/ui/api/fleet", &[], &[])?;
    assert_eq!(status, 200);
    let fleet: Value = serde_json::from_slice(&fleet_body)?;
    let services = fleet["services"].as_array().ok_or("missing services")?;
    let azcipher = services
        .iter()
        .find(|s| s["name"] == "azcipher")
        .ok_or("azcipher missing from fleet")?;
    assert_eq!(azcipher["state"], "healthy");
    assert_eq!(azcipher["ready"], true);
    assert_eq!(azcipher["status"]["version"], "0.1.1");
    let catalog = fleet["catalog"].as_array().ok_or("missing catalog")?;
    assert_eq!(catalog.len(), 6);
    assert!(catalog.iter().any(|item| item["service"] == "azforge"
        && item["launch_command"] == "azforge serve"
        && item["registered"] == false));

    // 11. /ui/api/traces merges and filters product request logs.
    let (status, _, traces_body) = send_raw(
        &host.admin,
        "GET",
        "/ui/api/traces?product=azcipher&status_class=2xx",
        &[],
        &[],
    )?;
    assert_eq!(status, 200);
    let traces: Value = serde_json::from_slice(&traces_body)?;
    let entries = traces["entries"].as_array().ok_or("missing entries")?;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["product"], "azcipher");
    assert_eq!(entries[0]["path"], "/secrets/db-pass");

    let exit = host.stop()?;
    assert!(exit.success());
    Ok(())
}

#[test]
fn azforge_reconnects_once_and_reads_snapshots_from_admin_not_git() -> TestResult {
    let host = Host::start(
        &[
            "serve",
            "--in-memory",
            "--admin-port",
            "0",
            "--identity-port",
            "0",
            "--shutdown-on-stdin-eof",
        ],
        &[],
    )?;
    let git = StubServer::start(|_, _, _, _| (403, "", vec![]))?;
    let start_admin = || {
        StubServer::start(|method, path, _, _| match (method, path) {
            ("GET", "/readyz") => (200, "", vec![]),
            ("GET", "/explorer/repos/docs/file?sha=abc&path=a%2Fb") => (
                200,
                "Content-Type: application/json\r\n",
                br#"{"text":"fixture"}"#.to_vec(),
            ),
            _ => (404, "", vec![]),
        })
    };
    let announce = |admin: &StubServer| -> TestResult<Value> {
        let registration = json!({
            "name": "azforge",
            "admin_url": admin.base_url,
            "endpoints": [{"name": "git", "url": git.base_url, "port": git.port}]
        });
        common::post(
            &host.admin,
            "/discovery/register",
            &registration.to_string(),
        )?
        .json()
    };
    let fleet_entry = || -> TestResult<Value> {
        let fleet = common::get(&host.admin, "/ui/api/fleet")?.json()?;
        let mut entries = fleet["services"]
            .as_array()
            .ok_or("no services")?
            .iter()
            .filter(|service| service["name"] == "azforge");
        let entry = entries.next().ok_or("azforge missing")?;
        assert!(entries.next().is_none());
        Ok(entry.clone())
    };

    let first = start_admin()?;
    assert_eq!(announce(&first)?["replaced"], false);
    assert_eq!(fleet_entry()?["state"], "healthy");
    drop(first);
    assert_eq!(fleet_entry()?["state"], "unreachable");
    let second = start_admin()?;
    assert_eq!(announce(&second)?["replaced"], true);
    assert_eq!(announce(&second)?["replaced"], true);
    let live = fleet_entry()?;
    assert_eq!(live["admin_url"], second.base_url);
    assert_eq!(live["endpoints"][0]["url"], git.base_url);
    assert_eq!(live["ready"], true);
    let file =
        "/ui/api/explore/azforge/explorer/repos/docs/file?sha=abc&path=a%2Fb&__endpoint=admin";
    assert_eq!(common::get(&host.admin, file)?.json()?["text"], "fixture");
    let gone = common::http(
        &host.admin,
        "DELETE",
        "/discovery/register/azforge",
        &[UI],
        "",
    )?;
    assert_eq!(gone.status, 204);
    assert_eq!(common::get(&host.admin, file)?.status, 404);
    assert!(host.stop()?.success());
    Ok(())
}

#[test]
fn explore_signs_azuifer_shared_key_and_fleet_discover_requires_header() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    listener.set_nonblocking(true)?;
    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = Arc::clone(&stop);

    let stub_thread = thread::spawn(move || {
        while !stop_flag.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let mut buf = [0u8; 8192];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    if n == 0 {
                        continue;
                    }
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first_line = req.lines().next().unwrap_or("");
                    let mut parts = first_line.split_whitespace();
                    let method = parts.next().unwrap_or("");
                    let path = parts.next().unwrap_or("");
                    let lower_head = req.to_ascii_lowercase();

                    if path == "/devstoreaccount1/test/oversize" {
                        // Reject from the headers without consuming any body.
                        let _ = stream.write_all(b"HTTP/1.1 413 Too Large\r\nContent-Length: 19\r\nConnection: close\r\n\r\nRequestBodyTooLarge");
                        continue;
                    }

                    let (status, extra_headers, body) = if method == "HEAD"
                        && path == "/devstoreaccount1/jobs?comp=metadata"
                    {
                        (
                            200,
                            "X-Ms-Approximate-Messages-Count: 7\r\nContent-Type: application/xml\r\n",
                            Vec::new(),
                        )
                    } else if method == "HEAD"
                        && path == "/devstoreaccount1/lake/data.json?action=getAccessControl"
                    {
                        (
                            200,
                            "x-ms-owner: $superuser\r\nx-ms-group: $superuser\r\nx-ms-permissions: rwxr-x---\r\nx-ms-acl: user::rwx,group::r-x,other::---\r\n",
                            Vec::new(),
                        )
                    } else {
                        let hdr = |target: &str| {
                            req.lines()
                                .find(|l| l.to_ascii_lowercase().starts_with(target))
                                .and_then(|l| l.split_once(':'))
                                .map(|(_, v)| v.trim().to_owned())
                                .unwrap_or_default()
                        };
                        let auth = hdr("authorization:");
                        let has_date = lower_head.contains("\nx-ms-date:");
                        let has_ver = lower_head.contains("\nx-ms-version:");
                        let payload = json!({
                            "path": path,
                            "auth": auth,
                            "has_date": has_date,
                            "has_version": has_ver,
                            "rename_source": hdr("x-ms-rename-source:"),
                            "file_source": hdr("x-ms-file-rename-source:"),
                            "replace": hdr("x-ms-file-rename-replace-if-exists:"),
                            "other": hdr("x-ms-file-rename-ignore-readonly:"),
                            "permissions": hdr("x-ms-permissions:"),
                            "acl": hdr("x-ms-acl:"),
                            "umask": hdr("x-ms-umask:"),
                            "owner": hdr("x-ms-owner:"),
                            "group": hdr("x-ms-group:"),
                        })
                        .to_string();
                        (
                            200,
                            "Content-Type: application/json\r\n",
                            payload.into_bytes(),
                        )
                    };

                    let resp = format!(
                        "HTTP/1.1 {status} OK\r\n{extra_headers}Content-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    if method != "HEAD" {
                        let _ = stream.write_all(&body);
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });

    let base_url = format!("http://127.0.0.1:{port}");
    let host = Host::start(
        &[
            "serve",
            "--in-memory",
            "--admin-port",
            "0",
            "--identity-port",
            "0",
            "--shutdown-on-stdin-eof",
        ],
        &[],
    )?;

    let reg = json!({
        "name": "azuifer",
        "admin_url": base_url,
        "endpoints": [
            { "name": "blob", "url": base_url, "port": port },
            { "name": "queue", "url": base_url, "port": port },
            { "name": "table", "url": base_url, "port": port },
            { "name": "files", "url": base_url, "port": port },
            { "name": "dfs", "url": base_url, "port": port }
        ]
    })
    .to_string();
    let (status, _, _) = send_raw(
        &host.admin,
        "POST",
        "/discovery/register",
        &[UI, ("content-type", "application/json")],
        reg.as_bytes(),
    )?;
    assert_eq!(status, 200);

    // 1. Blob request is automatically signed with SharedKey + x-ms-date + x-ms-version.
    let (status, _, body) = send_raw(
        &host.admin,
        "GET",
        "/ui/api/explore/azuifer/devstoreaccount1?comp=list&__endpoint=blob",
        &[],
        &[],
    )?;
    assert_eq!(status, 200);
    let blob_seen: Value = serde_json::from_slice(&body)?;
    assert!(
        blob_seen["auth"]
            .as_str()
            .is_some_and(|s| s.starts_with("SharedKey devstoreaccount1:")),
        "expected SharedKey signature, got {blob_seen}"
    );
    assert_eq!(blob_seen["has_date"], true);
    assert_eq!(blob_seen["has_version"], true);
    let (status, _, reason) = send_raw(
        &host.admin,
        "PUT",
        "/ui/api/explore/azuifer/devstoreaccount1/test/oversize?__endpoint=blob",
        &[UI, ("x-ms-blob-type", "BlockBlob")],
        &vec![1; 4 * 1024 * 1024],
    )?;
    assert_eq!(status, 413);
    assert_eq!(reason, b"RequestBodyTooLarge");

    let rename = |query: &str, source: &str| {
        send_raw(
            &host.admin,
            "PUT",
            &format!("/ui/api/explore/azuifer/devstoreaccount1/share/file?{query}"),
            &[
                UI,
                ("x-ms-file-rename-source", source),
                ("x-ms-file-rename-replace-if-exists", "true"),
                ("x-ms-file-rename-ignore-readonly", "true"),
            ],
            &[],
        )
    };
    let query = "comp=rename&__endpoint=files";
    let source = "/devstoreaccount1/share/.upload-test";
    let seen: Value = serde_json::from_slice(&rename(query, source)?.2)?;
    assert_eq!(seen["file_source"], format!("{base_url}{source}"));
    assert_eq!(seen["replace"], "true");
    assert_eq!(seen["other"], "");
    let unrelated: Value = serde_json::from_slice(&rename("__endpoint=files", source)?.2)?;
    assert_eq!(unrelated["file_source"], "");
    assert_eq!(unrelated["replace"], "");
    assert_eq!(rename(query, "https://example.invalid/file")?.0, 400);

    // 2. Table request is automatically signed with SharedKeyLite.
    let (status, _, body) = send_raw(
        &host.admin,
        "GET",
        "/ui/api/explore/azuifer/devstoreaccount1/Tables?__endpoint=table",
        &[],
        &[],
    )?;
    assert_eq!(status, 200);
    let table_seen: Value = serde_json::from_slice(&body)?;
    assert!(
        table_seen["auth"]
            .as_str()
            .is_some_and(|s| s.starts_with("SharedKeyLite devstoreaccount1:")),
        "expected SharedKeyLite signature, got {table_seen}"
    );

    // 3. Queue HEAD passes through x-ms-approximate-messages-count for queue visibility.
    let (status, head, _) = send_raw(
        &host.admin,
        "HEAD",
        "/ui/api/explore/azuifer/devstoreaccount1/jobs?comp=metadata&__endpoint=queue",
        &[],
        &[],
    )?;
    assert_eq!(status, 200);
    assert!(
        head.to_ascii_lowercase()
            .contains("x-ms-approximate-messages-count: 7"),
        "missing queue message count header in: {head}"
    );

    // 3b. DFS rename & POSIX ACL request headers are forwarded and signed; ACL response headers pass through.
    let (status, _, dfs_body) = send_raw(
        &host.admin,
        "PUT",
        "/ui/api/explore/azuifer/devstoreaccount1/lake/renamed.json?__endpoint=dfs",
        &[
            UI,
            ("x-ms-rename-source", "/devstoreaccount1/lake/data.json"),
            ("x-ms-permissions", "0750"),
            ("x-ms-acl", "user::rwx,group::r-x,other::---"),
            ("x-ms-umask", "0027"),
            ("x-ms-owner", "alice"),
            ("x-ms-group", "devs"),
        ],
        &[],
    )?;
    assert_eq!(status, 200);
    let dfs_seen: Value = serde_json::from_slice(&dfs_body)?;
    assert_eq!(
        dfs_seen["rename_source"],
        "/devstoreaccount1/lake/data.json"
    );
    assert_eq!(dfs_seen["permissions"], "0750");
    assert_eq!(dfs_seen["acl"], "user::rwx,group::r-x,other::---");
    assert_eq!(dfs_seen["umask"], "0027");
    assert_eq!(dfs_seen["owner"], "alice");
    assert_eq!(dfs_seen["group"], "devs");

    let (status, acl_head, _) = send_raw(
        &host.admin,
        "HEAD",
        "/ui/api/explore/azuifer/devstoreaccount1/lake/data.json?action=getAccessControl&__endpoint=dfs",
        &[],
        &[],
    )?;
    assert_eq!(status, 200);
    let acl_lower = acl_head.to_ascii_lowercase();
    assert!(acl_lower.contains("x-ms-owner: $superuser"), "{acl_head}");
    assert!(acl_lower.contains("x-ms-group: $superuser"), "{acl_head}");
    assert!(
        acl_lower.contains("x-ms-permissions: rwxr-x---"),
        "{acl_head}"
    );
    assert!(
        acl_lower.contains("x-ms-acl: user::rwx,group::r-x,other::---"),
        "{acl_head}"
    );

    // 4. POST /ui/api/fleet/discover requires x-azuniverse-ui: 1 and returns JSON with header.
    let (status, _, _) = send_raw(&host.admin, "POST", "/ui/api/fleet/discover", &[], b"{}")?;
    assert_eq!(status, 403);
    let (status, _, disc_body) = send_raw(
        &host.admin,
        "POST",
        "/ui/api/fleet/discover",
        &[UI, ("content-type", "application/json")],
        b"{}",
    )?;
    assert_eq!(status, 200);
    let disc: Value = serde_json::from_slice(&disc_body)?;
    assert!(
        disc["already_registered"]
            .as_array()
            .is_some_and(|arr| arr.iter().any(|v| v == "azuifer")),
        "expected azuifer in already_registered: {disc}"
    );

    stop.store(true, Ordering::Relaxed);
    let _ = stub_thread.join();
    let exit = host.stop()?;
    assert!(exit.success());
    Ok(())
}

fn shared_key_lite(key: &[u8], date: &str) -> String {
    use base64::Engine as _;
    let canonical = format!("{date}\n/devstoreaccount1/devstoreaccount1/Tables");
    let tag = ring::hmac::sign(
        &ring::hmac::Key::new(ring::hmac::HMAC_SHA256, key),
        canonical.as_bytes(),
    );
    format!(
        "SharedKeyLite devstoreaccount1:{}",
        base64::engine::general_purpose::STANDARD.encode(tag)
    )
}

#[test]
fn explore_signs_with_the_account_key_the_host_read_at_startup() -> TestResult {
    use base64::Engine as _;

    let stub = StubServer::start(|method, path, headers, _| {
        if (method, path) != ("GET", "/devstoreaccount1/Tables") {
            return (404, "", b"expected a table listing".to_vec());
        }
        let body = json!({
            "date": request_header(headers, "x-ms-date"),
            "auth": request_header(headers, "authorization"),
        });
        (
            200,
            "Content-Type: application/json\r\n",
            body.to_string().into_bytes(),
        )
    })?;
    let registration = json!({
        "name": "azuifer",
        "admin_url": stub.base_url,
        "endpoints": [{ "name": "table", "url": stub.base_url, "port": stub.port }]
    })
    .to_string();
    let custom = b"a-custom-account-key";
    let encoded = base64::engine::general_purpose::STANDARD.encode(custom);
    let emulator = base64::engine::general_purpose::STANDARD.decode(
        "Eby8vdM02xNOcqFlqUwJPLlmEtlCDXJ1OUzFT50uSRZ6IFsuFq2UVErCz4I6tq/K1SZFPTOtr/KBHBeksoGMGw==",
    )?;
    for (case, value, key) in [
        ("configured", Some(encoded.as_str()), custom.as_slice()),
        ("missing", None, emulator.as_slice()),
        ("blank", Some(""), emulator.as_slice()),
        ("invalid", Some("not base64!"), emulator.as_slice()),
    ] {
        let env = value.map(|value| ("AZUIFER_ACCOUNT_KEY", value));
        let host = Host::start(common::SERVE, env.as_slice())?;
        let registered = common::post(&host.admin, "/discovery/register", &registration)
            .map_err(|error| format!("{case}: register stub: {error}"))?;
        assert_eq!(registered.status, 200, "{case}: {}", registered.body);
        let reply = common::get(
            &host.admin,
            "/ui/api/explore/azuifer/devstoreaccount1/Tables?__endpoint=table",
        )
        .map_err(|error| format!("{case}: list tables: {error}"))?;
        assert_eq!(reply.status, 200, "{case}: {}", reply.body);
        let seen = reply.json()?;
        let date = seen["date"]
            .as_str()
            .ok_or_else(|| format!("{case}: no x-ms-date on table request"))?;
        let expected = shared_key_lite(key, date);
        assert_eq!(seen["auth"].as_str(), Some(expected.as_str()), "{case}");
        assert!(host.stop()?.success(), "{case}");
    }
    Ok(())
}
