//! Real SQLite stores on disk (WAL) and in shared-cache memory. No test sleeps.

use std::error::Error;
use std::num::NonZeroUsize;
use std::path::Path;
use std::pin::pin;
use std::task::Poll;

use future_assert::{FutureTestExt as _, poll_once};

use azuniverse_store::rusqlite::{self, Transaction};
use azuniverse_store::{
    DiskLayout, Location, Migration, Schema, Store, StoreError, StoreOptions, inspect, user_version,
};

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

const MIGRATIONS: &[Migration] = &[
    Migration::sql(
        1,
        "CREATE TABLE items (task INTEGER NOT NULL, step INTEGER NOT NULL, PRIMARY KEY (task, step))",
    ),
    Migration::sql(
        4,
        "CREATE TABLE counters (name TEXT PRIMARY KEY, value INTEGER NOT NULL)",
    ),
];

const SCHEMA: Schema = Schema {
    product: "Demo",
    store: "Items",
    migrations: MIGRATIONS,
};

fn layout(root: &Path) -> DiskLayout {
    DiskLayout {
        directory: root.join("store"),
        database: "items.sqlite3".into(),
        lock: "items.lock".into(),
    }
}

fn options(readers: usize, queue: usize) -> StoreOptions {
    StoreOptions {
        readers: NonZeroUsize::new(readers),
        write_queue: NonZeroUsize::new(queue).unwrap_or(NonZeroUsize::MIN),
        ..StoreOptions::default()
    }
}

async fn insert(store: &Store, task: i64, step: i64) -> Result<(), Box<dyn Error + Send + Sync>> {
    store
        .write(move |tx: &Transaction<'_>| {
            tx.execute(
                "INSERT INTO items (task, step) VALUES (?1, ?2)",
                [task, step],
            )
        })
        .await??;
    Ok(())
}

async fn count(store: &Store, task: Option<i64>) -> Result<i64, Box<dyn Error + Send + Sync>> {
    Ok(store
        .read(move |tx: &Transaction<'_>| match task {
            Some(task) => tx.query_row(
                "SELECT COUNT(*) FROM items WHERE task = ?1",
                [task],
                |row| row.get(0),
            ),
            None => tx.query_row("SELECT COUNT(*) FROM items", [], |row| row.get(0)),
        })
        .await??)
}

fn pragma(path: &Path, name: &str) -> rusqlite::Result<String> {
    let db = rusqlite::Connection::open(path)?;
    db.query_row(&format!("PRAGMA {name}"), [], |row| {
        row.get::<_, rusqlite::types::Value>(0)
    })
    .map(|value| match value {
        rusqlite::types::Value::Text(text) => text,
        rusqlite::types::Value::Integer(number) => number.to_string(),
        other => format!("{other:?}"),
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn disk_store_uses_wal_and_migrates_once_across_restarts() -> TestResult {
    let root = tempfile::tempdir()?;
    let layout = layout(root.path());
    let store = Store::open(Location::Disk(layout.clone()), SCHEMA, options(2, 8)).await?;
    insert(&store, 1, 1).await?;
    store.close().await?;
    assert_eq!(pragma(&layout.database_path(), "journal_mode")?, "wal");
    assert_eq!(inspect(&layout, &SCHEMA)?, Some(4));

    let reopened = Store::open(Location::Disk(layout.clone()), SCHEMA, options(2, 8)).await?;
    assert_eq!(
        count(&reopened, None).await?,
        1,
        "data survives and migrations do not rerun"
    );
    let version = reopened
        .read(|tx: &Transaction<'_>| user_version(tx))
        .await??;
    assert_eq!(version, 4);
    reopened.close().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_newer_database_is_refused_without_change() -> TestResult {
    let root = tempfile::tempdir()?;
    let layout = layout(root.path());
    Store::open(Location::Disk(layout.clone()), SCHEMA, options(2, 8))
        .await?
        .close()
        .await?;
    rusqlite::Connection::open(layout.database_path())?.pragma_update(None, "user_version", 9)?;

    let refused = Store::open(Location::Disk(layout.clone()), SCHEMA, options(2, 8)).await;
    assert!(matches!(
        refused,
        Err(StoreError::NewerSchema {
            found: 9,
            supported: 4,
            ..
        })
    ));
    assert!(matches!(
        inspect(&layout, &SCHEMA),
        Err(StoreError::NewerSchema { found: 9, .. })
    ));
    assert_eq!(pragma(&layout.database_path(), "user_version")?, "9");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_held_directory_is_refused_until_the_holder_closes() -> TestResult {
    let root = tempfile::tempdir()?;
    let layout = layout(root.path());
    let first = Store::open(Location::Disk(layout.clone()), SCHEMA, options(2, 8)).await?;
    let second = Store::open(Location::Disk(layout.clone()), SCHEMA, options(2, 8)).await;
    assert!(
        matches!(&second, Err(StoreError::Locked { path }) if path.ends_with("items.lock")),
        "{:?}",
        second.err()
    );
    first.close().await?;
    Store::open(Location::Disk(layout), SCHEMA, options(2, 8))
        .await?
        .close()
        .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn linked_store_directories_are_refused() -> TestResult {
    let root = tempfile::tempdir()?;
    let outside = tempfile::tempdir()?;
    let link = root.path().join("store");
    if !make_dir_link(outside.path(), &link)? {
        eprintln!("skipping: this platform or user cannot create directory links");
        return Ok(());
    }
    let result = Store::open(Location::Disk(layout(root.path())), SCHEMA, options(2, 8)).await;
    assert!(
        matches!(result, Err(StoreError::Link { .. })),
        "{:?}",
        result.err()
    );
    assert!(
        std::fs::read_dir(outside.path())?.next().is_none(),
        "nothing written through the link"
    );
    Ok(())
}

fn make_dir_link(target: &Path, link: &Path) -> std::io::Result<bool> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).map(|()| true)
    }
    #[cfg(windows)]
    {
        if std::os::windows::fs::symlink_dir(target, link).is_ok() {
            return Ok(true);
        }
        let status = std::process::Command::new("cmd")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(link)
            .arg(target)
            .stdout(std::process::Stdio::null())
            .status()?;
        Ok(status.success())
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (target, link);
        Ok(false)
    }
}

async fn read_your_writes(location: Location) -> TestResult {
    let store = Store::open(location, SCHEMA, options(4, 8)).await?;
    for step in 0..20 {
        insert(&store, 7, step).await?;
        // Every reader in turn must already see the committed row.
        for _ in 0..store.reader_count() {
            assert_eq!(count(&store, Some(7)).await?, step + 1);
        }
    }
    let rejected = store
        .write(|tx: &Transaction<'_>| -> Result<(), &str> {
            tx.execute("INSERT INTO items (task, step) VALUES (99, 0)", [])
                .map_err(|_| "insert")?;
            Err("product validation failed")
        })
        .await?;
    assert_eq!(rejected, Err("product validation failed"));
    assert_eq!(
        count(&store, Some(99)).await?,
        0,
        "a failed write rolls back"
    );
    store.close().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn disk_reads_observe_every_returned_write() -> TestResult {
    let root = tempfile::tempdir()?;
    read_your_writes(Location::Disk(layout(root.path()))).await
}

#[tokio::test(flavor = "multi_thread")]
async fn memory_reads_observe_every_returned_write() -> TestResult {
    read_your_writes(Location::Memory).await
}

#[tokio::test(flavor = "multi_thread")]
async fn memory_stores_are_private_to_their_handle() -> TestResult {
    let first = Store::open(Location::Memory, SCHEMA, options(2, 8)).await?;
    let second = Store::open(Location::Memory, SCHEMA, options(2, 8)).await?;
    insert(&first, 1, 1).await?;
    assert_eq!(count(&second, None).await?, 0);
    first.close().await?;
    second.close().await?;
    Ok(())
}

async fn stress(location: Location) -> TestResult {
    const TASKS: i64 = 32;
    const STEPS: i64 = 40;
    let store = Store::open(location, SCHEMA, options(4, 16)).await?;
    let workers: Vec<_> = (0..TASKS)
        .map(|task| {
            let store = store.clone();
            tokio::spawn(async move {
                for step in 0..STEPS {
                    insert(&store, task, step).await?;
                    let seen = count(&store, Some(task)).await?;
                    if seen != step + 1 {
                        return Err(format!("task {task} saw {seen} rows after step {step}").into());
                    }
                    count(&store, None).await?;
                }
                Ok::<_, Box<dyn Error + Send + Sync>>(())
            })
        })
        .collect();
    for worker in workers {
        worker.await??;
    }
    assert_eq!(count(&store, None).await?, TASKS * STEPS);
    store.close().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn thirty_two_mixed_tasks_on_disk_never_see_busy_errors() -> TestResult {
    let root = tempfile::tempdir()?;
    stress(Location::Disk(layout(root.path()))).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn thirty_two_mixed_tasks_in_memory_never_see_lock_errors() -> TestResult {
    stress(Location::Memory).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_full_queue_holds_callers_back_and_close_drains_it() -> TestResult {
    let store = Store::open(Location::Memory, SCHEMA, options(2, 1)).await?;
    let (release, gate) = std::sync::mpsc::channel::<()>();
    let (started, running) = tokio::sync::oneshot::channel::<()>();

    let blocker = tokio::spawn({
        let store = store.clone();
        async move {
            store
                .write(move |tx: &Transaction<'_>| {
                    let _ = started.send(());
                    let _ = gate.recv();
                    tx.execute("INSERT INTO items (task, step) VALUES (0, 0)", [])
                })
                .await
        }
    });
    running.await?;
    assert_eq!(
        store.available_write_slots(),
        1,
        "the running write left the queue"
    );
    let queued = tokio::spawn({
        let store = store.clone();
        async move {
            insert(&store, 0, 1)
                .await
                .map_err(|error| error.to_string())
        }
    });
    let mut yields = 0;
    while store.available_write_slots() > 0 {
        yields += 1;
        if yields > 100_000 {
            return Err("the queued write never took its slot".into());
        }
        tokio::task::yield_now().await;
    }
    // The writer is busy and the only slot is taken, so this write can only be
    // waiting for queue space.
    let mut held = pin!(insert(&store, 0, 2));
    for _ in 0..1_000 {
        if let Poll::Ready(result) = poll_once(&mut held) {
            return Err(format!("write was not held back: {result:?}").into());
        }
        assert_eq!(store.available_write_slots(), 0);
        tokio::task::yield_now().await;
    }

    release.send(())?;
    blocker.await???;
    queued.await??;
    held.await?;
    let closing = store.clone();
    closing.close().await?;
    assert!(
        matches!(insert(&store, 0, 3).await, Err(error) if error.to_string() == "the store is closed")
    );
    assert!(
        matches!(count(&store, None).await, Err(error) if error.to_string() == "the store is closed")
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn close_waits_for_queued_writes_to_commit() -> TestResult {
    let root = tempfile::tempdir()?;
    let layout = layout(root.path());
    let store = Store::open(Location::Disk(layout.clone()), SCHEMA, options(2, 64)).await?;
    let writes: Vec<_> = (0..50)
        .map(|step| {
            let store = store.clone();
            tokio::spawn(async move {
                insert(&store, 5, step)
                    .await
                    .map_err(|error| error.to_string())
            })
        })
        .collect();
    for write in writes {
        write.await??;
    }
    store.close().await?;
    let db = rusqlite::Connection::open(layout.database_path())?;
    let rows: i64 = db.query_row("SELECT COUNT(*) FROM items", [], |row| row.get(0))?;
    assert_eq!(rows, 50);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn panicking_operations_are_errors_and_the_store_keeps_working() -> TestResult {
    let store = Store::open(Location::Memory, SCHEMA, options(2, 4)).await?;
    let write = store
        .write(|_: &Transaction<'_>| -> Result<(), rusqlite::Error> {
            std::panic::resume_unwind(Box::new("writer failure"))
        })
        .await;
    assert!(matches!(write, Err(StoreError::Panicked)));
    let read = store
        .read(|_: &Transaction<'_>| -> Result<(), rusqlite::Error> {
            std::panic::resume_unwind(Box::new("reader failure"))
        })
        .await;
    assert!(matches!(read, Err(StoreError::Panicked)));
    insert(&store, 1, 1).await?;
    for _ in 0..store.reader_count() {
        assert_eq!(
            count(&store, None).await?,
            1,
            "every reader is still pooled"
        );
    }
    store.close().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn closed_stores_refuse_work_on_the_first_poll() -> TestResult {
    let store = Store::open(Location::Memory, SCHEMA, options(2, 4)).await?;
    let handle = store.clone();
    store.close().await?;
    let write = handle
        .write(|tx: &Transaction<'_>| {
            tx.execute("INSERT INTO items (task, step) VALUES (1, 1)", [])
        })
        .unwrap_ready();
    assert!(matches!(write, Err(StoreError::Closed)), "{write:?}");
    let read = handle
        .read(|tx: &Transaction<'_>| tx.query_row("SELECT 1", [], |row| row.get::<_, i64>(0)))
        .unwrap_ready();
    assert!(matches!(read, Err(StoreError::Closed)), "{read:?}");
    assert_eq!(handle.available_write_slots(), 0);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_caller_supplied_spawner_serves_open_reads_and_close() -> TestResult {
    let spawner = azuniverse_store::anyspawn::Spawner::new_tokio(tokio::runtime::Handle::current());
    let store = Store::open_with(Location::Memory, SCHEMA, options(2, 4), spawner).await?;
    insert(&store, 3, 0).await?;
    assert_eq!(count(&store, Some(3)).await?, 1);
    insert(&store, 3, 1).await?;
    assert_eq!(count(&store, Some(3)).await?, 2);
    store.close().await?;
    Ok(())
}
