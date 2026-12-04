#![allow(clippy::unwrap_used)]

use std::{collections::BTreeMap, fs};

use azuniverse_testkit::{
    Cassette, CassetteError, ConformanceError, ConformanceTable, DifferenceKind, Exchange,
    FieldRule, MAX_CASSETTE_BYTES, Matcher, OperationState, RecordedRequest, RecordedResponse,
    RecordingSource, Sanitizer, Scope, Timing, VerifiedLiveEvidence, compare,
};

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
