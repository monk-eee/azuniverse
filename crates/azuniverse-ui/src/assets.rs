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
const DOWNLOAD_SCRIPT: &str = include_str!("../assets/download.js");
pub(crate) const STYLE: &str = include_str!("../assets/app.css");
pub(crate) const VIEW_API: &str = include_str!("../assets/views/api.js");
pub(crate) const VIEW_WORKBENCH: &str = include_str!("../assets/views/workbench.js");
pub(crate) const VIEW_STORAGE: &str = include_str!("../assets/views/storage.js");
pub(crate) const VIEW_KEYVAULT: &str = include_str!("../assets/views/keyvault.js");
pub(crate) const VIEW_SERVICEBUS: &str = include_str!("../assets/views/servicebus.js");
pub(crate) const VIEW_ENTRA: &str = include_str!("../assets/views/entra.js");
pub(crate) const VIEW_REGISTRY: &str = include_str!("../assets/views/registry.js");
pub(crate) const VIEW_AZFORGE: &str = include_str!("../assets/views/azforge.js");
pub(crate) const LOGO_PNG: &[u8] = include_bytes!("../assets/logo.png");

const HTML: &str = "text/html; charset=utf-8";
const JAVASCRIPT: &str = "text/javascript; charset=utf-8";
const CSS: &str = "text/css; charset=utf-8";
const PNG: &str = "image/png";

/// Historical ADR-0012 value retained for downstream source compatibility, not enforced.
#[deprecated(note = "Use ASSETS and BINARY_ASSETS to measure the actual payload")]
pub const MAX_ASSET_BUDGET_BYTES: usize = 150 * 1024;

/// One embedded UTF-8 static asset served by the admin UI.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Asset {
    /// Canonical request path under `/ui`.
    pub path: &'static str,
    /// HTTP `Content-Type` header value.
    pub content_type: &'static str,
    /// Embedded UTF-8 asset body.
    pub body: &'static str,
}

/// One embedded binary static asset (such as the UI brand logo) served by the admin UI.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BinaryAsset {
    /// Canonical request path under `/ui`.
    pub path: &'static str,
    /// HTTP `Content-Type` header value.
    pub content_type: &'static str,
    /// Embedded asset bytes.
    pub bytes: &'static [u8],
}

/// All embedded binary UI assets and their canonical routes.
pub const BINARY_ASSETS: &[BinaryAsset] = &[BinaryAsset {
    path: "/ui/logo.png",
    content_type: PNG,
    bytes: LOGO_PNG,
}];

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
        path: "/ui/download.js",
        content_type: JAVASCRIPT,
        body: DOWNLOAD_SCRIPT,
    },
    Asset {
        path: "/ui/app.css",
        content_type: CSS,
        body: STYLE,
    },
    Asset {
        path: "/ui/views/api.js",
        content_type: JAVASCRIPT,
        body: VIEW_API,
    },
    Asset {
        path: "/ui/views/workbench.js",
        content_type: JAVASCRIPT,
        body: VIEW_WORKBENCH,
    },
    Asset {
        path: "/ui/views/storage.js",
        content_type: JAVASCRIPT,
        body: VIEW_STORAGE,
    },
    Asset {
        path: "/ui/views/keyvault.js",
        content_type: JAVASCRIPT,
        body: VIEW_KEYVAULT,
    },
    Asset {
        path: "/ui/views/servicebus.js",
        content_type: JAVASCRIPT,
        body: VIEW_SERVICEBUS,
    },
    Asset {
        path: "/ui/views/entra.js",
        content_type: JAVASCRIPT,
        body: VIEW_ENTRA,
    },
    Asset {
        path: "/ui/views/registry.js",
        content_type: JAVASCRIPT,
        body: VIEW_REGISTRY,
    },
    Asset {
        path: "/ui/views/azforge.js",
        content_type: JAVASCRIPT,
        body: VIEW_AZFORGE,
    },
];

/// Looks up an embedded UTF-8 UI asset by exact request path.
pub fn asset(path: &str) -> Option<Asset> {
    ASSETS.iter().copied().find(|entry| entry.path == path)
}

/// Looks up an embedded binary UI asset by exact request path.
pub fn binary_asset(path: &str) -> Option<BinaryAsset> {
    BINARY_ASSETS
        .iter()
        .copied()
        .find(|entry| entry.path == path)
}

#[cfg(feature = "axum")]
pub(crate) fn routes(options: UiOptions) -> Router {
    let mut router = Router::new();
    for entry in ASSETS {
        let content_type = entry.content_type;
        let body = entry.body;
        let is_download_worker = entry.path == "/ui/download.js";
        router = router.route(
            entry.path,
            get(
                move |State(opts): State<UiOptions>, headers: HeaderMap| async move {
                    let mut response = serve_bytes(opts, &headers, content_type, body.as_bytes());
                    if is_download_worker && response.status() == StatusCode::OK {
                        response.headers_mut().insert(
                            HeaderName::from_static("service-worker-allowed"),
                            HeaderValue::from_static("/ui"),
                        );
                    }
                    response
                },
            ),
        );
    }
    for entry in BINARY_ASSETS {
        let content_type = entry.content_type;
        let bytes = entry.bytes;
        router = router.route(
            entry.path,
            get(
                move |State(opts): State<UiOptions>, headers: HeaderMap| async move {
                    serve_bytes(opts, &headers, content_type, bytes)
                },
            ),
        );
    }
    router.with_state(options)
}

#[cfg(feature = "axum")]
fn serve_bytes(
    options: UiOptions,
    headers: &HeaderMap,
    content_type: &'static str,
    body: &'static [u8],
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
            FORBIDDEN_BODY.as_bytes(),
        )
    }
}

#[cfg(feature = "axum")]
fn secured(status: StatusCode, content_type: &'static str, body: &'static [u8]) -> Response {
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
        for path in [
            "/ui",
            "/ui/",
            "/ui/app.js",
            "/ui/app.css",
            "/ui/views/api.js",
            "/ui/views/workbench.js",
            "/ui/views/storage.js",
            "/ui/views/keyvault.js",
            "/ui/views/servicebus.js",
            "/ui/views/entra.js",
            "/ui/views/registry.js",
            "/ui/views/azforge.js",
        ] {
            let found = asset(path);
            assert!(found.is_some(), "missing {path}");
            assert_eq!(found.map(|entry| entry.path), Some(path));
        }
        for missing in [
            "/",
            "/ui/missing.js",
            "/ui/app.js/",
            "/ui/views/evil.js",
            "/status",
            "",
        ] {
            assert!(asset(missing).is_none(), "unexpected match for {missing}");
        }
    }

    #[test]
    fn static_assets_are_embedded_verbatim_without_a_build_step() -> std::io::Result<()> {
        use std::{fs, path::Path};

        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        for file in ["build.rs", "package.json", "assets/package.json"] {
            assert!(
                !root.join(file).exists(),
                "unexpected UI build input: {file}"
            );
        }
        let assets = root.join("assets");
        let mut dirs = vec![assets.clone()];
        let mut count = 0;
        let mut total = 0;
        while let Some(dir) = dirs.pop() {
            for entry in fs::read_dir(dir)? {
                let entry = entry?;
                if entry.file_type()?.is_dir() {
                    dirs.push(entry.path());
                    continue;
                }
                let path = entry.path();
                let relative = path.strip_prefix(&assets).map_err(std::io::Error::other)?;
                let route = match relative.to_str() {
                    Some("index.html") => "/ui".to_string(),
                    _ => format!("/ui/{}", relative.to_string_lossy().replace('\\', "/")),
                };
                let bytes = fs::read(path)?;
                let embedded = asset(&route)
                    .map(|file| file.body.as_bytes())
                    .or_else(|| binary_asset(&route).map(|file| file.bytes));
                assert!(
                    embedded == Some(bytes.as_slice()),
                    "{route} is not embedded verbatim"
                );
                println!("{route}: {} bytes", bytes.len());
                count += 1;
                total += bytes.len();
            }
        }
        println!("Embedded UI: {total} bytes");
        assert_eq!(count + 1, ASSETS.len() + BINARY_ASSETS.len()); // /ui/ alias
        Ok(())
    }

    #[test]
    fn binary_logo_asset_is_valid_png() {
        let logo = binary_asset("/ui/logo.png");
        assert!(logo.is_some(), "missing /ui/logo.png");
        if let Some(logo) = logo {
            assert_eq!(logo.content_type, "image/png");
            assert!(logo.bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
        }
        assert!(binary_asset("/ui/missing.png").is_none());
    }

    #[test]
    fn assets_reference_no_other_origin() {
        for entry in ASSETS.iter().filter(|e| e.path != "/ui/") {
            assert!(
                !entry.body.contains("://"),
                "{} names an absolute URL",
                entry.path
            );
            assert!(
                !entry.body.contains("@import"),
                "{} imports a stylesheet",
                entry.path
            );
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
    fn script_calls_documented_admin_paths_and_forbids_unsafe_sinks() {
        let all_js: String = ASSETS
            .iter()
            .filter(|e| e.content_type == JAVASCRIPT)
            .map(|e| e.body)
            .collect::<Vec<_>>()
            .join("\n");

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
            paths::FLEET,
            paths::TRACES,
            paths::EXPLORE_PREFIX,
        ] {
            assert!(all_js.contains(&format!("\"{path}\"")), "missing {path}");
        }
        assert!(all_js.contains(&format!("\"{}\"", crate::MUTATION_HEADER)));

        for entry in ASSETS.iter().filter(|e| e.content_type == JAVASCRIPT) {
            for line in entry.body.lines().map(str::trim) {
                if let Some((_, module)) = line.split_once(" from \"")
                    && (line.starts_with("import ") || line.starts_with('}'))
                {
                    let target = module.trim_end_matches("\";");
                    let dir = entry.path.rsplit_once('/').map_or("", |(dir, _)| dir);
                    assert!(
                        target.starts_with("./")
                            && asset(&format!("{dir}/{}", &target[2..])).is_some(),
                        "{} imports a non-embedded module: {target}",
                        entry.path
                    );
                }
            }
            for forbidden in [
                "innerHTML",
                "outerHTML",
                "insertAdjacentHTML",
                "document.write",
                "eval(",
                "new Function",
                "sessionStorage",
            ] {
                assert!(
                    !entry.body.contains(forbidden),
                    "{} contains forbidden sink {forbidden}",
                    entry.path
                );
            }
            if entry.path != "/ui/app.js" {
                assert!(
                    !entry.body.contains("localStorage"),
                    "{} must not touch localStorage (reserved strictly for theme preference in app.js)",
                    entry.path
                );
            }
        }
    }
}
