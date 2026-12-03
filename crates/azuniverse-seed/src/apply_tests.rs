use super::*;
use crate::{PayloadLimits, PayloadReader, PayloadSpec, parse_seed_str};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::error::Error;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

type TestResult = Result<(), Box<dyn Error>>;

/// Polls a future that never waits, as the in-memory applier below does.
fn ready<F: Future>(future: F) -> Result<F::Output, &'static str> {
    match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(output) => Ok(output),
        Poll::Pending => Err("future was not ready"),
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    #[serde(default)]
    records: Vec<Record>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    key: String,
    #[serde(default)]
    disabled: bool,
    payload: PayloadSpec,
}

struct Entry {
    key: String,
    disabled: bool,
    bytes: Vec<u8>,
}

#[derive(Default)]
struct MemoryStore {
    records: BTreeMap<String, Vec<u8>>,
    fail_on: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
struct StoreFailure(String);

impl fmt::Display for StoreFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "store rejected {}", self.0)
    }
}

impl std::error::Error for StoreFailure {}

impl SeedApplier for MemoryStore {
    type Entry = Entry;
    type Error = StoreFailure;

    async fn apply(&mut self, entry: &Entry) -> Result<ApplyOutcome, StoreFailure> {
        if entry.disabled {
            return Ok(ApplyOutcome::Skipped);
        }
        if self.fail_on.as_deref() == Some(entry.key.as_str()) {
            return Err(StoreFailure(entry.key.clone()));
        }
        if self.records.contains_key(&entry.key) {
            return Ok(ApplyOutcome::Unchanged);
        }
        self.records.insert(entry.key.clone(), entry.bytes.clone());
        Ok(ApplyOutcome::Created)
    }
}

const SEED: &str = r#"
[[records]]
key = "alpha"
payload = { content = "first" }

[[records]]
key = "beta"
payload = { content_base64 = "AAE=" }

[[records]]
key = "gamma"
disabled = true
payload = { content = "ignored" }
"#;

fn entries() -> Result<Vec<Entry>, Box<dyn Error>> {
    let document: Document = parse_seed_str(SEED)?;
    let mut reader = PayloadReader::new(".", PayloadLimits::default());
    let mut entries = Vec::new();
    for record in document.records {
        entries.push(Entry {
            key: record.key,
            disabled: record.disabled,
            bytes: reader.read(record.payload.into_source()?)?,
        });
    }
    Ok(entries)
}

#[test]
fn second_apply_creates_nothing_and_preserves_existing_state() -> TestResult {
    let entries = entries()?;
    let mut store = MemoryStore::default();

    let first = ready(apply_all(&mut store, &entries))??;
    assert_eq!(
        first,
        ApplyReport {
            created: 2,
            unchanged: 0,
            skipped: 1
        }
    );
    assert!(!first.is_noop());
    assert_eq!(store.records.get("beta"), Some(&vec![0x00, 0x01]));

    store
        .records
        .insert("alpha".into(), b"edited by a client".to_vec());
    let second = ready(apply_all(&mut store, &entries))??;
    assert_eq!(
        second,
        ApplyReport {
            created: 0,
            unchanged: 2,
            skipped: 1
        }
    );
    assert!(second.is_noop());
    assert_eq!(second.total(), entries.len());
    assert_eq!(
        store.records.get("alpha").map(Vec::as_slice),
        Some(&b"edited by a client"[..])
    );
    assert!(!store.records.contains_key("gamma"));
    Ok(())
}

#[test]
fn a_failure_reports_its_index_and_the_completed_outcomes() -> TestResult {
    let entries = entries()?;
    let mut store = MemoryStore {
        fail_on: Some("beta".into()),
        ..MemoryStore::default()
    };
    let error = ready(apply_all(&mut store, &entries))?
        .err()
        .ok_or("no error")?;
    assert_eq!(error.index, 1);
    assert_eq!(error.source, StoreFailure("beta".into()));
    assert_eq!(error.completed.created, 1);
    assert_eq!(
        error.to_string(),
        "seed entry 1 failed: store rejected beta"
    );
    assert!(std::error::Error::source(&error).is_some());
    assert!(!store.records.contains_key("beta"));
    Ok(())
}

#[test]
fn report_counters_saturate_and_record_each_outcome() {
    let mut report = ApplyReport {
        created: usize::MAX,
        ..ApplyReport::default()
    };
    report.record(ApplyOutcome::Created);
    report.record(ApplyOutcome::Unchanged);
    report.record(ApplyOutcome::Skipped);
    assert_eq!(report.created, usize::MAX);
    assert_eq!((report.unchanged, report.skipped), (1, 1));
    assert_eq!(report.total(), usize::MAX);
}
