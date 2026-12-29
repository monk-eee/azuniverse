//! Shared process plumbing for the `az*` emulator family.
//!
//! - [`RuntimeArgs`] and [`RuntimeCommand`]: the shared `clap` flags and
//!   operational subcommands, with [`validate_bind_safety`] keeping
//!   test-clock and fault-injection features on loopback.
//! - [`AdminAccess`]: which `Host` and `Origin` an admin listener answers,
//!   with the shared `--allow-admin-host` flag in [`AdminAccessArgs`].
//! - [`AdminAuth`] and [`AdminToken`]: the bearer token every admin route
//!   except `/healthz` and `/readyz` requires, from
//!   [`RuntimeConfig::load_admin_token`].
//! - [`TestClockRoutes`]: the shared `/clock` admin routes behind
//!   `--test-clock`, with or without `axum`.
//! - [`DataHosts`] and [`PageOrigin`]: which `Host` names a data listener
//!   answers, and which web page a request came from. Products opt in.
//! - [`Shutdown`] and [`shutdown_on_signal`]: graceful, testable shutdown.
//! - [`init_logging`]: JSON or text `tracing` output to stderr or a file, which
//!   never waits for whoever reads it. [`LogWriter`] is the same without `tracing`.
//! - [`prepare_data_dir`], [`write_private_file`] and [`keep_database_private`]: a data
//!   folder, keys and databases that other users of this computer can't open.
//! - [`AdminClient`]: the blocking client a `status` command uses, with the
//!   token; [`admin_get`] for the open probes.
//! - [`boot`], [`exec`], [`ArtyExecutor`], [`health`] and [`Readiness`]:
//!   thread-per-core `arty` execution with a 1-thread passive Tokio reactor
//!   (Azuifer ADR-0082), opt-in Seismograph monitor, `anyspawn` task spawning,
//!   and component health probes.
//! - [`OperationId`], [`Unsupported`] and [`UnmatchedFallback`]: a stable name for
//!   each product operation, and a refusal that names the operation, never
//!   succeeds, and uses the product's own error body (ADR-0024).
//! - [`PanicGuard`]: keeps the product running after a panic in one request or
//!   connection. Products opt in once their locks and clean-up are safe.
//! - Feature `axum` (enabled by default): [`Admin`], [`bind_admin`],
//!   [`serve_admin`], [`Peer`], and [`serve_arty`] for `arty`-powered
//!   Hyper/Axum HTTP serving. Non-`axum` emulators can disable default
//!   features to use the runtime spine without pulling in `axum`.
//!
//! The Oxidizer crates are re-exported so binaries pin the same versions:
//! use `azuniverse_runtime::rallocator::rallocator!(backend = dynamic,
//! default = system);` in a product's `main.rs` (safe under
//! `forbid(unsafe_code)`; keep `default = system`, see Azuifer ADR-0078).
//! The `#[fundle::bundle]` and `#[ohno::error]` attribute macros expand to
//! `::fundle`/`::ohno` paths, so a product using them must also depend on
//! those crates directly, at the same workspace versions.
//!
//! The crate contains no Azure service semantics. Behavior is extracted from
//! Azuifer's `admin.rs`, `boot.rs`, `commands.rs`, `config.rs`, `exec.rs`,
//! `health.rs`, `serve_arty.rs`, `server.rs` and `telemetry.rs`
//! (`MIT OR Apache-2.0`).

#[cfg(feature = "axum")]
mod admin;
mod admin_access;
mod admin_token;
mod blocking;
pub mod boot;
mod cli;
mod client;
mod clock_routes;
mod data_hosts;
pub mod exec;
pub mod health;
mod log_writer;
mod logging;
mod page_origin;
mod panics;
mod private_files;
mod refusal;
#[cfg(feature = "axum")]
mod serve_arty;
mod shutdown;
mod threads;
#[cfg(feature = "tls")]
mod tls_listener;
mod unsupported;

#[cfg(feature = "axum")]
pub use admin::{
    Admin, MetricsRenderer, StatusFields, bind_admin, serve_admin, serve_admin_guarded,
};
pub use admin_access::{AdminAccess, AdminAccessArgs, AdminRefusal, AllowedHost, InvalidHost};
pub use admin_token::{
    ADMIN_TOKEN_FILE, ADMIN_TOKEN_PREFIX, AdminAuth, AdminToken, AdminTokenError, AdminTokenSource,
    AdminUnauthorized, InvalidAdminToken, OPEN_ADMIN_PATHS,
};
pub use boot::{BootOptions, DEFAULT_BLOCKING_THREADS};
pub use cli::{
    AdminBind, ConfigError, ConformanceCommand, ConformanceFormat, ProductEnv, RuntimeArgs,
    RuntimeCommand, RuntimeConfig, RuntimeDefaults, ServeArgs, StatusArgs, TestClockSetting,
    validate_bind_safety,
};
pub use client::{
    AdminClient, AdminResponse, ClientError, MAX_ADMIN_RESPONSE_BYTES, admin_get, format_uptime,
};
pub use clock_routes::TestClockRoutes;
pub use data_hosts::{DataHosts, UnknownHost};
pub use exec::ArtyExecutor;
pub use health::{
    ComponentReport, HealthProbe, HealthRegistry, HealthReport, HealthStatus, Readiness,
};
pub use log_writer::{DroppedLines, LogWriter};
pub use logging::{LogFormat, LogSettings, LoggingError, drain_log, init_logging, print_error};
pub use page_origin::{InvalidOrigin, PageOrigin, WebOrigin};
pub use panics::{
    CarriedRequest, CaughtPanic, PanicGuard, Panicked, carry_request, set_request_id,
};
pub use private_files::{
    NotPrivate, create_private_temp_dir, keep_database_private, keep_private, keep_private_or_warn,
    prepare_data_dir, write_new_private_file, write_private_file, write_public_file,
};
pub use refusal::discard_body;
#[cfg(feature = "axum")]
pub use serve_arty::{ConnectionDrain, Peer, serve_arty, serve_arty_guarded};
pub use shutdown::{Shutdown, shutdown_on_signal};
#[cfg(feature = "tls")]
pub use tls_listener::{TlsConnection, TlsListener};
pub use tracing_subscriber::filter::LevelFilter;
pub use unsupported::{
    ErrorBody, ErrorEnvelope, InvalidOperationIds, MAX_NAMED_PATH_CHARS, OperationId, Requested,
    UnmatchedFallback, Unsupported, UnsupportedStatus, check_operation_ids,
};
pub use {anyspawn, arty, fundle, ohno, rallocator, seismograph};
