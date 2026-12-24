use std::num::NonZeroUsize;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, PoisonError, RwLock, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

use anyspawn::Spawner;
use azuniverse_runtime::{CarriedRequest, carry_request, keep_database_private};
use rusqlite::{Connection, Transaction, TransactionBehavior};

use crate::blob::{
    Blob, BlobTarget, open_blob_read, open_blob_write, read_blob_range, write_blob_at,
};
use crate::error::io_error;
use crate::open::{
    DirectoryLock, lock_layout, memory_uri, open_disk_reader, open_disk_writer, open_memory,
};
use crate::sync::{ReaderPool, WriteQueue, lock, oneshot};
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

/// Output of a write transaction passed to [`Store::write_then`] that carries
/// follow-up work (such as unlinking retired content files) to execute off the
/// writer thread only after SQLite commits the transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostCommit<T, P> {
    /// Value returned to the caller once the transaction commits and the
    /// post-commit hook finishes.
    pub value: T,
    /// Payload handed to the post-commit callback off the writer thread.
    pub after_commit: P,
}

impl<T, P> PostCommit<T, P> {
    /// Pairs a transaction's return value with post-commit work.
    pub const fn new(value: T, after_commit: P) -> Self {
        Self {
            value,
            after_commit,
        }
    }
}

/// Runs `work` for the request that asked for it, so that a panic is reported with that
/// request. Returns `None` after a panic.
fn catch<T>(request: CarriedRequest, work: impl FnOnce() -> T) -> Option<T> {
    let (mut work, mut result) = (Some(work), None);
    let mut run = || {
        if let Some(work) = work.take() {
            result = Some(work());
        }
    };
    let caught = catch_unwind(AssertUnwindSafe(|| request(&mut run)));
    caught.ok().and(result)
}

/// How long dropping a store waits for the writer to finish queued writes.
const DROP_WAIT: Duration = Duration::from_secs(5);

type Job = Box<dyn FnOnce(&mut Connection) + Send>;
type ReaderFactory = Arc<dyn Fn() -> Result<Connection, StoreError> + Send + Sync>;

/// A SQLite store with one writer thread and a pool of read-only connections.
///
/// Writes run in order on a dedicated OS thread, each in an immediate
/// transaction committed before [`Self::write`] returns. Reads run on the
/// configured [`anyspawn::Spawner`]'s blocking pool, each in its own read
/// transaction, so once a write returns `Ok` every later read observes it.
/// Clones share the store.
///
/// Prefer [`Self::close`], which waits without blocking the thread and reports
/// a failed writer. Dropping the last clone also closes the store: it blocks
/// for up to 5 seconds while queued writes finish. Writes that take longer still
/// finish if the process keeps running, and the directory stays locked until
/// they have. If the process ends first, they are lost.
#[derive(Clone)]
pub struct Store {
    inner: Arc<Inner>,
}

struct Inner {
    queue: Arc<WriteQueue<Job>>,
    writer: Mutex<Option<Writer>>,
    readers: Arc<ReaderPool>,
    open_reader: ReaderFactory,
    lock: Mutex<Option<Arc<DirectoryLock>>>,
    /// Only in memory, where SQLite locks whole tables. If a read and a write took two of them in
    /// opposite order, SQLite would fail one. So a write runs alone, on the thread that holds this.
    tables: Option<Arc<RwLock<()>>>,
    spawner: Spawner,
}

struct Writer {
    thread: JoinHandle<()>,
    /// Disconnects once the thread has closed its database and let go of the lock.
    done: mpsc::Receiver<()>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        // As in `Store::close`, readers go first so the writer checkpoints the WAL.
        drop(self.readers.close_idle());
        self.queue.finish_writer();
        let writer = self
            .writer
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        // A queued write can hold the last clone, and the writer can't wait for itself.
        if let Some(writer) = writer
            && writer.thread.thread().id() != std::thread::current().id()
        {
            let _ = writer.done.recv_timeout(DROP_WAIT);
        }
    }
}

impl Store {
    /// Opens or creates a store, migrating it to `schema`. Filesystem and
    /// migration work runs on the ambient Tokio blocking pool; pass an
    /// explicit [`anyspawn::Spawner`] to [`Self::open_with`] to run on `arty`
    /// or another executor. On Linux a Tokio blocking thread created by a
    /// pinned `arty` worker can inherit its single CPU, limiting the default
    /// reader count and the writer thread. On `arty` prefer [`Self::open_with`]
    /// with `azuniverse_runtime::exec::spawner()`.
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

    /// Like [`Self::open`], handing blocking work (opening, migrations, reads,
    /// post-commit hooks, reader refreshes and joining the writer) to
    /// `spawner`, such as `azuniverse_runtime::exec::spawner()` on an `arty`
    /// runtime. The writer always runs on its own OS thread.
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
        let readers = Arc::clone(&self.inner.readers);
        self.enqueue_write(move |db| {
            let outcome = run_write(db, op)?;
            if outcome.is_ok() {
                readers.advance_generation();
            }
            Ok(outcome)
        })
        .await
    }

    /// Runs `op` in the next write transaction and, if and only if SQLite
    /// commits the transaction, runs `after_commit` **off the writer thread**
    /// on the store's blocking pool so slow cleanup (such as unlinking retired
    /// extent files) never blocks subsequent writes.
    ///
    /// If `op` returns `Err(_)` or `commit()` fails, `after_commit` is not
    /// invoked.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError`] when the store is closed, `op` or `after_commit`
    /// panics, or SQLite fails to begin or commit.
    pub async fn write_then<T, P, E, F, H>(
        &self,
        op: F,
        after_commit: H,
    ) -> Result<Result<T, E>, StoreError>
    where
        F: FnOnce(&Transaction<'_>) -> Result<PostCommit<T, P>, E> + Send + 'static,
        H: FnOnce(P) + Send + 'static,
        T: Send + 'static,
        P: Send + 'static,
        E: Send + 'static,
    {
        match self.write(op).await? {
            Ok(PostCommit {
                value,
                after_commit: payload,
            }) => {
                let guard = self.inner.readers.track_post_commit();
                let request = carry_request();
                let completed = self
                    .inner
                    .spawner
                    .spawn_blocking(move || {
                        let _guard = guard;
                        catch(request, || after_commit(payload)).is_some()
                    })
                    .await
                    .map_err(|_| StoreError::Panicked)?;
                if !completed {
                    return Err(StoreError::Panicked);
                }
                Ok(Ok(value))
            }
            Err(error) => Ok(Err(error)),
        }
    }

    /// Runs `op` in the next write transaction and, if and only if SQLite
    /// commits the transaction, schedules `after_readers_drain` to run **off
    /// the writer thread** once every pooled WAL reader transaction that began
    /// before this commit has finished.
    ///
    /// Returns `Ok(Ok(value))` immediately after commit and scheduling, without
    /// waiting for pre-commit readers to finish or blocking new reads or writes.
    /// Readers started after this commit observe the new commit generation and
    /// never hold back `after_readers_drain`.
    ///
    /// Panics inside `after_readers_drain` don't reach the caller, so the reader
    /// pool and drain tracking are never poisoned. Pending deferred hooks are
    /// drained by [`Self::drain_deferred`], [`Self::reopen_readers`], and
    /// [`Self::close`].
    ///
    /// If `op` returns `Err(_)` or `commit()` fails, `after_readers_drain` is
    /// not invoked.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError`] when the store is closed, `op` panics, or SQLite
    /// fails to begin or commit.
    pub async fn write_then_deferred<T, P, E, F, H>(
        &self,
        op: F,
        after_readers_drain: H,
    ) -> Result<Result<T, E>, StoreError>
    where
        F: FnOnce(&Transaction<'_>) -> Result<PostCommit<T, P>, E> + Send + 'static,
        H: FnOnce(P) + Send + 'static,
        T: Send + 'static,
        P: Send + 'static,
        E: Send + 'static,
    {
        let readers = Arc::clone(&self.inner.readers);
        let outcome = self
            .enqueue_write(move |db| match run_write(db, op)? {
                Ok(PostCommit {
                    value,
                    after_commit: payload,
                }) => {
                    let (generation, guard) = readers.advance_generation_and_track_post_commit();
                    Ok(Ok((value, payload, generation, guard)))
                }
                Err(error) => Ok(Err(error)),
            })
            .await?;
        match outcome {
            Ok((value, payload, generation, guard)) => {
                let request = carry_request();
                if !self.inner.readers.has_readers_below(generation) {
                    drop(self.inner.spawner.spawn_blocking(move || {
                        let _guard = guard;
                        let _ = catch(request, || after_readers_drain(payload));
                    }));
                } else {
                    let readers = Arc::clone(&self.inner.readers);
                    let spawner = self.inner.spawner.clone();
                    drop(self.inner.spawner.spawn(async move {
                        readers.wait_for_readers_below(generation).await;
                        drop(spawner.spawn_blocking(move || {
                            let _guard = guard;
                            let _ = catch(request, || after_readers_drain(payload));
                        }));
                    }));
                }
                Ok(Ok(value))
            }
            Err(error) => Ok(Err(error)),
        }
    }

    /// Waits until all currently pending post-commit and deferred hooks
    /// scheduled by [`Self::write_then`] and [`Self::write_then_deferred`] have
    /// completed, without pausing or closing the store.
    pub async fn drain_deferred(&self) {
        self.inner.readers.drain_post_commit().await;
    }

    /// The monotonic commit generation incremented on each committed write.
    pub fn commit_generation(&self) -> u64 {
        self.inner.readers.commit_generation()
    }

    /// Runs `op` directly on the writer connection outside a transaction,
    /// serialized with [`Self::write`]. Useful for maintenance such as SQLite
    /// online backup/restore or WAL checkpoints.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError`] when the store is closed or `op` panics.
    pub async fn with_writer<T, E, F>(&self, op: F) -> Result<Result<T, E>, StoreError>
    where
        F: FnOnce(&mut Connection) -> Result<T, E> + Send + 'static,
        T: Send + 'static,
        E: Send + 'static,
    {
        self.enqueue_write(move |db| Ok(op(db))).await
    }

    /// Runs `op` in a read transaction on a pooled read-only connection. In
    /// memory, it waits for the current write, and writes wait for it.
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
        let mut lease = self.inner.readers.acquire().await?;
        let spawner = self.inner.spawner.clone();
        let request = carry_request();
        let tables = self.inner.tables.clone();
        spawner
            .spawn_blocking(move || {
                let db = lease.connection_mut()?;
                let shared = tables
                    .as_deref()
                    .map(|tables| tables.read().unwrap_or_else(PoisonError::into_inner));
                let result = catch(request, || run_read(db, op));
                drop(shared);
                drop(lease);
                result.unwrap_or(Err(StoreError::Panicked))
            })
            .await
            .map_err(|_| StoreError::Panicked)?
    }

    /// Incrementally reads `len` bytes starting at `offset` from a SQLite BLOB
    /// cell on a pooled read-only connection without buffering the full BLOB.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::BlobRangeOutOfBounds`], [`StoreError::Sqlite`],
    /// [`StoreError::Closed`] or [`StoreError::Panicked`].
    pub async fn read_blob(
        &self,
        target: BlobTarget<'static>,
        offset: usize,
        len: usize,
    ) -> Result<Vec<u8>, StoreError> {
        self.read(move |tx| read_blob_range(tx, target, offset, len))
            .await?
    }

    /// Opens a SQLite BLOB cell read-only on a pooled reader connection and
    /// runs `op` with the incremental [`Blob`] handle.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError`] when the store is closed, opening the BLOB
    /// fails, or `op` panics.
    pub async fn read_blob_with<T, E, F>(
        &self,
        target: BlobTarget<'static>,
        op: F,
    ) -> Result<Result<T, E>, StoreError>
    where
        F: FnOnce(&mut Blob<'_>) -> Result<T, E> + Send + 'static,
        T: Send + 'static,
        E: Send + 'static,
    {
        match self
            .read(move |tx| match open_blob_read(tx, target) {
                Ok(mut blob) => Ok(op(&mut blob)),
                Err(error) => Err(error),
            })
            .await?
        {
            Ok(outcome) => Ok(outcome),
            Err(error) => Err(error),
        }
    }

    /// Incrementally writes `data` starting at `offset` into a SQLite BLOB
    /// cell in a write transaction on the writer thread.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::BlobRangeOutOfBounds`], [`StoreError::Sqlite`],
    /// [`StoreError::Closed`] or [`StoreError::Panicked`].
    pub async fn write_blob(
        &self,
        target: BlobTarget<'static>,
        offset: usize,
        data: Vec<u8>,
    ) -> Result<(), StoreError> {
        self.write(move |tx| write_blob_at(tx, target, offset, &data))
            .await?
    }

    /// Opens a SQLite BLOB cell read-write in a write transaction and runs
    /// `op` with the incremental [`Blob`] handle. `Ok(Ok(_))` commits;
    /// `Ok(Err(_))` rolls back.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError`] when the store is closed, opening the BLOB
    /// fails, or `op` panics.
    pub async fn write_blob_with<T, E, F>(
        &self,
        target: BlobTarget<'static>,
        op: F,
    ) -> Result<Result<T, E>, StoreError>
    where
        F: FnOnce(&mut Blob<'_>) -> Result<T, E> + Send + 'static,
        T: Send + 'static,
        E: Send + 'static,
    {
        match self
            .write(move |tx| {
                let mut blob = open_blob_write(tx, target).map_err(BlobWriteError::Store)?;
                op(&mut blob).map_err(BlobWriteError::User)
            })
            .await?
        {
            Ok(value) => Ok(Ok(value)),
            Err(BlobWriteError::User(error)) => Ok(Err(error)),
            Err(BlobWriteError::Store(error)) => Err(error),
        }
    }

    /// Pauses new reader checkouts, drains in-flight reads and post-commit
    /// hooks, closes all cached reader connections, and opens fresh ones so
    /// every pooled reader sees restored checkpoint data and schema cleanly.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError`] if the store is closed or reopening a reader
    /// connection fails.
    pub async fn reopen_readers(&self) -> Result<(), StoreError> {
        let pause = self.inner.readers.pause_and_drain().await?;
        let old = pause.take_idle();
        let count = self.inner.readers.capacity();
        let open_reader = Arc::clone(&self.inner.open_reader);
        let reopened = self
            .inner
            .spawner
            .spawn_blocking(move || {
                drop(old);
                (0..count)
                    .map(|_| open_reader())
                    .collect::<Result<Vec<_>, _>>()
            })
            .await
            .map_err(|_| StoreError::Panicked)??;
        pause.install_readers(reopened)
    }

    /// The number of reader connections.
    pub fn reader_count(&self) -> usize {
        self.inner.readers.capacity()
    }

    /// Free write-queue slots; 0 when the queue is full or the store is closed.
    pub fn available_write_slots(&self) -> usize {
        self.inner.queue.available_slots()
    }

    /// Stops accepting work, drains in-flight reads and post-commit hooks and
    /// closes every pooled reader **before** finishing queued writes and
    /// closing the writer connection (so SQLite checkpoints its WAL while the
    /// directory lock is still held), then releases the lock file. Later calls
    /// on any clone return [`StoreError::Closed`].
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Panicked`] if the writer thread panicked.
    pub async fn close(self) -> Result<(), StoreError> {
        let inner = self.inner;
        inner.queue.stop_accepting();
        let idle_readers = inner.readers.close_and_drain().await;
        if !idle_readers.is_empty() {
            inner
                .spawner
                .spawn_blocking(move || drop(idle_readers))
                .await
                .map_err(|_| StoreError::Panicked)?;
        }
        inner.queue.finish_writer();
        let writer = lock(&inner.writer).take();
        if let Some(writer) = writer {
            inner
                .spawner
                .spawn_blocking(move || writer.thread.join().is_ok())
                .await
                .map_err(|_| StoreError::Panicked)?
                .then_some(())
                .ok_or(StoreError::Panicked)?;
        }
        inner.readers.drain_post_commit().await;
        drop(lock(&inner.lock).take());
        Ok(())
    }

    async fn enqueue_write<T, E, F>(&self, op: F) -> Result<Result<T, E>, StoreError>
    where
        F: FnOnce(&mut Connection) -> Result<Result<T, E>, StoreError> + Send + 'static,
        T: Send + 'static,
        E: Send + 'static,
    {
        let (reply, response) = oneshot();
        let request = carry_request();
        let tables = self.inner.tables.clone();
        let job: Job = Box::new(move |db| {
            let alone = tables
                .as_deref()
                .map(|tables| tables.write().unwrap_or_else(PoisonError::into_inner));
            let result = catch(request, || op(db));
            // What follows the commit may read again.
            drop(alone);
            reply.send(result.unwrap_or(Err(StoreError::Panicked)));
        });
        self.inner.queue.send_async(job).await?;
        response.await.map_err(|()| StoreError::Closed)?
    }
}

enum BlobWriteError<E> {
    Store(StoreError),
    User(E),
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
    let (lock_guard, mut writer, open_reader): (
        Option<Arc<DirectoryLock>>,
        Connection,
        ReaderFactory,
    ) = match location {
        Location::Disk(layout) => {
            let lock_guard = Arc::new(lock_layout(&layout)?);
            let path = layout.database_path();
            let open = || open_disk_writer(&path, options.synchronous, options.busy_timeout);
            let private = || keep_database_private(&path).map_err(io_error("protect the database"));
            if private()? {
                // SQLite replaces the side files of an empty database. It has a page after this.
                open()?.close().map_err(|(_, error)| error)?;
                private()?;
            }
            let writer = open()?;
            let timeout = options.busy_timeout;
            (
                Some(lock_guard),
                writer,
                Arc::new(move || open_disk_reader(&path, timeout)),
            )
        }
        Location::Memory => {
            let uri = memory_uri();
            let writer = open_memory(&uri, options.busy_timeout, false)?;
            let timeout = options.busy_timeout;
            (
                None,
                writer,
                Arc::new(move || open_memory(&uri, timeout, true)),
            )
        }
    };
    let tables = lock_guard.is_none().then(Arc::default);
    schema.migrate(&mut writer)?;
    let readers = (0..reader_count)
        .map(|_| open_reader())
        .collect::<Result<Vec<_>, _>>()?;
    let queue = WriteQueue::<Job>::new(options.write_queue.get());
    let writer_queue = Arc::clone(&queue);
    let writer_lock = lock_guard.clone();
    let (closed, done) = mpsc::channel();
    let thread = std::thread::Builder::new()
        .name("azuniverse-store-writer".into())
        .spawn(move || {
            // Dropped in reverse: the database closes, then the lock goes, then `done` hears.
            let _closed: mpsc::Sender<()> = closed;
            let _lock = writer_lock;
            let mut db = writer;
            while let Some(job) = writer_queue.recv_blocking() {
                job(&mut db);
            }
        })
        .map_err(crate::error::io_error("start the writer thread"))?;
    Ok(Store {
        inner: Arc::new(Inner {
            queue,
            writer: Mutex::new(Some(Writer { thread, done })),
            readers: ReaderPool::new(readers),
            open_reader,
            lock: Mutex::new(lock_guard),
            tables,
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
