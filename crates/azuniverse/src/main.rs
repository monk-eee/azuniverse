//! `azuniverse`: the optional host for the az* emulator family.
//!
//! It runs shared local services (admin API and UI, token issuer, local CA and
//! discovery) and can launch products found on `PATH`. It never embeds
//! product code or Azure service behavior.

mod admin_api;
mod ca;
mod cli;
mod client;
mod explore;
mod host;
mod id_map;
mod launch;
mod observe;
mod storage_auth;
mod up;
mod workbench;

use std::{io::Write as _, path::PathBuf, process::ExitCode, time::Duration};

use azuniverse_runtime::{
    RuntimeConfig, RuntimeDefaults, boot, exec, init_logging, print_error, shutdown_on_signal,
};
use azuniverse_ui::MUTATION_HEADER;
use clap::Parser as _;
use ohno::{AppError, IntoAppError as _};

use cli::{CaCommand, Cli, Command, EnvArgs, HostArgs, IdMapCommand};
use storage_auth::{ACCOUNT_KEY_ENV, AccountKey};

azuniverse_runtime::rallocator::rallocator!(backend = dynamic, default = system);

const ENV_TIMEOUT: Duration = Duration::from_secs(5);

fn main() -> ExitCode {
    match run(Cli::parse(), startup_account_key()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(problem) => {
            print_error(format_args!("azuniverse: {problem}"));
            ExitCode::FAILURE
        }
    }
}

/// Reads [`ACCOUNT_KEY_ENV`] once, before any request can need it.
#[expect(
    clippy::disallowed_methods,
    reason = "main is the startup seam that reads the process environment"
)]
fn startup_account_key() -> AccountKey {
    AccountKey::from_value(std::env::var(ACCOUNT_KEY_ENV).ok().as_deref())
}

fn run(cli: Cli, account_key: AccountKey) -> Result<(), AppError> {
    let defaults = RuntimeDefaults {
        product: host::PRODUCT,
        admin_port: cli::ADMIN_PORT,
        location: PathBuf::from(cli::DEFAULT_LOCATION),
    };
    match cli.command {
        Command::Env(args) => print_env(&cli.runtime.resolve(&defaults)?, &args),
        Command::Ca {
            command:
                CaCommand::Export {
                    format,
                    output,
                    password,
                },
        } => {
            let config = cli.runtime.resolve(&defaults)?;
            let location = config.location.ok_or_else(|| {
                ohno::app_err!("ca export reads --location; --in-memory has no CA")
            })?;
            ca::export(&location, format, output.as_deref(), &password)
        }
        Command::IdMap { command } => {
            let config = cli.runtime.resolve(&defaults)?;
            let location = config.location.ok_or_else(|| {
                ohno::app_err!("id-map reads --location; --in-memory keeps no ID map")
            })?;
            id_map_command(&location, &command)
        }
        Command::Serve(args) => {
            let config = cli.runtime.resolve(&defaults)?;
            run_async(config, move |config| serve(config, args, account_key))
        }
        Command::Up(args) => {
            let config = cli.runtime.resolve(&defaults)?;
            run_async(config, move |config| up::run(config, args, account_key))
        }
    }
}

fn run_async<F, Fut>(config: RuntimeConfig, work: F) -> Result<(), AppError>
where
    F: FnOnce(RuntimeConfig) -> Fut + Send,
    Fut: Future<Output = Result<(), AppError>>,
{
    init_logging(&config.log)?;
    boot::disable_seismograph_recording();
    let options =
        boot::BootOptions::new("azuniverse").with_seismograph_monitor(config.seismograph_monitor);
    boot::block_on_with(&options, move |_| work(config))?
}

async fn serve(
    config: RuntimeConfig,
    args: HostArgs,
    account_key: AccountKey,
) -> Result<(), AppError> {
    let running = host::start(&config, &args, account_key).await?;
    announce(&running);
    let signal = shutdown_on_signal(running.shutdown.clone(), args.shutdown_on_stdin_eof);
    let watched = exec::spawn(signal);
    running.shutdown.wait().await;
    let finished = running.finish().await;
    watched
        .await
        .into_app_err("the shutdown watcher stopped")?
        .into_app_err("could not watch for shutdown")?;
    finished
}

/// Prints the listener URLs that supervisors and tests read from standard output.
fn announce(running: &host::Running) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "admin: {}", running.admin_url);
    if let Some(path) = running.admin_auth.file() {
        let _ = writeln!(out, "admin token file: {}", path.display());
    }
    if let Some(address) = running.workbench {
        let _ = writeln!(out, "workbench: http://{address}");
    }
    if let Some(identity) = &running.identity_url {
        let _ = writeln!(out, "identity: {identity}");
    }
    let _ = writeln!(out, "ready");
    let _ = out.flush();
}

fn id_map_command(location: &std::path::Path, command: &IdMapCommand) -> Result<(), AppError> {
    let (value, json, text) = match command {
        IdMapCommand::List { json } => {
            let listing = id_map::list(location).into_app_err("could not read the ID map")?;
            let text = id_map::list_text(&listing);
            (listing, *json, text)
        }
        IdMapCommand::Purge { source, all, json } => {
            let what = match (source, all) {
                (Some(source), false) => id_map::Purge::One(source),
                _ => id_map::Purge::All,
            };
            let outcome =
                id_map::purge(location, what).into_app_err("could not purge the ID map")?;
            let text = id_map::purge_text(&outcome);
            (outcome, *json, text)
        }
    };
    let output = if json { format!("{value}\n") } else { text };
    std::io::stdout()
        .lock()
        .write_all(output.as_bytes())
        .into_app_err("could not write the ID map")
}

fn print_env(config: &RuntimeConfig, args: &EnvArgs) -> Result<(), AppError> {
    let body = serde_json::json!({ "shell": args.shell.name() }).to_string();
    let url = args.admin_url.clone().unwrap_or_else(|| config.admin_url());
    let token = config.find_admin_token()?;
    let bearer = token.as_ref().map(azuniverse_runtime::AdminToken::bearer);
    let mut headers = vec![(MUTATION_HEADER, "1"), ("content-type", "application/json")];
    if let Some(bearer) = &bearer {
        headers.push(("authorization", bearer));
    }
    let reply = client::send(&url, "POST", "/env", &headers, body.as_bytes(), ENV_TIMEOUT)
        .into_app_err_with(|| format!("azuniverse is not reachable at {url}"))?;
    if reply.status != 200 {
        return Err(ohno::app_err!(
            "{url} refused the environment export ({})",
            reply.status
        ));
    }
    std::io::stdout()
        .lock()
        .write_all(&reply.body)
        .into_app_err("could not write the environment")
}
