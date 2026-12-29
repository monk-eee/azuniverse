//! Conditional writes on real stores, on disk (WAL) and in shared-cache
//! memory, compared with the reference model. No test sleeps.

use std::collections::BTreeMap;
use std::error::Error;
use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use rusqlite::{OptionalExtension as _, Transaction};

use super::model::{Model, Op, Outcome, version};
use super::{
    Precondition, PreconditionFailed, Refused, VERSIONS_SQL, Version, Versioned, current_version,
    delete_version, list_versions, put_version, versions_migration,
};
use crate::{
    DiskLayout, Location, Migration, Schema, Store, StoreError, StoreOptions, Synchronous,
    user_version,
};

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

const ENTRIES_SQL: &str = "CREATE TABLE entries (key TEXT PRIMARY KEY, value INTEGER NOT NULL)";

const MIGRATIONS: &[Migration] = &[Migration::sql(1, ENTRIES_SQL), versions_migration(2)];

const SCHEMA: Schema = Schema {
    product: "Demo",
    store: "Entries",
    migrations: MIGRATIONS,
};

const KEYS: [&str; 3] = ["a", "b", "c"];

fn layout(root: &Path) -> DiskLayout {
    DiskLayout {
        directory: root.join("store"),
        database: "entries.sqlite3".into(),
        lock: "entries.lock".into(),
    }
}

fn options() -> StoreOptions {
    StoreOptions {
        readers: NonZeroUsize::new(2),
        synchronous: Synchronous::Normal,
        ..StoreOptions::default()
    }
}

fn v(sequence: u64) -> Result<Version, Box<dyn Error + Send + Sync>> {
    version(sequence).ok_or_else(|| "version 0 does not exist".into())
}

fn upsert(tx: &Transaction<'_>, key: &str, value: u8) -> rusqlite::Result<usize> {
    tx.execute(
        "INSERT INTO entries (key, value) VALUES (?1, ?2)
         ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        rusqlite::params![key, value],
    )
}

fn broken(error: impl std::fmt::Display) -> Outcome {
    Outcome::Broken(error.to_string())
}

/// Every row and every version, paired by key.
fn listing(tx: &Transaction<'_>) -> Result<Vec<(String, u8, Version)>, String> {
    let read = || -> rusqlite::Result<_> {
        let values: BTreeMap<String, u8> = tx
            .prepare("SELECT key, value FROM entries")?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<_, _>>()?;
        Ok((values, list_versions(tx)?))
    };
    let (values, versions) = read().map_err(|error| error.to_string())?;
    if !values.keys().eq(versions.iter().map(|(key, _)| key)) {
        return Err(format!("rows {values:?} and versions {versions:?} differ"));
    }
    Ok(values
        .into_iter()
        .zip(versions)
        .map(|((key, value), (_, version))| (key, value, version))
        .collect())
}

/// Runs `op` on the store and reports what it returned.
async fn execute(store: &Store, op: Op) -> Outcome {
    match op {
        Op::Get(key) => {
            let got = store
                .read(move |tx| -> rusqlite::Result<_> {
                    let value: Option<u8> = tx
                        .query_row("SELECT value FROM entries WHERE key = ?1", [key], |row| {
                            row.get(0)
                        })
                        .optional()?;
                    Ok((value, current_version(tx, key)?))
                })
                .await;
            match got {
                Ok(Ok((Some(value), Some(version)))) => Outcome::Got(Some((value, version))),
                Ok(Ok((None, None))) => Outcome::Got(None),
                Ok(Ok(mismatch)) => broken(format!("row and version disagree: {mismatch:?}")),
                Ok(Err(error)) => broken(error),
                Err(error) => broken(error),
            }
        }
        Op::Put(key, value, precondition) => {
            match store
                .write_if(key, precondition, move |tx, _, _| upsert(tx, key, value))
                .await
            {
                Ok(Ok(Versioned { version, .. })) => Outcome::Put(Ok(version)),
                Ok(Err(Refused::PreconditionFailed(failed))) => Outcome::Put(Err(failed)),
                Ok(Err(Refused::Op(error))) => broken(error),
                Err(error) => broken(error),
            }
        }
        Op::Rejected(key, precondition) => {
            match store
                .write_if(key, precondition, move |tx, _, _| {
                    upsert(tx, key, u8::MAX).map_err(|_| ())?;
                    Err::<(), ()>(())
                })
                .await
            {
                Ok(Ok(written)) => broken(format!("a refused write committed: {written:?}")),
                Ok(Err(refused)) => Outcome::Rejected(refused),
                Err(error) => broken(error),
            }
        }
        Op::Delete(key, precondition) => {
            match store
                .delete_if(key, precondition, move |tx, current| {
                    tx.execute("DELETE FROM entries WHERE key = ?1", [key])?;
                    Ok::<_, rusqlite::Error>(current.is_some())
                })
                .await
            {
                Ok(Ok(existed)) => Outcome::Deleted(Ok(existed)),
                Ok(Err(Refused::PreconditionFailed(failed))) => Outcome::Deleted(Err(failed)),
                Ok(Err(Refused::Op(error))) => broken(error),
                Err(error) => broken(error),
            }
        }
        Op::List => match store.read(|tx| Ok::<_, ()>(listing(tx))).await {
            Ok(Ok(Ok(entries))) => Outcome::Listed(entries),
            Ok(Ok(Err(error))) => broken(error),
            Ok(Err(())) => broken("unreachable"),
            Err(error) => broken(error),
        },
    }
}

/// Decodes four bytes into an operation whose versions are at most one past
/// the last the model issued, so stale, current and future versions all occur.
fn decode(chunk: &[u8; 4], issued: u64) -> Option<Op> {
    let &[kind, key, value, condition] = chunk;
    let key = KEYS[usize::from(key) % KEYS.len()];
    let sequence = 1 + u64::from(condition / 5) % (issued + 1);
    let precondition = match condition % 5 {
        0 => Precondition::Any,
        1 => Precondition::IfMatch(version(sequence)?),
        2 => Precondition::IfNoneMatch(version(sequence)?),
        3 => Precondition::IfMatchAny,
        _ => Precondition::IfNoneMatchAny,
    };
    Some(match kind % 5 {
        0 => Op::Get(key),
        1 => Op::Put(key, value, precondition),
        2 => Op::Rejected(key, precondition),
        3 => Op::Delete(key, precondition),
        _ => Op::List,
    })
}

/// Runs a generated sequence on a fresh store and the model side by side.
async fn matches_model(location: Location, input: &[u8]) -> Result<(), String> {
    let store = Store::open(location, SCHEMA, options())
        .await
        .map_err(|error| error.to_string())?;
    let mut model = Model::default();
    let mut history = Vec::new();
    for chunk in input.as_chunks::<4>().0 {
        let Some(op) = decode(chunk, model.issued()) else {
            continue;
        };
        history.push(op);
        let (actual, expected) = (execute(&store, op).await, model.apply(&op));
        let listed = execute(&store, Op::List).await;
        let expected_listing = model.apply(&Op::List);
        if actual != expected || listed != expected_listing {
            return Err(format!(
                "after {history:?}: got {actual:?} and {listed:?}, the model gives \
                 {expected:?} and {expected_listing:?}"
            ));
        }
    }
    // A last write shows whether a refusal consumed a version.
    let last = Op::Put(KEYS[0], 0, Precondition::Any);
    let (actual, expected) = (execute(&store, last).await, model.apply(&last));
    store.close().await.map_err(|error| error.to_string())?;
    (actual == expected)
        .then_some(())
        .ok_or_else(|| format!("after {history:?}: got {actual:?}, the model gives {expected:?}"))
}

fn check_sequences(iterations: usize, disk: bool) {
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => panic!("could not start a runtime: {error}"),
    };
    bolero::check!()
        .with_iterations(iterations)
        .with_max_len(4 * 40)
        .for_each(|input: &[u8]| {
            let outcome = runtime.block_on(async {
                if disk {
                    let root = tempfile::tempdir().map_err(|error| error.to_string())?;
                    matches_model(Location::Disk(layout(root.path())), input).await
                } else {
                    matches_model(Location::Memory, input).await
                }
            });
            assert_eq!(outcome, Ok(()));
        });
}

#[test]
fn generated_sequences_in_memory_match_the_model() {
    check_sequences(128, false);
}

#[test]
fn generated_sequences_on_disk_match_the_model() {
    check_sequences(8, true);
}

#[test]
fn the_model_follows_the_precondition_table() -> TestResult {
    let (one, two) = (v(1)?, v(2)?);
    let table = [
        (Precondition::Any, None, true),
        (Precondition::Any, Some(one), true),
        (Precondition::IfMatch(one), None, false),
        (Precondition::IfMatch(one), Some(one), true),
        (Precondition::IfMatch(one), Some(two), false),
        (Precondition::IfMatchAny, None, false),
        (Precondition::IfMatchAny, Some(one), true),
        (Precondition::IfNoneMatch(one), None, true),
        (Precondition::IfNoneMatch(one), Some(one), false),
        (Precondition::IfNoneMatch(one), Some(two), true),
        (Precondition::IfNoneMatchAny, None, true),
        (Precondition::IfNoneMatchAny, Some(one), false),
    ];
    for (precondition, current, holds) in table {
        let expected = if holds {
            Ok(())
        } else {
            Err(PreconditionFailed { current })
        };
        assert_eq!(
            precondition.check(current),
            expected,
            "{precondition:?} at {current:?}"
        );
    }
    Ok(())
}

#[test]
fn etags_round_trip_and_other_spellings_are_refused() -> TestResult {
    for sequence in [1, 0xab, u64::MAX] {
        let version = v(sequence)?;
        assert_eq!(Version::parse_etag(&version.etag()), Some(version));
    }
    for other in [
        "", "\"\"", "1", "\"0\"", "\"01\"", "\"+1\"", "W/\"1\"", "\"AB\"", "\"g\"",
    ] {
        assert_eq!(Version::parse_etag(other), None, "{other}");
    }
    Ok(())
}

async fn one_winner(location: Location) -> TestResult {
    const WRITERS: u8 = 32;
    let store = Store::open(location, SCHEMA, options()).await?;
    let first = match execute(&store, Op::Put("a", 0, Precondition::Any)).await {
        Outcome::Put(Ok(first)) => first,
        other => return Err(format!("setup gave {other:?}").into()),
    };
    let writers: Vec<_> = (1..=WRITERS)
        .map(|value| {
            let store = store.clone();
            tokio::spawn(async move {
                let op = Op::Put("a", value, Precondition::IfMatch(first));
                (value, execute(&store, op).await)
            })
        })
        .collect();
    let mut results = Vec::new();
    for writer in writers {
        results.push(writer.await?);
    }
    let winners: Vec<_> = results
        .iter()
        .filter_map(|(value, outcome)| match outcome {
            Outcome::Put(Ok(version)) => Some((*value, *version)),
            _ => None,
        })
        .collect();
    let [(value, version)] = winners[..] else {
        return Err(format!("expected one winner, got {winners:?}").into());
    };
    let refused = Outcome::Put(Err(PreconditionFailed {
        current: Some(version),
    }));
    let losers = results
        .iter()
        .filter(|(_, outcome)| *outcome == refused)
        .count();
    assert_eq!(losers, usize::from(WRITERS) - 1, "{results:?}");
    assert_eq!(
        execute(&store, Op::Get("a")).await,
        Outcome::Got(Some((value, version)))
    );
    assert_eq!(version, v(2)?, "losers consume no version");
    store.close().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn concurrent_if_match_writers_on_disk_have_one_winner() -> TestResult {
    let root = tempfile::tempdir()?;
    one_winner(Location::Disk(layout(root.path()))).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn concurrent_if_match_writers_in_memory_have_one_winner() -> TestResult {
    one_winner(Location::Memory).await
}

#[derive(Debug)]
struct Event {
    started: u64,
    returned: u64,
    op: Op,
    outcome: Outcome,
}

/// Searches for an order of `pending` that the model accepts, taking first
/// only an operation that started before every other pending one returned.
fn linearizable(model: &Model, pending: &[&Event]) -> bool {
    let Some(first_return) = pending.iter().map(|event| event.returned).min() else {
        return true;
    };
    pending.iter().enumerate().any(|(index, event)| {
        if event.started > first_return {
            return false;
        }
        let mut next = model.clone();
        if next.apply(&event.op) != event.outcome {
            return false;
        }
        let mut rest = pending.to_vec();
        rest.remove(index);
        linearizable(&next, &rest)
    })
}

async fn observe(clock: &AtomicU64, store: &Store, op: Op) -> Event {
    let started = clock.fetch_add(1, Ordering::SeqCst);
    let outcome = execute(store, op).await;
    let returned = clock.fetch_add(1, Ordering::SeqCst);
    Event {
        started,
        returned,
        op,
        outcome,
    }
}

/// Runs concurrent programs on real threads many times and checks that each
/// recorded history has an order the model accepts. Unlike a `shuttle` test,
/// the schedules are whatever the operating system picks.
async fn histories_are_linearizable(rounds: usize, location: impl Fn() -> Location) -> TestResult {
    let first = v(1)?;
    let programs: [&[Op]; 3] = [
        &[
            Op::Put("a", 2, Precondition::IfMatch(first)),
            Op::Get("a"),
            Op::Rejected("a", Precondition::IfNoneMatchAny),
        ],
        &[
            Op::Put("a", 3, Precondition::IfMatch(first)),
            Op::Delete("a", Precondition::IfNoneMatch(first)),
        ],
        &[
            Op::List,
            Op::Put("b", 4, Precondition::IfNoneMatchAny),
            Op::Put("b", 5, Precondition::IfNoneMatchAny),
        ],
    ];
    for _ in 0..rounds {
        let store = Store::open(location(), SCHEMA, options()).await?;
        let mut model = Model::default();
        let setup = Op::Put("a", 1, Precondition::Any);
        assert_eq!(execute(&store, setup).await, model.apply(&setup));
        let clock = Arc::new(AtomicU64::new(0));
        let threads: Vec<_> = programs
            .iter()
            .map(|program| {
                let (store, clock, program) = (store.clone(), Arc::clone(&clock), program.to_vec());
                tokio::spawn(async move {
                    let mut events = Vec::new();
                    for op in program {
                        events.push(observe(&clock, &store, op).await);
                    }
                    events
                })
            })
            .collect();
        let mut history = Vec::new();
        for thread in threads {
            history.extend(thread.await?);
        }
        history.push(observe(&clock, &store, Op::List).await);
        let pending: Vec<_> = history.iter().collect();
        assert!(
            linearizable(&model, &pending),
            "history is not linearizable: {history:#?}"
        );
        store.close().await?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_histories_in_memory_are_linearizable() -> TestResult {
    histories_are_linearizable(64, || Location::Memory).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_histories_on_disk_are_linearizable() -> TestResult {
    let root = tempfile::tempdir()?;
    let next = AtomicU64::new(0);
    histories_are_linearizable(4, || {
        let n = next.fetch_add(1, Ordering::Relaxed);
        Location::Disk(DiskLayout {
            directory: root.path().join(format!("store-{n}")),
            ..layout(root.path())
        })
    })
    .await
}

const BEFORE: Schema = Schema {
    migrations: &[Migration::sql(1, ENTRIES_SQL)],
    ..SCHEMA
};

fn backfill(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute_batch(VERSIONS_SQL)?;
    let keys = tx
        .prepare("SELECT key FROM entries ORDER BY key")?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    for key in keys {
        if let Err(failed) = put_version(tx, &key, Precondition::Any)? {
            return Err(rusqlite::Error::ToSqlConversionFailure(Box::new(failed)));
        }
    }
    Ok(())
}

const BACKFILLED: Schema = Schema {
    migrations: &[
        Migration::sql(1, ENTRIES_SQL),
        Migration::function(2, backfill),
    ],
    ..SCHEMA
};

async fn version_tables(store: &Store) -> Result<i64, StoreError> {
    store
        .read(|tx| {
            tx.query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE name LIKE 'azuniverse_%'",
                [],
                |row| row.get(0),
            )
        })
        .await?
        .map_err(StoreError::from)
}

/// Writes a database with today's product schema, with no version tables.
async fn fixture(root: &Path) -> TestResult {
    let store = Store::open(Location::Disk(layout(root)), BEFORE, options()).await?;
    store
        .write(|tx| {
            upsert(tx, "a", 1)?;
            upsert(tx, "b", 2)
        })
        .await??;
    store.close().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn an_existing_database_opens_unchanged_and_migrates_on_request() -> TestResult {
    let root = tempfile::tempdir()?;
    fixture(root.path()).await?;

    let unchanged = Store::open(Location::Disk(layout(root.path())), BEFORE, options()).await?;
    assert_eq!(
        version_tables(&unchanged).await?,
        0,
        "the store adds no tables itself"
    );
    let missing = unchanged
        .write_if("a", Precondition::Any, |_, _, _| Ok::<_, ()>(()))
        .await;
    assert!(matches!(missing, Err(StoreError::Sqlite(_))), "{missing:?}");
    unchanged.close().await?;

    let migrated = Store::open(Location::Disk(layout(root.path())), SCHEMA, options()).await?;
    assert_eq!(migrated.read(|tx| user_version(tx)).await??, 2);
    let rows: i64 = migrated
        .read(|tx| tx.query_row("SELECT COUNT(*) FROM entries", [], |row| row.get(0)))
        .await??;
    assert_eq!(rows, 2, "rows survive the migration");
    assert_eq!(
        migrated.version("a").await?,
        None,
        "rows from before the migration have no version"
    );
    assert_eq!(
        execute(&migrated, Op::Put("a", 7, Precondition::IfNoneMatchAny)).await,
        Outcome::Put(Ok(v(1)?))
    );
    migrated.close().await?;

    let reopened = Store::open(Location::Disk(layout(root.path())), SCHEMA, options()).await?;
    assert_eq!(
        reopened.version("a").await?,
        Some(v(1)?),
        "versions persist"
    );
    assert_eq!(reopened.version("b").await?, None);
    reopened.close().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_backfilling_migration_versions_existing_rows() -> TestResult {
    let root = tempfile::tempdir()?;
    fixture(root.path()).await?;
    let store = Store::open(Location::Disk(layout(root.path())), BACKFILLED, options()).await?;
    assert_eq!(
        execute(&store, Op::List).await,
        Outcome::Listed(vec![("a".into(), 1, v(1)?), ("b".into(), 2, v(2)?)])
    );
    assert_eq!(
        execute(&store, Op::Put("a", 9, Precondition::IfNoneMatchAny)).await,
        Outcome::Put(Err(PreconditionFailed {
            current: Some(v(1)?)
        }))
    );
    store.close().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deleted_entry_never_gets_an_old_version_back() -> TestResult {
    let store = Store::open(Location::Memory, SCHEMA, options()).await?;
    let first = v(1)?;
    assert_eq!(
        execute(&store, Op::Put("a", 1, Precondition::Any)).await,
        Outcome::Put(Ok(first))
    );
    assert_eq!(
        execute(&store, Op::Delete("a", Precondition::IfMatch(first))).await,
        Outcome::Deleted(Ok(true))
    );
    assert_eq!(
        execute(&store, Op::Put("a", 1, Precondition::IfNoneMatchAny)).await,
        Outcome::Put(Ok(v(2)?))
    );
    assert_eq!(
        execute(&store, Op::Put("a", 2, Precondition::IfMatch(first))).await,
        Outcome::Put(Err(PreconditionFailed {
            current: Some(v(2)?)
        })),
        "a client holding the old ETag cannot overwrite the new entry"
    );
    store.close().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_leftover_version_can_be_listed_and_removed() -> TestResult {
    let store = Store::open(Location::Memory, SCHEMA, options()).await?;
    for key in ["a", "b"] {
        execute(&store, Op::Put(key, 1, Precondition::Any)).await;
    }
    store
        .write(|tx| tx.execute("DELETE FROM entries WHERE key = 'a'", []))
        .await??;
    assert_eq!(
        store.versions().await?,
        [("a".to_owned(), v(1)?), ("b".to_owned(), v(2)?)],
        "a row deleted outside delete_if keeps its version"
    );
    assert_eq!(
        execute(&store, Op::Put("a", 3, Precondition::IfNoneMatchAny)).await,
        Outcome::Put(Err(PreconditionFailed {
            current: Some(v(1)?)
        }))
    );
    let removed = store
        .write(|tx| delete_version(tx, "a", Precondition::Any))
        .await??;
    assert_eq!(removed, Ok(true));
    assert_eq!(store.versions().await?, [("b".to_owned(), v(2)?)]);
    assert_eq!(
        execute(&store, Op::Put("a", 3, Precondition::IfNoneMatchAny)).await,
        Outcome::Put(Ok(v(3)?))
    );
    store.close().await?;
    Ok(())
}
