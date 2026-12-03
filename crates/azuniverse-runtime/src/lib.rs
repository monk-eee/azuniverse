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
//!
//! The crate contains no Azure service semantics. Behavior is extracted from
//! Azuifer's `admin.rs`, `commands.rs`, `config.rs`, `server.rs` and
//! `telemetry.rs` (`MIT OR Apache-2.0`).

mod admin;
mod cli;
mod client;
mod logging;
mod shutdown;

pub use admin::{Admin, MetricsRenderer, Readiness, StatusFields, bind_admin, serve_admin};
pub use cli::{
    ConfigError, ConformanceCommand, ConformanceFormat, RuntimeArgs, RuntimeCommand, RuntimeConfig,
    RuntimeDefaults, ServeArgs, StatusArgs, TestClockSetting, validate_bind_safety,
};
pub use client::{AdminResponse, ClientError, MAX_ADMIN_RESPONSE_BYTES, admin_get, format_uptime};
pub use logging::{LogFormat, LogSettings, LoggingError, init_logging};
pub use shutdown::{Shutdown, shutdown_on_signal};
pub use tracing_subscriber::filter::LevelFilter;
