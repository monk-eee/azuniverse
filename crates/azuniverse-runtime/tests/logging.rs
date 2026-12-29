//! The global subscriber can be installed once per process, so this file
//! holds the only test that installs it.

use std::error::Error;

use azuniverse_runtime::{LogFormat, LogSettings, LoggingError, drain_log, init_logging};

#[test]
fn json_logs_append_to_a_file_and_reinitialization_is_an_error() -> Result<(), Box<dyn Error>> {
    drain_log()?;
    let scratch = tempfile::tempdir()?;
    let missing_dir = scratch.path().join("missing").join("out.log");
    let unopenable = init_logging(&LogSettings {
        file: Some(missing_dir),
        ..LogSettings::default()
    });
    let open_err = match unopenable {
        Err(error @ LoggingError::OpenFile(_)) => error,
        other => return Err(format!("expected OpenFile error, got {other:?}").into()),
    };
    let reason = open_err.source().ok_or("the error has no source")?;
    assert_eq!(
        open_err.to_string(),
        format!("could not open the log file: {reason}")
    );

    let path = scratch.path().join("azuniverse-runtime.log");
    let settings = LogSettings {
        format: LogFormat::Json,
        file: Some(path.clone()),
        ..LogSettings::default()
    };
    init_logging(&settings)?;
    tracing::info!(listener = "admin", "listening");
    tracing::debug!("filtered out at the default level");

    let again = init_logging(&settings);
    let init_err = match again {
        Err(error @ LoggingError::AlreadyInitialized(_)) => error,
        other => return Err(format!("expected AlreadyInitialized error, got {other:?}").into()),
    };
    assert_eq!(init_err.to_string(), "logging is already initialized");
    assert!(init_err.source().is_some());

    drain_log()?;
    let written = std::fs::read_to_string(&path)?;
    std::fs::remove_file(&path)?;
    let lines: Vec<serde_json::Value> = written
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    assert_eq!(lines.len(), 1, "{written}");
    let line = &lines[0];
    assert_eq!(line["level"], "INFO");
    assert_eq!(line["fields"]["message"], "listening");
    assert_eq!(line["fields"]["listener"], "admin");
    Ok(())
}
