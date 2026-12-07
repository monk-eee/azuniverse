//! Service-independent credential redaction, request correlation, and request recording.

mod correlation;
pub mod observability;
pub mod privacy;
mod redact;
mod request_log;

pub use correlation::{ClientRequestId, ClientRequestIdError, RequestId, RequestIdError};
pub use correlation::{Traceparent, TraceparentError};
pub use redact::Redactor;
pub use request_log::{
    Entry, Filter, FilterQueryError, MAX_ENTRIES, MAX_TEXT, Report, RequestLog, RequestLogError,
    Seen, StatusMatch,
};
