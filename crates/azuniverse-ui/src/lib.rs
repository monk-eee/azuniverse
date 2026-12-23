//! Embedded admin web UI served under `/ui` on the admin port.
//!
//! The UI is static HTML, CSS and JavaScript compiled into the binary; it needs
//! no Node runtime and loads nothing from another origin. It only calls the
//! public admin API listed in [`paths`], so anything it does a script can do.
//! A panel whose route the host does not serve reports that it is unavailable.
//!
//! Transport-agnostic callers (such as `arty` + `routerama` hosts) can depend on
//! this crate with `default-features = false, features = ["ui"]` and use
//! [`asset`], [`ASSETS`], [`SECURITY_HEADERS`], [`validate_bind`], and
//! [`validate_host`] without pulling in `axum`.
//!
//! When the `axum` feature is enabled, [`router`] builds an `axum::Router` that
//! refuses a non-loopback admin bind address unless [`UiOptions::allow_remote`]
//! is set (`--ui-allow-remote`). While remote access is off, asset requests must
//! also name a loopback host, which blocks DNS rebinding through a hostile page.

#[cfg(feature = "ui")]
mod assets;
mod guard;

use std::{error::Error, fmt, net::SocketAddr};

#[cfg(feature = "axum")]
use axum::Router;

#[cfg(feature = "ui")]
#[allow(deprecated)] // Keep the historical constant importable for existing consumers.
pub use assets::{
    ASSETS, Asset, BINARY_ASSETS, BinaryAsset, MAX_ASSET_BUDGET_BYTES, asset, binary_asset,
};
pub use guard::{is_loopback_host, validate_host};

/// Same-origin only: no inline script or style, no framing, no external fetches.
pub const CONTENT_SECURITY_POLICY: &str = "default-src 'none'; script-src 'self'; \
     style-src 'self'; connect-src 'self'; img-src 'self'; base-uri 'none'; \
     form-action 'none'; frame-ancestors 'none'";

/// Security headers that every UI asset or denial response must carry.
pub const SECURITY_HEADERS: &[(&str, &str)] = &[
    ("content-security-policy", CONTENT_SECURITY_POLICY),
    ("x-content-type-options", "nosniff"),
    ("x-frame-options", "DENY"),
    ("referrer-policy", "no-referrer"),
    ("cache-control", "no-store"),
    ("cross-origin-opener-policy", "same-origin"),
    ("cross-origin-resource-policy", "same-origin"),
];

/// `Content-Type` header for the `403 Forbidden` response returned on rejected `Host` headers.
pub const FORBIDDEN_CONTENT_TYPE: &str = "text/plain; charset=utf-8";

/// Response body for the `403 Forbidden` response returned on rejected `Host` headers.
pub const FORBIDDEN_BODY: &str = "The Workbench only accepts loopback names and addresses by default.\n\
    Open /ui using 127.0.0.1, or add --ui-allow-remote to the azuniverse host command.\n\
    Example (replace workbench.test with a name you trust):\n\
    azuniverse serve --allow-admin-host workbench.test --ui-allow-remote\n";

/// Admin API paths the UI calls, relative to the admin origin.
///
/// The host implements them; none are served by this crate.
pub mod paths {
    /// `GET`: product name and version shown in the header.
    pub const STATUS: &str = "/status";
    /// `GET ?service=&status=&path_prefix=&limit=`: a redacted request log report.
    pub const REQUESTS: &str = "/requests";
    /// `GET`: the current clock state.
    pub const CLOCK: &str = "/clock";
    /// `POST ?at=<RFC 3339 instant>`.
    pub const CLOCK_SET: &str = "/clock/set";
    /// `POST ?by=<ISO-8601 duration>`.
    pub const CLOCK_ADVANCE: &str = "/clock/advance";
    /// `POST`.
    pub const CLOCK_FREEZE: &str = "/clock/freeze";
    /// `POST`.
    pub const CLOCK_RESUME: &str = "/clock/resume";
    /// `GET` lists rules, `POST` adds a JSON rule, `DELETE /faults/{id}` turns one off.
    pub const FAULTS: &str = "/faults";
    /// `GET` lists, `POST {"name": ...}` snapshots, `POST /checkpoints/{name}/restore` restores.
    pub const CHECKPOINTS: &str = "/checkpoints";
    /// `GET`: the public discovery snapshot. Connection-string values are never included.
    pub const SERVICES: &str = "/discovery/services";
    /// `GET`: unified fleet health, discovery, clock, and fault summary for the modern UI.
    pub const FLEET: &str = "/ui/api/fleet";
    /// `POST`: opt-in loopback discovery probe for local emulators running on default ports.
    pub const FLEET_DISCOVER: &str = "/ui/api/fleet/discover";
    /// `GET ?product=&status_class=&method=&path_prefix=&limit=`: merged redacted trace stream.
    pub const TRACES: &str = "/ui/api/traces";
    /// Base path for the loopback-only protocol explorer proxy (`/ui/api/explore/{service}/{*path}`).
    pub const EXPLORE_PREFIX: &str = "/ui/api/explore";
}

/// Header the UI sends on every mutating request, always with a JSON content type.
///
/// Browsers cannot attach it to a cross-site form post without a CORS
/// preflight, so hosts should require it on mutating admin routes.
pub const MUTATION_HEADER: &str = "x-azuniverse-ui";

/// How the UI may be reached.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UiOptions {
    /// Serve on a non-loopback admin address and accept any `Host` header.
    pub allow_remote: bool,
}

/// The UI cannot be mounted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiError {
    /// The admin port is bound to a non-loopback address without remote opt-in.
    RemoteBind {
        /// The refused admin address.
        addr: SocketAddr,
    },
    /// The crate was built without the `ui` feature.
    Disabled,
}

impl fmt::Display for UiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RemoteBind { addr } => write!(
                f,
                "refusing to serve /ui on non-loopback admin address {addr}; \
                 pass --ui-allow-remote to opt in"
            ),
            Self::Disabled => f.write_str("the UI was not built; enable the `ui` feature"),
        }
    }
}

impl Error for UiError {}

/// Validates that `admin_bind` is permitted under `options`.
///
/// # Errors
///
/// Returns [`UiError::RemoteBind`] for a non-loopback (including unspecified)
/// address without [`UiOptions::allow_remote`].
pub fn validate_bind(admin_bind: SocketAddr, options: UiOptions) -> Result<(), UiError> {
    if !options.allow_remote && !admin_bind.ip().is_loopback() {
        return Err(UiError::RemoteBind { addr: admin_bind });
    }
    Ok(())
}

/// Routes for `/ui`, `/ui/` and its assets, to merge into the admin router
/// (for example with `azuniverse-runtime`'s `AdminServer::with_routes`).
///
/// `admin_bind` is the address the admin listener is bound to.
///
/// # Errors
///
/// [`UiError::RemoteBind`] for a non-loopback (including unspecified) address
/// without [`UiOptions::allow_remote`], and [`UiError::Disabled`] without the
/// `ui` feature.
#[cfg(feature = "axum")]
pub fn router(admin_bind: SocketAddr, options: UiOptions) -> Result<Router, UiError> {
    validate_bind(admin_bind, options)?;
    build(options)
}

#[cfg(all(feature = "ui", feature = "axum"))]
fn build(options: UiOptions) -> Result<Router, UiError> {
    Ok(assets::routes(options))
}

#[cfg(all(not(feature = "ui"), feature = "axum"))]
fn build(_options: UiOptions) -> Result<Router, UiError> {
    Err(UiError::Disabled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    #[test]
    fn non_loopback_binds_need_remote_opt_in() {
        for addr in [
            SocketAddr::from((Ipv4Addr::UNSPECIFIED, 7000)),
            SocketAddr::from((Ipv4Addr::new(192, 168, 1, 10), 7000)),
            SocketAddr::from((Ipv6Addr::UNSPECIFIED, 7000)),
        ] {
            assert_eq!(
                validate_bind(addr, UiOptions::default()),
                Err(UiError::RemoteBind { addr })
            );
            #[cfg(feature = "axum")]
            assert_eq!(
                router(addr, UiOptions::default()).err(),
                Some(UiError::RemoteBind { addr })
            );
        }
    }

    #[test]
    fn remote_refusal_names_the_opt_in_flag() {
        let addr = SocketAddr::from((Ipv4Addr::UNSPECIFIED, 7000));
        let message = UiError::RemoteBind { addr }.to_string();
        assert!(message.contains("0.0.0.0:7000"), "{message}");
        assert!(message.contains("--ui-allow-remote"), "{message}");
    }

    #[cfg(all(feature = "ui", feature = "axum"))]
    #[test]
    fn loopback_binds_and_remote_opt_in_mount() {
        let remote = UiOptions { allow_remote: true };
        assert!(
            router(
                SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
                UiOptions::default()
            )
            .is_ok()
        );
        assert!(
            router(
                SocketAddr::from((Ipv6Addr::LOCALHOST, 0)),
                UiOptions::default()
            )
            .is_ok()
        );
        assert!(router(SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)), remote).is_ok());
    }

    #[cfg(all(not(feature = "ui"), feature = "axum"))]
    #[test]
    fn without_the_feature_mounting_reports_disabled() {
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
        assert_eq!(
            router(addr, UiOptions::default()).err(),
            Some(UiError::Disabled)
        );
    }
}
