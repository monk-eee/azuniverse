use super::*;
use hyper::header::HeaderValue;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn check(
    access: &AdminAccess,
    uri: &str,
    headers: &[(&str, &str)],
) -> Result<Result<(), AdminRefusal>, Box<dyn std::error::Error>> {
    let mut map = HeaderMap::new();
    for (name, value) in headers {
        let name = if *name == "Host" { HOST } else { ORIGIN };
        map.append(name, HeaderValue::from_str(value)?);
    }
    Ok(access.check(&uri.parse()?, &map))
}

#[test]
fn loopback_names_are_accepted_on_any_port_with_the_same_origin() -> TestResult {
    let access = AdminAccess::new();
    for host in [
        "localhost:10051",
        "LOCALHOST:34805",
        "127.0.0.1:10051",
        "127.0.0.2:1",
        "[::1]:10051",
        "localhost",
    ] {
        assert_eq!(
            check(&access, "/status", &[("Host", host)])?,
            Ok(()),
            "{host}"
        );
        let origin = format!("http://{host}");
        let headers = [("Host", host), ("Origin", origin.as_str())];
        assert_eq!(check(&access, "/status", &headers)?, Ok(()), "{host}");
    }
    let default_port = [("Host", "localhost:80"), ("Origin", "http://localhost")];
    assert_eq!(check(&access, "/status", &default_port)?, Ok(()));
    Ok(())
}

#[test]
fn missing_repeated_malformed_and_lookalike_hosts_are_refused() -> TestResult {
    let access = AdminAccess::new();
    let own = ("Host", "127.0.0.1:10051");
    let cases = [
        vec![],
        vec![own, own],
        vec![own, ("Host", "other.example:10051")],
        vec![("Host", "")],
        vec![("Host", "other.example:10051")],
        vec![("Host", "0.0.0.0:10051")],
        vec![("Host", "10.0.0.1:10051")],
        vec![("Host", "127.0.0.1.example.test:10051")],
        vec![("Host", "localhost.example.test:10051")],
        vec![("Host", "localhost.:10051")],
        vec![("Host", "user@127.0.0.1:10051")],
        vec![("Host", "user:1@127.0.0.1:10051")],
        vec![("Host", "127.0.0.1:")],
        vec![("Host", "127.0.0.1:0")],
        vec![("Host", "127.0.0.1:+1")],
        vec![("Host", "127.0.0.1:65536")],
        vec![("Host", "127.0.0.1:bad")],
        vec![("Host", "::1")],
        vec![("Host", "[::1")],
        vec![("Host", "[::1]10051")],
        vec![("Host", "[127.0.0.1]:10051:1")],
    ];
    for headers in &cases {
        assert_eq!(
            check(&access, "/status", headers)?,
            Err(AdminRefusal::Host),
            "{headers:?}"
        );
    }
    Ok(())
}

#[test]
fn an_origin_must_be_the_same_http_address() -> TestResult {
    let access = AdminAccess::new();
    let own = ("Host", "127.0.0.1:10051");
    let cases = [
        vec![own, ("Origin", "null")],
        vec![own, ("Origin", "")],
        vec![own, ("Origin", "https://other.example")],
        vec![own, ("Origin", "http://other.example:10051")],
        vec![own, ("Origin", "https://127.0.0.1:10051")],
        vec![own, ("Origin", "http://127.0.0.1:10050")],
        vec![own, ("Origin", "http://127.0.0.1")],
        vec![own, ("Origin", "http://localhost:10051")],
        vec![own, ("Origin", "http://127.0.0.1:10051/")],
        vec![
            own,
            ("Origin", "http://127.0.0.1:10051"),
            ("Origin", "http://127.0.0.1:10051"),
        ],
    ];
    for path in ["/status", "/readyz"] {
        for headers in &cases {
            assert_eq!(
                check(&access, path, headers)?,
                Err(AdminRefusal::Origin),
                "{path} {headers:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn only_exact_health_paths_skip_the_host_rule() -> TestResult {
    let access = AdminAccess::new().require_port(10051);
    for path in ["/healthz", "/readyz"] {
        assert_eq!(check(&access, path, &[("Host", "demo:1")])?, Ok(()));
        assert_eq!(check(&access, path, &[])?, Ok(()));
    }
    for path in ["/readyz/", "/readyz/x", "//readyz", "/status?/readyz"] {
        assert_eq!(
            check(&access, path, &[("Host", "demo:10051")])?,
            Err(AdminRefusal::Host),
            "{path}"
        );
    }
    Ok(())
}

#[test]
fn the_uri_authority_counts_and_must_agree_with_host() -> TestResult {
    let access = AdminAccess::new();
    let own = ("Host", "127.0.0.1:10051");
    let local = "http://127.0.0.1:10051/status";
    let foreign = "http://other.example:10051/status";
    assert_eq!(check(&access, local, &[])?, Ok(()));
    assert_eq!(check(&access, local, &[own])?, Ok(()));
    assert_eq!(check(&access, foreign, &[])?, Err(AdminRefusal::Host));
    assert_eq!(check(&access, foreign, &[own])?, Err(AdminRefusal::Host));
    let other = [("Host", "other.example:10051")];
    assert_eq!(check(&access, local, &other)?, Err(AdminRefusal::Host));
    Ok(())
}

#[test]
fn a_required_port_and_extra_names_combine() -> TestResult {
    let access = AdminAccess::new()
        .allow_hosts(["host.docker.internal".parse()?])
        .require_port(10010);
    for (host, accepted) in [
        ("127.0.0.1:10010", true),
        ("HOST.docker.internal:10010", true),
        ("127.0.0.1:10011", false),
        ("127.0.0.1", false),
        ("sub.host.docker.internal:10010", false),
    ] {
        let result = check(&access, "/status", &[("Host", host)])?;
        assert_eq!(result.is_ok(), accepted, "{host}");
    }
    Ok(())
}

#[test]
fn names_come_from_the_flag_and_the_environment() -> TestResult {
    let args = AdminAccessArgs {
        allow_admin_host: vec!["azguard".parse()?],
    };
    let access = args.clone().resolve(Some(" my_service, box.local ,"))?;
    for host in ["azguard:1", "my_service:1", "box.local:1"] {
        assert_eq!(
            check(&access, "/status", &[("Host", host)])?,
            Ok(()),
            "{host}"
        );
    }
    assert_eq!(args.resolve(Some("https://azguard")), Err(InvalidHost));
    assert_eq!(
        "0:0:0:0:0:0:0:1".parse::<AllowedHost>(),
        "::1".parse::<AllowedHost>()
    );
    for bad in [
        "[::1]", "", "*", "*.local", "a:1", "a/b", "-a", "a-", "a..b", "a b",
    ] {
        assert_eq!(bad.parse::<AllowedHost>(), Err(InvalidHost), "{bad}");
    }
    Ok(())
}

#[test]
fn private_names_are_answered_only_when_not_on_loopback() -> TestResult {
    let loopback = AdminAccess::new().for_listener("127.0.0.1:10051".parse()?);
    let container = AdminAccess::new().for_listener("0.0.0.0:10051".parse()?);
    for host in [
        "azguard:10051",
        "my_guard-1:34805",
        "10.0.0.7:10051",
        "[fd00::7]:10051",
        "0.0.0.0:10051",
        "identity.fstop.internal:10051",
        "azguard.default.svc.cluster.LOCAL",
        "azguard.test:10051",
    ] {
        let headers = [("Host", host)];
        assert_eq!(check(&container, "/status", &headers)?, Ok(()), "{host}");
        assert_eq!(
            check(&loopback, "/status", &headers)?,
            Err(AdminRefusal::Host),
            "{host}"
        );
    }
    for host in [
        "other.example:10051",
        "azguard.example",
        "internal.example",
        "test.example",
        "127.1",
        "azguard.",
        "user@azguard",
        "[azguard]",
        "*",
    ] {
        assert_eq!(
            check(&container, "/status", &[("Host", host)])?,
            Err(AdminRefusal::Host),
            "{host}"
        );
    }
    for (address, answers) in [
        ("127.0.0.2:10051", false),
        ("[::1]:10051", false),
        ("[::ffff:127.0.0.1]:10051", false),
        ("[::]:10051", true),
        ("[::ffff:10.0.0.7]:10051", true),
        ("10.0.0.7:10051", true),
    ] {
        let access = AdminAccess::new().for_listener(address.parse()?);
        let result = check(&access, "/status", &[("Host", "azguard:10051")])?;
        assert_eq!(result.is_ok(), answers, "{address}");
    }
    let page = [("Host", "azguard:10051"), ("Origin", "http://azguard:3000")];
    assert_eq!(
        check(&container, "/status", &page)?,
        Err(AdminRefusal::Origin)
    );
    Ok(())
}
