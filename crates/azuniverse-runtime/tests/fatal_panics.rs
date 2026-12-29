//! Panics that end the process at once must still say why. This has no test
//! harness, because that runs tests on other threads than the main one.

use std::error::Error;
use std::io::Read as _;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use azuniverse_runtime::{LogSettings, PanicGuard, init_logging};

const CHILD: &str = "FATAL_PANIC";
const LOG_FILE: &str = "FATAL_PANIC_LOG";
const UNREAD: &str = "FATAL_PANIC_UNREAD";

struct PanicsAgain;

impl Drop for PanicsAgain {
    fn drop(&mut self) {
        panic!("another during cleanup");
    }
}

extern "C" fn foreign() {
    panic!("the last words");
}

#[expect(
    clippy::disallowed_methods,
    reason = "the child process takes its log file from the environment its parent test sets"
)]
fn child(kind: &str) -> Result<(), Box<dyn Error>> {
    init_logging(&LogSettings {
        file: std::env::var_os(LOG_FILE).map(Into::into),
        ..LogSettings::default()
    })?;
    // Pressure belongs in the unread-pipe test. The message checks should
    // not depend on retiring a large backlog before the panic deadline.
    if std::env::var_os(UNREAD).is_some() {
        for number in 0..6000 {
            tracing::info!(number, padding = "x".repeat(300), "before");
        }
    }
    let guarded = kind.strip_prefix("guarded ");
    let end: fn() = match guarded.unwrap_or(kind) {
        "main" => || panic!("the last words"),
        "cleanup" => || {
            let _again = PanicsAgain;
            panic!("the last words");
        },
        _ => || foreign(),
    };
    if kind == "main" {
        end();
    }
    let guard = guarded.map(|_| PanicGuard::new(|panic| tracing::error!("{panic}")));
    let runtime = tokio::runtime::Builder::new_current_thread().build()?;
    let work = move || match guard {
        Some(guard) => drop(runtime.block_on(guard.run(async { end() }))),
        None => end(),
    };
    let thread = std::thread::Builder::new().name("worker".into());
    let _ = thread.spawn(work)?.join();
    Err("the panic did not end the process".into())
}

#[expect(
    clippy::disallowed_methods,
    reason = "the test binary selects its child role from the environment and waits for a real child process"
)]
fn main() -> Result<(), Box<dyn Error>> {
    if let Ok(kind) = std::env::var(CHILD) {
        return child(&kind);
    }
    for (kind, first, last) in [
        ("main", "thread 'main' panicked at ", "the last words"),
        (
            "cleanup",
            "thread 'worker' panicked at ",
            "another during cleanup",
        ),
        ("foreign", "thread 'worker' panicked at ", "the last words"),
        // A guard can't catch these, so they must not count on it either.
        (
            "guarded cleanup",
            "a request panicked at ",
            "another during cleanup",
        ),
        ("guarded foreign", "a request panicked at ", "cannot unwind"),
    ] {
        let mut unread = command(kind)?.env(UNREAD, "1").spawn()?;
        let started = Instant::now();
        while unread.try_wait()?.is_none() {
            // Windows Error Reporting can hold a crashed process for over 30 seconds.
            if started.elapsed() > Duration::from_secs(90) {
                unread.kill()?;
                return Err(format!("{kind}: waited for a pipe that nobody reads").into());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!unread.wait()?.success(), "{kind}");

        let mut read = command(kind)?.spawn()?;
        let mut text = String::new();
        let mut stderr = read.stderr.take().ok_or("no stderr")?;
        stderr.read_to_string(&mut text)?;
        let status = read.wait()?;
        assert!(!status.success(), "{kind}");
        assert!(!text.contains("did not end the process"), "{kind}");
        let (_, end) = text
            .split_once(first)
            .ok_or_else(|| format!("{kind}: the panic is missing"))?;
        assert!(end.contains("the last words"), "{kind}: {end}");
        assert!(end.contains(last), "{kind}: {end}");
    }

    let log = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("fatal_panics.log");
    for (kind, last) in [
        ("guarded cleanup", "another during cleanup"),
        ("guarded foreign", "the last words"),
    ] {
        let _ = std::fs::remove_file(&log);
        let mut child = command(kind)?;
        let status = child.env(LOG_FILE, &log).stderr(Stdio::null()).status()?;
        assert!(!status.success(), "{kind}");
        let text = std::fs::read_to_string(&log)?;
        assert!(text.contains("the last words"), "{kind}: not in the file");
        assert!(text.contains(last), "{kind}: not in the file");
    }
    Ok(())
}

fn command(kind: &str) -> std::io::Result<Command> {
    let mut command = Command::new(std::env::current_exe()?);
    command
        .env(CHILD, kind)
        .env_remove(UNREAD)
        .env_remove("RUST_BACKTRACE")
        .stderr(Stdio::piped())
        .stdout(Stdio::null());
    Ok(command)
}
