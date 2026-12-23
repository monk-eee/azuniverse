//! A panic on the main thread ends the process without returning to `main`. This
//! has no test harness, because that runs tests on other threads.

use std::error::Error;
use std::io::Read as _;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use azuniverse_runtime::{LogSettings, init_logging};

const CHILD: &str = "MAIN_THREAD_PANIC";

fn main() -> Result<(), Box<dyn Error>> {
    if std::env::var_os(CHILD).is_some() {
        init_logging(&LogSettings::default())?;
        // More than the pipe and the queue hold together.
        for number in 0..6000 {
            tracing::info!(number, padding = "x".repeat(300), "before");
        }
        panic!("the last words");
    }

    let mut unread = start()?;
    let started = Instant::now();
    while unread.try_wait()?.is_none() {
        if started.elapsed() > Duration::from_secs(20) {
            unread.kill()?;
            return Err("the panic waited for a pipe that nobody reads".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(unread.wait()?.code(), Some(101));

    let mut read = start()?;
    let mut text = String::new();
    let mut stderr = read.stderr.take().ok_or("no stderr")?;
    stderr.read_to_string(&mut text)?;
    assert_eq!(read.wait()?.code(), Some(101));
    let (_, end) = text
        .split_once("thread 'main' panicked at ")
        .ok_or("the panic is missing")?;
    assert!(end.trim_end().ends_with("the last words"), "{end}");
    Ok(())
}

fn start() -> std::io::Result<Child> {
    Command::new(std::env::current_exe()?)
        .env(CHILD, "1")
        .env_remove("RUST_BACKTRACE")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
}
