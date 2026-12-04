use std::fmt;

/// What applying one seed entry did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ApplyOutcome {
    /// The entry did not exist and was created.
    Created,
    /// The entry already existed; its current state was left untouched.
    Unchanged,
    /// The entry does not apply to this instance, for example because the
    /// feature that serves it is disabled.
    Skipped,
}

/// Counts of [`ApplyOutcome`]s from one seeding pass.
///
/// After a successful first run, an idempotent second run over the same
/// entries reports `created == 0`: [`Self::is_noop`] is true.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct ApplyReport {
    /// Entries created.
    pub created: usize,
    /// Entries that already existed.
    pub unchanged: usize,
    /// Entries skipped.
    pub skipped: usize,
}

impl ApplyReport {
    /// Counts one outcome.
    pub fn record(&mut self, outcome: ApplyOutcome) {
        let counter = match outcome {
            ApplyOutcome::Created => &mut self.created,
            ApplyOutcome::Unchanged => &mut self.unchanged,
            ApplyOutcome::Skipped => &mut self.skipped,
        };
        *counter = counter.saturating_add(1);
    }

    /// Entries visited.
    pub fn total(&self) -> usize {
        self.created
            .saturating_add(self.unchanged)
            .saturating_add(self.skipped)
    }

    /// Whether the pass created nothing.
    pub fn is_noop(&self) -> bool {
        self.created == 0
    }
}

/// Applies product seed entries to product state.
///
/// An implementation must create an entry only when it is absent, return
/// [`ApplyOutcome::Unchanged`] without modifying an existing entry, and
/// return an error rather than an outcome for any real failure.
pub trait SeedApplier {
    /// One validated seed entry.
    type Entry;
    /// The product's failure type.
    type Error;

    /// Applies one entry.
    fn apply(
        &mut self,
        entry: &Self::Entry,
    ) -> impl Future<Output = Result<ApplyOutcome, Self::Error>>;
}

/// Applies `entries` in order, stopping at the first failure.
///
/// # Errors
///
/// Returns [`ApplyError`] with the failing index, the product error, and the
/// outcomes counted before the failure.
pub async fn apply_all<A: SeedApplier>(
    applier: &mut A,
    entries: &[A::Entry],
) -> Result<ApplyReport, ApplyError<A::Error>> {
    let mut report = ApplyReport::default();
    for (index, entry) in entries.iter().enumerate() {
        match applier.apply(entry).await {
            Ok(outcome) => report.record(outcome),
            Err(source) => {
                return Err(ApplyError {
                    index,
                    source,
                    completed: report,
                });
            }
        }
    }
    Ok(report)
}

/// Applying an entry failed.
#[derive(Debug)]
pub struct ApplyError<E> {
    /// Zero-based position of the failing entry.
    pub index: usize,
    /// The product error.
    pub source: E,
    /// Outcomes of the entries before the failure.
    pub completed: ApplyReport,
}

impl<E: fmt::Display> fmt::Display for ApplyError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "seed entry {} failed: {}", self.index, self.source)
    }
}

impl<E: std::error::Error + 'static> std::error::Error for ApplyError<E> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

#[cfg(test)]
#[path = "apply_tests.rs"]
mod tests;
