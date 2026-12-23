//! The threads of a booted runtime: `arty`'s async workers, and Tokio's pool for
//! blocking work.
//!
//! `arty`'s own blocking pool starts with one thread and adds one only when more
//! than five jobs per thread are waiting or running. A single slow job, such as
//! a large file, would then hold up all others. Tokio's pool starts a thread
//! whenever none is idle, and ends it after ten idle seconds.

use arty::runtime::ThreadPool;
use arty::runtime::thread::{BlockingTask, Error, Pool, Registry, RemoteRequest, RemoteTask};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Mutex, PoisonError};
use tokio::runtime::Handle;

pub(crate) struct Threads {
    workers: ThreadPool,
    blocking: Handle,
    /// Each job has a clone, so `finished` disconnects after the last one.
    running: Option<Sender<()>>,
    finished: Mutex<Receiver<()>>,
}

impl Threads {
    pub(crate) fn new(blocking: Handle) -> Self {
        let (running, finished) = channel();
        Self {
            workers: ThreadPool::per_processor(),
            blocking,
            running: Some(running),
            finished: Mutex::new(finished),
        }
    }
}

impl Pool for Threads {
    fn start(&self, registry: &Registry) -> Result<(), Error> {
        self.workers.start(registry)
    }

    fn submit_remote(&self, task: RemoteTask) {
        self.workers.submit_remote(task);
    }

    fn request_remote(&self, request: &RemoteRequest<'_>) -> Option<RemoteTask> {
        self.workers.request_remote(request)
    }

    fn execute_blocking(&self, task: BlockingTask) {
        let running = self.running.clone();
        drop(self.blocking.spawn_blocking(move || {
            task.run();
            drop(running);
        }));
    }
}

/// Stopping the runtime waits for started work here, like `arty`'s own pool. The
/// reactor ends after that, so the work can use timers and sockets until then.
impl Drop for Threads {
    fn drop(&mut self) {
        self.running = None;
        let finished = self.finished.get_mut();
        let _ = finished.unwrap_or_else(PoisonError::into_inner).recv();
    }
}

/// On Linux a new thread may only use the CPUs of the thread that started it,
/// and that is often a worker pinned to one. Call this before any is.
#[cfg(target_os = "linux")]
pub(crate) fn use_every_cpu() -> impl Fn() + Send + Sync + 'static {
    let cpus = many_cpus::SystemHardware::current().all_processors();
    move || cpus.pin_current_thread_to()
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn use_every_cpu() -> impl Fn() + Send + Sync + 'static {
    || {}
}
