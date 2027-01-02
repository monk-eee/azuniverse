//! Helpers shared by the integration test targets; each target uses a subset.
#![allow(dead_code)]

use std::{
    error::Error,
    io::{BufRead as _, BufReader, Read as _, Write as _},
    net::TcpStream,
    path::PathBuf,
    process::{Child, ChildStdin, Command, ExitStatus, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

use serde_json::Value;
pub type TestResult<T = ()> = Result<T, Box<dyn Error>>;

pub const BIN: &str = env!("CARGO_BIN_EXE_azuniverse");
pub const WAIT: Duration = Duration::from_secs(30);
pub const UI: (&str, &str) = ("x-azuniverse-ui", "1");
pub const TOKEN: &str = "test-host-admin-token-0123456789abcdef";
pub const BEARER: (&str, &str) = (
    "Authorization",
    "Bearer test-host-admin-token-0123456789abcdef",
);

pub struct Host {
    pub child: Child,
    pub stdin: Option<ChildStdin>,
    pub admin: String,
    pub admin_token_file: Option<PathBuf>,
    pub workbench: Option<String>,
    pub identity: Option<String>,
}

impl Host {
    pub fn start(args: &[&str], envs: &[(&str, &str)]) -> TestResult<Self> {
        Self::start_in(None, args, envs)
    }

    /// Starts the host with `cwd` as its working directory, or the test's own without one.
    pub fn start_in(
        cwd: Option<&std::path::Path>,
        args: &[&str],
        envs: &[(&str, &str)],
    ) -> TestResult<Self> {
        Self::launch(cwd, args, envs, Some(TOKEN))
    }

    /// Starts the host with `token` in `AZUNIVERSE_ADMIN_TOKEN`, or without
    /// one so that it generates its own.
    pub fn start_with_token(
        args: &[&str],
        envs: &[(&str, &str)],
        token: Option<&str>,
    ) -> TestResult<Self> {
        Self::launch(None, args, envs, token)
    }

    fn launch(
        cwd: Option<&std::path::Path>,
        args: &[&str],
        envs: &[(&str, &str)],
        token: Option<&str>,
    ) -> TestResult<Self> {
        let mut command = Command::new(BIN);
        if let Some(cwd) = cwd {
            command.current_dir(cwd);
        }
        command.env_remove("AZUNIVERSE_ADMIN_TOKEN");
        if let Some(token) = token {
            command.env("AZUNIVERSE_ADMIN_TOKEN", token);
        }
        let mut child = command
            .args(args)
            .env_remove("AZUIFER_ACCOUNT_KEY")
            .env_remove("AZUNIVERSE_ADMIN_BIND")
            .env_remove("AZUNIVERSE_ADMIN_TOKEN_FILE")
            .envs(envs.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().ok_or("no stdout")?;
        let mut lines = BufReader::new(stdout).lines();
        let (mut admin, mut identity, mut workbench) = (None, None, None);
        let mut admin_token_file = None;
        loop {
            let line = lines.next().ok_or("host exited before it was ready")??;
            if let Some(url) = line.strip_prefix("admin: ") {
                admin = Some(url.to_owned());
            } else if let Some(path) = line.strip_prefix("admin token file: ") {
                admin_token_file = Some(PathBuf::from(path));
            } else if let Some(url) = line.strip_prefix("identity: ") {
                identity = Some(url.to_owned());
            } else if let Some(url) = line.strip_prefix("workbench: ") {
                workbench = Some(url.to_owned());
            } else if line == "ready" {
                break;
            }
        }
        // Keep draining stdout so later product lines never block the host.
        thread::spawn(move || lines.for_each(drop));
        Ok(Self {
            child,
            stdin,
            admin: admin.ok_or("no admin URL")?,
            admin_token_file,
            workbench,
            identity,
        })
    }

    pub fn identity(&self) -> TestResult<&str> {
        Ok(self.identity.as_deref().ok_or("no identity URL")?)
    }

    /// Closes standard input and waits for the process to exit on its own.
    #[expect(
        clippy::disallowed_methods,
        reason = "waits for a real child process, so the deadline is host time"
    )]
    pub fn stop(mut self) -> TestResult<ExitStatus> {
        self.stdin = None;
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(status) = self.child.try_wait()? {
                return Ok(status);
            }
            if Instant::now() > deadline {
                return Err("host did not stop after its standard input closed".into());
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub struct Reply {
    pub status: u16,
    pub headers: String,
    pub body: String,
    /// The client side of the connection that carried the request.
    pub local: std::net::SocketAddr,
}

impl Reply {
    pub fn json(&self) -> TestResult<Value> {
        Ok(serde_json::from_str(&self.body)?)
    }
}

pub fn http(
    base: &str,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> TestResult<Reply> {
    let authority = base.strip_prefix("http://").ok_or("not http")?;
    let mut fields = vec![("Host", authority)];
    if !matches!(path, "/healthz" | "/readyz")
        && !headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("authorization"))
    {
        fields.push(BEARER);
    }
    fields.extend_from_slice(headers);
    raw_http(base, method, path, &fields, body)
}

pub fn raw_http(
    base: &str,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> TestResult<Reply> {
    let authority = base.strip_prefix("http://").ok_or("not http")?;
    let mut stream = TcpStream::connect(authority)?;
    let local = stream.local_addr()?;
    stream.set_read_timeout(Some(WAIT))?;
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str("\r\n");
    request.push_str(body);
    stream.write_all(request.as_bytes())?;
    let mut raw = String::new();
    stream.read_to_string(&mut raw)?;
    let (head, body) = raw.split_once("\r\n\r\n").ok_or("no header terminator")?;
    let status = head.split(' ').nth(1).ok_or("no status")?.parse()?;
    Ok(Reply {
        status,
        headers: head.to_ascii_lowercase(),
        body: body.to_owned(),
        local,
    })
}

pub fn get(base: &str, path: &str) -> TestResult<Reply> {
    http(base, "GET", path, &[], "")
}

pub fn post(base: &str, path: &str, body: &str) -> TestResult<Reply> {
    http(
        base,
        "POST",
        path,
        &[UI, ("content-type", "application/json")],
        body,
    )
}

pub fn run(args: &[&str]) -> TestResult<Output> {
    Ok(Command::new(BIN)
        .args(args)
        .env_remove("AZUNIVERSE_ADMIN_BIND")
        .env_remove("AZUNIVERSE_ADMIN_TOKEN_FILE")
        .env("AZUNIVERSE_ADMIN_TOKEN", TOKEN)
        .stdin(Stdio::null())
        .output()?)
}

pub fn eventually(check: impl FnMut() -> TestResult<bool>) -> TestResult {
    eventually_within(WAIT, check)
}

/// Polls `check` until it holds or `limit` passes.
#[expect(
    clippy::disallowed_methods,
    reason = "polls a real child process, so the deadline is host time"
)]
pub fn eventually_within(
    limit: Duration,
    mut check: impl FnMut() -> TestResult<bool>,
) -> TestResult {
    let deadline = Instant::now() + limit;
    while !check()? {
        if Instant::now() > deadline {
            return Err("condition not met in time".into());
        }
        thread::sleep(Duration::from_millis(25));
    }
    Ok(())
}

pub const SERVE: &[&str] = &[
    "serve",
    "--in-memory",
    "--admin-port",
    "0",
    "--identity-port",
    "0",
    "--shutdown-on-stdin-eof",
];
