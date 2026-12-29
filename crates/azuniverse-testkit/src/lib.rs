//! Service-independent recording, replay comparison, conformance reporting,
//! and operation coverage ledgers generated from code and tests.
//!
//! Based on the bounded fixture loading, structural projections, and scoped evidence
//! in Azuifer's `tests/contracts` and `src/conformance.rs` at revision 1cfb1c0.

mod cassette;
mod conformance;
mod ledger;
mod matching;
mod sanitize;

pub use cassette::{
    Cassette, CassetteError, Exchange, MAX_CASSETTE_BYTES, PROJECTED_SCHEMA_VERSION,
    PROJECTED_SCHEMA_VERSIONS, ProjectedCassette, RecordedRequest, RecordedResponse,
    RecordingSource, Scope, Timing,
};
pub use conformance::{ConformanceError, ConformanceTable, OperationState, VerifiedLiveEvidence};
pub use ledger::{
    CoverMarker, CoverageState, Ledger, LedgerCounts, LedgerError, LedgerRow, LedgerSync,
    MAX_LEDGER_INPUT_BYTES, PinnedOperation, PinnedOperations, PinnedSpec, scan_marker_dir,
    scan_markers,
};
pub use matching::{
    Difference, DifferenceKind, FieldRule, MatchReport, Matcher, compare, compare_exchanges,
    compare_projected,
};
pub use sanitize::Sanitizer;

/// Opens an admin client for a test instance (including one using an ephemeral
/// port), reading the token according to the same configuration as the server.
///
/// Pass the startup-reported token file via `RuntimeArgs::admin_token_file`
/// when the instance generated its token in memory.
///
/// # Errors
///
/// Returns an error if the configured token file is invalid or unreadable.
pub fn admin_client(
    config: &azuniverse_runtime::RuntimeConfig,
    url: impl Into<String>,
) -> Result<azuniverse_runtime::AdminClient, azuniverse_runtime::AdminTokenError> {
    config.admin_client_at(url)
}
