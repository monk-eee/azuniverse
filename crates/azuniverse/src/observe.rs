//! Request logging and opt-in fault injection for the identity listener.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use axum::{
    extract::{Request, State},
    http::{HeaderValue, StatusCode, header},
    middleware::Next,
    response::{IntoResponse as _, Response},
};
use azuniverse_faults::Outcome;
use azuniverse_trace::{RequestId, Seen};
use serde_json::json;

use crate::host::HostState;

/// The service name the identity listener records and matches faults against.
pub const SERVICE: &str = "identity";

pub async fn identity(
    State(host): State<Arc<HostState>>,
    request: Request,
    next: Next,
) -> Response {
    #[expect(
        clippy::disallowed_methods,
        reason = "request latency starts on the host's monotonic clock, not the service clock"
    )]
    let started = Instant::now();
    let method = request.method().as_str().to_owned();
    let path = request.uri().path().to_owned();
    let query = request.uri().query().unwrap_or_default().to_owned();
    let client_request_id = request
        .headers()
        .get("x-ms-client-request-id")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let request_id = RequestId::new_v4().to_string();

    let fault = host
        .faults
        .as_ref()
        .and_then(|faults| faults.take_match(SERVICE, &method, &path).ok().flatten());
    let (mut response, error_code) = match fault {
        Some(matched) => {
            if matched.action.delay_ms > 0 {
                tokio::time::sleep(Duration::from_millis(matched.action.delay_ms)).await;
            }
            match matched.action.outcome {
                Outcome::Respond(spec) => {
                    let status = StatusCode::from_u16(spec.status)
                        .unwrap_or(StatusCode::SERVICE_UNAVAILABLE);
                    let mut response = (
                        status,
                        axum::Json(json!({
                            "error": spec.error_code,
                            "error_description": spec.message,
                        })),
                    )
                        .into_response();
                    if let Some(seconds) = spec.retry_after_secs {
                        response
                            .headers_mut()
                            .insert(header::RETRY_AFTER, HeaderValue::from(seconds));
                    }
                    (response, spec.error_code)
                }
                // Reset rules are refused when added; the host cannot reset a connection.
                Outcome::Continue | Outcome::ResetConnection => {
                    (next.run(request).await, String::new())
                }
            }
        }
        None => (next.run(request).await, String::new()),
    };

    if let Ok(value) = HeaderValue::from_str(&request_id) {
        response.headers_mut().insert("x-ms-request-id", value);
    }
    #[expect(
        clippy::disallowed_methods,
        reason = "request latency must use the same host monotonic clock as its start"
    )]
    let elapsed = started.elapsed();
    // The request log is diagnostic; a failure to record must not fail the request.
    let _ = host.requests.record(
        &Seen {
            service: SERVICE,
            operation: "",
            method: &method,
            path: &path,
            query: &query,
            request_id: &request_id,
            client_request_id: &client_request_id,
            status: response.status().as_u16(),
            error_code: &error_code,
            elapsed,
        },
        host.now.now(),
    );
    response
}
