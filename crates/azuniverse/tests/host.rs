//! Real `azuniverse` processes on loopback ports: exit codes, state and wire behavior.

use std::{
    error::Error,
    fs,
    io::{BufRead as _, BufReader, Read as _, Write as _},
    net::TcpStream,
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, ExitStatus, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

use serde_json::Value;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const BIN: &str = env!("CARGO_BIN_EXE_azuniverse");
const WAIT: Duration = Duration::from_secs(30);
const UI: (&str, &str) = ("x-azuniverse-ui", "1");

struct Host {
    child: Child,
    stdin: Option<ChildStdin>,
    admin: String,
    identity: Option<String>,
}

impl Host {
    fn start(args: &[&str], envs: &[(&str, &str)]) -> TestResult<Self> {
        let mut child = Command::new(BIN)
            .args(args)
            .envs(envs.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().ok_or("no stdout")?;
        let mut lines = BufReader::new(stdout).lines();
        let (mut admin, mut identity) = (None, None);
        loop {
            let line = lines.next().ok_or("host exited before it was ready")??;
            if let Some(url) = line.strip_prefix("admin: ") {
                admin = Some(url.to_owned());
            } else if let Some(url) = line.strip_prefix("identity: ") {
                identity = Some(url.to_owned());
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
            identity,
        })
    }

    fn identity(&self) -> TestResult<&str> {
        Ok(self.identity.as_deref().ok_or("no identity URL")?)
    }

    /// Closes standard input and waits for the process to exit on its own.
    fn stop(mut self) -> TestResult<ExitStatus> {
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

struct Reply {
    status: u16,
    headers: String,
    body: String,
}

impl Reply {
    fn json(&self) -> TestResult<Value> {
        Ok(serde_json::from_str(&self.body)?)
    }
}

fn http(
    base: &str,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> TestResult<Reply> {
    let authority = base.strip_prefix("http://").ok_or("not http")?;
    let mut stream = TcpStream::connect(authority)?;
    stream.set_read_timeout(Some(WAIT))?;
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\nContent-Length: {}\r\n",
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
    })
}

fn get(base: &str, path: &str) -> TestResult<Reply> {
    http(base, "GET", path, &[], "")
}

fn post(base: &str, path: &str, body: &str) -> TestResult<Reply> {
    http(
        base,
        "POST",
        path,
        &[UI, ("content-type", "application/json")],
        body,
    )
}

fn run(args: &[&str]) -> TestResult<Output> {
    Ok(Command::new(BIN).args(args).stdin(Stdio::null()).output()?)
}

fn eventually(mut check: impl FnMut() -> TestResult<bool>) -> TestResult {
    let deadline = Instant::now() + WAIT;
    while !check()? {
        if Instant::now() > deadline {
            return Err("condition not met in time".into());
        }
        thread::sleep(Duration::from_millis(25));
    }
    Ok(())
}

const SERVE: &[&str] = &[
    "serve",
    "--in-memory",
    "--admin-port",
    "0",
    "--identity-port",
    "0",
    "--shutdown-on-stdin-eof",
];

#[test]
fn health_status_ui_and_discovery_are_served_until_stdin_closes() -> TestResult {
    let host = Host::start(SERVE, &[])?;
    let health = get(&host.admin, "/healthz")?;
    assert_eq!((health.status, health.body.as_str()), (200, "ok\n"));
    assert_eq!(get(&host.admin, "/readyz")?.status, 200);

    let status = get(&host.admin, "/status")?.json()?;
    assert_eq!(status["product"], "azuniverse");
    assert_eq!(status["ready"], true);
    assert_eq!(status["identity_url"].as_str(), host.identity.as_deref());
    assert_eq!(status["test_clock"], false);
    assert_eq!(status["managed_identity"], false);
    assert!(
        status["ca_certificate"]
            .as_str()
            .is_some_and(|path| path.ends_with("ca-cert.pem"))
    );

    let ui = get(&host.admin, "/ui")?;
    assert_eq!(ui.status, 200);
    assert!(ui.body.contains("Azuniverse admin"));
    assert!(ui.headers.contains("content-security-policy"));

    let services = get(&host.admin, "/discovery/services")?.json()?;
    assert_eq!(services["services"][0]["name"], "azuniverse");
    assert_eq!(
        services["services"][0]["endpoints"][0]["url"].as_str(),
        host.identity.as_deref()
    );
    // Opt-in features are off: their routes do not exist.
    assert_eq!(get(&host.admin, "/clock")?.status, 404);
    assert_eq!(get(&host.admin, "/faults")?.status, 404);

    assert!(host.stop()?.success());
    Ok(())
}

#[test]
fn clock_controls_and_checkpoints_change_the_shared_clock() -> TestResult {
    let mut args = SERVE.to_vec();
    args.push("--test-clock=2026-01-01T00:00:00Z");
    let host = Host::start(&args, &[])?;
    let start = 1_767_225_600_000_i64;

    let clock = get(&host.admin, "/clock")?.json()?;
    assert_eq!(
        (clock["unix_ms"].as_i64(), clock["frozen"].as_bool()),
        (Some(start), Some(true))
    );
    assert_eq!(
        get(&host.admin, "/status")?.json()?["clock_unix_ms"].as_i64(),
        Some(start)
    );

    let refused = http(&host.admin, "POST", "/clock/advance?by=PT1H", &[], "")?;
    assert_eq!(refused.status, 403, "mutations need the UI header");
    assert_eq!(
        get(&host.admin, "/clock")?.json()?["unix_ms"].as_i64(),
        Some(start)
    );

    let advanced = post(&host.admin, "/clock/advance?by=PT1H", "{}")?.json()?;
    assert_eq!(
        advanced["clock"]["unix_ms"].as_i64(),
        Some(start + 3_600_000)
    );
    assert_eq!(advanced["products"], Value::Array(Vec::new()));
    assert_eq!(
        post(&host.admin, "/clock/advance?by=P1M", "{}")?.status,
        400
    );

    let set = post(&host.admin, "/clock/set?at=2030-01-01T00:00:00Z", "{}")?.json()?;
    assert_eq!(set["clock"]["time"], "2030-01-01T00:00:00.000Z");
    assert_eq!(
        post(&host.admin, "/checkpoints", r#"{"name":"start"}"#)?.status,
        201
    );
    assert_eq!(
        post(&host.admin, "/checkpoints", r#"{"name":"../x"}"#)?.status,
        400
    );

    let resumed = post(&host.admin, "/clock/resume", "{}")?.json()?;
    assert_eq!(resumed["clock"]["frozen"], false);
    let frozen = post(&host.admin, "/clock/freeze", "{}")?.json()?;
    assert_eq!(frozen["clock"]["frozen"], true);
    post(&host.admin, "/clock/advance?by=P1D", "{}")?;

    let listed = get(&host.admin, "/checkpoints")?.json()?;
    assert_eq!(listed["checkpoints"][0]["name"], "start");
    let restored = post(&host.admin, "/checkpoints/start/restore", "{}")?.json()?;
    assert_eq!(restored["clock"]["time"], "2030-01-01T00:00:00.000Z");
    assert_eq!(restored["clock"]["frozen"], true);
    assert_eq!(
        post(&host.admin, "/checkpoints/missing/restore", "{}")?.status,
        404
    );

    assert!(host.stop()?.success());
    Ok(())
}

#[test]
fn issuer_mints_tokens_and_faults_and_requests_cover_it() -> TestResult {
    let mut args = SERVE.to_vec();
    args.extend([
        "--fault-injection",
        "--fault-seed",
        "7",
        "--managed-identity",
    ]);
    let host = Host::start(&args, &[])?;
    let identity = host.identity()?;

    let discovery = get(identity, "/.well-known/openid-configuration")?.json()?;
    assert_eq!(discovery["jwks_uri"], format!("{identity}/jwks"));
    let jwks = get(identity, "/jwks")?.json()?;
    let kid = jwks["keys"][0]["kid"].as_str().ok_or("no kid")?.to_owned();

    let form = "grant_type=client_credentials&client_id=app&client_secret=s&scope=api%3A%2F%2Fdemo%2F.default";
    let token = http(
        identity,
        "POST",
        "/oauth2/v2.0/token",
        &[("content-type", "application/x-www-form-urlencoded")],
        form,
    )?
    .json()?;
    let access_token = token["access_token"].as_str().ok_or("no token")?;
    assert_eq!(access_token.split('.').count(), 3);
    assert!(token["expires_in"].as_u64().is_some_and(|ttl| ttl > 0));

    // The managed-identity header comes only from the explicit environment export.
    let dotenv = run(&["env", "--shell", "dotenv", "--admin-url", &host.admin])?;
    assert!(
        dotenv.status.success(),
        "{}",
        String::from_utf8_lossy(&dotenv.stderr)
    );
    let dotenv = String::from_utf8(dotenv.stdout)?;
    let header = dotenv
        .lines()
        .find_map(|line| line.strip_prefix("IDENTITY_HEADER="))
        .ok_or("no IDENTITY_HEADER")?
        .trim_matches(['"', '\''])
        .to_owned();
    let path = "/metadata/identity/oauth2/token?resource=https%3A%2F%2Fvault.azure.net&api-version=2019-08-01";
    assert!(matches!(get(identity, path)?.status, 401 | 403));
    let managed = http(identity, "GET", path, &[("X-IDENTITY-HEADER", &header)], "")?.json()?;
    assert_eq!(managed["token_type"], "Bearer");
    assert_eq!(managed["resource"], "https://vault.azure.net");

    let reset = post(&host.admin, "/faults", r#"{"reset":true}"#)?;
    assert_eq!(reset.status, 400);
    let added = post(
        &host.admin,
        "/faults",
        r#"{"path_prefix":"/jwks","status":503,"remaining":1,"retry_after_secs":2}"#,
    )?;
    assert_eq!(added.status, 201);
    assert_eq!(
        get(&host.admin, "/faults")?.json()?["rules"][0]["rule"]["status"],
        503
    );
    let faulted = get(identity, "/jwks")?;
    assert_eq!(faulted.status, 503);
    assert!(faulted.headers.contains("retry-after: 2"));
    assert_eq!(
        get(identity, "/jwks")?.json()?["keys"][0]["kid"].as_str(),
        Some(kid.as_str())
    );
    assert_eq!(
        get(&host.admin, "/faults")?.json()?["rules"],
        Value::Array(Vec::new())
    );
    assert_eq!(
        http(&host.admin, "DELETE", "/faults/99", &[UI], "")?.status,
        404
    );

    let log = get(&host.admin, "/requests?path_prefix=/jwks")?;
    let report = log.json()?;
    let statuses: Vec<_> = report["requests"]
        .as_array()
        .ok_or("no requests")?
        .iter()
        .filter_map(|entry| entry["status"].as_u64())
        .collect();
    assert_eq!(statuses, [200, 503, 200], "newest first");
    let everything = get(&host.admin, "/requests?limit=1000")?.body;
    let status = get(&host.admin, "/status")?.body;
    for public in [&everything, &status] {
        assert!(!public.contains(&header), "the identity header leaked");
        assert!(!public.contains(access_token), "a token leaked");
    }

    assert!(host.stop()?.success());
    Ok(())
}

#[test]
fn env_prints_each_shell_and_needs_a_running_host() -> TestResult {
    let mut args = SERVE.to_vec();
    args.push("--managed-identity");
    let host = Host::start(&args, &[])?;
    let identity_endpoint = format!("{}/metadata/identity/oauth2/token", host.identity()?);
    for (shell, prefix) in [
        ("bash", "export IDENTITY_ENDPOINT='"),
        ("powershell", "$env:IDENTITY_ENDPOINT = '"),
        ("cmd", "set IDENTITY_ENDPOINT="),
        ("dotenv", "IDENTITY_ENDPOINT="),
    ] {
        let output = run(&["env", "--shell", shell, "--admin-url", &host.admin])?;
        assert!(output.status.success(), "{shell}");
        let text = String::from_utf8(output.stdout)?;
        let line = text
            .lines()
            .find(|line| line.starts_with(prefix))
            .ok_or(shell)?;
        assert!(line.contains(&identity_endpoint), "{shell}: {line}");
        assert!(text.contains("IDENTITY_HEADER"), "{shell}");
        assert!(text.contains("SSL_CERT_FILE"), "{shell}");
        assert!(text.contains("ca-cert.pem"), "{shell}");
    }
    let refused = http(
        &host.admin,
        "POST",
        "/env",
        &[("content-type", "application/json")],
        r#"{"shell":"bash"}"#,
    )?;
    assert_eq!(refused.status, 403);
    assert!(host.stop()?.success());

    let unreachable = run(&[
        "env",
        "--shell",
        "bash",
        "--admin-url",
        "http://127.0.0.1:1",
    ])?;
    assert!(!unreachable.status.success());
    assert!(String::from_utf8(unreachable.stderr)?.contains("not reachable"));
    Ok(())
}

#[test]
fn ca_export_reads_the_persisted_public_certificate() -> TestResult {
    let data = tempfile::tempdir()?;
    let location = data.path().join("state");
    let location_arg = location.to_str().ok_or("path")?;

    let missing = run(&[
        "ca",
        "export",
        "--format",
        "pem",
        "--location",
        location_arg,
    ])?;
    assert!(!missing.status.success(), "no CA has been created yet");

    let host = Host::start(
        &[
            "serve",
            "--location",
            location_arg,
            "--admin-port",
            "0",
            "--identity-port",
            "0",
            "--shutdown-on-stdin-eof",
        ],
        &[],
    )?;
    assert!(host.stop()?.success());

    let pem = run(&[
        "ca",
        "export",
        "--format",
        "pem",
        "--location",
        location_arg,
    ])?;
    assert!(
        pem.status.success(),
        "{}",
        String::from_utf8_lossy(&pem.stderr)
    );
    let pem = String::from_utf8(pem.stdout)?;
    assert!(pem.starts_with("-----BEGIN CERTIFICATE-----"));
    assert!(!pem.contains("PRIVATE KEY"));
    assert_eq!(fs::read_to_string(location.join("ca-cert.pem"))?, pem);

    let pfx_path = data.path().join("trust.pfx");
    let pfx_arg = pfx_path.to_str().ok_or("path")?;
    let pfx = run(&[
        "ca",
        "export",
        "--format",
        "pfx",
        "--location",
        location_arg,
        "--output",
        pfx_arg,
    ])?;
    assert!(pfx.status.success());
    assert!(fs::metadata(&pfx_path)?.len() > 0);
    let again = run(&[
        "ca",
        "export",
        "--format",
        "pfx",
        "--location",
        location_arg,
        "--output",
        pfx_arg,
    ])?;
    assert!(
        !again.status.success(),
        "an existing output is never overwritten"
    );

    // Restarting reuses the persisted CA.
    let host = Host::start(
        &[
            "serve",
            "--location",
            location_arg,
            "--admin-port",
            "0",
            "--no-identity",
            "--shutdown-on-stdin-eof",
        ],
        &[],
    )?;
    assert!(host.stop()?.success());
    assert_eq!(fs::read_to_string(location.join("ca-cert.pem"))?, pem);
    Ok(())
}

#[test]
fn unsafe_binds_are_refused_before_listening() -> TestResult {
    let ui = run(&[
        "serve",
        "--in-memory",
        "--bind",
        "0.0.0.0",
        "--admin-port",
        "0",
        "--no-identity",
    ])?;
    assert!(!ui.status.success());
    assert!(String::from_utf8(ui.stderr)?.contains("--ui-allow-remote"));

    let issuer = run(&[
        "serve",
        "--in-memory",
        "--bind",
        "0.0.0.0",
        "--admin-port",
        "0",
        "--no-ui",
    ])?;
    assert!(!issuer.status.success());
    assert!(String::from_utf8(issuer.stderr)?.contains("loopback"));

    let clock = run(&[
        "serve",
        "--in-memory",
        "--bind",
        "0.0.0.0",
        "--test-clock",
        "--no-ui",
        "--no-identity",
    ])?;
    assert!(!clock.status.success());
    assert!(String::from_utf8(clock.stderr)?.contains("--test-clock requires loopback"));
    Ok(())
}

/// The examples directory next to the built binary holds `fake-product`.
fn examples_dir() -> TestResult<PathBuf> {
    let dir = Path::new(BIN)
        .parent()
        .ok_or("no target dir")?
        .join("examples");
    let name = if cfg!(windows) {
        "fake-product.exe"
    } else {
        "fake-product"
    };
    if !dir.join(name).is_file() {
        return Err(format!(
            "{} is missing; build the examples",
            dir.join(name).display()
        )
        .into());
    }
    Ok(dir)
}

#[test]
fn up_launches_products_fans_out_the_clock_and_stops_them() -> TestResult {
    let examples = examples_dir()?;
    let data = tempfile::tempdir()?;
    let log = data.path().join("product.log");
    let log_arg = log.to_str().ok_or("path")?;
    let path_arg = examples.to_str().ok_or("path")?;
    let host = Host::start(
        &[
            "up",
            "--with",
            "fake-product",
            "--in-memory",
            "--admin-port",
            "0",
            "--identity-port",
            "0",
            "--test-clock=2026-01-01T00:00:00Z",
            "--shutdown-on-stdin-eof",
        ],
        &[("PATH", path_arg), ("FAKE_PRODUCT_LOG", log_arg)],
    )?;

    eventually(|| {
        let services = get(&host.admin, "/discovery/services")?.json()?;
        Ok(services["services"]
            .as_array()
            .is_some_and(|list| list.iter().any(|service| service["name"] == "fake-product")))
    })?;
    let advanced = post(&host.admin, "/clock/advance?by=PT1H", "{}")?.json()?;
    assert_eq!(advanced["products"][0]["service"], "fake-product");
    assert_eq!(advanced["products"][0]["status"], 200);

    assert!(host.stop()?.success());
    let lines = fs::read_to_string(&log)?;
    assert!(
        lines.contains(
            "args serve --shutdown-on-stdin-eof --in-memory --test-clock=2026-01-01T00:00:00.000Z"
        ),
        "{lines}"
    );
    assert!(lines.contains("registered HTTP/1.1 200"), "{lines}");
    assert!(
        lines.contains("request POST /clock/advance?by=PT1H"),
        "{lines}"
    );
    assert!(
        lines.trim_end().ends_with("stopped"),
        "graceful stop: {lines}"
    );
    Ok(())
}

#[test]
fn up_fails_for_missing_or_crashing_products() -> TestResult {
    let examples = examples_dir()?;
    let path_arg = examples.to_str().ok_or("path")?;
    let missing = Command::new(BIN)
        .args([
            "up",
            "--with",
            "no-such-product",
            "--in-memory",
            "--admin-port",
            "0",
            "--identity-port",
            "0",
        ])
        .env("PATH", path_arg)
        .stdin(Stdio::null())
        .output()?;
    assert!(!missing.status.success());
    assert!(String::from_utf8(missing.stderr)?.contains("not found on PATH"));

    let data = tempfile::tempdir()?;
    let log = data.path().join("product.log");
    let crashed = Command::new(BIN)
        .args([
            "up",
            "--with",
            "fake-product",
            "--in-memory",
            "--admin-port",
            "0",
            "--identity-port",
            "0",
        ])
        .env("PATH", path_arg)
        .env("FAKE_PRODUCT_LOG", &log)
        .env("FAKE_PRODUCT_EXIT_CODE", "3")
        .stdin(Stdio::null())
        .output()?;
    assert!(!crashed.status.success());
    assert!(String::from_utf8(crashed.stderr)?.contains("exited unexpectedly"));
    assert!(fs::read_to_string(&log)?.contains("exit 3"));
    Ok(())
}
