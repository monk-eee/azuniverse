//! `azuniverse up` against the released Azcipher and Azcrate binaries.
//!
//! Install them, for example with
//! `cargo install --locked --root <dir> azcipher-server@0.3.0 azcrate@0.2.0`,
//! then run `AZUNIVERSE_PRODUCT_BIN_DIR=<dir>/bin cargo test -p azuniverse
//! --test up_products -- --ignored`. The products bind their default ports.

mod common;

use std::{
    env,
    io::{BufRead as _, BufReader, Write as _},
    net::TcpListener,
    path::PathBuf,
    thread,
    time::Duration,
};

use common::{Host, TestResult, eventually_within, get, http};

/// Answers every request as an empty OCI registry would answer `/v2/`.
fn upstream_registry() -> TestResult<String> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let origin = format!("http://{}", listener.local_addr()?);
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(&stream);
            let mut line = String::new();
            while reader.read_line(&mut line).is_ok_and(|n| n > 0) && line != "\r\n" {
                line.clear();
            }
            let _ = (&stream).write_all(
                b"HTTP/1.1 200 OK\r\nDocker-Distribution-API-Version: registry/2.0\r\n\
                  Content-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
            );
        }
    });
    Ok(origin)
}

#[test]
#[ignore = "needs the released azcipher and azcrate binaries in AZUNIVERSE_PRODUCT_BIN_DIR"]
fn up_starts_the_released_https_products_and_the_explorer_reaches_them() -> TestResult {
    #[expect(
        clippy::disallowed_methods,
        reason = "the test finds the product binaries the person running it installed"
    )]
    let bin = PathBuf::from(env::var("AZUNIVERSE_PRODUCT_BIN_DIR")?);
    #[expect(
        clippy::disallowed_methods,
        reason = "products keep the system PATH after their own directory"
    )]
    let system = env::var_os("PATH").unwrap_or_default();
    let path = env::join_paths(std::iter::once(bin).chain(env::split_paths(&system)))?;
    let path = path.to_str().ok_or("non-UTF-8 PATH")?;
    let registry = format!("azcrate.registry={}", upstream_registry()?);
    let data = tempfile::tempdir()?;
    let location = data.path().to_str().ok_or("non-UTF-8 directory")?;
    let host = Host::start(
        &[
            "up",
            "--with",
            "azcipher,azcrate",
            "--location",
            location,
            "--admin-port",
            "0",
            "--identity-port",
            "0",
            "--product-setting",
            &registry,
            "--shutdown-on-stdin-eof",
        ],
        &[("PATH", path)],
    )?;
    // A fresh product binary can take a while to start under a virus scanner.
    eventually_within(Duration::from_secs(180), || {
        let services = get(&host.admin, "/discovery/services")?.json()?;
        let registered = |name: &str| {
            services["services"]
                .as_array()
                .is_some_and(|list| list.iter().any(|service| service["name"] == name))
        };
        Ok(registered("azcipher") && registered("azcrate"))
    })?;
    assert!(
        data.path()
            .join("product-tls.d")
            .join("azcipher-cert.pem")
            .is_file()
    );

    // Sign-in stays on and checks signatures: an unsigned Entra-shaped token,
    // which `--auth basic` would accept, is refused and not replaced.
    let unsigned = azuniverse_identity::unsigned_token(&serde_json::json!({
        "iss": "https://sts.windows.net/00000000-0000-0000-0000-000000000001/",
        "aud": "https://vault.azure.net",
        "tid": "00000000-0000-0000-0000-000000000001",
        "oid": "00000000-0000-0000-0000-000000000002",
        "nbf": 1_000_000_000,
        "exp": 4_000_000_000_i64,
    }));
    let refused = http(
        &host.admin,
        "GET",
        "/ui/api/explore/azcipher/secrets?api-version=7.4",
        &[(
            "x-azuniverse-upstream-authorization",
            &format!("Bearer {unsigned}"),
        )],
        "",
    )?;
    assert_eq!(refused.status, 401, "{}", refused.body);
    // Without one, the explorer answers the vault's challenge with a host token.
    let vault = get(
        &host.admin,
        "/ui/api/explore/azcipher/secrets?api-version=7.4",
    )?;
    assert_eq!(vault.status, 200, "{}", vault.body);
    assert!(vault.json()?["value"].is_array(), "{}", vault.body);

    let registry = get(&host.admin, "/ui/api/explore/azcrate/v2/")?;
    assert_eq!(registry.status, 200, "{}", registry.body);
    assert!(
        registry
            .headers
            .to_ascii_lowercase()
            .contains("docker-distribution-api-version: registry/2.0"),
        "{}",
        registry.headers
    );
    assert!(host.stop()?.success());
    Ok(())
}
