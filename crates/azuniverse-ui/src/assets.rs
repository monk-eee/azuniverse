use axum::{
    Router,
    extract::State,
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};

use crate::{UiOptions, is_loopback_host};

pub(crate) const INDEX: &str = include_str!("../assets/index.html");
pub(crate) const SCRIPT: &str = include_str!("../assets/app.js");
pub(crate) const STYLE: &str = include_str!("../assets/app.css");

const HTML: &str = "text/html; charset=utf-8";
const JAVASCRIPT: &str = "text/javascript; charset=utf-8";
const CSS: &str = "text/css; charset=utf-8";
const TEXT: &str = "text/plain; charset=utf-8";

/// Same-origin only: no inline script or style, no framing, no external fetches.
pub(crate) const CONTENT_SECURITY_POLICY: &str = "default-src 'none'; script-src 'self'; \
     style-src 'self'; connect-src 'self'; img-src 'self'; base-uri 'none'; \
     form-action 'none'; frame-ancestors 'none'";

const SECURITY_HEADERS: [(HeaderName, &str); 7] = [
    (
        HeaderName::from_static("content-security-policy"),
        CONTENT_SECURITY_POLICY,
    ),
    (HeaderName::from_static("x-content-type-options"), "nosniff"),
    (HeaderName::from_static("x-frame-options"), "DENY"),
    (HeaderName::from_static("referrer-policy"), "no-referrer"),
    (HeaderName::from_static("cache-control"), "no-store"),
    (
        HeaderName::from_static("cross-origin-opener-policy"),
        "same-origin",
    ),
    (
        HeaderName::from_static("cross-origin-resource-policy"),
        "same-origin",
    ),
];

pub(crate) fn routes(options: UiOptions) -> Router {
    Router::new()
        .route("/ui", get(index))
        .route("/ui/", get(index))
        .route("/ui/app.js", get(script))
        .route("/ui/app.css", get(style))
        .with_state(options)
}

async fn index(State(options): State<UiOptions>, headers: HeaderMap) -> Response {
    serve(options, &headers, HTML, INDEX)
}

async fn script(State(options): State<UiOptions>, headers: HeaderMap) -> Response {
    serve(options, &headers, JAVASCRIPT, SCRIPT)
}

async fn style(State(options): State<UiOptions>, headers: HeaderMap) -> Response {
    serve(options, &headers, CSS, STYLE)
}

fn serve(
    options: UiOptions,
    headers: &HeaderMap,
    content_type: &'static str,
    body: &'static str,
) -> Response {
    // A missing Host header cannot come from a browser, so it cannot be a rebinding attack.
    let host_allowed = headers
        .get(header::HOST)
        .is_none_or(|host| host.to_str().is_ok_and(is_loopback_host));
    if options.allow_remote || host_allowed {
        secured(StatusCode::OK, content_type, body)
    } else {
        secured(
            StatusCode::FORBIDDEN,
            TEXT,
            "the UI only answers requests addressed to a loopback host\n",
        )
    }
}

fn secured(status: StatusCode, content_type: &'static str, body: &'static str) -> Response {
    let mut response = (status, body).into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    for (name, value) in SECURITY_HEADERS {
        headers.insert(name, HeaderValue::from_static(value));
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths;

    #[test]
    fn assets_reference_no_other_origin() {
        for (name, asset) in [("index", INDEX), ("script", SCRIPT), ("style", STYLE)] {
            assert!(!asset.contains("://"), "{name} names an absolute URL");
            assert!(!asset.contains("@import"), "{name} imports a stylesheet");
        }
        assert!(!CONTENT_SECURITY_POLICY.contains("http"));
    }

    #[test]
    fn index_loads_only_embedded_assets_without_inline_code() {
        assert!(INDEX.contains(r#"src="/ui/app.js""#));
        assert!(INDEX.contains(r#"href="/ui/app.css""#));
        assert_eq!(INDEX.matches("<script").count(), 1);
        assert!(!INDEX.contains("<style"));
        assert!(!INDEX.contains("style="));
        assert!(!has_inline_handler(INDEX), "inline event handler");
    }

    /// An attribute such as ` onclick=`.
    fn has_inline_handler(html: &str) -> bool {
        html.match_indices(" on").any(|(at, _)| {
            let rest = &html[at + 3..];
            let name_len = rest.bytes().take_while(u8::is_ascii_alphabetic).count();
            name_len > 0 && rest[name_len..].starts_with('=')
        })
    }

    #[test]
    fn inline_handler_detection() {
        assert!(has_inline_handler(r#"<a onclick="x">"#));
        assert!(!has_inline_handler("<p>loopback only</p>"));
    }

    #[test]
    fn script_calls_exactly_the_documented_admin_paths() {
        for path in [
            paths::STATUS,
            paths::REQUESTS,
            paths::CLOCK,
            paths::CLOCK_SET,
            paths::CLOCK_ADVANCE,
            paths::CLOCK_FREEZE,
            paths::CLOCK_RESUME,
            paths::FAULTS,
            paths::CHECKPOINTS,
            paths::SERVICES,
        ] {
            assert!(SCRIPT.contains(&format!("\"{path}\"")), "{path}");
        }
        assert!(SCRIPT.contains(&format!("\"{}\"", crate::MUTATION_HEADER)));
        assert!(!SCRIPT.contains("innerHTML"), "render text, not markup");
        assert!(!SCRIPT.contains("eval("));
    }
}
