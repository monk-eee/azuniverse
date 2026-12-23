//! The execution seam, extracted from Azuifer's `azuifer-core/src/exec.rs`
//! (ADR-0078 Phase 1, ADR-0082).
//!
//! Products spawn tasks and offload blocking work through these functions
//! instead of naming a runtime, so their own crates need no direct `tokio`
//! spawning dependency. On a worker of an `arty` runtime initialized through
//! [`crate::boot`] or [`install_arty`], [`spawn`] keeps a task on the calling
//! worker, [`spawn_balanced`] spreads independent work such as accepted
//! connections round-robin across every worker, and [`spawn_blocking`] runs off
//! the workers with the caller's Tokio reactor and scheduler in scope. Outside `arty` (for example under `#[tokio::test]`), the same calls
//! fall back to `Spawner::new_tokio(None)`.

use std::cell::RefCell;
use std::future::Future;
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use arty::core::ThreadAware as _;
use arty::task::{Context, Scheduler};

pub use anyspawn::{JoinError, JoinHandle, Spawner};

/// The `arty` scheduler bound to this thread and every worker of its runtime.
#[derive(Clone)]
struct Ambient {
    scheduler: Scheduler,
    workers: Arc<Workers>,
}

struct Workers {
    schedulers: Vec<Scheduler>,
    next: AtomicUsize,
    startup_parallelism: Option<NonZeroUsize>,
}

impl Workers {
    fn next(&self) -> Option<&Scheduler> {
        let turn = self.next.fetch_add(1, Ordering::Relaxed);
        self.schedulers.get(turn % self.schedulers.len().max(1))
    }
}

thread_local! {
    static AMBIENT: RefCell<Option<Ambient>> = const { RefCell::new(None) };
}

fn ambient() -> Option<Ambient> {
    AMBIENT.with_borrow(Clone::clone)
}

/// Restores the previous ambient scheduler when dropped.
struct Entered(Option<Ambient>);

impl Drop for Entered {
    fn drop(&mut self) {
        let previous = self.0.take();
        AMBIENT.with_borrow_mut(|ambient| *ambient = previous);
    }
}

fn enter(ambient: Ambient) -> Entered {
    Entered(AMBIENT.with_borrow_mut(|current| current.replace(ambient)))
}

/// Binds every async worker of the `arty` runtime that `cx` runs on to this
/// seam, so work spawned on any of them stays on `arty`. Await it before
/// starting work that spawns.
///
/// # Errors
///
/// Returns an [`arty::task::JoinError`] if a worker registration task fails.
pub async fn install_arty(cx: &Context) -> Result<(), arty::task::JoinError> {
    install_workers(cx, None).await
}

pub(crate) async fn install_workers(
    cx: &Context,
    startup_parallelism: Option<NonZeroUsize>,
) -> Result<(), arty::task::JoinError> {
    let schedulers = cx
        .control()
        .workers()
        .map(|worker| {
            let mut scheduler = cx.scheduler().clone();
            scheduler.relocate(None, &worker);
            scheduler
        })
        .collect::<Vec<_>>();
    let workers = Arc::new(Workers {
        schedulers: schedulers.clone(),
        next: AtomicUsize::new(0),
        startup_parallelism,
    });
    let installs = schedulers
        .iter()
        .map(|scheduler| {
            let workers = Arc::clone(&workers);
            scheduler.spawn(move |cx| {
                let ambient = Ambient {
                    scheduler: cx.scheduler().clone(),
                    workers,
                };
                AMBIENT.with_borrow_mut(|current| *current = Some(ambient));
                async {}
            })
        })
        .collect::<Vec<_>>();
    for install in installs {
        install.await?;
    }
    Ok(())
}

/// The launching thread's [`std::thread::available_parallelism`] before
/// [`crate::boot`] started this runtime. Use this snapshot to size shared
/// work, not to determine the current thread's CPU affinity.
///
/// Returns `None` if the OS couldn't provide an estimate, outside the boot
/// runtime, or for manually registered workers ([`install_arty`]).
pub fn startup_parallelism() -> Option<NonZeroUsize> {
    AMBIENT.with_borrow(|slot| slot.as_ref()?.workers.startup_parallelism)
}

/// A spawner for the runtime that is current at the call: the calling `arty`
/// worker when inside an installed `arty` runtime, or the ambient Tokio
/// runtime otherwise.
pub fn spawner() -> Spawner {
    ambient().map_or_else(
        || Spawner::new_tokio(None),
        |ambient| Spawner::new_arty(ambient.scheduler),
    )
}

/// Runs `work` as a task on the calling worker. Dropping the handle lets it
/// run to completion. A pinned worker may see just one CPU on Linux. Use
/// [`startup_parallelism`] for sizing and [`spawn_blocking`] for child launches.
pub fn spawn<T: Send + 'static>(work: impl Future<Output = T> + Send + 'static) -> JoinHandle<T> {
    spawner().spawn(work)
}

/// Runs `work` as a task on the next `arty` worker in round-robin order, so
/// independent work such as accepted connections spreads across cores. Outside
/// `arty` it delegates to [`spawn`]. Each task still runs on one worker;
/// don't launch a multi-core child from that pinned thread.
pub fn spawn_balanced<T: Send + 'static>(
    work: impl Future<Output = T> + Send + 'static,
) -> JoinHandle<T> {
    match ambient()
        .as_ref()
        .and_then(|ambient| ambient.workers.next())
    {
        Some(scheduler) => Spawner::new_arty(scheduler.clone()).spawn(work),
        None => spawn(work),
    }
}

/// Runs blocking `work` (SQLite, the file system) off the async threads. On
/// `arty`, the work has the caller's Tokio reactor and scheduler in scope, so it
/// may still spawn or use Tokio I/O. Under [`crate::boot`] it waits about
/// 1 ms at most for a thread, a few when hundreds of jobs come at once, and
/// longer only when the thread limit is reached.
/// On Linux, new threads and processes inherit the launching thread's CPU
/// mask. Under [`crate::boot`], launch them here instead of on a pinned worker.
/// This doesn't widen the CPU allocation given to the parent process.
pub fn spawn_blocking<T, F>(work: F) -> JoinHandle<T>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    let Some(ambient) = ambient() else {
        return Spawner::new_tokio(None).spawn_blocking(work);
    };
    let reactor = tokio::runtime::Handle::try_current().ok();
    let request = crate::panics::current();
    Spawner::new_arty(ambient.scheduler.clone()).spawn_blocking(move || {
        let _reactor = reactor.as_ref().map(tokio::runtime::Handle::enter);
        let _ambient = enter(ambient);
        crate::panics::within(request, work)
    })
}

/// A [`hyper::rt::Executor`] that runs HTTP/2 stream tasks on the calling
/// `arty` worker through [`spawn`].
#[derive(Clone, Copy, Debug, Default)]
pub struct ArtyExecutor;

impl<F> hyper::rt::Executor<F> for ArtyExecutor
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    fn execute(&self, future: F) {
        drop(spawn(future));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use arty::runtime::policy::MonitorPolicy;
    use arty::runtime::{Runtime, ThreadPool};
    use hyper::rt::Executor as _;
    use std::collections::BTreeSet;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn thread_name() -> String {
        std::thread::current().name().unwrap_or_default().to_owned()
    }

    #[tokio::test]
    async fn blocking_work_returns_its_value_and_a_panic_becomes_an_error() -> Result<(), JoinError>
    {
        assert_eq!(spawn_blocking(|| 6 * 7).await?, 42);
        let failed =
            spawn_blocking(|| -> u8 { std::panic::resume_unwind(Box::new("expected")) }).await;
        assert!(failed.is_err_and(|error| error.is_panic()));
        Ok(())
    }

    #[tokio::test]
    async fn a_dropped_handle_leaves_the_task_running()
    -> Result<(), tokio::sync::oneshot::error::RecvError> {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        drop(spawn(async move {
            tokio::task::yield_now().await;
            let _ = sender.send(7);
        }));
        assert_eq!(receiver.await?, 7);
        Ok(())
    }

    #[test]
    fn installed_arty_workers_run_spawned_balanced_and_blocking_work() -> TestResult {
        let runtime = Runtime::builder()
            .name("exec-test")
            .thread_pool(ThreadPool::new().async_workers(2))
            .monitor(MonitorPolicy::disabled())
            .build()?;
        let (spawned, balanced, blocking, nested, executed) = runtime
            .scheduler()
            .block_on(async |cx| {
                install_arty(&cx).await.ok()?;
                let spawned = spawn(async { thread_name() }).await.ok()?;
                let mut balanced = BTreeSet::new();
                for _ in 0..4 {
                    balanced.insert(spawn_balanced(async { thread_name() }).await.ok()?);
                }
                let blocking = spawn_blocking(thread_name).await.ok()?;
                let nested = spawn_blocking(|| spawn(async { thread_name() }))
                    .await
                    .ok()?
                    .await
                    .ok()?;
                let (tx, rx) = tokio::sync::oneshot::channel();
                ArtyExecutor.execute(async move {
                    let _ = tx.send(thread_name());
                });
                let executed = rx.await.ok()?;
                Some((spawned, balanced, blocking, nested, executed))
            })?
            .ok_or("arty exec test task failed")?;
        let _ = runtime.stop();
        assert!(spawned.starts_with("exec-test-async-"), "{spawned}");
        assert_eq!(balanced.len(), 2, "{balanced:?}");
        assert!(
            balanced
                .iter()
                .all(|name| name.starts_with("exec-test-async-")),
            "{balanced:?}"
        );
        assert!(blocking.starts_with("exec-test-blocking-"), "{blocking}");
        assert!(nested.starts_with("exec-test-async-"), "{nested}");
        assert!(executed.starts_with("exec-test-async-"), "{executed}");
        Ok(())
    }
}
