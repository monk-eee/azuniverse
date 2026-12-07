//! Service-independent recording, replay comparison, and conformance reporting.
//!
//! Based on the bounded fixture loading, structural projections, and scoped evidence
//! in Azuifer's `tests/contracts` and `src/conformance.rs` at revision 1cfb1c0.

mod cassette;
mod conformance;
mod matching;

pub use cassette::{
    Cassette, CassetteError, Exchange, MAX_CASSETTE_BYTES, PROJECTED_SCHEMA_VERSION,
    ProjectedCassette, RecordedRequest, RecordedResponse, RecordingSource, Sanitizer, Scope,
    Timing,
};
pub use conformance::{ConformanceError, ConformanceTable, OperationState, VerifiedLiveEvidence};
pub use matching::{Difference, DifferenceKind, FieldRule, MatchReport, Matcher, compare};
