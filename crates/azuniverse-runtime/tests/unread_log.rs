//! A server whose log nobody reads. Each test runs this file again as the
//! server, with standard error connected to a real pipe.

use std::error::Error;
use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpStream};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

use axum::Router;
use axum::routing::{get, post};
use azuniverse_runtime::boot::{BootOptions, block_on_with};
use azuniverse_runtime::{LogSettings, Shutdown, drain_log, exec, init_logging, serve_arty};

type TestResult = Result<(), Box<dyn Error>>;

const SERVER: &str = "UNREAD_LOG_SERVER";
/// More than the pipe and the queue hold together.
const REQUESTS: usize = 6000;
const PATIENCE: Duration = Duration::from_secs(20);

/// Logs one long line per request, and fails to start if asked to.
#[test]
#[expect(
    clippy::disallowed_methods,
    reason = "the test binary selects its server role from the environment"
)]
fn server() -> TestResult {
    let Some(mode) = std::env::var_os(SERVER) else {
        return Ok(());
    };
    if mode == "full disk" {
        init_logging(&LogSettings {
            file: Some("/dev/full".into()),
            ..LogSettings::default()
        })?;
        for number in 0..50 {
            tracing::error!(number, "lost");
            drain_log()?;
        }
        std::process::exit(0);
    }
    init_logging(&LogSettings::default())?;
    let served = block_on_with(&BootOptions::new("unread"), move |_| async move {
        if mode == "fails" {
            for number in 0..REQUESTS {
                tracing::info!(number, padding = "x".repeat(300), "starting");
            }
            return Err("nothing to serve");
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|_| "could not bind")?;
        let address = listener.local_addr().map_err(|_| "no address")?;
        let shutdown = Shutdown::new();
        let stop = shutdown.clone();
        let router = Router::new()
            .route(
                "/",
                get(|| async { tracing::info!(padding = "x".repeat(300), "request") }),
            )
            .route("/error", get(|| async { tracing::error!("went wrong") }))
            .route(
                "/panic",
                get(|| async {
                    let _ = exec::spawn(async { panic!("{}", "p".repeat(1 << 18)) }).await;
                }),
            )
            .route("/stop", post(|| async move { stop.trigger() }));
        println!("listening={address}");
        serve_arty(listener, router, shutdown).await;
        Ok(())
    });
    std::process::exit(if matches!(served, Ok(Ok(()))) { 0 } else { 3 });
}

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(mode: &str) -> std::io::Result<Server> {
    Command::new(std::env::current_exe()?)
        .args(["--exact", "server", "--nocapture"])
        .env(SERVER, mode)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map(Server)
}

fn address(stdout: &mut ChildStdout) -> Result<SocketAddr, Box<dyn Error>> {
    let mut text = String::new();
    let mut byte = [0];
    while stdout.read(&mut byte)? == 1 {
        text.push(char::from(byte[0]));
        if let Some((_, address)) = text.split_once("listening=")
            && let Some(address) = address.strip_suffix('\n')
        {
            return Ok(address.trim().parse()?);
        }
    }
    Err(format!("the server did not start: {text}").into())
}

/// Sends requests over one connection and waits for each answer.
fn send(address: SocketAddr, request: &str, count: usize) -> std::io::Result<()> {
    let mut stream = TcpStream::connect(address)?;
    stream.set_read_timeout(Some(PATIENCE))?;
    let request = format!("{request} HTTP/1.1\r\nhost: localhost\r\ncontent-length: 0\r\n\r\n");
    let mut buffer = [0; 4096];
    for _ in 0..count {
        stream.write_all(request.as_bytes())?;
        let mut answer = Vec::new();
        while !answer.ends_with(b"\r\n\r\n") {
            match stream.read(&mut buffer)? {
                0 => return Err(std::io::ErrorKind::UnexpectedEof.into()),
                read => answer.extend_from_slice(&buffer[..read]),
            }
        }
        if !answer.starts_with(b"HTTP/1.1 200") {
            return Err(std::io::Error::other(String::from_utf8_lossy(&answer)));
        }
    }
    Ok(())
}

#[expect(
    clippy::disallowed_methods,
    reason = "waits for a real child process, so the deadline is host time"
)]
fn exit_code(server: &mut Server) -> Result<Option<i32>, Box<dyn Error>> {
    let started = Instant::now();
    loop {
        if let Some(status) = server.0.try_wait()? {
            return Ok(status.code());
        }
        if started.elapsed() > PATIENCE {
            return Err("the server did not stop".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn it_keeps_answering_and_stops_when_asked() -> TestResult {
    let mut server = start("serves")?;
    let address = address(server.0.stdout.as_mut().ok_or("no stdout")?)?;
    send(address, "GET /", REQUESTS)?;
    send(address, "POST /stop", 1)?;
    assert_eq!(exit_code(&mut server)?, Some(0));
    Ok(())
}

/// `arty` stops the runtime after a panic in any task.
#[test]
fn a_panic_in_a_task_still_ends_the_server() -> TestResult {
    let mut server = start("serves")?;
    let address = address(server.0.stdout.as_mut().ok_or("no stdout")?)?;
    send(address, "GET /", REQUESTS)?;
    assert!(send(address, "GET /panic", 1).is_err());
    assert_eq!(exit_code(&mut server)?, Some(3));
    Ok(())
}

#[test]
fn a_failed_start_still_exits_with_its_code() -> TestResult {
    assert_eq!(exit_code(&mut start("fails")?)?, Some(3));
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn a_full_disk_is_reported_once_on_standard_error() -> TestResult {
    let mut server = start("full disk")?;
    let mut text = String::new();
    let mut stderr = server.0.stderr.take().ok_or("no stderr")?;
    stderr.read_to_string(&mut text)?;
    assert_eq!(exit_code(&mut server)?, Some(0));
    assert_eq!(text.matches("could not write to the log file").count(), 1);
    assert_eq!(text.lines().count(), 1, "{text}");
    Ok(())
}

#[test]
fn a_late_reader_learns_how_many_lines_are_missing_and_gets_the_errors() -> TestResult {
    let mut server = start("serves")?;
    let address = address(server.0.stdout.as_mut().ok_or("no stdout")?)?;
    send(address, "GET /", REQUESTS)?;
    send(address, "GET /error", 1)?;
    let mut stderr = server.0.stderr.take().ok_or("no stderr")?;
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        stderr.read_to_string(&mut text).map(|_| text)
    });
    send(address, "GET /", 1)?;
    send(address, "POST /stop", 1)?;
    assert_eq!(exit_code(&mut server)?, Some(0));
    let text = reader.join().map_err(|_| "the reader panicked")??;

    let (mut kept, mut dropped, mut errors) = (0, 0, 0);
    for line in text.lines().filter(|line| line.starts_with('{')) {
        let line: serde_json::Value = serde_json::from_str(line)?;
        let message = line["fields"]["message"].as_str().unwrap_or_default();
        kept += usize::from(message == "request");
        errors += usize::from(message == "went wrong");
        if let Some((_, rest)) = message.split_once("dropped ") {
            dropped += rest
                .split(' ')
                .next()
                .ok_or("no number")?
                .parse::<usize>()?;
        }
    }
    assert!(dropped > 0);
    assert_eq!((kept + dropped, errors), (REQUESTS + 1, 1));
    Ok(())
}
