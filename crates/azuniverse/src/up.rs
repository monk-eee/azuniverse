//! `azuniverse up`: the shared services plus supervised products from `PATH`.

use std::{
    collections::BTreeSet,
    ffi::OsStr,
    path::{Path, PathBuf},
    process::{ExitStatus, Stdio},
    time::Duration,
};

use azuniverse_clock::rfc3339_millis;
use azuniverse_runtime::{RuntimeConfig, exec, print_error, shutdown_on_signal};
use futures_util::{StreamExt as _, stream};
use ohno::{AppError, IntoAppError as _};
use tokio::{
    process::{Child, ChildStdin, Command},
    sync::{mpsc, oneshot},
};

use crate::{cli::UpArgs, host, storage_auth::AccountKey};

/// Set on every product so it can register with the host.
pub const ADMIN_URL_ENV: &str = "AZUNIVERSE_ADMIN_URL";
/// Set on every product when the token issuer runs.
pub const IDENTITY_URL_ENV: &str = "AZUNIVERSE_IDENTITY_URL";

struct Product {
    name: String,
    stdin: Option<ChildStdin>,
    kill: Option<oneshot::Sender<()>>,
}

type Exit = (String, std::io::Result<ExitStatus>);

/// Validates product names: lowercase letters, digits, `-` and `_`, starting with a letter.
pub fn validate_names(names: &[String]) -> Result<(), AppError> {
    if names.is_empty() {
        return Err(ohno::app_err!("--with needs at least one product"));
    }
    let mut seen = BTreeSet::new();
    for name in names {
        let valid = (1..=64).contains(&name.len())
            && name.starts_with(|first: char| first.is_ascii_lowercase())
            && name.bytes().all(|byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_')
            });
        if !valid {
            return Err(ohno::app_err!(
                "invalid product name `{name}`: use lowercase letters, digits, '-' or '_'"
            ));
        }
        if !seen.insert(name) {
            return Err(ohno::app_err!("product `{name}` is listed twice"));
        }
    }
    Ok(())
}

/// Finds `name` (plus `.exe` on Windows) in the directories of `path`.
pub fn find_on_path(name: &str, path: Option<&OsStr>) -> Option<PathBuf> {
    let candidates: &[String] = if cfg!(windows) {
        &[format!("{name}.exe")]
    } else {
        &[]
    };
    let path = path?;
    std::env::split_paths(path).find_map(|dir| {
        std::iter::once(name.to_owned())
            .chain(candidates.iter().cloned())
            .map(|file| dir.join(file))
            .find(|candidate| candidate.is_file())
    })
}

fn controls(config: &RuntimeConfig) -> Vec<String> {
    let mut flags = Vec::new();
    if let Some(clock) = config.test_clock.to_clock() {
        flags.push(if clock.is_frozen() {
            format!("--test-clock={}", rfc3339_millis(clock.now_millis()))
        } else {
            "--test-clock".to_owned()
        });
    }
    if config.fault_injection {
        flags.push("--fault-injection".to_owned());
    }
    flags
}

async fn check_status(
    name: &str,
    flag: &str,
    limit: Duration,
    status: impl Future<Output = std::io::Result<ExitStatus>>,
) -> Result<ExitStatus, AppError> {
    tokio::time::timeout(limit, status)
        .await
        .map_err(|_| {
            ohno::app_err!("timed out checking `{name}`; run `{name} serve {flag} --help` by hand")
        })?
        .into_app_err_with(|| format!("could not check `{name}` with `{flag}`"))
}

async fn preflight(programs: &[(String, PathBuf)], flags: &[String]) -> Result<(), AppError> {
    // Check both options for the whole family concurrently, but bound larger PATH lists.
    let probes = programs.iter().flat_map(|(name, program)| {
        flags.iter().map(move |flag| async move {
            // The released CLIs parse each preceding option before handling --help.
            let mut command = Command::new(program);
            command
                .args(["serve", flag.as_str(), "--help"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .kill_on_drop(true);
            let status = check_status(name, flag, Duration::from_secs(30), command.status()).await;
            (name, flag, status)
        })
    });
    let mut checks = stream::iter(probes).buffered(16);
    let mut problems = Vec::new();
    while let Some((name, flag, status)) = checks.next().await {
        let status = status?;
        if !status.success() {
            problems.push(format!(
                "`{name}` rejected `{flag}` during --help ({status})"
            ));
        }
    }
    if !problems.is_empty() {
        let details = problems.join("; ");
        return Err(ohno::app_err!(
            "cannot start stack: {details}. Remove unsupported options or start the affected products separately with AZUNIVERSE_ADMIN_URL"
        ));
    }
    Ok(())
}

pub async fn run(
    config: RuntimeConfig,
    args: UpArgs,
    account_key: AccountKey,
) -> Result<(), AppError> {
    validate_names(&args.with)?;
    let plan = crate::launch::plan(&args.with, &args.product_settings, &args.tls_names)?;
    for message in &plan.skipped {
        print_error(format_args!("azuniverse: {message}"));
    }
    #[expect(
        clippy::disallowed_methods,
        reason = "`up` resolves products on the host PATH once at startup"
    )]
    let search_path = std::env::var_os("PATH");
    let mut programs = Vec::new();
    for launch in &plan.launches {
        let name = &launch.name;
        let program = find_on_path(name, search_path.as_deref())
            .ok_or_else(|| ohno::app_err!("product `{name}` was not found on PATH"))?;
        programs.push((name.clone(), program));
    }

    let flags = controls(&config);
    preflight(&programs, &flags).await?;
    let running = host::start(&config, &args.host, account_key).await?;
    crate::announce(&running);
    // The watcher returns on its own once the host shuts down.
    drop(exec::spawn(shutdown_on_signal(
        running.shutdown.clone(),
        args.host.shutdown_on_stdin_eof,
    )));

    let data = running.data_path().to_path_buf();
    let launches = plan.launches;
    let issued = exec::spawn_blocking(move || {
        crate::launch::prepare(&data, &launches).map(|options| (launches, options))
    })
    .await
    .into_app_err("certificate task stopped");
    let (launches, certificates) = match issued.and_then(|issued| issued) {
        Ok(issued) => issued,
        Err(problem) => {
            let _ = running.finish().await;
            return Err(problem);
        }
    };

    let (exits, mut exited) = mpsc::channel::<Exit>(programs.len().max(1));
    let mut products = Vec::new();
    let mut failure = None;
    for (((name, program), launch), tls) in programs.into_iter().zip(&launches).zip(certificates) {
        let trust = match (&launch.issuer, &running.identity_url, &running.token_issuer) {
            (Some(issuer), Some(url), Some(token_issuer)) => {
                crate::launch::issuer_args(issuer, url, token_issuer)
            }
            (Some(_), _, _) => {
                print_error(format_args!(
                    "azuniverse: product {name}: the host's token issuer is off, so it keeps its own sign-in settings"
                ));
                Vec::new()
            }
            _ => Vec::new(),
        };
        let options = Options {
            flags: &flags,
            settings: &launch.settings,
            trust: &trust,
            tls: &tls,
        };
        match self::launch(&name, &program, &options, &running).await {
            Ok(mut child) => {
                running.record_launch(&name);
                let stdin = child.stdin.take();
                let (kill, killed) = oneshot::channel();
                let exits = exits.clone();
                let task_name = name.clone();
                // Dropping the handle lets the watcher run until the child exits.
                drop(exec::spawn(async move {
                    let status = tokio::select! {
                        status = child.wait() => status,
                        _ = killed => {
                            let _ = child.start_kill();
                            child.wait().await
                        }
                    };
                    let _ = exits.send((task_name, status)).await;
                }));
                products.push(Product {
                    name,
                    stdin,
                    kill: Some(kill),
                });
            }
            Err(problem) => {
                failure = Some(problem);
                break;
            }
        }
    }
    drop(exits);

    if failure.is_none() {
        tokio::select! {
            () = running.shutdown.wait() => {}
            Some((name, status)) = exited.recv() => {
                failure = Some(unexpected_exit(&name, status));
                products.retain(|product| product.name != name);
            }
        }
    }

    stop(
        products,
        &mut exited,
        Duration::from_secs(args.shutdown_timeout_secs),
    )
    .await;
    let finished = running.finish().await;
    match failure {
        Some(problem) => Err(problem),
        None => finished,
    }
}

/// What `up` passes one product besides the host's URLs and credential.
struct Options<'a> {
    flags: &'a [String],
    settings: &'a [String],
    /// The options that make it trust the host's token issuer.
    trust: &'a [String],
    tls: &'a [std::ffi::OsString],
}

async fn launch(
    name: &str,
    program: &Path,
    options: &Options<'_>,
    running: &host::Running,
) -> Result<Child, AppError> {
    let mut command = Command::new(program);
    command.arg("serve").arg("--shutdown-on-stdin-eof");
    // Under --in-memory the location is the host's temporary directory, where a
    // product that still writes files, such as a local CA, keeps them.
    if running.location.is_none() {
        command.arg("--in-memory");
    }
    command
        .arg("--location")
        .arg(running.data_path().join(name));
    command.args(options.flags);
    command.args(options.settings);
    command.args(options.trust);
    command.args(options.tls);
    command.env(ADMIN_URL_ENV, &running.admin_url);
    command.env_remove("AZUNIVERSE_ADMIN_TOKEN");
    command.env_remove("AZUNIVERSE_ADMIN_TOKEN_FILE");
    if let Some(path) = running.admin_auth.file() {
        command.env("AZUNIVERSE_ADMIN_TOKEN_FILE", path);
    } else {
        command.env(
            "AZUNIVERSE_ADMIN_TOKEN",
            running.admin_auth.token().expose(),
        );
    }
    if let Some(identity) = &running.identity_url {
        command.env(IDENTITY_URL_ENV, identity);
    }
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .kill_on_drop(true);
    // A child launched on a pinned Linux worker would inherit only that CPU.
    let child = exec::spawn_blocking(move || command.spawn())
        .await
        .into_app_err("product launch task stopped")?
        .into_app_err_with(|| {
            format!("could not start product `{name}` ({})", program.display())
        })?;
    println!("product {name}: started");
    Ok(child)
}

fn unexpected_exit(name: &str, status: std::io::Result<ExitStatus>) -> AppError {
    match status {
        Ok(status) => ohno::app_err!("product `{name}` exited unexpectedly ({status})"),
        Err(problem) => ohno::app_err!("product `{name}` could not be watched: {problem}"),
    }
}

/// Closes every product's standard input, waits up to `grace` for all of them, then kills the rest.
async fn stop(mut products: Vec<Product>, exited: &mut mpsc::Receiver<Exit>, grace: Duration) {
    for product in &mut products {
        product.stdin = None;
    }
    let mut remaining: BTreeSet<String> = products
        .iter()
        .map(|product| product.name.clone())
        .collect();
    let deadline = tokio::time::sleep(grace);
    tokio::pin!(deadline);
    while !remaining.is_empty() {
        tokio::select! {
            exit = exited.recv() => match exit {
                Some((name, status)) => {
                    remaining.remove(&name);
                    report_stop(&name, &status);
                }
                None => break,
            },
            () = &mut deadline => break,
        }
    }
    for product in &mut products {
        if remaining.contains(&product.name)
            && let Some(kill) = product.kill.take()
        {
            print_error(format_args!(
                "azuniverse: product `{}` did not stop in time; killing it",
                product.name
            ));
            let _ = kill.send(());
        }
    }
    while !remaining.is_empty() {
        match exited.recv().await {
            Some((name, status)) => {
                remaining.remove(&name);
                report_stop(&name, &status);
            }
            None => break,
        }
    }
}

fn report_stop(name: &str, status: &std::io::Result<ExitStatus>) {
    match status {
        Ok(status) if status.success() => println!("product {name}: stopped"),
        Ok(status) => print_error(format_args!(
            "azuniverse: product `{name}` stopped with {status}"
        )),
        Err(problem) => print_error(format_args!(
            "azuniverse: product `{name}` could not be watched: {problem}"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn hanging_probe_names_the_command_to_run_by_hand() {
        let result = check_status(
            "limited",
            "--test-clock",
            Duration::from_millis(10),
            std::future::pending(),
        )
        .await;
        assert!(result.is_err_and(|error| {
            error
                .to_string()
                .contains("limited serve --test-clock --help")
        }));
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn product_names_are_plain_and_unique() {
        assert!(validate_names(&names(&["azuifer", "azcipher", "event-grid_2"])).is_ok());
        for bad in [
            &[][..],
            &["Azuifer"],
            &["../azuifer"],
            &["2fast"],
            &["a b"],
            &["a.exe"],
            &["dup", "dup"],
        ] {
            assert!(validate_names(&names(bad)).is_err(), "{bad:?}");
        }
        let many: Vec<String> = (0..20).map(|index| format!("p{index}")).collect();
        assert!(validate_names(&many).is_ok());
    }

    #[test]
    fn products_are_found_only_as_files_on_path() -> Result<(), std::io::Error> {
        let first = tempfile::tempdir()?;
        let second = tempfile::tempdir()?;
        let file = if cfg!(windows) { "tool.exe" } else { "tool" };
        std::fs::create_dir(first.path().join(file))?;
        std::fs::write(second.path().join(file), b"")?;
        let path =
            std::env::join_paths([first.path(), second.path()]).map_err(std::io::Error::other)?;
        assert_eq!(
            find_on_path("tool", Some(&path)),
            Some(second.path().join(file))
        );
        assert_eq!(find_on_path("missing", Some(&path)), None);
        assert_eq!(find_on_path("tool", None), None);
        Ok(())
    }
}
