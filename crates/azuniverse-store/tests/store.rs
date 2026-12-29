//! Real SQLite stores on disk (WAL) and in shared-cache memory. No test sleeps.

use std::cell::RefCell;
use std::convert::Infallible;
use std::error::Error;
use std::num::NonZeroUsize;
use std::path::Path;
use std::pin::pin;
use std::sync::mpsc;
use std::task::Poll;
use std::time::{Duration, Instant};

use future_assert::{FutureTestExt as _, poll_once};

use azuniverse_store::rusqlite::{self, Transaction};
use azuniverse_store::{
    BlobTarget, DirectoryLock, DiskLayout, InspectOptions, Location, Migration, PostCommit, Schema,
    Store, StoreError, StoreOptions, inspect, inspect_with_options, is_link, lock_directory,
    sync_directory, user_version,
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

/// Two tables, written in one order and read in the other.
async fn opposite_orders(location: Location) -> TestResult {
    let store = Store::open(location, SCHEMA, options(4, 16)).await?;
    let mut tasks = tokio::task::JoinSet::new();
    for task in 0..8 {
        let store = store.clone();
        tasks.spawn(async move {
            for step in 0..400 {
                if task < 2 {
                    store
                        .write(move |tx| -> rusqlite::Result<()> {
                            tx.execute("INSERT INTO items VALUES (?1, ?2)", [task, step])?;
                            tx.execute(
                                "INSERT INTO counters VALUES ('items', 1)
                                 ON CONFLICT (name) DO UPDATE SET value = value + 1",
                                [],
                            )?;
                            Ok(())
                        })
                        .await??;
                } else {
                    let (counted, stored) = store
                        .read(|tx| -> rusqlite::Result<(i64, i64)> {
                            let counted = tx.query_row(
                                "SELECT COALESCE(SUM(value), 0) FROM counters",
                                [],
                                |row| row.get(0),
                            )?;
                            let stored =
                                tx.query_row("SELECT COUNT(*) FROM items", [], |row| row.get(0))?;
                            Ok((counted, stored))
                        })
                        .await??;
                    assert_eq!(counted, stored);
                }
            }
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        });
    }
    while let Some(task) = tasks.join_next().await {
        task??;
    }
    store.close().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn reads_and_writes_of_two_tables_never_fail_on_disk() -> TestResult {
    let root = tempfile::tempdir()?;
    opposite_orders(Location::Disk(layout(root.path()))).await
}

#[tokio::test(flavor = "multi_thread")]
async fn reads_and_writes_of_two_tables_never_fail_in_memory() -> TestResult {
    opposite_orders(Location::Memory).await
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

thread_local! {
    static WRITER_EXIT: RefCell<Option<mpsc::Sender<()>>> = const { RefCell::new(None) };
}

/// Disconnects when the store's writer thread ends.
async fn watch_writer(store: &Store) -> Result<mpsc::Receiver<()>, StoreError> {
    let (alive, ended) = mpsc::channel();
    store
        .with_writer(move |_| {
            WRITER_EXIT.with(|slot| slot.replace(Some(alive)));
            Ok::<_, Infallible>(())
        })
        .await?
        .unwrap_or_else(|never| match never {});
    Ok(ended)
}

#[tokio::test(flavor = "multi_thread")]
async fn dropping_the_last_clone_ends_the_writer_thread() -> TestResult {
    let root = tempfile::tempdir()?;
    for location in [Location::Memory, Location::Disk(layout(root.path()))] {
        let store = Store::open(location, SCHEMA, options(2, 8)).await?;
        let ended = watch_writer(&store).await?;
        let clone = store.clone();
        drop(store);
        insert(&clone, 1, 1).await?;
        drop(clone);
        assert_eq!(
            ended.recv_timeout(Duration::from_secs(10)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_queued_write_can_hold_the_last_clone() -> TestResult {
    let store = Store::open(Location::Memory, SCHEMA, options(2, 8)).await?;
    let ended = watch_writer(&store).await?;
    let (release, held) = mpsc::channel::<()>();
    let clone = store.clone();
    {
        let mut write = pin!(store.with_writer(move |_| {
            let _ = held.recv();
            drop(clone);
            Ok::<_, Infallible>(())
        }));
        assert!(poll_once(&mut write).is_pending());
    }
    drop(store);
    drop(release);
    // Less than the 5 seconds a drop may wait: the writer must not wait for itself.
    assert_eq!(
        ended.recv_timeout(Duration::from_secs(4)),
        Err(mpsc::RecvTimeoutError::Disconnected)
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[expect(
    clippy::disallowed_methods,
    reason = "watches a real writer thread, so the window is host time"
)]
async fn a_dropped_store_keeps_its_directory_until_queued_writes_are_saved() -> TestResult {
    let root = tempfile::tempdir()?;
    let layout = layout(root.path());
    let store = Store::open(Location::Disk(layout.clone()), SCHEMA, options(2, 8)).await?;
    let (release, held) = mpsc::channel::<()>();
    {
        let mut gate = pin!(store.with_writer(move |_| {
            let _ = held.recv();
            Ok::<_, Infallible>(())
        }));
        assert!(poll_once(&mut gate).is_pending());
        for step in 0..5 {
            let mut write = pin!(insert(&store, 1, step));
            assert!(poll_once(&mut write).is_pending());
        }
    }
    let dropping = std::thread::spawn(move || drop(store));
    let lock_file = layout.directory.join(&layout.lock);
    let started = Instant::now();
    while started.elapsed() < Duration::from_millis(200) {
        assert!(matches!(
            lock_directory(&lock_file),
            Err(StoreError::Locked { .. })
        ));
        std::thread::yield_now();
    }
    drop(release);
    dropping.join().map_err(|_| "dropping the store panicked")?;

    let reopened = Store::open(Location::Disk(layout), SCHEMA, options(2, 8)).await?;
    assert_eq!(count(&reopened, Some(1)).await?, 5);
    reopened.close().await?;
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

#[test]
fn public_helpers_lock_sync_inspect_and_detect_links() -> TestResult {
    let root = tempfile::tempdir()?;
    let dir = root.path().join("data");
    let lock_path = dir.join("service.lock");

    // lock_directory creates parent directory, acquires exclusive lock, and syncs directory.
    let guard = lock_directory(&lock_path)?;
    assert_eq!(guard.path(), lock_path.as_path());
    sync_directory(&dir)?;
    assert!(!is_link(&std::fs::symlink_metadata(&dir)?));
    assert!(!is_link(&std::fs::symlink_metadata(&lock_path)?));

    // A second lock attempt on the same file fails with StoreError::Locked.
    assert!(matches!(
        lock_directory(&lock_path),
        Err(StoreError::Locked { path }) if path == lock_path
    ));
    drop(guard);

    // After drop, acquiring through DirectoryLock::acquire succeeds.
    let reacquired = DirectoryLock::acquire(&dir, "service.lock")?;
    drop(reacquired);

    // A directory at the lock path is rejected with NotAFile.
    let dir_lock = dir.join("not-a-file.lock");
    std::fs::create_dir(&dir_lock)?;
    assert!(matches!(
        lock_directory(&dir_lock),
        Err(StoreError::NotAFile { path }) if path == dir_lock
    ));

    // inspect_with_options reports database path + (found, supported) and validates content dir.
    let store_layout = layout(root.path());
    let content_dir = store_layout.directory.join("content");
    let inspect_opts = InspectOptions::default().with_content_directory(&content_dir);
    assert_eq!(
        inspect_with_options(&store_layout, &SCHEMA, &inspect_opts)?,
        None
    );

    std::fs::create_dir_all(&store_layout.directory)?;
    {
        let mut db = rusqlite::Connection::open(store_layout.database_path())?;
        SCHEMA.migrate(&mut db)?;
    }
    let report = inspect_with_options(&store_layout, &SCHEMA, &inspect_opts)?
        .ok_or("expected inspection report")?;
    assert_eq!(report.database_path, store_layout.database_path());
    assert_eq!(report.schema_version(), (4, 4));

    // A regular file where the content directory belongs fails inspection.
    std::fs::write(&content_dir, b"not a directory")?;
    assert!(matches!(
        inspect_with_options(&store_layout, &SCHEMA, &inspect_opts),
        Err(StoreError::NotADirectory { path }) if path == content_dir
    ));

    // Replacing it with a real directory passes inspection.
    std::fs::remove_file(&content_dir)?;
    std::fs::create_dir(&content_dir)?;
    let report = inspect_with_options(&store_layout, &SCHEMA, &inspect_opts)?
        .ok_or("expected inspection report with content dir")?;
    assert_eq!(report.schema_version(), (4, 4));
    Ok(())
}

#[test]
fn store_runs_on_arty_spawner_without_a_tokio_runtime() -> TestResult {
    let root = tempfile::tempdir()?;
    let layout = layout(root.path());
    let runtime = arty::runtime::Runtime::builder()
        .name("store-arty")
        .thread_pool(arty::runtime::ThreadPool::new().async_workers(2))
        .monitor(arty::runtime::policy::MonitorPolicy::disabled())
        .build()?;
    let outcome = runtime.scheduler().block_on(async move |cx| {
        let spawner = azuniverse_store::anyspawn::Spawner::new_arty(cx.scheduler().clone());
        let store = Store::open_with(Location::Disk(layout), SCHEMA, options(2, 8), spawner)
            .await
            .map_err(|e| e.to_string())?;
        store
            .write(|tx| tx.execute("INSERT INTO items (task, step) VALUES (10, 1)", []))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
        let seen: i64 = store
            .read(|tx| tx.query_row("SELECT COUNT(*) FROM items", [], |row| row.get(0)))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
        store.reopen_readers().await.map_err(|e| e.to_string())?;
        let deferred_ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = std::sync::Arc::clone(&deferred_ran);
        store
            .write_then_deferred(
                |tx| -> Result<PostCommit<(), ()>, rusqlite::Error> {
                    tx.execute("INSERT INTO items (task, step) VALUES (10, 2)", [])?;
                    Ok(PostCommit::new((), ()))
                },
                move |()| {
                    flag.store(true, std::sync::atomic::Ordering::SeqCst);
                },
            )
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
        store.drain_deferred().await;
        if !deferred_ran.load(std::sync::atomic::Ordering::SeqCst) {
            return Err("deferred hook did not run on arty".into());
        }
        let after: i64 = store
            .read(|tx| tx.query_row("SELECT COUNT(*) FROM items", [], |row| row.get(0)))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
        store.close().await.map_err(|e| e.to_string())?;
        Ok::<_, String>((seen, after))
    })?;
    let _ = runtime.stop();
    let (seen, after) = outcome.map_err(|e| format!("arty store failed: {e}"))?;
    assert_eq!((seen, after), (1, 2));
    Ok(())
}

const BLOB_SCHEMA: Schema = Schema {
    product: "Demo",
    store: "Blobs",
    migrations: &[Migration::sql(
        1,
        "CREATE TABLE blobs (id INTEGER PRIMARY KEY, payload BLOB NOT NULL)",
    )],
};

async fn verify_incremental_blob_io(location: Location) -> TestResult {
    let store = Store::open(location, BLOB_SCHEMA, options(2, 8)).await?;
    let rowid = store
        .write(|tx| {
            tx.execute("INSERT INTO blobs (payload) VALUES (zeroblob(16))", [])?;
            Ok::<_, rusqlite::Error>(tx.last_insert_rowid())
        })
        .await??;

    let target = BlobTarget::main("blobs", "payload", rowid);
    store.write_blob(target, 0, b"hello ".to_vec()).await?;
    store.write_blob(target, 6, b"azuniverse".to_vec()).await?;

    let slice = store.read_blob(target, 6, 10).await?;
    assert_eq!(slice, b"azuniverse");
    let full = store.read_blob(target, 0, 16).await?;
    assert_eq!(full, b"hello azuniverse");

    // Streaming read/write via raw Blob handle.
    store
        .write_blob_with(target, |blob| blob.write_at(b"WORLD", 6))
        .await??;
    let updated = store
        .read_blob_with(target, |blob| {
            let mut buf = [0u8; 11];
            blob.read_at_exact(&mut buf, 0)?;
            Ok::<_, rusqlite::Error>(buf)
        })
        .await??;
    assert_eq!(&updated, b"hello WORLD");

    // Out-of-bounds read/write are cleanly rejected without panicking.
    assert!(matches!(
        store.read_blob(target, 12, 8).await,
        Err(StoreError::BlobRangeOutOfBounds {
            offset: 12,
            len: 8,
            blob_len: 16
        })
    ));
    assert!(matches!(
        store.write_blob(target, 14, b"123".to_vec()).await,
        Err(StoreError::BlobRangeOutOfBounds {
            offset: 14,
            len: 3,
            blob_len: 16
        })
    ));

    store.close().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn incremental_blob_io_works_on_disk_and_in_memory() -> TestResult {
    let root = tempfile::tempdir()?;
    verify_incremental_blob_io(Location::Disk(layout(root.path()))).await?;
    verify_incremental_blob_io(Location::Memory).await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn write_then_runs_post_commit_off_writer_and_skips_on_rollback() -> TestResult {
    let root = tempfile::tempdir()?;
    let retired = root.path().join("retired.extent");
    std::fs::write(&retired, b"old extent")?;

    let store = Store::open(Location::Disk(layout(root.path())), SCHEMA, options(2, 8)).await?;

    // Rollback must never run the post-commit callback.
    let ran_on_rollback = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = std::sync::Arc::clone(&ran_on_rollback);
    let rollback = store
        .write_then(
            |tx| -> Result<PostCommit<(), ()>, &str> {
                tx.execute("INSERT INTO items (task, step) VALUES (1, 1)", [])
                    .map_err(|_| "insert")?;
                Err("reject")
            },
            move |()| {
                flag.store(true, std::sync::atomic::Ordering::SeqCst);
            },
        )
        .await?;
    assert_eq!(rollback, Err("reject"));
    assert!(!ran_on_rollback.load(std::sync::atomic::Ordering::SeqCst));
    assert!(retired.exists());

    // Commit runs post-commit off the writer thread; writer stays unblocked while it runs.
    let (hook_entered_tx, hook_entered_rx) = tokio::sync::oneshot::channel::<String>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let retired_for_hook = retired.clone();

    let first = tokio::spawn({
        let store = store.clone();
        async move {
            store
                .write_then(
                    move |tx| -> Result<PostCommit<i64, std::path::PathBuf>, rusqlite::Error> {
                        tx.execute("INSERT INTO items (task, step) VALUES (2, 1)", [])?;
                        Ok(PostCommit::new(42, retired_for_hook))
                    },
                    move |path| {
                        let name = std::thread::current().name().unwrap_or_default().to_owned();
                        let _ = hook_entered_tx.send(name);
                        let _ = release_rx.recv();
                        let _ = std::fs::remove_file(path);
                    },
                )
                .await
        }
    });

    let hook_thread = hook_entered_rx.await?;
    assert_ne!(
        hook_thread, "azuniverse-store-writer",
        "post-commit hook must run off the writer thread"
    );

    // While the first write's post-commit hook is blocked, a second write commits immediately!
    insert(&store, 2, 2).await?;
    assert_eq!(count(&store, Some(2)).await?, 2);

    release_tx.send(())?;
    assert_eq!(first.await???, 42);
    assert!(!retired.exists(), "post-commit hook unlinked retired file");

    store.close().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn reopen_readers_refreshes_every_cached_reader_after_checkpoint_restore() -> TestResult {
    let root = tempfile::tempdir()?;
    let store_layout = layout(root.path());
    let backup_path = root.path().join("checkpoint.sqlite3");

    let store = Store::open(Location::Disk(store_layout.clone()), SCHEMA, options(4, 8)).await?;

    // Commit initial state and warm all 4 cached reader connections with prepare_cached.
    store
        .write(|tx| {
            tx.execute(
                "INSERT INTO counters (name, value) VALUES ('generation', 1)",
                [],
            )
        })
        .await??;
    for _ in 0..4 {
        let seen: i64 = store
            .read(|tx| {
                tx.prepare_cached("SELECT value FROM counters WHERE name = 'generation'")?
                    .query_row([], |row| row.get(0))
            })
            .await??;
        assert_eq!(seen, 1);
    }

    // Take an online SQLite checkpoint backup via with_writer.
    let backup_for_save = backup_path.clone();
    store
        .with_writer(move |db| {
            db.backup(
                rusqlite::MAIN_DB,
                &backup_for_save,
                None::<fn(rusqlite::backup::Progress)>,
            )
        })
        .await??;

    // Advance state to generation = 2 and verify all readers observe 2.
    store
        .write(|tx| {
            tx.execute(
                "UPDATE counters SET value = 2 WHERE name = 'generation'",
                [],
            )
        })
        .await??;
    for _ in 0..4 {
        let seen: i64 = store
            .read(|tx| {
                tx.prepare_cached("SELECT value FROM counters WHERE name = 'generation'")?
                    .query_row([], |row| row.get(0))
            })
            .await??;
        assert_eq!(seen, 2);
    }

    // Restore from checkpoint backup and refresh all cached readers.
    let backup_for_restore = backup_path.clone();
    store
        .with_writer(move |db| {
            db.restore(
                rusqlite::MAIN_DB,
                &backup_for_restore,
                None::<fn(rusqlite::backup::Progress)>,
            )
        })
        .await??;
    store.reopen_readers().await?;

    // Every cached reader connection must cleanly observe the restored generation = 1.
    let mut readers = Vec::new();
    for _ in 0..4 {
        let store = store.clone();
        readers.push(tokio::spawn(async move {
            store
                .read(|tx| {
                    tx.prepare_cached("SELECT value FROM counters WHERE name = 'generation'")?
                        .query_row([], |row| row.get::<_, i64>(0))
                })
                .await
        }));
    }
    for reader in readers {
        assert_eq!(reader.await???, 1);
    }

    store.close().await?;
    Ok(())
}

struct HeldReader {
    entered: tokio::sync::oneshot::Receiver<()>,
    release: std::sync::mpsc::Sender<()>,
    handle: tokio::task::JoinHandle<Result<Result<i64, rusqlite::Error>, StoreError>>,
}

fn spawn_held_reader(store: &Store, sql: &'static str) -> HeldReader {
    let (entered_tx, entered) = tokio::sync::oneshot::channel();
    let (release, release_rx) = std::sync::mpsc::channel();
    let store = store.clone();
    let handle = tokio::spawn(async move {
        store
            .read(move |tx| {
                let count: i64 = tx.query_row(sql, [], |row| row.get(0))?;
                let _ = entered_tx.send(());
                let _ = release_rx.recv();
                Ok(count)
            })
            .await
    });
    HeldReader {
        entered,
        release,
        handle,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn write_then_deferred_waits_for_pre_commit_readers_without_blocking_new_work() -> TestResult
{
    let root = tempfile::tempdir()?;
    let retired = root.path().join("retired.extent");
    std::fs::write(&retired, b"old extent")?;
    let store = Store::open(Location::Disk(layout(root.path())), SCHEMA, options(4, 8)).await?;

    // Start a pre-commit WAL reader at generation 0 and pause inside its snapshot.
    let r0 = spawn_held_reader(&store, "SELECT COUNT(*) FROM items");
    r0.entered.await?;

    // Commit a write with a deferred post-commit hook while R0 is still active.
    let (hook_ran_tx, mut hook_ran_rx) = tokio::sync::oneshot::channel::<String>();
    let retired_for_hook = retired.clone();
    let value = store
        .write_then_deferred(
            move |tx| -> Result<PostCommit<i64, std::path::PathBuf>, rusqlite::Error> {
                tx.execute("INSERT INTO items (task, step) VALUES (10, 1)", [])?;
                Ok(PostCommit::new(99, retired_for_hook))
            },
            move |path| {
                let name = std::thread::current().name().unwrap_or_default().to_owned();
                let _ = std::fs::remove_file(path);
                let _ = hook_ran_tx.send(name);
            },
        )
        .await??;
    assert_eq!(value, 99);
    assert_eq!(store.commit_generation(), 1);

    // Subsequent writes and reads proceed immediately while R0 holds back the deferred hook.
    insert(&store, 10, 2).await?;
    assert_eq!(count(&store, Some(10)).await?, 2);

    // Start a post-commit reader (generation >= 1) and hold it open.
    let r1 = spawn_held_reader(&store, "SELECT COUNT(*) FROM items WHERE task = 10");
    r1.entered.await?;

    // While R0 is still active, the deferred hook has NOT executed yet.
    assert!(retired.exists(), "pre-commit reader holds back hook");
    assert!(matches!(
        hook_ran_rx.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Empty)
    ));
    {
        let mut pending_drain = pin!(store.drain_deferred());
        assert!(matches!(poll_once(&mut pending_drain), Poll::Pending));
    }

    // Finish R0 while post-commit reader R1 is STILL held open: the hook must run now.
    r0.release.send(())?;
    assert_eq!(
        r0.handle.await???,
        0,
        "R0 observed its pre-commit WAL snapshot"
    );
    let hook_thread = hook_ran_rx.await?;
    assert_ne!(hook_thread, "azuniverse-store-writer");
    assert!(!retired.exists(), "post-commit readers do not starve hooks");

    r1.release.send(())?;
    assert_eq!(r1.handle.await???, 2);
    store.drain_deferred().await;
    store.close().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn write_then_deferred_handles_rollback_panics_and_drains_on_close() -> TestResult {
    let root = tempfile::tempdir()?;
    let store_layout = layout(root.path());
    let store = Store::open(Location::Disk(store_layout.clone()), SCHEMA, options(4, 8)).await?;

    // 1. Rolled-back write never advances generation or runs deferred hook.
    let ran_on_rollback = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = std::sync::Arc::clone(&ran_on_rollback);
    let gen_before = store.commit_generation();
    let rollback = store
        .write_then_deferred(
            |tx| -> Result<PostCommit<(), ()>, &str> {
                tx.execute("INSERT INTO items (task, step) VALUES (1, 1)", [])
                    .map_err(|_| "insert")?;
                Err("reject")
            },
            move |()| flag.store(true, std::sync::atomic::Ordering::SeqCst),
        )
        .await?;
    assert_eq!(rollback, Err("reject"));
    assert_eq!(store.commit_generation(), gen_before);
    store.drain_deferred().await;
    assert!(!ran_on_rollback.load(std::sync::atomic::Ordering::SeqCst));

    // 2. A panicking deferred hook is caught without poisoning the pool or blocking drain.
    store
        .write_then_deferred(
            |tx| -> Result<PostCommit<(), ()>, rusqlite::Error> {
                tx.execute("INSERT INTO items (task, step) VALUES (2, 1)", [])?;
                Ok(PostCommit::new((), ()))
            },
            |()| std::panic::resume_unwind(Box::new("deferred hook panic")),
        )
        .await??;
    store.drain_deferred().await;
    insert(&store, 2, 2).await?;
    assert_eq!(count(&store, Some(2)).await?, 2);

    // 3. Store::close() waits for pending deferred hooks before returning and releasing lock.
    let close_retired = root.path().join("close-retired.extent");
    std::fs::write(&close_retired, b"pending close cleanup")?;
    let r0 = spawn_held_reader(&store, "SELECT COUNT(*) FROM items");
    r0.entered.await?;

    let (hook_entered_tx, hook_entered_rx) = tokio::sync::oneshot::channel::<()>();
    let (hook_release_tx, hook_release_rx) = std::sync::mpsc::channel::<()>();
    let hook_done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let hook_done_flag = std::sync::Arc::clone(&hook_done);
    let close_retired_for_hook = close_retired.clone();
    store
        .write_then_deferred(
            move |tx| -> Result<PostCommit<(), std::path::PathBuf>, rusqlite::Error> {
                tx.execute("INSERT INTO items (task, step) VALUES (3, 1)", [])?;
                Ok(PostCommit::new((), close_retired_for_hook))
            },
            move |path| {
                let _ = hook_entered_tx.send(());
                let _ = hook_release_rx.recv();
                let _ = std::fs::remove_file(path);
                hook_done_flag.store(true, std::sync::atomic::Ordering::SeqCst);
            },
        )
        .await??;

    let close_task = tokio::spawn(async move { store.close().await });
    r0.release.send(())?;
    r0.handle.await???;
    hook_entered_rx.await?;
    assert!(!close_task.is_finished(), "close waits for deferred hook");
    assert!(close_retired.exists());

    hook_release_tx.send(())?;
    close_task.await??;
    assert!(hook_done.load(std::sync::atomic::Ordering::SeqCst));
    assert!(!close_retired.exists());
    Store::open(Location::Disk(store_layout), SCHEMA, options(2, 8))
        .await?
        .close()
        .await?;
    Ok(())
}

/// Whether other users of this computer can open `file`. `icacls` writes the permissions
/// with short names: `BU` for all local users and `AU` for everyone who is signed in.
#[cfg(windows)]
fn open_to_others(file: &Path) -> Result<bool, Box<dyn Error + Send + Sync>> {
    let folder = tempfile::tempdir()?;
    let saved = folder.path().join("saved");
    let status = std::process::Command::new("icacls")
        .args([file.as_os_str(), "/save".as_ref(), saved.as_os_str()])
        .stdout(std::process::Stdio::null())
        .status()?;
    assert!(status.success());
    let text: Vec<u8> = std::fs::read(saved)?;
    let text: String = text
        .into_iter()
        .filter(|b| *b != 0)
        .map(char::from)
        .collect();
    assert!(text.contains("D:"), "{text}");
    Ok(text.contains(";;;BU)") || text.contains(";;;AU)"))
}

#[cfg(unix)]
fn open_to_others(file: &Path) -> Result<bool, Box<dyn Error + Send + Sync>> {
    use std::os::unix::fs::PermissionsExt as _;
    Ok(std::fs::metadata(file)?.permissions().mode() & 0o077 != 0)
}

/// Gives `path` the permissions of something new on a second drive, or of umask 022.
fn open_up(path: &Path) -> TestResult {
    #[cfg(windows)]
    {
        let inherit = if path.is_dir() { "(OI)(CI)" } else { "" };
        let status = std::process::Command::new("icacls")
            .arg(path)
            .arg("/grant")
            .arg(format!("*S-1-5-32-545:{inherit}RX"))
            .arg(format!("*S-1-5-11:{inherit}M"))
            .stdout(std::process::Stdio::null())
            .status()?;
        assert!(status.success());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = if path.is_dir() { 0o755 } else { 0o644 };
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
    }
    Ok(())
}

#[tokio::test]
async fn only_the_user_can_open_a_database_new_or_old() -> TestResult {
    let root = tempfile::tempdir()?;
    let layout = layout(root.path());
    std::fs::create_dir(&layout.directory)?;
    open_up(&layout.directory)?;
    let files =
        ["", "-wal", "-shm"].map(|s| layout.directory.join(format!("{}{s}", layout.database)));

    for round in ["new", "after a clean stop", "from an earlier version"] {
        let location = Location::Disk(layout.clone());
        let store = Store::open_with(
            location,
            SCHEMA,
            options(1, 4),
            anyspawn::Spawner::new_tokio(None),
        )
        .await?;
        insert(&store, 1, i64::try_from(round.len())?).await?;
        for file in &files {
            assert!(!open_to_others(file)?, "{round}: {}", file.display());
        }
        store.close().await?;
        if round == "after a clean stop" {
            open_up(&files[0])?;
            assert!(open_to_others(&files[0])?);
        }
    }
    let lock = layout.directory.join(&layout.lock);
    assert!(lock.exists());
    Ok(())
}
