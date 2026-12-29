//! Serves the real admin listener on an ephemeral loopback port and talks to
//! it over TCP with the crate's own client.

use std::error::Error;
use std::io::{Read as _, Write as _};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::routing::{get, post};
use azuniverse_clock::{Clock, TestClock, from_unix_millis};
use azuniverse_runtime::{
    Admin, AdminAccess, AdminAuth, AdminClient, AdminResponse, AdminToken, ComponentReport,
    HealthProbe, HealthRegistry, InvalidAdminToken, Readiness, Shutdown, TestClockRoutes,
    TestClockSetting, admin_get, bind_admin, serve_admin,
};
use serde_json::{Map, Value, json};
use std::sync::Mutex;
use tokio::task::JoinHandle;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

const TOKEN: &str = "azadm_0123456789abcdef0123456789abcdef0123456789abcdef0123456789";
const BEARER: (&str, &str) = (
    "Authorization",
    "Bearer azadm_0123456789abcdef0123456789abcdef0123456789abcdef0123456789",
);

fn token() -> Result<AdminToken, InvalidAdminToken> {
    AdminToken::parse(TOKEN)
}

fn auth() -> Result<AdminAuth, InvalidAdminToken> {
    Ok(AdminAuth::new("demo", token()?))
}

fn admin(version: &str) -> Result<Admin, InvalidAdminToken> {
    Ok(Admin::new("demo", version, auth()?))
}

struct Running {
    url: String,
    shutdown: Shutdown,
    server: JoinHandle<std::io::Result<()>>,
}

impl Running {
    async fn start(admin: Admin) -> Result<Self, Box<dyn Error + Send + Sync>> {
        Self::start_on(Ipv4Addr::LOCALHOST, admin).await
    }

    async fn start_on(ip: Ipv4Addr, admin: Admin) -> Result<Self, Box<dyn Error + Send + Sync>> {
        let listener = bind_admin(SocketAddr::from((ip, 0))).await?;
        let url = format!("http://127.0.0.1:{}", listener.local_addr()?.port());
        let shutdown = Shutdown::new();
        let server = tokio::spawn(serve_admin(listener, admin, shutdown.clone()));
        Ok(Self {
            url,
            shutdown,
            server,
        })
    }

    /// Sends `GET path` with the token.
    async fn get(&self, path: &str) -> Result<AdminResponse, Box<dyn Error + Send + Sync>> {
        let (client, path) = (
            AdminClient::new(self.url.clone(), Some(token()?)),
            path.to_owned(),
        );
        Ok(tokio::task::spawn_blocking(move || client.get(&path)).await??)
    }

    /// Sends `GET path` without a token.
    async fn get_open(&self, path: &str) -> Result<AdminResponse, Box<dyn Error + Send + Sync>> {
        let (url, path) = (self.url.clone(), path.to_owned());
        Ok(tokio::task::spawn_blocking(move || admin_get(&url, &path)).await??)
    }

    /// Sends these headers and the token.
    async fn raw(
        &self,
        request_line: &str,
        headers: &[(&str, &str)],
    ) -> Result<(u16, String), Box<dyn Error + Send + Sync>> {
        let mut with_token = headers.to_vec();
        with_token.push(BEARER);
        self.raw_exact(request_line, &with_token).await
    }

    /// Sends exactly these headers, so a test controls `Host`, `Origin` and
    /// `Authorization`.
    async fn raw_exact(
        &self,
        request_line: &str,
        headers: &[(&str, &str)],
    ) -> Result<(u16, String), Box<dyn Error + Send + Sync>> {
        let address = self.url.trim_start_matches("http://").to_owned();
        let mut request = format!("{request_line}\r\nConnection: close\r\n");
        for (name, value) in headers {
            request.push_str(&format!("{name}: {value}\r\n"));
        }
        request.push_str("\r\n");
        tokio::task::spawn_blocking(move || {
            let mut stream = TcpStream::connect(address)?;
            stream.set_read_timeout(Some(Duration::from_secs(10)))?;
            stream.write_all(request.as_bytes())?;
            let mut reply = String::new();
            stream.read_to_string(&mut reply)?;
            let status = reply.get(9..12).ok_or("short reply")?.parse()?;
            Ok((status, reply))
        })
        .await?
    }

    async fn stop(self) -> TestResult {
        self.shutdown.trigger();
        tokio::time::timeout(Duration::from_secs(10), self.server).await???;
        Ok(())
    }
}

fn status_json(response: &AdminResponse) -> Result<Map<String, Value>, serde_json::Error> {
    serde_json::from_str(&response.body)
}

#[tokio::test]
async fn the_ready_made_clock_routes_answer_on_the_admin_listener() -> TestResult {
    let clock = TestClock::frozen(from_unix_millis(1_000)?);
    let routes = TestClockRoutes::new(
        TestClockSetting::Running,
        Some(clock.clone()),
        AdminAccess::new(),
        auth()?,
    );
    let server = Running::start(admin("1.2.3")?.with_routes(routes.into_router())).await?;
    let host = server.url.trim_start_matches("http://").to_owned();
    let own = [("Host", host.as_str()), ("Content-Length", "0")];

    let line = "POST /clock/advance?by=PT1S HTTP/1.1";
    let (status, reply) = server.raw_exact(line, &own).await?;
    assert_eq!(status, 401, "{reply}");
    assert_eq!(clock.now_millis(), 1_000, "a request without the token ran");
    let (status, reply) = server.raw(line, &own).await?;
    assert_eq!(status, 200, "{reply}");
    assert!(reply.contains(r#""unix_ms":2000"#), "{reply}");

    let foreign = [own[0], own[1], ("Origin", "http://evil.example")];
    assert_eq!(server.raw(line, &foreign).await?.0, 403);
    let (status, reply) = server.raw("GET /clock/resume HTTP/1.1", &own).await?;
    assert_eq!(status, 405);
    assert!(reply.to_lowercase().contains("allow: post"), "{reply}");
    assert_eq!((clock.now_millis(), clock.is_frozen()), (2_000, true));
    assert_eq!(server.get("/clock/none").await?.status, 404);

    server.stop().await
}

#[tokio::test]
async fn health_and_readiness_follow_the_shared_flag() -> TestResult {
    let readiness = Readiness::new();
    let server = Running::start(admin("1.2.3")?.with_readiness(readiness.clone())).await?;

    let health = server.get("/healthz").await?;
    assert_eq!((health.status, health.body.as_str()), (200, "ok\n"));

    let not_ready = server.get("/readyz").await?;
    assert_eq!(
        (not_ready.status, not_ready.body.as_str()),
        (503, "not ready\n")
    );
    readiness.set_ready(true);
    let ready = server.get("/readyz").await?;
    assert_eq!((ready.status, ready.body.as_str()), (200, "ready\n"));
    readiness.set_ready(false);
    assert_eq!(server.get("/readyz").await?.status, 503);

    server.stop().await
}

#[tokio::test]
async fn status_reports_shared_and_product_fields() -> TestResult {
    let clock = TestClock::frozen(from_unix_millis(1_700_000_000_000)?);
    let fields = Arc::new(|| {
        let mut fields = Map::new();
        fields.insert("storage".into(), json!("in-memory"));
        fields.insert("version".into(), json!("shadowed"));
        fields
    });
    let admin = admin("1.2.3")?
        .with_status_fields(fields)
        .with_clock(Arc::new(clock.clone()) as Arc<dyn Clock>);
    admin.readiness().set_ready(true);
    let server = Running::start(admin).await?;

    let response = server.get("/status").await?;
    assert_eq!(response.status, 200);
    let status = status_json(&response)?;
    assert_eq!(status.get("product"), Some(&json!("demo")));
    assert_eq!(
        status.get("version"),
        Some(&json!("1.2.3")),
        "shared fields win"
    );
    assert_eq!(status.get("admin_url"), Some(&json!(server.url)));
    assert_eq!(status.get("ready"), Some(&json!(true)));
    assert!(status.get("uptime_seconds").is_some_and(Value::is_u64));
    assert_eq!(status.get("storage"), Some(&json!("in-memory")));
    assert_eq!(
        status.get("clock_unix_ms"),
        Some(&json!(1_700_000_000_000_i64))
    );

    clock.advance(Duration::from_millis(1));
    let status = status_json(&server.get("/status").await?)?;
    assert_eq!(
        status.get("clock_unix_ms"),
        Some(&json!(1_700_000_000_001_i64))
    );

    server.stop().await
}

#[tokio::test]
async fn metrics_exist_only_when_a_renderer_is_registered() -> TestResult {
    let plain = Running::start(admin("1")?).await?;
    assert_eq!(plain.get("/metrics").await?.status, 404);
    plain.stop().await?;

    let renderer = Arc::new(|uptime: Duration| {
        format!(
            "# TYPE demo_up gauge\ndemo_up 1\ndemo_uptime_seconds {}\n",
            uptime.as_secs()
        )
    });
    let server = Running::start(admin("1")?.with_metrics(renderer)).await?;
    let metrics = server.get("/metrics").await?;
    assert_eq!(metrics.status, 200);
    assert!(
        metrics
            .body
            .starts_with("# TYPE demo_up gauge\ndemo_up 1\n"),
        "{}",
        metrics.body
    );
    server.stop().await
}

#[tokio::test]
async fn product_routes_extend_but_cannot_replace_shared_routes() -> TestResult {
    let clock_routes = Router::new()
        .route("/clock", get(|| async { "clock\n" }))
        .route("/healthz", get(|| async { "shadow\n" }));
    let fault_routes = Router::new().route("/faults", post(|| async { "armed\n" }));
    let admin = admin("1")?
        .with_routes(clock_routes)
        .with_routes(fault_routes);
    let server = Running::start(admin).await?;

    let clock = server.get("/clock").await?;
    assert_eq!((clock.status, clock.body.as_str()), (200, "clock\n"));
    assert_eq!(server.get("/healthz").await?.body, "ok\n");
    assert_eq!(server.get("/faults").await?.status, 405);
    assert_eq!(server.get("/missing").await?.status, 404);
    server.stop().await
}

#[tokio::test]
async fn shutdown_stops_serving_and_returns_cleanly() -> TestResult {
    let server = Running::start(admin("1")?).await?;
    assert_eq!(server.get("/healthz").await?.status, 200);
    let url = server.url.clone();
    server.stop().await?;
    let after = tokio::task::spawn_blocking(move || admin_get(&url, "/healthz")).await?;
    assert!(after.is_err(), "listener still answering: {after:?}");
    Ok(())
}

/// A probe whose report the test changes between requests.
struct Switch(Mutex<ComponentReport>);

impl HealthProbe for Switch {
    fn check(&self) -> ComponentReport {
        self.0
            .lock()
            .map(|report| report.clone())
            .unwrap_or_else(|poisoned| poisoned.into_inner().clone())
    }
}

#[tokio::test]
async fn component_health_gates_liveness_and_readiness_and_appears_in_status() -> TestResult {
    let registry = HealthRegistry::new();
    registry.register_bound("admin");
    let probe = Arc::new(Switch(Mutex::new(ComponentReport::healthy("store"))));
    registry.register(probe.clone());
    let set = |report: ComponentReport| {
        if let Ok(mut current) = probe.0.lock() {
            *current = report;
        }
    };
    let admin = admin("1")?.with_health(registry);
    let readiness = admin.readiness();
    let server = Running::start(admin).await?;

    assert_eq!(server.get("/healthz").await?.status, 200);
    assert_eq!(
        server.get("/readyz").await?.status,
        503,
        "the flag still gates readiness"
    );
    readiness.set_ready(true);
    assert_eq!(server.get("/readyz").await?.body, "ready\n");

    set(ComponentReport::degraded("store", "slow disk"));
    assert_eq!(
        server.get("/healthz").await?.status,
        200,
        "degraded still serves"
    );
    assert_eq!(server.get("/readyz").await?.status, 200);
    let status = status_json(&server.get("/status").await?)?;
    assert_eq!(status.get("ready"), Some(&json!(true)));
    assert_eq!(
        status.get("health"),
        Some(&json!({ "status": "degraded", "components": [
            { "name": "admin", "status": "healthy", "detail": null },
            { "name": "store", "status": "degraded", "detail": "slow disk" },
        ] }))
    );

    set(ComponentReport::unhealthy("store", "database locked"));
    let live = server.get("/healthz").await?;
    assert_eq!((live.status, live.body.as_str()), (503, "unhealthy\n"));
    let ready = server.get("/readyz").await?;
    assert_eq!((ready.status, ready.body.as_str()), (503, "not ready\n"));
    let status = status_json(&server.get("/status").await?)?;
    assert_eq!(status.get("ready"), Some(&json!(false)));

    set(ComponentReport::healthy("store"));
    assert_eq!(
        server.get("/readyz").await?.status,
        200,
        "recovers without restart"
    );
    server.stop().await
}

#[tokio::test]
async fn admin_without_a_registry_reports_no_health_object() -> TestResult {
    let server = Running::start(admin("1")?).await?;
    let status = status_json(&server.get("/status").await?)?;
    assert!(!status.contains_key("health"));
    server.stop().await
}

/// POSTs that `Running`'s listener refuses, and part of each reason.
fn refused_posts(address: &str) -> [(String, &'static str); 2] {
    [
        ("Host: other.example\r\n".to_owned(), "--allow-admin-host"),
        (
            format!("Host: {address}\r\nOrigin: https://other.example\r\n"),
            "forbidden",
        ),
    ]
}

/// Sends only the head of a POST that announces `size` body bytes.
fn send_head(address: &str, headers: &str, size: usize) -> std::io::Result<TcpStream> {
    let mut stream = TcpStream::connect(address)?;
    stream.set_read_timeout(Some(Duration::from_secs(20)))?;
    let head = format!("POST /status HTTP/1.1\r\n{headers}Content-Length: {size}\r\n\r\n");
    stream.write_all(head.as_bytes())?;
    Ok(stream)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_post_gets_its_reason_when_the_body_comes_later() -> TestResult {
    let server = Running::start(admin("1")?).await?;
    let address = server.url.trim_start_matches("http://").to_owned();
    tokio::task::spawn_blocking(move || -> TestResult {
        for (headers, reason) in refused_posts(&address) {
            for size in [4, 1_000_000] {
                let mut stream = send_head(&address, &headers, size)?;
                // Long enough for a server that answers early to close the connection.
                std::thread::sleep(Duration::from_millis(200));
                stream.write_all(&vec![b'x'; size])?;
                let next = format!(
                    "GET /healthz HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n"
                );
                stream.write_all(next.as_bytes())?;
                let mut replies = String::new();
                stream.read_to_string(&mut replies)?;
                assert!(replies.starts_with("HTTP/1.1 403"), "{size}: {replies}");
                assert!(replies.contains(reason), "{size}: {replies}");
                assert!(replies.contains("HTTP/1.1 200"), "{size}: {replies}");
            }
        }
        Ok(())
    })
    .await??;
    server.stop().await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_post_without_its_body_is_answered_and_does_not_block_shutdown() -> TestResult {
    let server = Running::start(admin("1")?).await?;
    let address = server.url.trim_start_matches("http://").to_owned();
    let refused = refused_posts(&address);
    let mut waiting = Vec::new();
    for (headers, reason) in &refused {
        waiting.push((send_head(&address, headers, 4)?, *reason));
    }
    tokio::task::spawn_blocking(move || -> TestResult {
        for (mut stream, reason) in waiting {
            let mut reply = String::new();
            stream.read_to_string(&mut reply)?;
            assert!(reply.starts_with("HTTP/1.1 403"), "{reply}");
            assert!(reply.contains(reason), "{reply}");
        }
        Ok(())
    })
    .await??;
    let _still_silent = send_head(&address, &refused[0].0, 4)?;
    tokio::time::timeout(Duration::from_secs(20), server.stop()).await?
}

#[test]
fn admin_requests_run_on_arty_worker_threads_not_tokio() -> TestResult {
    let options = azuniverse_runtime::BootOptions::new("admin-arty");
    let threads = azuniverse_runtime::boot::block_on_with(&options, |_| async {
        let listener = bind_admin(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
            .await
            .ok()?;
        let url = format!("http://{}", listener.local_addr().ok()?);
        let shutdown = Shutdown::new();
        let routes = Router::new().route(
            "/thread",
            get(|| async { std::thread::current().name().unwrap_or_default().to_owned() }),
        );
        let admin = admin("1").ok()?.with_routes(routes);
        let server =
            azuniverse_runtime::exec::spawn(serve_admin(listener, admin, shutdown.clone()));

        let mut names = Vec::new();
        for _ in 0..4 {
            let target = AdminClient::new(url.clone(), token().ok());
            let reply = azuniverse_runtime::exec::spawn_blocking(move || target.get("/thread"))
                .await
                .ok()?
                .ok()?;
            if reply.status != 200 {
                return None;
            }
            names.push(reply.body);
        }

        let health_url = url.clone();
        let health =
            azuniverse_runtime::exec::spawn_blocking(move || admin_get(&health_url, "/healthz"))
                .await
                .ok()?
                .ok()?;
        if (health.status, health.body.as_str()) != (200, "ok\n") {
            return None;
        }

        shutdown.trigger();
        server.await.ok()?.ok()?;
        Some(names)
    })
    .map_err(|error| error.to_string())?
    .ok_or("admin arty test failed")?;

    assert_eq!(threads.len(), 4);
    for name in &threads {
        assert!(
            name.starts_with("admin-arty-async-"),
            "expected arty worker thread, got {name}"
        );
        assert!(
            !name.contains("tokio") && !name.contains("reactor"),
            "request ran on non-arty thread: {name}"
        );
    }
    Ok(())
}

/// Counts the requests that reach a product route.
fn counting_admin() -> Result<(Admin, Arc<AtomicUsize>), InvalidAdminToken> {
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&calls);
    let routes = Router::new().route(
        "/change",
        post(move || {
            let seen = Arc::clone(&seen);
            async move {
                seen.fetch_add(1, Ordering::SeqCst);
                "changed\n"
            }
        }),
    );
    Ok((admin("1")?.with_routes(routes), calls))
}

#[tokio::test]
async fn other_hosts_and_origins_are_refused_on_every_route_before_it_runs() -> TestResult {
    let (admin, calls) = counting_admin()?;
    let server = Running::start(admin).await?;
    let own = server.url.trim_start_matches("http://").to_owned();
    let port = own.rsplit_once(':').ok_or("no port")?.1;
    let foreign = format!("other.example:{port}");
    let foreign_origin = format!("http://{foreign}");
    let refused = [
        vec![("Host", foreign.as_str())],
        vec![
            ("Host", foreign.as_str()),
            ("Origin", foreign_origin.as_str()),
        ],
        vec![("Host", own.as_str()), ("Origin", "https://other.example")],
        vec![("Host", own.as_str()), ("Origin", "null")],
    ];
    for line in [
        "GET /status HTTP/1.1",
        "GET /missing HTTP/1.1",
        "POST /change HTTP/1.1",
    ] {
        for headers in &refused {
            let (status, reply) = server.raw(line, headers).await?;
            assert_eq!(status, 403, "{line} {headers:?}");
            assert!(reply.contains("127.0.0.1"), "{reply}");
            let body = reply.split("\r\n\r\n").nth(1).ok_or("no body")?;
            let body: Value = serde_json::from_str(body)?;
            assert_eq!(body.get("error"), Some(&json!("forbidden")));
        }
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0, "a refused request ran");

    let origin = format!("http://{own}");
    for headers in [
        vec![("Host", own.as_str())],
        vec![("Host", own.as_str()), ("Origin", origin.as_str())],
    ] {
        let (status, _) = server.raw("POST /change HTTP/1.1", &headers).await?;
        assert_eq!(status, 200, "{headers:?}");
    }
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    server.stop().await
}

#[tokio::test]
async fn a_refusal_does_not_wait_for_the_request_body() -> TestResult {
    let (admin, calls) = counting_admin()?;
    let server = Running::start(admin).await?;
    let headers = [("Host", "other.example"), ("Content-Length", "1000")];
    let (status, _) = server.raw("POST /change HTTP/1.1", &headers).await?;
    assert_eq!(status, 403);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    server.stop().await
}

#[tokio::test]
async fn container_probes_may_use_any_host_name() -> TestResult {
    let admin = admin("1")?;
    admin.readiness().set_ready(true);
    let server = Running::start(admin).await?;
    for path in ["/healthz", "/readyz"] {
        let line = format!("GET {path} HTTP/1.1");
        let (status, _) = server.raw_exact(&line, &[("Host", "demo:10051")]).await?;
        assert_eq!(status, 200, "{path}");
        let page = [("Host", "demo:10051"), ("Origin", "https://other.example")];
        assert_eq!(server.raw_exact(&line, &page).await?.0, 403, "{path}");
    }
    server.stop().await
}

#[tokio::test]
async fn containers_reach_a_non_loopback_listener_by_service_name() -> TestResult {
    let (admin, calls) = counting_admin()?;
    let server = Running::start_on(Ipv4Addr::UNSPECIFIED, admin).await?;
    let line = "POST /change HTTP/1.1";
    let peer = [("Host", "demo:10051")];
    assert_eq!(server.raw(line, &peer).await?.0, 200);
    for headers in [
        vec![("Host", "other.example:10051")],
        vec![("Host", "demo:10051"), ("Origin", "https://other.example")],
    ] {
        assert_eq!(server.raw(line, &headers).await?.0, 403, "{headers:?}");
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    server.stop().await
}

/// The reply's status, `WWW-Authenticate` value and JSON body.
fn refusal(reply: &str) -> Result<(String, Value), Box<dyn Error + Send + Sync>> {
    let (head, body) = reply.split_once("\r\n\r\n").ok_or("no body")?;
    let challenge = head
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("www-authenticate")
                .then(|| value.trim().to_owned())
        })
        .ok_or("no WWW-Authenticate")?;
    Ok((challenge, serde_json::from_str(body)?))
}

#[tokio::test]
async fn every_route_but_the_probes_needs_the_admin_token() -> TestResult {
    let (admin, calls) = counting_admin()?;
    let admin = admin.with_metrics(Arc::new(|_| "demo_up 1\n".to_owned()));
    admin.readiness().set_ready(true);
    let server = Running::start(admin).await?;
    let host = server.url.trim_start_matches("http://").to_owned();
    let own = ("Host", host.as_str());
    let length = ("Content-Length", "0");
    let lines = [
        "GET /status HTTP/1.1",
        "GET /metrics HTTP/1.1",
        "GET /missing HTTP/1.1",
        "POST /change HTTP/1.1",
        "GET /healthz/ HTTP/1.1",
    ];
    let wrong = "Bearer azadm_ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff";
    for line in lines {
        let (status, reply) = server.raw_exact(line, &[own, length]).await?;
        assert_eq!(status, 401, "{line}: {reply}");
        let (challenge, body) = refusal(&reply)?;
        assert_eq!(challenge, r#"Bearer realm="demo admin""#, "{line}");
        assert_eq!(body.get("error"), Some(&json!("unauthorized")));
        let description = body
            .get("error_description")
            .and_then(Value::as_str)
            .ok_or("no description")?;
        assert!(description.contains("DEMO_ADMIN_TOKEN"), "{description}");
        assert!(description.contains("--admin-token-file"), "{description}");

        for presented in [
            wrong,
            "Bearer azadm_0123456789abcdef0123456789abcdef0123456789abcdef012345678",
            "Bearer azadm_0123456789abcdef0123456789abcdef0123456789abcdef01234567890",
        ] {
            let headers = [own, length, ("Authorization", presented)];
            let (status, reply) = server.raw_exact(line, &headers).await?;
            assert_eq!(status, 401, "{line} {presented}: {reply}");
            let (challenge, _) = refusal(&reply)?;
            assert_eq!(
                challenge,
                r#"Bearer realm="demo admin", error="invalid_token""#
            );
        }
        for presented in [TOKEN.to_owned(), format!("Basic {TOKEN}"), String::new()] {
            let headers = [own, length, ("Authorization", presented.as_str())];
            let (status, reply) = server.raw_exact(line, &headers).await?;
            assert_eq!(status, 401, "{line} {presented}: {reply}");
            assert!(!reply.contains(TOKEN), "the refusal repeats the token");
        }
        let twice = [own, length, BEARER, BEARER];
        assert_eq!(server.raw_exact(line, &twice).await?.0, 401, "{line}");
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0, "a refused request ran");

    let expected = [200, 200, 404, 200, 404];
    for (line, status) in lines.into_iter().zip(expected) {
        assert_eq!(server.raw(line, &[own, length]).await?.0, status, "{line}");
    }
    for scheme in ["bearer", "BEARER"] {
        let value = format!("{scheme}  {TOKEN} ");
        let headers = [own, length, ("Authorization", value.as_str())];
        assert_eq!(
            server.raw_exact(lines[3], &headers).await?.0,
            200,
            "{scheme}"
        );
    }
    assert_eq!(calls.load(Ordering::SeqCst), 3);

    for path in ["/healthz", "/readyz"] {
        assert_eq!(server.get_open(path).await?.status, 200, "{path}");
        let line = format!("GET {path} HTTP/1.1");
        let headers = [own, ("Authorization", wrong)];
        assert_eq!(server.raw_exact(&line, &headers).await?.0, 200, "{path}");
    }
    server.stop().await
}

#[tokio::test]
async fn a_refused_host_gets_403_before_the_token_is_checked() -> TestResult {
    let (admin, calls) = counting_admin()?;
    let server = Running::start(admin).await?;
    let foreign = [("Host", "other.example"), ("Content-Length", "0")];
    let (status, reply) = server.raw_exact("POST /change HTTP/1.1", &foreign).await?;
    assert_eq!(status, 403, "{reply}");
    assert!(
        !reply.to_lowercase().contains("www-authenticate"),
        "{reply}"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    server.stop().await
}

#[tokio::test]
#[expect(
    clippy::disallowed_methods,
    reason = "bounds a real socket wait, so the deadline is host time"
)]
async fn a_refused_request_does_not_wait_for_its_body() -> TestResult {
    let (admin, calls) = counting_admin()?;
    let server = Running::start(admin).await?;
    let host = server.url.trim_start_matches("http://").to_owned();
    let headers = [("Host", host.as_str()), ("Content-Length", "1000")];
    let started = std::time::Instant::now();
    let (status, _) = server.raw_exact("POST /change HTTP/1.1", &headers).await?;
    assert_eq!(status, 401);
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    server.stop().await
}
