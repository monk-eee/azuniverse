//! The public admin API behind the UI panels. Mutations need [`MUTATION_HEADER`].

use std::{sync::Arc, time::Duration};

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Query, Request, State},
    http::{Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse as _, Response},
    routing::{delete, get, post},
};
use azuniverse_clock::rfc3339_millis;
use azuniverse_discovery::{EnvironmentOptions, ServiceAnnouncement};
use azuniverse_faults::RuleSpec;
use azuniverse_runtime::{TestClockRoutes, discard_body, exec};
use azuniverse_trace::Filter;
use azuniverse_ui::{MUTATION_HEADER, is_loopback_host, paths};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    cli::ShellArg,
    client,
    host::{Checkpoint, ClockSnapshot, HostState, PRODUCT},
    id_map,
};

// Admin JSON is decoded in memory. Bulk data belongs on the streaming explorer.
const MAX_BODY_BYTES: usize = 64 * 1024;
const FANOUT_TIMEOUT: Duration = Duration::from_secs(2);

type Host = State<Arc<HostState>>;

/// The admin routes. `clock` checks the same access policy as the listener.
pub fn router(state: Arc<HostState>, clock: TestClockRoutes) -> Router {
    let forward = middleware::from_fn_with_state(Arc::clone(&state), forward_clock_change);
    let mut router = Router::new()
        .route(paths::REQUESTS, get(requests))
        .route(
            paths::CHECKPOINTS,
            get(list_checkpoints).post(create_checkpoint),
        )
        .route("/checkpoints/{name}/restore", post(restore_checkpoint))
        .route(paths::SERVICES, get(services))
        .route("/discovery/register", post(register))
        .route("/discovery/register/{name}", delete(deregister))
        .route("/env", post(env_export))
        .route("/id-map", get(list_id_map).delete(purge_all_id_map))
        .route("/id-map/{source}", delete(purge_id_map));
    if state.faults.is_some() {
        router = router
            .route(paths::FAULTS, get(list_faults).post(add_fault))
            .route("/faults/{id}", delete(remove_fault));
    }
    router
        .with_state(Arc::clone(&state))
        .merge(clock.into_router().layer(forward))
        .layer(middleware::from_fn(require_mutation_header))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .merge(crate::explore::router(state))
}

fn error(status: StatusCode, message: impl ToString) -> Response {
    (status, Json(json!({ "error": message.to_string() }))).into_response()
}

async fn require_mutation_header(request: Request, next: Next) -> Response {
    let safe = matches!(*request.method(), Method::GET | Method::HEAD);
    if safe || request.headers().contains_key(MUTATION_HEADER) {
        next.run(request).await
    } else {
        discard_body(request.into_body()).await;
        error(
            StatusCode::FORBIDDEN,
            format!("mutating admin requests need the {MUTATION_HEADER} header"),
        )
    }
}

/// Whether `url` is a plain `http://` admin URL on this machine.
pub fn is_loopback_admin_url(url: &str) -> bool {
    client::authority(url).is_some_and(is_loopback_host)
}

// Clock.

fn clock_json(host: &HostState) -> Value {
    host.clock
        .as_ref()
        .and_then(|clock| serde_json::from_str(&clock.state().to_json()).ok())
        .unwrap_or_default()
}

/// Forwards a change the host's own clock accepted.
async fn forward_clock_change(State(host): Host, request: Request, next: Next) -> Response {
    let change = (*request.method() == Method::POST).then(|| request.uri().clone());
    let response = next.run(request).await;
    let (Some(uri), StatusCode::OK, Some(clock)) = (change, response.status(), &host.clock) else {
        return response;
    };
    let path = if uri.path() == paths::CLOCK_SET {
        // The host's exact time, so that a product can't round it differently.
        let time = rfc3339_millis(clock.now_millis());
        format!("{}?at={time}", paths::CLOCK_SET)
    } else {
        uri.path_and_query()
            .map(ToString::to_string)
            .unwrap_or_default()
    };
    clock_changed(host, path).await
}

/// Applies the same clock call to every registered product, one at a time.
async fn clock_changed(host: Arc<HostState>, path: String) -> Response {
    let targets: Vec<(String, String, Option<String>)> = host
        .registry
        .admin_targets()
        .into_iter()
        .filter(|service| service.name != PRODUCT && is_loopback_admin_url(&service.admin_url))
        .map(|service| {
            let bearer = service.bearer();
            (service.name, service.admin_url, bearer)
        })
        .collect();
    let products = exec::spawn_blocking(move || {
        targets
            .into_iter()
            .map(|(name, admin_url, bearer)| {
                let mut headers =
                    vec![(MUTATION_HEADER, "1"), ("content-type", "application/json")];
                if let Some(bearer) = &bearer {
                    headers.push(("authorization", bearer));
                }
                match client::send_loopback(
                    &admin_url,
                    "POST",
                    &path,
                    &headers,
                    b"{}",
                    FANOUT_TIMEOUT,
                    None,
                ) {
                    Ok(reply) => json!({ "service": name, "status": reply.status }),
                    Err(problem) => json!({ "service": name, "error": problem.to_string() }),
                }
            })
            .collect::<Vec<_>>()
    })
    .await;
    let products = match products {
        Ok(products) => products,
        Err(problem) => return error(StatusCode::INTERNAL_SERVER_ERROR, problem),
    };
    Json(json!({ "clock": clock_json(&host), "products": products })).into_response()
}

// Faults.

async fn list_faults(State(host): Host) -> Response {
    match host.faults.as_ref().map(|faults| faults.snapshot()) {
        Some(Ok(saved)) => Json(json!({ "rules": saved.rules })).into_response(),
        Some(Err(problem)) => error(StatusCode::INTERNAL_SERVER_ERROR, problem),
        None => error(StatusCode::NOT_FOUND, "fault injection is off"),
    }
}

async fn add_fault(State(host): Host, Json(rule): Json<RuleSpec>) -> Response {
    let Some(faults) = &host.faults else {
        return error(StatusCode::NOT_FOUND, "fault injection is off");
    };
    if rule.reset {
        return error(
            StatusCode::BAD_REQUEST,
            "connection resets are not supported by the host listeners",
        );
    }
    match faults.add(rule) {
        Ok(id) => (StatusCode::CREATED, Json(json!({ "id": id }))).into_response(),
        Err(problem) => error(StatusCode::BAD_REQUEST, problem),
    }
}

async fn remove_fault(State(host): Host, Path(id): Path<u64>) -> Response {
    match host.faults.as_ref().map(|faults| faults.remove(id)) {
        Some(Ok(true)) => StatusCode::NO_CONTENT.into_response(),
        Some(Ok(false)) => error(StatusCode::NOT_FOUND, format!("no fault rule {id}")),
        Some(Err(problem)) => error(StatusCode::INTERNAL_SERVER_ERROR, problem),
        None => error(StatusCode::NOT_FOUND, "fault injection is off"),
    }
}

// Requests.

#[derive(Deserialize)]
struct RequestQuery {
    #[serde(default)]
    offset: usize,
    service: Option<String>,
    status: Option<u16>,
    path_prefix: Option<String>,
    limit: Option<usize>,
}

async fn requests(State(host): Host, Query(query): Query<RequestQuery>) -> Response {
    let filter = Filter {
        service: query.service.as_deref(),
        status: query.status,
        path_prefix: query.path_prefix.as_deref(),
        limit: query.offset.saturating_add(query.limit.unwrap_or(100)),
        ..Filter::default()
    };
    match host.requests.read(&filter) {
        Ok(mut report) => {
            report.requests.drain(..query.offset.min(report.returned));
            report.returned = report.requests.len();
            Json(report).into_response()
        }
        Err(problem) => error(StatusCode::INTERNAL_SERVER_ERROR, problem),
    }
}

// Checkpoints.

fn valid_checkpoint_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

#[derive(Deserialize)]
struct CheckpointPage {
    #[serde(default)]
    offset: usize,
    limit: Option<usize>,
}

async fn list_checkpoints(State(host): Host, Query(page): Query<CheckpointPage>) -> Response {
    match host.checkpoints.lock() {
        Ok(checkpoints) => {
            let names: Vec<_> = checkpoints
                .keys()
                .skip(page.offset)
                .take(page.limit.unwrap_or(32))
                .map(|name| json!({ "name": name }))
                .collect();
            Json(json!({ "checkpoints": names, "total": checkpoints.len() })).into_response()
        }
        Err(_) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "checkpoint lock poisoned",
        ),
    }
}

#[derive(Deserialize)]
struct NewCheckpoint {
    name: String,
}

async fn create_checkpoint(State(host): Host, Json(request): Json<NewCheckpoint>) -> Response {
    if !valid_checkpoint_name(&request.name) {
        return error(
            StatusCode::BAD_REQUEST,
            "checkpoint names are 1-64 letters, digits, '.', '_' or '-' and do not start with '.'",
        );
    }
    let faults = match host
        .faults
        .as_ref()
        .map(|faults| faults.snapshot())
        .transpose()
    {
        Ok(faults) => faults,
        Err(problem) => return error(StatusCode::INTERNAL_SERVER_ERROR, problem),
    };
    let checkpoint = Checkpoint {
        clock: host.clock.as_ref().map(|clock| {
            let state = clock.state();
            ClockSnapshot {
                unix_ms: state.unix_ms,
                offset_ms: state.offset_ms,
                frozen: state.frozen,
            }
        }),
        faults,
    };
    let Ok(mut checkpoints) = host.checkpoints.lock() else {
        return error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "checkpoint lock poisoned",
        );
    };
    if checkpoints.len() >= host.checkpoint_capacity && !checkpoints.contains_key(&request.name) {
        return error(
            StatusCode::CONFLICT,
            format!(
                "at most {} checkpoints are kept; raise --checkpoint-capacity to save more",
                host.checkpoint_capacity
            ),
        );
    }
    checkpoints.insert(request.name.clone(), checkpoint);
    (StatusCode::CREATED, Json(json!({ "name": request.name }))).into_response()
}

async fn restore_checkpoint(State(host): Host, Path(name): Path<String>) -> Response {
    let checkpoint = match host.checkpoints.lock() {
        Ok(checkpoints) => checkpoints.get(&name).cloned(),
        Err(_) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "checkpoint lock poisoned",
            );
        }
    };
    let Some(checkpoint) = checkpoint else {
        return error(StatusCode::NOT_FOUND, format!("no checkpoint {name}"));
    };
    if let (Some(faults), Some(saved)) = (&host.faults, checkpoint.faults)
        && let Err(problem) = faults.restore(saved)
    {
        return error(StatusCode::INTERNAL_SERVER_ERROR, problem);
    }
    if let (Some(clock), Some(saved)) = (&host.clock, checkpoint.clock) {
        if saved.frozen {
            clock.freeze();
            match azuniverse_clock::from_unix_millis(saved.unix_ms) {
                Ok(at) => clock.set(at),
                Err(problem) => return error(StatusCode::INTERNAL_SERVER_ERROR, problem),
            }
        } else {
            clock.resume();
            clock.set_offset_millis(saved.offset_ms);
        }
    }
    Json(json!({ "restored": name, "clock": clock_json(&host) })).into_response()
}

// Discovery and environment.

async fn services(State(host): Host) -> Response {
    match host.registry.snapshot() {
        Ok(snapshot) => Json(snapshot).into_response(),
        Err(problem) => error(StatusCode::INTERNAL_SERVER_ERROR, problem),
    }
}

async fn register(State(host): Host, Json(announcement): Json<ServiceAnnouncement>) -> Response {
    if announcement.name == PRODUCT {
        return error(
            StatusCode::CONFLICT,
            "the host's own entry cannot be replaced",
        );
    }
    if !is_loopback_admin_url(&announcement.admin_url) {
        return error(
            StatusCode::BAD_REQUEST,
            "admin_url must be an http:// URL on a loopback host",
        );
    }
    match host.registry.register(announcement) {
        Ok(replaced) => Json(json!({ "replaced": replaced })).into_response(),
        Err(problem) => error(StatusCode::BAD_REQUEST, problem),
    }
}

async fn deregister(State(host): Host, Path(name): Path<String>) -> Response {
    if name == PRODUCT {
        return error(
            StatusCode::CONFLICT,
            "the host's own entry cannot be removed",
        );
    }
    match host.registry.deregister(&name) {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => error(StatusCode::NOT_FOUND, format!("no service {name}")),
        Err(problem) => error(StatusCode::BAD_REQUEST, problem),
    }
}

#[derive(Deserialize)]
struct EnvRequest {
    shell: String,
}

async fn env_export(State(host): Host, Json(request): Json<EnvRequest>) -> Response {
    if !host.admin_loopback {
        return error(
            StatusCode::FORBIDDEN,
            "environment export is only served on a loopback admin address",
        );
    }
    let Some(shell) = ShellArg::parse(&request.shell) else {
        return error(
            StatusCode::BAD_REQUEST,
            "shell must be bash, powershell, cmd or dotenv",
        );
    };
    let options = EnvironmentOptions {
        identity: host.identity_env.clone(),
        ca_bundle: Some(host.ca_bundle.clone()),
    };
    match host.registry.export(shell, &options) {
        Ok(export) => (
            [
                (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            export.expose().to_owned(),
        )
            .into_response(),
        Err(problem) => error(StatusCode::CONFLICT, problem),
    }
}

// The ID map.

async fn list_id_map(State(host): Host) -> Response {
    id_map_call(host, |location| {
        id_map::list(location).map_err(id_map::Problem::Map)
    })
    .await
}

async fn purge_id_map(State(host): Host, Path(source): Path<String>) -> Response {
    id_map_call(host, move |location| {
        id_map::purge(location, id_map::Purge::One(&source))
    })
    .await
}

async fn purge_all_id_map(State(host): Host) -> Response {
    id_map_call(host, |location| id_map::purge(location, id_map::Purge::All)).await
}

/// Runs `call` on the host's data directory off the async threads. `call`
/// takes the map's file lock, which serializes it with other requests, the
/// CLI and product imports.
async fn id_map_call(
    host: Arc<HostState>,
    call: impl FnOnce(&std::path::Path) -> Result<Value, id_map::Problem> + Send + 'static,
) -> Response {
    if !host.admin_loopback {
        return error(
            StatusCode::FORBIDDEN,
            "the ID map is only served on a loopback admin address",
        );
    }
    let outcome = exec::spawn_blocking(move || call(&host.id_map_location)).await;
    match outcome {
        Ok(Ok(value)) => Json(value).into_response(),
        Ok(Err(problem @ id_map::Problem::NotFound)) => error(StatusCode::NOT_FOUND, problem),
        Ok(Err(problem)) => error(StatusCode::INTERNAL_SERVER_ERROR, problem),
        Err(_) => error(StatusCode::INTERNAL_SERVER_ERROR, "the ID map task stopped"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_loopback_http_admin_urls_receive_fanout() {
        for url in [
            "http://127.0.0.1:10005",
            "http://localhost:1",
            "http://[::1]:2/",
        ] {
            assert!(is_loopback_admin_url(url), "{url}");
        }
        for url in [
            "https://127.0.0.1:1",
            "http://10.0.0.1:1",
            "http://evil.example:1",
            "http://127.0.0.1:1/admin",
        ] {
            assert!(!is_loopback_admin_url(url), "{url}");
        }
    }

    #[test]
    fn checkpoint_names_are_plain_and_bounded() {
        for name in ["a", "before-test_1.0", &"x".repeat(64)] {
            assert!(valid_checkpoint_name(name), "{name}");
        }
        for name in ["", ".hidden", "a/b", "a b", &"x".repeat(65), "..", "é"] {
            assert!(!valid_checkpoint_name(name), "{name}");
        }
    }
}
