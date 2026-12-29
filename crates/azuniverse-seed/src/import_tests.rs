use super::*;
use crate::test_dir::TestDir;
use crate::{IdMap, ImportDeclaration, SeededIds, UrlRewrite};
use serde::Deserialize;
use std::error::Error;

type TestResult = Result<(), Box<dyn Error>>;

const TENANT: &str = "72F988BF-86F1-41AF-91AB-2D7CD011DB47";
const OTHER_TENANT: &str = "11111111-2222-4333-8444-555555555555";
const SECRET: &str = "hunter2-real-client-secret";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    #[serde(default)]
    apps: Vec<App>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct App {
    name: String,
    tenant: Option<String>,
    endpoint: Option<String>,
    client_secret: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
}

fn declaration() -> Result<ImportDeclaration, Box<dyn Error>> {
    Ok(ImportDeclaration::new()
        .modelled("apps[].name")?
        .modelled("apps[].endpoint")?
        .modelled("apps[].tags")?
        .secret("apps[].client_secret")?
        .foreign_id("apps[].tenant")?
        .rewrite(
            UrlRewrite::new("blob.core.windows.net", "http://127.0.0.1:10000")?
                .with_subdomain_in_path(),
        )?
        .rewrite(UrlRewrite::new(
            "vault.azure.net",
            "https://localhost:8443",
        )?)?)
}

fn import(text: &str, ids: &mut IdMap) -> Result<Imported<Document>, ImportError> {
    let declaration = declaration().map_err(|_| ImportError::Seed(SeedError::Schema))?;
    import_seed_str(text, &declaration, ids, &mut SeededIds::new(7))
}

fn paths(report: &ImportReport) -> Vec<String> {
    report
        .entries()
        .iter()
        .map(|entry| match entry {
            ImportEntry::Dropped { path, .. }
            | ImportEntry::Rewritten { path, .. }
            | ImportEntry::Refused { path, .. }
            | ImportEntry::Unmapped { path, .. } => path.to_string(),
        })
        .collect()
}

#[test]
fn unknown_fields_are_dropped_and_reported_instead_of_failing_the_schema() -> TestResult {
    let text =
        "colour = \"red\"\n[[apps]]\nname = \"a\"\nowner = { team = \"x\" }\n\"odd key\" = 1\n";
    let mut ids = IdMap::new(8);
    let imported = import(text, &mut ids)?;
    assert_eq!(imported.seed.apps[0].name, "a");
    assert_eq!(
        imported.report.entries(),
        [
            ImportEntry::Dropped {
                path: field(&[k("apps"), i(0), k("odd key")]),
                reason: DropReason::NotModelled,
            },
            ImportEntry::Dropped {
                path: field(&[k("apps"), i(0), k("owner")]),
                reason: DropReason::NotModelled,
            },
            ImportEntry::Dropped {
                path: field(&[k("colour")]),
                reason: DropReason::NotModelled,
            },
        ]
    );
    assert_eq!(
        imported.report.to_string(),
        "dropped apps[0].\"odd key\": not modelled\ndropped apps[0].owner: not modelled\ndropped colour: not modelled\n"
    );
    assert!(parse_seed_str::<Document>(text).is_err());
    Ok(())
}

#[test]
fn a_scalar_where_fields_are_declared_is_dropped_as_the_wrong_shape() -> TestResult {
    let mut ids = IdMap::new(8);
    let imported = import("apps = [\"flat\", { name = \"a\" }]\n", &mut ids)?;
    assert_eq!(imported.seed.apps.len(), 1);
    assert_eq!(paths(&imported.report), ["apps[0]"]);
    assert!(matches!(
        imported.report.entries()[0],
        ImportEntry::Dropped {
            reason: DropReason::UnexpectedShape,
            ..
        }
    ));
    Ok(())
}

#[test]
fn secrets_are_refused_and_never_reach_the_report_or_the_id_map() -> TestResult {
    let text =
        format!("[[apps]]\nname = \"a\"\ntenant = \"{TENANT}\"\nclient_secret = \"{SECRET}\"\n");
    let dir = TestDir::new()?;
    let mut ids = IdMap::new(8);
    let imported = import(&text, &mut ids)?;
    assert_eq!(imported.seed.apps[0].client_secret, None);
    assert!(imported.report.entries().contains(&ImportEntry::Refused {
        path: field(&[k("apps"), i(0), k("client_secret")]),
        reason: RefusalReason::SecretValue,
    }));
    let map_path = dir.path().join("ids.toml");
    ids.save(&map_path)?;
    for text in [
        imported.report.to_string(),
        format!("{:?}", imported.report),
        format!("{imported:?}"),
        format!("{ids:?}"),
        std::fs::read_to_string(&map_path)?,
    ] {
        assert!(!text.contains(SECRET), "{text}");
    }
    for text in [imported.report.to_string(), format!("{imported:?}")] {
        assert!(
            !text
                .to_ascii_lowercase()
                .contains(&TENANT.to_ascii_lowercase()),
            "{text}"
        );
    }
    Ok(())
}

#[test]
fn real_cloud_urls_are_rewritten_to_loopback_and_reported() -> TestResult {
    let text = "[[apps]]\nname = \"https://Acct.Blob.Core.Windows.Net/c/b?x=1\"\n\
        endpoint = \"BlobEndpoint=https://acct.blob.core.windows.net;Vault=https://kv.vault.azure.net/secrets/s\"\n\
        tags = [\"see https://example.com/a\", \"https://kv.vault.azure.net\"]\n";
    let mut ids = IdMap::new(8);
    let imported = import(text, &mut ids)?;
    let app = &imported.seed.apps[0];
    assert_eq!(app.name, "http://127.0.0.1:10000/Acct/c/b?x=1");
    assert_eq!(
        app.endpoint.as_deref(),
        Some("BlobEndpoint=http://127.0.0.1:10000/acct;Vault=https://localhost:8443/secrets/s")
    );
    assert_eq!(
        app.tags,
        ["see https://example.com/a", "https://localhost:8443"]
    );
    let blob = RewriteKind::CloudUrl {
        cloud_host: "blob.core.windows.net",
    };
    let vault = RewriteKind::CloudUrl {
        cloud_host: "vault.azure.net",
    };
    assert_eq!(
        imported.report.entries(),
        [
            rewritten(
                &[k("apps"), i(0), k("endpoint")],
                blob,
                "http://127.0.0.1:10000"
            ),
            rewritten(
                &[k("apps"), i(0), k("endpoint")],
                vault,
                "https://localhost:8443"
            ),
            rewritten(
                &[k("apps"), i(0), k("name")],
                blob,
                "http://127.0.0.1:10000"
            ),
            rewritten(
                &[k("apps"), i(0), k("tags"), i(1)],
                vault,
                "https://localhost:8443"
            ),
        ]
    );
    assert!(
        imported
            .report
            .to_string()
            .contains("rewrote apps[0].name: blob.core.windows.net -> http://127.0.0.1:10000\n")
    );
    assert!(!imported.report.to_string().contains("x=1"));
    Ok(())
}

#[test]
fn unmapped_cloud_urls_and_urls_with_credentials_are_refused() -> TestResult {
    let text = "[[apps]]\nname = \"a\"\nendpoint = \"https://acct.queue.core.windows.net/q\"\n\
        tags = [\"https://user:pw@acct.blob.core.windows.net/c\", \"keep\"]\n";
    let mut ids = IdMap::new(8);
    let imported = import(text, &mut ids)?;
    assert_eq!(imported.seed.apps[0].endpoint, None);
    assert_eq!(imported.seed.apps[0].tags, ["keep"]);
    assert_eq!(
        imported.report.entries(),
        [
            ImportEntry::Refused {
                path: field(&[k("apps"), i(0), k("endpoint")]),
                reason: RefusalReason::UnmappedCloudUrl,
            },
            ImportEntry::Refused {
                path: field(&[k("apps"), i(0), k("tags"), i(0)]),
                reason: RefusalReason::CredentialInUrl,
            },
        ]
    );
    assert!(!imported.report.to_string().contains("pw"));
    Ok(())
}

#[test]
fn rewrites_need_a_known_cloud_host_and_a_loopback_origin() {
    for origin in [
        "http://127.0.0.1:10000",
        "https://localhost",
        "http://acct.blob.localhost:1/",
        "http://[::1]:8080",
    ] {
        assert!(
            UrlRewrite::new("blob.core.windows.net", origin).is_ok(),
            "{origin}"
        );
    }
    for origin in [
        "http://10.0.0.1",
        "ftp://localhost",
        "https://localhost/path",
        "https://u@localhost",
        "https://127.0.0.1.example.com",
        "http://127.0.0.256",
    ] {
        assert!(
            matches!(
                UrlRewrite::new("blob.core.windows.net", origin),
                Err(crate::UrlRewriteError::NotLoopback(_))
            ),
            "{origin}"
        );
    }
    assert!(matches!(
        UrlRewrite::new("example.com", "http://localhost"),
        Err(crate::UrlRewriteError::UnknownCloudHost(_))
    ));
}

#[test]
fn declarations_refuse_invalid_patterns_and_duplicate_rewrites() -> TestResult {
    for pattern in ["", "a..b", "[]", "a.b c", "a.\"q\""] {
        assert!(
            matches!(
                ImportDeclaration::new().modelled(pattern),
                Err(crate::DeclarationError::InvalidPattern(_))
            ),
            "{pattern:?}"
        );
    }
    let rewrite = UrlRewrite::new("vault.azure.net", "https://localhost")?;
    let declaration = ImportDeclaration::new().rewrite(rewrite.clone())?;
    assert!(matches!(
        declaration.rewrite(rewrite),
        Err(crate::DeclarationError::DuplicateRewrite("vault.azure.net"))
    ));
    Ok(())
}

#[test]
fn a_foreign_guid_maps_to_the_same_local_guid_across_imports_and_restarts() -> TestResult {
    let dir = TestDir::new()?;
    let map_path = dir.path().join("ids.toml");
    let text = format!(
        "[[apps]]\nname = \"a\"\ntenant = \"{TENANT}\"\n[[apps]]\nname = \"b\"\ntenant = \"{}\"\n[[apps]]\nname = \"c\"\ntenant = \"common\"\n",
        TENANT.to_ascii_lowercase()
    );

    let mut ids = IdMap::load(&map_path, 8)?;
    assert!(ids.is_empty());
    let first = import(&text, &mut ids)?;
    let local = first.seed.apps[0].tenant.clone().ok_or("no tenant")?;
    assert_ne!(local, TENANT.to_ascii_lowercase());
    assert_eq!(local.len(), 36);
    assert_eq!(&local[14..15], "4");
    assert_eq!(first.seed.apps[1].tenant.as_deref(), Some(local.as_str()));
    assert_eq!(first.seed.apps[2].tenant.as_deref(), Some("common"));
    assert!(matches!(
        &first.report.entries()[0],
        ImportEntry::Rewritten { from: RewriteKind::ForeignId { first_sight: true }, to, .. } if *to == local
    ));
    assert!(matches!(
        &first.report.entries()[1],
        ImportEntry::Rewritten {
            from: RewriteKind::ForeignId { first_sight: false },
            ..
        }
    ));
    ids.save(&map_path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&map_path)?.permissions().mode();
        assert_eq!(mode & 0o077, 0, "{mode:o}");
    }

    let second = import(&text, &mut ids)?;
    assert_eq!(second.seed.apps[0].tenant.as_deref(), Some(local.as_str()));

    let mut restarted = IdMap::load(&map_path, 8)?;
    assert_eq!(restarted.get(TENANT), Some(local.as_str()));
    assert_eq!(
        restarted.list().collect::<Vec<_>>(),
        [crate::IdMapping {
            source: TENANT.to_ascii_lowercase(),
            local: local.clone(),
        }]
    );
    let third = import(&text, &mut restarted)?;
    assert_eq!(third.seed.apps[0].tenant.as_deref(), Some(local.as_str()));
    assert!(third.report.entries().iter().all(|entry| !matches!(
        entry,
        ImportEntry::Rewritten {
            from: RewriteKind::ForeignId { first_sight: true },
            ..
        }
    )));

    let reimported = import(
        &format!("[[apps]]\nname = \"a\"\ntenant = \"{local}\"\n"),
        &mut restarted,
    )?;
    assert_eq!(
        reimported.seed.apps[0].tenant.as_deref(),
        Some(local.as_str())
    );
    assert!(reimported.report.is_unchanged());
    Ok(())
}

#[test]
fn purging_a_mapping_forgets_it_on_disk_and_the_next_import_generates_a_new_guid() -> TestResult {
    let dir = TestDir::new()?;
    let map_path = dir.path().join("ids.toml");
    let text = format!(
        "[[apps]]\nname = \"a\"\ntenant = \"{TENANT}\"\n[[apps]]\nname = \"b\"\ntenant = \"{OTHER_TENANT}\"\n"
    );
    let mut ids = IdMap::new(8);
    let declaration = declaration()?;
    let first: Imported<Document> =
        import_seed_str(&text, &declaration, &mut ids, &mut SeededIds::new(1))?;
    let old = first.seed.apps[0].tenant.clone().ok_or("no tenant")?;
    assert_eq!(ids.len(), 2);

    assert_eq!(ids.purge(TENANT), Some(old.clone()));
    assert_eq!(ids.purge(TENANT), None);
    ids.save(&map_path)?;
    let mut ids = IdMap::load(&map_path, 8)?;
    assert_eq!(ids.get(TENANT), None);
    assert!(ids.get(OTHER_TENANT).is_some());

    let again: Imported<Document> =
        import_seed_str(&text, &declaration, &mut ids, &mut SeededIds::new(2))?;
    let new = again.seed.apps[0].tenant.clone().ok_or("no tenant")?;
    assert_ne!(new, old);
    assert_eq!(ids.purge_all(), 2);
    assert!(ids.is_empty());
    Ok(())
}

#[test]
fn a_full_map_refuses_new_guids_and_an_invalid_file_is_refused() -> TestResult {
    let mut ids = IdMap::new(1);
    let text = format!(
        "[[apps]]\nname = \"a\"\ntenant = \"{TENANT}\"\n[[apps]]\nname = \"b\"\ntenant = \"{OTHER_TENANT}\"\n"
    );
    let error = import(&text, &mut ids).err().ok_or("not full")?;
    assert!(matches!(
        error,
        ImportError::Ids(crate::IdMapError::Full {
            limit: 1,
            location: None
        })
    ));
    assert!(
        error
            .to_string()
            .contains("`azuniverse --location <data directory> id-map purge --all`"),
        "{error}"
    );

    let dir = TestDir::new()?;
    let mut ids = IdMap::load(&crate::id_map_path(dir.path()), 1)?;
    let error = import(&text, &mut ids).err().ok_or("not full")?;
    let location = format!(
        "--location \"{}\" id-map purge <source-guid>",
        dir.path().display()
    );
    assert!(error.to_string().contains(&location), "{error}");

    for (name, content) in [
        ("garbage.toml", "not toml ="),
        ("version.toml", "version = 2\n"),
        (
            "duplicate.toml",
            "version = 1\n[[mappings]]\nsource = \"11111111-2222-4333-8444-555555555555\"\nlocal = \"11111111-2222-4333-8444-666666666666\"\n[[mappings]]\nsource = \"11111111-2222-4333-8444-777777777777\"\nlocal = \"11111111-2222-4333-8444-666666666666\"\n",
        ),
        (
            "identity.toml",
            "version = 1\n[[mappings]]\nsource = \"11111111-2222-4333-8444-555555555555\"\nlocal = \"11111111-2222-4333-8444-555555555555\"\n",
        ),
        (
            "chained.toml",
            "version = 1\n[[mappings]]\nsource = \"11111111-2222-4333-8444-555555555555\"\nlocal = \"11111111-2222-4333-8444-666666666666\"\n[[mappings]]\nsource = \"11111111-2222-4333-8444-666666666666\"\nlocal = \"11111111-2222-4333-8444-777777777777\"\n",
        ),
    ] {
        let path = dir.write(name, content.as_bytes())?;
        assert!(
            matches!(IdMap::load(&path, 8), Err(crate::IdMapError::InvalidFile)),
            "{name}"
        );
    }
    let big = dir.write("big.toml", &vec![b' '; 4096])?;
    assert!(matches!(
        IdMap::load(&big, 1),
        Err(crate::IdMapError::InvalidFile)
    ));
    Ok(())
}

#[test]
fn urls_with_credential_parameters_are_refused_by_name_without_their_value() -> TestResult {
    let text = "[[apps]]\nname = \"a\"\n\
        endpoint = \"https://acct.blob.core.windows.net/c/b?sv=2022-11-02&sig=SIGVALUE%2Bq\"\n\
        tags = [\"https://acct.blob.core.windows.net/c?api-version=2024-01-01\", \
        \"https://example.com/x?%73ig=ENCODEDSIG\", \
        \"http://localhost/cb#state=1&access_token=TOKENVALUE\", \
        \"/p?X-Custom=CUSTOMVALUE\", \"https://example.com/x?sig=\"]\n";
    let declaration = declaration()?.secret_parameter("x-custom")?;
    let mut ids = IdMap::new(8);
    let imported: Imported<Document> =
        import_seed_str(text, &declaration, &mut ids, &mut SeededIds::new(7))?;
    let app = &imported.seed.apps[0];
    assert_eq!(app.endpoint, None);
    assert_eq!(
        app.tags,
        [
            "http://127.0.0.1:10000/acct/c?api-version=2024-01-01",
            "https://example.com/x?sig="
        ]
    );
    let refused = |segments: &[PathSegment], parameter: &str| ImportEntry::Refused {
        path: field(segments),
        reason: RefusalReason::CredentialParameter {
            parameter: parameter.to_owned(),
        },
    };
    assert_eq!(
        imported.report.entries(),
        [
            refused(&[k("apps"), i(0), k("endpoint")], "sig"),
            rewritten(
                &[k("apps"), i(0), k("tags"), i(0)],
                RewriteKind::CloudUrl {
                    cloud_host: "blob.core.windows.net"
                },
                "http://127.0.0.1:10000"
            ),
            refused(&[k("apps"), i(0), k("tags"), i(1)], "sig"),
            refused(&[k("apps"), i(0), k("tags"), i(2)], "access_token"),
            refused(&[k("apps"), i(0), k("tags"), i(3)], "x-custom"),
        ]
    );
    assert!(
        imported
            .report
            .to_string()
            .contains("refused apps[0].endpoint: credential parameter \"sig\"\n")
    );
    for output in [
        imported.report.to_string(),
        format!("{:?}", imported.report),
        format!("{imported:?}"),
    ] {
        for value in ["SIGVALUE", "ENCODEDSIG", "TOKENVALUE", "CUSTOMVALUE"] {
            assert!(!output.contains(value), "{value} in {output}");
        }
    }
    assert!(matches!(
        ImportDeclaration::new().secret_parameter("bad name"),
        Err(crate::DeclarationError::InvalidParameter(_))
    ));
    Ok(())
}

const SUBSCRIPTION: &str = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
const APPLICATION: &str = "0A0B0C0D-1111-4222-8333-444455556666";
const UNKNOWN: &str = "99999999-8888-4777-8666-555544443333";

fn embedded_declaration() -> Result<ImportDeclaration, Box<dyn Error>> {
    Ok(declaration()?
        .rewrite(UrlRewrite::new(
            "login.microsoftonline.com",
            "https://localhost:9443",
        )?)?
        .unmapped_guids("apps[].endpoint", crate::UnmappedGuids::Refuse)?)
}

#[test]
fn guids_inside_strings_map_like_the_standalone_fields_across_imports_and_restarts() -> TestResult {
    let tenant = TENANT.to_ascii_lowercase();
    let text = format!(
        "[[apps]]\nname = \"a\"\ntenant = \"{TENANT}\"\n\
         tags = [\"/subscriptions/{SUBSCRIPTION}/resourceGroups/rg\", \
         \"https://login.microsoftonline.com/{tenant}/v2.0\", \"api://{APPLICATION}/.default\", \
         \"see {UNKNOWN}\"]\n\
         [[apps]]\nname = \"b\"\ntenant = \"{}\"\n\
         [[apps]]\nname = \"c\"\ntenant = \"{{{APPLICATION}}}\"\n\
         [[apps]]\nname = \"d\"\nendpoint = \"x/{SUBSCRIPTION}/{UNKNOWN}\"\ntenant = \"t-{UNKNOWN}\"\n",
        SUBSCRIPTION.to_ascii_uppercase()
    );
    let declaration = embedded_declaration()?;
    let dir = TestDir::new()?;
    let map_path = crate::id_map_path(dir.path());
    let mut ids = IdMap::load(&map_path, 8)?;
    let run = |ids: &mut IdMap| -> Result<Imported<Document>, ImportError> {
        import_seed_str(&text, &declaration, ids, &mut SeededIds::new(7))
    };
    let first = run(&mut ids)?;
    let apps = &first.seed.apps;
    let tenant_local = apps[0].tenant.clone().ok_or("no tenant")?;
    let subscription_local = apps[1].tenant.clone().ok_or("no subscription")?;
    let application_local = apps[2].tenant.clone().ok_or("no application")?;
    let application_local = application_local
        .strip_prefix('{')
        .and_then(|rest| rest.strip_suffix('}'))
        .ok_or("braces lost")?;
    assert_eq!(
        apps[0].tags,
        [
            format!("/subscriptions/{subscription_local}/resourceGroups/rg"),
            format!("https://localhost:9443/{tenant_local}/v2.0"),
            format!("api://{application_local}/.default"),
            format!("see {UNKNOWN}"),
        ]
    );
    assert_eq!(apps[3].endpoint, None);
    assert_eq!(apps[3].tenant, None);
    let entries = first.report.entries();
    assert!(entries.contains(&ImportEntry::Unmapped {
        path: field(&[k("apps"), i(0), k("tags"), i(3)]),
        position: 4,
    }));
    assert!(entries.contains(&ImportEntry::Refused {
        path: field(&[k("apps"), i(3), k("endpoint")]),
        reason: RefusalReason::UnmappedGuid { position: 39 },
    }));
    assert!(entries.contains(&ImportEntry::Refused {
        path: field(&[k("apps"), i(3), k("tenant")]),
        reason: RefusalReason::UnmappedGuid { position: 2 },
    }));
    assert!(entries.contains(&rewritten(
        &[k("apps"), i(0), k("tags"), i(0)],
        RewriteKind::ForeignId { first_sight: true },
        &subscription_local
    )));
    assert_eq!(ids.len(), 3);
    assert_eq!(ids.get(UNKNOWN), None);
    for output in [first.report.to_string(), format!("{:?}", first.report)] {
        let output = output.to_ascii_lowercase();
        for source in [TENANT, SUBSCRIPTION, APPLICATION, UNKNOWN] {
            assert!(
                !output.contains(&source.to_ascii_lowercase()),
                "{source} in {output}"
            );
        }
    }

    let second = run(&mut ids)?;
    assert_eq!(format!("{:?}", second.seed), format!("{:?}", first.seed));
    ids.save(&map_path)?;
    let mut restarted = IdMap::load(&map_path, 8)?;
    let third = run(&mut restarted)?;
    assert_eq!(format!("{:?}", third.seed), format!("{:?}", first.seed));

    let reported = ImportDeclaration::new()
        .modelled("apps[].name")?
        .foreign_id("apps[].tenant")?
        .unmapped_guids("apps[].tenant", crate::UnmappedGuids::Report)?;
    let kept: Imported<Document> = import_seed_str(
        &format!("[[apps]]\nname = \"{UNKNOWN}\"\ntenant = \"t-{UNKNOWN}\"\n"),
        &reported,
        &mut restarted,
        &mut SeededIds::new(7),
    )?;
    assert_eq!(kept.seed.apps[0].tenant, Some(format!("t-{UNKNOWN}")));
    assert_eq!(paths(&kept.report), ["apps[0].name", "apps[0].tenant"]);
    Ok(())
}

#[test]
fn generated_ids_cannot_alias_another_foreign_id_in_the_same_document() -> TestResult {
    struct CollisionFirst(u8);
    impl crate::IdSource for CollisionFirst {
        fn next_bytes(&mut self) -> [u8; 16] {
            self.0 += 1;
            if self.0 == 1 {
                [
                    0x11, 0x11, 0x11, 0x11, 0x22, 0x22, 0x43, 0x33, 0x84, 0x44, 0x55, 0x55, 0x55,
                    0x55, 0x55, 0x55,
                ]
            } else {
                [self.0; 16]
            }
        }
    }
    let text = format!(
        "[[apps]]\nname = \"a\"\ntenant = \"{TENANT}\"\n\
         [[apps]]\nname = \"b\"\ntenant = \"{OTHER_TENANT}\"\n"
    );
    let mut ids = IdMap::new(8);
    let mut source = CollisionFirst(0);
    let imported: Imported<Document> =
        import_seed_str(&text, &declaration()?, &mut ids, &mut source)?;
    assert_eq!(ids.len(), 2);
    assert_ne!(ids.get(TENANT), Some(OTHER_TENANT));
    assert_ne!(imported.seed.apps[0].tenant, imported.seed.apps[1].tenant);
    Ok(())
}

#[test]
fn percent_encoded_cloud_hosts_are_refused_without_losing_their_report() -> TestResult {
    for host in crate::PUBLIC_CLOUD_HOSTS {
        let encoded: String = host.bytes().map(|byte| format!("%{byte:02X}")).collect();
        for value in [
            format!("https://{encoded}/path"),
            format!("https://localhost/cb?next=https%3A%2F%2F{encoded}"),
            format!("EndpointSuffix={}", encoded.replace('%', "%25")),
        ] {
            let text = format!("[[apps]]\nname = \"a\"\nendpoint = \"{value}\"\n");
            let imported = import(&text, &mut IdMap::new(8))?;
            assert_eq!(imported.seed.apps[0].endpoint, None, "{value}");
            assert!(
                matches!(
                    imported.report.entries(),
                    [ImportEntry::Refused {
                        reason: RefusalReason::CloudHost { .. },
                        ..
                    }]
                ),
                "{value}"
            );
        }
    }
    Ok(())
}

#[test]
fn sovereign_cloud_urls_are_rewritten_or_refused_like_public_ones() -> TestResult {
    let declaration = declaration()?.rewrite(
        UrlRewrite::new("blob.core.usgovcloudapi.net", "http://127.0.0.1:10000")?
            .with_subdomain_in_path(),
    )?;
    let text = "[[apps]]\nname = \"https://gov.blob.core.usgovcloudapi.net/c\"\n\
        endpoint = \"https://login.chinacloudapi.cn/common/v2.0\"\n";
    let imported: Imported<Document> = import_seed_str(
        text,
        &declaration,
        &mut IdMap::new(8),
        &mut SeededIds::new(7),
    )?;
    assert_eq!(imported.seed.apps[0].name, "http://127.0.0.1:10000/gov/c");
    assert_eq!(imported.seed.apps[0].endpoint, None);
    assert_eq!(
        imported.report.entries(),
        [
            ImportEntry::Refused {
                path: field(&[k("apps"), i(0), k("endpoint")]),
                reason: RefusalReason::UnmappedCloudUrl,
            },
            rewritten(
                &[k("apps"), i(0), k("name")],
                RewriteKind::CloudUrl {
                    cloud_host: "blob.core.usgovcloudapi.net",
                },
                "http://127.0.0.1:10000",
            ),
        ]
    );
    Ok(())
}

#[test]
fn cloud_hosts_outside_a_rewritable_url_are_refused_and_change_no_mapping() -> TestResult {
    let tenant = TENANT.to_ascii_lowercase();
    for (value, cloud_host) in [
        (
            "Endpoint=sb://ns.servicebus.windows.net/;SharedAccessKeyName=r",
            "servicebus.windows.net",
        ),
        (
            "DefaultEndpointsProtocol=https;AccountName=a;EndpointSuffix=core.windows.net",
            "core.windows.net",
        ),
        ("acct.VAULT.azure.net", "vault.azure.net"),
        (
            "https://localhost/cb?next=https%3A%2F%2Facct.blob.core.windows.net%2Fc",
            "blob.core.windows.net",
        ),
        (
            "amqps://ns.servicebus.usgovcloudapi.net",
            "servicebus.usgovcloudapi.net",
        ),
    ] {
        let text = format!("[[apps]]\nname = \"a\"\ntags = [\"{value} /tenants/{tenant}\"]\n");
        let mut ids = IdMap::new(8);
        let imported = import(&text, &mut ids)?;
        assert!(imported.seed.apps[0].tags.is_empty(), "{value}");
        assert_eq!(
            imported.report.entries(),
            [ImportEntry::Refused {
                path: field(&[k("apps"), i(0), k("tags"), i(0)]),
                reason: RefusalReason::CloudHost { cloud_host },
            }],
            "{value}"
        );
        assert!(ids.is_empty(), "{value}");
    }
    let mut ids = IdMap::new(8);
    let kept = import(
        "[[apps]]\nname = \"a\"\ntags = [\"core.windows.net.example\", \"https://acct.blob.core.windows.net/c\"]\n",
        &mut ids,
    )?;
    assert_eq!(
        kept.seed.apps[0].tags,
        ["core.windows.net.example", "http://127.0.0.1:10000/acct/c"]
    );
    Ok(())
}

#[test]
fn the_id_map_lock_excludes_a_second_holder_until_it_is_dropped() -> TestResult {
    let dir = TestDir::new()?;
    let first = crate::IdMapLock::acquire(dir.path())?;
    let second = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(dir.path().join(crate::ID_MAP_LOCK_FILE_NAME))?;
    assert!(matches!(
        second.try_lock(),
        Err(std::fs::TryLockError::WouldBlock)
    ));
    drop(first);
    second.try_lock()?;
    drop(second);
    drop(crate::IdMapLock::acquire(dir.path())?);
    let missing = dir.path().join("not-yet");
    drop(crate::IdMapLock::acquire(&missing)?);
    assert!(!missing.exists());
    Ok(())
}

#[test]
fn the_id_map_lock_refuses_a_location_that_is_not_a_directory() -> TestResult {
    let dir = TestDir::new()?;
    let file = dir.write("not-a-directory", b"existing data")?;
    assert!(matches!(
        crate::IdMapLock::acquire(&file),
        Err(crate::IdMapError::Io(_))
    ));
    assert_eq!(std::fs::read(file)?, b"existing data");
    Ok(())
}

#[test]
fn reports_are_bounded() {
    let mut report = ImportReport::default();
    for _ in 0..=MAX_REPORT_ENTRIES {
        report.push(ImportEntry::Dropped {
            path: FieldPath::default(),
            reason: DropReason::NotModelled,
        });
    }
    assert_eq!(report.entries().len(), MAX_REPORT_ENTRIES);
    assert_eq!(report.omitted(), 1);
    assert!(report.to_string().ends_with("1 more changes not listed\n"));
}

fn k(key: &str) -> PathSegment {
    PathSegment::Key(key.to_owned())
}

fn i(index: usize) -> PathSegment {
    PathSegment::Index(index)
}

fn field(segments: &[PathSegment]) -> FieldPath {
    let mut path = FieldPath::default();
    for segment in segments {
        path.push(segment.clone());
    }
    path
}

fn rewritten(segments: &[PathSegment], from: RewriteKind, to: &str) -> ImportEntry {
    ImportEntry::Rewritten {
        path: field(segments),
        from,
        to: to.to_owned(),
    }
}
