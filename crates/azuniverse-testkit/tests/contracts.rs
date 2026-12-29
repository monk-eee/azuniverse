#![allow(clippy::unwrap_used)]

use std::{collections::BTreeMap, fs};

use azuniverse_testkit::{
    Cassette, CassetteError, ConformanceError, ConformanceTable, DifferenceKind, Exchange,
    FieldRule, MAX_CASSETTE_BYTES, Matcher, OperationState, PROJECTED_SCHEMA_VERSION,
    ProjectedCassette, RecordedRequest, RecordedResponse, RecordingSource, Sanitizer, Scope,
    Timing, VerifiedLiveEvidence, compare,
};
use serde::{Deserialize, Serialize};

fn example() -> Cassette {
    Cassette {
        source: RecordingSource::Synthetic,
        scope: Scope {
            service: "demo".into(),
            operation: "Read".into(),
            api_version: "2026-01-01".into(),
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
            timing: Timing { elapsed_ms: 12 },
        }],
    }
}

#[test]
#[expect(
    clippy::disallowed_methods,
    reason = "names a unique scratch directory under the host's temporary directory"
)]
fn disk_writer_masks_credentials_and_rejects_sensitive_metadata_before_opening() {
    let root = std::env::temp_dir();
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = root.join(format!(
        "azuniverse-cassette-{}-{nonce}",
        std::process::id()
    ));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("fixture.json");
    let mut raw = example();
    let policy = Sanitizer {
        approve_public: &|text| text != "unapproved-body",
        confidential: &["configured-value"],
    };
    let exchange = &mut raw.exchanges[0];
    exchange.request.target = "/demo?%73%69%67=sample-sas&view=public".into();
    exchange
        .request
        .headers
        .insert("authorization".into(), "sample-token".into());
    exchange
        .request
        .headers
        .insert("x-note".into(), "note configured-value tail".into());
    exchange
        .request
        .headers
        .insert("x-public".into(), "preserved".into());
    exchange.request.body = Some("unapproved-body".into());
    exchange.response.body = Some("-----BEGIN TEST PRIVATE KEY-----\nprivate-material".into());
    raw.sdk_name = "Bearer sample-metadata".into();
    let rejected = raw.write(&path, &policy);
    let missing = !path.exists();
    raw.sdk_name = "test-client".into();
    let written = raw.write(&path, &policy);
    let duplicate = raw.write(&path, &policy);
    let bytes = fs::read(&path).unwrap();
    fs::remove_dir_all(&dir).unwrap();
    assert!(matches!(rejected, Err(CassetteError::UnapprovedMetadata)) && missing);
    written.unwrap();
    assert!(
        matches!(duplicate, Err(CassetteError::Io(error)) if error.kind() == std::io::ErrorKind::AlreadyExists)
    );
    let output = Cassette::from_json(&bytes[..]).unwrap();
    let exchange = &output.exchanges[0];
    assert_eq!(exchange.request.headers["authorization"], "REDACTED");
    assert_eq!(exchange.request.headers["x-note"], "REDACTED");
    assert_eq!(exchange.request.headers["x-public"], "preserved");
    assert_eq!(exchange.request.target, "REDACTED");
    assert_eq!(exchange.request.body.as_deref(), Some("REDACTED"));
    assert_eq!(exchange.response.body.as_deref(), Some("REDACTED"));
    let bytes = String::from_utf8(bytes).unwrap();
    for hidden in [
        "sample-token",
        "sample-sas",
        "configured-value",
        "unapproved-body",
        "private-material",
    ] {
        assert!(!bytes.contains(hidden));
    }
}

#[test]
fn generated_admin_tokens_do_not_survive_cassette_projection() {
    let mut raw = example();
    let token = format!("azadm_{}", "ab".repeat(32));
    raw.exchanges[0].response.body = Some(format!("credential {token}"));
    let policy = Sanitizer {
        approve_public: &|_| true,
        confidential: &[],
    };
    let sanitized = raw.sanitized_json(&policy).unwrap();
    let output = Cassette::from_json(&sanitized[..]).unwrap();
    assert_eq!(
        output.exchanges[0].response.body.as_deref(),
        Some("REDACTED")
    );
}

#[test]
fn bounded_json_round_trips_public_fields_and_does_not_echo_parse_input() {
    let policy = Sanitizer {
        approve_public: &|_| true,
        confidential: &[],
    };
    let mut cassette = example();
    let json = cassette.sanitized_json(&policy).unwrap();
    assert!(Cassette::from_json(&json[..]).unwrap() == cassette);
    let error = Cassette::from_json(&b"{\"synthetic-private-name\": true}"[..])
        .err()
        .unwrap();
    assert!(!error.to_string().contains("synthetic-private-name"));
    let large = vec![b' '; MAX_CASSETTE_BYTES + 1];
    assert!(matches!(
        Cassette::from_json(&large[..]),
        Err(CassetteError::TooLarge)
    ));
    cassette.exchanges[0].response.body = Some("x".repeat(MAX_CASSETTE_BYTES));
    assert!(matches!(
        cassette.sanitized_json(&policy),
        Err(CassetteError::TooLarge)
    ));
    cassette.exchanges[0]
        .request
        .headers
        .insert("Bad\r\nHeader".into(), "data".into());
    assert!(matches!(
        cassette.sanitized_json(&policy),
        Err(CassetteError::InvalidHeaderName)
    ));
}

#[test]
fn credential_guard_also_checks_structured_and_embedded_values() {
    let policy = Sanitizer {
        approve_public: &|_| true,
        confidential: &[],
    };
    for body in [
        r#"{"client_secret": "fixture-value"}"#,
        "AccountKey=fixture-value",
        "Authorization: sHaReDkEyLiTe fixture-value",
        "https://demo:fixture-value@example.test/demo",
    ] {
        let mut cassette = example();
        cassette.exchanges[0].response.body = Some(body.into());
        let bytes = cassette.sanitized_json(&policy).unwrap();
        let decoded = Cassette::from_json(&bytes[..]).unwrap();
        assert_eq!(
            decoded.exchanges[0].response.body.as_deref(),
            Some("REDACTED")
        );
        assert!(!String::from_utf8(bytes).unwrap().contains("fixture-value"));
    }
}

#[test]
fn backstop_scrubs_delegation_ids_double_encoded_sig_bare_keys_azure_hosts_and_copy_auth() {
    let policy = Sanitizer {
        approve_public: &|_| true,
        confidential: &[],
    };

    // 1. User delegation skoid & sktid (query params, JSON, XML).
    for (label, value, needle) in [
        (
            "skoid query",
            "/demo?sv=2023-11-03&skoid=11111111-2222-3333-4444-555555555555&sp=r",
            "11111111-2222-3333-4444-555555555555",
        ),
        (
            "sktid query",
            "/demo?sv=2023-11-03&sktid=aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee&sp=r",
            "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee",
        ),
        (
            "double-encoded skoid",
            "/demo?%2573%256b%256f%2569%2564=11111111-2222-3333-4444-555555555555",
            "11111111-2222-3333-4444-555555555555",
        ),
        (
            "sktid JSON",
            r#"{"sktid": "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"}"#,
            "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee",
        ),
        (
            "SignedOid XML",
            "<UserDelegationKey><SignedOid>11111111-2222-3333-4444-555555555555</SignedOid></UserDelegationKey>",
            "11111111-2222-3333-4444-555555555555",
        ),
        (
            "SignedTid XML",
            "<UserDelegationKey><SignedTid>aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee</SignedTid></UserDelegationKey>",
            "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee",
        ),
        // 2. Double- and triple-percent-encoded sig (and excessive nested encoding).
        (
            "double-encoded sig name",
            "/demo?%2573%2569%2567=double-sig-secret&comp=list",
            "double-sig-secret",
        ),
        (
            "double-encoded sig separator",
            "/demo?sig%253Ddouble-eq-secret",
            "double-eq-secret",
        ),
        (
            "triple-encoded sig",
            "/demo?%252573%252569%252567=triple-sig-secret",
            "triple-sig-secret",
        ),
        (
            "excessive nested encoding",
            "/demo?%2525252525252525252573ig=deep-sig-secret",
            "deep-sig-secret",
        ),
        // 3. Bare base64 account keys (64-byte / 88-char `==`, synthetic 88-char, 32-byte 44-char `=`, unpadded 86-char, percent-encoded).
        (
            "88-char standard base64 key",
            "K7gNU3sdo+OL0wNhqoVWhr3g6s1xYv72ol/pe/UnolsK7gNU3sdo+OL0wNhqoVWhr3g6s1xYv72ol/pe/Unolw==",
            "K7gNU3sdo",
        ),
        (
            "88-char synthetic base64 key",
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA==",
            "AAAAAAAA",
        ),
        (
            "88-char key inside URL path",
            "/accounts/K7gNU3sdo+OL0wNhqoVWhr3g6s1xYv72ol/pe/UnolsK7gNU3sdo+OL0wNhqoVWhr3g6s1xYv72ol/pe/Unolw==",
            "K7gNU3sdo",
        ),
        (
            "88-char percent-encoded key",
            "K7gNU3sdo%2BOL0wNhqoVWhr3g6s1xYv72ol%2Fpe%2FUnolsK7gNU3sdo%2BOL0wNhqoVWhr3g6s1xYv72ol%2Fpe%2FUnolw%3D%3D",
            "K7gNU3sdo",
        ),
        (
            "44-char 32-byte high-entropy key",
            "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=",
            "MDEyMzQ1",
        ),
        (
            "86-char unpadded URL-safe key",
            "K7gNU3sdo-OL0wNhqoVWhr3g6s1xYv72ol_pe_UnolsK7gNU3sdo-OL0wNhqoVWhr3g6s1xYv72ol_pe_Unolw",
            "K7gNU3sdo",
        ),
        // 4. Real Azure account hostnames.
        (
            "blob host",
            "https://prodacct.blob.core.windows.net/container/blob",
            "prodacct",
        ),
        (
            "dfs host",
            "https://prodacct.dfs.core.windows.net/fs/path",
            "prodacct",
        ),
        (
            "file host",
            "https://prodacct.file.core.windows.net/share/doc",
            "prodacct",
        ),
        (
            "queue host",
            "https://prodacct.queue.core.windows.net/q/messages",
            "prodacct",
        ),
        (
            "table host",
            "https://prodacct.table.core.windows.net/Entities",
            "prodacct",
        ),
        (
            "vault host",
            "https://prodvault.vault.azure.net/secrets/demo",
            "prodvault",
        ),
        (
            "acr host",
            "prodreg.azurecr.io/v2/repo/manifests/latest",
            "prodreg",
        ),
        (
            "servicebus host",
            "prodns.servicebus.windows.net/topic/messages",
            "prodns",
        ),
        (
            "usgov host",
            "https://govacct.blob.core.usgovcloudapi.net/c/b",
            "govacct",
        ),
        // 5. x-ms-copy-source-authorization in free text.
        (
            "copy source auth text",
            "x-ms-copy-source-authorization: opaque-copy-credential",
            "opaque-copy-credential",
        ),
    ] {
        let mut cassette = example();
        cassette.exchanges[0].request.target = value.into();
        let bytes = cassette.sanitized_json(&policy).unwrap();
        let decoded = Cassette::from_json(&bytes[..]).unwrap();
        assert_eq!(decoded.exchanges[0].request.target, "REDACTED", "{label}");
        assert!(
            !String::from_utf8(bytes).unwrap().contains(needle),
            "{label} leaked {needle}"
        );
    }

    // x-ms-copy-source-authorization header is always scrubbed even for opaque benign values,
    // while loopback hosts, synthetic domains, UUIDs, and 16-byte Content-MD5 stay intact.
    let mut cassette = example();
    cassette.exchanges[0].request.headers.insert(
        "x-ms-copy-source-authorization".into(),
        "opaque-value-without-scheme".into(),
    );
    cassette.exchanges[0]
        .request
        .headers
        .insert("host".into(), "prodacct.blob.core.windows.net".into());
    cassette.exchanges[0]
        .response
        .headers
        .insert("content-md5".into(), "1B2M2Y8AsgTpgAmY7PhCfg==".into());
    cassette.exchanges[0]
        .response
        .headers
        .insert("x-origin".into(), "http://127.0.0.1:10000/demo".into());
    let bytes = cassette.sanitized_json(&policy).unwrap();
    let decoded = Cassette::from_json(&bytes[..]).unwrap();
    assert_eq!(
        decoded.exchanges[0].request.headers["x-ms-copy-source-authorization"],
        "REDACTED"
    );
    assert_eq!(decoded.exchanges[0].request.headers["host"], "REDACTED");
    assert_eq!(
        decoded.exchanges[0].response.headers["content-md5"],
        "1B2M2Y8AsgTpgAmY7PhCfg=="
    );
    assert_eq!(
        decoded.exchanges[0].response.headers["x-origin"],
        "http://127.0.0.1:10000/demo"
    );
    let raw = String::from_utf8(bytes).unwrap();
    assert!(!raw.contains("opaque-value-without-scheme"));
    assert!(!raw.contains("prodacct"));
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct DemoProjection {
    step: String,
    status: u16,
    note: String,
    #[serde(default)]
    headers: BTreeMap<String, String>,
}

#[test]
#[expect(
    clippy::disallowed_methods,
    reason = "names a unique scratch directory under the host's temporary directory"
)]
fn projected_cassette_round_trips_bounds_size_and_refuses_unprojected_secrets() {
    let scope = Scope {
        service: "demo".into(),
        operation: "Read".into(),
        api_version: "2026-01-01".into(),
    };
    let clean = ProjectedCassette::new(
        RecordingSource::Synthetic,
        scope.clone(),
        "test-client".into(),
        "1.0".into(),
        vec![DemoProjection {
            step: "head".into(),
            status: 200,
            note: "matches".into(),
            headers: BTreeMap::from([("content-type".into(), "text/plain".into())]),
        }],
    );
    assert_eq!(clean.schema_version, PROJECTED_SCHEMA_VERSION);
    let bytes = clean.to_json(&["my-confidential-token"]).unwrap();
    let round_tripped = ProjectedCassette::<DemoProjection>::from_json(&bytes[..]).unwrap();
    assert_eq!(round_tripped, clean);

    // Reject unknown fields without echoing secret field names.
    let unknown = r#"{"schema_version":1,"source":"synthetic","scope":{"service":"demo","operation":"Read","api_version":"2026-01-01"},"sdk_name":"c","sdk_version":"1","exchanges":[],"raw_secret_field":"nope"}"#;
    let err = ProjectedCassette::<DemoProjection>::from_json(unknown.as_bytes())
        .err()
        .unwrap();
    assert!(!err.to_string().contains("raw_secret_field"));

    // Reject unsupported schema versions.
    let bad_version = r#"{"schema_version":99,"source":"synthetic","scope":{"service":"demo","operation":"Read","api_version":"2026-01-01"},"sdk_name":"c","sdk_version":"1","exchanges":[]}"#;
    assert!(matches!(
        ProjectedCassette::<DemoProjection>::from_json(bad_version.as_bytes()),
        Err(CassetteError::UnsupportedSchemaVersion)
    ));

    // Reject oversized fixtures on read and write.
    let too_large = vec![b' '; MAX_CASSETTE_BYTES + 1];
    assert!(matches!(
        ProjectedCassette::<DemoProjection>::from_json(&too_large[..]),
        Err(CassetteError::TooLarge)
    ));
    let huge = ProjectedCassette::new(
        RecordingSource::Synthetic,
        scope.clone(),
        "test-client".into(),
        "1.0".into(),
        vec![DemoProjection {
            step: "head".into(),
            status: 200,
            note: "a".repeat(MAX_CASSETTE_BYTES),
            headers: BTreeMap::new(),
        }],
    );
    assert!(matches!(huge.to_json(&[]), Err(CassetteError::TooLarge)));

    // Refuse raw unprojected secrets in exchange fields or map headers.
    for leaky in [
        DemoProjection {
            step: "s".into(),
            status: 200,
            note: "/p?skoid=11111111-2222-3333-4444-555555555555".into(),
            headers: BTreeMap::new(),
        },
        DemoProjection {
            step: "s".into(),
            status: 200,
            note: "/p?%2573%2569%2567=secret".into(),
            headers: BTreeMap::new(),
        },
        DemoProjection {
            step: "s".into(),
            status: 200,
            note: "https://prodacct.blob.core.windows.net/c/b".into(),
            headers: BTreeMap::new(),
        },
        DemoProjection {
            step: "s".into(),
            status: 200,
            note: "K7gNU3sdo+OL0wNhqoVWhr3g6s1xYv72ol/pe/UnolsK7gNU3sdo+OL0wNhqoVWhr3g6s1xYv72ol/pe/Unolw==".into(),
            headers: BTreeMap::new(),
        },
        DemoProjection {
            step: "s".into(),
            status: 200,
            note: "contains my-confidential-token".into(),
            headers: BTreeMap::new(),
        },
        DemoProjection {
            step: "s".into(),
            status: 200,
            note: "ok".into(),
            headers: BTreeMap::from([(
                "x-ms-copy-source-authorization".into(),
                "opaque-value".into(),
            )]),
        },
    ] {
        let cassette = ProjectedCassette::new(
            RecordingSource::Synthetic,
            scope.clone(),
            "test-client".into(),
            "1.0".into(),
            vec![leaky],
        );
        assert!(matches!(
            cassette.to_json(&["my-confidential-token"]),
            Err(CassetteError::UnprojectedSecret)
        ));
    }

    // Disk write refuses without creating file on secret, writes once, and never overwrites.
    let root = std::env::temp_dir();
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = root.join(format!(
        "azuniverse-projected-{}-{nonce}",
        std::process::id()
    ));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("projected.json");
    let bad = ProjectedCassette::new(
        RecordingSource::Live,
        scope,
        "test-client".into(),
        "1.0".into(),
        vec![DemoProjection {
            step: "bad".into(),
            status: 403,
            note: "https://acct.vault.azure.net/secrets/x".into(),
            headers: BTreeMap::new(),
        }],
    );
    let rejected = bad.write(&path, &[]);
    let missing = !path.exists();
    let written = clean.write(&path, &[]);
    let duplicate = clean.write(&path, &[]);
    let loaded = ProjectedCassette::<DemoProjection>::read(&path);
    fs::remove_dir_all(&dir).unwrap();
    assert!(matches!(rejected, Err(CassetteError::UnprojectedSecret)) && missing);
    written.unwrap();
    assert!(
        matches!(duplicate, Err(CassetteError::Io(error)) if error.kind() == std::io::ErrorKind::AlreadyExists)
    );
    assert_eq!(loaded.unwrap(), clean);
}

#[test]
fn structural_comparison_checks_shape_and_verifier_without_echoing_values() {
    let mut expected = example();
    let mut actual = example();
    for (name, left, right) in [
        (
            "request-id",
            "6ba7b8109dad4d8080b400c04fd430c8",
            "6ba7b810-9dad-4d80-80b4-00c04fd430c9",
        ),
        ("etag", "\"first\"", "\"second\""),
        (
            "date",
            "Sun, 06 Nov 1994 08:49:37 GMT",
            "Mon, 07 Nov 1994 08:49:37 GMT",
        ),
        (
            "modified",
            "2024-02-29T12:00:00Z",
            "2025-03-01T04:05:06.123+01:00",
        ),
        ("signature", "abc1", "abc2"),
    ] {
        expected.exchanges[0]
            .response
            .headers
            .insert(name.into(), left.into());
        actual.exchanges[0]
            .response
            .headers
            .insert(name.into(), right.into());
    }
    let verifier = |exchange: &Exchange, value: &str| {
        exchange.response.status == 200 && value.starts_with("abc")
    };
    let rules = [
        FieldRule {
            pointer: "/response/headers/request-id",
            matcher: Matcher::RequestId,
        },
        FieldRule {
            pointer: "/response/headers/etag",
            matcher: Matcher::ETag,
        },
        FieldRule {
            pointer: "/response/headers/date",
            matcher: Matcher::Rfc1123,
        },
        FieldRule {
            pointer: "/response/headers/modified",
            matcher: Matcher::Rfc3339,
        },
        FieldRule {
            pointer: "/response/headers/signature",
            matcher: Matcher::Signature {
                encoded_len: 4,
                verify: &verifier,
            },
        },
    ];
    actual.exchanges[0].timing.elapsed_ms = 87;
    assert!(compare(&expected, &actual, &rules).is_match());
    assert!(!compare(&expected, &actual, &[]).is_match());
    let response = &mut actual.exchanges[0].response;
    response.headers.insert("request-id".into(), "0".repeat(32));
    response.headers.insert("etag".into(), "W/\"other\"".into());
    response
        .headers
        .insert("date".into(), "Mon, 06 Nov 1994 08:49:37 GMT".into());
    response
        .headers
        .insert("modified".into(), "2025-02-29T00:00:00Z".into());
    response.headers.insert("signature".into(), "nope".into());
    response.body = Some("private-diff-value".into());
    let report = compare(&expected, &actual, &rules);
    for (name, kind) in [
        ("request-id", DifferenceKind::InvalidActual),
        ("etag", DifferenceKind::Changed),
        ("date", DifferenceKind::InvalidActual),
        ("modified", DifferenceKind::InvalidActual),
        ("signature", DifferenceKind::InvalidActual),
    ] {
        assert!(
            report
                .differences
                .iter()
                .any(|d| d.exchange == Some(0) && d.field.ends_with(name) && d.kind == kind)
        );
    }
    assert!(
        report
            .differences
            .iter()
            .any(|d| d.field == "/response/body")
    );
    assert!(
        !serde_json::to_string(&report)
            .unwrap()
            .contains("private-diff-value")
    );
    actual.exchanges.clear();
    assert_eq!(
        compare(&expected, &actual, &rules).differences[0].kind,
        DifferenceKind::ExchangeCount {
            expected: 1,
            actual: 0
        }
    );
}

#[test]
fn exact_requires_nonempty_verified_live_replay_for_same_scope() {
    let mut live = example();
    let mut replay = example();
    let scope = live.scope.clone();
    let mut table = ConformanceTable::default();
    assert!(matches!(
        table.insert(scope.clone(), OperationState::Exact, String::new(), None),
        Err(ConformanceError::LiveEvidenceRequired)
    ));
    assert!(matches!(
        VerifiedLiveEvidence::verify("public-fixture", &live, &replay, &[], |_, _| true),
        Err(ConformanceError::LiveEvidenceRequired)
    ));
    live.source = RecordingSource::Live;
    assert!(matches!(
        VerifiedLiveEvidence::verify("public-fixture", &live, &replay, &[], |_, _| false),
        Err(ConformanceError::UnverifiedEvidence)
    ));
    replay.exchanges[0].response.status = 404;
    assert!(matches!(
        VerifiedLiveEvidence::verify("public-fixture", &live, &replay, &[], |_, _| true),
        Err(ConformanceError::ReplayMismatch(_))
    ));
    replay.exchanges[0].response.status = 200;
    let evidence = VerifiedLiveEvidence::verify(
        "public-fixture",
        &live,
        &replay,
        &[],
        |reference, cassette| reference == "public-fixture" && cassette.scope == scope,
    )
    .unwrap();
    let other = Scope {
        api_version: "2027-01-01".into(),
        ..scope.clone()
    };
    assert!(matches!(
        table.insert(other, OperationState::Exact, String::new(), Some(&evidence)),
        Err(ConformanceError::LiveEvidenceRequired)
    ));
    table
        .insert(
            scope.clone(),
            OperationState::Exact,
            "A | B\n<note>".into(),
            Some(&evidence),
        )
        .unwrap();
    assert!(matches!(
        table.insert(
            scope.clone(),
            OperationState::Compatible,
            String::new(),
            None
        ),
        Err(ConformanceError::DuplicateScope)
    ));
    live.exchanges.clear();
    assert!(matches!(
        VerifiedLiveEvidence::verify("public-fixture", &live, &replay, &[], |_, _| true),
        Err(ConformanceError::EmptyEvidence)
    ));
    for (operation, state) in [
        ("Update", OperationState::Compatible),
        ("List", OperationState::KnownDifference),
        ("Delete", OperationState::Unsupported),
        ("Create", OperationState::NotApplicable),
    ] {
        table
            .insert(
                Scope {
                    operation: operation.into(),
                    ..scope.clone()
                },
                state,
                String::new(),
                None,
            )
            .unwrap();
    }
    let mut json = Vec::new();
    table.write_json(&mut json).unwrap();
    let rows: serde_json::Value = serde_json::from_slice(&json).unwrap();
    assert_eq!(rows[0]["state"], "not-applicable");
    assert_eq!(rows[1]["state"], "unsupported");
    assert_eq!(rows[2]["state"], "known-difference");
    assert_eq!(rows[3]["state"], "exact");
    assert_eq!(rows[3]["matched_exchanges"], 1);
    assert_eq!(rows[4]["state"], "compatible");
    let mut markdown = Vec::new();
    table.write_markdown(&mut markdown).unwrap();
    let markdown = String::from_utf8(markdown).unwrap();
    assert!(markdown.contains(
        "| demo | Read | 2026-01-01 | exact | A \\| B &lt;note&gt; | public-fixture (1 matched) |"
    ));
}
