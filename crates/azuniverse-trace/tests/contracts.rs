#![allow(clippy::unwrap_used)]

use std::time::{Duration, UNIX_EPOCH};

use azuniverse_trace::{
    ClientRequestId, ClientRequestIdError, Filter, FilterQueryError, MAX_ENTRIES, MAX_TEXT,
    Redactor, RequestId, RequestIdError, RequestLog, RequestLogError, Seen, StatusMatch,
    Traceparent, TraceparentError,
};

#[test]
fn configured_secrets_are_masked_in_raw_base64_and_url_forms() {
    let redactor = Redactor::new([&b"demo-test/"[..], &b"\xff\xe0"[..], &b""[..]]);
    for text in [
        "demo-test/",
        "ZGVtby10ZXN0Lw==",
        "demo-test%2f",
        "%64emo%2Dtest%2F",
        "ZGVtby10ZXN0Lw%3d%3D",
        "/+A=",
        "%2f%2BA%3d",
        "%FF%E0",
    ] {
        assert_eq!(
            redactor.text(&format!("value [{text}]")),
            "value [REDACTED]"
        );
    }
    assert_eq!(redactor.text("DEMO-test/"), "DEMO-test/");
    let debug = format!("{redactor:?}");
    assert!(!debug.contains("demo-test/") && !debug.contains("ZGVtby10ZXN0Lw"));
}

#[test]
fn masks_a_generated_admin_token_and_an_explicit_admin_token_field() {
    let redactor = Redactor::default();
    let token = format!("azadm_{}", "ab".repeat(32));
    assert_eq!(
        redactor.text(&format!("value [{token}]")),
        "value [REDACTED]"
    );
    assert_eq!(
        redactor.text(r#"{"admin_token":"operator-provisioned", "note":"public"}"#),
        r#"{"admin_token":"REDACTED", "note":"public"}"#
    );
}

#[test]
fn masks_builtin_and_extra_names_without_redacting_longer_names() {
    let redactor = Redactor::default().masking(["CacheBust", ""]);
    for name in [
        "sig",
        "SIGNATURE",
        "sas",
        "sastoken",
        "token",
        "access_token",
        "accountkey",
        "key",
        "popreceipt",
        "x-ms-encryption-key",
        "cache%62ust",
        "%73%69%67",
    ] {
        assert_eq!(
            redactor.query(&format!("{name}=synthetic&design=public")),
            format!("{name}=REDACTED&design=public")
        );
    }
    assert_eq!(
        redactor.text("GET /route?design=public&%53ig=synthetic&x=1"),
        "GET /route?design=public&%53ig=REDACTED&x=1"
    );
    assert_eq!(
        redactor.text("design=public x-ms-encryption-key-sha256=public %not=public sig="),
        "design=public x-ms-encryption-key-sha256=public %not=public sig=REDACTED"
    );
    assert_eq!(
        redactor.text(r#"{"token": "synthetic \" example", "note": "public"}"#),
        r#"{"token": "REDACTED", "note": "public"}"#
    );
    assert_eq!(redactor.text("token:   "), "token:   REDACTED");
    assert_eq!(
        redactor.query("token=some synthetic text&note=public"),
        "token=REDACTED&note=public"
    );

    // Percent-prefixed sensitive names must not be suppressed by the name boundary check,
    // while percent-encoded name bytes remain recognized.
    for input in [
        "%token=SECRET",
        "%access_token:SECRET",
        "%sig=SECRET",
        "%73ig=SECRET",
        "pop%72eceipt=SECRET",
        "foo%token=SECRET",
    ] {
        let masked_text = redactor.text(input);
        assert!(
            !masked_text.contains("SECRET"),
            "text({input:?}) -> {masked_text:?}"
        );
        assert!(
            masked_text.ends_with("REDACTED"),
            "text({input:?}) -> {masked_text:?}"
        );
        let masked_query = redactor.query(input);
        assert!(
            !masked_query.contains("SECRET"),
            "query({input:?}) -> {masked_query:?}"
        );
        assert!(
            masked_query.ends_with("REDACTED"),
            "query({input:?}) -> {masked_query:?}"
        );
    }
    assert_eq!(redactor.text("x%73ig=public"), "x%73ig=public");
}

#[test]
fn masks_schemes_and_overlapping_credentials() {
    let redactor = Redactor::new([&b"sig"[..], &b"test&tail"[..], &b"aaa"[..]]);
    for (scheme, credential) in [
        ("Bearer", "sample.token.value"),
        ("sHaReDkEy", "sample:credential"),
        ("SharedKeyLite", "sample:credential"),
    ] {
        assert_eq!(
            redactor.text(&format!("Authorization:\t{scheme}\t {credential}")),
            format!("Authorization:\t{scheme}\t REDACTED")
        );
    }
    assert_eq!(
        redactor.text("sig=test&tail&note=public"),
        "REDACTED=REDACTED&note=public"
    );
    assert_eq!(redactor.text("aaaaa"), "REDACTED");
    assert_eq!(redactor.text("reBearer public"), "reBearer public");
    assert_eq!(redactor.text("token=Bearer synthetic"), "token=REDACTED");
}

#[test]
fn scheme_credentials_do_not_stop_early_at_xml_or_query_delimiters() {
    let redactor = Redactor::default();
    for (input, expected) in [
        ("SharedKey <SECRET", "SharedKey REDACTED"),
        ("SharedKey >SECRET", "SharedKey REDACTED"),
        ("SharedKey &SECRET", "SharedKey REDACTED"),
        ("Bearer a&b<c>d rest", "Bearer REDACTED rest"),
        ("SharedKeyLite <a&b>c", "SharedKeyLite REDACTED"),
        (
            r#"{"authorization": "SharedKey <SECRET>"}"#,
            r#"{"authorization": "SharedKey REDACTED"}"#,
        ),
        (
            "Authorization: SharedKey devstoreaccount1:c2ln&part<tag>end rest",
            "Authorization: SharedKey REDACTED rest",
        ),
    ] {
        let actual = redactor.text(input);
        assert_eq!(actual, expected, "{input}");
        assert!(!actual.contains("SECRET"), "{input} -> {actual}");
    }
}

#[test]
fn chained_schemes_and_combinatorial_matrix_never_expose_credentials() {
    let redactor = Redactor::new([&b"0123456789abcdef+/="[..]]).masking(["cachebust"]);
    for (input, expected) in [
        ("bearer\tSharedKey SECRET", "bearer\tREDACTED"),
        ("SharedKey Bearer SECRET", "SharedKey REDACTED"),
        (
            "SharedKeyLite\tBearer  SharedKey SECRET rest",
            "SharedKeyLite\tREDACTED rest",
        ),
        ("bearer\tSharedKey <SECRET&tail>", "bearer\tREDACTED"),
        (r#"bearer	SharedKey "SECRET" rest"#, "bearer\tREDACTED rest"),
        ("bearer\tsig: SECRET rest", "bearer\tREDACTED rest"),
        ("sig=bearer\tSharedKey SECRET", "sig=REDACTED"),
        ("token=SharedKey Bearer <SECRET>", "token=REDACTED"),
        ("accountkey= :-SharedKeyLite SECRET", "accountkey= REDACTED"),
        ("sig\t=cachebust:\tSECRET", "sig\t=REDACTED"),
        ("pop%72eceipt=%bearer SECRET", "pop%72eceipt=REDACTED"),
        ("Bearer foo:sig: SECRET", "Bearer REDACTED"),
        ("SharedKey <token: SECRET", "SharedKey REDACTED"),
        ("bearer\tsig: <SECRET>", "bearer\tREDACTED"),
        (
            "accountkey= :-SharedKeyLite foo:token: bar-Bearer SECRET rest",
            "accountkey= REDACTED rest",
        ),
        (
            r#"{"token": "my bearer ", "note": "public"}"#,
            r#"{"token": "REDACTED", "note": "public"}"#,
        ),
    ] {
        let actual = redactor.text(input);
        assert_eq!(actual, expected, "{input}");
        assert!(!actual.contains("SECRET"), "{input} -> {actual}");
        assert_eq!(redactor.text(&actual), actual, "idempotence: {input}");
    }

    for input in [
        "accountkey= :-SharedKeyLite SECRET",
        "sig\t=cachebust:\tSECRET",
        "pop%72eceipt=%bearer SECRET",
        "sig=foo bearer &SECRET",
        "sig=foo bearer &SECRET rest&next=1",
        "sig=foo bearer a&SECRET",
        "Bearer a&sig=foo bar&x=1",
    ] {
        let actual = redactor.query(input);
        assert!(!actual.contains("SECRET"), "query({input:?}) -> {actual:?}");
        assert!(
            !actual.contains("foo bar"),
            "query({input:?}) -> {actual:?}"
        );
        assert_eq!(
            redactor.query(&actual),
            actual,
            "query idempotence: {input}"
        );
    }

    // Long chains must stay iterative and never leak the trailing credential.
    let deep = format!("{}SECRET", "bearer\t".repeat(500));
    let actual = redactor.text(&deep);
    assert!(!actual.contains("SECRET"));
    assert_eq!(actual, "bearer\tREDACTED");

    // Combinatorial matrix: schemes x separators x delimiters x casing.
    let schemes = [
        "bearer",
        "Bearer",
        "SHAREDKEY",
        "sHaReDkEy",
        "SharedKeyLite",
    ];
    let separators = [" ", "\t", "  ", "\t "];
    let payloads = [
        "SECRET_TOKEN",
        "<SECRET_TOKEN",
        ">SECRET_TOKEN",
        "&SECRET_TOKEN",
        "a&SECRET_TOKEN<b",
        "\"SECRET_TOKEN\"",
        "'SECRET_TOKEN'",
    ];
    for first in schemes {
        for second in schemes {
            for sep1 in separators {
                for sep2 in separators {
                    for payload in payloads {
                        let input = format!("hdr {first}{sep1}{second}{sep2}{payload} tail");
                        let masked = redactor.text(&input);
                        assert!(
                            !masked.contains("SECRET_TOKEN"),
                            "leaked in text({input:?}) -> {masked:?}"
                        );
                        assert!(
                            masked.ends_with(" tail"),
                            "over-masked tail in {input:?} -> {masked:?}"
                        );
                    }
                }
            }
        }
    }

    // Query strings, embedded credentials, and base64/percent-encoded literals.
    let query =
        "sv=2023-11-03&sig=abc%2B%2F%3D&comp=list&pop%72eceipt=cG9w&x-ms-encryption-key=cpk";
    assert_eq!(
        redactor.query(query),
        "sv=2023-11-03&sig=REDACTED&comp=list&pop%72eceipt=REDACTED&x-ms-encryption-key=REDACTED"
    );
    let b64 = "MDEyMzQ1Njc4OWFiY2RlZisvPQ==";
    let pct = "MDEyMzQ1Njc4OWFiY2RlZisvPQ%3D%3D";
    assert_eq!(
        redactor.text(&format!(
            "raw {b64} pct {pct} url https://x/y?sv=1&sig=abc&sr=b"
        )),
        "raw REDACTED pct REDACTED url https://x/y?sv=1&sig=REDACTED&sr=b"
    );
}

#[test]
fn request_and_client_ids_validate_their_distinct_wire_contracts() {
    let id = RequestId::new_v4();
    let wire = id.to_string();
    assert_eq!(wire.len(), 32);
    assert_eq!(wire.as_bytes()[12], b'4');
    assert_eq!(wire.parse(), Ok(id));
    assert_eq!(
        "6ba7b810-9dad-4d80-80b4-00c04fd430c8"
            .parse::<RequestId>()
            .unwrap()
            .to_string(),
        "6ba7b8109dad4d8080b400c04fd430c8"
    );
    assert_eq!(
        "not-a-uuid".parse::<RequestId>(),
        Err(RequestIdError::InvalidUuid)
    );
    assert_eq!(
        "0".repeat(32).parse::<RequestId>(),
        Err(RequestIdError::NilUuid)
    );

    let client = "Test-Client 01".parse::<ClientRequestId>().unwrap();
    assert_eq!(client.as_str(), "Test-Client 01");
    assert_eq!(
        "".parse::<ClientRequestId>(),
        Err(ClientRequestIdError::Empty)
    );
    for input in [
        " stray",
        "stray ",
        "line\r\nbreak",
        "tab\tinside",
        "caf\u{e9}",
    ] {
        assert_eq!(
            input.parse::<ClientRequestId>(),
            Err(ClientRequestIdError::InvalidHeaderValue)
        );
    }
    let max = "x".repeat(ClientRequestId::MAX_LEN);
    assert_eq!(max.parse::<ClientRequestId>().unwrap().as_str(), max);
    assert_eq!(
        (max + "x").parse::<ClientRequestId>(),
        Err(ClientRequestIdError::TooLong)
    );
}

#[test]
fn traceparent_round_trips_and_propagates_only_the_trace_and_flags() {
    let wire = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-81";
    let remote = wire.parse::<Traceparent>().unwrap();
    assert_eq!(remote.to_string(), wire);
    for parent in [remote, Traceparent::new_root(0x81)] {
        let child = parent.child();
        assert_eq!(child.trace_id(), parent.trace_id());
        assert_ne!(child.parent_id(), parent.parent_id());
        assert_eq!(child.flags(), 0x81);
        assert_eq!(child.to_string().parse(), Ok(child));
    }
}

#[test]
fn traceparent_rejects_bad_versions_shape_hex_and_zero_ids() {
    let trace = "4bf92f3577b34da6a3ce929d0e0e4736";
    let span = "00f067aa0ba902b7";
    for (version, trace, span, flags, error) in [
        (
            "01",
            trace,
            span,
            "01",
            TraceparentError::UnsupportedVersion,
        ),
        (
            "ff",
            trace,
            span,
            "01",
            TraceparentError::UnsupportedVersion,
        ),
        ("0", trace, span, "01", TraceparentError::InvalidFormat),
        (
            "00",
            "00000000000000000000000000000000",
            span,
            "00",
            TraceparentError::ZeroTraceId,
        ),
        (
            "00",
            trace,
            "0000000000000000",
            "00",
            TraceparentError::ZeroParentId,
        ),
        (
            "00",
            trace,
            "00f067aa0ba902B7",
            "00",
            TraceparentError::InvalidFormat,
        ),
        (
            "00",
            trace,
            "00f067aa0ba902g7",
            "00",
            TraceparentError::InvalidFormat,
        ),
        ("00", trace, span, "0A", TraceparentError::InvalidFormat),
        (
            "00",
            trace,
            span,
            "00-extra",
            TraceparentError::InvalidFormat,
        ),
        ("00", trace, span, "", TraceparentError::InvalidFormat),
    ] {
        assert_eq!(
            format!("{version}-{trace}-{span}-{flags}").parse::<Traceparent>(),
            Err(error)
        );
    }
}

fn seen() -> Seen<'static> {
    Seen {
        service: "sample",
        operation: "Read",
        method: "GET",
        path: "/records/one",
        query: "",
        request_id: "example-id",
        client_request_id: "",
        status: 200,
        error_code: "",
        elapsed: Duration::from_micros(1_250),
    }
}

#[test]
fn fifo_evicts_at_the_actual_ceiling_without_reusing_sequences() {
    assert!(matches!(
        RequestLog::new(MAX_ENTRIES + 1, Redactor::default()),
        Err(RequestLogError::CapacityExceeded)
    ));
    let disabled = RequestLog::new(0, Redactor::default()).unwrap();
    assert_eq!(disabled.record(&seen(), UNIX_EPOCH), Ok(None));
    assert_eq!(disabled.read(&Filter::default()).unwrap().recorded, 0);

    let log = RequestLog::new(MAX_ENTRIES, Redactor::default()).unwrap();
    for sequence in 1..=MAX_ENTRIES as u64 + 2 {
        assert_eq!(log.record(&seen(), UNIX_EPOCH), Ok(Some(sequence)));
    }
    let report = log
        .read(&Filter {
            limit: usize::MAX,
            ..Filter::default()
        })
        .unwrap();
    assert_eq!(report.recorded, MAX_ENTRIES as u64 + 2);
    assert_eq!(report.evicted, 2);
    assert_eq!(report.returned, MAX_ENTRIES);
    assert!(
        report
            .requests
            .iter()
            .map(|entry| entry.sequence)
            .eq((3..=report.recorded).rev())
    );
}

#[test]
fn redacts_every_text_field_before_clipping_or_exporting() {
    let log = RequestLog::new(1, Redactor::new([&b"demo-test/"[..]]).masking(["opaque"])).unwrap();
    assert_eq!(log.capacity(), 1);
    let prefix = "\u{e9}".repeat(MAX_TEXT - 5);
    let path = format!("{prefix}/?%73ig=example-signature&note=public");
    let request = Seen {
        service: "Bearer example-service",
        operation: "x-ms-encryption-key: example-operation",
        method: "opaque=example-method",
        path: &path,
        query: "sastoken=example-query&view=public",
        request_id: "demo-test/",
        client_request_id: "demo-test%2F",
        error_code: "SharedKeyLite sample:example-error",
        ..seen()
    };
    log.record(&request, UNIX_EPOCH).unwrap();
    let raw_filter = Filter {
        request_id: Some(request.request_id),
        ..Filter::default()
    };
    assert_eq!(log.read(&raw_filter).unwrap().returned, 0);
    let filtered = Filter {
        request_id: Some("REDACTED"),
        ..Filter::default()
    };
    let report = log.read(&filtered).unwrap();
    let json = serde_json::to_value(report).unwrap();
    let entry = &json["requests"][0];
    assert_eq!(entry["service"], "Bearer REDACTED");
    assert_eq!(entry["operation"], "x-ms-encryption-key: REDACTED");
    assert_eq!(entry["method"], "opaque=REDACTED");
    assert_eq!(entry["query"], "sastoken=REDACTED&view=public");
    assert_eq!(entry["request_id"], "REDACTED");
    assert_eq!(entry["client_request_id"], "REDACTED");
    assert_eq!(entry["error_code"], "SharedKeyLite REDACTED");
    assert_eq!(entry["duration_ms"], 1.25);
    let path = entry["path"].as_str().unwrap();
    assert!(path.starts_with(&prefix) && path.ends_with("..."));
    assert_eq!(path.chars().count(), MAX_TEXT + 3);
    assert!(!json.to_string().contains("example-"));

    for (source, expected) in [
        ("x".repeat(MAX_TEXT), "x".repeat(MAX_TEXT)),
        (
            "x".repeat(MAX_TEXT + 1),
            format!("{}...", "x".repeat(MAX_TEXT)),
        ),
        ("\u{e9}".repeat(MAX_TEXT), "\u{e9}".repeat(MAX_TEXT)),
        (
            "\u{e9}".repeat(MAX_TEXT + 1),
            format!("{}...", "\u{e9}".repeat(MAX_TEXT)),
        ),
        (
            "\u{1f980}".repeat(MAX_TEXT + 5),
            format!("{}...", "\u{1f980}".repeat(MAX_TEXT)),
        ),
    ] {
        log.record(
            &Seen {
                path: &source,
                ..seen()
            },
            UNIX_EPOCH,
        )
        .unwrap();
        assert_eq!(
            log.read(&Filter::default()).unwrap().requests[0].path,
            expected
        );
    }

    let path = format!("{}demo-test/", "x".repeat(MAX_TEXT - 4));
    log.record(
        &Seen {
            path: &path,
            ..seen()
        },
        UNIX_EPOCH,
    )
    .unwrap();
    let report = log.read(&Filter::default()).unwrap();
    assert_eq!(
        report.requests[0].path,
        format!("{}REDA...", "x".repeat(MAX_TEXT - 4))
    );
    assert!(!report.requests[0].path.contains("demo-test/"));
    let entry = serde_json::to_value(&report.requests[0]).unwrap();
    assert!(entry.get("client_request_id").is_none() && entry.get("query").is_none());
}

#[test]
fn applies_all_filters_before_limiting_newest_first_results() {
    let log = RequestLog::new(10, Redactor::default()).unwrap();
    for request in [
        seen(),
        seen(),
        Seen {
            service: "other",
            ..seen()
        },
        seen(),
        Seen {
            status: 500,
            ..seen()
        },
        Seen {
            path: "/status",
            ..seen()
        },
        Seen {
            request_id: "different",
            ..seen()
        },
    ] {
        log.record(&request, UNIX_EPOCH).unwrap();
    }
    let mut filter = Filter {
        service: Some("SAMPLE"),
        status: Some(200),
        path_prefix: Some("/records/"),
        request_id: Some("example-id"),
        after_sequence: Some(1),
        limit: 2,
        ..Filter::default()
    };
    let report = log.read(&filter).unwrap();
    assert_eq!(report.recorded, 7);
    assert!(
        report
            .requests
            .iter()
            .map(|entry| entry.sequence)
            .eq([4, 2])
    );
    filter.limit = 1;
    let report = log.read(&filter).unwrap();
    assert_eq!(report.returned, 1);
    assert_eq!(report.requests[0].sequence, 4);
    filter.limit = 0;
    assert_eq!(log.read(&filter).unwrap().returned, 0);
}

#[test]
fn query_parser_supports_multi_service_and_status_classes_with_strict_validation() {
    let log = RequestLog::new(10, Redactor::default()).unwrap();
    for (service, status) in [
        ("alpha", 200),
        ("beta", 404),
        ("alpha", 404),
        ("alpha", 503),
        ("gamma", 404),
        ("beta", 302),
    ] {
        log.record(
            &Seen {
                service,
                status,
                ..seen()
            },
            UNIX_EPOCH,
        )
        .unwrap();
    }
    let allowed = ["alpha", "beta", "gamma"];
    let sequences = |raw: &str| -> Vec<u64> {
        let filter = Filter::parse_query(Some(raw), log.capacity(), Some(&allowed)).unwrap();
        log.read(&filter)
            .unwrap()
            .requests
            .iter()
            .map(|entry| entry.sequence)
            .collect()
    };
    assert_eq!(sequences("service=alpha"), [4, 3, 1]);
    assert_eq!(sequences("service=ALPHA,beta&status=404"), [3, 2]);
    assert_eq!(sequences("status=4xx"), [5, 3, 2]);
    assert_eq!(sequences("status=3XX,5xx"), [6, 4]);
    assert_eq!(sequences("status=503,200"), [4, 1]);
    assert_eq!(sequences("status=4xx&limit=2"), [5, 3]);

    // Programmatic multi-service and status-class filter without query parsing.
    let programmatic = Filter {
        services: vec!["beta".into(), "gamma".into()],
        statuses: vec![StatusMatch::Class(3), StatusMatch::Exact(404)],
        ..Filter::default()
    };
    let seqs: Vec<u64> = log
        .read(&programmatic)
        .unwrap()
        .requests
        .iter()
        .map(|entry| entry.sequence)
        .collect();
    assert_eq!(seqs, [6, 5, 2]);

    // Without an allowlist, any non-empty service name is accepted.
    let open = Filter::parse_query(Some("service=custom-a,custom-b"), 500, None).unwrap();
    assert_eq!(open.services, ["custom-a", "custom-b"]);
    assert_eq!(open.limit, 100);
    assert_eq!(Filter::parse_query(None, 10, None).unwrap().limit, 10);

    // Strict rejection of invalid, unknown, malformed, or repeated query parameters.
    let err = Filter::parse_query(Some("service=bogus"), 10, Some(&allowed)).unwrap_err();
    assert_eq!(
        err,
        FilterQueryError::InvalidService {
            value: "bogus".into(),
            allowed: vec!["alpha".into(), "beta".into(), "gamma".into()],
        }
    );
    assert_eq!(
        err.to_string(),
        "unknown service `bogus`; expected one of alpha, beta, gamma"
    );
    let err = Filter::parse_query(Some("service="), 10, None).unwrap_err();
    assert_eq!(
        err,
        FilterQueryError::InvalidService {
            value: String::new(),
            allowed: Vec::new(),
        }
    );
    assert_eq!(err.to_string(), "unknown service ``");
    assert_eq!(
        Filter::parse_query(Some("service=alpha,"), 10, Some(&allowed)),
        Err(FilterQueryError::InvalidService {
            value: String::new(),
            allowed: vec!["alpha".into(), "beta".into(), "gamma".into()],
        })
    );
    for bad_status in ["6xx", "0xx", "99", "0404", "600", "2x", ""] {
        let err = Filter::parse_query(Some(&format!("status={bad_status}")), 10, None).unwrap_err();
        assert_eq!(
            err,
            FilterQueryError::InvalidStatus(bad_status.into()),
            "{bad_status}"
        );
        assert!(err.to_string().contains("1xx to 5xx"), "{err}");
    }
    for bad_limit in ["0", "11", "x", ""] {
        assert_eq!(
            Filter::parse_query(Some(&format!("limit={bad_limit}")), 10, None),
            Err(FilterQueryError::InvalidLimit {
                value: bad_limit.into(),
                max: 10
            }),
            "{bad_limit}"
        );
    }
    assert_eq!(
        Filter::parse_query(Some("limit=1&limit=2"), 10, None),
        Err(FilterQueryError::DuplicateParameter("limit".into()))
    );
    assert_eq!(
        Filter::parse_query(Some("limit=1&%6cimit=2"), 10, None),
        Err(FilterQueryError::DuplicateParameter("limit".into()))
    );
    assert_eq!(
        Filter::parse_query(Some("since=1"), 10, None),
        Err(FilterQueryError::UnknownParameter("since".into()))
    );
    let err = Filter::parse_query(Some("limit=%FF"), 10, None).unwrap_err();
    assert_eq!(err, FilterQueryError::InvalidUtf8("%FF".into()));
    assert_eq!(err.to_string(), "query parameter `%FF` must be valid UTF-8");
    let err = Filter::parse_query(Some("%FE=1"), 10, None).unwrap_err();
    assert_eq!(err, FilterQueryError::InvalidUtf8("%FE".into()));
    assert_eq!(err.to_string(), "query parameter `%FE` must be valid UTF-8");
}

#[test]
fn record_redacted_preserves_pre_redacted_text_and_filter_accepts_is_public() {
    let disabled = RequestLog::new(0, Redactor::default()).unwrap();
    assert_eq!(disabled.record_redacted(&seen(), UNIX_EPOCH), Ok(None));

    let log = RequestLog::new(2, Redactor::default()).unwrap();
    let long_path = format!("/{}", "\u{e9}".repeat(MAX_TEXT + 4));
    let pre_redacted = Seen {
        service: "blob",
        operation: "GetBlob",
        method: "GET",
        path: &long_path,
        query: "key=REDACTED  acctBearer\t",
        request_id: "req-1",
        client_request_id: "client-1",
        status: 404,
        error_code: "BlobNotFound",
        elapsed: Duration::from_millis(3),
    };
    assert_eq!(log.record_redacted(&pre_redacted, UNIX_EPOCH), Ok(Some(1)));
    let report = log.read(&Filter::default()).unwrap();
    let entry = &report.requests[0];
    assert_eq!(entry.query, "key=REDACTED  acctBearer\t");
    assert_eq!(entry.path.chars().count(), MAX_TEXT + 3);
    assert!(entry.path.ends_with("..."));
    assert_eq!(entry.error_code.as_deref(), Some("BlobNotFound"));

    // Public Filter::accepts can evaluate entries directly.
    let matching = Filter {
        services: vec!["BLOB".into()],
        statuses: vec![StatusMatch::Class(4)],
        path_prefix: Some("/"),
        request_id: Some("req-1"),
        after_sequence: Some(0),
        ..Filter::default()
    };
    assert!(matching.accepts(entry));
    let non_matching = Filter {
        statuses: vec![StatusMatch::Class(5)],
        ..matching
    };
    assert!(!non_matching.accepts(entry));
}

#[test]
fn timestamps_are_utc_with_millisecond_precision_across_epoch_and_leap_boundaries() {
    let log = RequestLog::new(1, Redactor::default()).unwrap();
    for (time, expected) in [
        (
            UNIX_EPOCH - Duration::from_nanos(100),
            "1969-12-31T23:59:59.999Z",
        ),
        (UNIX_EPOCH, "1970-01-01T00:00:00.000Z"),
        (
            UNIX_EPOCH + Duration::from_millis(951_782_400_123),
            "2000-02-29T00:00:00.123Z",
        ),
        (
            UNIX_EPOCH + Duration::from_secs(4_107_542_400),
            "2100-03-01T00:00:00.000Z",
        ),
        (
            UNIX_EPOCH + Duration::from_millis(253_402_300_799_999),
            "9999-12-31T23:59:59.999Z",
        ),
    ] {
        log.record(&seen(), time).unwrap();
        assert_eq!(
            log.read(&Filter::default()).unwrap().requests[0].timestamp,
            expected
        );
    }
    let out_of_range = UNIX_EPOCH + Duration::from_secs(253_402_300_800);
    assert_eq!(
        log.record(&seen(), out_of_range),
        Err(RequestLogError::TimestampOutOfRange)
    );
    assert_eq!(log.read(&Filter::default()).unwrap().recorded, 5);
}
