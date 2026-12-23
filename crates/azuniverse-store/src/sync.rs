//! Spawner-agnostic async synchronization primitives for [`crate::Store`]:
//! a oneshot reply channel, a bounded async-send / blocking-recv write queue,
//! and a pausable reader pool with post-commit drain tracking.
//!
//! Uses only `std::sync` and `std::task::Waker`, so [`crate::Store`] works on
//! any async executor (`arty`, Tokio, or a minimal test executor) without
//! coupling to Tokio's runtime or channels.

use std::collections::{BTreeMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker};

use rusqlite::Connection;

use crate::StoreError;

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn register_waker(
    waiters: &mut VecDeque<(u64, Option<Waker>)>,
    next_id: &mut u64,
    slot: &mut Option<u64>,
    waker: &Waker,
) {
    if let Some(id) = *slot {
        if let Some((_, existing)) = waiters.iter_mut().find(|(entry_id, _)| *entry_id == id) {
            *existing = Some(waker.clone());
            return;
        }
        waiters.push_back((id, Some(waker.clone())));
        return;
    }
    let id = *next_id;
    *next_id = next_id.wrapping_add(1);
    *slot = Some(id);
    waiters.push_back((id, Some(waker.clone())));
}

fn remove_waker(waiters: &mut VecDeque<(u64, Option<Waker>)>, slot: &mut Option<u64>) {
    if let Some(id) = slot.take()
        && let Some(pos) = waiters.iter().position(|(entry_id, _)| *entry_id == id)
    {
        waiters.remove(pos);
    }
}

fn pop_waker(waiters: &mut VecDeque<(u64, Option<Waker>)>) -> Option<Waker> {
    while let Some((_, waker)) = waiters.pop_front() {
        if let Some(waker) = waker {
            return Some(waker);
        }
    }
    None
}

fn drain_wakers(waiters: &mut VecDeque<(u64, Option<Waker>)>) -> Vec<Waker> {
    waiters.drain(..).filter_map(|(_, waker)| waker).collect()
}

fn readers_below(active: &BTreeMap<u64, usize>, target_generation: u64) -> bool {
    active
        .keys()
        .next()
        .is_some_and(|&oldest| oldest < target_generation)
}

fn register_generation_waker(
    waiters: &mut Vec<(u64, u64, Option<Waker>)>,
    next_id: &mut u64,
    slot: &mut Option<u64>,
    target_generation: u64,
    waker: &Waker,
) {
    if let Some(id) = *slot {
        if let Some((_, _, existing)) = waiters.iter_mut().find(|(entry_id, _, _)| *entry_id == id)
        {
            *existing = Some(waker.clone());
            return;
        }
        waiters.push((id, target_generation, Some(waker.clone())));
        return;
    }
    let id = *next_id;
    *next_id = next_id.wrapping_add(1);
    *slot = Some(id);
    waiters.push((id, target_generation, Some(waker.clone())));
}

fn remove_generation_waker(waiters: &mut Vec<(u64, u64, Option<Waker>)>, slot: &mut Option<u64>) {
    if let Some(id) = slot.take()
        && let Some(pos) = waiters.iter().position(|(entry_id, _, _)| *entry_id == id)
    {
        waiters.swap_remove(pos);
    }
}

fn take_ready_generation_waiters(
    waiters: &mut Vec<(u64, u64, Option<Waker>)>,
    oldest_active: Option<u64>,
) -> Vec<Waker> {
    let mut ready = Vec::new();
    let mut index = 0;
    while index < waiters.len() {
        let target = waiters[index].1;
        if oldest_active.is_none_or(|oldest| oldest >= target) {
            let (_, _, waker) = waiters.swap_remove(index);
            if let Some(waker) = waker {
                ready.push(waker);
            }
        } else {
            index += 1;
        }
    }
    ready
}

// ---------------------------------------------------------------------------
// Oneshot reply channel
// ---------------------------------------------------------------------------

struct OneshotState<T> {
    value: Option<T>,
    closed: bool,
    waker: Option<Waker>,
}

pub(crate) struct OneshotSender<T> {
    shared: Arc<Mutex<OneshotState<T>>>,
}

pub(crate) struct OneshotReceiver<T> {
    shared: Arc<Mutex<OneshotState<T>>>,
}

pub(crate) fn oneshot<T>() -> (OneshotSender<T>, OneshotReceiver<T>) {
    let shared = Arc::new(Mutex::new(OneshotState {
        value: None,
        closed: false,
        waker: None,
    }));
    (
        OneshotSender {
            shared: Arc::clone(&shared),
        },
        OneshotReceiver { shared },
    )
}

impl<T> OneshotSender<T> {
    pub(crate) fn send(self, value: T) {
        let waker = {
            let mut state = lock(&self.shared);
            state.value = Some(value);
            state.closed = true;
            state.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

impl<T> Drop for OneshotSender<T> {
    fn drop(&mut self) {
        let waker = {
            let mut state = lock(&self.shared);
            if state.closed {
                return;
            }
            state.closed = true;
            state.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

impl<T> Future for OneshotReceiver<T> {
    type Output = Result<T, ()>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut state = lock(&self.shared);
        if let Some(value) = state.value.take() {
            return Poll::Ready(Ok(value));
        }
        if state.closed {
            return Poll::Ready(Err(()));
        }
        state.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

// ---------------------------------------------------------------------------
// Bounded async-send / blocking-recv write queue
// ---------------------------------------------------------------------------

struct QueueState<T> {
    items: VecDeque<T>,
    capacity: usize,
    accepting: bool,
    allow_writer_exit: bool,
    send_waiters: VecDeque<(u64, Option<Waker>)>,
    next_id: u64,
}

pub(crate) struct WriteQueue<T> {
    state: Mutex<QueueState<T>>,
    not_empty: Condvar,
}

impl<T> WriteQueue<T> {
    pub(crate) fn new(capacity: usize) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(QueueState {
                items: VecDeque::with_capacity(capacity.min(64)),
                capacity: capacity.max(1),
                accepting: true,
                allow_writer_exit: false,
                send_waiters: VecDeque::new(),
                next_id: 0,
            }),
            not_empty: Condvar::new(),
        })
    }

    pub(crate) fn send_async(self: &Arc<Self>, item: T) -> SendFuture<T> {
        SendFuture {
            queue: Arc::clone(self),
            item: Some(item),
            waiter_id: None,
        }
    }

    pub(crate) fn available_slots(&self) -> usize {
        let state = lock(&self.state);
        if !state.accepting {
            return 0;
        }
        state.capacity.saturating_sub(state.items.len())
    }

    /// Rejects new submissions immediately while allowing the writer thread to
    /// continue draining already-queued items until [`Self::finish_writer`].
    pub(crate) fn stop_accepting(&self) {
        let wakers = {
            let mut state = lock(&self.state);
            state.accepting = false;
            drain_wakers(&mut state.send_waiters)
        };
        for waker in wakers {
            waker.wake();
        }
    }

    /// Allows the writer thread to exit once all queued items have been drained.
    pub(crate) fn finish_writer(&self) {
        let wakers = {
            let mut state = lock(&self.state);
            state.accepting = false;
            state.allow_writer_exit = true;
            let wakers = drain_wakers(&mut state.send_waiters);
            self.not_empty.notify_all();
            wakers
        };
        for waker in wakers {
            waker.wake();
        }
    }

    pub(crate) fn recv_blocking(&self) -> Option<T> {
        let mut state = lock(&self.state);
        loop {
            if let Some(item) = state.items.pop_front() {
                let waker = pop_waker(&mut state.send_waiters);
                drop(state);
                if let Some(waker) = waker {
                    waker.wake();
                }
                return Some(item);
            }
            if state.allow_writer_exit {
                return None;
            }
            state = self
                .not_empty
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

pub(crate) struct SendFuture<T> {
    queue: Arc<WriteQueue<T>>,
    item: Option<T>,
    waiter_id: Option<u64>,
}

impl<T> Unpin for SendFuture<T> {}

impl<T> Future for SendFuture<T> {
    type Output = Result<(), StoreError>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        let mut state = lock(&this.queue.state);
        if !state.accepting {
            remove_waker(&mut state.send_waiters, &mut this.waiter_id);
            this.item = None;
            return Poll::Ready(Err(StoreError::Closed));
        }
        if state.items.len() < state.capacity {
            remove_waker(&mut state.send_waiters, &mut this.waiter_id);
            if let Some(item) = this.item.take() {
                state.items.push_back(item);
                this.queue.not_empty.notify_one();
            }
            return Poll::Ready(Ok(()));
        }
        let QueueState {
            send_waiters,
            next_id,
            ..
        } = &mut *state;
        register_waker(send_waiters, next_id, &mut this.waiter_id, cx.waker());
        Poll::Pending
    }
}

impl<T> Drop for SendFuture<T> {
    fn drop(&mut self) {
        let waker = {
            let mut state = lock(&self.queue.state);
            remove_waker(&mut state.send_waiters, &mut self.waiter_id);
            if self.item.is_some() && state.accepting && state.items.len() < state.capacity {
                pop_waker(&mut state.send_waiters)
            } else {
                None
            }
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

// ---------------------------------------------------------------------------
// Spawner-agnostic reader pool with pause/reopen, close, and post-commit drain
// ---------------------------------------------------------------------------

struct ReaderPoolState {
    idle: Vec<Connection>,
    in_flight: usize,
    commit_generation: u64,
    active_generations: BTreeMap<u64, usize>,
    post_commit_in_flight: usize,
    paused: bool,
    closed: bool,
    read_waiters: VecDeque<(u64, Option<Waker>)>,
    drain_waiters: VecDeque<(u64, Option<Waker>)>,
    post_commit_waiters: VecDeque<(u64, Option<Waker>)>,
    generation_waiters: Vec<(u64, u64, Option<Waker>)>,
    next_id: u64,
}

pub(crate) struct ReaderPool {
    state: Mutex<ReaderPoolState>,
    capacity: usize,
}

impl ReaderPool {
    pub(crate) fn new(readers: Vec<Connection>) -> Arc<Self> {
        let capacity = readers.len();
        Arc::new(Self {
            state: Mutex::new(ReaderPoolState {
                idle: readers,
                in_flight: 0,
                commit_generation: 0,
                active_generations: BTreeMap::new(),
                post_commit_in_flight: 0,
                paused: false,
                closed: false,
                read_waiters: VecDeque::new(),
                drain_waiters: VecDeque::new(),
                post_commit_waiters: VecDeque::new(),
                generation_waiters: Vec::new(),
                next_id: 0,
            }),
            capacity,
        })
    }

    pub(crate) fn capacity(&self) -> usize {
        self.capacity
    }

    pub(crate) fn commit_generation(&self) -> u64 {
        lock(&self.state).commit_generation
    }

    pub(crate) fn advance_generation(&self) -> u64 {
        let mut state = lock(&self.state);
        state.commit_generation += 1;
        state.commit_generation
    }

    pub(crate) fn advance_generation_and_track_post_commit(
        self: &Arc<Self>,
    ) -> (u64, PostCommitGuard) {
        let mut state = lock(&self.state);
        state.commit_generation += 1;
        let generation = state.commit_generation;
        state.post_commit_in_flight += 1;
        (
            generation,
            PostCommitGuard {
                pool: Arc::clone(self),
            },
        )
    }

    pub(crate) fn has_readers_below(&self, target_generation: u64) -> bool {
        readers_below(&lock(&self.state).active_generations, target_generation)
    }

    pub(crate) fn wait_for_readers_below(
        self: &Arc<Self>,
        target_generation: u64,
    ) -> WaitForGenerationFuture {
        WaitForGenerationFuture {
            pool: Arc::clone(self),
            target_generation,
            waiter_id: None,
        }
    }

    pub(crate) fn drain_post_commit(self: &Arc<Self>) -> PostCommitDrainFuture {
        PostCommitDrainFuture {
            pool: Arc::clone(self),
            waiter_id: None,
        }
    }

    pub(crate) fn acquire(self: &Arc<Self>) -> AcquireReaderFuture {
        AcquireReaderFuture {
            pool: Arc::clone(self),
            waiter_id: None,
            acquired: false,
        }
    }

    pub(crate) fn track_post_commit(self: &Arc<Self>) -> PostCommitGuard {
        let mut state = lock(&self.state);
        state.post_commit_in_flight += 1;
        PostCommitGuard {
            pool: Arc::clone(self),
        }
    }

    pub(crate) fn pause_and_drain(self: &Arc<Self>) -> PausePoolFuture {
        PausePoolFuture {
            pool: Arc::clone(self),
            acquired_pause: false,
            waiter_id: None,
        }
    }

    /// Closes the pool without waiting. Reads still running close their own
    /// connection when they finish.
    pub(crate) fn close_idle(&self) -> Vec<Connection> {
        let mut state = lock(&self.state);
        state.closed = true;
        std::mem::take(&mut state.idle)
    }

    pub(crate) fn close_and_drain(self: &Arc<Self>) -> ClosePoolFuture {
        let read_wakers = {
            let mut state = lock(&self.state);
            state.closed = true;
            drain_wakers(&mut state.read_waiters)
        };
        for waker in read_wakers {
            waker.wake();
        }
        ClosePoolFuture {
            pool: Arc::clone(self),
            waiter_id: None,
        }
    }
}

pub(crate) struct ReaderLease {
    pool: Arc<ReaderPool>,
    generation: u64,
    conn: Option<Connection>,
}

impl ReaderLease {
    pub(crate) fn connection_mut(&mut self) -> Result<&mut Connection, StoreError> {
        self.conn.as_mut().ok_or(StoreError::Closed)
    }
}

impl Drop for ReaderLease {
    fn drop(&mut self) {
        let conn = self.conn.take();
        let (drop_conn, wakers, gen_wakers) = {
            let mut state = lock(&self.pool.state);
            state.in_flight = state.in_flight.saturating_sub(1);
            if let Some(count) = state.active_generations.get_mut(&self.generation) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    state.active_generations.remove(&self.generation);
                }
            }
            let oldest = state.active_generations.keys().next().copied();
            let gen_wakers = take_ready_generation_waiters(&mut state.generation_waiters, oldest);
            if state.closed {
                let wakers =
                    if state.in_flight == 0 && state.post_commit_in_flight == 0 && !state.paused {
                        drain_wakers(&mut state.drain_waiters)
                    } else {
                        Vec::new()
                    };
                (conn, wakers, gen_wakers)
            } else {
                if let Some(conn) = conn {
                    state.idle.push(conn);
                }
                let wakers = if state.paused {
                    if state.in_flight == 0 && state.post_commit_in_flight == 0 {
                        drain_wakers(&mut state.drain_waiters)
                    } else {
                        Vec::new()
                    }
                } else {
                    pop_waker(&mut state.read_waiters).into_iter().collect()
                };
                (None, wakers, gen_wakers)
            }
        };
        drop(drop_conn);
        for waker in gen_wakers {
            waker.wake();
        }
        for waker in wakers {
            waker.wake();
        }
    }
}

pub(crate) struct PostCommitGuard {
    pool: Arc<ReaderPool>,
}

impl Drop for PostCommitGuard {
    fn drop(&mut self) {
        let (drain_wakers_ready, post_commit_wakers_ready) = {
            let mut state = lock(&self.pool.state);
            state.post_commit_in_flight = state.post_commit_in_flight.saturating_sub(1);
            let post_commit_wakers_ready = if state.post_commit_in_flight == 0 {
                drain_wakers(&mut state.post_commit_waiters)
            } else {
                Vec::new()
            };
            let drain_wakers_ready = if (state.closed || state.paused)
                && state.in_flight == 0
                && state.post_commit_in_flight == 0
            {
                drain_wakers(&mut state.drain_waiters)
            } else {
                Vec::new()
            };
            (drain_wakers_ready, post_commit_wakers_ready)
        };
        for waker in post_commit_wakers_ready {
            waker.wake();
        }
        for waker in drain_wakers_ready {
            waker.wake();
        }
    }
}

pub(crate) struct AcquireReaderFuture {
    pool: Arc<ReaderPool>,
    waiter_id: Option<u64>,
    acquired: bool,
}

impl Future for AcquireReaderFuture {
    type Output = Result<ReaderLease, StoreError>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        let mut state = lock(&this.pool.state);
        if state.closed {
            remove_waker(&mut state.read_waiters, &mut this.waiter_id);
            return Poll::Ready(Err(StoreError::Closed));
        }
        if !state.paused
            && let Some(conn) = state.idle.pop()
        {
            remove_waker(&mut state.read_waiters, &mut this.waiter_id);
            let generation = state.commit_generation;
            state.in_flight += 1;
            *state.active_generations.entry(generation).or_insert(0) += 1;
            this.acquired = true;
            return Poll::Ready(Ok(ReaderLease {
                pool: Arc::clone(&this.pool),
                generation,
                conn: Some(conn),
            }));
        }
        let ReaderPoolState {
            read_waiters,
            next_id,
            ..
        } = &mut *state;
        register_waker(read_waiters, next_id, &mut this.waiter_id, cx.waker());
        Poll::Pending
    }
}

impl Drop for AcquireReaderFuture {
    fn drop(&mut self) {
        let waker = {
            let mut state = lock(&self.pool.state);
            remove_waker(&mut state.read_waiters, &mut self.waiter_id);
            if !self.acquired && !state.closed && !state.paused && !state.idle.is_empty() {
                pop_waker(&mut state.read_waiters)
            } else {
                None
            }
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

pub(crate) struct PoolPauseGuard {
    pool: Arc<ReaderPool>,
}

impl PoolPauseGuard {
    pub(crate) fn take_idle(&self) -> Vec<Connection> {
        let mut state = lock(&self.pool.state);
        std::mem::take(&mut state.idle)
    }

    pub(crate) fn install_readers(&self, readers: Vec<Connection>) -> Result<(), StoreError> {
        let mut state = lock(&self.pool.state);
        if state.closed {
            drop(state);
            drop(readers);
            return Err(StoreError::Closed);
        }
        state.idle = readers;
        Ok(())
    }
}

impl Drop for PoolPauseGuard {
    fn drop(&mut self) {
        let (read_wakers, drain_wakers) = {
            let mut state = lock(&self.pool.state);
            state.paused = false;
            (
                drain_wakers(&mut state.read_waiters),
                drain_wakers(&mut state.drain_waiters),
            )
        };
        for waker in read_wakers {
            waker.wake();
        }
        for waker in drain_wakers {
            waker.wake();
        }
    }
}

pub(crate) struct PausePoolFuture {
    pool: Arc<ReaderPool>,
    acquired_pause: bool,
    waiter_id: Option<u64>,
}

impl Future for PausePoolFuture {
    type Output = Result<PoolPauseGuard, StoreError>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        let mut state = lock(&this.pool.state);
        if state.closed {
            remove_waker(&mut state.drain_waiters, &mut this.waiter_id);
            if this.acquired_pause {
                state.paused = false;
                this.acquired_pause = false;
                let wakers = drain_wakers(&mut state.drain_waiters);
                drop(state);
                for waker in wakers {
                    waker.wake();
                }
            }
            return Poll::Ready(Err(StoreError::Closed));
        }
        if !this.acquired_pause {
            if state.paused {
                let ReaderPoolState {
                    drain_waiters,
                    next_id,
                    ..
                } = &mut *state;
                register_waker(drain_waiters, next_id, &mut this.waiter_id, cx.waker());
                return Poll::Pending;
            }
            state.paused = true;
            this.acquired_pause = true;
        }
        if state.in_flight == 0 && state.post_commit_in_flight == 0 {
            remove_waker(&mut state.drain_waiters, &mut this.waiter_id);
            this.acquired_pause = false;
            return Poll::Ready(Ok(PoolPauseGuard {
                pool: Arc::clone(&this.pool),
            }));
        }
        let ReaderPoolState {
            drain_waiters,
            next_id,
            ..
        } = &mut *state;
        register_waker(drain_waiters, next_id, &mut this.waiter_id, cx.waker());
        Poll::Pending
    }
}

impl Drop for PausePoolFuture {
    fn drop(&mut self) {
        let (read_wakers, drain_wakers) = {
            let mut state = lock(&self.pool.state);
            remove_waker(&mut state.drain_waiters, &mut self.waiter_id);
            if self.acquired_pause {
                state.paused = false;
                self.acquired_pause = false;
                (
                    drain_wakers(&mut state.read_waiters),
                    drain_wakers(&mut state.drain_waiters),
                )
            } else {
                (Vec::new(), Vec::new())
            }
        };
        for waker in read_wakers {
            waker.wake();
        }
        for waker in drain_wakers {
            waker.wake();
        }
    }
}

pub(crate) struct ClosePoolFuture {
    pool: Arc<ReaderPool>,
    waiter_id: Option<u64>,
}

impl Future for ClosePoolFuture {
    type Output = Vec<Connection>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        let mut state = lock(&this.pool.state);
        if state.in_flight == 0 && state.post_commit_in_flight == 0 && !state.paused {
            remove_waker(&mut state.drain_waiters, &mut this.waiter_id);
            return Poll::Ready(std::mem::take(&mut state.idle));
        }
        let ReaderPoolState {
            drain_waiters,
            next_id,
            ..
        } = &mut *state;
        register_waker(drain_waiters, next_id, &mut this.waiter_id, cx.waker());
        Poll::Pending
    }
}

impl Drop for ClosePoolFuture {
    fn drop(&mut self) {
        let mut state = lock(&self.pool.state);
        remove_waker(&mut state.drain_waiters, &mut self.waiter_id);
    }
}

pub(crate) struct WaitForGenerationFuture {
    pool: Arc<ReaderPool>,
    target_generation: u64,
    waiter_id: Option<u64>,
}

impl Future for WaitForGenerationFuture {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        let mut state = lock(&this.pool.state);
        if !readers_below(&state.active_generations, this.target_generation) {
            remove_generation_waker(&mut state.generation_waiters, &mut this.waiter_id);
            return Poll::Ready(());
        }
        let ReaderPoolState {
            generation_waiters,
            next_id,
            ..
        } = &mut *state;
        register_generation_waker(
            generation_waiters,
            next_id,
            &mut this.waiter_id,
            this.target_generation,
            cx.waker(),
        );
        Poll::Pending
    }
}

impl Drop for WaitForGenerationFuture {
    fn drop(&mut self) {
        let mut state = lock(&self.pool.state);
        remove_generation_waker(&mut state.generation_waiters, &mut self.waiter_id);
    }
}

pub(crate) struct PostCommitDrainFuture {
    pool: Arc<ReaderPool>,
    waiter_id: Option<u64>,
}

impl Future for PostCommitDrainFuture {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        let mut state = lock(&this.pool.state);
        if state.post_commit_in_flight == 0 {
            remove_waker(&mut state.post_commit_waiters, &mut this.waiter_id);
            return Poll::Ready(());
        }
        let ReaderPoolState {
            post_commit_waiters,
            next_id,
            ..
        } = &mut *state;
        register_waker(
            post_commit_waiters,
            next_id,
            &mut this.waiter_id,
            cx.waker(),
        );
        Poll::Pending
    }
}

impl Drop for PostCommitDrainFuture {
    fn drop(&mut self) {
        let mut state = lock(&self.pool.state);
        remove_waker(&mut state.post_commit_waiters, &mut self.waiter_id);
    }
}
