use super::*;
use crate::{OutOfRangeError, from_unix_millis};
use std::thread;
use std::time::UNIX_EPOCH;

type TestResult = Result<(), OutOfRangeError>;

const START: i64 = 1_700_000_000_000;

/// Wall time driven by a `tick::ClockControl`, plus a clock reading it.
fn driven(initial: Initial) -> Result<(tick::ClockControl, TestClock), OutOfRangeError> {
    let wall = tick::ClockControl::new_at(from_unix_millis(START)?);
    let clock = TestClock::with_source(Arc::new(wall.to_simple_clock()), initial);
    Ok((wall, clock))
}

#[test]
fn controlled_clock_follows_its_tick_control_plus_the_offset() -> TestResult {
    let control = tick::ClockControl::new_at(from_unix_millis(START)?);
    let clock = TestClock::controlled(&control);
    assert_eq!(clock.now_millis(), START);
    control.advance(Duration::from_millis(1));
    assert_eq!(clock.now_millis(), START + 1);
    clock.advance(Duration::from_millis(10));
    assert_eq!(clock.now_millis(), START + 11);
    clock.freeze();
    control.advance(Duration::from_secs(60));
    assert_eq!(clock.now_millis(), START + 11, "frozen ignores the control");
    clock.reset();
    assert_eq!(
        clock.now_millis(),
        START + 60_001,
        "reset follows the control again"
    );
    Ok(())
}

#[test]
#[expect(
    clippy::disallowed_methods,
    reason = "checks SystemClock against the host clock it wraps"
)]
fn system_clock_reads_tick_system_time() {
    let before = to_unix_millis(SystemTime::now());
    let read = crate::SystemClock.now_millis();
    let after = to_unix_millis(SystemTime::now());
    assert!((before..=after).contains(&read));
}

#[test]
fn clock_is_shareable_across_threads() {
    fn assert_traits<T: Clone + Send + Sync + 'static>() {}
    assert_traits::<TestClock>();
    let _: Arc<dyn Clock> = Arc::new(TestClock::default());
}

#[test]
fn system_clock_advances_by_at_least_the_requested_amount() {
    let clock = TestClock::new_system();
    let before = clock.now_millis();
    clock.advance(Duration::from_secs(60));
    assert!(clock.now_millis() >= before + 60_000);
    assert!(!clock.is_frozen());
}

#[test]
fn frozen_clock_moves_only_on_advance_and_reset() -> TestResult {
    let clock = TestClock::frozen(from_unix_millis(START)?);
    assert!(clock.is_frozen());
    assert_eq!(clock.now_millis(), START);
    clock.advance(Duration::from_millis(499));
    assert_eq!(clock.now_millis(), START + 499);
    clock.advance(Duration::from_millis(1));
    assert_eq!(clock.now_millis(), START + 500);
    clock.reset();
    assert_eq!(clock.now_millis(), START);
    Ok(())
}

#[test]
fn expiry_boundaries_are_exact_to_the_millisecond() -> TestResult {
    let expires_at = START + 1_000;
    let clock = TestClock::frozen(from_unix_millis(START)?);
    let expired = |clock: &TestClock| clock.now_millis() >= expires_at;
    clock.advance(Duration::from_millis(999));
    assert!(!expired(&clock), "-1ms");
    clock.advance(Duration::from_millis(1));
    assert!(expired(&clock), "0ms");
    clock.advance(Duration::from_millis(1));
    assert!(expired(&clock), "+1ms");
    assert_eq!(clock.now_millis() - expires_at, 1);
    Ok(())
}

#[test]
fn signed_offsets_are_shared_restorable_and_resettable_across_the_epoch() -> TestResult {
    let clock = TestClock::frozen(UNIX_EPOCH + Duration::from_millis(123));
    let clone = clock.clone();
    clone.set_offset_millis(-500);
    assert_eq!(clock.now_millis(), -377);
    clock.advance(Duration::from_millis(377));
    let saved = clone.offset_millis();
    assert_eq!(saved, -123);
    assert_eq!(clone.now(), UNIX_EPOCH);
    clock.reset();
    assert_eq!(clone.now_millis(), 123);
    clone.set_offset_millis(saved);
    assert_eq!(clock.now(), UNIX_EPOCH);
    Ok(())
}

#[test]
fn frozen_clock_truncates_submillisecond_bases_on_either_side_of_the_epoch() -> TestResult {
    let fraction = Duration::from_nanos(1_234_567);
    for (start, millis) in [(UNIX_EPOCH + fraction, 1), (UNIX_EPOCH - fraction, -1)] {
        let clock = TestClock::frozen(start);
        assert_eq!(clock.now(), from_unix_millis(millis)?);
        clock.advance(Duration::from_millis(1));
        assert_eq!(clock.now(), from_unix_millis(millis + 1)?);
        clock.reset();
        assert_eq!(clock.now(), from_unix_millis(millis)?);
    }
    Ok(())
}

#[test]
fn advance_ignores_submillisecond_remainders() -> TestResult {
    let clock = TestClock::frozen(from_unix_millis(START)?);
    clock.advance(Duration::from_micros(999));
    assert_eq!(clock.now_millis(), START);
    clock.advance(Duration::from_micros(1_001));
    assert_eq!(clock.now_millis(), START + 1);
    Ok(())
}

#[test]
fn set_moves_to_an_exact_instant_in_either_mode() -> TestResult {
    let (wall, clock) = driven(Initial::System)?;
    clock.set(from_unix_millis(42)?);
    assert_eq!(clock.now_millis(), 42);
    wall.advance(Duration::from_millis(5));
    assert_eq!(clock.now_millis(), 47, "running clock keeps moving");

    clock.freeze();
    clock.set(from_unix_millis(-1)?);
    wall.advance(Duration::from_millis(5));
    assert_eq!(clock.now_millis(), -1, "frozen clock stays put");
    assert!(clock.is_frozen());
    Ok(())
}

#[test]
fn freeze_and_resume_preserve_the_shown_instant() -> TestResult {
    let (wall, clock) = driven(Initial::System)?;
    clock.advance(Duration::from_millis(10));
    clock.freeze();
    clock.freeze();
    wall.advance(Duration::from_secs(3_600));
    assert_eq!(clock.now_millis(), START + 10);

    clock.resume();
    assert!(!clock.is_frozen());
    assert_eq!(clock.now_millis(), START + 10);
    clock.resume();
    wall.advance(Duration::from_millis(1));
    assert_eq!(clock.now_millis(), START + 11);
    Ok(())
}

#[test]
fn reset_restores_each_constructor_state() -> TestResult {
    let (_, system) = driven(Initial::System)?;
    system.freeze();
    system.advance(Duration::from_secs(1));
    system.reset();
    assert!(!system.is_frozen());
    assert_eq!(system.now_millis(), START);
    assert_eq!(system.offset_millis(), 0);

    let (wall_two, running) = driven(Initial::Running(-1))?;
    assert_eq!(running.now_millis(), -1);
    wall_two.advance(Duration::from_millis(2));
    assert_eq!(running.now_millis(), 1);
    running.reset();
    assert_eq!(
        running.now_millis(),
        -1,
        "reset restarts from the at() instant"
    );

    let (wall_three, frozen) = driven(Initial::Frozen(7))?;
    frozen.resume();
    wall_three.advance(Duration::from_millis(3));
    assert_eq!(frozen.now_millis(), 10);
    frozen.reset();
    assert!(frozen.is_frozen());
    assert_eq!(frozen.now_millis(), 7);
    Ok(())
}

#[test]
fn at_clock_runs_from_the_requested_instant() -> TestResult {
    let start = from_unix_millis(START)?;
    let clock = TestClock::at(start);
    assert!(!clock.is_frozen());
    // START is years before wall time, so the upper bound rejects a clock that
    // ignores `at` while leaving a minute for slow test hosts.
    let shown = clock.now_millis();
    assert!((START..START + 60_000).contains(&shown), "{shown}");
    clock.freeze();
    let shown = clock.now_millis();
    assert_eq!(clock.now_millis(), shown);
    Ok(())
}

#[test]
fn offsets_saturate_and_instants_clamp_in_both_modes() -> TestResult {
    for initial in [Initial::System, Initial::Frozen(START)] {
        let (_, clock) = driven(initial)?;
        clock.advance(Duration::MAX);
        clock.advance(Duration::MAX);
        assert_eq!(clock.offset_millis(), i64::MAX);
        assert_eq!(clock.now_millis(), PORTABLE_MAX_MILLIS);

        clock.set_offset_millis(i64::MIN);
        assert_eq!(clock.now_millis(), PORTABLE_MIN_MILLIS);

        clock.set(from_unix_millis(PORTABLE_MAX_MILLIS)?);
        assert_eq!(clock.now_millis(), PORTABLE_MAX_MILLIS);
        clock.advance(Duration::from_millis(1));
        assert_eq!(clock.now_millis(), PORTABLE_MAX_MILLIS, "+1ms clamps");
        clock.set(from_unix_millis(PORTABLE_MIN_MILLIS)?);
        assert_eq!(clock.now_millis(), PORTABLE_MIN_MILLIS);
        clock.set_offset_millis(clock.offset_millis() - 1);
        assert_eq!(clock.now_millis(), PORTABLE_MIN_MILLIS, "-1ms clamps");
    }
    Ok(())
}

#[test]
fn resume_saturates_instead_of_overflowing() -> TestResult {
    let (_, clock) = driven(Initial::Frozen(START))?;
    clock.set_offset_millis(i64::MAX);
    clock.resume();
    assert_eq!(clock.now_millis(), PORTABLE_MAX_MILLIS);
    Ok(())
}

#[test]
fn concurrent_advances_are_never_lost() -> TestResult {
    let (_, clock) = driven(Initial::System)?;
    let handles: Vec<_> = (0..8)
        .map(|worker| {
            let clock = clock.clone();
            thread::spawn(move || {
                for step in 0..1_000 {
                    clock.advance(Duration::from_millis(1));
                    if worker % 2 == 0 && step % 50 == 0 {
                        clock.freeze();
                        clock.resume();
                    }
                }
            })
        })
        .collect();
    for handle in handles {
        assert!(handle.join().is_ok());
    }
    assert_eq!(clock.now_millis(), START + 8_000);
    Ok(())
}

#[test]
fn debug_output_shows_state_without_the_source() -> TestResult {
    let clock = TestClock::frozen(from_unix_millis(5)?);
    clock.advance(Duration::from_millis(2));
    let debug = format!("{clock:?}");
    assert!(debug.contains("frozen_base_millis: Some(5)"), "{debug}");
    assert!(debug.contains("offset_millis: 2"), "{debug}");
    Ok(())
}
