#![forbid(unsafe_code)]

//! Bolero property and fuzz targets for `azuniverse-testkit` cassettes and sanitization.
//!
//! Under ordinary `cargo test`, each target replays any saved corpus and runs a
//! bounded random pass (`PR_ITERATIONS`). Under `cargo bolero test`, Bolero
//! ignores `with_iterations` and runs coverage-guided fuzzing.

use std::collections::BTreeMap;
use std::io::Read as _;

use azuniverse_testkit::{
    Cassette, CassetteError, Exchange, MAX_CASSETTE_BYTES, PROJECTED_SCHEMA_VERSIONS,
    ProjectedCassette, RecordedRequest, RecordedResponse, RecordingSource, Sanitizer, Scope,
    Timing,
};
use serde_json::{Value, json};

const PR_ITERATIONS: usize = 256;
const MAX_INPUT_LEN: usize = 4096;

fn clip_utf8(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn clean_scope() -> Scope {
    Scope {
        service: "demo".to_owned(),
        operation: "Read".to_owned(),
        api_version: "2026-01-01".to_owned(),
    }
}

#[test]
fn fuzz_cassette_and_sanitizer() {
    bolero::check!()
        .with_iterations(PR_ITERATIONS)
        .with_max_len(MAX_INPUT_LEN)
        .for_each(|input: &[u8]| {
            let permissive = Sanitizer {
                approve_public: &|_| true,
                confidential: &[],
            };
            let _ = Cassette::from_json(input);
            if let Ok(projected) = ProjectedCassette::<Value>::from_json(input) {
                assert!(PROJECTED_SCHEMA_VERSIONS.contains(&projected.schema_version));
            }

            // Inputs strictly exceeding MAX_CASSETTE_BYTES must always be rejected.
            let mut oversized_raw = input
                .chain(std::io::repeat(b' '))
                .take(MAX_CASSETTE_BYTES as u64 + 1);
            assert!(matches!(
                Cassette::from_json(&mut oversized_raw),
                Err(CassetteError::TooLarge)
            ));
            let mut oversized_projected = input
                .chain(std::io::repeat(b' '))
                .take(MAX_CASSETTE_BYTES as u64 + 1);
            assert!(matches!(
                ProjectedCassette::<Value>::from_json(&mut oversized_projected),
                Err(CassetteError::TooLarge)
            ));

            let Ok(text) = std::str::from_utf8(input) else {
                return;
            };
            let snippet = clip_utf8(text, 128);

            let skoid_val = "SKOID_SECRET_11223344";
            let sktid_val = "SKTID_SECRET_55667788";
            let copy_auth_val = "COPY_AUTH_SECRET_99aabbcc";
            let double_sig_val = "DOUBLE_SIG_SECRET_ddeeff00";
            let bare_guid_val = "72f988bf-86f1-41af-91ab-2d7cd011db47";
            let zoned_host_val = "prodacct.z12.blob.storage.azure.net";

            let mut req_headers = BTreeMap::new();
            req_headers.insert(
                "x-ms-copy-source-authorization".to_owned(),
                format!("Bearer {copy_auth_val} {snippet}"),
            );
            req_headers.insert(
                "x-fuzz-skoid".to_owned(),
                format!("{snippet}&skoid={skoid_val}"),
            );
            req_headers.insert(
                "x-fuzz-sktid".to_owned(),
                format!("{snippet}&sktid={sktid_val}"),
            );
            req_headers.insert(
                "x-fuzz-guid".to_owned(),
                format!("{snippet} https://login.microsoftonline.com/{bare_guid_val}/oauth2/token"),
            );
            req_headers.insert(
                "x-fuzz-zoned".to_owned(),
                format!("https://{zoned_host_val}/c/b?q={snippet}"),
            );

            let cassette = Cassette {
                source: RecordingSource::Synthetic,
                scope: clean_scope(),
                sdk_name: "fuzz-sdk".to_owned(),
                sdk_version: "1.0".to_owned(),
                exchanges: vec![Exchange {
                    request: RecordedRequest {
                        method: "GET".to_owned(),
                        target: format!("/item?%2573%2569%2567={double_sig_val}&q={snippet}"),
                        headers: req_headers,
                        body: Some(format!("{snippet} skoid={skoid_val} sktid={sktid_val}")),
                    },
                    response: RecordedResponse {
                        status: 200,
                        headers: BTreeMap::new(),
                        body: Some(format!("{snippet} %2573ig={double_sig_val}")),
                    },
                    timing: Timing { elapsed_ms: 1 },
                }],
            };

            let Ok(encoded) = cassette.sanitized_json(&permissive) else {
                panic!("bounded cassette with approved metadata must sanitize cleanly");
            };
            assert!(encoded.len() <= MAX_CASSETTE_BYTES);
            let Ok(encoded_str) = std::str::from_utf8(&encoded) else {
                panic!("sanitized JSON must be valid UTF-8");
            };

            for secret in [
                skoid_val,
                sktid_val,
                copy_auth_val,
                double_sig_val,
                bare_guid_val,
                zoned_host_val,
            ] {
                assert!(
                    !encoded_str.contains(secret),
                    "Sanitizer leaked secret {secret} in {encoded_str}"
                );
            }

            // ProjectedCassette must refuse any exchange carrying those same markers.
            for leaky_exchange in [
                json!({ "note": format!("{snippet} skoid={skoid_val}") }),
                json!({ "note": format!("{snippet} sktid={sktid_val}") }),
                json!({ "x-ms-copy-source-authorization": format!("{copy_auth_val} {snippet}") }),
                json!({ "target": format!("/item?%2573%2569%2567={double_sig_val}&p={snippet}") }),
                json!({ "authority": format!("https://login.microsoftonline.com/{bare_guid_val}/v2/{snippet}") }),
                json!({ "endpoint": format!("https://{zoned_host_val}/{snippet}") }),
                json!({ "tenantId": format!("tenant-{snippet}") }),
                json!({ "objectId": format!("object-{snippet}") }),
                json!({ "accountName": format!("acct-{snippet}") }),
                json!({ "copySourceAuthorization": format!("auth-{snippet}") }),
            ] {
                let projected = ProjectedCassette::new(
                    RecordingSource::Synthetic,
                    clean_scope(),
                    "fuzz-sdk".to_owned(),
                    "1.0".to_owned(),
                    vec![leaky_exchange],
                );
                assert!(matches!(
                    projected.to_json(&[]),
                    Err(CassetteError::UnprojectedSecret)
                ));
            }
        });
}
