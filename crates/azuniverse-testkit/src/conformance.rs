use std::{collections::BTreeMap, error::Error, fmt, io::Write};

use serde::Serialize;

use crate::{
    Cassette, FieldRule, MatchReport, ProjectedCassette, Scope, compare, compare_projected,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum OperationState {
    Exact,
    Compatible,
    KnownDifference,
    Unsupported,
    NotApplicable,
}

impl OperationState {
    fn label(self) -> &'static str {
        match self {
            Self::Exact => "exact",
            Self::Compatible => "compatible",
            Self::KnownDifference => "known-difference",
            Self::Unsupported => "unsupported",
            Self::NotApplicable => "not-applicable",
        }
    }
}

#[derive(Debug)]
pub enum ConformanceError {
    InvalidScope,
    LiveEvidenceRequired,
    EmptyEvidence,
    UnverifiedEvidence,
    ReplayMismatch(MatchReport),
    DuplicateScope,
}

impl fmt::Display for ConformanceError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(match self {
            Self::InvalidScope => "conformance requires a service, operation and API version",
            Self::LiveEvidenceRequired => "exact requires a verified live cassette for this scope",
            Self::EmptyEvidence => "live cassette must contain at least one exchange",
            Self::UnverifiedEvidence => "live provenance or full-scope coverage was not verified",
            Self::ReplayMismatch(_) => "replay differs from live cassette",
            Self::DuplicateScope => "conformance already contains an entry for this scope",
        })
    }
}

impl Error for ConformanceError {}

/// Evidence for one service, operation and API version. A `live` JSON flag is not proof.
pub struct VerifiedLiveEvidence {
    scope: Scope,
    reference: String,
    matched_exchanges: usize,
}

impl VerifiedLiveEvidence {
    /// The caller must independently verify provenance and full coverage for this exact
    /// scope (including relevant request variants and auth modes). An isolated successful
    /// scenario is insufficient. Then every exchange must match the candidate replay.
    pub fn verify(
        reference: &str,
        live: &Cassette,
        replay: &Cassette,
        rules: &[FieldRule<'_>],
        verify_full_scope: impl FnOnce(&str, &Cassette) -> bool,
    ) -> Result<Self, ConformanceError> {
        validate_scope(&live.scope)?;
        if !live.source.is_live() {
            return Err(ConformanceError::LiveEvidenceRequired);
        }
        if live.exchanges.is_empty() {
            return Err(ConformanceError::EmptyEvidence);
        }
        if reference.trim().is_empty() || !verify_full_scope(reference, live) {
            return Err(ConformanceError::UnverifiedEvidence);
        }
        let report = compare(live, replay, rules);
        if !report.is_match() {
            return Err(ConformanceError::ReplayMismatch(report));
        }
        Ok(Self {
            scope: live.scope.clone(),
            reference: reference.to_owned(),
            matched_exchanges: live.exchanges.len(),
        })
    }

    /// Verifies live conformance evidence from a [`ProjectedCassette`] whose source is live
    /// (`RecordingSource::Live` or `RecordingSource::Azure`).
    ///
    /// When `live.scope` is present it must equal `scope`; when `live.api_version` is present
    /// it must match `scope.api_version`.
    pub fn verify_projected<E: Serialize>(
        reference: &str,
        scope: Scope,
        live: &ProjectedCassette<E>,
        replay: &ProjectedCassette<E>,
        rules: &[FieldRule<'_>],
        verify_full_scope: impl FnOnce(&str, &ProjectedCassette<E>) -> bool,
    ) -> Result<Self, ConformanceError> {
        validate_scope(&scope)?;
        if let Some(live_scope) = &live.scope
            && live_scope != &scope
        {
            return Err(ConformanceError::InvalidScope);
        }
        if let Some(api_version) = &live.api_version
            && api_version != &scope.api_version
        {
            return Err(ConformanceError::InvalidScope);
        }
        if !live.source.is_live() {
            return Err(ConformanceError::LiveEvidenceRequired);
        }
        if live.exchanges.is_empty() {
            return Err(ConformanceError::EmptyEvidence);
        }
        if reference.trim().is_empty() || !verify_full_scope(reference, live) {
            return Err(ConformanceError::UnverifiedEvidence);
        }
        let report = compare_projected(live, replay, rules);
        if !report.is_match() {
            return Err(ConformanceError::ReplayMismatch(report));
        }
        Ok(Self {
            scope,
            reference: reference.to_owned(),
            matched_exchanges: live.exchanges.len(),
        })
    }

    pub fn scope(&self) -> &Scope {
        &self.scope
    }

    pub fn reference(&self) -> &str {
        &self.reference
    }

    pub const fn matched_exchanges(&self) -> usize {
        self.matched_exchanges
    }
}

#[derive(Serialize)]
struct Operation<'a> {
    scope: &'a Scope,
    state: OperationState,
    notes: &'a str,
    evidence: Option<&'a str>,
    matched_exchanges: Option<usize>,
}

/// Deterministically ordered conformance table. Exported notes and references
/// are public documentation supplied by the caller, not recording payloads.
#[derive(Default)]
pub struct ConformanceTable {
    operations: BTreeMap<Scope, Row>,
}

struct Row {
    state: OperationState,
    notes: String,
    evidence: Option<(String, usize)>,
}

impl ConformanceTable {
    pub fn insert(
        &mut self,
        scope: Scope,
        state: OperationState,
        notes: String,
        evidence: Option<&VerifiedLiveEvidence>,
    ) -> Result<(), ConformanceError> {
        validate_scope(&scope)?;
        let evidence = evidence.filter(|evidence| evidence.scope == scope);
        if state == OperationState::Exact && evidence.is_none() {
            return Err(ConformanceError::LiveEvidenceRequired);
        }
        match self.operations.entry(scope) {
            std::collections::btree_map::Entry::Vacant(slot) => {
                slot.insert(Row {
                    state,
                    notes,
                    evidence: evidence.map(|e| (e.reference.clone(), e.matched_exchanges)),
                });
                Ok(())
            }
            std::collections::btree_map::Entry::Occupied(_) => {
                Err(ConformanceError::DuplicateScope)
            }
        }
    }

    pub fn write_json(&self, output: impl Write) -> Result<(), serde_json::Error> {
        serde_json::to_writer_pretty(output, &self.rows().collect::<Vec<_>>())
    }

    pub fn write_markdown(&self, mut output: impl Write) -> std::io::Result<()> {
        writeln!(output, "# Conformance\n")?;
        writeln!(
            output,
            "| Service | Operation | API version | State | Notes | Live evidence |"
        )?;
        writeln!(output, "| --- | --- | --- | --- | --- | --- |")?;
        for row in self.rows() {
            let reference = match (row.evidence, row.matched_exchanges) {
                (Some(reference), Some(count)) => format!("{} ({count} matched)", cell(reference)),
                _ => "-".to_owned(),
            };
            writeln!(
                output,
                "| {} | {} | {} | {} | {} | {reference} |",
                cell(&row.scope.service),
                cell(&row.scope.operation),
                cell(&row.scope.api_version),
                row.state.label(),
                cell(row.notes),
            )?;
        }
        Ok(())
    }

    fn rows(&self) -> impl Iterator<Item = Operation<'_>> {
        self.operations.iter().map(|(scope, row)| Operation {
            scope,
            state: row.state,
            notes: &row.notes,
            evidence: row
                .evidence
                .as_ref()
                .map(|(reference, _)| reference.as_str()),
            matched_exchanges: row.evidence.as_ref().map(|(_, count)| *count),
        })
    }
}

fn validate_scope(scope: &Scope) -> Result<(), ConformanceError> {
    if [&scope.service, &scope.operation, &scope.api_version]
        .iter()
        .any(|value| value.is_empty() || value.trim() != value.as_str())
    {
        return Err(ConformanceError::InvalidScope);
    }
    Ok(())
}

fn cell(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('\\', "\\\\")
        .replace('|', "\\|")
        .replace(['\r', '\n'], " ")
}
