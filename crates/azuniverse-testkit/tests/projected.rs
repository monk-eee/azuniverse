#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;

use azuniverse_testkit::{
    Cassette, CassetteError, ConformanceError, ConformanceTable, DifferenceKind, Exchange,
    FieldRule, Matcher, OperationState, PROJECTED_SCHEMA_VERSIONS, ProjectedCassette,
    RecordedRequest, RecordedResponse, RecordingSource, Sanitizer, Scope, Timing,
    VerifiedLiveEvidence, compare_exchanges, compare_projected,
};
use serde_json::{Value, json};

fn raw_cassette() -> Cassette {
    Cassette {
        source: RecordingSource::Synthetic,
        scope: Scope {
            service: "demo".into(),
            operation: "Read".into(),
            api_version: "2023-11-03".into(),
        },
        sdk_name: "test-client".into(),
        sdk_version: "1.0".into(),
        exchanges: vec![Exchange {
            request: RecordedRequest {
                method: "GET".into(),
                target: "/demo".into(),
                headers: BTreeMap::new(),
                body: None,
            },
            response: RecordedResponse {
                status: 200,
                headers: BTreeMap::new(),
                body: Some("public fixture".into()),
            },
            timing: Timing { elapsed_ms: 5 },
        }],
    }
}

#[test]
fn recording_source_azure_and_flexible_projected_envelopes_round_trip() {
    assert!(!RecordingSource::Synthetic.is_live());
    assert!(RecordingSource::Live.is_live());
    assert!(RecordingSource::Azure.is_live());
    assert_eq!(PROJECTED_SCHEMA_VERSIONS, &[1, 2]);

    // 1. schema_version 1 with source "azure", case, api_version, and exchanges.
    let v1_exchanges = r#"{
        "schema_version": 1,
        "source": "azure",
        "case": "blob_encryption",
        "api_version": "2023-11-03",
        "exchanges": [
            {
                "step": "Get File Service Properties with a bearer token",
                "status": 403,
                "body": {
                    "kind": "error",
                    "message": "This API does not support bearer tokens. For OAuth, use the Storage Resource Provider APIs instead. Learn more: https://"
                }
            },
            {
                "step": "List Blobs with metadata shows the key hash",
                "status": 200,
                "headers": {
                    "x-ms-encryption-key-sha256": "S7Bvjk46dxXSAdVz0KpCN2LlXavWGiwCJ4+lbMbSlOA="
                },
                "body": {
                    "kind": "leaves",
                    "leaves": [
                        [
                            "EnumerationResults/Blobs/Blob/Properties/CustomerProvidedKeySha256",
                            "S7Bvjk46dxXSAdVz0KpCN2LlXavWGiwCJ4+lbMbSlOA="
                        ]
                    ]
                }
            }
        ]
    }"#;
    let decoded = ProjectedCassette::<Value>::from_json(v1_exchanges.as_bytes()).unwrap();
    assert_eq!(decoded.schema_version, 1);
    assert_eq!(decoded.source, RecordingSource::Azure);
    assert_eq!(decoded.case.as_deref(), Some("blob_encryption"));
    assert_eq!(decoded.api_version.as_deref(), Some("2023-11-03"));
    assert!(decoded.scope.is_none());
    assert_eq!(decoded.exchanges.len(), 2);
    let encoded = decoded.to_json(&[]).unwrap();
    assert_eq!(
        ProjectedCassette::<Value>::from_json(&encoded[..]).unwrap(),
        decoded
    );

    // 2. schema_version 2 with responses alias.
    let v2_responses = r#"{
        "schema_version": 2,
        "source": "azure",
        "case": "append-position",
        "api_version": "2023-11-03",
        "responses": [
            { "step": "create", "status": 201 },
            { "step": "append", "status": 201 }
        ]
    }"#;
    let decoded_v2 = ProjectedCassette::<Value>::from_json(v2_responses.as_bytes()).unwrap();
    assert_eq!(decoded_v2.schema_version, 2);
    assert_eq!(decoded_v2.exchanges.len(), 2);
    let encoded_v2 = decoded_v2.to_json(&[]).unwrap();
    assert_eq!(
        ProjectedCassette::<Value>::from_json(&encoded_v2[..]).unwrap(),
        decoded_v2
    );

    // 3. Singular response object alias + scenario metadata.
    let singular = r#"{
        "schema_version": 1,
        "source": "azure",
        "scenario": "delegation-key-issued",
        "api_version": "2023-11-03",
        "response": {
            "status": 200,
            "object_id_is_uuid": true,
            "tenant_id_is_uuid": true
        }
    }"#;
    let decoded_single = ProjectedCassette::<Value>::from_json(singular.as_bytes()).unwrap();
    assert_eq!(
        decoded_single.scenario.as_deref(),
        Some("delegation-key-issued")
    );
    assert_eq!(decoded_single.exchanges.len(), 1);
    assert_eq!(decoded_single.exchanges[0]["status"], 200);
    let encoded_single = decoded_single.to_json(&[]).unwrap();
    assert_eq!(
        ProjectedCassette::<Value>::from_json(&encoded_single[..]).unwrap(),
        decoded_single
    );

    // 4. api_version + responses only (no case or scenario).
    let minimal = r#"{
        "schema_version": 1,
        "source": "azure",
        "api_version": "2023-11-03",
        "responses": [{ "status": 200 }]
    }"#;
    let decoded_min = ProjectedCassette::<Value>::from_json(minimal.as_bytes()).unwrap();
    assert!(decoded_min.to_json(&[]).is_ok());

    // 5. Custom schema version validation.
    assert!(matches!(
        ProjectedCassette::<Value>::from_json_with_versions(v2_responses.as_bytes(), &[1]),
        Err(CassetteError::UnsupportedSchemaVersion)
    ));
    let v0 = minimal.replace("\"schema_version\": 1", "\"schema_version\": 0");
    assert!(matches!(
        ProjectedCassette::<Value>::from_json(v0.as_bytes()),
        Err(CassetteError::UnsupportedSchemaVersion)
    ));
    let v3 = minimal.replace("\"schema_version\": 1", "\"schema_version\": 3");
    assert!(matches!(
        ProjectedCassette::<Value>::from_json(v3.as_bytes()),
        Err(CassetteError::UnsupportedSchemaVersion)
    ));
    assert!(ProjectedCassette::<Value>::from_json_with_versions(v3.as_bytes(), &[1, 3]).is_ok());

    // 6. Reject missing or duplicate exchange keys, and metadata-less envelopes.
    let missing_exchanges = r#"{"schema_version":1,"source":"azure","api_version":"2023-11-03"}"#;
    assert!(matches!(
        ProjectedCassette::<Value>::from_json(missing_exchanges.as_bytes()),
        Err(CassetteError::InvalidJson { .. })
    ));
    let duplicate_exchanges = r#"{"schema_version":1,"source":"azure","api_version":"2023-11-03","exchanges":[],"responses":[]}"#;
    assert!(matches!(
        ProjectedCassette::<Value>::from_json(duplicate_exchanges.as_bytes()),
        Err(CassetteError::InvalidJson { .. })
    ));
    let no_metadata = ProjectedCassette {
        schema_version: 1,
        source: RecordingSource::Synthetic,
        scope: None,
        sdk_name: None,
        sdk_version: None,
        api_version: None,
        case: None,
        scenario: None,
        exchanges: vec![json!({"status": 200})],
    };
    assert!(matches!(
        no_metadata.to_json(&[]),
        Err(CassetteError::UnapprovedMetadata)
    ));
}

#[test]
fn backstop_allows_english_auth_prose_and_xml_paths_without_weakening_secret_detection() {
    let policy = Sanitizer {
        approve_public: &|_| true,
        confidential: &[],
    };

    // Clean prose and public XML/SHA-256 shapes must pass cleanly.
    for prose in [
        "Preflight Blob Request with a bearer token",
        "This API does not support bearer tokens. For OAuth, use the Storage Resource Provider APIs instead.",
        "Undelete Path with Bearer",
        "Bearer auth is disabled for this endpoint",
        "Bearer challenge required",
        "SharedKey authentication rejected",
        "EnumerationResults/Blobs/Blob/Properties/CustomerProvidedKeySha256",
        "00000000-0000-0000-0000-000000000000",
    ] {
        let mut raw = raw_cassette();
        raw.exchanges[0].response.body = Some(prose.into());
        let bytes = raw.sanitized_json(&policy).unwrap();
        let decoded = Cassette::from_json(&bytes[..]).unwrap();
        assert_eq!(
            decoded.exchanges[0].response.body.as_deref(),
            Some(prose),
            "raw cassette false positive on: {prose}"
        );

        let projected = ProjectedCassette::for_api_version(
            RecordingSource::Azure,
            "2023-11-03".into(),
            vec![json!({ "note": prose })],
        );
        assert!(
            projected.to_json(&[]).is_ok(),
            "projected cassette false positive on: {prose}"
        );
    }

    // Real public CPK SHA-256 header stays intact in raw Cassette headers when approved,
    // while confidential values or real keys under a sha256 label are still rejected.
    let cpk_sha256 = "S7Bvjk46dxXSAdVz0KpCN2LlXavWGiwCJ4+lbMbSlOA=";
    let mut raw = raw_cassette();
    raw.exchanges[0]
        .response
        .headers
        .insert("x-ms-encryption-key-sha256".into(), cpk_sha256.into());
    let decoded = Cassette::from_json(&raw.sanitized_json(&policy).unwrap()[..]).unwrap();
    assert_eq!(
        decoded.exchanges[0].response.headers["x-ms-encryption-key-sha256"],
        cpk_sha256
    );

    let confidential_sha = ProjectedCassette::for_api_version(
        RecordingSource::Azure,
        "2023-11-03".into(),
        vec![json!({ "x-ms-encryption-key-sha256": cpk_sha256 })],
    );
    assert!(matches!(
        confidential_sha.to_json(&[cpk_sha256]),
        Err(CassetteError::UnprojectedSecret)
    ));

    let fake_key_under_sha_label = ProjectedCassette::for_api_version(
        RecordingSource::Azure,
        "2023-11-03".into(),
        vec![json!({
            "leaves": [[
                "EnumerationResults/Blobs/Blob/Properties/CustomerProvidedKeySha256",
                "K7gNU3sdo+OL0wNhqoVWhr3g6s1xYv72ol/pe/UnolsK7gNU3sdo+OL0wNhqoVWhr3g6s1xYv72ol/pe/Unolw=="
            ]]
        })],
    );
    assert!(matches!(
        fake_key_under_sha_label.to_json(&[]),
        Err(CassetteError::UnprojectedSecret)
    ));

    // Real scheme credentials MUST still be caught in both raw and projected cassettes.
    for (label, secret_text, needle) in [
        (
            "bearer opaque hyphenated",
            "Bearer my-secret-token-123",
            "my-secret-token-123",
        ),
        (
            "bearer jwt",
            "Bearer eyJhbGciOiJSUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.signature",
            "eyJhbGci",
        ),
        ("bearer alnum token", "Bearer abcdef123456", "abcdef123456"),
        ("bearer tab secret", "Bearer\tsecretvalue", "secretvalue"),
        (
            "prose then real bearer",
            "Failed bearer token check: Bearer real-token-99",
            "real-token-99",
        ),
        (
            "sharedkey credential",
            "SharedKey devstoreaccount1:abcd1234==",
            "devstoreaccount1",
        ),
        (
            "sharedkeylite credential",
            "SharedKeyLite devstoreaccount1:abcd1234==",
            "devstoreaccount1",
        ),
    ] {
        let mut raw = raw_cassette();
        raw.exchanges[0].response.body = Some(secret_text.into());
        let bytes = raw.sanitized_json(&policy).unwrap();
        let decoded = Cassette::from_json(&bytes[..]).unwrap();
        assert_eq!(
            decoded.exchanges[0].response.body.as_deref(),
            Some("REDACTED"),
            "raw cassette missed {label}"
        );
        assert!(
            !String::from_utf8(bytes).unwrap().contains(needle),
            "raw cassette leaked {needle} for {label}"
        );

        let projected = ProjectedCassette::for_api_version(
            RecordingSource::Azure,
            "2023-11-03".into(),
            vec![json!({ "note": secret_text })],
        );
        assert!(
            matches!(
                projected.to_json(&[]),
                Err(CassetteError::UnprojectedSecret)
            ),
            "projected cassette missed {label}"
        );
    }
}

#[test]
fn backstop_scrubs_every_shared_public_cloud_host() {
    let policy = Sanitizer {
        approve_public: &|_| true,
        confidential: &[],
    };
    for host in azuniverse_discovery::PUBLIC_CLOUD_HOSTS {
        for value in [
            format!("https://{host}/path"),
            format!("https://prodacct.{host}/path"),
            format!("see {} for details", host.to_ascii_uppercase()),
        ] {
            let mut raw = raw_cassette();
            raw.exchanges[0].request.target = value.clone();
            let bytes = raw.sanitized_json(&policy).unwrap();
            let decoded = Cassette::from_json(&bytes[..]).unwrap();
            assert_eq!(decoded.exchanges[0].request.target, "REDACTED", "{value}");

            let projected = ProjectedCassette::for_api_version(
                RecordingSource::Azure,
                "2023-11-03".into(),
                vec![json!({ "field": value })],
            );
            assert!(
                matches!(
                    projected.to_json(&[]),
                    Err(CassetteError::UnprojectedSecret)
                ),
                "{value}"
            );
        }
    }
    let mut raw = raw_cassette();
    raw.exchanges[0].request.target = "https://notcore.windows.net.example/path".into();
    let bytes = raw.sanitized_json(&policy).unwrap();
    let decoded = Cassette::from_json(&bytes[..]).unwrap();
    assert_eq!(
        decoded.exchanges[0].request.target,
        "https://notcore.windows.net.example/path"
    );
}

#[test]
fn backstop_uses_the_shared_credential_names_and_cloud_host_matcher() {
    let policy = Sanitizer {
        approve_public: &|_| true,
        confidential: &[],
    };
    for (label, value, needle) in [
        (
            "authorization code in a query",
            "https://localhost/callback?state=s&code=opaque-auth-code",
            "opaque-auth-code",
        ),
        (
            "service bus connection string",
            "Endpoint=sb://ns.servicebus.windows.net/;SharedAccessKey=opaque-sak",
            "opaque-sak",
        ),
        (
            "amqp host without http",
            "amqps://prodns.servicebus.windows.net",
            "prodns",
        ),
        (
            "storage endpoint suffix",
            "DefaultEndpointsProtocol=https;EndpointSuffix=core.windows.net",
            "core.windows.net",
        ),
    ] {
        let mut raw = raw_cassette();
        raw.exchanges[0].request.target = value.into();
        let bytes = raw.sanitized_json(&policy).unwrap();
        let decoded = Cassette::from_json(&bytes[..]).unwrap();
        assert_eq!(decoded.exchanges[0].request.target, "REDACTED", "{label}");
        assert!(
            !String::from_utf8(bytes).unwrap().contains(needle),
            "raw cassette leaked {needle} for {label}"
        );
    }
    for header in ["api-key", "ocp-apim-subscription-key", "id_token"] {
        let mut raw = raw_cassette();
        raw.exchanges[0]
            .request
            .headers
            .insert(header.into(), "opaque-header-value".into());
        let bytes = raw.sanitized_json(&policy).unwrap();
        assert!(
            !String::from_utf8(bytes)
                .unwrap()
                .contains("opaque-header-value"),
            "raw header leaked for {header}"
        );
    }
    let error_code = r#"{"code": "BlobNotFound"}"#;
    let mut raw = raw_cassette();
    raw.exchanges[0].response.body = Some(error_code.into());
    let decoded = Cassette::from_json(&raw.sanitized_json(&policy).unwrap()[..]).unwrap();
    assert_eq!(
        decoded.exchanges[0].response.body.as_deref(),
        Some(error_code)
    );
}

#[test]
fn backstop_redacts_every_shared_query_credential_even_when_encoded() {
    let policy = Sanitizer {
        approve_public: &|_| true,
        confidential: &[],
    };
    for name in azuniverse_discovery::CREDENTIAL_NAMES
        .iter()
        .chain(azuniverse_discovery::CREDENTIAL_QUERY_PARAMETERS)
    {
        let encoded: String = name.bytes().map(|byte| format!("%{byte:02X}")).collect();
        for written in [name.to_ascii_uppercase(), encoded.replace('%', "%25")] {
            for target in [
                format!("https://localhost/cb?state=public&{written}=opaque-credential"),
                format!("https://localhost/cb#{written}=opaque-credential"),
            ] {
                let mut raw = raw_cassette();
                raw.exchanges[0].request.target = target.clone();
                let bytes = raw.sanitized_json(&policy).unwrap();
                let decoded = Cassette::from_json(&bytes[..]).unwrap();
                assert_eq!(decoded.exchanges[0].request.target, "REDACTED", "{target}");
                assert!(
                    !String::from_utf8(bytes)
                        .unwrap()
                        .contains("opaque-credential")
                );
            }
        }
    }
}

#[test]
fn backstop_scrubs_bare_guids_storage_dns_zones_and_sensitive_identifier_keys() {
    let policy = Sanitizer {
        approve_public: &|_| true,
        confidential: &[],
    };

    for (label, value, needle) in [
        (
            "bare tenant guid",
            "72f988bf-86f1-41af-91ab-2d7cd011db47",
            "72f988bf",
        ),
        (
            "entra authority url with tenant guid",
            "https://login.microsoftonline.com/72f988bf-86f1-41af-91ab-2d7cd011db47/oauth2/v2.0/token",
            "72f988bf",
        ),
        (
            "percent-encoded guid",
            "/tenant/%37%32f988bf-86f1-41af-91ab-2d7cd011db47/keys",
            "86f1-41af",
        ),
        (
            "zoned storage.azure.net host",
            "https://prodacct.z12.blob.storage.azure.net/container/blob",
            "prodacct",
        ),
        (
            "storage.azure.net host",
            "https://prodacct.blob.storage.azure.net/container/blob",
            "prodacct",
        ),
        (
            "usgov storage dns zone",
            "https://govacct.z01.blob.storage.usgovcloudapi.net/c/b",
            "govacct",
        ),
        (
            "china storage dns zone",
            "https://cnacct.blob.storage.chinacloudapi.cn/c/b",
            "cnacct",
        ),
        (
            "camelCase objectId text",
            r#"{"objectId": "opaque-obj-id"}"#,
            "opaque-obj-id",
        ),
        (
            "camelCase tenantId text",
            "tenantId=opaque-tenant-id",
            "opaque-tenant-id",
        ),
        (
            "accountName assignment",
            "AccountName=myprodstorageacct",
            "myprodstorageacct",
        ),
        (
            "account assignment",
            "account=myprodstorageacct",
            "myprodstorageacct",
        ),
        (
            "copySourceAuthorization text",
            "copySourceAuthorization: opaque-copy-auth",
            "opaque-copy-auth",
        ),
    ] {
        let mut raw = raw_cassette();
        raw.exchanges[0].request.target = value.into();
        let bytes = raw.sanitized_json(&policy).unwrap();
        let decoded = Cassette::from_json(&bytes[..]).unwrap();
        assert_eq!(
            decoded.exchanges[0].request.target, "REDACTED",
            "raw cassette missed {label}"
        );
        assert!(
            !String::from_utf8(bytes).unwrap().contains(needle),
            "raw cassette leaked {needle} for {label}"
        );

        let projected = ProjectedCassette::for_api_version(
            RecordingSource::Azure,
            "2023-11-03".into(),
            vec![json!({ "field": value })],
        );
        assert!(
            matches!(
                projected.to_json(&[]),
                Err(CassetteError::UnprojectedSecret)
            ),
            "projected cassette missed {label}"
        );
    }

    // JSON object keys in projected exchanges and lowercase headers in raw cassettes.
    for key in [
        "objectId",
        "object_id",
        "object-id",
        "tenantId",
        "tenant_id",
        "tenant-id",
        "account",
        "accountName",
        "account_name",
        "account-name",
        "copySourceAuthorization",
        "copy_source_authorization",
        "copy-source-authorization",
    ] {
        let projected = ProjectedCassette::for_api_version(
            RecordingSource::Azure,
            "2023-11-03".into(),
            vec![json!({ key: "sensitive-identifier" })],
        );
        assert!(
            matches!(
                projected.to_json(&[]),
                Err(CassetteError::UnprojectedSecret)
            ),
            "projected JSON key missed {key}"
        );

        let mut raw = raw_cassette();
        raw.exchanges[0]
            .request
            .headers
            .insert(key.to_ascii_lowercase(), "sensitive-identifier".into());
        let bytes = raw.sanitized_json(&policy).unwrap();
        let decoded = Cassette::from_json(&bytes[..]).unwrap();
        assert_eq!(
            decoded.exchanges[0].request.headers[&key.to_ascii_lowercase()],
            "REDACTED",
            "raw header missed {key}"
        );
        assert!(
            !String::from_utf8(bytes)
                .unwrap()
                .contains("sensitive-identifier")
        );
    }
}

#[test]
fn compare_projected_exchanges_and_verified_live_conformance_evidence() {
    let live = ProjectedCassette::for_api_version(
        RecordingSource::Azure,
        "2023-11-03".into(),
        vec![json!({
            "step": "read",
            "status": 200,
            "headers": {
                "x-ms-request-id": "6ba7b810-9dad-4d80-80b4-00c04fd430c8",
                "etag": "\"v1\"",
                "date": "Sun, 06 Nov 1994 08:49:37 GMT",
                "x-custom": "prefix-alpha"
            }
        })],
    )
    .with_case("blob_read".into());

    let mut replay = ProjectedCassette::for_api_version(
        RecordingSource::Synthetic,
        "2023-11-03".into(),
        vec![json!({
            "step": "read",
            "status": 200,
            "headers": {
                "x-ms-request-id": "6ba7b810-9dad-4d80-80b4-00c04fd430c9",
                "etag": "\"v2\"",
                "date": "Mon, 07 Nov 1994 08:49:37 GMT",
                "x-custom": "prefix-beta"
            }
        })],
    )
    .with_case("blob_read".into());

    let custom_check = |value: &str| value.starts_with("prefix-");
    let rules = [
        FieldRule {
            pointer: "/headers/x-ms-request-id",
            matcher: Matcher::RequestId,
        },
        FieldRule {
            pointer: "/headers/etag",
            matcher: Matcher::ETag,
        },
        FieldRule {
            pointer: "/headers/date",
            matcher: Matcher::Rfc1123,
        },
        FieldRule {
            pointer: "/headers/x-custom",
            matcher: Matcher::Custom {
                verify: &custom_check,
            },
        },
    ];

    assert!(compare_projected(&live, &replay, &rules).is_match());
    assert!(compare_exchanges(&live.exchanges, &replay.exchanges, &rules).is_match());
    assert!(!compare_projected(&live, &replay, &[]).is_match());

    // Matcher::Signature is rejected cleanly as InvalidRule on projected comparisons.
    let sig_fn = |_: &Exchange, _: &str| true;
    let invalid_rules = [FieldRule {
        pointer: "/headers/x-custom",
        matcher: Matcher::Signature {
            encoded_len: 4,
            verify: &sig_fn,
        },
    }];
    assert_eq!(
        compare_projected(&live, &replay, &invalid_rules).differences[0].kind,
        DifferenceKind::InvalidRule
    );

    // VerifiedLiveEvidence accepts RecordingSource::Azure projected cassettes and feeds ConformanceTable.
    let scope = Scope {
        service: "blob".into(),
        operation: "GetBlob".into(),
        api_version: "2023-11-03".into(),
    };
    let evidence = VerifiedLiveEvidence::verify_projected(
        "cassettes/blob-read.json",
        scope.clone(),
        &live,
        &replay,
        &rules,
        |reference, fixture| {
            reference == "cassettes/blob-read.json" && fixture.case.as_deref() == Some("blob_read")
        },
    )
    .unwrap();
    assert_eq!(evidence.scope(), &scope);
    assert_eq!(evidence.reference(), "cassettes/blob-read.json");
    assert_eq!(evidence.matched_exchanges(), 1);

    let mut table = ConformanceTable::default();
    table
        .insert(
            scope.clone(),
            OperationState::Exact,
            "verified against Azure".into(),
            Some(&evidence),
        )
        .unwrap();
    let mut md = Vec::new();
    table.write_markdown(&mut md).unwrap();
    let md = String::from_utf8(md).unwrap();
    assert!(md.contains(
        "| blob | GetBlob | 2023-11-03 | exact | verified against Azure | cassettes/blob-read.json (1 matched) |"
    ));

    // Reject synthetic source, api_version mismatch, and replay drift without echoing values.
    assert!(matches!(
        VerifiedLiveEvidence::verify_projected(
            "synthetic",
            scope.clone(),
            &replay,
            &replay,
            &rules,
            |_, _| true,
        ),
        Err(ConformanceError::LiveEvidenceRequired)
    ));
    let wrong_version_scope = Scope {
        api_version: "2024-11-04".into(),
        ..scope.clone()
    };
    assert!(matches!(
        VerifiedLiveEvidence::verify_projected(
            "cassettes/blob-read.json",
            wrong_version_scope,
            &live,
            &replay,
            &rules,
            |_, _| true,
        ),
        Err(ConformanceError::InvalidScope)
    ));
    replay.exchanges[0]["secret_diff"] = json!("never-echo-this-value");
    let err = VerifiedLiveEvidence::verify_projected(
        "cassettes/blob-read.json",
        scope,
        &live,
        &replay,
        &rules,
        |_, _| true,
    )
    .err()
    .unwrap();
    let ConformanceError::ReplayMismatch(report) = err else {
        panic!("expected ReplayMismatch, got {err}");
    };
    assert!(
        report
            .differences
            .iter()
            .any(|d| d.field == "/secret_diff" && d.kind == DifferenceKind::MissingExpected)
    );
    assert!(
        !serde_json::to_string(&report)
            .unwrap()
            .contains("never-echo-this-value")
    );
}
