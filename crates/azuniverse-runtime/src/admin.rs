use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse as _, Response};
use axum::routing::get;
use azuniverse_clock::Clock;
use serde_json::{Map, Value};
use tokio::net::TcpListener;

use crate::Shutdown;
use crate::health::HealthRegistry;

const PROMETHEUS_TYPE: &str = "text/plain; version=0.0.4; charset=utf-8";

/// Product fields merged into `GET /status`. Called per request; keep it cheap.
pub type StatusFields = Arc<dyn Fn() -> Map<String, Value> + Send + Sync>;

/// Renders Prometheus text for `GET /metrics` from the process uptime. Runs
/// on a blocking thread, so it may wait for locks.
pub type MetricsRenderer = Arc<dyn Fn(Duration) -> String + Send + Sync>;

/// A shared readiness flag for `GET /readyz`. Starts not ready.
#[derive(Debug, Clone, Default)]
pub struct Readiness(Arc<AtomicBool>);

impl Readiness {
    /// A flag that reports not ready until [`Self::set_ready`] is called.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets whether the product is ready to serve traffic.
    pub fn set_ready(&self, ready: bool) {
        self.0.store(ready, Ordering::SeqCst);
    }

    /// Whether the product is ready.
    pub fn is_ready(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// Builder for the admin router: `/healthz`, `/readyz`, `/status`, optional
/// `/metrics`, and product extension routes.
pub struct Admin {
    product: String,
    version: String,
    readiness: Readiness,
    status_fields: Option<StatusFields>,
    metrics: Option<MetricsRenderer>,
    clock: Option<Arc<dyn Clock>>,
    health: Option<HealthRegistry>,
    extension: Option<Router>,
}

impl Admin {
    /// An admin surface for `product` at `version` with a fresh, not-ready
    /// [`Readiness`].
    pub fn new(product: impl Into<String>, version: impl Into<String>) -> Self {
        Self {
            product: product.into(),
            version: version.into(),
            readiness: Readiness::new(),
            status_fields: None,
            metrics: None,
            clock: None,
            health: None,
            extension: None,
        }
    }

    /// Consults component probes. `/healthz` answers 503 `unhealthy` while
    /// liveness is unhealthy; `/readyz` answers `ready` only when the
    /// [`Readiness`] flag is set **and** readiness is not unhealthy (degraded
    /// still serves); `/status` gains a `health` object. Without a registry
    /// the endpoints behave exactly as before.
    pub fn with_health(mut self, health: HealthRegistry) -> Self {
        self.health = Some(health);
        self
    }

    /// Uses a readiness flag shared with the product.
    pub fn with_readiness(mut self, readiness: Readiness) -> Self {
        self.readiness = readiness;
        self
    }

    /// The readiness flag `/readyz` reports.
    pub fn readiness(&self) -> Readiness {
        self.readiness.clone()
    }

    /// Adds product fields to `/status`. The shared fields `product`,
    /// `version`, `admin_url`, `ready`, `uptime_seconds`, `clock_unix_ms` and
    /// `health` take precedence over product fields of the same name.
    pub fn with_status_fields(mut self, fields: StatusFields) -> Self {
        self.status_fields = Some(fields);
        self
    }

    /// Serves `/metrics`. Without a renderer the route does not exist.
    pub fn with_metrics(mut self, renderer: MetricsRenderer) -> Self {
        self.metrics = Some(renderer);
        self
    }

    /// Reports this clock's time as `clock_unix_ms` in `/status`.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = Some(clock);
        self
    }

    /// Adds product admin routes, such as clock or fault controls. They serve
    /// every request the shared routes do not match, so they can neither
    /// replace nor collide with the shared routes.
    pub fn with_routes(mut self, routes: Router) -> Self {
        self.extension = Some(match self.extension.take() {
            Some(existing) => existing.merge(routes),
            None => routes,
        });
        self
    }

    /// Builds the router; `admin_url` is reported by `/status`.
    pub fn into_router(self, admin_url: impl Into<String>) -> Router {
        let state = Arc::new(AdminState {
            product: self.product,
            version: self.version,
            admin_url: admin_url.into(),
            started: Instant::now(),
            readiness: self.readiness,
            status_fields: self.status_fields,
            metrics: self.metrics,
            clock: self.clock,
            health: self.health,
        });
        let core = Router::new()
            .route("/healthz", get(healthz))
            .route("/readyz", get(readyz))
            .route("/status", get(status));
        let core = if state.metrics.is_some() {
            core.route("/metrics", get(metrics))
        } else {
            core
        };
        let core = core.with_state(state);
        match self.extension {
            Some(extension) => core.fallback_service(extension),
            None => core,
        }
    }
}

struct AdminState {
    product: String,
    version: String,
    admin_url: String,
    started: Instant,
    readiness: Readiness,
    status_fields: Option<StatusFields>,
    metrics: Option<MetricsRenderer>,
    clock: Option<Arc<dyn Clock>>,
    health: Option<HealthRegistry>,
}

impl AdminState {
    fn live(&self) -> bool {
        self.health
            .as_ref()
            .is_none_or(|health| health.liveness().status.is_serving())
    }

    fn ready(&self) -> bool {
        self.readiness.is_ready()
            && self
                .health
                .as_ref()
                .is_none_or(|health| health.readiness().status.is_serving())
    }
}

async fn healthz(State(admin): State<Arc<AdminState>>) -> Response {
    if admin.live() {
        (StatusCode::OK, "ok\n").into_response()
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, "unhealthy\n").into_response()
    }
}

/// Binds the admin listener. Pass a loopback address unless the operator
/// explicitly asked otherwise; port 0 picks an ephemeral port.
///
/// # Errors
///
/// Returns the bind error.
pub async fn bind_admin(addr: SocketAddr) -> io::Result<TcpListener> {
    TcpListener::bind(addr).await
}

/// Serves `admin` on `listener` until `shutdown` is triggered, then finishes
/// in-flight requests and returns.
///
/// # Errors
///
/// Returns the I/O error if the listener address cannot be read or serving fails.
pub async fn serve_admin(
    listener: TcpListener,
    admin: Admin,
    shutdown: Shutdown,
) -> io::Result<()> {
    let admin_url = format!("http://{}", listener.local_addr()?);
    axum::serve(listener, admin.into_router(admin_url))
        .with_graceful_shutdown(async move { shutdown.wait().await })
        .await
}

async fn readyz(State(admin): State<Arc<AdminState>>) -> Response {
    if admin.ready() {
        (StatusCode::OK, "ready\n").into_response()
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, "not ready\n").into_response()
    }
}

async fn status(State(admin): State<Arc<AdminState>>) -> Response {
    let mut body = admin
        .status_fields
        .as_ref()
        .map(|fields| fields())
        .unwrap_or_default();
    body.insert("product".into(), admin.product.clone().into());
    body.insert("version".into(), admin.version.clone().into());
    body.insert("admin_url".into(), admin.admin_url.clone().into());
    body.insert("ready".into(), admin.ready().into());
    body.insert(
        "uptime_seconds".into(),
        admin.started.elapsed().as_secs().into(),
    );
    if let Some(clock) = &admin.clock {
        body.insert("clock_unix_ms".into(), clock.now_millis().into());
    }
    if let Some(health) = &admin.health {
        body.insert("health".into(), health.readiness().to_json());
    }
    (
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        )],
        Value::Object(body).to_string(),
    )
        .into_response()
}

async fn metrics(State(admin): State<Arc<AdminState>>) -> Response {
    let uptime = admin.started.elapsed();
    let body = match admin.metrics.clone() {
        Some(render) => crate::exec::spawn_blocking(move || render(uptime))
            .await
            .unwrap_or_default(),
        None => String::new(),
    };
    (
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static(PROMETHEUS_TYPE),
        )],
        body,
    )
        .into_response()
}
