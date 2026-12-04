# azuniverse-trace

Credential redaction, request correlation, and bounded request recording for
local services. The crate provides request ID and W3C `traceparent` types, a
redacted in-memory request log, and an observability bridge for typed events.
Callers configure application-specific secrets and field names before recording.

Licensed under either the [MIT license](LICENSE-MIT) or [Apache License 2.0](LICENSE-APACHE).
