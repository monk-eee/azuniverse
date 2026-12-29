//! No request that misses every product route can succeed (ADR-0024).

use std::error::Error;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::routing::get;
use azuniverse_runtime::{ErrorBody, UnmatchedFallback, Unsupported};
use hyper::{Request, StatusCode};
use tower::ServiceExt as _;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

const METHODS: [&str; 9] = [
    "GET", "PUT", "POST", "DELETE", "PATCH", "HEAD", "OPTIONS", "MERGE", "TRACE",
];
const PIECES: [&str; 12] = [
    "known", "KNOWN", "secrets", "", "%2F", "..", ".", "a b", "~", "%00", "known/", "x",
];

fn envelope(unsupported: &Unsupported) -> ErrorBody {
    let body =
        serde_json::json!({ "error": { "code": "Unsupported", "message": unsupported.message() } });
    ErrorBody::new("application/json", body.to_string())
}

fn product() -> Router {
    UnmatchedFallback::new("demo", envelope)
        .apply(Router::new().route("/known", get(|| async { "ok" })))
}

/// A fixed sequence of paths from a small linear congruential generator, so
/// every run sends the same requests.
fn paths(count: usize) -> Vec<String> {
    let mut state: u64 = 0x2024;
    let mut next = move || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        usize::try_from(state >> 33).unwrap_or(0)
    };
    (0..count)
        .map(|_| {
            let segments = next() % 4 + 1;
            let mut path = String::new();
            for _ in 0..segments {
                path.push('/');
                path.push_str(PIECES[next() % PIECES.len()].replace(' ', "%20").as_str());
            }
            if next() % 3 == 0 {
                path.push_str("?api-version=2025-07-01&sig=abc");
            }
            path
        })
        .collect()
}

#[tokio::test]
async fn no_unmatched_request_returns_a_success() -> TestResult {
    let app = product();
    let mut sent = 0;
    let mut refused = 0;
    for path in paths(400) {
        for method in METHODS {
            let matched =
                path.split('?').next() == Some("/known") && matches!(method, "GET" | "HEAD");
            let request = Request::builder()
                .method(method)
                .uri(path.as_str())
                .body(Body::from("ignored body"))?;
            let reply = app.clone().oneshot(request).await?;
            sent += 1;
            let status = reply.status();
            if matched {
                assert_eq!(status, StatusCode::OK);
                continue;
            }
            assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{method} {path}");
            refused += 1;
            let body = to_bytes(reply.into_body(), 64 * 1024).await?;
            let body = String::from_utf8(body.to_vec())?;
            if method == "HEAD" {
                assert!(body.is_empty());
                continue;
            }
            let named = path.split('?').next().unwrap_or_default();
            assert!(body.contains(&format!("'{method} {named}'")), "{body}");
            assert!(!body.contains("sig=abc"), "{body}");
        }
    }
    assert_eq!(sent, 3_600);
    assert!(
        refused > 3_000,
        "only {refused} requests reached the fallback"
    );
    Ok(())
}

#[tokio::test]
async fn a_known_path_with_another_method_is_still_refused() -> TestResult {
    let request = Request::builder()
        .method("DELETE")
        .uri("/known")
        .body(Body::empty())?;
    let reply = product().oneshot(request).await?;
    assert_eq!(reply.status(), StatusCode::NOT_IMPLEMENTED);
    let body = to_bytes(reply.into_body(), 64 * 1024).await?;
    assert!(String::from_utf8(body.to_vec())?.contains("'DELETE /known'"));
    Ok(())
}
