//! Panics that end the process at once must still say why. This has no test
//! harness, because that runs tests on other threads than the main one.

use std::error::Error;
use std::io::Read as _;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use azuniverse_runtime::{LogSettings, init_logging};

const CHILD: &str = "FATAL_PANIC";

struct PanicsAgain;

impl Drop for PanicsAgain {
    fn drop(&mut self) {
        panic!("another during cleanup");
    }
}

extern "C" fn foreign() {
    panic!("the last words");
}

fn child(kind: &str) -> Result<(), Box<dyn Error>> {
    init_logging(&LogSettings::default())?;
    // More than the pipe and the queue hold together.
    for number in 0..6000 {
        tracing::info!(number, padding = "x".repeat(300), "before");
    }
    let end: fn() = match kind {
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
    let thread = std::thread::Builder::new().name("worker".into());
    let _ = thread.spawn(end)?.join();
    Err("the panic did not end the process".into())
}

fn main() -> Result<(), Box<dyn Error>> {
    if let Ok(kind) = std::env::var(CHILD) {
        return child(&kind);
    }
    for (kind, thread, last) in [
        ("main", "main", "the last words"),
        ("cleanup", "worker", "another during cleanup"),
        ("foreign", "worker", "the last words"),
    ] {
        let mut unread = start(kind)?;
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

        let mut read = start(kind)?;
        let mut text = String::new();
        let mut stderr = read.stderr.take().ok_or("no stderr")?;
        stderr.read_to_string(&mut text)?;
        let status = read.wait()?;
        assert!(!status.success(), "{kind}");
        assert!(!text.contains("did not end the process"), "{kind}");
        let (_, end) = text
            .split_once(&format!("thread '{thread}' panicked at "))
            .ok_or_else(|| format!("{kind}: the panic is missing"))?;
        assert!(end.contains("the last words"), "{kind}: {end}");
        assert!(end.contains(last), "{kind}: {end}");
    }
    Ok(())
}

fn start(kind: &str) -> std::io::Result<Child> {
    Command::new(std::env::current_exe()?)
        .env(CHILD, kind)
        .env_remove("RUST_BACKTRACE")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
}
