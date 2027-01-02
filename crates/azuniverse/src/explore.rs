//! Loopback-only protocol explorer proxy, unified fleet health, and merged trace stream
//! backing the modern Azuniverse UI (ADR-0012 Track T1).

mod challenge;
mod stream;

use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use axum::{
    Json, Router,
    body::{Body, HttpBody as _},
    extract::{Path, Query, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header},
    middleware::{self, Next},
    response::{IntoResponse as _, Response},
    routing::{any, get, post},
};
use azuniverse_clock::rfc3339_millis;
use azuniverse_discovery::{EndpointEntry, ServiceAnnouncement, ServiceSnapshot};
use azuniverse_runtime::{ConnectionDrain, discard_body, exec};
use azuniverse_trace::Filter;
use azuniverse_ui::{MUTATION_HEADER, is_loopback_host, paths};
use futures_util::StreamExt as _;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::{
    client::{self, ClientError},
    host::{HostState, PRODUCT},
    storage_auth,
};

// Stopped emulators must not stall the fleet dashboard.
const PROBE_TIMEOUT: Duration = Duration::from_millis(750);
const DEFAULT_TRACE_LIMIT: usize = 200;

/// Known az* family catalog so stopped products render with launch hints in the Fleet view.
struct CatalogSpec {
    service: &'static str,
    title: &'static str,
    role: &'static str,
    launch_command: &'static str,
    default_ports: &'static str,
}

const FAMILY_CATALOG: &[CatalogSpec] = &[
    CatalogSpec {
        service: "azuifer",
        title: "Storage",
        role: "Blob, Queue, Table, DFS & Files Storage",
        launch_command: "azuifer serve",
        default_ports: "10000-10004 / admin 10005",
    },
    CatalogSpec {
        service: "azcipher",
        title: "Key Vault",
        role: "Secrets, Keys & Certificates",
        launch_command: "azcipher serve",
        default_ports: "10020 / admin 10021",
    },
    CatalogSpec {
        service: "azbus",
        title: "Service Bus",
        role: "Queues, Topics, Subscriptions & DLQ",
        launch_command: "azbus serve",
        default_ports: "10040 / admin 10042",
    },
    CatalogSpec {
        service: "azguard",
        title: "Entra ID",
        role: "OIDC/RS256 Tokens, Personas & CAE",
        launch_command: "azguard serve",
        default_ports: "10050 / admin 10051",
    },
    CatalogSpec {
        service: "azcrate",
        title: "Container Registry",
        role: "OCI v2 Repositories, Tags & Manifests",
        launch_command: "azcrate serve",
        default_ports: "10060 / admin 10061",
    },
    CatalogSpec {
        service: "azforge",
        title: "Git repositories",
        role: "Local GitHub and Azure Repos",
        launch_command: "azforge serve",
        default_ports: "10070 / admin 10071",
    },
];

type Host = State<Arc<HostState>>;

pub fn router(state: Arc<HostState>) -> Router {
    let explore_prefix = paths::EXPLORE_PREFIX;
    let explore_root_route = format!("{explore_prefix}/{{service}}");
    let explore_path_route = format!("{explore_prefix}/{{service}}/{{*path}}");

    Router::new()
        .route(paths::FLEET, get(fleet))
        .route(paths::FLEET_DISCOVER, post(discover_local_fleet))
        .route(paths::TRACES, get(traces))
        .route(&explore_root_route, any(explore_root))
        .route(&explore_path_route, any(explore_path))
        .layer(middleware::from_fn(require_explore_mutation_header))
        .with_state(state)
}

fn json_error(status: StatusCode, message: impl ToString) -> Response {
    let mut response = (status, Json(json!({ "error": message.to_string() }))).into_response();
    attach_proxy_security_headers(response.headers_mut());
    response
}

fn attach_proxy_security_headers(headers: &mut HeaderMap) {
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
}

async fn require_explore_mutation_header(request: Request, next: Next) -> Response {
    let safe = matches!(*request.method(), Method::GET | Method::HEAD);
    if safe || request.headers().contains_key(MUTATION_HEADER) {
        if !request.uri().path().starts_with(paths::EXPLORE_PREFIX) {
            return next.run(request).await;
        }
        let guard = request
            .extensions()
            .get::<ConnectionDrain>()
            .map(ConnectionDrain::interruptible);
        next.run(request).await.map(|body| {
            Body::from_stream(body.into_data_stream().map(move |chunk| {
                let _keep_alive = &guard;
                chunk
            }))
        })
    } else {
        discard_body(request.into_body()).await;
        json_error(
            StatusCode::FORBIDDEN,
            format!("mutating explorer requests need the {MUTATION_HEADER} header"),
        )
    }
}

async fn explore_root(
    State(host): Host,
    Path(service): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Body,
) -> Response {
    forward_explore(host, service, String::new(), method, uri, headers, body).await
}

async fn explore_path(
    State(host): Host,
    Path((service, path)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Body,
) -> Response {
    forward_explore(host, service, path, method, uri, headers, body).await
}

async fn forward_explore(
    host: Arc<HostState>,
    service_name: String,
    raw_path: String,
    method: Method,
    uri: Uri,
    incoming_headers: HeaderMap,
    body: Body,
) -> Response {
    if !matches!(
        method,
        Method::GET | Method::HEAD | Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    ) {
        return json_error(StatusCode::METHOD_NOT_ALLOWED, "unsupported HTTP method");
    }

    if service_name.eq_ignore_ascii_case(PRODUCT) {
        return json_error(StatusCode::FORBIDDEN, ClientError::HostListener);
    }
    let Some(service) = find_service(&host, &service_name) else {
        return json_error(
            StatusCode::NOT_FOUND,
            format!("service '{service_name}' is not registered in discovery"),
        );
    };

    let (endpoint_override, clean_query) = split_endpoint_query(uri.query());
    let Some(target_base) = select_target_url(&service, endpoint_override.as_deref()) else {
        return json_error(
            StatusCode::NOT_FOUND,
            format!("no matching endpoint for service '{service_name}'"),
        );
    };

    let Some((tls, authority)) = client::parse_base(&target_base) else {
        return json_error(
            StatusCode::FORBIDDEN,
            "refusing invalid explorer target URL",
        );
    };
    if !client::is_loopback_target(authority) {
        return json_error(
            StatusCode::FORBIDDEN,
            "refusing non-loopback explorer target",
        );
    }

    let Some(upstream_path) = build_upstream_path(&raw_path, clean_query.as_deref()) else {
        return json_error(StatusCode::BAD_REQUEST, "invalid upstream explorer path");
    };

    let mut forward_headers = collect_forward_headers(&incoming_headers);
    let admin_target = endpoint_override
        .as_deref()
        .map_or(service.endpoints.is_empty(), |endpoint| {
            endpoint.eq_ignore_ascii_case("admin")
        });
    if admin_target
        && !forward_headers
            .iter()
            .any(|(name, _)| name == "authorization")
        && let Some(bearer) = service_bearer(&host, &service)
    {
        forward_headers.push(("authorization".to_owned(), bearer));
    }
    if service_name.eq_ignore_ascii_case("azuifer") {
        if method == Method::PUT {
            if endpoint_override.as_deref() == Some("files")
                && clean_query.as_deref() == Some("comp=rename")
                && let Some(source) = incoming_headers.get("x-ms-file-rename-source")
            {
                let Ok(source) = source.to_str() else {
                    return json_error(StatusCode::BAD_REQUEST, "invalid file rename source");
                };
                if !source.starts_with("/devstoreaccount1/") || source.contains(['?', '#', '\\']) {
                    return json_error(StatusCode::BAD_REQUEST, "expected a local file path");
                }
                // FileREST requires an absolute source URL. Never accept an
                // authority from the browser; use the checked destination.
                forward_headers.push((
                    "x-ms-file-rename-source".into(),
                    format!("{target_base}{source}"),
                ));
                let replace = "x-ms-file-rename-replace-if-exists";
                if incoming_headers.get(replace).is_some_and(|v| v == "true") {
                    forward_headers.push((replace.into(), "true".into()));
                }
            }
            if endpoint_override.as_deref() == Some("blob")
                && clean_query.as_deref() == Some("comp=blocklist")
                && let Some(mime) = incoming_headers
                    .get("x-ms-blob-content-type")
                    .and_then(|v| v.to_str().ok())
            {
                forward_headers.push(("x-ms-blob-content-type".into(), mime.into()));
            }
        }
        let now = host.now.now();
        storage_auth::maybe_sign_storage_request(
            endpoint_override.as_deref(),
            method.as_str(),
            &upstream_path,
            &mut forward_headers,
            body.size_hint().exact().unwrap_or_default() as usize,
            now,
            &host.storage_key,
        );
    }
    // A product `up` started may challenge for a token from the host's issuer.
    // Keep a small body so the one retry can send it again.
    let issuer = host.issuer.clone().filter(|_| {
        !admin_target
            && host.started_by_up(&service.name)
            && !forward_headers
                .iter()
                .any(|(name, _)| name == "authorization")
            && body
                .size_hint()
                .exact()
                .is_some_and(|length| length <= challenge::RETRY_BODY_LIMIT as u64)
    });
    let azuifer = service_name.eq_ignore_ascii_case("azuifer");
    let upstream = Upstream {
        method: &method,
        path: &upstream_path,
        authority,
        headers: &forward_headers,
        azuifer,
    };
    let (kept, body) = if issuer.is_some() {
        match axum::body::to_bytes(body, challenge::RETRY_BODY_LIMIT).await {
            Ok(bytes) => (Some(bytes.clone()), Body::from(bytes)),
            Err(_) => return json_error(StatusCode::BAD_REQUEST, "unreadable request body"),
        }
    } else {
        (None, body)
    };
    let Some(request) = upstream.request(body, None) else {
        return json_error(StatusCode::BAD_REQUEST, "invalid upstream request");
    };
    let mut response = match stream::send(tls, authority, &host, request).await {
        Ok(reply) => reply,
        Err(problem) => return send_error(problem),
    };
    if response.status() == StatusCode::UNAUTHORIZED
        && let (Some(issuer), Some(kept)) = (issuer, kept)
        && let Some(audience) = challenge::challenged_audience(response.headers())
        && let Some(bearer) = challenge::bearer_for(&issuer, audience)
    {
        discard_body(response.into_body()).await;
        let Some(request) = upstream.request(Body::from(kept), Some(bearer)) else {
            return json_error(StatusCode::BAD_REQUEST, "invalid upstream request");
        };
        response = match stream::send(tls, authority, &host, request).await {
            Ok(reply) => reply,
            Err(problem) => return send_error(problem),
        };
    }

    if response.status().is_redirection() {
        return json_error(
            StatusCode::BAD_GATEWAY,
            format!(
                "upstream redirect ({}) refused by explorer proxy",
                response.status()
            ),
        );
    }

    let headers = std::mem::take(response.headers_mut());
    for (name, value) in &headers {
        if is_safe_response_header(name.as_str()) {
            response.headers_mut().append(name.clone(), value.clone());
        }
    }
    attach_proxy_security_headers(response.headers_mut());
    response
}

/// What the explorer sends upstream, so it can build the request twice.
struct Upstream<'a> {
    method: &'a Method,
    path: &'a str,
    authority: &'a str,
    headers: &'a [(String, String)],
    azuifer: bool,
}

impl Upstream<'_> {
    fn request(&self, body: Body, bearer: Option<String>) -> Option<Request> {
        let mut builder = Request::builder()
            .method(self.method.clone())
            .uri(self.path)
            .header(header::HOST, self.authority)
            .header(header::CONNECTION, "close");
        for (name, value) in self.headers {
            builder = builder.header(name, value);
        }
        if let Some(bearer) = bearer {
            builder = builder.header(header::AUTHORIZATION, bearer);
        }
        // Only forward data frames. Unchecked HTTP trailers must not introduce
        // headers outside the allowlist after the request has been signed.
        if let Some(length) = body.size_hint().exact() {
            builder = builder.header(header::CONTENT_LENGTH, length);
            if length > 0 && self.azuifer {
                builder = builder.header(header::EXPECT, "100-continue");
            }
        }
        builder.body(body).ok()
    }
}

fn send_error(problem: ClientError) -> Response {
    match problem {
        ClientError::HostListener => json_error(StatusCode::FORBIDDEN, ClientError::HostListener),
        ClientError::NonLoopback => json_error(
            StatusCode::FORBIDDEN,
            "refusing non-loopback explorer target",
        ),
        ClientError::InvalidUrl => {
            json_error(StatusCode::BAD_REQUEST, "invalid upstream explorer target")
        }
        ClientError::Io(err) => json_error(
            StatusCode::BAD_GATEWAY,
            format!("upstream service unreachable: {err}"),
        ),
        _ => json_error(
            StatusCode::BAD_GATEWAY,
            "malformed response from upstream service",
        ),
    }
}

fn find_service(host: &HostState, name: &str) -> Option<ServiceSnapshot> {
    host.registry
        .snapshot()
        .map(|s| s.services)
        .unwrap_or_default()
        .into_iter()
        .find(|svc| svc.name.eq_ignore_ascii_case(name))
}

fn select_target_url(service: &ServiceSnapshot, endpoint: Option<&str>) -> Option<String> {
    let admin = (!service.admin_url.is_empty()).then(|| service.admin_url.clone());
    if let Some(ep) = endpoint {
        if ep.eq_ignore_ascii_case("admin") {
            return admin;
        }
        if let Some(found) = service
            .endpoints
            .iter()
            .find(|entry| entry.name.eq_ignore_ascii_case(ep))
        {
            return Some(found.url.clone());
        }
        if (ep.eq_ignore_ascii_case("http") || ep.eq_ignore_ascii_case("servicebus-http"))
            && let Some(found) = service
                .endpoints
                .iter()
                .find(|entry| entry.url.starts_with("http://") || entry.url.starts_with("https://"))
        {
            return Some(found.url.clone());
        }
        return None;
    }
    service
        .endpoints
        .first()
        .map(|entry| entry.url.clone())
        .or(admin)
}

fn split_endpoint_query(raw_query: Option<&str>) -> (Option<String>, Option<String>) {
    let Some(query) = raw_query else {
        return (None, None);
    };
    let mut endpoint = None;
    let mut kept = Vec::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        if let Some(val) = pair.strip_prefix("__endpoint=") {
            if !val.is_empty() {
                endpoint = Some(val.to_owned());
            }
        } else {
            kept.push(pair);
        }
    }
    let clean = (!kept.is_empty()).then(|| kept.join("&"));
    (endpoint, clean)
}

fn build_upstream_path(raw_path: &str, query: Option<&str>) -> Option<String> {
    if raw_path.contains(['\r', '\n', ' ', '@', '\\']) {
        return None;
    }
    let trimmed = raw_path.trim_start_matches('/');
    for segment in trimmed.split('/') {
        if segment == ".." {
            return None;
        }
    }
    let mut path = format!("/{trimmed}");
    if let Some(q) = query {
        if q.contains(['\r', '\n', ' ']) {
            return None;
        }
        path.push('?');
        path.push_str(q);
    }
    Some(path)
}

/// The request headers the explorer passes on. `Authorization` holds the
/// host's admin token, so it never leaves the host; a caller sends the
/// upstream service's own `Authorization` as [`UPSTREAM_AUTHORIZATION`].
fn collect_forward_headers(headers: &HeaderMap) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (name, value) in headers {
        let lower = name.as_str().to_ascii_lowercase();
        let lower = if lower == UPSTREAM_AUTHORIZATION {
            "authorization".to_owned()
        } else if is_safe_request_header(&lower) {
            lower
        } else {
            continue;
        };
        if let Ok(text) = value.to_str() {
            out.push((lower, text.to_owned()));
        }
    }
    out
}

/// The header whose value the explorer forwards as `Authorization`.
const UPSTREAM_AUTHORIZATION: &str = "x-azuniverse-upstream-authorization";

fn is_safe_request_header(lower: &str) -> bool {
    matches!(
        lower,
        "accept"
            | "content-type"
            | "if-match"
            | "if-none-match"
            | "range"
            | "x-azuniverse-ui"
            | "x-ms-version"
            | "x-ms-date"
            | "x-ms-blob-type"
            | "x-ms-lease-action"
            | "x-ms-lease-id"
            | "x-ms-proposed-lease-id"
            | "x-ms-copy-source"
            | "x-ms-delete-snapshots"
            | "x-ms-client-request-id"
            | "x-ms-type"
            | "x-ms-content-length"
            | "x-ms-content-type"
            | "x-ms-write"
            | "x-ms-range"
            | "x-ms-resource-type"
            | "x-ms-properties"
            | "x-ms-rename-source"
            | "x-ms-permissions"
            | "x-ms-acl"
            | "x-ms-umask"
            | "x-ms-owner"
            | "x-ms-group"
            | "x-ms-file-permission"
            | "x-ms-file-attributes"
            | "x-ms-file-creation-time"
            | "x-ms-file-last-write-time"
            | "brokerproperties"
            | "ocp-apim-subscription-key"
    ) || lower.starts_with("x-ms-meta-")
}

fn is_safe_response_header(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "content-type"
            | "content-length"
            | "content-disposition"
            | "etag"
            | "last-modified"
            | "content-range"
            | "accept-ranges"
            | "x-ms-request-id"
            | "x-ms-version"
            | "x-ms-blob-type"
            | "x-ms-lease-status"
            | "x-ms-lease-state"
            | "x-ms-approximate-messages-count"
            | "x-ms-resource-type"
            | "x-ms-type"
            | "x-ms-properties"
            | "x-ms-permissions"
            | "x-ms-acl"
            | "x-ms-owner"
            | "x-ms-group"
            | "docker-content-digest"
            | "docker-distribution-api-version"
            | "link"
            | "www-authenticate"
            | "brokerproperties"
            | "x-azuniverse-clock-unix-ms"
    ) || lower.starts_with("x-ms-meta-")
}

// Fleet health & discovery summary (`GET /ui/api/fleet`).

async fn fleet(State(host): Host) -> Response {
    let registered_services = host
        .registry
        .snapshot()
        .map(|s| s.services)
        .unwrap_or_default();
    let ca_bundle = PathBuf::from(&host.ca_bundle);

    let mut handles = Vec::with_capacity(registered_services.len());
    for service in registered_services {
        let ca = ca_bundle.clone();
        let bearer = service_bearer(&host, &service);
        handles.push(exec::spawn_blocking(move || {
            probe_service(service, bearer.as_deref(), &ca)
        }));
    }

    let mut services = Vec::with_capacity(handles.len());
    for handle in handles {
        if let Ok(probed) = handle.await {
            services.push(probed);
        }
    }

    let running_names: Vec<String> = services
        .iter()
        .filter_map(|v| {
            v.get("name")
                .and_then(Value::as_str)
                .map(str::to_ascii_lowercase)
        })
        .collect();

    let catalog: Vec<Value> = FAMILY_CATALOG
        .iter()
        .map(|spec| {
            let registered = running_names.iter().any(|n| n == spec.service);
            json!({
                "service": spec.service,
                "title": spec.title,
                "role": spec.role,
                "launch_command": spec.launch_command,
                "default_ports": spec.default_ports,
                "registered": registered,
            })
        })
        .collect();

    let clock = match &host.clock {
        Some(clock) => {
            let unix_ms = clock.now_millis();
            json!({
                "enabled": true,
                "unix_ms": unix_ms,
                "iso": rfc3339_millis(unix_ms),
                "offset_ms": clock.offset_millis(),
                "frozen": clock.is_frozen(),
            })
        }
        None => json!({ "enabled": false }),
    };

    let faults = match &host.faults {
        Some(faults) => json!({
            "enabled": true,
            "count": faults.snapshot().map_or(0, |saved| saved.rules.len()),
        }),
        None => json!({ "enabled": false, "count": 0 }),
    };

    let checkpoint_count = host.checkpoints.lock().map_or(0, |guard| guard.len());

    let mut response = Json(json!({
        "product": PRODUCT,
        "clock": clock,
        "faults": faults,
        "checkpoints": { "count": checkpoint_count },
        "services": services,
        "catalog": catalog,
    }))
    .into_response();
    attach_proxy_security_headers(response.headers_mut());
    response
}

struct LocalDefaultSpec {
    service: &'static str,
    admin_port: u16,
    endpoints: &'static [(&'static str, &'static str, u16)],
}

const LOCAL_DEFAULT_SPECS: &[LocalDefaultSpec] = &[
    LocalDefaultSpec {
        service: "azuifer",
        admin_port: 10005,
        endpoints: &[
            ("blob", "http://127.0.0.1:10000", 10000),
            ("queue", "http://127.0.0.1:10001", 10001),
            ("table", "http://127.0.0.1:10002", 10002),
            ("dfs", "http://127.0.0.1:10003", 10003),
            ("files", "http://127.0.0.1:10004", 10004),
        ],
    },
    LocalDefaultSpec {
        service: "azcipher",
        admin_port: 10021,
        endpoints: &[("vault", "https://127.0.0.1:10020", 10020)],
    },
    LocalDefaultSpec {
        service: "azbus",
        admin_port: 10042,
        endpoints: &[("servicebus-http", "http://127.0.0.1:10041", 10041)],
    },
    LocalDefaultSpec {
        service: "azguard",
        admin_port: 10051,
        endpoints: &[("entra-oidc", "http://127.0.0.1:10050", 10050)],
    },
    LocalDefaultSpec {
        service: "azcrate",
        admin_port: 10061,
        endpoints: &[("registry", "https://127.0.0.1:10060", 10060)],
    },
    LocalDefaultSpec {
        service: "azforge",
        admin_port: 10071,
        endpoints: &[("git", "http://127.0.0.1:10070", 10070)],
    },
];

/// Opt-in loopback discovery (`POST /ui/api/fleet/discover`, requires `x-azuniverse-ui: 1`).
///
/// Probes only the well-known loopback admin ports for unregistered `az*` emulators
/// and registers any live service into the host discovery registry.
async fn discover_local_fleet(State(host): Host) -> Response {
    let existing: Vec<String> = host
        .registry
        .snapshot()
        .map(|snap| {
            snap.services
                .into_iter()
                .map(|svc| svc.name.to_ascii_lowercase())
                .collect()
        })
        .unwrap_or_default();

    let mut already_registered = Vec::new();
    let mut handles = Vec::new();
    let ca_bundle = PathBuf::from(&host.ca_bundle);

    for spec in LOCAL_DEFAULT_SPECS {
        if existing.iter().any(|name| name == spec.service) {
            already_registered.push(spec.service);
            continue;
        }
        let ca = ca_bundle.clone();
        handles.push(exec::spawn_blocking(move || probe_local_default(spec, &ca)));
    }

    let mut discovered = Vec::new();
    for handle in handles {
        if let Ok(Some(announcement)) = handle.await {
            let name = announcement.name.clone();
            if host.registry.register(announcement).is_ok() {
                discovered.push(name);
            }
        }
    }

    let mut response = Json(json!({
        "discovered": discovered,
        "already_registered": already_registered,
    }))
    .into_response();
    attach_proxy_security_headers(response.headers_mut());
    response
}

fn probe_local_default(
    spec: &'static LocalDefaultSpec,
    ca_bundle: &std::path::Path,
) -> Option<ServiceAnnouncement> {
    let admin_url = format!("http://127.0.0.1:{}", spec.admin_port);
    // Discovery tries ports that may not have a running emulator.
    let discover_timeout = Duration::from_millis(400);
    let ready = match client::send_loopback(
        &admin_url,
        "GET",
        "/readyz",
        &[],
        &[],
        discover_timeout,
        Some(ca_bundle),
    ) {
        Ok(reply) if (200..300).contains(&reply.status) => true,
        Ok(reply) if reply.status == 404 => client::send_loopback(
            &admin_url,
            "GET",
            "/healthz",
            &[],
            &[],
            discover_timeout,
            Some(ca_bundle),
        )
        .is_ok_and(|r| (200..300).contains(&r.status)),
        _ => false,
    };

    if !ready {
        return None;
    }

    // Avoid registering an unrelated local app. A product whose admin API
    // needs a token names itself in the challenge's realm instead of /status.
    if let Ok(reply) = client::send_loopback(
        &admin_url,
        "GET",
        "/status",
        &[],
        &[],
        discover_timeout,
        Some(ca_bundle),
    ) {
        let product = if reply.status == 401 {
            reply.challenge.as_deref().and_then(challenge_product)
        } else if (200..300).contains(&reply.status) {
            serde_json::from_slice::<Value>(&reply.body)
                .ok()
                .and_then(|parsed| {
                    parsed
                        .get("product")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
        } else {
            None
        };
        if product.is_some_and(|product| !product.eq_ignore_ascii_case(spec.service)) {
            return None;
        }
    }

    Some(announce(spec))
}

fn announce(spec: &LocalDefaultSpec) -> ServiceAnnouncement {
    ServiceAnnouncement {
        name: spec.service.to_owned(),
        admin_url: format!("http://127.0.0.1:{}", spec.admin_port),
        endpoints: spec
            .endpoints
            .iter()
            .map(|(name, url, port)| EndpointEntry {
                name: (*name).to_owned(),
                url: (*url).to_owned(),
                port: *port,
            })
            .collect(),
        connection_strings: Vec::new(),
        admin_token: None,
    }
}

/// The product named by an admin API's challenge, `Bearer realm="<product> admin"`.
fn challenge_product(challenge: &str) -> Option<String> {
    let realm = challenge.split("realm=\"").nth(1)?.split('"').next()?;
    realm.strip_suffix(" admin").map(str::to_owned)
}

/// The `Authorization` value for a registered service's admin API.
fn service_bearer(host: &HostState, service: &ServiceSnapshot) -> Option<String> {
    host.registry
        .admin_target(&service.name)
        .filter(|target| target.admin_url == service.admin_url)
        .and_then(|target| target.bearer())
}

#[expect(
    clippy::disallowed_methods,
    reason = "probe latency must use the same host monotonic clock as its start"
)]
fn probe_latency_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn probe_service(
    service: ServiceSnapshot,
    bearer: Option<&str>,
    ca_bundle: &std::path::Path,
) -> Value {
    let mut state = "unknown";
    let mut ready = false;
    let mut latency_ms: Option<u64> = None;
    let mut status_payload: Option<Value> = None;

    if !service.admin_url.is_empty()
        && client::parse_base(&service.admin_url).is_some_and(|(_, auth)| is_loopback_host(auth))
    {
        let admin_url = &service.admin_url;
        #[expect(
            clippy::disallowed_methods,
            reason = "the probe measures real network latency, not elapsed service time"
        )]
        let started = Instant::now();
        match client::send_loopback(
            admin_url,
            "GET",
            "/readyz",
            &[],
            &[],
            PROBE_TIMEOUT,
            Some(ca_bundle),
        ) {
            Ok(reply) if (200..300).contains(&reply.status) => {
                state = "healthy";
                ready = true;
                latency_ms = Some(probe_latency_ms(started));
            }
            Ok(reply) => {
                state = "degraded";
                latency_ms = Some(probe_latency_ms(started));
                status_payload = Some(json!({ "readyz_status": reply.status }));
            }
            Err(_) => {
                // Fall back to /healthz for services that expose only liveness.
                match client::send_loopback(
                    admin_url,
                    "GET",
                    "/healthz",
                    &[],
                    &[],
                    PROBE_TIMEOUT,
                    Some(ca_bundle),
                ) {
                    Ok(reply) if (200..300).contains(&reply.status) => {
                        state = "healthy";
                        ready = true;
                        latency_ms = Some(probe_latency_ms(started));
                    }
                    _ => {
                        state = "unreachable";
                    }
                }
            }
        }

        let auth: Vec<(&str, &str)> = bearer
            .map(|value| ("authorization", value))
            .into_iter()
            .collect();
        if ready
            && let Ok(reply) = client::send_loopback(
                admin_url,
                "GET",
                "/status",
                &auth,
                &[],
                PROBE_TIMEOUT,
                Some(ca_bundle),
            )
            && (200..300).contains(&reply.status)
            && let Ok(parsed) = serde_json::from_slice::<Value>(&reply.body)
        {
            status_payload = Some(parsed);
        }
    }

    let endpoints: Vec<Value> = service
        .endpoints
        .iter()
        .map(|ep| json!({ "name": ep.name, "url": ep.url }))
        .collect();

    json!({
        "name": service.name,
        "admin_url": service.admin_url,
        "endpoints": endpoints,
        "state": state,
        "ready": ready,
        "latency_ms": latency_ms,
        "status": status_payload,
    })
}

// Unified redacted trace stream (`GET /ui/api/traces`).

#[derive(Default, Deserialize)]
struct TraceQuery {
    #[serde(default)]
    offset: usize,
    product: Option<String>,
    status_class: Option<String>,
    method: Option<String>,
    path_prefix: Option<String>,
    limit: Option<usize>,
}

async fn traces(State(host): Host, Query(query): Query<TraceQuery>) -> Response {
    let limit = query.limit.unwrap_or(DEFAULT_TRACE_LIMIT).max(1);

    let mut entries: Vec<Value> = Vec::new();
    let mut sources: Vec<String> = vec![PRODUCT.to_owned()];

    if let Ok(report) = host.requests.read(&Filter {
        limit: host.requests.capacity(),
        ..Filter::default()
    }) {
        for entry in report.requests {
            if let Ok(Value::Object(mut obj)) = serde_json::to_value(&entry) {
                obj.entry("product".to_owned())
                    .or_insert_with(|| Value::String(PRODUCT.to_owned()));
                entries.push(Value::Object(obj));
            }
        }
    }

    let registered_services = host
        .registry
        .snapshot()
        .map(|s| s.services)
        .unwrap_or_default();
    let ca_bundle = PathBuf::from(&host.ca_bundle);
    let mut handles = Vec::new();
    for service in registered_services {
        if service.admin_url.is_empty() || service.name == PRODUCT {
            continue;
        }
        let admin_url = service.admin_url.clone();
        if !client::parse_base(&admin_url).is_some_and(|(_, auth)| is_loopback_host(auth)) {
            continue;
        }
        let ca = ca_bundle.clone();
        let name = service.name.clone();
        let bearer = service_bearer(&host, &service);
        handles.push(exec::spawn_blocking(move || {
            fetch_service_traces(&name, &admin_url, bearer.as_deref(), &ca)
        }));
    }

    for handle in handles {
        if let Ok(Some((name, svc_entries))) = handle.await {
            sources.push(name);
            entries.extend(svc_entries);
        }
    }

    entries.retain(|entry| matches_trace_filter(entry, &query));
    entries.sort_by_key(|a| std::cmp::Reverse(trace_timestamp_ms(a)));

    entries.drain(..query.offset.min(entries.len()));
    let truncated = entries.len() > limit;
    entries.truncate(limit);

    let mut response = Json(json!({
        "sources": sources,
        "truncated": truncated,
        "entries": entries,
    }))
    .into_response();
    attach_proxy_security_headers(response.headers_mut());
    response
}

fn fetch_service_traces(
    service_name: &str,
    admin_url: &str,
    bearer: Option<&str>,
    ca_bundle: &std::path::Path,
) -> Option<(String, Vec<Value>)> {
    let auth: Vec<(&str, &str)> = bearer
        .map(|value| ("authorization", value))
        .into_iter()
        .collect();
    let reply = client::send_loopback(
        admin_url,
        "GET",
        "/requests?limit=200",
        &auth,
        &[],
        PROBE_TIMEOUT,
        Some(ca_bundle),
    )
    .ok()?;
    if !(200..300).contains(&reply.status) {
        return None;
    }
    let parsed: Value = serde_json::from_slice(&reply.body).ok()?;
    let raw_list = parsed
        .as_array()
        .or_else(|| parsed.get("entries").and_then(Value::as_array))
        .or_else(|| parsed.get("requests").and_then(Value::as_array))?;
    let mut normalized = Vec::with_capacity(raw_list.len());
    for item in raw_list {
        if let Value::Object(mut obj) = item.clone() {
            obj.insert("product".to_owned(), Value::String(service_name.to_owned()));
            normalized.push(Value::Object(obj));
        }
    }
    Some((service_name.to_owned(), normalized))
}

fn trace_timestamp_ms(entry: &Value) -> i64 {
    let Some(obj) = entry.as_object() else {
        return 0;
    };
    for key in ["timestamp_unix_ms", "unix_ms", "started_unix_ms", "ts_ms"] {
        if let Some(v) = obj.get(key).and_then(Value::as_i64) {
            return v;
        }
    }
    0
}

fn matches_trace_filter(entry: &Value, query: &TraceQuery) -> bool {
    let Some(obj) = entry.as_object() else {
        return false;
    };
    if let Some(product) = &query.product
        && !product.is_empty()
        && !string_field(obj, "product").is_some_and(|p| p.eq_ignore_ascii_case(product))
    {
        return false;
    }
    if let Some(method) = &query.method
        && !method.is_empty()
        && !string_field(obj, "method").is_some_and(|m| m.eq_ignore_ascii_case(method))
    {
        return false;
    }
    if let Some(prefix) = &query.path_prefix
        && !prefix.is_empty()
        && !string_field(obj, "path").is_some_and(|p| p.starts_with(prefix))
    {
        return false;
    }
    if let Some(class) = &query.status_class
        && !class.is_empty()
    {
        let status = obj.get("status").and_then(Value::as_u64).unwrap_or(0);
        let ok = match class.to_ascii_lowercase().as_str() {
            "2xx" => (200..300).contains(&status),
            "3xx" => (300..400).contains(&status),
            "4xx" => (400..500).contains(&status),
            "5xx" => (500..600).contains(&status),
            other => other.parse::<u64>().is_ok_and(|exact| exact == status),
        };
        if !ok {
            return false;
        }
    }
    true
}

fn string_field<'a>(obj: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    obj.get(key).and_then(Value::as_str)
}

#[cfg(test)]
mod tests {
    use azuniverse_discovery::ServiceRegistry;

    use super::{LOCAL_DEFAULT_SPECS, announce};

    #[test]
    fn every_product_that_discover_local_looks_for_can_be_registered() {
        let registry = ServiceRegistry::new();
        for spec in LOCAL_DEFAULT_SPECS {
            assert!(
                registry.register(announce(spec)).is_ok(),
                "{}",
                spec.service
            );
        }
    }
}
