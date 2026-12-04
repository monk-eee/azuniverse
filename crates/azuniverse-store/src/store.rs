use std::fs::File;
use std::num::NonZeroUsize;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use anyspawn::Spawner;
use rusqlite::{Connection, Transaction, TransactionBehavior};
use tokio::sync::{Semaphore, mpsc, oneshot};

use crate::open::{lock_directory, memory_uri, open_disk_reader, open_disk_writer, open_memory};
use crate::{DiskLayout, Schema, StoreError, Synchronous};

/// Where a store keeps its database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Location {
    /// A locked directory with a WAL database.
    Disk(DiskLayout),
    /// A private shared-cache in-memory database; see the crate documentation
    /// for how it differs from disk WAL.
    Memory,
}

/// Tuning for [`Store::open`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoreOptions {
    /// Reader connections; `None` uses the available parallelism, at least 2.
    pub readers: Option<NonZeroUsize>,
    /// Writes that may wait for the writer before callers are held back.
    pub write_queue: NonZeroUsize,
    /// How long a connection waits for a SQLite lock before failing.
    pub busy_timeout: Duration,
    /// Disk writer durability.
    pub synchronous: Synchronous,
}

impl Default for StoreOptions {
    fn default() -> Self {
        Self {
            readers: None,
            write_queue: NonZeroUsize::new(64).unwrap_or(NonZeroUsize::MIN),
            busy_timeout: Duration::from_secs(5),
            synchronous: Synchronous::Full,
        }
    }
}

type Job = Box<dyn FnOnce(&mut Connection) + Send>;

/// A SQLite store with one writer thread and a pool of read-only connections.
///
/// Writes run in order on a dedicated OS thread, each in an immediate
/// transaction committed before [`Self::write`] returns. Reads run on Tokio's
/// blocking pool, each in its own read transaction, so once a write returns
/// `Ok` every later read observes it. Clones share the store.
#[derive(Clone)]
pub struct Store {
    inner: Arc<Inner>,
}

struct Inner {
    sender: Mutex<Option<mpsc::Sender<Job>>>,
    writer: Mutex<Option<JoinHandle<()>>>,
    readers: Mutex<Vec<Connection>>,
    permits: Arc<Semaphore>,
    reader_count: usize,
    lock: Mutex<Option<File>>,
    spawner: Spawner,
}

impl Store {
    /// Opens or creates a store, migrating it to `schema`. Filesystem and
    /// migration work runs on the blocking pool.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError`] for unsafe paths, a held lock, a filesystem
    /// without WAL, a newer or invalid schema, or a SQLite failure.
    pub async fn open(
        location: Location,
        schema: Schema,
        options: StoreOptions,
    ) -> Result<Self, StoreError> {
        Self::open_with(location, schema, options, Spawner::new_tokio(None)).await
    }

    /// Like [`Self::open`], handing blocking work (opening, migrations, reads
    /// and joining the writer) to `spawner`, such as a product's
    /// `azuniverse_runtime::exec::spawner()`. The writer always runs on its
    /// own OS thread.
    ///
    /// # Errors
    ///
    /// As for [`Self::open`].
    pub async fn open_with(
        location: Location,
        schema: Schema,
        options: StoreOptions,
        spawner: Spawner,
    ) -> Result<Self, StoreError> {
        let task = spawner.clone();
        task.spawn_blocking(move || open_blocking(location, schema, options, spawner))
            .await
            .map_err(|_| StoreError::Panicked)?
    }

    /// Runs `op` in the next write transaction. `Ok(Ok(_))` is committed;
    /// `Ok(Err(_))` is rolled back. Waits for queue space when the writer is
    /// behind. A write whose future is dropped after queueing still runs.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError`] when the store is closed, `op` panics, or
    /// SQLite fails to begin or commit.
    pub async fn write<T, E, F>(&self, op: F) -> Result<Result<T, E>, StoreError>
    where
        F: FnOnce(&Transaction<'_>) -> Result<T, E> + Send + 'static,
        T: Send + 'static,
        E: Send + 'static,
    {
        let sender = lock(&self.inner.sender).clone().ok_or(StoreError::Closed)?;
        let (reply, response) = oneshot::channel();
        let job: Job = Box::new(move |db| {
            let result = catch_unwind(AssertUnwindSafe(|| run_write(db, op)));
            let _ = reply.send(result.unwrap_or(Err(StoreError::Panicked)));
        });
        sender.send(job).await.map_err(|_| StoreError::Closed)?;
        drop(sender);
        response.await.map_err(|_| StoreError::Closed)?
    }

    /// Runs `op` in a read transaction on a pooled read-only connection.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError`] when the store is closed, `op` panics, or
    /// SQLite fails to begin the transaction.
    pub async fn read<T, E, F>(&self, op: F) -> Result<Result<T, E>, StoreError>
    where
        F: FnOnce(&Transaction<'_>) -> Result<T, E> + Send + 'static,
        T: Send + 'static,
        E: Send + 'static,
    {
        let permit = Arc::clone(&self.inner.permits)
            .acquire_owned()
            .await
            .map_err(|_| StoreError::Closed)?;
        let inner = Arc::clone(&self.inner);
        let spawner = self.inner.spawner.clone();
        spawner
            .spawn_blocking(move || {
                let mut db = lock(&inner.readers).pop().ok_or(StoreError::Closed)?;
                let result = catch_unwind(AssertUnwindSafe(|| run_read(&mut db, op)));
                lock(&inner.readers).push(db);
                drop(permit);
                result.unwrap_or(Err(StoreError::Panicked))
            })
            .await
            .map_err(|_| StoreError::Panicked)?
    }

    /// The number of reader connections.
    pub fn reader_count(&self) -> usize {
        self.inner.reader_count
    }

    /// Free write-queue slots; 0 when the queue is full or the store is closed.
    pub fn available_write_slots(&self) -> usize {
        lock(&self.inner.sender)
            .as_ref()
            .map_or(0, mpsc::Sender::capacity)
    }

    /// Stops accepting work, finishes queued writes and in-flight reads,
    /// closes every connection and releases the lock file. Later calls on any
    /// clone return [`StoreError::Closed`].
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Panicked`] if the writer thread panicked.
    pub async fn close(self) -> Result<(), StoreError> {
        let inner = self.inner;
        drop(lock(&inner.sender).take());
        let writer = lock(&inner.writer).take();
        if let Some(writer) = writer {
            inner
                .spawner
                .spawn_blocking(move || writer.join().is_ok())
                .await
                .map_err(|_| StoreError::Panicked)?
                .then_some(())
                .ok_or(StoreError::Panicked)?;
        }
        let all = u32::try_from(inner.reader_count).unwrap_or(u32::MAX);
        if let Ok(permits) = inner.permits.acquire_many(all).await {
            permits.forget();
        }
        inner.permits.close();
        lock(&inner.readers).clear();
        drop(lock(&inner.lock).take());
        Ok(())
    }
}

fn open_blocking(
    location: Location,
    schema: Schema,
    options: StoreOptions,
    spawner: Spawner,
) -> Result<Store, StoreError> {
    let reader_count = options.readers.map_or_else(
        || {
            std::thread::available_parallelism()
                .map_or(2, NonZeroUsize::get)
                .max(2)
        },
        NonZeroUsize::get,
    );
    let (lock_file, mut writer, open_reader): (
        _,
        _,
        Box<dyn Fn() -> Result<Connection, StoreError>>,
    ) = match location {
        Location::Disk(layout) => {
            let lock_file = lock_directory(&layout)?;
            let path = layout.database_path();
            let writer = open_disk_writer(&path, options.synchronous, options.busy_timeout)?;
            let timeout = options.busy_timeout;
            (
                Some(lock_file),
                writer,
                Box::new(move || open_disk_reader(&path, timeout)),
            )
        }
        Location::Memory => {
            let uri = memory_uri();
            let writer = open_memory(&uri, options.busy_timeout, false)?;
            let timeout = options.busy_timeout;
            (
                None,
                writer,
                Box::new(move || open_memory(&uri, timeout, true)),
            )
        }
    };
    schema.migrate(&mut writer)?;
    let readers = (0..reader_count)
        .map(|_| open_reader())
        .collect::<Result<Vec<_>, _>>()?;
    let (sender, mut receiver) = mpsc::channel::<Job>(options.write_queue.get());
    let writer = std::thread::Builder::new()
        .name("azuniverse-store-writer".into())
        .spawn(move || {
            let mut db = writer;
            while let Some(job) = receiver.blocking_recv() {
                job(&mut db);
            }
        })
        .map_err(crate::error::io_error("start the writer thread"))?;
    Ok(Store {
        inner: Arc::new(Inner {
            sender: Mutex::new(Some(sender)),
            writer: Mutex::new(Some(writer)),
            readers: Mutex::new(readers),
            permits: Arc::new(Semaphore::new(reader_count)),
            reader_count,
            lock: Mutex::new(lock_file),
            spawner,
        }),
    })
}

fn run_write<T, E>(
    db: &mut Connection,
    op: impl FnOnce(&Transaction<'_>) -> Result<T, E>,
) -> Result<Result<T, E>, StoreError> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    match op(&tx) {
        Ok(value) => {
            tx.commit()?;
            Ok(Ok(value))
        }
        Err(error) => {
            tx.rollback()?;
            Ok(Err(error))
        }
    }
}

fn run_read<T, E>(
    db: &mut Connection,
    op: impl FnOnce(&Transaction<'_>) -> Result<T, E>,
) -> Result<Result<T, E>, StoreError> {
    let tx = db.transaction()?;
    let result = op(&tx);
    tx.rollback()?;
    Ok(result)
}

/// The guarded values are replaced whole, so a panic elsewhere cannot leave
/// them torn.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
