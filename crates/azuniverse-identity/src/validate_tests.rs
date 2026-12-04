use super::*;
use crate::jwt::tests::{TestResult, rs256, rsa_jwks};
use azuniverse_clock::{TestClock, from_unix_millis};
use serde_json::json;

const NOW: i64 = 1_800_000_000;
const ISSUER: &str = "https://login.example.test/tenant/v2.0";
const AUDIENCE: &str = "https://service.example.test";

fn clock_at(seconds: i64) -> Result<TestClock, Box<dyn std::error::Error>> {
    Ok(TestClock::frozen(from_unix_millis(seconds * 1000)?))
}

fn config(mode: ValidationMode, tolerance: Duration) -> ValidatorConfig {
    ValidatorConfig {
        mode,
        issuers: vec![ISSUER.into()],
        audiences: vec![AUDIENCE.into()],
        tolerance,
    }
}

fn jwks_validator(
    clock: &TestClock,
    tolerance: Duration,
) -> Result<Validator, Box<dyn std::error::Error>> {
    let keys = KeySet::from_jwks(rsa_jwks("k1")?.as_bytes())?;
    Ok(Validator::new(
        config(ValidationMode::Jwks, tolerance),
        keys,
        Arc::new(clock.clone()),
    )?)
}

fn signed(claims: &serde_json::Value) -> Result<String, Box<dyn std::error::Error>> {
    rs256(r#"{"alg":"RS256","kid":"k1"}"#, &claims.to_string())
}

fn claims(exp: i64, nbf: Option<i64>) -> serde_json::Value {
    let mut claims = json!({
        "iss": ISSUER, "aud": AUDIENCE, "exp": exp,
        "oid": "object", "tid": "tenant", "appid": "app", "roles": ["Reader"],
    });
    if let (Some(nbf), Some(object)) = (nbf, claims.as_object_mut()) {
        object.insert("nbf".into(), json!(nbf));
    }
    claims
}

#[test]
fn expiry_boundaries_are_exact_without_tolerance() -> TestResult {
    let clock = clock_at(NOW)?;
    let validator = jwks_validator(&clock, Duration::ZERO)?;
    let token = signed(&claims(NOW + 1, None))?;
    assert!(validator.validate(&token).is_ok(), "-1s before exp");
    clock.advance(Duration::from_secs(1));
    assert!(
        validator.validate(&token).is_ok(),
        "at exp (inclusive, as in Azuifer)"
    );
    clock.advance(Duration::from_millis(1));
    assert_eq!(
        validator.validate(&token),
        Err(Rejected("the token has expired")),
        "+1ms"
    );
    clock.advance(Duration::from_millis(999));
    assert_eq!(
        validator.validate(&token),
        Err(Rejected("the token has expired")),
        "+1s"
    );
    Ok(())
}

#[test]
fn not_before_boundaries_are_exact_without_tolerance() -> TestResult {
    let clock = clock_at(NOW - 1)?;
    let validator = jwks_validator(&clock, Duration::ZERO)?;
    let token = signed(&claims(NOW + 60, Some(NOW)))?;
    assert_eq!(
        validator.validate(&token),
        Err(Rejected("the token is not valid yet")),
        "-1s"
    );
    clock.advance(Duration::from_secs(1));
    assert!(validator.validate(&token).is_ok(), "at nbf");
    clock.advance(Duration::from_secs(1));
    assert!(validator.validate(&token).is_ok(), "+1s");
    Ok(())
}

#[test]
fn the_default_five_minute_tolerance_matches_azuifer() -> TestResult {
    let token = signed(&claims(NOW, Some(NOW)))?;
    for (offset, valid) in [
        (299, true),
        (300, true),
        (301, false),
        (-299, true),
        (-300, true),
        (-301, false),
    ] {
        let clock = clock_at(NOW + offset)?;
        let validator = jwks_validator(&clock, DEFAULT_TOLERANCE)?;
        assert_eq!(validator.validate(&token).is_ok(), valid, "{offset}");
    }
    Ok(())
}

#[test]
fn jwks_mode_checks_signature_issuer_audience_and_shape() -> TestResult {
    let clock = clock_at(NOW)?;
    let validator = jwks_validator(&clock, DEFAULT_TOLERANCE)?;
    let good = signed(&claims(NOW + 60, None))?;
    let principal = validator.validate(&good)?;
    assert_eq!(principal.oid.as_deref(), Some("object"));
    assert_eq!(principal.appid.as_deref(), Some("app"));
    assert_eq!(principal.trusted_roles(), Some(&["Reader".to_owned()][..]));

    let mut parts = good.split('.');
    let (Some(head), Some(_), Some(signature)) = (parts.next(), parts.next(), parts.next()) else {
        return Err("split".into());
    };
    let mut elevated = claims(NOW + 60, None);
    elevated["roles"] = json!(["Owner"]);
    let tampered = format!(
        "{head}.{}.{signature}",
        URL_SAFE_NO_PAD.encode(elevated.to_string())
    );
    let wrong_key = rs256(
        r#"{"alg":"RS256","kid":"other"}"#,
        &claims(NOW + 60, None).to_string(),
    )?;
    let mut wrong_issuer = claims(NOW + 60, None);
    wrong_issuer["iss"] = json!("https://elsewhere.test/");
    let mut wrong_audience = claims(NOW + 60, None);
    wrong_audience["aud"] = json!(["https://other.test"]);
    let mut no_expiry = claims(NOW + 60, None);
    if let Some(object) = no_expiry.as_object_mut() {
        object.remove("exp");
    }
    let cases = [
        (tampered, "the token signature does not verify"),
        (wrong_key, "no configured key matches the token's key id"),
        (
            unsigned_token(&claims(NOW + 60, None)),
            "the token is not signed with RS256 or ES256",
        ),
        (signed(&wrong_issuer)?, "the token issuer is not accepted"),
        (
            signed(&wrong_audience)?,
            "the token audience is not accepted",
        ),
        (signed(&no_expiry)?, "the token has no exp claim"),
        ("not.a.jwt".into(), "the token is not a well-formed JWT"),
    ];
    for (token, reason) in cases {
        assert_eq!(
            validator.validate(&token),
            Err(Rejected(reason)),
            "{reason}"
        );
    }
    Ok(())
}

#[test]
fn audiences_compare_without_case_or_trailing_slash_or_by_predicate() -> TestResult {
    let clock = clock_at(NOW)?;
    let validator = jwks_validator(&clock, DEFAULT_TOLERANCE)?;
    let mut upper = claims(NOW + 60, None);
    upper["aud"] = json!(["https://SERVICE.example.test/"]);
    assert!(validator.validate(&signed(&upper)?).is_ok());
    let mut dynamic = claims(NOW + 60, None);
    dynamic["aud"] = json!("https://account.host.test");
    let token = signed(&dynamic)?;
    assert!(validator.validate(&token).is_err());
    assert!(
        validator
            .validate_with(&token, |aud| aud.ends_with(".host.test"))
            .is_ok()
    );
    Ok(())
}

#[test]
fn basic_mode_reads_claims_without_trusting_roles() -> TestResult {
    let clock = clock_at(NOW)?;
    let entra = ValidatorConfig {
        mode: ValidationMode::Basic,
        issuers: Vec::new(),
        audiences: vec![AUDIENCE.into()],
        tolerance: DEFAULT_TOLERANCE,
    };
    let validator = Validator::new(entra, KeySet::default(), Arc::new(clock))?;
    let mut entra_claims = claims(NOW + 60, None);
    entra_claims["iss"] = json!("https://sts.windows.net/72f988bf-86f1-41af-91ab-2d7cd011db47/");
    let principal = validator.validate(&unsigned_token(&entra_claims))?;
    assert!(!principal.verified);
    assert_eq!(principal.roles, Some(vec!["Reader".to_owned()]));
    assert_eq!(
        principal.trusted_roles(),
        None,
        "unsigned roles grant nothing"
    );
    for issuer in [
        "https://sts.windows.net//",
        "https://evil.test/",
        "https://login.microsoftonline.com/t/v1.0",
    ] {
        entra_claims["iss"] = json!(issuer);
        assert_eq!(
            validator.validate(&unsigned_token(&entra_claims)),
            Err(Rejected("the token issuer is not accepted")),
            "{issuer}"
        );
    }
    Ok(())
}

#[test]
fn off_mode_rejects_every_token_and_requires_no_authentication() -> TestResult {
    let validator = Validator::new(
        ValidatorConfig::default(),
        KeySet::default(),
        Arc::new(clock_at(NOW)?),
    )?;
    assert!(!validator.mode().requires_authentication());
    assert_eq!(
        validator.validate(&signed(&claims(NOW + 60, None))?),
        Err(Rejected("bearer tokens are disabled"))
    );
    Ok(())
}

#[test]
fn configuration_is_checked() -> TestResult {
    let clock: Arc<dyn Clock> = Arc::new(clock_at(NOW)?);
    assert_eq!(
        config(ValidationMode::Basic, DEFAULT_TOLERANCE).check(false),
        Err(ConfigError::BasicRequiresLoopback)
    );
    assert_eq!(
        config(ValidationMode::Basic, DEFAULT_TOLERANCE).check(true),
        Ok(())
    );
    assert_eq!(
        config(ValidationMode::Jwks, DEFAULT_TOLERANCE).check(false),
        Ok(())
    );
    let no_issuer = ValidatorConfig {
        issuers: Vec::new(),
        ..config(ValidationMode::Jwks, DEFAULT_TOLERANCE)
    };
    assert_eq!(no_issuer.check(true), Err(ConfigError::JwksRequiresIssuer));
    assert_eq!(
        Validator::new(no_issuer, KeySet::default(), Arc::clone(&clock)).err(),
        Some(ConfigError::JwksRequiresIssuer)
    );
    assert_eq!(
        Validator::new(
            config(ValidationMode::Jwks, DEFAULT_TOLERANCE),
            KeySet::default(),
            clock
        )
        .err(),
        Some(ConfigError::JwksRequiresKeys)
    );
    Ok(())
}

#[test]
fn bearer_header_parsing() {
    assert_eq!(bearer("Bearer abc"), Some("abc"));
    assert_eq!(bearer("bearer  abc "), Some("abc"));
    assert_eq!(bearer("Basic abc"), None);
    assert_eq!(bearer("Bearer "), None);
    assert_eq!(bearer("Bearer"), None);
}

#[test]
fn audits_and_errors_never_contain_token_material() -> TestResult {
    let clock = clock_at(NOW)?;
    let validator = jwks_validator(&clock, DEFAULT_TOLERANCE)?;
    let token = signed(&claims(NOW + 60, None))?;
    let segments: Vec<&str> = token.split('.').collect();
    let audit = TokenAudit::of(&token);
    let mut rendered = vec![
        format!("{audit:?}"),
        audit.to_string(),
        format!("{validator:?}"),
    ];
    let mut expired = claims(NOW - 3600, None);
    expired["oid"] = json!("someone");
    let expired = signed(&expired)?;
    for candidate in [expired.as_str(), "garbage-token", token.as_str()] {
        if let Err(error) = validator.validate(&format!("{candidate}x")) {
            rendered.push(format!("{error:?} {error}"));
        }
    }
    assert!(audit.fingerprint().starts_with("sha256:") && audit.fingerprint().len() == 23);
    assert!(
        audit.to_string().contains("oid=object")
            && audit.to_string().contains("roles=[\"Reader\"]")
    );
    for text in &rendered {
        for segment in &segments {
            assert!(!text.contains(segment), "{text}");
        }
        assert!(!text.contains("garbage-token"), "{text}");
    }
    assert!(
        TokenAudit::of("garbage")
            .to_string()
            .ends_with("(unparsed)")
    );
    Ok(())
}
