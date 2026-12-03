#![allow(clippy::unwrap_used)]

use std::time::{Duration, UNIX_EPOCH};

use azuniverse_trace::{
    ClientRequestId, ClientRequestIdError, Filter, MAX_ENTRIES, MAX_TEXT, Redactor, RequestId,
    RequestIdError, RequestLog, RequestLogError, Seen, Traceparent, TraceparentError,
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
    let prefix = "\u{e9}".repeat(507);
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
    assert_eq!(path.len(), MAX_TEXT);
    assert!(!json.to_string().contains("example-"));

    for (source, expected) in [
        ("x".repeat(MAX_TEXT), "x".repeat(MAX_TEXT)),
        (
            "\u{e9}".repeat(MAX_TEXT),
            format!("{}...", "\u{e9}".repeat(510)),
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
    assert!(report.requests[0].path.ends_with("R..."));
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
