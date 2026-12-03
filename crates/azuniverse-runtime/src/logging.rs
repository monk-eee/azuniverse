use std::fmt;
use std::fs::OpenOptions;
use std::io::{self, IsTerminal as _};
use std::path::PathBuf;
use std::sync::Mutex;

use clap::ValueEnum;
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::fmt::writer::BoxMakeWriter;
use tracing_subscriber::util::{SubscriberInitExt as _, TryInitError};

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

/// Installs the process-wide `tracing` subscriber.
///
/// # Errors
///
/// Returns [`LoggingError`] when the log file cannot be opened or a global
/// subscriber is already installed. Neither case panics.
pub fn init_logging(settings: &LogSettings) -> Result<(), LoggingError> {
    let writer = match &settings.file {
        Some(path) => BoxMakeWriter::new(Mutex::new(
            OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .map_err(LoggingError::OpenFile)?,
        )),
        None => BoxMakeWriter::new(io::stderr),
    };
    let builder = tracing_subscriber::fmt()
        .with_writer(writer)
        .with_max_level(settings.level);
    match settings.format {
        LogFormat::Json => builder.json().finish().try_init(),
        LogFormat::Text => builder
            .with_ansi(settings.file.is_none() && io::stderr().is_terminal())
            .finish()
            .try_init(),
    }
    .map_err(LoggingError::AlreadyInitialized)
}

/// Logging could not be initialized.
#[derive(Debug)]
#[non_exhaustive]
pub enum LoggingError {
    /// The log file could not be opened for appending.
    OpenFile(io::Error),
    /// A global subscriber was already installed.
    AlreadyInitialized(TryInitError),
}

impl fmt::Display for LoggingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OpenFile(_) => f.write_str("could not open the log file"),
            Self::AlreadyInitialized(_) => f.write_str("logging is already initialized"),
        }
    }
}

impl std::error::Error for LoggingError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::OpenFile(error) => Some(error),
            Self::AlreadyInitialized(error) => Some(error),
        }
    }
}
