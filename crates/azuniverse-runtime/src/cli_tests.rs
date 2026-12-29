use super::*;
use azuniverse_clock::to_unix_millis;
use clap::{CommandFactory as _, Parser};
use std::error::Error;
use std::net::Ipv6Addr;

type TestResult = Result<(), Box<dyn Error>>;

#[derive(Parser, Debug)]
#[command(name = "product")]
struct Cli {
    #[command(flatten)]
    runtime: RuntimeArgs,
    #[command(subcommand)]
    command: ProductCommand,
}

#[derive(Subcommand, Debug, PartialEq, Eq)]
enum ProductCommand {
    #[command(flatten)]
    Runtime(RuntimeCommand),
    /// A product-only command.
    Extra,
}

fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
    Cli::try_parse_from(std::iter::once("product").chain(args.iter().copied()))
}

fn defaults() -> RuntimeDefaults {
    RuntimeDefaults {
        product: "demo",
        admin_port: 10005,
        location: PathBuf::from("data"),
    }
}

#[test]
fn command_definition_is_consistent() {
    Cli::command().debug_assert();
}

#[test]
fn defaults_bind_loopback_with_persistent_state() -> TestResult {
    let config = parse(&["serve"])?.runtime.resolve(&defaults())?;
    assert_eq!(config.bind, IpAddr::V4(Ipv4Addr::LOCALHOST));
    assert_eq!(config.admin_addr, "127.0.0.1:10005".parse()?);
    assert_eq!(config.location, Some(PathBuf::from("data")));
    assert_eq!(config.test_clock, TestClockSetting::Off);
    assert!(!config.fault_injection);
    assert!(!config.seismograph_monitor);
    assert_eq!(config.log.format, LogFormat::Json);
    Ok(())
}

#[test]
fn seismograph_monitor_is_off_unless_requested() -> TestResult {
    assert_eq!(parse(&["serve"])?.runtime.seismograph_monitor, None);
    assert!(
        !parse(&["serve"])?
            .runtime
            .resolve(&defaults())?
            .seismograph_monitor
    );
    assert_eq!(
        parse(&["--seismograph-monitor", "serve"])?
            .runtime
            .seismograph_monitor,
        Some(true)
    );
    assert!(
        parse(&["serve", "--seismograph-monitor=true"])?
            .runtime
            .resolve(&defaults())?
            .seismograph_monitor
    );
    assert!(
        !parse(&["serve", "--seismograph-monitor=false"])?
            .runtime
            .resolve(&defaults())?
            .seismograph_monitor
    );
    assert!(parse(&["serve", "--seismograph-monitor=maybe"]).is_err());
    Ok(())
}

#[test]
fn shared_flags_parse_before_or_after_the_subcommand() -> TestResult {
    let cli = parse(&[
        "--bind",
        "::1",
        "serve",
        "--admin-port=0",
        "--location",
        "state",
        "--fault-injection",
        "--fault-seed",
        "42",
        "--seed",
        "seed.toml",
        "--log-format",
        "text",
        "--log-file",
        "out.log",
    ])?;
    assert_eq!(
        cli.command,
        ProductCommand::Runtime(RuntimeCommand::Serve(ServeArgs::default()))
    );
    let config = cli.runtime.resolve(&defaults())?;
    assert_eq!(
        config.admin_addr,
        SocketAddr::new(Ipv6Addr::LOCALHOST.into(), 0)
    );
    assert_eq!(config.location, Some(PathBuf::from("state")));
    assert!(config.fault_injection);
    assert_eq!(config.fault_seed, Some(42));
    assert_eq!(config.seed, Some(PathBuf::from("seed.toml")));
    assert_eq!(config.log.format, LogFormat::Text);
    assert_eq!(config.log.file, Some(PathBuf::from("out.log")));
    Ok(())
}

#[test]
fn optional_booleans_accept_bare_and_explicit_values() -> TestResult {
    assert_eq!(
        parse(&["--in-memory", "doctor"])?.runtime.in_memory,
        Some(true)
    );
    assert_eq!(
        parse(&["--in-memory=false", "doctor"])?.runtime.in_memory,
        Some(false)
    );
    assert_eq!(parse(&["doctor"])?.runtime.in_memory, None);
    assert!(
        parse(&["--in-memory", "false", "doctor"]).is_err(),
        "values need '='"
    );
    let config = parse(&["--in-memory", "--location", "ignored", "doctor"])?
        .runtime
        .resolve(&defaults())?;
    assert_eq!(config.location, None);
    Ok(())
}

#[test]
fn test_clock_is_off_running_or_frozen_at_an_instant() -> TestResult {
    let setting = |args: &[&str]| -> Result<Option<TestClockSetting>, clap::Error> {
        Ok(parse(args)?.runtime.test_clock)
    };
    assert_eq!(setting(&["doctor"])?, None);
    assert_eq!(
        setting(&["--test-clock", "doctor"])?,
        Some(TestClockSetting::Running)
    );
    assert_eq!(
        setting(&["--test-clock=false", "doctor"])?,
        Some(TestClockSetting::Off)
    );
    let frozen = setting(&["--test-clock=2026-01-01T00:00:00.5Z", "doctor"])?;
    let Some(TestClockSetting::FrozenAt(at)) = frozen else {
        return Err(format!("unexpected {frozen:?}").into());
    };
    assert_eq!(to_unix_millis(at), 1_767_225_600_500);

    let clock = TestClockSetting::FrozenAt(at)
        .to_clock()
        .ok_or("no clock")?;
    assert!(clock.is_frozen());
    assert_eq!(clock.now(), at);
    assert!(
        TestClockSetting::Running
            .to_clock()
            .is_some_and(|clock| !clock.is_frozen())
    );
    assert!(TestClockSetting::Off.to_clock().is_none());
    Ok(())
}

#[test]
fn invalid_test_clock_instants_are_usage_errors() {
    for value in [
        "--test-clock=yes",
        "--test-clock=2026-01-01",
        "--test-clock=2026-02-30T00:00:00Z",
    ] {
        let error = parse(&[value, "doctor"]).err();
        assert_eq!(
            error.map(|error| error.kind()),
            Some(clap::error::ErrorKind::ValueValidation),
            "{value}"
        );
    }
}

#[test]
fn loopback_only_features_refuse_explicit_non_loopback_binds() -> TestResult {
    for (args, flag) in [
        (
            &["--bind", "0.0.0.0", "--test-clock", "serve"][..],
            "--test-clock",
        ),
        (
            &["--bind", "192.0.2.1", "--fault-injection", "serve"][..],
            "--fault-injection",
        ),
        (
            &["--bind", "::", "--test-clock", "--fault-injection", "serve"][..],
            "--test-clock",
        ),
    ] {
        let error = parse(args)?.runtime.resolve(&defaults()).err();
        assert_eq!(
            error,
            Some(ConfigError::RequiresLoopback { flag }),
            "{args:?}"
        );
    }
    let error = ConfigError::RequiresLoopback {
        flag: "--test-clock",
    };
    assert_eq!(error.to_string(), "--test-clock requires loopback binding");

    let open = parse(&["--bind", "0.0.0.0", "serve"])?
        .runtime
        .resolve(&defaults())?;
    assert_eq!(open.bind, IpAddr::V4(Ipv4Addr::UNSPECIFIED));
    Ok(())
}

#[test]
fn bind_safety_checks_every_listener() -> TestResult {
    let loopback: IpAddr = "127.0.0.1".parse()?;
    let public: IpAddr = "0.0.0.0".parse()?;
    assert_eq!(
        validate_bind_safety(&[loopback, loopback], true, true),
        Ok(())
    );
    assert_eq!(
        validate_bind_safety(&[loopback, public], false, false),
        Ok(())
    );
    assert_eq!(
        validate_bind_safety(&[loopback, public], false, true),
        Err(ConfigError::RequiresLoopback {
            flag: "--fault-injection"
        })
    );
    Ok(())
}

#[test]
fn operational_subcommands_parse() -> TestResult {
    let command =
        |args: &[&str]| -> Result<ProductCommand, clap::Error> { Ok(parse(args)?.command) };
    assert_eq!(
        command(&["serve", "--shutdown-on-stdin-eof"])?,
        ProductCommand::Runtime(RuntimeCommand::Serve(ServeArgs {
            shutdown_on_stdin_eof: true
        }))
    );
    assert_eq!(
        command(&["status", "--admin-url", "http://127.0.0.1:1", "--json"])?,
        ProductCommand::Runtime(RuntimeCommand::Status(StatusArgs {
            admin_url: Some("http://127.0.0.1:1".into()),
            json: true,
            ready: false,
        }))
    );
    assert!(command(&["status", "--json", "--ready"]).is_err());
    assert_eq!(
        command(&["doctor"])?,
        ProductCommand::Runtime(RuntimeCommand::Doctor)
    );
    assert_eq!(
        command(&["reset", "--yes"])?,
        ProductCommand::Runtime(RuntimeCommand::Reset { yes: true })
    );
    assert_eq!(
        command(&["conformance", "export"])?,
        ProductCommand::Runtime(RuntimeCommand::Conformance {
            command: ConformanceCommand::Export {
                format: ConformanceFormat::Json
            }
        })
    );
    assert_eq!(
        command(&["conformance", "export", "--format", "markdown"])?,
        ProductCommand::Runtime(RuntimeCommand::Conformance {
            command: ConformanceCommand::Export {
                format: ConformanceFormat::Markdown
            }
        })
    );
    assert_eq!(command(&["extra"])?, ProductCommand::Extra);
    assert!(command(&["unknown"]).is_err());
    Ok(())
}

#[test]
fn products_can_supply_their_own_defaults_and_help() -> TestResult {
    let command = Cli::command().mut_subcommand("status", |status| {
        status.mut_arg("admin_url", |arg| {
            arg.default_value("http://127.0.0.1:10005")
        })
    });
    let matches = command.try_get_matches_from(["product", "status"])?;
    let status = matches.subcommand_matches("status").ok_or("no status")?;
    assert_eq!(
        status.get_one::<String>("admin_url").map(String::as_str),
        Some("http://127.0.0.1:10005")
    );
    Ok(())
}

fn resolve_with(args: &[&str], env: &[(&str, &str)]) -> Result<RuntimeConfig, Box<dyn Error>> {
    Ok(parse(args)?
        .runtime
        .resolve_in(&defaults(), &ProductEnv::from_pairs(env.iter().copied()))?)
}

fn resolve_err(args: &[&str], env: &[(&str, &str)]) -> Result<ConfigError, Box<dyn Error>> {
    let result = parse(args)?
        .runtime
        .resolve_in(&defaults(), &ProductEnv::from_pairs(env.iter().copied()));
    Ok(result.err().ok_or("accepted")?)
}

#[test]
fn the_admin_address_follows_the_table_in_adr_0018() -> TestResult {
    let v4_loopback = "127.0.0.1";
    // (--bind, --admin-bind, expected admin address, moved by default)
    let table = [
        (None, None, v4_loopback, false),
        (None, Some("loopback"), v4_loopback, false),
        (None, Some("same"), v4_loopback, false),
        (Some("127.0.0.1"), None, v4_loopback, false),
        (Some("127.0.0.1"), Some("same"), v4_loopback, false),
        (Some("127.0.0.2"), Some("loopback"), "127.0.0.2", false),
        (Some("::1"), None, "::1", false),
        (Some("::1"), Some("same"), "::1", false),
        (Some("::1"), Some("loopback"), "::1", false),
        (Some("0.0.0.0"), None, v4_loopback, true),
        (Some("0.0.0.0"), Some("loopback"), v4_loopback, false),
        (Some("0.0.0.0"), Some("same"), "0.0.0.0", false),
        (Some("192.0.2.1"), None, v4_loopback, true),
        (Some("192.0.2.1"), Some("same"), "192.0.2.1", false),
        (Some("::"), None, v4_loopback, true),
        (Some("::"), Some("loopback"), v4_loopback, false),
        (Some("::"), Some("same"), "::", false),
        (Some("2001:db8::1"), None, v4_loopback, true),
        (Some("2001:db8::1"), Some("same"), "2001:db8::1", false),
    ];
    for (bind, admin_bind, expected, moved) in table {
        let expected: IpAddr = expected.parse()?;
        let mut flags = vec!["serve"];
        flags.extend(bind.iter().flat_map(|bind| ["--bind", *bind]));
        flags.extend(
            admin_bind
                .iter()
                .flat_map(|choice| ["--admin-bind", *choice]),
        );
        let config = resolve_with(&flags, &[])?;
        assert_eq!(
            config.admin_addr,
            SocketAddr::new(expected, 10005),
            "{flags:?}"
        );
        assert_eq!(config.admin_moved_by_default(), moved, "{flags:?}");

        // The variable gives the same answer as the flag.
        let mut flags = vec!["serve"];
        flags.extend(bind.iter().flat_map(|bind| ["--bind", *bind]));
        let env: Vec<_> = admin_bind
            .iter()
            .map(|choice| ("DEMO_ADMIN_BIND", *choice))
            .collect();
        let config = resolve_with(&flags, &env)?;
        assert_eq!(
            config.admin_addr,
            SocketAddr::new(expected, 10005),
            "{env:?}"
        );
        assert_eq!(config.admin_moved_by_default(), moved, "{env:?}");
    }
    Ok(())
}

#[test]
fn the_admin_bind_flag_wins_over_the_variable() -> TestResult {
    let config = resolve_with(
        &["serve", "--bind", "0.0.0.0", "--admin-bind", "loopback"],
        &[("DEMO_ADMIN_BIND", "same")],
    )?;
    assert_eq!(config.admin_addr.ip(), IpAddr::V4(Ipv4Addr::LOCALHOST));
    assert_eq!(config.admin_bind, Some(AdminBind::Loopback));

    let config = resolve_with(
        &["serve", "--bind", "0.0.0.0", "--admin-bind", "same"],
        &[("DEMO_ADMIN_BIND", "loopback")],
    )?;
    assert_eq!(config.admin_addr.ip(), IpAddr::V4(Ipv4Addr::UNSPECIFIED));

    // A configuration file read after `with_env` sees the variable's choice.
    let args = parse(&["serve"])?.runtime.with_env(
        "demo",
        &ProductEnv::from_pairs([("DEMO_ADMIN_BIND", "same")]),
    )?;
    assert_eq!(args.admin_bind, Some(AdminBind::Same));
    Ok(())
}

#[test]
fn an_invalid_admin_bind_names_the_flag_or_the_variable() -> TestResult {
    let error = parse(&["serve", "--admin-bind", "0.0.0.0"])
        .err()
        .ok_or("accepted")?;
    assert_eq!(error.kind(), clap::error::ErrorKind::InvalidValue);
    assert!(error.to_string().contains("--admin-bind"), "{error}");

    for value in ["", "0.0.0.0", "Same", "all"] {
        let error = resolve_err(&["serve"], &[("DEMO_ADMIN_BIND", value)])?;
        assert_eq!(
            error,
            ConfigError::InvalidVariable {
                name: "DEMO_ADMIN_BIND".into(),
                expected: "loopback or same"
            }
        );
        assert_eq!(
            error.to_string(),
            "DEMO_ADMIN_BIND is invalid; it may hold loopback or same"
        );
    }
    Ok(())
}

#[test]
fn loopback_only_features_refuse_either_address_off_loopback() -> TestResult {
    for flag in ["--test-clock", "--fault-injection"] {
        for choice in ["loopback", "same"] {
            let args = ["serve", "--bind", "0.0.0.0", "--admin-bind", choice, flag];
            assert_eq!(
                resolve_err(&args, &[])?,
                ConfigError::RequiresLoopback { flag },
                "{args:?}"
            );
        }
        let config = resolve_with(&["serve", flag], &[("DEMO_ADMIN_BIND", "same")])?;
        assert!(config.admin_addr.ip().is_loopback());
    }
    Ok(())
}

#[test]
fn a_contradiction_names_both_choices_until_one_is_made() -> TestResult {
    let open = resolve_with(&["serve", "--bind", "0.0.0.0"], &[])?;
    let error = open
        .require_admin_bind_choice("--allow-remote-admin-mint")
        .err()
        .ok_or("accepted")?;
    let text = error.to_string();
    for part in [
        "--allow-remote-admin-mint",
        "--admin-bind same",
        "--admin-bind loopback",
        "DEMO_ADMIN_BIND",
    ] {
        assert!(text.contains(part), "{text}");
    }
    for (flags, env) in [
        (
            &["serve", "--bind", "0.0.0.0", "--admin-bind", "same"][..],
            &[][..],
        ),
        (
            &["serve", "--bind", "0.0.0.0", "--admin-bind", "loopback"][..],
            &[][..],
        ),
        (
            &["serve", "--bind", "0.0.0.0"][..],
            &[("DEMO_ADMIN_BIND", "same")][..],
        ),
        (
            &["serve", "--bind", "0.0.0.0"][..],
            &[("DEMO_ADMIN_BIND", "loopback")][..],
        ),
        (&["serve"][..], &[][..]),
        (&["serve", "--bind", "::1"][..], &[][..]),
    ] {
        let config = resolve_with(flags, env)?;
        assert_eq!(
            config.require_admin_bind_choice("--allow-remote-admin-mint"),
            Ok(()),
            "{flags:?} {env:?}"
        );
    }
    Ok(())
}

#[test]
fn commands_on_this_machine_find_the_admin_listener() -> TestResult {
    for (flags, url) in [
        (&["status"][..], "http://127.0.0.1:10005"),
        (
            &["status", "--bind", "0.0.0.0"][..],
            "http://127.0.0.1:10005",
        ),
        (
            &["status", "--bind", "0.0.0.0", "--admin-bind", "same"][..],
            "http://127.0.0.1:10005",
        ),
        (
            &["status", "--bind", "::", "--admin-bind", "same"][..],
            "http://[::1]:10005",
        ),
        (&["status", "--bind", "::1"][..], "http://[::1]:10005"),
        (
            &["status", "--bind", "192.0.2.1", "--admin-bind", "same"][..],
            "http://192.0.2.1:10005",
        ),
    ] {
        assert_eq!(resolve_with(flags, &[])?.admin_url(), url, "{flags:?}");
    }
    Ok(())
}

#[test]
fn the_admin_token_comes_from_the_flag_a_variable_or_the_data_folder() -> TestResult {
    let token = "a-token-someone-chose-0123456789abcdef";
    assert_eq!(
        resolve_with(&["serve"], &[])?.admin_token,
        AdminTokenSource::Generated
    );
    assert_eq!(
        resolve_with(&["serve"], &[("DEMO_ADMIN_TOKEN", token)])?.admin_token,
        AdminTokenSource::Variable {
            name: "DEMO_ADMIN_TOKEN".into(),
            token: AdminToken::parse(token)?
        }
    );
    assert_eq!(
        resolve_with(
            &["serve"],
            &[("DEMO_ADMIN_TOKEN_FILE", "/run/secrets/admin")]
        )?
        .admin_token,
        AdminTokenSource::File("/run/secrets/admin".into())
    );
    assert_eq!(
        resolve_with(
            &["serve", "--admin-token-file", "mine"],
            &[
                ("DEMO_ADMIN_TOKEN", token),
                ("DEMO_ADMIN_TOKEN_FILE", "other")
            ]
        )?
        .admin_token,
        AdminTokenSource::File("mine".into())
    );
    assert_eq!(
        resolve_err(
            &["serve"],
            &[
                ("DEMO_ADMIN_TOKEN", token),
                ("DEMO_ADMIN_TOKEN_FILE", "other")
            ]
        )?
        .to_string(),
        "set DEMO_ADMIN_TOKEN or DEMO_ADMIN_TOKEN_FILE, not both"
    );
    let error = resolve_err(&["serve"], &[("DEMO_ADMIN_TOKEN", "short")])?;
    assert!(
        error.to_string().starts_with("DEMO_ADMIN_TOKEN is invalid"),
        "{error}"
    );
    assert!(!error.to_string().contains("short"), "{error}");
    Ok(())
}

#[test]
fn debug_output_of_the_settings_never_shows_a_token() -> TestResult {
    let token = "a-token-someone-chose-0123456789abcdef";
    let env = ProductEnv::from_pairs([("DEMO_ADMIN_TOKEN", token)]);
    assert!(!format!("{env:?}").contains(token));
    let config = parse(&["serve"])?.runtime.resolve_in(&defaults(), &env)?;
    let text = format!("{config:?}");
    assert!(!text.contains(token), "{text}");
    assert!(text.contains("DEMO_ADMIN_TOKEN"), "{text}");
    Ok(())
}

#[test]
fn serve_and_status_agree_on_the_generated_token() -> TestResult {
    let folder = tempfile::tempdir()?;
    let location = folder.path().join("data");
    let location = location.to_str().ok_or("path")?;
    let config = resolve_with(&["serve", "--location", location], &[])?;
    assert_eq!(config.find_admin_token()?, None);
    let auth = config.load_admin_token()?;
    let path = auth.file().ok_or("no file")?.to_owned();
    assert_eq!(path, folder.path().join("data").join(ADMIN_TOKEN_FILE));
    assert_eq!(config.find_admin_token()?.as_ref(), Some(auth.token()));
    let client = config.admin_client()?;
    assert!(client.has_token());
    assert_eq!(client.url(), "http://127.0.0.1:10005");

    // A second start reads the same token.
    assert_eq!(config.load_admin_token()?.token(), auth.token());

    let in_memory = resolve_with(&["serve", "--in-memory"], &[])?;
    assert_eq!(in_memory.find_admin_token()?, None);
    let temporary = in_memory.load_admin_token()?;
    let temporary_path = temporary.file().ok_or("no file")?.to_owned();
    assert_eq!(AdminToken::read_file(&temporary_path)?, *temporary.token());
    assert_ne!(temporary.token(), auth.token());
    drop(temporary);
    assert!(!temporary_path.exists());
    Ok(())
}
