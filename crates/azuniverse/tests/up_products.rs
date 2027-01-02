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
};

use common::{Host, TestResult, eventually, get};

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
            "--product-setting",
            "azcipher.auth=off",
            "--shutdown-on-stdin-eof",
        ],
        &[("PATH", path)],
    )?;
    eventually(|| {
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
