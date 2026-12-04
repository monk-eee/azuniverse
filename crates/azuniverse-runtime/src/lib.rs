//! Shared process plumbing for the `az*` emulator family.
//!
//! - [`RuntimeArgs`] and [`RuntimeCommand`]: the shared `clap` flags and
//!   operational subcommands, with [`validate_bind_safety`] keeping
//!   test-clock and fault-injection features on loopback.
//! - [`Admin`], [`bind_admin`] and [`serve_admin`]: the admin listener with
//!   `/healthz`, `/readyz`, `/status`, optional `/metrics` and product routes.
//! - [`Shutdown`] and [`shutdown_on_signal`]: graceful, testable shutdown.
//! - [`init_logging`]: JSON or text `tracing` output to stderr or a file.
//! - [`admin_get`]: the blocking client a `status` command uses.
//! - [`boot`], [`exec`] and [`health`]: Azuifer v0.4.0's Microsoft Oxidizer
//!   runtime spine (ADR-0078): an `arty` + `arty_tokio` bootstrap with the
//!   Seismograph monitor off, `anyspawn` task spawning, and a
//!   `process_health`-shaped component registry behind `/healthz`, `/readyz`
//!   and `/status`.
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
//! `health.rs`, `server.rs` and `telemetry.rs` (`MIT OR Apache-2.0`).

mod admin;
pub mod boot;
mod cli;
mod client;
pub mod exec;
pub mod health;
mod logging;
mod shutdown;

pub use admin::{Admin, MetricsRenderer, Readiness, StatusFields, bind_admin, serve_admin};
pub use cli::{
    ConfigError, ConformanceCommand, ConformanceFormat, RuntimeArgs, RuntimeCommand, RuntimeConfig,
    RuntimeDefaults, ServeArgs, StatusArgs, TestClockSetting, validate_bind_safety,
};
pub use client::{AdminResponse, ClientError, MAX_ADMIN_RESPONSE_BYTES, admin_get, format_uptime};
pub use health::{ComponentReport, HealthProbe, HealthRegistry, HealthReport, HealthStatus};
pub use logging::{LogFormat, LogSettings, LoggingError, init_logging};
pub use shutdown::{Shutdown, shutdown_on_signal};
pub use tracing_subscriber::filter::LevelFilter;
pub use {anyspawn, fundle, ohno, rallocator, seismograph};
