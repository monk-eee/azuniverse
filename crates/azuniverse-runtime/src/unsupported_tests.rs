use std::error::Error;

use hyper::header::HeaderName;

use super::*;

type TestResult = Result<(), Box<dyn Error>>;

const GET_SECRET: OperationId =
    OperationId::new("key-vault", "GetSecret").with_spec("secrets.json#GetSecret");

fn json_envelope(unsupported: &Unsupported) -> ErrorBody {
    let body = serde_json::json!({
        "error": { "code": "NotImplemented", "message": unsupported.message() }
    });
    let mut reply = ErrorBody::new("application/json", body.to_string());
    reply.headers.insert(
        HeaderName::from_static("x-ms-error-code"),
        HeaderValue::from_static("NotImplemented"),
    );
    reply
}

#[test]
fn only_client_and_server_errors_are_refusal_statuses() -> TestResult {
    for code in 100..=999 {
        let status = StatusCode::from_u16(code)?;
        let accepted = UnsupportedStatus::new(status).is_some();
        assert_eq!(accepted, (400..=599).contains(&code), "status {code}");
    }
    assert_eq!(
        UnsupportedStatus::default().get(),
        StatusCode::NOT_IMPLEMENTED
    );
    Ok(())
}

#[test]
fn a_known_operation_is_refused_by_name_in_the_product_envelope() {
    let reply = Unsupported::operation(GET_SECRET).respond(&json_envelope);

    assert_eq!(reply.status(), StatusCode::NOT_IMPLEMENTED);
    assert_eq!(reply.headers()[CONTENT_TYPE], "application/json");
    assert_eq!(reply.headers()["x-ms-error-code"], "NotImplemented");
    assert!(
        reply
            .body()
            .contains("The key-vault emulator doesn't support the operation 'GetSecret'.")
    );
}

#[test]
fn an_envelope_cannot_choose_a_success_status() {
    let sneaky = |_: &Unsupported| {
        let mut body = ErrorBody::new("text/plain", "ok".to_owned());
        body.headers
            .insert(CONTENT_TYPE, HeaderValue::from_static("application/xml"));
        body
    };
    let reply = Unsupported::operation(GET_SECRET).respond(&sneaky);
    assert_eq!(reply.status(), StatusCode::NOT_IMPLEMENTED);
    assert_eq!(reply.headers()[CONTENT_TYPE], "text/plain");
}

#[test]
fn an_unrecognized_request_is_named_without_its_query() -> TestResult {
    let fallback = UnmatchedFallback::new("key-vault", json_envelope);
    let uri: Uri = "/secrets/a/b/c?sig=SECRET&api-version=7.5".parse()?;
    let reply = fallback.answer(&Method::PATCH, &uri);

    assert_eq!(reply.status(), StatusCode::NOT_IMPLEMENTED);
    assert!(reply.body().contains("'PATCH /secrets/a/b/c'"));
    assert!(!reply.body().contains("SECRET"));
    Ok(())
}

#[test]
fn products_choose_the_fallback_status() -> TestResult {
    let bad_request = UnsupportedStatus::new(StatusCode::BAD_REQUEST).ok_or("400 refused")?;
    let fallback = UnmatchedFallback::new("queue", json_envelope).with_status(bad_request);
    let reply = fallback.answer(&Method::GET, &"/nope".parse()?);
    assert_eq!(reply.status(), StatusCode::BAD_REQUEST);
    Ok(())
}

#[test]
fn long_or_control_character_names_are_bounded() {
    let path = format!("/{}", "\u{e9}".repeat(MAX_NAMED_PATH_CHARS - 1));
    let exact = Unsupported::unrecognized("blob", "GET", &path);
    assert_eq!(exact.name(), format!("GET {path}"));

    let long = format!("{path}a");
    let refusal = Unsupported::unrecognized("blob", "GET", &long);
    let Requested::Unrecognized { path: named, .. } = refusal.requested() else {
        panic!("expected an unrecognized request");
    };
    assert_eq!(named.chars().count(), 256);
    assert!(named.ends_with('…'));
    let short = Unsupported::unrecognized("blob", "GET", "/a\u{7}b?sig=example");
    assert_eq!(short.name(), "GET /a?b");
}

#[test]
fn operation_tables_need_unique_well_formed_names() {
    let good = [GET_SECRET, OperationId::new("key-vault", "SetSecret")];
    assert_eq!(check_operation_ids(&good), Ok(()));

    let duplicate = [GET_SECRET, OperationId::new("key-vault", "GetSecret")];
    assert!(matches!(
        check_operation_ids(&duplicate),
        Err(InvalidOperationIds::Duplicate(_))
    ));
    for bad in [
        OperationId::new("", "GetSecret"),
        OperationId::new("key-vault", ""),
        OperationId::new("key-vault", "Get Secret"),
        OperationId::new("key vault", "GetSecret"),
    ] {
        assert_eq!(
            check_operation_ids(&[bad]),
            Err(InvalidOperationIds::BadName(bad))
        );
    }
}
