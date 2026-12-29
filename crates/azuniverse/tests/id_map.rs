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
    assert_eq!(http(&host.admin, "DELETE", &path, &[], "")?.status, 403);
    let port = host.admin.rsplit_once(':').ok_or("missing port")?.1;
    let foreign = format!("other.invalid:{port}");
    for (method, route) in [
        ("GET", "/id-map"),
        ("DELETE", path.as_str()),
        ("DELETE", "/id-map"),
    ] {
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
    let host = Host::start(
        &[
            "serve",
            "--location",
            dir.path().to_str().ok_or("path")?,
            "--bind",
            "0.0.0.0",
            "--admin-port",
            "0",
            "--no-ui",
            "--no-identity",
            "--shutdown-on-stdin-eof",
        ],
        &[],
    )?;
    let port = host.admin.rsplit_once(':').ok_or("missing port")?.1;
    let admin = format!("http://127.0.0.1:{port}");
    assert_eq!(get(&admin, "/status")?.status, 200);
    let listing = get(&admin, "/id-map")?;
    assert_eq!(listing.status, 403, "{}", listing.body);
    assert!(listing.body.contains("loopback"), "{}", listing.body);
    assert!(!listing.body.contains(SOURCE_A));
    let purge = http(&admin, "DELETE", "/id-map", &[UI], "")?;
    assert_eq!(purge.status, 403);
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
