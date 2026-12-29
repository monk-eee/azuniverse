//! The ID map through the admin API and the `id-map` command of the real binary.

mod common;

use std::fmt::Write as _;
use std::path::Path;

use azuniverse_seed::{
    DEFAULT_MAX_ID_MAPPINGS, IdMap, ImportDeclaration, ImportError, SeededIds, id_map_path,
    import_seed_str,
};
use common::{Host, TestResult, UI, get, http, raw_http, run};
use serde_json::Value;

const SOURCE_A: &str = "aaaaaaaa-0000-4000-8000-000000000001";
const LOCAL_A: &str = "bbbbbbbb-0000-4000-8000-000000000001";
const SOURCE_B: &str = "aaaaaaaa-0000-4000-8000-000000000002";
const LOCAL_B: &str = "bbbbbbbb-0000-4000-8000-000000000002";
const NEW_TENANT: &str = "cccccccc-0000-4000-8000-000000000003";

fn write_map(dir: &Path, mappings: impl Iterator<Item = (String, String)>) -> TestResult {
    let mut text = String::from("version = 1\n");
    for (source, local) in mappings {
        write!(
            text,
            "[[mappings]]\nsource = \"{source}\"\nlocal = \"{local}\"\n"
        )?;
    }
    std::fs::write(id_map_path(dir), text)?;
    Ok(())
}

fn serve(dir: &Path) -> TestResult<Host> {
    let location = dir.to_str().ok_or("path")?;
    Host::start(
        &[
            "serve",
            "--location",
            location,
            "--admin-port",
            "0",
            "--identity-port",
            "0",
            "--shutdown-on-stdin-eof",
        ],
        &[],
    )
}

fn cli(dir: &Path, args: &[&str]) -> TestResult<(bool, String, String)> {
    let mut all = vec!["--location", dir.to_str().ok_or("path")?, "id-map"];
    all.extend_from_slice(args);
    let output = run(&all)?;
    Ok((
        output.status.success(),
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
    ))
}

fn mapping(source: &str, local: &str) -> Value {
    serde_json::json!({ "source": source, "local": local })
}

/// A bearer challenge that reveals nothing from the map.
fn assert_unauthorized(reply: &common::Reply, method: &str, route: &str) {
    assert_eq!(reply.status, 401, "{method} {route}: {}", reply.body);
    assert!(
        reply.headers.contains("www-authenticate: bearer"),
        "{method} {route}: {}",
        reply.headers
    );
    assert!(!reply.body.contains(SOURCE_A), "{method} {route}");
}

/// Starts the host with the data API and the admin API on every address.
fn serve_shared_bind(dir: &Path) -> TestResult<Host> {
    Host::start(
        &[
            "serve",
            "--location",
            dir.to_str().ok_or("path")?,
            "--bind",
            "0.0.0.0",
            "--admin-bind",
            "same",
            "--admin-port",
            "0",
            "--no-ui",
            "--no-identity",
            "--shutdown-on-stdin-eof",
        ],
        &[],
    )
}

/// Every ID-map route refuses `base` before reading or changing the map, with
/// and without the token, and the token still opens the rest of the admin API.
fn assert_routes_refused_off_loopback(base: &str) -> TestResult<common::Reply> {
    let status = get(base, "/status")?;
    assert_eq!(status.status, 200, "{}", status.body);
    let path = format!("/id-map/{SOURCE_A}");
    let authority = base.trim_start_matches("http://");
    for (method, route) in [
        ("GET", "/id-map"),
        ("DELETE", path.as_str()),
        ("DELETE", "/id-map"),
    ] {
        let refused = http(base, method, route, &[UI], "")?;
        assert_eq!(refused.status, 403, "{method} {route}: {}", refused.body);
        assert!(refused.body.contains("loopback"), "{}", refused.body);
        assert!(!refused.body.contains(SOURCE_A));
        let missing = raw_http(base, method, route, &[("Host", authority), UI], "")?;
        assert_unauthorized(&missing, method, route);
    }
    Ok(status)
}

#[test]
fn admin_routes_list_and_purge_the_map_and_the_purge_survives_a_restart() -> TestResult {
    let dir = tempfile::tempdir()?;
    write_map(
        dir.path(),
        [(SOURCE_A, LOCAL_A), (SOURCE_B, LOCAL_B)]
            .into_iter()
            .map(|(s, l)| (s.to_owned(), l.to_owned())),
    )?;
    let host = serve(dir.path())?;
    let listing = get(&host.admin, "/id-map")?;
    assert_eq!(listing.status, 200, "{}", listing.body);
    let listing = listing.json()?;
    assert_eq!(listing["count"], 2);
    assert_eq!(listing["limit"], DEFAULT_MAX_ID_MAPPINGS);
    assert_eq!(listing["full"], false);
    assert_eq!(
        listing["mappings"],
        Value::Array(vec![mapping(SOURCE_A, LOCAL_A), mapping(SOURCE_B, LOCAL_B)])
    );
    assert!(
        listing["path"]
            .as_str()
            .is_some_and(|path| path.ends_with("id-map.toml"))
    );

    let path = format!("/id-map/{SOURCE_A}");
    let routes = [
        ("GET", "/id-map"),
        ("DELETE", path.as_str()),
        ("DELETE", "/id-map"),
    ];
    let authority = host.admin.trim_start_matches("http://");
    let wrong_token = ("Authorization", "Bearer wrong-admin-token-0123456789abcdef");
    for (method, route) in routes {
        let missing = raw_http(&host.admin, method, route, &[("Host", authority), UI], "")?;
        assert_unauthorized(&missing, method, route);
        let wrong = http(&host.admin, method, route, &[wrong_token, UI], "")?;
        assert_unauthorized(&wrong, method, route);
    }
    for route in [path.as_str(), "/id-map"] {
        let unmarked = http(&host.admin, "DELETE", route, &[], "")?;
        assert_eq!(unmarked.status, 403, "DELETE {route}");
        assert!(
            unmarked.body.contains("x-azuniverse-ui"),
            "{}",
            unmarked.body
        );
    }
    let port = host.admin.rsplit_once(':').ok_or("missing port")?.1;
    let foreign = format!("other.invalid:{port}");
    for (method, route) in routes {
        let wrong_host = raw_http(&host.admin, method, route, &[("Host", &foreign), UI], "")?;
        assert_eq!(wrong_host.status, 403, "{method} {route}");
        let wrong_origin = http(
            &host.admin,
            method,
            route,
            &[("Origin", "http://other.invalid"), UI],
            "",
        )?;
        assert_eq!(wrong_origin.status, 403, "{method} {route}");
    }
    assert_eq!(get(&host.admin, "/id-map")?.json()?["count"], 2);
    let purged = http(&host.admin, "DELETE", &path, &[UI], "")?;
    assert_eq!(purged.status, 200, "{}", purged.body);
    let purged = purged.json()?;
    assert_eq!(
        purged["purged"],
        Value::Array(vec![mapping(SOURCE_A, LOCAL_A)])
    );
    assert_eq!(purged["remaining"], 1);
    assert_eq!(http(&host.admin, "DELETE", &path, &[UI], "")?.status, 404);
    assert!(host.stop()?.success());

    let host = serve(dir.path())?;
    let listing = get(&host.admin, "/id-map")?.json()?;
    assert_eq!(
        listing["mappings"],
        Value::Array(vec![mapping(SOURCE_B, LOCAL_B)])
    );
    let all = http(&host.admin, "DELETE", "/id-map", &[UI], "")?.json()?;
    assert_eq!(all["remaining"], 0);
    assert!(host.stop()?.success());
    assert_eq!(IdMap::load(&id_map_path(dir.path()), 8)?.len(), 0);
    Ok(())
}

#[test]
fn the_routes_refuse_an_admin_listener_off_loopback() -> TestResult {
    let dir = tempfile::tempdir()?;
    write_map(
        dir.path(),
        std::iter::once((SOURCE_A.to_owned(), LOCAL_A.to_owned())),
    )?;
    let host = serve_shared_bind(dir.path())?;
    // `--admin-bind same` puts the admin listener on the data address.
    assert!(host.admin.starts_with("http://0.0.0.0:"), "{}", host.admin);
    let port = host.admin.rsplit_once(':').ok_or("missing port")?.1;
    assert_routes_refused_off_loopback(&format!("http://127.0.0.1:{port}"))?;
    assert!(host.stop()?.success());
    assert_eq!(IdMap::load(&id_map_path(dir.path()), 8)?.len(), 1);
    Ok(())
}

/// A client on another address reaches the shared admin listener with the
/// token but still can't read or change the map. CI runs this in a private
/// network namespace that gives the runner such an address and publishes no
/// port; see the workflow step that names this test.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "needs AZUNIVERSE_TEST_NON_LOOPBACK_IP; CI sets it in a private network namespace"]
#[expect(
    clippy::disallowed_methods,
    reason = "the CI step passes the namespace's non-loopback address in the environment"
)]
fn the_routes_refuse_a_non_loopback_client_in_shared_bind_mode() -> TestResult {
    let ip: std::net::IpAddr = std::env::var("AZUNIVERSE_TEST_NON_LOOPBACK_IP")?.parse()?;
    assert!(!ip.is_loopback() && !ip.is_unspecified(), "{ip}");
    let dir = tempfile::tempdir()?;
    write_map(
        dir.path(),
        std::iter::once((SOURCE_A.to_owned(), LOCAL_A.to_owned())),
    )?;
    let host = serve_shared_bind(dir.path())?;
    let port = host.admin.rsplit_once(':').ok_or("missing port")?.1;
    let status = assert_routes_refused_off_loopback(&format!("http://{ip}:{port}"))?;
    assert_eq!(status.local.ip(), ip, "the request did not leave from {ip}");
    assert!(host.stop()?.success());
    assert_eq!(IdMap::load(&id_map_path(dir.path()), 8)?.len(), 1);
    Ok(())
}

#[test]
fn the_command_lists_and_purges_as_text_or_json() -> TestResult {
    let dir = tempfile::tempdir()?;
    write_map(
        dir.path(),
        [(SOURCE_A, LOCAL_A), (SOURCE_B, LOCAL_B)]
            .into_iter()
            .map(|(s, l)| (s.to_owned(), l.to_owned())),
    )?;
    let (ok, out, _) = cli(dir.path(), &["list"])?;
    assert!(ok);
    assert!(out.starts_with(&format!(
        "{SOURCE_A} -> {LOCAL_A}\n{SOURCE_B} -> {LOCAL_B}\n2 of {DEFAULT_MAX_ID_MAPPINGS} mappings in "
    )));
    let (ok, out, _) = cli(dir.path(), &["list", "--json"])?;
    assert!(ok);
    let listing: Value = serde_json::from_str(&out)?;
    assert_eq!(listing["count"], 2);
    assert_eq!(listing["mappings"][1], mapping(SOURCE_B, LOCAL_B));

    let (ok, _, err) = cli(dir.path(), &["purge", NEW_TENANT])?;
    assert!(!ok);
    assert!(err.contains("no mapping"), "{err}");
    let (ok, out, _) = cli(dir.path(), &["purge", &SOURCE_A.to_ascii_uppercase()])?;
    assert!(ok);
    assert_eq!(
        out,
        format!("purged {SOURCE_A} -> {LOCAL_A}\n1 mappings remain\n")
    );
    let (ok, out, _) = cli(dir.path(), &["purge", "--all", "--json"])?;
    assert!(ok);
    let outcome: Value = serde_json::from_str(&out)?;
    assert_eq!(
        outcome["purged"],
        Value::Array(vec![mapping(SOURCE_B, LOCAL_B)])
    );
    assert_eq!(outcome["remaining"], 0);
    assert!(!cli(dir.path(), &["purge"])?.0);
    let in_memory = run(&["--in-memory", "id-map", "list"])?;
    assert!(!in_memory.status.success());
    Ok(())
}

#[test]
fn a_full_map_names_the_command_that_frees_space_and_recovers_after_it() -> TestResult {
    let dir = tempfile::tempdir()?;
    write_map(
        dir.path(),
        (0..DEFAULT_MAX_ID_MAPPINGS).map(|index| {
            (
                format!("aaaaaaaa-0000-4000-8000-{index:012x}"),
                format!("bbbbbbbb-0000-4000-8000-{index:012x}"),
            )
        }),
    )?;
    let declaration = ImportDeclaration::new().foreign_id("tenant")?;
    let seed = format!("tenant = \"{NEW_TENANT}\"\n");
    let import = |ids: &mut IdMap| {
        import_seed_str::<Value>(&seed, &declaration, ids, &mut SeededIds::new(3))
    };

    let mut ids = IdMap::load(&id_map_path(dir.path()), DEFAULT_MAX_ID_MAPPINGS)?;
    let error = import(&mut ids)
        .err()
        .ok_or("the full map took a mapping")?;
    assert!(matches!(error, ImportError::Ids(_)));
    let command = format!(
        "azuniverse --location \"{}\" id-map purge <source-guid>",
        dir.path().display()
    );
    assert!(error.to_string().contains(&command), "{error}");

    let (ok, out, _) = cli(dir.path(), &["list", "--json"])?;
    assert!(ok);
    let listing: Value = serde_json::from_str(&out)?;
    assert_eq!(listing["full"], true);
    let (ok, _, _) = cli(
        dir.path(),
        &["purge", "aaaaaaaa-0000-4000-8000-000000000000"],
    )?;
    assert!(ok);

    let mut ids = IdMap::load(&id_map_path(dir.path()), DEFAULT_MAX_ID_MAPPINGS)?;
    let imported = import(&mut ids)?;
    assert_ne!(imported.seed["tenant"], NEW_TENANT);
    ids.save(&id_map_path(dir.path()))?;
    let (_, out, _) = cli(dir.path(), &["list", "--json"])?;
    let listing: Value = serde_json::from_str(&out)?;
    assert_eq!(listing["full"], true);
    assert!(
        listing["mappings"]
            .as_array()
            .ok_or("mappings")?
            .contains(&mapping(
                NEW_TENANT,
                imported.seed["tenant"].as_str().ok_or("tenant")?
            ))
    );
    Ok(())
}
