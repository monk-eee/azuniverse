//! Threads for blocking work: few and warm for short jobs, more as soon as a job
//! is slow.
//!
//! Waking a thread for every short job costs more than the job. One thread that
//! takes one job after the other is faster, but then a slow job holds up all the
//! others. So a job waits for a busy thread only for [`PATIENCE`]: a thread that
//! has been busy with one job for that long doesn't count any more, and another
//! one is woken or started.

use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, Thread};
use std::time::{Duration, Instant};

/// How long a job may wait for a thread that is busy with another one.
const PATIENCE: Duration = Duration::from_micros(250);
/// How long an idle thread stays, like Tokio's.
const KEEP: Duration = Duration::from_secs(10);
/// How long the watcher goes on when nothing waits any more, so that it isn't
/// woken for every job.
const WATCH: Duration = Duration::from_millis(20);

pub(crate) struct Pool<J: Send + 'static>(Arc<Shared<J>>);

struct Shared<J> {
    run: Box<dyn Fn(J) + Send + Sync>,
    limit: usize,
    keep: Duration,
    name: String,
    /// Runs on each new thread first.
    prepare: Box<dyn Fn() + Send + Sync>,
    state: Mutex<State<J>>,
    ended: Condvar,
}

struct State<J> {
    waiting: VecDeque<(J, Instant)>,
    /// The one that was busy last is woken first.
    idle: Vec<Idle>,
    /// Since when each busy thread has had its job.
    busy: Vec<(usize, Instant)>,
    /// Without the watcher.
    threads: usize,
    started: usize,
    watcher: Option<Thread>,
    /// The watcher is awake.
    watching: bool,
    closing: bool,
}

struct Idle {
    id: usize,
    thread: Thread,
}

impl<J> Shared<J> {
    fn state(&self) -> MutexGuard<'_, State<J>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl<J: Send + 'static> Pool<J> {
    pub(crate) fn new(
        name: String,
        limit: usize,
        prepare: impl Fn() + Send + Sync + 'static,
        run: impl Fn(J) + Send + Sync + 'static,
    ) -> Self {
        Self::keeping(KEEP, name, limit, prepare, run)
    }

    fn keeping(
        keep: Duration,
        name: String,
        limit: usize,
        prepare: impl Fn() + Send + Sync + 'static,
        run: impl Fn(J) + Send + Sync + 'static,
    ) -> Self {
        Self(Arc::new(Shared {
            run: Box::new(run),
            limit,
            keep,
            name,
            prepare: Box::new(prepare),
            state: Mutex::new(State {
                waiting: VecDeque::new(),
                idle: Vec::new(),
                busy: Vec::new(),
                threads: 0,
                started: 0,
                watcher: None,
                watching: false,
                closing: false,
            }),
            ended: Condvar::new(),
        }))
    }

    pub(crate) fn submit(&self, job: J) {
        let now = Instant::now();
        let mut state = self.0.state();
        state.waiting.push_back((job, now));
        if !state.someone_is_quick(now) {
            self.0.add_thread(state);
        } else if !state.watching {
            self.0.watch(state);
        }
    }
}

impl<J> State<J> {
    /// A busy thread that will probably take the next job soon.
    fn someone_is_quick(&self, now: Instant) -> bool {
        self.busy
            .iter()
            .any(|(_, since)| now.saturating_duration_since(*since) < PATIENCE)
    }

    fn set_busy(&mut self, id: usize, now: Instant) {
        match self.busy.iter_mut().find(|(busy, _)| *busy == id) {
            Some((_, since)) => *since = now,
            None => self.busy.push((id, now)),
        }
    }
}

impl<J: Send + 'static> Shared<J> {
    /// Wakes an idle thread, or starts one within the limit.
    fn add_thread(self: &Arc<Self>, mut state: MutexGuard<'_, State<J>>) {
        if let Some(idle) = state.idle.pop() {
            state.set_busy(idle.id, Instant::now());
            drop(state);
            idle.thread.unpark();
            return;
        }
        if state.threads >= self.limit {
            return;
        }
        let id = state.started;
        state.started += 1;
        state.threads += 1;
        state.set_busy(id, Instant::now());
        drop(state);
        let shared = Arc::clone(self);
        let thread = thread::Builder::new().name(format!("{}-{id}", self.name));
        if thread.spawn(move || shared.work(id)).is_err() {
            let mut state = self.state();
            state.threads -= 1;
            state.busy.retain(|(busy, _)| *busy != id);
            if state.threads == 0 {
                // Nobody will ever run these. Dropping them tells their callers.
                let lost = std::mem::take(&mut state.waiting);
                drop(state);
                drop(lost);
            }
        }
    }

    fn work(self: Arc<Self>, id: usize) {
        (self.prepare)();
        let mut state = self.state();
        loop {
            if let Some((job, _)) = state.waiting.pop_front() {
                state.set_busy(id, Instant::now());
                drop(state);
                // The caller learns about a panic from the job itself.
                let _ = catch_unwind(AssertUnwindSafe(|| (self.run)(job)));
                state = self.state();
                continue;
            }
            state.busy.retain(|(busy, _)| *busy != id);
            if state.closing {
                break;
            }
            let thread = thread::current();
            state.idle.push(Idle { id, thread });
            drop(state);
            let slept = Instant::now();
            loop {
                thread::park_timeout(self.keep.saturating_sub(slept.elapsed()));
                state = self.state();
                let Some(at) = state.idle.iter().position(|idle| idle.id == id) else {
                    break;
                };
                if state.closing || slept.elapsed() >= self.keep {
                    state.idle.remove(at);
                    state.threads -= 1;
                    self.ended.notify_all();
                    return;
                }
                drop(state);
            }
        }
        state.threads -= 1;
        self.ended.notify_all();
    }

    /// Makes sure that somebody looks after the job that waits.
    fn watch(self: &Arc<Self>, mut state: MutexGuard<'_, State<J>>) {
        state.watching = true;
        if let Some(watcher) = state.watcher.clone() {
            drop(state);
            watcher.unpark();
            return;
        }
        let shared = Arc::clone(self);
        let thread = thread::Builder::new().name(format!("{}-watch", self.name));
        match thread.spawn(move || shared.keep_watch()) {
            Ok(watcher) => state.watcher = Some(watcher.thread().clone()),
            Err(_) => {
                state.watching = false;
                self.add_thread(state);
            }
        }
    }

    fn keep_watch(self: Arc<Self>) {
        let mut last = Instant::now();
        loop {
            thread::sleep(PATIENCE);
            let mut state = self.state();
            if state.closing && state.waiting.is_empty() {
                break;
            }
            let now = Instant::now();
            if let Some((_, since)) = state.waiting.front() {
                last = now;
                if now.saturating_duration_since(*since) >= PATIENCE {
                    self.add_thread(state);
                }
            } else if now.saturating_duration_since(last) >= WATCH {
                state.watching = false;
                while !state.watching && !state.closing {
                    drop(state);
                    thread::park();
                    state = self.state();
                }
                last = Instant::now();
            }
        }
        self.state().watcher = None;
        self.ended.notify_all();
    }
}

/// Runs what is waiting, then waits until every thread has ended.
impl<J: Send + 'static> Drop for Pool<J> {
    fn drop(&mut self) {
        let mut state = self.0.state();
        state.closing = true;
        for idle in &state.idle {
            idle.thread.unpark();
        }
        if let Some(watcher) = &state.watcher {
            watcher.unpark();
        }
        while state.threads > 0 || state.watcher.is_some() {
            state = self
                .0
                .ended
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{Receiver, channel};

    type Job = Box<dyn FnOnce() + Send>;

    fn pool(limit: usize, keep: Duration) -> Pool<Job> {
        Pool::keeping(keep, "test".into(), limit, || {}, |job: Job| job())
    }

    fn submit<T: Send + 'static>(
        pool: &Pool<Job>,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Receiver<T> {
        let (done, result) = channel();
        pool.submit(Box::new(move || drop(done.send(work()))));
        result
    }

    const SOON: Duration = Duration::from_secs(20);

    #[test]
    fn short_jobs_share_a_warm_thread() -> Result<(), Box<dyn std::error::Error>> {
        let pool = pool(512, KEEP);
        for number in 0..2000 {
            assert_eq!(submit(&pool, move || number).recv_timeout(SOON)?, number);
        }
        // Tokio's pool uses more too, when a thread isn't idle again in time.
        let started = pool.0.state().started;
        assert!(started < 20, "{started} threads for one job at a time");
        Ok(())
    }

    #[test]
    fn slow_jobs_hold_up_nobody_within_the_limit() -> Result<(), Box<dyn std::error::Error>> {
        let pool = pool(4, KEEP);
        let slow: Vec<_> = (0..3)
            .map(|_| {
                let (release, released) = channel::<()>();
                let _ = submit(&pool, move || released.recv());
                release
            })
            .collect();
        for _ in 0..100 {
            submit(&pool, || {}).recv_timeout(SOON)?;
        }
        let (release, released) = channel::<()>();
        let _ = submit(&pool, move || released.recv());
        let late = submit(&pool, || {});
        assert!(late.recv_timeout(Duration::from_millis(100)).is_err());
        assert_eq!(pool.0.state().threads, 4);
        drop(slow);
        late.recv_timeout(SOON)?;
        drop(release);
        Ok(())
    }

    #[test]
    fn a_panic_leaves_the_thread_working_and_idle_ones_end()
    -> Result<(), Box<dyn std::error::Error>> {
        let pool = pool(1, Duration::from_millis(50));
        for _ in 0..3 {
            let lost = submit(&pool, || std::panic::resume_unwind(Box::new("expected")));
            assert!(lost.recv_timeout(SOON).is_err());
            submit(&pool, || {}).recv_timeout(SOON)?;
            let started = Instant::now();
            while pool.0.state().threads > 0 {
                assert!(started.elapsed() < SOON, "the thread stays");
                thread::sleep(Duration::from_millis(5));
            }
        }
        Ok(())
    }

    #[test]
    fn dropping_the_pool_runs_what_waits_and_ends_every_thread() {
        let pool = pool(2, KEEP);
        let done = Arc::new(Mutex::new(0));
        for _ in 0..50 {
            let done = Arc::clone(&done);
            pool.submit(Box::new(move || {
                thread::sleep(Duration::from_millis(1));
                *done.lock().unwrap_or_else(PoisonError::into_inner) += 1;
            }));
        }
        let shared = Arc::downgrade(&pool.0);
        drop(pool);
        assert_eq!(*done.lock().unwrap_or_else(PoisonError::into_inner), 50);
        let started = Instant::now();
        while shared.strong_count() > 0 {
            assert!(started.elapsed() < SOON, "a thread is left");
            thread::yield_now();
        }
    }
}
