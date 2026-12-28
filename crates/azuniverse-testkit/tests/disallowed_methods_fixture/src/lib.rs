//! Uses each method and type the root `clippy.toml` disallows exactly once. The
//! `disallowed_methods` test in `azuniverse-testkit` lints this crate and
//! expects one warning per configured API and per `// lint` site.
#![allow(deprecated, unused_must_use, clippy::let_underscore_untyped)]

use std::time::{Instant, SystemTime, UNIX_EPOCH};

pub fn time(started: Instant, tokio_started: tokio::time::Instant) {
    let _ = SystemTime::now(); // lint
    let _ = Instant::now(); // lint
    let _ = UNIX_EPOCH.elapsed(); // lint
    let _ = started.elapsed(); // lint
    let _ = tokio::time::Instant::now(); // lint
    let _ = tokio_started.elapsed(); // lint
    let _ = time::Instant::now(); // lint
    let _ = time::OffsetDateTime::now_utc(); // lint
    let _ = time::OffsetDateTime::now_local(); // lint
    let _ = time::UtcDateTime::now(); // lint
    let _ = time::UtcOffset::current_local_offset(); // lint
    let _ = time::UtcOffset::local_offset_at(time::OffsetDateTime::UNIX_EPOCH); // lint
    let _ = chrono::Utc::now(); // lint
    let _ = chrono::Local::now(); // lint
    let _ = chrono::Utc::today(); // lint
    let _ = chrono::Local::today(); // lint
    let _ = tick::SimpleClock::new_system(); // lint
    let _ = tick::Clock::new_tokio(); // lint
    let _ = tick::runtime::InactiveClock::new_isolated(); // lint
    let _ = tick::runtime::InactiveClock::new_shared(); // lint
}

pub fn randomness() {
    use rand::SeedableRng as _;

    let mut bytes = [0u8; 4];
    let mut uninit = [std::mem::MaybeUninit::<u8>::uninit(); 4];
    let _ = rand::rng(); // lint
    let _ = rand::thread_rng(); // lint
    let _: u8 = rand::random(); // lint
    let _ = rand::random_iter::<u8>(); // lint
    let _: u8 = rand::random_range(0..4); // lint
    let _ = rand::random_bool(0.5); // lint
    let _ = rand::random_ratio(1, 2); // lint
    rand::fill(&mut bytes); // lint
    let _ = rand::rngs::StdRng::from_os_rng(); // lint
    let _ = rand::rngs::StdRng::try_from_os_rng(); // lint
    let _ = getrandom::fill(&mut bytes); // lint
    let _ = getrandom::fill_uninit(&mut uninit); // lint
    let _ = getrandom::u32(); // lint
    let _ = getrandom::u64(); // lint
    let _ = getrandom02::getrandom(&mut bytes); // lint
    let _ = ring::rand::SystemRandom::new(); // lint
}

pub type RandCoreOsSource = rand_core::OsRng; // lint
pub type GetrandomOsSource = getrandom04::SysRng; // lint

pub fn identifiers() {
    let _ = uuid::Uuid::new_v4(); // lint
    let _ = uuid::Uuid::now_v1(&[0; 6]); // lint
    let _ = uuid::Uuid::now_v6(&[0; 6]); // lint
    let _ = uuid::Uuid::now_v7(); // lint
    let _ = uuid::Timestamp::now(uuid::NoContext); // lint
}

pub fn configuration() {
    let _ = std::env::var("X"); // lint
    let _ = std::env::var_os("X"); // lint
    let _ = std::env::vars(); // lint
    let _ = std::env::vars_os(); // lint
    let _ = std::env::args(); // lint
    let _ = std::env::args_os(); // lint
    let _ = std::env::temp_dir(); // lint
    let _ = std::env::home_dir(); // lint
    let _ = std::env::current_dir(); // lint
}
