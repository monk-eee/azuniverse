#![forbid(unsafe_code)]

//! Bolero property and fuzz targets for `azuniverse-trace` redaction and parsers.
//!
//! Under ordinary `cargo test`, each target replays any saved corpus and runs a
//! bounded random pass (`PR_ITERATIONS`). Under `cargo bolero test`, Bolero
//! ignores `with_iterations` and runs coverage-guided fuzzing.

use azuniverse_trace::{
    ClientRequestId, Filter, MAX_ENTRIES, Redactor, RequestId, StatusMatch, Traceparent,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};

const PR_ITERATIONS: usize = 256;
const MAX_INPUT_LEN: usize = 4096;
const MASK: &str = "REDACTED";

/// Returns whether substituting `MASK` next to arbitrary text could synthesize `needle`.
fn overlaps_mask(needle: &str) -> bool {
    if needle.contains(MASK) {
        return true;
    }
    for len in 1..=MASK.len() {
        let mask_suffix = &MASK[MASK.len() - len..];
        let mask_prefix = &MASK[..len];
        if needle.starts_with(mask_suffix) || needle.ends_with(mask_prefix) {
            return true;
        }
    }
    false
}

#[test]
fn fuzz_redactor_never_leaks_configured_secret() {
    bolero::check!()
        .with_iterations(PR_ITERATIONS)
        .with_max_len(MAX_INPUT_LEN)
        .for_each(|input: &[u8]| {
            let split = input.first().map_or(0, |&len| {
                usize::from(len).min(input.len().saturating_sub(1))
            });
            let (secret_bytes, body_bytes) = if input.is_empty() {
                (&[][..], &[][..])
            } else {
                input[1..].split_at(split)
            };

            let redactor = Redactor::new([secret_bytes]);
            let body = String::from_utf8_lossy(body_bytes);

            let _ = redactor.text(&body);
            let _ = redactor.query(&body);

            let is_printable_ascii =
                secret_bytes.len() >= 8 && secret_bytes.iter().all(|b| matches!(b, 0x20..=0x7e));
            if !is_printable_ascii {
                return;
            }

            let Ok(secret_text) = std::str::from_utf8(secret_bytes) else {
                return;
            };
            let secret_b64 = STANDARD.encode(secret_bytes);

            if !overlaps_mask(secret_text) {
                let text_with_secret = format!("{body} {secret_text} tail");
                let redacted_text = redactor.text(&text_with_secret);
                assert!(
                    !redacted_text.contains(secret_text),
                    "Redactor::text leaked raw secret"
                );

                let query_with_secret = format!("{body}&v={secret_text}&end=1");
                let redacted_query = redactor.query(&query_with_secret);
                assert!(
                    !redacted_query.contains(secret_text),
                    "Redactor::query leaked raw secret"
                );
            }

            if !overlaps_mask(&secret_b64) {
                let text_with_b64 = format!("{body} {secret_b64} tail");
                let redacted_text = redactor.text(&text_with_b64);
                assert!(
                    !redacted_text.contains(&secret_b64),
                    "Redactor::text leaked base64 secret"
                );

                let query_with_b64 = format!("{body}&v={secret_b64}&end=1");
                let redacted_query = redactor.query(&query_with_b64);
                assert!(
                    !redacted_query.contains(&secret_b64),
                    "Redactor::query leaked base64 secret"
                );
            }
        });
}

#[test]
fn fuzz_traceparent_and_filter_query() {
    let allowed = ["blob", "queue", "table", "files"];
    bolero::check!()
        .with_iterations(PR_ITERATIONS)
        .with_max_len(MAX_INPUT_LEN)
        .for_each(|input: &[u8]| {
            let Ok(text) = std::str::from_utf8(input) else {
                return;
            };

            if let Ok(tp) = text.parse::<Traceparent>() {
                let rendered = tp.to_string();
                assert_eq!(rendered.len(), 55);
                assert!(rendered.starts_with("00-"));
                assert_eq!(rendered.parse::<Traceparent>(), Ok(tp));
            }

            if let Ok(req_id) = text.parse::<RequestId>() {
                let rendered = req_id.to_string();
                assert_eq!(rendered.len(), 32);
                assert_eq!(rendered.parse::<RequestId>(), Ok(req_id));
            }

            if let Ok(client_id) = text.parse::<ClientRequestId>() {
                let raw = client_id.as_str();
                assert!(!raw.is_empty());
                assert!(raw.len() <= ClientRequestId::MAX_LEN);
                assert!(!raw.starts_with(' ') && !raw.ends_with(' '));
                assert!(raw.bytes().all(|b| matches!(b, b' '..=b'~')));
            }

            for capacity in [1usize, MAX_ENTRIES] {
                if let Ok(filter) = Filter::parse_query(Some(text), capacity, None) {
                    assert!((1..=capacity).contains(&filter.limit));
                    for service in &filter.services {
                        assert!(!service.is_empty());
                    }
                    for status in &filter.statuses {
                        match *status {
                            StatusMatch::Exact(code) => assert!((100..=599).contains(&code)),
                            StatusMatch::Class(class) => assert!((1..=5).contains(&class)),
                        }
                    }
                }
                if let Ok(filter) = Filter::parse_query(Some(text), capacity, Some(&allowed)) {
                    assert!((1..=capacity).contains(&filter.limit));
                    for service in &filter.services {
                        assert!(allowed.contains(&service.as_str()));
                    }
                }
            }
        });
}
