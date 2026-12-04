#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use azuniverse_trace::{
    Redactor,
    observability::{OtelLogBridgeProcessor, PUBLIC_DATA, SENSITIVE_DATA, build_sink},
    privacy::{Credential, MASK},
};
use data_privacy::Sensitive;
use observed::{emit, event};
use observed_destination_core::LoggerProviderBuilderExt as _;
use observed_destination_memory::memory_logs;
use opentelemetry_sdk::logs::{InMemoryLogExporter, SdkLoggerProvider};

#[event("azuniverse.test.redaction")]
#[info("checked redaction")]
struct RedactionEvent {
    #[unredacted]
    outcome: &'static str,
    credential: Sensitive<&'static str>,
    fallback: Sensitive<&'static str>,
}

#[test]
fn classified_and_fallback_fields_are_redacted_before_export() {
    let exporter = InMemoryLogExporter::default();
    let provider = SdkLoggerProvider::builder()
        .register(memory_logs(exporter.clone()))
        .unwrap()
        .build();
    let sink = build_sink(vec![Arc::new(OtelLogBridgeProcessor::new(
        provider.clone(),
    ))]);
    emit!(
        sink,
        RedactionEvent {
            outcome: "verified",
            credential: Sensitive::new("classified-fixture", SENSITIVE_DATA),
            fallback: Sensitive::new("fallback-fixture", PUBLIC_DATA),
        }
    );
    let logs = exporter.get_emitted_logs().unwrap();
    assert_eq!(logs.len(), 1);
    let record = &logs[0].record;
    assert_eq!(record.event_name(), Some("azuniverse.test.redaction"));
    let rendered = format!("{record:?}");
    assert!(!rendered.contains("classified-fixture"));
    assert!(!rendered.contains("fallback-fixture"));
    assert!(rendered.contains("verified"));
    assert_eq!(rendered.matches(MASK).count(), 2);
    provider.shutdown().unwrap();
}

#[test]
fn credential_formatting_and_binary_literal_matching_do_not_expose_secrets() {
    let credential = Credential::new("private-fixture");
    assert_eq!(credential.expose(), &"private-fixture");
    assert_eq!(credential.redacted(), MASK);
    assert_eq!(credential.to_string(), MASK);
    assert!(!format!("{credential:?}").contains("private-fixture"));
    let redactor = Redactor::new([&b"x\xff"[..]]);
    assert_eq!(redactor.text("before x%FF after"), "before REDACTED after");
}
