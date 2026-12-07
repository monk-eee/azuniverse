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
