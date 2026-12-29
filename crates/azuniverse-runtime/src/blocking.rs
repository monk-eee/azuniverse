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
    /// Threads that were woken or started and haven't looked for a job yet.
    coming: usize,
    /// Without the watcher.
    threads: usize,
    started: usize,
    watcher: Option<Thread>,
    /// The watcher is awake.
    watching: bool,
    closing: bool,
    /// How often the watcher has added threads.
    #[cfg(test)]
    additions: usize,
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
                coming: 0,
                threads: 0,
                started: 0,
                watcher: None,
                watching: false,
                closing: false,
                #[cfg(test)]
                additions: 0,
            }),
            ended: Condvar::new(),
        }))
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "the pool schedules host threads by host monotonic time"
    )]
    pub(crate) fn submit(&self, job: J) {
        let now = Instant::now();
        let mut state = self.0.state();
        state.waiting.push_back((job, now));
        if !state.someone_is_quick(now) {
            self.0.add_threads(state, 1);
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
    /// Wakes idle threads, or starts new ones within the limit.
    #[expect(
        clippy::disallowed_methods,
        reason = "the pool schedules host threads by host monotonic time"
    )]
    fn add_threads(self: &Arc<Self>, mut state: MutexGuard<'_, State<J>>, wanted: usize) {
        let now = Instant::now();
        let woken = wanted.min(state.idle.len());
        let keep = state.idle.len() - woken;
        let woken_threads = state.idle.split_off(keep);
        for idle in &woken_threads {
            state.set_busy(idle.id, now);
        }
        let new = (wanted - woken).min(self.limit.saturating_sub(state.threads));
        let first = state.started;
        state.started += new;
        state.threads += new;
        state.coming += woken + new;
        for id in first..first + new {
            state.set_busy(id, now);
        }
        drop(state);
        for idle in woken_threads.iter().rev() {
            idle.thread.unpark();
        }
        for id in first..first + new {
            self.start_thread(id);
        }
    }

    fn start_thread(self: &Arc<Self>, id: usize) {
        let shared = Arc::clone(self);
        let thread = thread::Builder::new().name(format!("{}-{id}", self.name));
        if thread.spawn(move || shared.work(id)).is_err() {
            let mut state = self.state();
            state.threads -= 1;
            state.coming -= 1;
            state.busy.retain(|(busy, _)| *busy != id);
            if state.threads == 0 {
                // Nobody will ever run these. Dropping them tells their callers.
                let lost = std::mem::take(&mut state.waiting);
                drop(state);
                drop(lost);
            }
        }
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "the pool schedules host threads by host monotonic time"
    )]
    fn work(self: Arc<Self>, id: usize) {
        (self.prepare)();
        let mut state = self.state();
        state.coming -= 1;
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
                    state.coming -= 1;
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
                self.add_threads(state, 1);
            }
        }
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "the pool schedules host threads by host monotonic time"
    )]
    fn keep_watch(self: Arc<Self>) {
        let mut last = Instant::now();
        loop {
            thread::sleep(PATIENCE);
            let mut state = self.state();
            if state.closing && state.waiting.is_empty() {
                break;
            }
            let now = Instant::now();
            // One for each that has waited too long, because all of them may be slow.
            if let Some((_, since)) = state.waiting.front() {
                last = now;
                if now.saturating_duration_since(*since) >= PATIENCE {
                    let late = state
                        .waiting
                        .iter()
                        .take(self.limit)
                        .take_while(|(_, since)| now.saturating_duration_since(*since) >= PATIENCE)
                        .count()
                        .saturating_sub(state.coming);
                    if late > 0 {
                        #[cfg(test)]
                        {
                            state.additions += 1;
                        }
                        self.add_threads(state, late);
                    }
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
    #[expect(
        clippy::disallowed_methods,
        reason = "measures real host threads, so the deadline is host time"
    )]
    fn many_slow_jobs_at_once_start_together() -> Result<(), Box<dyn std::error::Error>> {
        let pool = pool(512, KEEP);
        let everyone = Arc::new(std::sync::Barrier::new(500));
        let (done, results) = channel();
        let mut state = pool.0.state();
        for _ in 0..500 {
            let (everyone, done) = (Arc::clone(&everyone), done.clone());
            let job: Job = Box::new(move || {
                everyone.wait();
                let _ = done.send(());
            });
            state.waiting.push_back((job, Instant::now()));
        }
        pool.0.watch(state);
        for _ in 0..500 {
            results.recv_timeout(SOON)?;
        }
        let state = pool.0.state();
        assert_eq!((state.additions, state.started), (1, 500));
        Ok(())
    }

    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "measures real host threads, so the deadline is host time"
    )]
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
    #[expect(
        clippy::disallowed_methods,
        reason = "measures real host threads, so the deadline is host time"
    )]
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

    /// Set `STRESS_SECONDS` for a long run.
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "a stress run reads its length from STRESS_SECONDS and runs for real host time"
    )]
    fn no_job_is_ever_left_behind() -> Result<(), Box<dyn std::error::Error>> {
        let seconds = std::env::var("STRESS_SECONDS")
            .ok()
            .and_then(|s| s.parse().ok());
        let end = Instant::now() + Duration::from_secs(seconds.unwrap_or(1));
        let mut seed = 1_u64;
        let mut random = move |below: u64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 33) % below
        };
        let mut jobs = 0_u64;
        while Instant::now() < end {
            let limit = usize::try_from(random(8))? + 1;
            let pool = pool(limit, Duration::from_micros(random(2000)));
            for _ in 0..random(300) {
                let mut waiting = Vec::new();
                for _ in 0..random(20) {
                    let length = Duration::from_micros(
                        [0, 0, 0, 20, 300, 2000][usize::try_from(random(6))?],
                    );
                    waiting.push(submit(&pool, move || thread::sleep(length)));
                    jobs += 1;
                }
                for job in waiting {
                    job.recv_timeout(SOON)?;
                }
                thread::sleep(Duration::from_micros(random(3) * random(1500)));
            }
        }
        println!("{jobs} jobs");
        Ok(())
    }
}
