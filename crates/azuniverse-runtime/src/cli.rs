use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;
use std::time::SystemTime;

use azuniverse_clock::{ParseError, TestClock, parse_instant};
use clap::{Args, Subcommand, ValueEnum};

use crate::admin_token::{
    ADMIN_TOKEN_FILE, AdminAuth, AdminToken, AdminTokenError, AdminTokenSource, product_variable,
};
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
    /// Admin listener address with a non-loopback --bind: 127.0.0.1 (loopback, the default) or the --bind address (same).
    #[arg(long, global = true, value_enum)]
    pub admin_bind: Option<AdminBind>,
    /// File holding the admin API token; without it, the token is generated into the data folder.
    #[arg(long, global = true, value_name = "PATH")]
    pub admin_token_file: Option<PathBuf>,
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

/// Where the admin listener goes when `--bind` isn't loopback (ADR-0018).
#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdminBind {
    /// `127.0.0.1`, so only this machine reaches the admin API.
    Loopback,
    /// The `--bind` address, so the admin API is as reachable as the data API.
    Same,
}

impl AdminBind {
    fn parse_variable(value: &str) -> Option<Self> {
        match value {
            "loopback" => Some(Self::Loopback),
            "same" => Some(Self::Same),
            _ => None,
        }
    }
}

/// Product-specific defaults applied by [`RuntimeArgs::resolve`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeDefaults {
    /// The product's name, such as `azcrate`. Its variables start with it in
    /// capitals: `AZCRATE_ADMIN_BIND`, `AZCRATE_ADMIN_TOKEN` and
    /// `AZCRATE_ADMIN_TOKEN_FILE`.
    pub product: &'static str,
    /// The product's registered admin port.
    pub admin_port: u16,
    /// Data directory used when neither `--location` nor `--in-memory` is given.
    pub location: PathBuf,
}

/// The shared variables of one product, read once at start.
///
/// [`RuntimeArgs::resolve`] reads them from the process. Tests build them with
/// [`Self::from_pairs`] and call [`RuntimeArgs::resolve_in`]. `Debug` shows
/// only the names, never a token.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct ProductEnv {
    values: BTreeMap<String, OsString>,
}

impl ProductEnv {
    /// The suffixes of the shared variables.
    pub const SUFFIXES: [&'static str; 3] = ["ADMIN_BIND", "ADMIN_TOKEN", "ADMIN_TOKEN_FILE"];

    /// Reads `<PRODUCT>_ADMIN_BIND`, `<PRODUCT>_ADMIN_TOKEN` and
    /// `<PRODUCT>_ADMIN_TOKEN_FILE` from this process.
    #[expect(
        clippy::disallowed_methods,
        reason = "the CLI startup seam reads the product's own admin variables once"
    )]
    pub fn from_process(product: &str) -> Self {
        Self::from_pairs(Self::SUFFIXES.iter().filter_map(|suffix| {
            let name = product_variable(product, suffix);
            std::env::var_os(&name).map(|value| (name, value))
        }))
    }

    /// Exactly these variables, for tests.
    pub fn from_pairs(
        pairs: impl IntoIterator<Item = (impl Into<String>, impl Into<OsString>)>,
    ) -> Self {
        Self {
            values: pairs
                .into_iter()
                .map(|(name, value)| (name.into(), value.into()))
                .collect(),
        }
    }

    /// The value, or `None` when it is unset.
    fn get(&self, name: &str, expected: &'static str) -> Result<Option<&str>, ConfigError> {
        match self.values.get(name) {
            None => Ok(None),
            Some(value) => value
                .to_str()
                .map(Some)
                .ok_or_else(|| ConfigError::InvalidVariable {
                    name: name.to_owned(),
                    expected,
                }),
        }
    }
}

impl fmt::Debug for ProductEnv {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_set().entries(self.values.keys()).finish()
    }
}

/// Validated shared settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeConfig {
    /// The product's name, from [`RuntimeDefaults::product`].
    pub product: String,
    /// Address every product listener binds unless the product overrides it.
    pub bind: IpAddr,
    /// Admin listener address.
    pub admin_addr: SocketAddr,
    /// The `--admin-bind` choice from the flag or the variable, or `None` when
    /// the user made none and the default applies.
    pub admin_bind: Option<AdminBind>,
    /// Where the admin token comes from.
    pub admin_token: AdminTokenSource,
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
    /// Fills unset flags from the product's variables in this process, applies
    /// defaults and checks [`validate_bind_safety`] for the shared bind and
    /// admin addresses. Products with extra listeners call
    /// [`validate_bind_safety`] again with all of their addresses.
    ///
    /// A flag wins over its variable. A product that reads a configuration
    /// file fills only the fields that are still `None` after
    /// [`Self::with_env`], so the order is flag, variable, file.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError`] when a loopback-only feature is enabled on a
    /// non-loopback listener, or when a variable is invalid.
    pub fn resolve(self, defaults: &RuntimeDefaults) -> Result<RuntimeConfig, ConfigError> {
        self.resolve_in(defaults, &ProductEnv::from_process(defaults.product))
    }

    /// Fills the flags that are unset from `env`: `--admin-bind` from
    /// `<PRODUCT>_ADMIN_BIND`. The token variables have no flag of their own
    /// and are read by [`Self::resolve_in`].
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::InvalidVariable`] naming the variable.
    pub fn with_env(mut self, product: &str, env: &ProductEnv) -> Result<Self, ConfigError> {
        if self.admin_bind.is_none() {
            let name = product_variable(product, "ADMIN_BIND");
            let expected = "loopback or same";
            if let Some(value) = env.get(&name, expected)? {
                self.admin_bind = Some(AdminBind::parse_variable(value).ok_or(
                    ConfigError::InvalidVariable {
                        name: name.clone(),
                        expected,
                    },
                )?);
            }
        }
        Ok(self)
    }

    /// Like [`Self::resolve`], with the variables in `env` instead of the
    /// process's.
    ///
    /// # Errors
    ///
    /// As [`Self::resolve`].
    pub fn resolve_in(
        self,
        defaults: &RuntimeDefaults,
        env: &ProductEnv,
    ) -> Result<RuntimeConfig, ConfigError> {
        let product = defaults.product;
        let args = self.with_env(product, env)?;
        let bind = args.bind.unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
        let admin_ip = match args.admin_bind {
            _ if bind.is_loopback() => bind,
            Some(AdminBind::Same) => bind,
            Some(AdminBind::Loopback) | None => IpAddr::V4(Ipv4Addr::LOCALHOST),
        };
        let admin_addr = SocketAddr::new(admin_ip, args.admin_port.unwrap_or(defaults.admin_port));
        let admin_token = token_source(product, args.admin_token_file, env)?;
        let location = if args.in_memory.unwrap_or(false) {
            None
        } else {
            Some(args.location.unwrap_or_else(|| defaults.location.clone()))
        };
        let test_clock = args.test_clock.unwrap_or_default();
        let fault_injection = args.fault_injection.unwrap_or(false);
        validate_bind_safety(
            &[bind, admin_addr.ip()],
            test_clock.is_enabled(),
            fault_injection,
        )?;
        Ok(RuntimeConfig {
            product: product.to_owned(),
            bind,
            admin_addr,
            admin_bind: args.admin_bind,
            admin_token,
            location,
            test_clock,
            fault_injection,
            fault_seed: args.fault_seed,
            seed: args.seed,
            log: LogSettings {
                format: args.log_format.unwrap_or_default(),
                file: args.log_file,
                ..LogSettings::default()
            },
            seismograph_monitor: args.seismograph_monitor.unwrap_or(false),
        })
    }
}

/// The flag wins; the two variables together are a mistake, because neither
/// would obviously win.
fn token_source(
    product: &str,
    flag: Option<PathBuf>,
    env: &ProductEnv,
) -> Result<AdminTokenSource, ConfigError> {
    if let Some(path) = flag {
        return Ok(AdminTokenSource::File(path));
    }
    let value_name = product_variable(product, "ADMIN_TOKEN");
    let file_name = product_variable(product, "ADMIN_TOKEN_FILE");
    let expected = "32 to 512 visible ASCII characters and no spaces";
    let value = env.get(&value_name, expected)?;
    let file = env.get(&file_name, "a file path")?;
    match (value, file) {
        (Some(_), Some(_)) => Err(ConfigError::TwoTokenSources {
            first: value_name,
            second: file_name,
        }),
        (Some(value), None) => {
            let token = AdminToken::parse(value).map_err(|_| ConfigError::InvalidVariable {
                name: value_name.clone(),
                expected,
            })?;
            Ok(AdminTokenSource::Variable {
                name: value_name,
                token,
            })
        }
        (None, Some("")) => Err(ConfigError::InvalidVariable {
            name: file_name,
            expected: "a nonempty file path",
        }),
        (None, Some(path)) => Ok(AdminTokenSource::File(PathBuf::from(path))),
        (None, None) => Ok(AdminTokenSource::Generated),
    }
}

impl RuntimeConfig {
    /// Whether `--bind` isn't loopback and the user didn't choose
    /// `--admin-bind`, so the default moved the admin listener to `127.0.0.1`.
    pub fn admin_moved_by_default(&self) -> bool {
        !self.bind.is_loopback() && self.admin_bind.is_none()
    }

    /// Refuses to start when `option` only makes sense once the user decided
    /// who may reach the admin port: with a non-loopback `--bind` and no
    /// `--admin-bind`. Products call it for options such as Azguard's
    /// `--allow-remote-admin-mint`.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::AdminBindRequired`], which names both choices.
    pub fn require_admin_bind_choice(&self, option: &str) -> Result<(), ConfigError> {
        if self.admin_moved_by_default() {
            return Err(ConfigError::AdminBindRequired {
                option: option.to_owned(),
                variable: product_variable(&self.product, "ADMIN_BIND"),
            });
        }
        Ok(())
    }

    /// Logs one line when the default moved the admin listener, giving the
    /// address it bound and naming `--admin-bind same`. Call it once the
    /// admin listener is bound.
    pub fn log_admin_address(&self, bound: SocketAddr) {
        if self.admin_moved_by_default() {
            tracing::info!(
                admin_addr = %bound,
                bind = %self.bind,
                "the admin API listens on loopback only; pass --admin-bind same or set {} to \
                 listen on the --bind address",
                product_variable(&self.product, "ADMIN_BIND"),
            );
        }
    }

    /// The URL a command on this machine uses to reach the admin listener,
    /// such as `status`: an unspecified address becomes its loopback address.
    pub fn admin_url(&self) -> String {
        let ip = match self.admin_addr.ip() {
            IpAddr::V4(ip) if ip.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V6(ip) if ip.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
            ip => ip,
        };
        format!("http://{}", SocketAddr::new(ip, self.admin_addr.port()))
    }

    /// The token `serve` checks. Reads it from the variable or file, or from
    /// [`ADMIN_TOKEN_FILE`] in the data folder, which it creates with a new
    /// random token at the first start. With state in memory, the new token
    /// goes into a private temporary folder that is removed with the returned
    /// value. Logs where the token is, never the token.
    ///
    /// Blocking; call it before the async runtime starts or off its threads.
    ///
    /// # Errors
    ///
    /// Returns [`AdminTokenError`] naming the file or variable.
    pub fn load_admin_token(&self) -> Result<AdminAuth, AdminTokenError> {
        let product = self.product.as_str();
        let auth = match (&self.admin_token, &self.location) {
            (AdminTokenSource::Variable { name, token }, _) => {
                tracing::info!(variable = %name, "the admin API token comes from a variable");
                AdminAuth::build(product, token.clone(), None, None)
            }
            (AdminTokenSource::File(path), _) => {
                let token = AdminToken::read_file(path)?;
                tracing::info!(path = %path.display(), "the admin API token comes from a file");
                AdminAuth::build(product, token, Some(path.clone()), None)
            }
            (AdminTokenSource::Generated, Some(location)) => {
                crate::prepare_data_dir(location).map_err(|source| AdminTokenError::Write {
                    path: location.clone(),
                    source: std::sync::Arc::new(source),
                })?;
                let path = location.join(ADMIN_TOKEN_FILE);
                let token = crate::admin_token::load_or_generate(&path)?;
                tracing::info!(path = %path.display(), "the admin API token is in this file");
                AdminAuth::build(product, token, Some(path), None)
            }
            (AdminTokenSource::Generated, None) => {
                let (token, path, folder) = crate::admin_token::generate_temporary()?;
                tracing::info!(path = %path.display(), "the admin API token is in this file");
                AdminAuth::build(product, token, Some(path), Some(folder))
            }
        };
        Ok(auth)
    }

    /// The token a command such as `status` sends, found the way `serve` finds
    /// it but never created. `None` when the token is generated and the data
    /// folder has none yet, or state is in memory.
    ///
    /// # Errors
    ///
    /// Returns [`AdminTokenError`] when a file can't be read or holds no token.
    pub fn find_admin_token(&self) -> Result<Option<AdminToken>, AdminTokenError> {
        match (&self.admin_token, &self.location) {
            (AdminTokenSource::Variable { token, .. }, _) => Ok(Some(token.clone())),
            (AdminTokenSource::File(path), _) => AdminToken::read_file(path).map(Some),
            (AdminTokenSource::Generated, Some(location)) => {
                let path = location.join(ADMIN_TOKEN_FILE);
                match AdminToken::read_file(&path) {
                    Ok(token) => Ok(Some(token)),
                    Err(AdminTokenError::Read { source, .. })
                        if source.kind() == std::io::ErrorKind::NotFound =>
                    {
                        Ok(None)
                    }
                    Err(error) => Err(error),
                }
            }
            (AdminTokenSource::Generated, None) => Ok(None),
        }
    }

    /// A client for this product's admin API on this machine, with the token
    /// from [`Self::find_admin_token`].
    ///
    /// # Errors
    ///
    /// As [`Self::find_admin_token`].
    pub fn admin_client(&self) -> Result<crate::AdminClient, AdminTokenError> {
        self.admin_client_at(self.admin_url())
    }

    /// An admin client at an explicit URL with this configuration's credential.
    ///
    /// # Errors
    ///
    /// As [`Self::find_admin_token`].
    pub fn admin_client_at(
        &self,
        url: impl Into<String>,
    ) -> Result<crate::AdminClient, AdminTokenError> {
        Ok(crate::AdminClient::new(url, self.find_admin_token()?))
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
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConfigError {
    /// A loopback-only flag was enabled with a non-loopback listener.
    RequiresLoopback {
        /// The flag, such as `"--test-clock"`.
        flag: &'static str,
    },
    /// A variable has a value the product can't use.
    InvalidVariable {
        /// The variable, such as `AZCRATE_ADMIN_BIND`.
        name: String,
        /// What it may hold.
        expected: &'static str,
    },
    /// An option needs a choice of `--admin-bind` with a non-loopback `--bind`.
    AdminBindRequired {
        /// The option, such as `--allow-remote-admin-mint`.
        option: String,
        /// The product's `<PRODUCT>_ADMIN_BIND` variable.
        variable: String,
    },
    /// Two sources of the admin token were given and neither wins.
    TwoTokenSources {
        /// One variable.
        first: String,
        /// The other variable.
        second: String,
    },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RequiresLoopback { flag } => write!(f, "{flag} requires loopback binding"),
            Self::InvalidVariable { name, expected } => {
                write!(f, "{name} is invalid; it may hold {expected}")
            }
            Self::AdminBindRequired { option, variable } => write!(
                f,
                "{option} with a non-loopback --bind needs a choice of admin address: \
                 pass --admin-bind same to let the network reach the admin API, or \
                 --admin-bind loopback to keep it on this machine (or set {variable})"
            ),
            Self::TwoTokenSources { first, second } => {
                write!(f, "set {first} or {second}, not both")
            }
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
