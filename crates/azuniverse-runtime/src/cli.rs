use std::fmt;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::time::SystemTime;

use azuniverse_clock::{ParseError, TestClock, parse_instant};
use clap::{Args, Subcommand, ValueEnum};

use crate::logging::{LogFormat, LogSettings};

/// Flags shared by every product, with the same meaning everywhere.
///
/// Fields are `None` when absent so a product can layer a configuration file
/// beneath the command line before calling [`Self::resolve`]. Flatten this
/// into the product's parser; products add environment variables or
/// product-specific help with [`clap::Command::mut_arg`].
#[derive(Args, Debug, Clone, Default, PartialEq, Eq)]
pub struct RuntimeArgs {
    /// Listener address; loopback (127.0.0.1) unless set explicitly.
    #[arg(long, global = true)]
    pub bind: Option<IpAddr>,
    /// Admin listener port; 0 picks an ephemeral port.
    #[arg(long, global = true)]
    pub admin_port: Option<u16>,
    /// Data directory for persistent state.
    #[arg(long, global = true)]
    pub location: Option<PathBuf>,
    /// Keep all state in memory instead of under the location.
    #[arg(long, global = true, num_args = 0..=1, require_equals = true, default_missing_value = "true")]
    pub in_memory: Option<bool>,
    /// Enable the controllable clock; `--test-clock=<RFC 3339>` starts it frozen (loopback only).
    #[arg(
        long,
        global = true,
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "true",
        value_name = "ISO8601",
        value_parser = parse_test_clock
    )]
    pub test_clock: Option<TestClockSetting>,
    /// Enable opt-in deterministic fault injection (loopback only).
    #[arg(long, global = true, num_args = 0..=1, require_equals = true, default_missing_value = "true")]
    pub fault_injection: Option<bool>,
    /// Seed for reproducible fault injection.
    #[arg(long, global = true)]
    pub fault_seed: Option<u64>,
    /// Seed file of startup resources to apply idempotently.
    #[arg(long, global = true, value_name = "PATH")]
    pub seed: Option<PathBuf>,
    /// Log line format.
    #[arg(long, global = true, value_enum)]
    pub log_format: Option<LogFormat>,
    /// Append logs to this file instead of writing them to standard error.
    #[arg(long, global = true)]
    pub log_file: Option<PathBuf>,
    /// Enable the local Seismograph diagnostics endpoint for runtime profiling.
    #[arg(
        long,
        global = true,
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "true"
    )]
    pub seismograph_monitor: Option<bool>,
}

/// Product-specific defaults applied by [`RuntimeArgs::resolve`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeDefaults {
    /// The product's registered admin port.
    pub admin_port: u16,
    /// Data directory used when neither `--location` nor `--in-memory` is given.
    pub location: PathBuf,
}

/// Validated shared settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeConfig {
    /// Address every product listener binds unless the product overrides it.
    pub bind: IpAddr,
    /// Admin listener address.
    pub admin_addr: SocketAddr,
    /// Data directory, or `None` when state is in memory.
    pub location: Option<PathBuf>,
    /// Test-clock mode.
    pub test_clock: TestClockSetting,
    /// Whether fault injection is enabled.
    pub fault_injection: bool,
    /// Fault-injection seed, if given.
    pub fault_seed: Option<u64>,
    /// Seed file, if given.
    pub seed: Option<PathBuf>,
    /// Logging settings for [`crate::init_logging`].
    pub log: LogSettings,
    /// Whether the local Seismograph diagnostics endpoint is enabled.
    pub seismograph_monitor: bool,
}

impl RuntimeArgs {
    /// Applies defaults and checks [`validate_bind_safety`] for the shared
    /// bind address. Products with extra listeners call
    /// [`validate_bind_safety`] again with all of their addresses.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError`] when a loopback-only feature is enabled on a
    /// non-loopback bind.
    pub fn resolve(self, defaults: &RuntimeDefaults) -> Result<RuntimeConfig, ConfigError> {
        let bind = self.bind.unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
        let admin_addr = SocketAddr::new(bind, self.admin_port.unwrap_or(defaults.admin_port));
        let location = if self.in_memory.unwrap_or(false) {
            None
        } else {
            Some(self.location.unwrap_or_else(|| defaults.location.clone()))
        };
        let test_clock = self.test_clock.unwrap_or_default();
        let fault_injection = self.fault_injection.unwrap_or(false);
        validate_bind_safety(
            &[bind, admin_addr.ip()],
            test_clock.is_enabled(),
            fault_injection,
        )?;
        Ok(RuntimeConfig {
            bind,
            admin_addr,
            location,
            test_clock,
            fault_injection,
            fault_seed: self.fault_seed,
            seed: self.seed,
            log: LogSettings {
                format: self.log_format.unwrap_or_default(),
                file: self.log_file,
                ..LogSettings::default()
            },
            seismograph_monitor: self.seismograph_monitor.unwrap_or(false),
        })
    }
}

/// Refuses loopback-only development features when any listener is not
/// loopback. A non-loopback bind is never a default; it must be explicit.
///
/// # Errors
///
/// Returns [`ConfigError::RequiresLoopback`] naming the first offending flag.
pub fn validate_bind_safety(
    listeners: &[IpAddr],
    test_clock: bool,
    fault_injection: bool,
) -> Result<(), ConfigError> {
    let all_loopback = listeners.iter().all(IpAddr::is_loopback);
    if test_clock && !all_loopback {
        return Err(ConfigError::RequiresLoopback {
            flag: "--test-clock",
        });
    }
    if fault_injection && !all_loopback {
        return Err(ConfigError::RequiresLoopback {
            flag: "--fault-injection",
        });
    }
    Ok(())
}

/// Shared settings are invalid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConfigError {
    /// A loopback-only flag was enabled with a non-loopback listener.
    RequiresLoopback {
        /// The flag, such as `"--test-clock"`.
        flag: &'static str,
    },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RequiresLoopback { flag } => write!(f, "{flag} requires loopback binding"),
        }
    }
}

impl std::error::Error for ConfigError {}

/// The `--test-clock` mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TestClockSetting {
    /// Real time only (no flag, or `--test-clock=false`).
    #[default]
    Off,
    /// A controllable clock that starts at system time (`--test-clock`).
    Running,
    /// A controllable clock frozen at an instant (`--test-clock=<RFC 3339>`).
    FrozenAt(SystemTime),
}

impl TestClockSetting {
    /// Whether a controllable clock is enabled.
    pub fn is_enabled(&self) -> bool {
        !matches!(self, Self::Off)
    }

    /// The controllable clock for this mode, or `None` when off.
    pub fn to_clock(&self) -> Option<TestClock> {
        match self {
            Self::Off => None,
            Self::Running => Some(TestClock::new_system()),
            Self::FrozenAt(at) => Some(TestClock::frozen(*at)),
        }
    }
}

fn parse_test_clock(value: &str) -> Result<TestClockSetting, ParseError> {
    match value {
        "true" => Ok(TestClockSetting::Running),
        "false" => Ok(TestClockSetting::Off),
        instant => parse_instant(instant).map(TestClockSetting::FrozenAt),
    }
}

/// The shared operational subcommands. Flatten into a product's command enum
/// with `#[command(flatten)]`; the product implements each one.
#[derive(Subcommand, Debug, Clone, PartialEq, Eq)]
pub enum RuntimeCommand {
    Serve(ServeArgs),
    /// Show the status of a running instance.
    Status(StatusArgs),
    /// Diagnose configuration, ports, and the data directory.
    Doctor,
    /// Delete all emulator state under the storage location.
    Reset {
        /// Confirm the deletion.
        #[arg(long)]
        yes: bool,
    },
    Conformance {
        #[command(subcommand)]
        command: ConformanceCommand,
    },
}

/// `serve` options.
#[derive(Args, Debug, Clone, Default, PartialEq, Eq)]
pub struct ServeArgs {
    /// Gracefully stop when the supervising process closes standard input.
    #[arg(long)]
    pub shutdown_on_stdin_eof: bool,
}

/// `status` options.
#[derive(Args, Debug, Clone, Default, PartialEq, Eq)]
pub struct StatusArgs {
    /// Admin URL of the running instance; products supply the default.
    #[arg(long)]
    pub admin_url: Option<String>,
    /// Print the raw JSON from the admin `/status` endpoint.
    #[arg(long, conflicts_with = "ready")]
    pub json: bool,
    /// Exit successfully only when the readiness endpoint reports ready; prints nothing.
    #[arg(long)]
    pub ready: bool,
}

/// `conformance` subcommands.
#[derive(Subcommand, Debug, Clone, PartialEq, Eq)]
pub enum ConformanceCommand {
    Export {
        #[arg(long, value_enum, default_value = "json")]
        format: ConformanceFormat,
    },
}

/// `conformance export` output format.
#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConformanceFormat {
    Json,
    Markdown,
}

#[cfg(test)]
#[path = "cli_tests.rs"]
mod tests;
