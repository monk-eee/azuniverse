use std::error::Error;
use std::time::{Duration, UNIX_EPOCH};

use hyper::header::{HOST, ORIGIN};

use super::*;

type TestResult = Result<(), Box<dyn Error>>;

const CHANGES: [&str; 4] = [
    "/clock/set?at=2030-01-01T00:00:00Z",
    "/clock/advance?by=PT1H",
    "/clock/freeze",
    "/clock/resume",
];

fn clock() -> TestClock {
    TestClock::frozen(UNIX_EPOCH + Duration::from_secs(1_000))
}

fn routes(setting: TestClockSetting, clock: &TestClock) -> Result<TestClockRoutes, Box<dyn Error>> {
    let access = AdminAccess::new().allow_hosts(["admin.example.com".parse()?]);
    Ok(TestClockRoutes::new(setting, Some(clock.clone()), access))
}

fn send(
    routes: &TestClockRoutes,
    method: &str,
    target: &str,
    headers: &[(hyper::header::HeaderName, &str)],
) -> Result<Option<Response<String>>, Box<dyn Error>> {
    let mut map = HeaderMap::new();
    for (name, value) in headers {
        map.append(name, value.parse()?);
    }
    Ok(routes.answer(&method.parse()?, &target.parse()?, &map))
}

#[test]
fn other_websites_are_refused_before_anything_else() -> TestResult {
    let clock = clock();
    let before = clock.state();
    for setting in [TestClockSetting::Running, TestClockSetting::Off] {
        let routes = routes(setting, &clock)?;
        for target in CHANGES.into_iter().chain(["/clock"]) {
            for headers in [
                vec![(HOST, "evil.example")],
                vec![(HOST, "127.0.0.1:1"), (ORIGIN, "http://evil.example")],
                vec![],
            ] {
                let reply = send(&routes, "POST", target, &headers)?.ok_or("no reply")?;
                assert_eq!(reply.status(), 403, "{target} {headers:?}");
                assert!(reply.body().contains("forbidden"));
            }
        }
    }
    assert_eq!(clock.state(), before);
    Ok(())
}

#[test]
fn a_clock_the_user_did_not_ask_for_is_not_there() -> TestResult {
    let clock = clock();
    let before = clock.state();
    let own = [(HOST, "127.0.0.1:1")];
    let off = routes(TestClockSetting::Off, &clock)?;
    let none = TestClockRoutes::new(TestClockSetting::Running, None, AdminAccess::new());
    for routes in [&off, &none] {
        for target in CHANGES.into_iter().chain(["/clock"]) {
            for method in ["GET", "POST"] {
                let reply = send(routes, method, target, &own)?.ok_or("no reply")?;
                assert_eq!(reply.status(), 404, "{method} {target}");
            }
        }
    }
    assert_eq!(clock.state(), before);
    Ok(())
}

#[test]
fn an_accepted_request_reaches_the_clock() -> TestResult {
    let clock = clock();
    let routes = routes(TestClockSetting::Running, &clock)?;
    // An image tag sends no `Origin`, so only the method keeps it out.
    for target in CHANGES {
        let reply = send(&routes, "GET", target, &[(HOST, "127.0.0.1:1")])?.ok_or("no reply")?;
        assert_eq!(
            (reply.status().as_u16(), &reply.headers()[ALLOW]),
            (405, &"POST".parse()?)
        );
    }
    assert_eq!(clock.now_millis(), 1_000_000);

    let origin = [
        (HOST, "admin.example.com:1"),
        (ORIGIN, "http://admin.example.com:1"),
    ];
    let reply = send(&routes, "POST", "/clock/advance?by=PT1S", &origin)?.ok_or("no reply")?;
    assert_eq!(reply.status(), 200);
    assert_eq!(reply.headers()[CONTENT_TYPE], "application/json");
    let body: serde_json::Value = serde_json::from_str(reply.body())?;
    assert_eq!(
        body,
        serde_json::json!({
            "unix_ms": 1_001_000, "time": "1970-01-01T00:16:41.000Z",
            "frozen": true, "offset_ms": 1_000,
        })
    );
    assert!(send(&routes, "GET", "/status", &[(HOST, "evil.example")])?.is_none());
    Ok(())
}
