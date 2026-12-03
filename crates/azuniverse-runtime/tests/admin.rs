//! Serves the real admin listener on an ephemeral loopback port and talks to
//! it over TCP with the crate's own client.

use std::error::Error;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::routing::{get, post};
use azuniverse_clock::{Clock, TestClock, from_unix_millis};
use azuniverse_runtime::{
    Admin, AdminResponse, Readiness, Shutdown, admin_get, bind_admin, serve_admin,
};
use serde_json::{Map, Value, json};
use tokio::task::JoinHandle;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

struct Running {
    url: String,
    shutdown: Shutdown,
    server: JoinHandle<std::io::Result<()>>,
}

impl Running {
    async fn start(admin: Admin) -> Result<Self, Box<dyn Error + Send + Sync>> {
        let listener = bind_admin(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).await?;
        let url = format!("http://{}", listener.local_addr()?);
        let shutdown = Shutdown::new();
        let server = tokio::spawn(serve_admin(listener, admin, shutdown.clone()));
        Ok(Self {
            url,
            shutdown,
            server,
        })
    }

    async fn get(&self, path: &str) -> Result<AdminResponse, Box<dyn Error + Send + Sync>> {
        let (url, path) = (self.url.clone(), path.to_owned());
        Ok(tokio::task::spawn_blocking(move || admin_get(&url, &path)).await??)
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
async fn health_and_readiness_follow_the_shared_flag() -> TestResult {
    let readiness = Readiness::new();
    let server =
        Running::start(Admin::new("demo", "1.2.3").with_readiness(readiness.clone())).await?;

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
    let admin = Admin::new("demo", "1.2.3")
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
    let plain = Running::start(Admin::new("demo", "1")).await?;
    assert_eq!(plain.get("/metrics").await?.status, 404);
    plain.stop().await?;

    let renderer = Arc::new(|uptime: Duration| {
        format!(
            "# TYPE demo_up gauge\ndemo_up 1\ndemo_uptime_seconds {}\n",
            uptime.as_secs()
        )
    });
    let server = Running::start(Admin::new("demo", "1").with_metrics(renderer)).await?;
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
    let admin = Admin::new("demo", "1")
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
    let server = Running::start(Admin::new("demo", "1")).await?;
    assert_eq!(server.get("/healthz").await?.status, 200);
    let url = server.url.clone();
    server.stop().await?;
    let after = tokio::task::spawn_blocking(move || admin_get(&url, "/healthz")).await?;
    assert!(after.is_err(), "listener still answering: {after:?}");
    Ok(())
}
