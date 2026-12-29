use std::fmt;
use std::fs::File;
use std::io::{self, Read as _};
use std::path::Path;

use serde::de::DeserializeOwned;

/// Azuifer's configuration-file ceiling: 16 MiB.
pub const DEFAULT_MAX_SEED_FILE_BYTES: u64 = 16 * 1024 * 1024;

/// Parses TOML into the product schema `T`.
///
/// Errors carry only a byte offset, never the document text, so secrets in a
/// seed file do not reach logs.
///
/// # Errors
///
/// Returns [`SeedError::Toml`] for invalid TOML or a schema mismatch,
/// including unknown fields when `T` uses `#[serde(deny_unknown_fields)]`.
pub fn parse_seed_str<T: DeserializeOwned>(text: &str) -> Result<T, SeedError> {
    toml::from_str(text).map_err(|error| SeedError::Toml {
        offset: error.span().map_or(0, |span| span.start),
    })
}

/// Reads and parses a seed file of at most `max_bytes`.
///
/// The declared size is checked before reading, and reading stops one byte
/// past the limit, so a file that grows while being read is also refused.
///
/// # Errors
///
/// Returns [`SeedError`] if the file cannot be read, is not a regular file,
/// exceeds `max_bytes`, is not UTF-8, or does not parse as `T`.
pub fn load_seed_file<T: DeserializeOwned>(path: &Path, max_bytes: u64) -> Result<T, SeedError> {
    parse_seed_str(&read_bounded_text(path, max_bytes)?)
}

/// Reads a UTF-8 file of at most `max_bytes`, refusing growth while reading.
pub(crate) fn read_bounded_text(path: &Path, max_bytes: u64) -> Result<String, SeedError> {
    let file = File::open(path).map_err(SeedError::Io)?;
    let metadata = file.metadata().map_err(SeedError::Io)?;
    if !metadata.is_file() {
        return Err(SeedError::NotAFile);
    }
    if metadata.len() > max_bytes {
        return Err(SeedError::TooLarge { limit: max_bytes });
    }
    let mut bytes = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(SeedError::Io)?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > max_bytes {
        return Err(SeedError::TooLarge { limit: max_bytes });
    }
    String::from_utf8(bytes).map_err(|_| SeedError::NotUtf8)
}

/// A seed document could not be loaded.
#[derive(Debug)]
#[non_exhaustive]
pub enum SeedError {
    /// Opening or reading the file failed.
    Io(io::Error),
    /// The path is not a regular file.
    NotAFile,
    /// The file exceeds the byte limit.
    TooLarge {
        /// The limit in bytes.
        limit: u64,
    },
    /// The file is not UTF-8.
    NotUtf8,
    /// The TOML is invalid or does not match the product schema.
    Toml {
        /// Byte offset of the problem.
        offset: usize,
    },
    /// An imported document, after its unmodelled fields were dropped, does
    /// not match the product schema. No offset exists for the cleaned
    /// document, and the parser's message may quote values, so none is kept.
    Schema,
}

impl fmt::Display for SeedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "could not read the seed file: {error}"),
            Self::NotAFile => f.write_str("the seed file is not a regular file"),
            Self::TooLarge { limit } => write!(f, "the seed file exceeds {limit} bytes"),
            Self::NotUtf8 => f.write_str("the seed file is not UTF-8"),
            Self::Toml { offset } => write!(f, "invalid seed TOML at byte {offset}"),
            Self::Schema => f.write_str("the imported seed does not match the product schema"),
        }
    }
}

impl std::error::Error for SeedError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir::TestDir;
    use serde::Deserialize;
    use std::error::Error;

    type TestResult = Result<(), Box<dyn Error>>;

    #[derive(Debug, Deserialize, PartialEq)]
    #[serde(deny_unknown_fields)]
    struct Schema {
        name: String,
        #[serde(default)]
        items: Vec<Item>,
    }

    #[derive(Debug, Deserialize, PartialEq)]
    #[serde(deny_unknown_fields)]
    struct Item {
        id: u32,
    }

    #[test]
    fn valid_toml_parses_into_the_product_schema() -> TestResult {
        let parsed: Schema =
            parse_seed_str("name = \"demo\"\n[[items]]\nid = 1\n[[items]]\nid = 2\n")?;
        assert_eq!(parsed.name, "demo");
        assert_eq!(parsed.items, [Item { id: 1 }, Item { id: 2 }]);
        Ok(())
    }

    #[test]
    fn invalid_toml_and_unknown_fields_report_offsets_without_content() {
        for (text, offset) in [
            ("name = ", 7),
            ("name = \"secret-value\"\nextra = 1\n", 22),
            ("name = \"x\"\n[[items]]\nid = 1\ncolour = \"red\"\n", 28),
        ] {
            let error = parse_seed_str::<Schema>(text).err();
            assert!(
                matches!(error, Some(SeedError::Toml { offset: actual }) if actual == offset),
                "{text:?}: {error:?}"
            );
            let message = error.map(|error| error.to_string()).unwrap_or_default();
            assert!(!message.contains("secret"), "{message}");
        }
    }

    #[test]
    fn files_are_bounded_before_parsing() -> TestResult {
        let dir = TestDir::new()?;
        let path = dir.write("seed.toml", b"name = \"demo\"\n")?;
        let exact = u64::try_from(b"name = \"demo\"\n".len())?;
        let loaded: Schema = load_seed_file(&path, exact)?;
        assert_eq!(loaded.name, "demo");
        assert!(matches!(
            load_seed_file::<Schema>(&path, exact - 1),
            Err(SeedError::TooLarge { limit }) if limit == exact - 1
        ));
        Ok(())
    }

    #[test]
    fn unreadable_non_utf8_and_directory_inputs_are_errors() -> TestResult {
        let dir = TestDir::new()?;
        assert!(matches!(
            load_seed_file::<Schema>(&dir.path().join("missing.toml"), 1024),
            Err(SeedError::Io(_))
        ));
        let binary = dir.write("binary.toml", &[0xff, 0xfe])?;
        assert!(matches!(
            load_seed_file::<Schema>(&binary, 1024),
            Err(SeedError::NotUtf8)
        ));
        let result = load_seed_file::<Schema>(dir.path(), 1024);
        assert!(
            matches!(result, Err(SeedError::NotAFile | SeedError::Io(_))),
            "{result:?}"
        );
        Ok(())
    }
}
