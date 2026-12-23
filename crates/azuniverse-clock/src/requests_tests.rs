use super::*;
use crate::{PORTABLE_MAX_MILLIS, PORTABLE_MIN_MILLIS, ParseError};

const START: &str = "2026-01-01T00:00:00Z";
const START_MS: i64 = 1_767_225_600_000;

fn frozen() -> Result<TestClock, ParseError> {
    Ok(TestClock::frozen(parse_instant(START)?))
}

/// The status and JSON of a request to `target`, a path with its query.
fn send(method: &str, target: &str, clock: &TestClock) -> Option<(u16, String)> {
    let (path, query) = match target.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (target, None),
    };
    answer_clock_request(method, path, query, Some(clock)).map(|reply| (reply.status, reply.json))
}

fn state(time: &str, unix_ms: i64, frozen: bool, offset_ms: i64) -> Option<(u16, String)> {
    let json = format!(
        r#"{{"unix_ms":{unix_ms},"time":"{time}","frozen":{frozen},"offset_ms":{offset_ms}}}"#
    );
    Some((200, json))
}

#[test]
fn each_request_answers_with_the_new_state() -> Result<(), ParseError> {
    let clock = frozen()?;
    let start = state("2026-01-01T00:00:00.000Z", START_MS, true, 0);
    assert_eq!(send("GET", "/clock", &clock), start);
    assert_eq!(send("HEAD", "/clock", &clock), start);
    assert_eq!(send("POST", "/clock/freeze", &clock), start);
    assert_eq!(
        send("POST", "/clock/advance?by=PT0.001S", &clock),
        state("2026-01-01T00:00:00.001Z", START_MS + 1, true, 1)
    );
    // Back, with an encoded UTC offset, a second name for `at` and an unknown parameter.
    assert_eq!(
        send(
            "POST",
            "/clock/set?x=1&%61t=2026-01-01T09%3a00:00%2B10:00",
            &clock
        ),
        state(
            "2025-12-31T23:00:00.000Z",
            START_MS - 3_600_000,
            true,
            -3_600_000
        )
    );
    let resumed = send("POST", "/clock/resume", &clock);
    assert!(
        resumed.is_some_and(|(status, json)| status == 200 && json.contains(r#""frozen":false"#))
    );
    assert!(!clock.is_frozen());
    // `set` keeps a running clock running.
    send("POST", "/clock/set?at=2030-01-01T00:00:00Z", &clock);
    assert!(!clock.is_frozen());
    Ok(())
}

#[test]
fn the_ends_of_the_range_are_accepted_and_nothing_past_them() -> Result<(), ParseError> {
    let clock = frozen()?;
    send("POST", "/clock/set?at=1601-01-01T00:00:00Z", &clock);
    assert_eq!(clock.now_millis(), PORTABLE_MIN_MILLIS);
    let early = send("POST", "/clock/set?at=1600-12-31T23:59:59.999Z", &clock);
    assert_eq!(early.map(|(status, _)| status), Some(400));
    assert_eq!(clock.now_millis(), PORTABLE_MIN_MILLIS);
    send("POST", "/clock/set?at=9999-12-31T23:59:59.999Z", &clock);
    send("POST", "/clock/advance?by=P1D", &clock);
    assert_eq!(clock.now_millis(), PORTABLE_MAX_MILLIS);
    Ok(())
}

#[test]
fn a_refused_request_changes_nothing() -> Result<(), ParseError> {
    let clock = frozen()?;
    for target in [
        "/clock/set",
        "/clock/set?at",
        "/clock/set?at=",
        "/clock/set?at=tomorrow",
        "/clock/set?to=2030-01-01T00:00:00Z",
        "/clock/set?at=2030-01-01T00:00:00Z&at=2030-01-01T00:00:00Z",
        "/clock/set?at=2030-01-01T00:00:00Z&%61t=2031-01-01T00:00:00Z",
        // An unencoded `+` is a space.
        "/clock/set?at=2030-01-01T00:00:00+10:00",
        "/clock/set?at=%",
        "/clock/set?at=%zz",
        "/clock/set?at=%ff",
        "/clock/advance",
        "/clock/advance?by=-PT1H",
        "/clock/advance?by=P1M",
        "/clock/advance?by=PT1H&by=PT1H",
    ] {
        let (status, json) = send("POST", target, &clock).unwrap_or_default();
        assert_eq!(status, 400, "{target}");
        assert!(json.starts_with(r#"{"error":""#), "{target}: {json}");
    }
    for (method, target) in [
        ("GET", "/clock/set?at=2030-01-01T00:00:00Z"),
        ("GET", "/clock/advance?by=PT1H"),
        ("GET", "/clock/resume"),
        ("GET", "/clock/freeze"),
        ("HEAD", "/clock/resume"),
        ("PUT", "/clock/resume"),
        ("post", "/clock/resume"),
        ("POST", "/clock"),
    ] {
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let reply = answer_clock_request(method, path, Some(query), Some(&clock));
        let expected = if path == "/clock" {
            "GET, HEAD"
        } else {
            "POST"
        };
        assert_eq!(
            reply.map(|reply| (reply.status, reply.allow)),
            Some((405, Some(expected))),
            "{method} {target}"
        );
    }
    assert_eq!((clock.now_millis(), clock.is_frozen()), (START_MS, true));

    // A running clock isn't frozen by a GET either.
    let running = TestClock::new_system();
    send("GET", "/clock/freeze", &running);
    assert!(!running.is_frozen());
    Ok(())
}

#[test]
fn without_a_clock_every_path_is_missing_and_others_are_left_alone() {
    for path in CLOCK_PATHS {
        for method in ["GET", "POST"] {
            let reply = answer_clock_request(method, path, None, None);
            assert_eq!(
                reply.map(|reply| reply.status),
                Some(404),
                "{method} {path}"
            );
        }
    }
    let clock = TestClock::new_system();
    for path in ["/", "/status", "/clock/", "/clock/reset", "/clocks"] {
        assert_eq!(send("GET", path, &clock), None, "{path}");
    }
}

#[test]
fn error_text_stays_valid_json() {
    assert_eq!(
        error(400, "a \"b\" \\ \n c").json,
        r#"{"error":"a \"b\" \\   c"}"#
    );
}
