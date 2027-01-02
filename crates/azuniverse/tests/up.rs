//! `azuniverse up` against a real stand-in product, with no example or external binary.
//!
//! This target has no libtest harness. With `FAKE_PRODUCT_LOG` set, the binary
//! acts as the product: it records its arguments and admin requests in that
//! file, registers with `AZUNIVERSE_ADMIN_URL`, and exits cleanly when standard
//! input closes (or at once with `FAKE_PRODUCT_EXIT_CODE`). Without it, the
//! binary copies itself onto a temporary `PATH` as `fake-product` and runs the
//! tests, so `cargo test --tests` (as `cargo llvm-cov` runs it) needs nothing else.

mod common;

use std::{
    env, fs,
    fs::OpenOptions,
    io::{self, BufRead as _, BufReader, Read as _, Write as _},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
    sync::{Arc, Mutex},
    thread,
};

use azuniverse_runtime::{AdminToken, RuntimeArgs, RuntimeDefaults};
use common::{BIN, Host, TestResult, eventually, get, post};
use tempfile::TempDir;

const PRODUCT: &str = "fake-product";

type Case = (&'static str, fn() -> TestResult);

#[expect(
    clippy::disallowed_methods,
    reason = "the test binary doubles as a fake product, selected by its environment at startup"
)]
fn main() -> ExitCode {
    if let Ok(log) = env::var("FAKE_PRODUCT_LOG") {
        return match product(&log) {
            Ok(code) => code,
            Err(error) => {
                eprintln!("{PRODUCT}: {error}");
                ExitCode::from(2)
            }
        };
    }
    let tests: [Case; 4] = [
        (
            "up_launches_products_fans_out_the_clock_and_stops_them",
            up_launches_products_fans_out_the_clock_and_stops_them,
        ),
        (
            "up_fails_for_missing_or_crashing_products",
            up_fails_for_missing_or_crashing_products,
        ),
        (
            "up_reports_incompatible_controls_before_starting",
            up_reports_incompatible_controls_before_starting,
        ),
        (
            "up_issues_product_certificates_the_explorer_trusts",
            up_issues_product_certificates_the_explorer_trusts,
        ),
    ];
    let mut failed = 0;
    for (name, test) in tests {
        match test() {
            Ok(()) => println!("test {name} ... ok"),
            Err(error) => {
                failed += 1;
                println!("test {name} ... FAILED\n  {error}");
            }
        }
    }
    println!(
        "\ntest result: {}. {} passed; {failed} failed",
        if failed == 0 { "ok" } else { "FAILED" },
        tests.len() - failed
    );
    if failed == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// A temporary `PATH` directory holding a copy of this binary named `fake-product`.
fn product_path() -> TestResult<(TempDir, PathBuf)> {
    let dir = tempfile::tempdir()?;
    let file = if cfg!(windows) {
        format!("{PRODUCT}.exe")
    } else {
        PRODUCT.to_owned()
    };
    fs::copy(env::current_exe()?, dir.path().join(file))?;
    let path = dir.path().to_path_buf();
    Ok((dir, path))
}

fn path_str(path: &Path) -> TestResult<&str> {
    Ok(path.to_str().ok_or("non-UTF-8 path")?)
}

fn up_launches_products_fans_out_the_clock_and_stops_them() -> TestResult {
    let (_bin, path) = product_path()?;
    let data = tempfile::tempdir()?;
    let log = data.path().join("product.log");
    let host = Host::start(
        &[
            "up",
            "--with",
            PRODUCT,
            "--in-memory",
            "--admin-port",
            "0",
            "--identity-port",
            "0",
            "--test-clock=2026-01-01T00:00:00Z",
            "--fault-injection",
            "--shutdown-on-stdin-eof",
        ],
        &[
            ("PATH", path_str(&path)?),
            ("FAKE_PRODUCT_LOG", path_str(&log)?),
        ],
    )?;

    eventually(|| {
        let services = get(&host.admin, "/discovery/services")?.json()?;
        Ok(services["services"]
            .as_array()
            .is_some_and(|list| list.iter().any(|service| service["name"] == PRODUCT)))
    })?;
    let advanced = post(&host.admin, "/clock/advance?by=PT1H", "{}")?.json()?;
    assert_eq!(advanced["products"][0]["service"], PRODUCT);
    assert_eq!(advanced["products"][0]["status"], 200);
    // Back in time, in a form a product might read differently from the host.
    let set = "/clock/set?at=2025-12-31T10:00:00.1239%2B10:00";
    assert_eq!(post(&host.admin, set, "{}")?.status, 200);
    assert_eq!(post(&host.admin, "/clock/set?at=soon", "{}")?.status, 400);

    assert!(host.stop()?.success());
    let lines = fs::read_to_string(&log)?;
    #[cfg(target_os = "linux")]
    {
        let expected = allowed_cpus()?;
        let actual = lines.lines().find(|s| s.starts_with("Cpus_allowed_list:"));
        println!("up: parent {expected}, product {actual:?}");
        assert_eq!(
            actual,
            Some(expected.as_str()),
            "product inherited a worker's CPU mask"
        );
    }
    assert!(
        lines.contains("args serve --shutdown-on-stdin-eof --in-memory --location "),
        "{lines}"
    );
    assert!(
        lines.contains(&format!(
            "{}{PRODUCT} --test-clock=2026-01-01T00:00:00.000Z --fault-injection",
            std::path::MAIN_SEPARATOR
        )),
        "{lines}"
    );
    assert!(
        lines.lines().any(|line| line == "registered 200"),
        "{lines}"
    );
    assert!(
        lines.contains("request POST /clock/advance?by=PT1H"),
        "{lines}"
    );
    assert!(
        lines.contains("request POST /clock/set?at=2025-12-31T00:00:00.123Z"),
        "{lines}"
    );
    assert_eq!(lines.matches("/clock/set").count(), 1, "{lines}");
    assert!(
        lines.trim_end().ends_with("stopped"),
        "graceful stop: {lines}"
    );
    Ok(())
}

fn up_reports_incompatible_controls_before_starting() -> TestResult {
    let (_bin, path) = product_path()?;
    let data = tempfile::tempdir()?;
    let log = data.path().join("product.log");
    let location = data.path().join("host");
    for name in ["azcipher", "azcrate", "limited"] {
        fs::copy(
            env::current_exe()?,
            path.join(format!("{name}{}", env::consts::EXE_SUFFIX)),
        )?;
    }
    let result = Command::new(BIN)
        .args([
            "up",
            "--with",
            "fake-product,limited,azcipher,azcrate",
            "--test-clock=2026-01-01T00:00:00Z",
            "--fault-injection",
            "--product-setting",
            "azcrate.registry=http://127.0.0.1:5000",
            "--location",
        ])
        .arg(&location)
        .env("PATH", path)
        .env("FAKE_PRODUCT_LOG", &log)
        .stdin(Stdio::null())
        .output()?;
    assert!(!result.status.success());
    let error = String::from_utf8(result.stderr)?;
    for text in [
        "limited",
        "--test-clock=2026-01-01T00:00:00.000Z",
        "--fault-injection",
    ] {
        assert!(error.contains(text), "{error}");
    }
    assert!(!location.exists());
    assert!(!log.exists());
    assert!(!error.contains("azcipher"));
    assert!(!error.contains("azcrate"));
    Ok(())
}

fn up_fails_for_missing_or_crashing_products() -> TestResult {
    let (_bin, path) = product_path()?;
    let up = [
        "up",
        "--in-memory",
        "--admin-port",
        "0",
        "--identity-port",
        "0",
        "--with",
    ];
    let missing = Command::new(BIN)
        .args(up)
        .arg("no-such-product")
        .env("PATH", &path)
        .stdin(Stdio::null())
        .output()?;
    assert!(!missing.status.success());
    assert!(String::from_utf8(missing.stderr)?.contains("not found on PATH"));

    let data = tempfile::tempdir()?;
    let log = data.path().join("product.log");
    let crashed = Command::new(BIN)
        .args(up)
        .arg(PRODUCT)
        .env("PATH", &path)
        .env("FAKE_PRODUCT_LOG", &log)
        .env("FAKE_PRODUCT_EXIT_CODE", "3")
        .stdin(Stdio::null())
        .output()?;
    assert!(!crashed.status.success());
    assert!(String::from_utf8(crashed.stderr)?.contains("exited unexpectedly"));
    assert!(fs::read_to_string(&log)?.contains("exit 3"));

    // Without its required setting, a product is skipped and the stack still runs.
    fs::copy(
        env::current_exe()?,
        path.join(format!("azcrate{}", env::consts::EXE_SUFFIX)),
    )?;
    let skipped = Command::new(BIN)
        .args(up)
        .args(["azcrate", "--shutdown-on-stdin-eof"])
        .env("PATH", &path)
        .env("FAKE_PRODUCT_LOG", &log)
        .stdin(Stdio::null())
        .output()?;
    let error = String::from_utf8(skipped.stderr)?;
    assert!(skipped.status.success(), "{error}");
    assert!(
        error.contains(
            "product azcrate: skipped; it needs --product-setting azcrate.registry=<value>"
        ),
        "{error}"
    );
    assert_eq!(fs::read_to_string(&log)?.matches("args ").count(), 1);
    Ok(())
}

fn up_issues_product_certificates_the_explorer_trusts() -> TestResult {
    let (_bin, path) = product_path()?;
    fs::copy(
        env::current_exe()?,
        path.join(format!("azcipher{}", env::consts::EXE_SUFFIX)),
    )?;
    let data = tempfile::tempdir()?;
    let log = data.path().join("product.log");
    let location = data.path().join("host");
    let host = Host::start(
        &[
            "up",
            "--with",
            "azcipher",
            "--location",
            path_str(&location)?,
            "--admin-port",
            "0",
            "--identity-port",
            "0",
            "--tls-name",
            "azcipher=extra.localhost",
            "--shutdown-on-stdin-eof",
        ],
        &[
            ("PATH", path_str(&path)?),
            ("FAKE_PRODUCT_LOG", path_str(&log)?),
        ],
    )?;
    eventually(|| {
        let services = get(&host.admin, "/discovery/services")?.json()?;
        Ok(services["services"]
            .as_array()
            .is_some_and(|list| list.iter().any(|service| service["name"] == "azcipher")))
    })?;
    // The explorer trusts only the host CA and checks the registered vault name.
    let reply = get(
        &host.admin,
        "/ui/api/explore/azcipher/secrets?api-version=7.4",
    )?;
    assert_eq!(
        (reply.status, reply.body.as_str()),
        (200, "vault over tls"),
        "{}",
        reply.body
    );
    assert!(host.stop()?.success());

    let lines = fs::read_to_string(&log)?;
    let names = lines
        .lines()
        .find_map(|line| line.strip_prefix("names "))
        .ok_or("no certificate names logged")?;
    for name in ["*.vault.azcipher.localhost", "extra.localhost", "localhost"] {
        assert!(names.split(',').any(|found| found == name), "{names}");
    }
    let leaves = location.join("product-tls.d");
    assert!(leaves.join("azcipher-key.pem").is_file());
    assert!(!fs::read_to_string(leaves.join("azcipher-cert.pem"))?.contains("PRIVATE KEY"));
    // The CA key stays in the host folder, never in a product's.
    let mut bundles = Vec::new();
    let mut folders = vec![location.clone()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                folders.push(entry.path());
            } else if entry.file_name() == "local-ca.pem" {
                bundles.push(entry.path());
            }
        }
    }
    assert_eq!(bundles, [location.join("local-ca.pem")]);
    Ok(())
}

// The stand-in product.

#[cfg(target_os = "linux")]
fn allowed_cpus() -> io::Result<String> {
    fs::read_to_string("/proc/thread-self/status")?
        .lines()
        .find(|line| line.starts_with("Cpus_allowed_list:"))
        .map(str::to_owned)
        .ok_or_else(|| io::Error::other("missing CPU mask"))
}

#[expect(
    clippy::disallowed_methods,
    reason = "the fake product reads the arguments and environment `up` passes it, as a real product's startup does"
)]
fn product(log: &str) -> io::Result<ExitCode> {
    if env::args().any(|arg| arg == "--help") {
        let limited = env::current_exe()?
            .file_stem()
            .is_some_and(|name| name == "limited");
        return Ok(ExitCode::from(if limited { 2 } else { 0 }));
    }
    let log = Arc::new(Mutex::new(
        OpenOptions::new().create(true).append(true).open(log)?,
    ));
    let write = |line: String| -> io::Result<()> {
        let mut file = log
            .lock()
            .map_err(|_| io::Error::other("log lock poisoned"))?;
        writeln!(file, "{line}")?;
        file.flush()
    };
    let args: Vec<String> = env::args().skip(1).collect();
    write(format!("args {}", args.join(" ")))?;
    #[cfg(target_os = "linux")]
    write(allowed_cpus()?)?;
    if let Ok(code) = env::var("FAKE_PRODUCT_EXIT_CODE") {
        let code = code.parse::<u8>().map_err(io::Error::other)?;
        write(format!("exit {code}"))?;
        return Ok(ExitCode::from(code));
    }

    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let admin_url = format!("http://{}", listener.local_addr()?);
    let token = AdminToken::generate()?;
    let server_token = token.clone();
    let server_log = Arc::clone(&log);
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            if let Ok(line) = answer(stream, &server_token)
                && let Ok(mut file) = server_log.lock()
            {
                let _ = writeln!(file, "request {line}");
                let _ = file.flush();
            }
        }
    });

    let option = |flag: &str| {
        args.iter()
            .position(|arg| arg == flag)
            .and_then(|index| args.get(index + 1))
    };
    let mut endpoints = Vec::new();
    if let (Some(cert), Some(key)) = (option("--tls-cert"), option("--tls-key")) {
        let identity = azuniverse_tls::Identity::load_pem(Path::new(cert), Path::new(key))
            .map_err(io::Error::other)?;
        write(format!(
            "names {}",
            identity.dns_names().map_err(io::Error::other)?.join(",")
        ))?;
        let config = Arc::new(identity.server_config().map_err(io::Error::other)?);
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let port = listener.local_addr()?.port();
        endpoints.push(serde_json::json!({
            "name": "vault",
            "url": format!("https://demo.vault.azcipher.localhost:{port}"),
            "port": port,
        }));
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let _ = serve_tls(stream, Arc::clone(&config));
            }
        });
    }
    let name = env::current_exe()?
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or(PRODUCT)
        .to_owned();

    let host = env::var("AZUNIVERSE_ADMIN_URL").map_err(io::Error::other)?;
    let client = RuntimeArgs::default()
        .resolve(&RuntimeDefaults {
            product: "azuniverse",
            location: PathBuf::from("azuniverse-data"),
            admin_port: 10010,
        })
        .map_err(io::Error::other)?
        .admin_client_at(&host)
        .map_err(io::Error::other)?;
    let reply = client
        .send_json(
            "POST",
            "/discovery/register",
            &serde_json::json!({
                "name": name,
                "admin_url": admin_url,
                "admin_token": token.expose(),
                "endpoints": endpoints,
            }),
        )
        .map_err(io::Error::other)?;
    write(format!("registered {}", reply.status))?;

    io::copy(&mut io::stdin().lock(), &mut io::sink())?;
    write("stopped".to_owned())?;
    Ok(ExitCode::SUCCESS)
}

/// Answers one HTTPS request with `vault over tls`.
fn serve_tls(stream: TcpStream, config: Arc<rustls::ServerConfig>) -> io::Result<()> {
    let connection = rustls::ServerConnection::new(config).map_err(io::Error::other)?;
    let mut stream = rustls::StreamOwned::new(connection, stream);
    let mut head = Vec::new();
    let mut byte = [0; 1];
    while !head.ends_with(b"\r\n\r\n") {
        stream.read_exact(&mut byte)?;
        head.push(byte[0]);
    }
    stream.write_all(
        b"HTTP/1.1 200 OK\r\nContent-Length: 14\r\nConnection: close\r\n\r\nvault over tls",
    )?;
    stream.flush()?;
    stream.conn.send_close_notify();
    stream.flush()
}

/// Reads one request and answers `200 {}`; returns the request line.
fn answer(stream: TcpStream, token: &AdminToken) -> io::Result<String> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    reader.read_line(&mut request_line)?;
    let mut length = 0;
    let mut authorized = false;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header)? == 0 || header == "\r\n" {
            break;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().unwrap_or(0);
        } else if let Some((name, value)) = header.split_once(':')
            && name.eq_ignore_ascii_case("authorization")
            && let Some(value) = value.trim().strip_prefix("Bearer ")
        {
            authorized = token.matches(value.as_bytes());
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    let mut stream = stream;
    let status = if authorized {
        "200 OK"
    } else {
        "401 Unauthorized"
    };
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
    )?;
    Ok(request_line.trim_end().to_owned())
}
