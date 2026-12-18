//! Loopback-only protocol explorer proxy, unified fleet health, and merged trace stream
//! backing the modern Azuniverse UI (ADR-0012 Track T1).

use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, Query, Request, State},
    http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri, header},
    middleware::{self, Next},
    response::{IntoResponse as _, Response},
    routing::{any, get},
};
use azuniverse_discovery::ServiceSnapshot;
use azuniverse_runtime::exec;
use azuniverse_trace::Filter;
use azuniverse_ui::{MUTATION_HEADER, is_loopback_host, paths};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::{
    client::{self, ClientError, MAX_RESPONSE_BYTES},
    host::{HostState, PRODUCT},
    time_fmt::rfc3339_millis,
};

const EXPLORE_TIMEOUT: Duration = Duration::from_secs(5);
const PROBE_TIMEOUT: Duration = Duration::from_millis(750);
const MAX_EXPLORE_REQUEST_BYTES: usize = MAX_RESPONSE_BYTES;
const DEFAULT_TRACE_LIMIT: usize = 200;
const MAX_TRACE_LIMIT: usize = 1_000;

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
        role: "Blob, Queue & Table Storage",
        launch_command: "azuifer serve",
        default_ports: "10000-10002 / admin 10005",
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
];

type Host = State<Arc<HostState>>;

pub fn router(state: Arc<HostState>) -> Router {
    let explore_prefix = paths::EXPLORE_PREFIX;
    let explore_root_route = format!("{explore_prefix}/{{service}}");
    let explore_path_route = format!("{explore_prefix}/{{service}}/{{*path}}");

    Router::new()
        .route(paths::FLEET, get(fleet))
        .route(paths::TRACES, get(traces))
        .route(&explore_root_route, any(explore_root))
        .route(&explore_path_route, any(explore_path))
        .layer(middleware::from_fn(require_explore_mutation_header))
        .layer(DefaultBodyLimit::max(MAX_EXPLORE_REQUEST_BYTES))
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
        next.run(request).await
    } else {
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
    body: Bytes,
) -> Response {
    forward_explore(host, service, String::new(), method, uri, headers, body).await
}

async fn explore_path(
    State(host): Host,
    Path((service, path)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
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
    body: Bytes,
) -> Response {
    if !matches!(
        method,
        Method::GET | Method::HEAD | Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    ) {
        return json_error(StatusCode::METHOD_NOT_ALLOWED, "unsupported HTTP method");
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

    let Some((_, authority)) = client::parse_base(&target_base) else {
        return json_error(
            StatusCode::FORBIDDEN,
            "refusing invalid explorer target URL",
        );
    };
    if !is_loopback_host(authority) {
        return json_error(
            StatusCode::FORBIDDEN,
            "refusing non-loopback explorer target",
        );
    }

    let Some(upstream_path) = build_upstream_path(&raw_path, clean_query.as_deref()) else {
        return json_error(StatusCode::BAD_REQUEST, "invalid upstream explorer path");
    };

    let forward_headers = collect_forward_headers(&incoming_headers);
    let method_str = method.as_str().to_owned();
    let ca_bundle = PathBuf::from(&host.ca_bundle);
    let body_vec = body.to_vec();

    let result = exec::spawn_blocking(move || {
        let header_refs: Vec<(&str, &str)> = forward_headers
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        client::send_loopback(
            &target_base,
            &method_str,
            &upstream_path,
            &header_refs,
            &body_vec,
            EXPLORE_TIMEOUT,
            Some(ca_bundle.as_path()),
        )
    })
    .await;

    let reply = match result {
        Ok(Ok(reply)) => reply,
        Ok(Err(ClientError::NonLoopback)) => {
            return json_error(
                StatusCode::FORBIDDEN,
                "refusing non-loopback explorer target",
            );
        }
        Ok(Err(ClientError::TooLarge)) => {
            return json_error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "upstream response exceeds 1 MiB interactive preview limit",
            );
        }
        Ok(Err(ClientError::InvalidUrl)) => {
            return json_error(StatusCode::BAD_REQUEST, "invalid upstream explorer target");
        }
        Ok(Err(ClientError::Io(err))) => {
            return json_error(
                StatusCode::BAD_GATEWAY,
                format!("upstream service unreachable: {err}"),
            );
        }
        Ok(Err(ClientError::Malformed)) => {
            return json_error(
                StatusCode::BAD_GATEWAY,
                "malformed response from upstream service",
            );
        }
        Err(_) => {
            return json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "explorer proxy task failed",
            );
        }
    };

    if (300..=399).contains(&reply.status) {
        return json_error(
            StatusCode::BAD_GATEWAY,
            format!(
                "upstream redirect ({}) refused by explorer proxy",
                reply.status
            ),
        );
    }

    let status = StatusCode::from_u16(reply.status).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut response = (status, reply.body).into_response();
    let out_headers = response.headers_mut();
    for (name, value) in &reply.headers {
        if is_safe_response_header(name)
            && let (Ok(hname), Ok(hval)) = (
                HeaderName::from_bytes(name.as_bytes()),
                HeaderValue::from_str(value),
            )
        {
            out_headers.append(hname, hval);
        }
    }
    attach_proxy_security_headers(out_headers);
    response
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

fn collect_forward_headers(headers: &HeaderMap) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (name, value) in headers {
        let lower = name.as_str().to_ascii_lowercase();
        if !is_safe_request_header(&lower) {
            continue;
        }
        if let Ok(text) = value.to_str() {
            out.push((lower, text.to_owned()));
        }
    }
    out
}

fn is_safe_request_header(lower: &str) -> bool {
    matches!(
        lower,
        "accept"
            | "content-type"
            | "authorization"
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
            | "brokerproperties"
            | "ocp-apim-subscription-key"
    ) || lower.starts_with("x-ms-meta-")
}

fn is_safe_response_header(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "content-type"
            | "etag"
            | "last-modified"
            | "content-range"
            | "accept-ranges"
            | "x-ms-request-id"
            | "x-ms-version"
            | "x-ms-blob-type"
            | "x-ms-lease-status"
            | "x-ms-lease-state"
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
        handles.push(exec::spawn_blocking(move || probe_service(service, &ca)));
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

fn probe_service(service: ServiceSnapshot, ca_bundle: &std::path::Path) -> Value {
    let mut state = "unknown";
    let mut ready = false;
    let mut latency_ms: Option<u64> = None;
    let mut status_payload: Option<Value> = None;

    if !service.admin_url.is_empty()
        && client::parse_base(&service.admin_url).is_some_and(|(_, auth)| is_loopback_host(auth))
    {
        let admin_url = &service.admin_url;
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
                latency_ms = Some(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX));
            }
            Ok(reply) => {
                state = "degraded";
                latency_ms = Some(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX));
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
                        latency_ms =
                            Some(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX));
                    }
                    _ => {
                        state = "unreachable";
                    }
                }
            }
        }

        if ready
            && let Ok(reply) = client::send_loopback(
                admin_url,
                "GET",
                "/status",
                &[],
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
    product: Option<String>,
    status_class: Option<String>,
    method: Option<String>,
    path_prefix: Option<String>,
    limit: Option<usize>,
}

async fn traces(State(host): Host, Query(query): Query<TraceQuery>) -> Response {
    let limit = query
        .limit
        .unwrap_or(DEFAULT_TRACE_LIMIT)
        .clamp(1, MAX_TRACE_LIMIT);

    let mut entries: Vec<Value> = Vec::new();
    let mut sources: Vec<String> = vec![PRODUCT.to_owned()];

    if let Ok(report) = host.requests.read(&Filter {
        limit: MAX_TRACE_LIMIT,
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
        handles.push(exec::spawn_blocking(move || {
            fetch_service_traces(&name, &admin_url, &ca)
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
    ca_bundle: &std::path::Path,
) -> Option<(String, Vec<Value>)> {
    let reply = client::send_loopback(
        admin_url,
        "GET",
        "/requests?limit=200",
        &[],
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
