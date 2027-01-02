use std::path::PathBuf;

use azuniverse_discovery::Shell;
use azuniverse_runtime::RuntimeArgs;
use clap::{Args, Parser, Subcommand, ValueEnum};

/// Registered admin + UI port (spec §9).
pub const ADMIN_PORT: u16 = 10010;
/// Registered identity / token endpoint port (spec §9).
pub const IDENTITY_PORT: u16 = 10011;
/// Data directory used without `--location` or `--in-memory`.
pub const DEFAULT_LOCATION: &str = "azuniverse-data";

/// Shared local services for the az* emulator family.
#[derive(Parser, Debug)]
#[command(name = "azuniverse", version, about)]
pub struct Cli {
    #[command(flatten)]
    pub runtime: RuntimeArgs,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Run the shared services: admin API and UI, token issuer, local CA and discovery.
    Serve(HostArgs),
    /// Run the shared services and launch products from PATH under one clock and identity.
    Up(UpArgs),
    /// Print SDK environment variables from a running host.
    Env(EnvArgs),
    /// Manage the local certificate authority.
    Ca {
        #[command(subcommand)]
        command: CaCommand,
    },
    /// List or purge the foreign-GUID map that seed imports keep in `--location`.
    IdMap {
        #[command(subcommand)]
        command: IdMapCommand,
    },
}

#[derive(Subcommand, Debug)]
pub enum IdMapCommand {
    /// List every source GUID and the local GUID it maps to.
    List {
        /// Print JSON instead of one `source -> local` line per mapping.
        #[arg(long)]
        json: bool,
    },
    /// Remove one mapping, or all; the next import generates new local GUIDs.
    Purge {
        /// The source GUID whose mapping to remove.
        #[arg(required_unless_present = "all", conflicts_with = "all")]
        source: Option<String>,
        /// Remove every mapping.
        #[arg(long)]
        all: bool,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Args, Debug, Clone)]
pub struct HostArgs {
    /// Request history entries kept in memory (0 disables recording, maximum 10000).
    #[arg(long, default_value_t = 1000)]
    pub request_capacity: usize,
    /// Named snapshots kept in memory (0 disables new checkpoints).
    #[arg(long, default_value_t = 32)]
    pub checkpoint_capacity: usize,
    /// Identity / token endpoint port; 0 picks an ephemeral port.
    #[arg(long, default_value_t = IDENTITY_PORT)]
    pub identity_port: u16,
    /// Do not run the local token issuer.
    #[arg(long)]
    pub no_identity: bool,
    /// Do not serve the admin UI under /ui.
    #[arg(long)]
    pub no_ui: bool,
    /// Serve the UI on a non-loopback address. Admin host checks still apply.
    #[arg(long)]
    pub ui_allow_remote: bool,
    #[command(flatten)]
    pub access: azuniverse_runtime::AdminAccessArgs,
    /// Extra Workbench-only socket for container forwarding. Publish only on 127.0.0.1.
    #[arg(long, requires = "no_identity", conflicts_with_all = ["no_ui", "ui_allow_remote"])]
    pub workbench_listen: Option<std::net::SocketAddr>,
    /// Enable the experimental App Service-style managed-identity endpoint.
    #[arg(long)]
    pub managed_identity: bool,
    /// Tenant id placed in issued tokens and the issuer URL.
    #[arg(long, default_value = "azuniverse")]
    pub tenant: String,
    /// Gracefully stop when the supervising process closes standard input.
    #[arg(long)]
    pub shutdown_on_stdin_eof: bool,
}

#[derive(Args, Debug)]
pub struct UpArgs {
    #[command(flatten)]
    pub host: HostArgs,
    /// Comma-separated product executables to launch from PATH, such as `azuifer,azbus`.
    #[arg(long, value_delimiter = ',', required = true)]
    pub with: Vec<String>,
    /// Seconds each product gets to exit after its standard input closes before it is killed.
    #[arg(long, default_value_t = 10)]
    pub shutdown_timeout_secs: u64,
    /// A value from a product's launch entry, such as `azcrate.registry=http://127.0.0.1:5000`.
    /// Repeatable. A product missing a required value is skipped.
    #[arg(long = "product-setting", value_name = "PRODUCT.KEY=VALUE")]
    pub product_settings: Vec<String>,
    /// Another name for a product's host-issued certificate, such as
    /// `azcipher=*.vault.dev.localhost`. It must be loopback or under `.localhost`. Repeatable.
    #[arg(long = "tls-name", value_name = "PRODUCT=NAME")]
    pub tls_names: Vec<String>,
}

#[derive(Args, Debug)]
pub struct EnvArgs {
    /// Output syntax.
    #[arg(long, value_enum)]
    pub shell: ShellArg,
    /// Admin URL of the running host.
    #[arg(long)]
    pub admin_url: Option<String>,
}

#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellArg {
    Bash,
    Powershell,
    Cmd,
    Dotenv,
}

impl ShellArg {
    pub fn name(self) -> &'static str {
        match self {
            Self::Bash => "bash",
            Self::Powershell => "powershell",
            Self::Cmd => "cmd",
            Self::Dotenv => "dotenv",
        }
    }

    pub fn parse(name: &str) -> Option<Shell> {
        Some(match name {
            "bash" => Shell::Bash,
            "powershell" => Shell::PowerShell,
            "cmd" => Shell::Cmd,
            "dotenv" => Shell::Dotenv,
            _ => return None,
        })
    }
}

#[derive(Subcommand, Debug)]
pub enum CaCommand {
    /// Write the public CA certificate from `--location` (never its private key).
    Export {
        /// Certificate format.
        #[arg(long, value_enum)]
        format: CaFormat,
        /// Write to this new file instead of standard output; an existing path is refused.
        #[arg(long)]
        output: Option<PathBuf>,
        /// PFX password; the bundle holds only the public certificate.
        #[arg(long, default_value = "")]
        password: String,
    },
}

#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaFormat {
    Pem,
    Pfx,
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn command_definition_is_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn shell_names_round_trip() {
        for shell in [
            ShellArg::Bash,
            ShellArg::Powershell,
            ShellArg::Cmd,
            ShellArg::Dotenv,
        ] {
            assert!(ShellArg::parse(shell.name()).is_some());
        }
        assert!(ShellArg::parse("zsh").is_none());
    }

    #[test]
    fn up_requires_products_and_splits_them() -> Result<(), clap::Error> {
        assert!(Cli::try_parse_from(["azuniverse", "up"]).is_err());
        let cli = Cli::try_parse_from(["azuniverse", "up", "--with", "a,b", "--in-memory"])?;
        let Command::Up(up) = cli.command else {
            return Err(clap::Error::new(clap::error::ErrorKind::InvalidSubcommand));
        };
        assert_eq!(up.with, ["a", "b"]);
        assert_eq!(cli.runtime.in_memory, Some(true));
        assert_eq!(up.host.identity_port, IDENTITY_PORT);
        Ok(())
    }

    #[test]
    fn id_map_purge_takes_a_source_or_all_but_not_both() {
        let parse = |args: &[&str]| {
            Cli::try_parse_from(["azuniverse", "id-map", "purge"].iter().chain(args)).is_ok()
        };
        assert!(parse(&["11111111-2222-4333-8444-555555555555"]));
        assert!(parse(&["--all", "--json"]));
        assert!(!parse(&[]));
        assert!(!parse(&["11111111-2222-4333-8444-555555555555", "--all"]));
    }
}
