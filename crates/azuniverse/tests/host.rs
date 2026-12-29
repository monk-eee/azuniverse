//! Real `azuniverse` processes on loopback ports: exit codes, state and wire behavior.

mod common;

use std::fs;

use common::{BEARER, Host, SERVE, TestResult, UI, get, http, post, raw_http, run};
use serde_json::Value;

#[test]
fn testkit_and_env_cli_read_the_generated_host_token() -> TestResult {
    use azuniverse_runtime::{ProductEnv, RuntimeArgs, RuntimeDefaults};

    let data = tempfile::tempdir()?;
    let path = data.path().to_str().ok_or("non-UTF-8 data directory")?;
    let args = [
        "serve",
        "--location",
        path,
        "--admin-port",
        "0",
        "--no-identity",
        "--shutdown-on-stdin-eof",
    ];
    let host = Host::start_with_token(&args, &[], None)?;
    let token_file = data.path().join(azuniverse_runtime::ADMIN_TOKEN_FILE);
    assert_eq!(host.admin_token_file.as_deref(), Some(token_file.as_path()));
    let config = RuntimeArgs::default().resolve_in(
        &RuntimeDefaults {
            product: "azuniverse",
            location: data.path().to_owned(),
            admin_port: 10010,
        },
        &ProductEnv::default(),
    )?;
    let client = azuniverse_testkit::admin_client(&config, &host.admin)?;
    assert_eq!(client.get("/status")?.status, 200);
    let output = std::process::Command::new(common::BIN)
        .args([
            "env",
            "--location",
            path,
            "--admin-url",
            &host.admin,
            "--shell",
            "dotenv",
        ])
        .env_remove("AZUNIVERSE_ADMIN_TOKEN")
        .env_remove("AZUNIVERSE_ADMIN_TOKEN_FILE")
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let token = fs::read_to_string(token_file)?;
    assert!(!String::from_utf8(output.stdout)?.contains(&token));
    assert!(!String::from_utf8(output.stderr)?.contains(&token));
    assert!(host.stop()?.success());
    Ok(())
}
#[test]
fn health_status_ui_and_discovery_are_served_until_stdin_closes() -> TestResult {
    let host = Host::start(SERVE, &[])?;
    assert!(host.workbench.is_none());
    let health = get(&host.admin, "/healthz")?;
    assert_eq!((health.status, health.body.as_str()), (200, "ok\n"));
    assert_eq!(get(&host.admin, "/readyz")?.status, 200);

    let authority = host.admin.trim_start_matches("http://");
    for (path, status) in [
        ("/status", 401),
        ("/ui/api/fleet", 401),
        ("/ui/download.js", 200),
    ] {
        let reply = raw_http(&host.admin, "GET", path, &[("Host", authority)], "")?;
        assert_eq!(reply.status, status, "{path}");
        if status == 401 {
            assert!(reply.headers.contains("www-authenticate: bearer"));
        }
    }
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
    for change in [
        "set?at=2030-01-01T00:00:00Z",
        "advance?by=PT1H",
        "freeze",
        "resume",
    ] {
        let path = format!("/clock/{change}");
        assert_eq!(post(&host.admin, &path, "{}")?.status, 404, "{path}");
    }
    assert_eq!(get(&host.admin, "/faults")?.status, 404);

    assert!(host.stop()?.success());
    Ok(())
}

#[test]
fn native_listener_checks_host_and_origin_before_routing() -> TestResult {
    let host = Host::start(SERVE, &[])?;
    let authority = host.admin.trim_start_matches("http://");
    let port = authority.rsplit_once(':').ok_or("missing port")?.1;
    for name in ["localhost", "127.0.0.1", "[::1]"] {
        let value = format!("{name}:{port}");
        let headers = [
            ("Host", value.as_str()),
            ("Origin", &format!("http://{value}")),
            BEARER,
        ];
        assert_eq!(
            raw_http(&host.admin, "GET", "/status", &headers, "")?.status,
            200
        );
    }
    let valid = ("Host", authority);
    let origin = ("Origin", host.admin.as_str());
    let foreign = format!("other.invalid:{port}");
    for fields in [
        vec![],
        vec![valid, valid],
        vec![("Host", "")],
        vec![("Host", "localhost:0")],
        vec![("Host", "localhost:bad")],
        vec![("Host", &foreign)],
        vec![valid, origin, origin],
        vec![valid, ("Origin", "null")],
        vec![valid, ("Origin", "http://other.invalid")],
        vec![valid, ("Origin", "http://127.0.0.1:0")],
    ] {
        let reply = raw_http(&host.admin, "GET", "/status", &fields, "")?;
        assert_eq!(reply.status, 403, "{fields:?}");
        assert!(reply.body.contains("127.0.0.1"));
    }
    for path in [
        "/ui/",
        "/env",
        "/discovery/register",
        "/ui/api/fleet",
        "/ui/api/explore/sample",
    ] {
        assert_eq!(
            raw_http(&host.admin, "POST", path, &[("Host", &foreign), UI], "")?.status,
            403,
            "{path}"
        );
        assert_eq!(
            http(&host.admin, "POST", path, &[("Origin", "null"), UI], "")?.status,
            403,
            "{path}"
        );
    }
    Ok(())
}

#[test]
fn extra_admin_names_require_explicit_opt_in_even_without_ui() -> TestResult {
    let mut args = SERVE.to_vec();
    args.push("--no-ui");
    for allowed in [false, true] {
        if allowed {
            args.extend([
                "--allow-admin-host",
                "host.docker.internal",
                "--allow-admin-host",
                "host.containers.internal",
            ]);
        }
        let host = Host::start(&args, &[])?;
        let port = host.admin.rsplit_once(':').ok_or("missing port")?.1;
        for name in [
            "host.docker.internal",
            "host.containers.internal",
            "unlisted.invalid",
        ] {
            let value = format!("{name}:{port}");
            let reply = raw_http(
                &host.admin,
                "GET",
                "/status",
                &[("Host", &value), BEARER],
                "",
            )?;
            assert_eq!(
                reply.status,
                if allowed && name != "unlisted.invalid" {
                    200
                } else {
                    403
                }
            );
        }
    }
    Ok(())
}

#[test]
fn allowed_admin_name_explains_the_separate_ui_opt_in() -> TestResult {
    let mut args = SERVE.to_vec();
    args.extend(["--allow-admin-host", "workbench.test"]);
    let host = Host::start(&args, &[])?;
    let port = host.admin.rsplit_once(':').ok_or("missing port")?.1;
    let name = format!("workbench.test:{port}");
    let headers = [("Host", name.as_str()), BEARER];
    assert_eq!(
        raw_http(&host.admin, "GET", "/status", &headers, "")?.status,
        200
    );
    let reply = raw_http(&host.admin, "GET", "/ui", &headers, "")?;
    assert_eq!(reply.status, 403);
    assert!(reply.body.contains("--ui-allow-remote"));
    assert!(reply.body.contains("127.0.0.1"));
    Ok(())
}

#[test]
fn explorer_refuses_host_listeners_even_under_discovery_aliases() -> TestResult {
    let host = Host::start(SERVE, &[])?;
    let port = |url: &str| -> TestResult<u16> {
        Ok(url.rsplit_once(':').ok_or("missing port")?.1.parse()?)
    };
    let admin = port(&host.admin)?;
    let identity = port(host.identity.as_deref().ok_or("missing identity")?)?;
    let alias = serde_json::json!({
        "name": "sample", "admin_url": host.admin,
        "endpoints": [
            {"name":"dns", "url":format!("http://localhost:{admin}"), "port":admin},
            {"name":"ipv6", "url":format!("http://[::1]:{admin}"), "port":admin},
            {"name":"ipv4", "url":format!("http://127.0.0.5:{admin}"), "port":admin},
            {"name":"issuer", "url":host.identity, "port":identity}
        ]
    });
    assert_eq!(
        post(&host.admin, "/discovery/register", &alias.to_string())?.status,
        200
    );
    for (name, endpoint) in [
        ("azuniverse", "admin"),
        ("AZUNIVERSE", "identity"),
        ("sample", "admin"),
        ("sample", "dns"),
        ("sample", "ipv6"),
        ("sample", "ipv4"),
        ("sample", "issuer"),
    ] {
        let path = format!("/ui/api/explore/{name}/readyz?__endpoint={endpoint}");
        assert_eq!(get(&host.admin, &path)?.status, 403, "{path}");
        assert_eq!(post(&host.admin, &path, "{}")?.status, 403, "{path}");
    }
    assert_eq!(get(&host.admin, "/readyz")?.status, 200);
    Ok(())
}

#[test]
fn only_the_browser_listener_accepts_a_remapped_loopback_port() -> TestResult {
    let mut args = SERVE.to_vec();
    args.extend([
        "--no-identity",
        "--workbench-listen",
        "127.0.0.1:0",
        "--allow-admin-host",
        "host.containers.internal",
    ]);
    let host = Host::start(&args, &[])?;
    let ui = host.workbench.as_deref().ok_or("missing Workbench URL")?;
    let remapped = [
        ("Host", "localhost:18080"),
        ("Origin", "http://localhost:18080"),
        BEARER,
    ];
    let page = raw_http(ui, "GET", "/ui/", &remapped, "")?;
    assert_eq!(page.status, 200);
    assert!(page.body.contains("Azuniverse admin"));
    let mismatched = [remapped[0], ("Origin", "http://localhost:18010")];
    assert_eq!(raw_http(ui, "GET", "/status", &mismatched, "")?.status, 403);
    let port = host.admin.rsplit_once(':').ok_or("missing port")?.1;
    let alias = format!("host.containers.internal:{port}");
    for (base, expected, extra) in [(ui, 200, 403), (&host.admin, 403, 200)] {
        assert_eq!(
            raw_http(base, "GET", "/status", &remapped, "")?.status,
            expected
        );
        assert_eq!(
            raw_http(base, "GET", "/status", &[("Host", &alias), BEARER], "")?.status,
            extra
        );
    }
    Ok(())
}

#[test]
fn workbench_only_exposes_browser_routes_and_cannot_proxy_back_to_admin() -> TestResult {
    let mut args = SERVE.to_vec();
    args.extend(["--no-identity", "--workbench-listen", "127.0.0.1:0"]);
    let host = Host::start(&args, &[])?;
    let ui = host.workbench.as_deref().ok_or("missing Workbench URL")?;
    assert!(host.identity.is_none());
    assert!(get(ui, "/ui/")?.headers.contains("content-security-policy"));
    assert_eq!(get(ui, "/status")?.json()?["ready"], true);
    assert_eq!(get(ui, "/readyz")?.status, 200);
    for path in ["/env", "/discovery/register"] {
        assert_eq!(post(ui, path, "{}")?.status, 404);
    }
    for path in ["/ui/", "/status", "/ui/api/fleet"] {
        assert_eq!(
            http(ui, "GET", path, &[("Origin", "http://other.invalid")], "")?.status,
            403
        );
    }
    assert_eq!(http(ui, "POST", "/checkpoints", &[], "{}")?.status, 403);
    assert_eq!(
        http(ui, "GET", "/status", &[("Origin", ui)], "")?.status,
        200
    );
    let registration = serde_json::json!({
        "name":"sample", "admin_url":host.admin,
        "endpoints":[{"name":"external","url":"http://example.invalid:81","port":81}]
    });
    assert_eq!(
        post(
            &host.admin,
            "/discovery/register",
            &registration.to_string()
        )?
        .status,
        200
    );
    assert!(get(ui, "/discovery/services")?.body.contains("sample"));
    assert_eq!(get(ui, "/ui/api/explore/sample")?.status, 403);
    for name in ["azuniverse", "sample"] {
        let path = format!("/ui/api/explore/{name}/readyz?__endpoint=admin");
        assert_eq!(get(ui, &path)?.status, 403);
    }
    assert!(host.stop()?.success());
    Ok(())
}

#[test]
fn retention_and_page_size_are_independent() -> TestResult {
    let mut args = SERVE.to_vec();
    args.extend(["--request-capacity", "1500", "--checkpoint-capacity", "33"]);
    let host = Host::start(&args, &[])?;
    for n in 0..33 {
        let body = format!(r#"{{"name":"snapshot{n:02}"}}"#);
        assert!(post(&host.admin, "/checkpoints", &body)?.status < 300);
    }
    let last = get(&host.admin, "/checkpoints?offset=32&limit=1")?.json()?;
    assert_eq!(last["total"], 33);
    assert_eq!(last["checkpoints"][0]["name"], "snapshot32");
    assert!(post(&host.admin, "/checkpoints", r#"{"name":"extra"}"#)?.status >= 400);
    assert!(post(&host.admin, "/checkpoints", r#"{"name":"snapshot32"}"#)?.status < 300);
    let issuer = host.identity()?;
    get(issuer, "/jwks/first")?;
    get(issuer, "/jwks/second")?;
    let page = get(&host.admin, "/requests?offset=1&limit=1")?.json()?;
    assert_eq!(page["capacity"], 1500);
    assert_eq!(page["returned"], 1);
    assert_eq!(page["requests"][0]["path"], "/jwks/first");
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
    // Any website can send a GET with an image tag.
    let image = get(&host.admin, "/clock/advance?by=PT1H")?;
    assert_eq!(image.status, 405);
    assert_eq!(
        get(&host.admin, "/clock")?.json()?["unix_ms"].as_i64(),
        Some(start + 3_600_000)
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
    get(host.identity()?, "/jwks")?;
    let logged = get(&host.admin, "/requests?path_prefix=/jwks")?.json()?;
    assert_eq!(
        logged["requests"][0]["timestamp"], "2030-01-01T00:00:00.000Z",
        "the request log reads the host's test clock"
    );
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
fn a_relative_location_is_reported_as_an_absolute_certificate_path() -> TestResult {
    let dir = tempfile::tempdir()?;
    let host = Host::start_in(
        Some(dir.path()),
        &[
            "serve",
            "--location",
            "state",
            "--admin-port",
            "0",
            "--identity-port",
            "0",
            "--shutdown-on-stdin-eof",
        ],
        &[],
    )?;
    let status = get(&host.admin, "/status")?.json()?;
    let reported = status["ca_certificate"]
        .as_str()
        .ok_or("no ca_certificate")?;
    let output = run(&["env", "--shell", "dotenv", "--admin-url", &host.admin])?;
    assert!(host.stop()?.success());

    let path = std::path::Path::new(reported);
    assert!(path.is_absolute(), "{reported}");
    assert_eq!(
        fs::read_to_string(path)?,
        fs::read_to_string(dir.path().join("state").join("ca-cert.pem"))?
    );
    let env = String::from_utf8(output.stdout)?;
    let line = env
        .lines()
        .find(|line| line.starts_with("SSL_CERT_FILE="))
        .ok_or("no SSL_CERT_FILE")?;
    let exported = line.trim_start_matches("SSL_CERT_FILE=").trim_matches('"');
    assert!(
        std::path::Path::new(&exported.replace("\\\\", "\\")).is_absolute(),
        "{line}"
    );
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
    let message = String::from_utf8(ui.stderr)?;
    assert!(message.contains("--admin-bind same"), "{message}");
    assert!(message.contains("--admin-bind loopback"), "{message}");

    let issuer = run(&[
        "serve",
        "--in-memory",
        "--bind",
        "0.0.0.0",
        "--admin-port",
        "0",
        "--no-ui",
        "--admin-bind",
        "loopback",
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

#[test]
fn host_explicit_admin_bind_works_from_flag_or_environment() -> TestResult {
    let port =
        |url: &str| -> TestResult<u16> { Ok(url.rsplit_once(':').ok_or("no port")?.1.parse()?) };
    for bind in ["loopback", "same"] {
        for from_env in [false, true] {
            let mut args = SERVE.to_vec();
            args.extend(["--bind", "0.0.0.0", "--no-identity", "--no-ui"]);
            let vars = [("AZUNIVERSE_ADMIN_BIND", bind)];
            let vars = if from_env {
                vars.as_slice()
            } else {
                args.extend(["--admin-bind", bind]);
                &[]
            };
            let host = Host::start(&args, vars)?;
            let expected = if bind == "same" {
                "0.0.0.0"
            } else {
                "127.0.0.1"
            };
            assert_eq!(
                host.admin,
                format!("http://{expected}:{}", port(&host.admin)?)
            );
            let local = format!("http://127.0.0.1:{}", port(&host.admin)?);
            assert_eq!(get(&local, "/readyz")?.status, 200);
            assert!(host.stop()?.success());
        }
    }
    Ok(())
}

/// Services often run under this account. Windows writes its name in a short form of its own.
#[cfg(windows)]
#[test]
#[ignore = "needs an administrator; CI runs it"]
#[expect(
    clippy::disallowed_methods,
    reason = "waits on host time for a scheduled task the operating system runs"
)]
fn local_service_starts_with_a_new_data_folder_an_old_one_and_none() -> TestResult {
    let run = |program: &str, arguments: &[&str]| -> TestResult {
        let output = std::process::Command::new(program)
            .args(arguments)
            .output()?;
        if output.status.success() {
            Ok(())
        } else {
            let text = String::from_utf8_lossy(&output.stderr).into_owned();
            Err(format!("{program}: {text}").into())
        }
    };
    let folder = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR"))?;
    let path = |name: &str| folder.path().join(name).to_string_lossy().into_owned();
    // Like a second drive: everybody may add files, and Local Service isn't named.
    run(
        "icacls",
        &[
            &path(""),
            "/inheritance:r",
            "/grant:r",
            "*S-1-5-32-544:(OI)(CI)F",
            "*S-1-5-11:(OI)(CI)M",
            "*S-1-5-32-545:(OI)(CI)RX",
        ],
    )?;
    fs::copy(common::BIN, path("azuniverse.exe"))?;
    let serve = "azuniverse.exe serve --admin-port 0 --identity-port 0 --shutdown-on-stdin-eof";
    let script = [
        "@echo off".to_owned(),
        "cd /d \"%~dp0\"".to_owned(),
        "whoami /user >log".to_owned(),
        format!(
            "({serve} --location data && {serve} --location data && {serve} --in-memory) <nul \
             >>log 2>&1"
        ),
        ">code echo %errorlevel%".to_owned(),
        "ren code done".to_owned(),
    ];
    fs::write(path("start.cmd"), script.join("\r\n") + "\r\n")?;

    let task = format!("azuniverse-test-{}", std::process::id());
    run(
        "schtasks",
        &[
            "/create",
            "/f",
            "/tn",
            &task,
            "/tr",
            &path("start.cmd"),
            "/sc",
            "once",
            "/st",
            "23:59",
            "/ru",
            "NT AUTHORITY\\LOCAL SERVICE",
        ],
    )?;
    let started = run("schtasks", &["/run", "/tn", &task]);
    let deadline = std::time::Instant::now() + 2 * common::WAIT;
    while !fs::exists(path("done"))? && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    run("schtasks", &["/delete", "/f", "/tn", &task])?;
    started?;
    let log = fs::read_to_string(path("log"))?;
    assert_eq!(fs::read_to_string(path("done"))?.trim(), "0", "{log}");
    assert!(log.contains("S-1-5-19"), "{log}");
    assert_eq!(
        log.lines().filter(|line| *line == "ready").count(),
        3,
        "{log}"
    );
    assert!(!log.contains("other users"), "{log}");
    assert!(fs::exists(path("data/local-ca.pem"))?);
    Ok(())
}
