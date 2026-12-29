//! Adapted from Azuifer's `azuifer-core/src/observability.rs` at `50c873c`.
//! Only mark operational metadata that is safe to export as `#[unredacted]`.

use std::{borrow::Cow, ops::ControlFlow, sync::Arc};

use data_privacy::{
    DataClass, RedactionEngine,
    simple_redactor::{SimpleRedactor, SimpleRedactorMode},
};
use observed::{
    FlushError, Severity, Sink, Value,
    metadata::EventDescription,
    processing::{EventProcessor, EventView},
};
use opentelemetry_sdk::logs::SdkLoggerProvider;

use crate::privacy::MASK;

pub const PUBLIC_DATA: DataClass = DataClass::new("azuniverse", "public");
pub const SENSITIVE_DATA: DataClass = DataClass::new("azuniverse", "secret");

#[must_use]
pub fn redaction_engine() -> RedactionEngine {
    let replace = SimpleRedactor::with_mode(SimpleRedactorMode::Insert(Cow::Borrowed(MASK)));
    RedactionEngine::builder()
        .add_class_redactor(SENSITIVE_DATA, replace.clone())
        .set_fallback_redactor(replace)
        .build()
}

fn visit_log_fields(
    event: &EventView<'_>,
    redaction: &RedactionEngine,
    mut add: impl FnMut(&'static str, String),
) {
    let _ = event.visit_fields(&mut |descriptor, get| {
        if descriptor.log().is_some() {
            let formatted = match get(redaction) {
                Value::Bool(v) => v.to_string(),
                Value::I64(v) => v.to_string(),
                Value::U64(v) => v.to_string(),
                Value::F64(v) => v.to_string(),
                Value::String(v) => v.as_str().to_owned(),
                other => format!("{other:?}"),
            };
            add(descriptor.field_name(), formatted);
        }
        ControlFlow::Continue(())
    });
}

pub struct TracingBridgeProcessor {
    redaction: RedactionEngine,
}

impl TracingBridgeProcessor {
    pub fn new() -> Self {
        Self {
            redaction: redaction_engine(),
        }
    }
}

impl Default for TracingBridgeProcessor {
    fn default() -> Self {
        Self::new()
    }
}

impl EventProcessor for TracingBridgeProcessor {
    fn is_interested(&self, description: &EventDescription) -> bool {
        description.log().is_some()
    }

    fn process(&self, event: &EventView<'_>) {
        let mut fields = Vec::new();
        visit_log_fields(event, &self.redaction, |key, value| {
            fields.push(format!("{key}={value}"))
        });
        let fields = fields.join(" ");
        let name = event.name();
        // The observed body is rendered separately from classified fields; forward
        // the static event name instead of trusting an interpolated body.
        match event.severity() {
            Some(Severity::Error | Severity::Fatal) => tracing::error!(event = name, %fields),
            Some(Severity::Warn) => tracing::warn!(event = name, %fields),
            Some(Severity::Debug) => tracing::debug!(event = name, %fields),
            Some(Severity::Trace) => tracing::trace!(event = name, %fields),
            _ => tracing::info!(event = name, %fields),
        }
    }

    fn flush(&self) -> Result<(), FlushError> {
        Ok(())
    }
}

#[must_use]
#[expect(
    clippy::disallowed_methods,
    reason = "diagnostic event timestamps are host time; products build the sink once at startup"
)]
pub fn build_sink(processors: Vec<Arc<dyn EventProcessor>>) -> Sink {
    Sink::builder("azuniverse")
        .clock(tick::SimpleClock::new_system())
        .processors(processors)
        .build()
}

pub fn build_stdout_logger_provider()
-> observed_destination_core::DestinationResult<SdkLoggerProvider> {
    use observed_destination_core::LoggerProviderBuilderExt as _;
    Ok(SdkLoggerProvider::builder()
        .register(observed_destination_stdout::stdout_logs())?
        .build())
}

pub struct OtelLogBridgeProcessor {
    provider: SdkLoggerProvider,
    redaction: RedactionEngine,
}

impl OtelLogBridgeProcessor {
    pub fn new(provider: SdkLoggerProvider) -> Self {
        Self {
            provider,
            redaction: redaction_engine(),
        }
    }
}

impl EventProcessor for OtelLogBridgeProcessor {
    fn is_interested(&self, description: &EventDescription) -> bool {
        description.log().is_some()
    }

    fn process(&self, event: &EventView<'_>) {
        use opentelemetry::logs::{LogRecord as _, Logger as _, LoggerProvider as _};
        let logger = self.provider.logger("azuniverse");
        let mut record = logger.create_log_record();
        record.set_event_name(event.name());
        visit_log_fields(event, &self.redaction, |key, value| {
            record.add_attribute(key, value)
        });
        logger.emit(record);
    }

    fn flush(&self) -> Result<(), FlushError> {
        self.provider
            .force_flush()
            .map_err(|error| FlushError::new("azuniverse.otel", error))
    }
}
