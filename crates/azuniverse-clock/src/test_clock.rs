use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use crate::{
    Clock, PORTABLE_MAX_MILLIS, PORTABLE_MIN_MILLIS, portable_from_millis, rfc3339_millis,
    to_unix_millis,
};

/// The operating-system time source every public constructor runs on.
fn system_source() -> Arc<dyn Clock> {
    Arc::new(tick::SimpleClock::new_system())
}

/// A controllable clock for tests and `--test-clock` mode.
///
/// The reported time is a base plus a signed millisecond offset. While
/// running, the base is the source clock (real time for public constructors);
/// while frozen, it is a fixed millisecond. [`Self::set`], [`Self::advance`]
/// and [`Self::set_offset_millis`] move only the offset, so the clock never
/// sleeps. Offsets saturate rather than overflow, and every reported instant
/// is clamped to [`PORTABLE_MIN_MILLIS`]..=[`PORTABLE_MAX_MILLIS`].
///
/// Clones share state, so a product and its admin API observe one timeline.
#[derive(Clone)]
pub struct TestClock {
    inner: Arc<Inner>,
}

struct Inner {
    source: Arc<dyn Clock>,
    initial: Initial,
    state: Mutex<State>,
}

#[derive(Clone, Copy)]
enum Initial {
    System,
    Running(i64),
    Frozen(i64),
}

#[derive(Clone, Copy)]
struct State {
    /// The fixed base in Unix milliseconds while frozen; `None` while running.
    frozen_base: Option<i64>,
    offset: i64,
}

/// What a [`TestClock`] shows at one moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClockState {
    /// The clock's time in Unix milliseconds.
    pub unix_ms: i64,
    /// Whether the clock stands still.
    pub frozen: bool,
    /// The signed difference from the clock's own base.
    pub offset_ms: i64,
}

impl ClockState {
    /// The state as the clock routes answer it: `unix_ms`, `time` in RFC 3339,
    /// `frozen` and `offset_ms`.
    pub fn to_json(&self) -> String {
        format!(
            r#"{{"unix_ms":{},"time":"{}","frozen":{},"offset_ms":{}}}"#,
            self.unix_ms,
            rfc3339_millis(self.unix_ms),
            self.frozen,
            self.offset_ms
        )
    }
}

impl TestClock {
    /// A running clock that follows system time with a zero offset.
    pub fn new_system() -> Self {
        Self::with_source(system_source(), Initial::System)
    }

    /// A running clock that reads `at` now and then moves with system time.
    pub fn at(at: SystemTime) -> Self {
        Self::with_source(system_source(), Initial::Running(to_unix_millis(at)))
    }

    /// A frozen clock at `at`, truncated to the millisecond, that moves only
    /// when changed explicitly or resumed.
    pub fn frozen(at: SystemTime) -> Self {
        Self::with_source(system_source(), Initial::Frozen(to_unix_millis(at)))
    }

    /// A running clock whose base is `control`'s time instead of system time,
    /// so a test drives "real" time with [`tick::ClockControl::advance`] and
    /// the offset operations still apply on top. `reset` returns to a zero
    /// offset over `control`'s time.
    #[cfg(any(test, feature = "test-util"))]
    pub fn controlled(control: &tick::ClockControl) -> Self {
        Self::with_source(Arc::new(control.to_simple_clock()), Initial::System)
    }

    fn with_source(source: Arc<dyn Clock>, initial: Initial) -> Self {
        let state = initial_state(source.as_ref(), initial);
        Self {
            inner: Arc::new(Inner {
                source,
                initial,
                state: Mutex::new(state),
            }),
        }
    }

    /// Moves the clock to `to`, keeping it running or frozen.
    pub fn set(&self, to: SystemTime) {
        let target = to_unix_millis(to);
        let mut state = self.lock();
        let base = self.base_millis(&state);
        state.offset = target.saturating_sub(base);
    }

    /// Moves the clock forward by whole milliseconds of `by`, saturating.
    pub fn advance(&self, by: Duration) {
        let millis = i64::try_from(by.as_millis()).unwrap_or(i64::MAX);
        let mut state = self.lock();
        state.offset = state.offset.saturating_add(millis);
    }

    /// Stops the clock at the current millisecond. Has no effect if frozen.
    pub fn freeze(&self) {
        let mut state = self.lock();
        if state.frozen_base.is_none() {
            state.frozen_base = Some(self.inner.source.now_millis());
        }
    }

    /// Restarts a frozen clock from the instant it shows. Has no effect if
    /// running.
    pub fn resume(&self) {
        let mut state = self.lock();
        if let Some(base) = state.frozen_base.take() {
            let shown = base.saturating_add(state.offset);
            state.offset = shown.saturating_sub(self.inner.source.now_millis());
        }
    }

    /// Restores the state the clock was constructed with: running at system
    /// time, running from the [`Self::at`] instant, or frozen at the
    /// [`Self::frozen`] instant.
    pub fn reset(&self) {
        let fresh = initial_state(self.inner.source.as_ref(), self.inner.initial);
        *self.lock() = fresh;
    }

    /// The signed millisecond offset from the current base.
    pub fn offset_millis(&self) -> i64 {
        self.lock().offset
    }

    /// Replaces the offset, for example to restore a saved
    /// [`Self::offset_millis`] value.
    pub fn set_offset_millis(&self, millis: i64) {
        self.lock().offset = millis;
    }

    /// Whether the clock is frozen.
    pub fn is_frozen(&self) -> bool {
        self.lock().frozen_base.is_some()
    }

    /// The time, offset and whether the clock is frozen, read together so that a
    /// change in between can't mix them.
    pub fn state(&self) -> ClockState {
        let state = *self.lock();
        ClockState {
            unix_ms: to_unix_millis(self.time_at(state)),
            frozen: state.frozen_base.is_some(),
            offset_ms: state.offset,
        }
    }

    /// The current instant; see [`Clock::now`].
    pub fn now(&self) -> SystemTime {
        self.time_at(*self.lock())
    }

    fn time_at(&self, state: State) -> SystemTime {
        match state.frozen_base {
            Some(base) => portable_from_millis(base.saturating_add(state.offset)),
            None => shift(self.inner.source.now(), state.offset),
        }
    }

    /// The current instant in Unix milliseconds; see [`Clock::now_millis`].
    pub fn now_millis(&self) -> i64 {
        to_unix_millis(self.now())
    }

    fn base_millis(&self, state: &State) -> i64 {
        state
            .frozen_base
            .unwrap_or_else(|| self.inner.source.now_millis())
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // State is plain data updated in single assignments, so a panic in
        // another holder cannot leave it torn.
        self.inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

impl Default for TestClock {
    fn default() -> Self {
        Self::new_system()
    }
}

impl Clock for TestClock {
    fn now(&self) -> SystemTime {
        TestClock::now(self)
    }
}

impl fmt::Debug for TestClock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = *self.lock();
        f.debug_struct("TestClock")
            .field("frozen_base_millis", &state.frozen_base)
            .field("offset_millis", &state.offset)
            .finish_non_exhaustive()
    }
}

fn initial_state(source: &dyn Clock, initial: Initial) -> State {
    match initial {
        Initial::System => State {
            frozen_base: None,
            offset: 0,
        },
        Initial::Running(at) => State {
            frozen_base: None,
            offset: at.saturating_sub(source.now_millis()),
        },
        Initial::Frozen(at) => State {
            frozen_base: Some(at),
            offset: 0,
        },
    }
}

/// Applies `offset` to a running base, keeping its sub-millisecond part when
/// the result is within the portable range.
fn shift(base: SystemTime, offset: i64) -> SystemTime {
    let target = to_unix_millis(base).saturating_add(offset);
    if (PORTABLE_MIN_MILLIS..=PORTABLE_MAX_MILLIS).contains(&target) {
        let amount = Duration::from_millis(offset.unsigned_abs());
        let shifted = if offset >= 0 {
            base.checked_add(amount)
        } else {
            base.checked_sub(amount)
        };
        if let Some(shifted) = shifted {
            return shifted;
        }
    }
    portable_from_millis(target)
}

#[cfg(test)]
#[path = "test_clock_tests.rs"]
mod tests;
