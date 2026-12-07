#![forbid(unsafe_code)]

//! Bolero property and fuzz targets for `azuniverse-identity` JWKS and bearer parsers.
//!
//! Under ordinary `cargo test`, each target replays any saved corpus and runs a
//! bounded random pass (`PR_ITERATIONS`). Under `cargo bolero test`, Bolero
//! ignores `with_iterations` and runs coverage-guided fuzzing.

use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use azuniverse_clock::{TestClock, from_unix_millis};
use azuniverse_identity::{
    AllowedAlgorithms, ClientPolicy, IssuerConfig, KeySet, LocalIssuer, SigningKey, TokenAudit,
    ValidationMode, Validator, ValidatorConfig, bearer,
};

const PR_ITERATIONS: usize = 256;
const MAX_INPUT_LEN: usize = 4096;
const ISSUER: &str = "https://login.example.test/tenant/v2.0";
const AUDIENCE: &str = "https://service.example.test";
const NOW_SECS: u64 = 1_800_000_000;
const RAW_SEGMENT_MARKER: &str = "TOKSEG_RAW_9a8b7c6d";

fn assert_no_marker(rendered: &str, debug: &str) {
    assert!(!rendered.is_empty());
    assert!(
        !rendered.contains(RAW_SEGMENT_MARKER),
        "Display leaked raw token segment: {rendered}"
    );
    assert!(
        !debug.contains(RAW_SEGMENT_MARKER),
        "Debug leaked raw token segment: {debug}"
    );
}

#[test]
fn fuzz_jwks_and_bearer_parsers() {
    let Ok(now_time) = from_unix_millis((NOW_SECS as i64) * 1_000) else {
        panic!("valid synthetic timestamp");
    };
    let clock = Arc::new(TestClock::frozen(now_time));
    let Ok((signing_key, _)) = SigningKey::generate() else {
        panic!("ephemeral P-256 signing key generation must succeed");
    };
    let issuer = LocalIssuer::new(
        signing_key,
        IssuerConfig {
            base_url: "https://login.example.test".to_owned(),
            tenant: "tenant".to_owned(),
            token_ttl: Duration::from_secs(3600),
            clients: ClientPolicy::AnyClient,
            managed_identity: None,
        },
        clock.clone(),
    );
    let jwks_keys = issuer.key_set();

    let Ok(jwks_validator) = Validator::new(
        ValidatorConfig {
            mode: ValidationMode::Jwks,
            issuers: vec![ISSUER.to_owned()],
            audiences: vec![AUDIENCE.to_owned()],
            tolerance: Duration::from_secs(60),
            allowed_algorithms: AllowedAlgorithms::all(),
        },
        jwks_keys,
        clock.clone(),
    ) else {
        panic!("valid JWKS validator config");
    };

    let Ok(basic_validator) = Validator::new(
        ValidatorConfig {
            mode: ValidationMode::Basic,
            issuers: vec![ISSUER.to_owned()],
            audiences: vec![AUDIENCE.to_owned()],
            tolerance: Duration::from_secs(60),
            allowed_algorithms: AllowedAlgorithms::all(),
        },
        KeySet::default(),
        clock,
    ) else {
        panic!("valid Basic validator config");
    };

    let valid_now = UNIX_EPOCH + Duration::from_secs(NOW_SECS);
    let pre_epoch = UNIX_EPOCH - Duration::from_secs(1);
    let validators = std::panic::AssertUnwindSafe([jwks_validator, basic_validator]);

    bolero::check!()
        .with_iterations(PR_ITERATIONS)
        .with_max_len(MAX_INPUT_LEN)
        .for_each(|input: &[u8]| {
            match KeySet::from_jwks_with_algorithms(input, AllowedAlgorithms::all()) {
                Ok(keys) => {
                    assert!(!keys.is_empty());
                    let debug = format!("{keys:?}");
                    assert!(!debug.contains(RAW_SEGMENT_MARKER));
                }
                Err(err) => assert_no_marker(&err.to_string(), &format!("{err:?}")),
            }

            match KeySet::from_jwks_with_algorithms(input, AllowedAlgorithms::rs256_only()) {
                Ok(keys) => {
                    assert!(!keys.is_empty());
                    assert_eq!(
                        keys.len(),
                        keys.filter_algorithms(AllowedAlgorithms::rs256_only())
                            .len()
                    );
                }
                Err(err) => assert_no_marker(&err.to_string(), &format!("{err:?}")),
            }

            let Ok(text) = std::str::from_utf8(input) else {
                return;
            };

            if let Some(extracted) = bearer(text) {
                assert!(!extracted.is_empty());
                assert_eq!(extracted, extracted.trim());
            }

            for validator in validators.iter() {
                for now in [valid_now, pre_epoch] {
                    if let Err(err) = validator.validate_at(text, now) {
                        assert_no_marker(&err.to_string(), &format!("{err:?}"));
                    }
                }
            }

            let tainted_token = format!("{text}.{RAW_SEGMENT_MARKER}.{RAW_SEGMENT_MARKER}");
            for validator in validators.iter() {
                if let Err(err) = validator.validate_at(&tainted_token, valid_now) {
                    assert_no_marker(&err.to_string(), &format!("{err:?}"));
                }
            }

            let audit = TokenAudit::of(&tainted_token);
            assert!(audit.fingerprint().starts_with("sha256:"));
            assert_no_marker(&audit.to_string(), &format!("{audit:?}"));
        });
}
