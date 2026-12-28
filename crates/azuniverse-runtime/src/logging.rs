use std::fmt;
use std::fs::OpenOptions;
use std::io::{self, IsTerminal as _, Write as _};
use std::path::PathBuf;
use std::sync::OnceLock;

use clap::ValueEnum;
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::util::{SubscriberInitExt as _, TryInitError};

use crate::{DroppedLines, LogWriter};

/// The process's log, once [`init_logging`] succeeded.
static LOG: OnceLock<Log> = OnceLock::new();

struct Log {
    writer: LogWriter,
    stderr: bool,
}

/// Log line format.
#[derive(ValueEnum, Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LogFormat {
    /// One JSON object per line.
    #[default]
    Json,
    /// Human-readable text, coloured only on an interactive terminal.
    Text,
}

/// Where and how to write logs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogSettings {
    /// Line format.
    pub format: LogFormat,
    /// Append to this file instead of standard error.
    pub file: Option<PathBuf>,
    /// Most verbose level emitted.
    pub level: LevelFilter,
}

impl Default for LogSettings {
    fn default() -> Self {
        Self {
            format: LogFormat::default(),
            file: None,
            level: LevelFilter::INFO,
        }
    }
}

/// Installs the process-wide `tracing` subscriber, over a [`LogWriter`].
///
/// Logging never waits for whoever reads the log. When the log goes to standard
/// error, panics go through it too. [`crate::boot`] writes the last lines before
/// it returns or reports a timeout; a process that ends any other way calls
/// [`drain_log`] first and handles its result.
///
/// # Errors
///
/// Returns [`LoggingError`] when the log file cannot be opened, the thread
/// that writes the log cannot be started, or a global subscriber is already
/// installed. Neither case panics.
pub fn init_logging(settings: &LogSettings) -> Result<(), LoggingError> {
    let format = settings.format;
    let notice = move |dropped: &DroppedLines| dropped_notice(dropped, format);
    let writer = match &settings.file {
        Some(path) => LogWriter::start_file(
            OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .map_err(LoggingError::OpenFile)?,
            notice,
        ),
        None => LogWriter::start(io::stderr(), notice),
    }
    .map_err(LoggingError::StartWriter)?;
    let builder = tracing_subscriber::fmt()
        .with_writer(writer.clone())
        .with_max_level(settings.level);
    match settings.format {
        LogFormat::Json => builder.json().finish().try_init(),
        LogFormat::Text => builder
            .with_ansi(settings.file.is_none() && io::stderr().is_terminal())
            .finish()
            .try_init(),
    }
    .map_err(LoggingError::AlreadyInitialized)?;
    let stderr = settings.file.is_none();
    if stderr {
        writer.catch_panics();
    }
    // Only the first caller gets this far.
    let _ = LOG.set(Log { writer, stderr });
    Ok(())
}

/// The line that stands in for dropped ones, in the format of the others.
fn dropped_notice(dropped: &DroppedLines, format: LogFormat) -> String {
    let level = if dropped.errors > 0 { "ERROR" } else { "WARN" };
    let target = env!("CARGO_CRATE_NAME");
    match format {
        LogFormat::Json => {
            let line = serde_json::json!({
                "timestamp": dropped.since,
                "level": level,
                "fields": { "message": dropped.to_string() },
                "target": target,
            });
            format!("{line}\n")
        }
        LogFormat::Text => format!("{} {level:>5} {target}: {dropped}\n", dropped.since),
    }
}

/// Waits up to a second for the process log, as in [`LogWriter::drain`].
/// Call it before the process ends unless [`crate::boot`] ran it.
/// Returns success immediately if logging has not been initialized.
///
/// # Errors
///
/// Returns [`io::ErrorKind::TimedOut`] if the writer still has pending entries.
pub fn drain_log() -> io::Result<()> {
    LOG.get().map_or(Ok(()), |log| log.writer.drain())
}

pub(crate) fn drain_log_on_exit() {
    if let Err(error) = drain_log() {
        match LOG.get() {
            Some(log) if log.stderr => log.writer.report_drain_timeout(&error),
            _ => print_error(error),
        }
    }
}

/// Prints a line to standard error like `eprintln!`, for example why the process
/// ends, but gives up after a second when nobody reads it.
pub fn print_error(text: impl fmt::Display) {
    let writer = match LOG.get() {
        Some(log) if log.stderr => Ok(log.writer.clone()),
        _ => LogWriter::start(io::stderr(), |dropped| format!("{dropped}\n")),
    };
    // Without a thread there is no way to print that can't wait for ever.
    if let Ok(writer) = writer {
        let _ = writer
            .for_errors()
            .write_all(format!("{text}\n").as_bytes());
        if let Err(error) = writer.drain() {
            writer.report_drain_timeout(&error);
        }
    }
}

/// Logging could not be initialized.
#[derive(Debug)]
#[non_exhaustive]
pub enum LoggingError {
    /// The log file could not be opened for appending.
    OpenFile(io::Error),
    /// The thread that writes the log could not be started.
    StartWriter(io::Error),
    /// A global subscriber was already installed.
    AlreadyInitialized(TryInitError),
}

impl fmt::Display for LoggingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OpenFile(error) => write!(f, "could not open the log file: {error}"),
            Self::StartWriter(error) => write!(f, "could not start the log writer: {error}"),
            Self::AlreadyInitialized(_) => f.write_str("logging is already initialized"),
        }
    }
}

impl std::error::Error for LoggingError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::OpenFile(error) | Self::StartWriter(error) => Some(error),
            Self::AlreadyInitialized(error) => Some(error),
        }
    }
}
