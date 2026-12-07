#[cfg(feature = "axum")]
use axum::{
    Router,
    extract::State,
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};

#[cfg(feature = "axum")]
use crate::{FORBIDDEN_BODY, FORBIDDEN_CONTENT_TYPE, SECURITY_HEADERS, UiOptions, validate_host};

pub(crate) const INDEX: &str = include_str!("../assets/index.html");
pub(crate) const SCRIPT: &str = include_str!("../assets/app.js");
pub(crate) const STYLE: &str = include_str!("../assets/app.css");

const HTML: &str = "text/html; charset=utf-8";
const JAVASCRIPT: &str = "text/javascript; charset=utf-8";
const CSS: &str = "text/css; charset=utf-8";

/// One embedded static asset served by the admin UI.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Asset {
    /// Canonical request path under `/ui`.
    pub path: &'static str,
    /// HTTP `Content-Type` header value.
    pub content_type: &'static str,
    /// Embedded UTF-8 asset body.
    pub body: &'static str,
}

/// All embedded UI assets and their canonical routes.
pub const ASSETS: &[Asset] = &[
    Asset {
        path: "/ui",
        content_type: HTML,
        body: INDEX,
    },
    Asset {
        path: "/ui/",
        content_type: HTML,
        body: INDEX,
    },
    Asset {
        path: "/ui/app.js",
        content_type: JAVASCRIPT,
        body: SCRIPT,
    },
    Asset {
        path: "/ui/app.css",
        content_type: CSS,
        body: STYLE,
    },
];

/// Looks up an embedded UI asset by exact request path (`/ui`, `/ui/`,
/// `/ui/app.js`, or `/ui/app.css`).
pub fn asset(path: &str) -> Option<Asset> {
    ASSETS.iter().copied().find(|entry| entry.path == path)
}

#[cfg(feature = "axum")]
pub(crate) fn routes(options: UiOptions) -> Router {
    Router::new()
        .route("/ui", get(index))
        .route("/ui/", get(index))
        .route("/ui/app.js", get(script))
        .route("/ui/app.css", get(style))
        .with_state(options)
}

#[cfg(feature = "axum")]
async fn index(State(options): State<UiOptions>, headers: HeaderMap) -> Response {
    serve(options, &headers, HTML, INDEX)
}

#[cfg(feature = "axum")]
async fn script(State(options): State<UiOptions>, headers: HeaderMap) -> Response {
    serve(options, &headers, JAVASCRIPT, SCRIPT)
}

#[cfg(feature = "axum")]
async fn style(State(options): State<UiOptions>, headers: HeaderMap) -> Response {
    serve(options, &headers, CSS, STYLE)
}

#[cfg(feature = "axum")]
fn serve(
    options: UiOptions,
    headers: &HeaderMap,
    content_type: &'static str,
    body: &'static str,
) -> Response {
    let host_allowed = match headers.get(header::HOST) {
        None => validate_host(None, options.allow_remote),
        Some(raw) => {
            options.allow_remote
                || raw
                    .to_str()
                    .is_ok_and(|host| validate_host(Some(host), false))
        }
    };
    if host_allowed {
        secured(StatusCode::OK, content_type, body)
    } else {
        secured(
            StatusCode::FORBIDDEN,
            FORBIDDEN_CONTENT_TYPE,
            FORBIDDEN_BODY,
        )
    }
}

#[cfg(feature = "axum")]
fn secured(status: StatusCode, content_type: &'static str, body: &'static str) -> Response {
    let mut response = (status, body).into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    for &(name, value) in SECURITY_HEADERS {
        headers.insert(
            HeaderName::from_static(name),
            HeaderValue::from_static(value),
        );
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CONTENT_SECURITY_POLICY, paths};

    #[test]
    fn asset_lookup_matches_only_embedded_paths() {
        for path in ["/ui", "/ui/", "/ui/app.js", "/ui/app.css"] {
            let found = asset(path);
            assert!(found.is_some(), "missing {path}");
            assert_eq!(found.map(|entry| entry.path), Some(path));
        }
        for missing in ["/", "/ui/missing.js", "/ui/app.js/", "/status", ""] {
            assert!(asset(missing).is_none(), "unexpected match for {missing}");
        }
    }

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
