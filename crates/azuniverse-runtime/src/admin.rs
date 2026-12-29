use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse as _, Response};
use axum::routing::get;
use azuniverse_clock::Clock;
use serde_json::{Map, Value};
use tokio::net::TcpListener;

use crate::health::{HealthRegistry, Readiness};
use crate::{AdminAccess, AdminAuth, PanicGuard, Shutdown};

const PROMETHEUS_TYPE: &str = "text/plain; version=0.0.4; charset=utf-8";

/// Product fields merged into `GET /status`. Called per request; keep it cheap.
pub type StatusFields = Arc<dyn Fn() -> Map<String, Value> + Send + Sync>;

/// Renders Prometheus text for `GET /metrics` from the process uptime. Runs
/// on a blocking thread, so it may wait for locks.
pub type MetricsRenderer = Arc<dyn Fn(Duration) -> String + Send + Sync>;

/// Builder for the admin router: `/healthz`, `/readyz`, `/status`, optional
/// `/metrics`, and product extension routes. Every route is behind
/// [`AdminAccess`], and every route except `/healthz` and `/readyz` needs the
/// admin token ([`AdminAuth`]).
pub struct Admin {
    product: String,
    version: String,
    auth: AdminAuth,
    readiness: Readiness,
    status_fields: Option<StatusFields>,
    metrics: Option<MetricsRenderer>,
    clock: Option<Arc<dyn Clock>>,
    health: Option<HealthRegistry>,
    extension: Option<Router>,
    access: AdminAccess,
}

impl Admin {
    /// An admin surface for `product` at `version` with a fresh, not-ready
    /// [`Readiness`], which answers only requests with the token `auth`
    /// checks, except `/healthz` and `/readyz`. Get `auth` from
    /// [`RuntimeConfig::load_admin_token`](crate::RuntimeConfig::load_admin_token).
    pub fn new(product: impl Into<String>, version: impl Into<String>, auth: AdminAuth) -> Self {
        Self {
            product: product.into(),
            version: version.into(),
            auth,
            readiness: Readiness::new(),
            status_fields: None,
            metrics: None,
            clock: None,
            health: None,
            extension: None,
            access: AdminAccess::new(),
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

    /// Adds product admin routes, such as clock or fault controls, behind the
    /// [`AdminAccess`] policy. They serve
    /// every request the shared routes do not match, so they can neither
    /// replace nor collide with the shared routes.
    pub fn with_routes(mut self, routes: Router) -> Self {
        self.extension = Some(match self.extension.take() {
            Some(existing) => existing.merge(routes),
            None => routes,
        });
        self
    }

    /// Replaces the default policy, which answers loopback names only, for
    /// example to add the names given with `--allow-admin-host`.
    pub fn with_access(mut self, access: AdminAccess) -> Self {
        self.access = access;
        self
    }

    /// Builds the router; `admin_url` is reported by `/status`. Requests the
    /// [`AdminAccess`] policy refuses get 403 before routing; then requests
    /// without the token get 401, also for paths that don't exist.
    ///
    /// Add every route with [`Self::with_routes`] first. The policy covers the
    /// routes that exist when this is called, so anything added to the returned
    /// router with `route`, `merge` or `nest` is **not** checked. Wrap the final
    /// router with both [`AdminAuth::protect`] and [`AdminAccess::protect`]
    /// if you can't avoid that.
    pub fn into_router(self, admin_url: impl Into<String>) -> Router {
        #[expect(
            clippy::disallowed_methods,
            reason = "process uptime is host monotonic time, separate from the injected service clock"
        )]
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
        let router = core.fallback_service(self.extension.unwrap_or_default());
        self.access.protect(self.auth.protect(router))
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
    #[expect(
        clippy::disallowed_methods,
        reason = "process uptime is host monotonic time, separate from the injected service clock"
    )]
    fn uptime(&self) -> Duration {
        self.started.elapsed()
    }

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

/// Serves `admin` on `listener` across `arty` workers until `shutdown` is
/// triggered, then finishes in-flight requests and returns. The access policy
/// is fitted to the address with [`AdminAccess::for_listener`].
///
/// A panic in a request stops the process. See [`serve_admin_guarded`].
///
/// # Errors
///
/// Returns the I/O error if the listener address cannot be read.
pub async fn serve_admin(
    listener: TcpListener,
    admin: Admin,
    shutdown: Shutdown,
) -> io::Result<()> {
    serve(listener, admin, shutdown, None).await
}

/// Like [`serve_admin`], but a panic in a request ends only that request, under
/// the conditions of [`serve_arty_guarded`](crate::serve_arty_guarded).
///
/// Pass a clone of the guard that the product's other listeners use, so that they
/// share one count.
///
/// # Errors
///
/// Returns the I/O error if the listener address cannot be read.
pub async fn serve_admin_guarded(
    listener: TcpListener,
    admin: Admin,
    shutdown: Shutdown,
    guard: PanicGuard,
) -> io::Result<()> {
    serve(listener, admin, shutdown, Some(guard)).await
}

async fn serve(
    listener: TcpListener,
    mut admin: Admin,
    shutdown: Shutdown,
    guard: Option<PanicGuard>,
) -> io::Result<()> {
    let address = listener.local_addr()?;
    admin.access = admin.access.for_listener(address);
    let router = admin.into_router(format!("http://{address}"));
    match guard {
        Some(guard) => crate::serve_arty_guarded(listener, router, shutdown, guard).await,
        None => crate::serve_arty(listener, router, shutdown).await,
    }
    Ok(())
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
    body.insert("uptime_seconds".into(), admin.uptime().as_secs().into());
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
    let uptime = admin.uptime();
    let body = match admin.metrics.clone() {
        Some(render) => {
            match crate::exec::spawn_blocking(move || render(uptime)).await {
                Ok(body) => body,
                // It panicked, which is already reported.
                Err(_) => {
                    return (StatusCode::INTERNAL_SERVER_ERROR, "internal error\n").into_response();
                }
            }
        }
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
