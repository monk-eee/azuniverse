use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::SeedError;
use crate::load::read_bounded_text;

/// The default most mappings an [`IdMap`] holds.
pub const DEFAULT_MAX_ID_MAPPINGS: usize = 65_536;

/// The name of the ID map file in a data directory.
pub const ID_MAP_FILE_NAME: &str = "id-map.toml";

/// The name of the lock file beside the ID map in a data directory.
pub const ID_MAP_LOCK_FILE_NAME: &str = "id-map.lock";

/// The ID map file in the data directory `location`.
pub fn id_map_path(location: &Path) -> PathBuf {
    location.join(ID_MAP_FILE_NAME)
}

/// An exclusive lock on the ID map in one data directory, held by one
/// process and handle at a time until it is dropped.
///
/// A product's import, the `azuniverse id-map` command and the host's admin
/// routes each load, change and save the same file. Each takes this lock
/// before [`IdMap::load`] and keeps it until after [`IdMap::save`], so that
/// none of them saves over a change another made in between, such as a purge
/// during an import.
#[derive(Debug)]
pub struct IdMapLock {
    _file: Option<File>,
}

impl IdMapLock {
    /// Waits for the lock on the ID map in the data directory `location`,
    /// creating the empty file [`ID_MAP_LOCK_FILE_NAME`] there. When the
    /// directory does not exist there is no map to protect, and nothing is
    /// created. Does blocking file I/O: call it off the async threads.
    ///
    /// # Errors
    ///
    /// Returns [`IdMapError::Io`] if the lock file can't be opened or locked,
    /// or is not a regular file.
    pub fn acquire(location: &Path) -> Result<Self, IdMapError> {
        match fs::metadata(location) {
            Ok(metadata) if !metadata.is_dir() => {
                return Err(IdMapError::Io(io::Error::new(
                    io::ErrorKind::NotADirectory,
                    format!("{} is not a directory", location.display()),
                )));
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(Self { _file: None });
            }
            Err(error) => return Err(IdMapError::Io(error)),
        }
        let path = location.join(ID_MAP_LOCK_FILE_NAME);
        match fs::symlink_metadata(&path) {
            Ok(metadata) if !metadata.is_file() => {
                return Err(IdMapError::Io(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("{} is not a regular file", path.display()),
                )));
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(IdMapError::Io(error)),
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(IdMapError::Io)?;
        file.lock().map_err(IdMapError::Io)?;
        Ok(Self { _file: Some(file) })
    }
}

/// Bytes one mapping may take in the file, including TOML syntax.
const BYTES_PER_MAPPING: u64 = 128;
const FILE_VERSION: u32 = 1;
/// Draws before a source that keeps producing known GUIDs gives up.
const MAX_DRAWS: usize = 16;

/// Supplies the 16 random bytes of a new local GUID.
///
/// Products pass a source seeded at their startup seam, and tests pass a
/// fixed seed, so the platform never reads global randomness.
pub trait IdSource {
    /// The next 16 bytes.
    fn next_bytes(&mut self) -> [u8; 16];
}

/// A deterministic [`IdSource`] from a 64-bit seed (`SplitMix64`).
///
/// It is not cryptographic: local GUIDs only have to differ from each other
/// and from the source GUIDs, which [`IdMap`] checks.
#[derive(Debug, Clone)]
pub struct SeededIds {
    state: u64,
}

impl SeededIds {
    /// A source whose sequence depends only on `seed`.
    pub fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
}

impl IdSource for SeededIds {
    fn next_bytes(&mut self) -> [u8; 16] {
        let mut bytes = [0; 16];
        bytes[..8].copy_from_slice(&self.next_u64().to_le_bytes());
        bytes[8..].copy_from_slice(&self.next_u64().to_le_bytes());
        bytes
    }
}

/// The lowercase hyphenated form of a GUID, or `None` for anything else.
pub(crate) fn normalize_guid(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let shaped = bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                *byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        });
    shaped.then(|| text.to_ascii_lowercase())
}

fn format_guid(mut bytes: [u8; 16]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let mut text = String::with_capacity(36);
    for (index, byte) in bytes.iter().enumerate() {
        if matches!(index, 4 | 6 | 8 | 10) {
            text.push('-');
        }
        text.push(char::from(HEX[usize::from(byte >> 4)]));
        text.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    text
}

/// What mapping one foreign GUID did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Mapped {
    /// First sight: a local GUID was generated.
    Generated(String),
    /// A local GUID from an earlier import was reused.
    Reused(String),
    /// The value already is a local GUID from this map.
    AlreadyLocal,
}

/// One source GUID and the local GUID it maps to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IdMapping {
    /// The GUID in the imported data, such as a real tenant ID.
    pub source: String,
    /// The GUID generated for it on this machine.
    pub local: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct IdMapFile {
    version: u32,
    #[serde(default)]
    mappings: Vec<IdMapping>,
}

/// A persisted map from foreign GUIDs to local GUIDs.
///
/// The first import that sees a source GUID generates a local one; every
/// later import, also after a restart, reuses it, so data from several
/// places that names the same tenant lands on the same local tenant. A
/// person lists the mappings with [`Self::list`] and removes them with
/// [`Self::purge`] or [`Self::purge_all`].
///
/// The map holds source identifiers, so its [`Debug`](fmt::Debug) output
/// shows only the count, and [`Self::save`] writes a file only the current
/// user can open.
#[derive(Clone)]
pub struct IdMap {
    by_source: BTreeMap<String, String>,
    locals: BTreeSet<String>,
    limit: usize,
    location: Option<PathBuf>,
}

impl fmt::Debug for IdMap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IdMap")
            .field("mappings", &self.by_source.len())
            .field("limit", &self.limit)
            .finish()
    }
}

impl IdMap {
    /// An empty map holding at most `limit` mappings.
    pub fn new(limit: usize) -> Self {
        Self {
            by_source: BTreeMap::new(),
            locals: BTreeSet::new(),
            limit,
            location: None,
        }
    }

    /// Reads the map at `path`, or an empty one if the file does not exist.
    /// Does blocking file I/O: call it off the async threads. Hold an
    /// [`IdMapLock`] from here until the map is saved.
    ///
    /// The map remembers the directory of `path`, so that [`IdMapError::Full`]
    /// can name the command that frees space. Keep the map in a data
    /// directory, at [`id_map_path`], for that command to find it.
    ///
    /// # Errors
    ///
    /// Returns [`IdMapError`] if the file can't be read, is too large for
    /// `limit` mappings, or is not a valid map.
    pub fn load(path: &Path, limit: usize) -> Result<Self, IdMapError> {
        let max_bytes = u64::try_from(limit)
            .unwrap_or(u64::MAX)
            .saturating_mul(BYTES_PER_MAPPING)
            .saturating_add(BYTES_PER_MAPPING);
        let text = match read_bounded_text(path, max_bytes) {
            Ok(text) => text,
            Err(SeedError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(Self::new(limit).at(path));
            }
            Err(SeedError::Io(error)) => return Err(IdMapError::Io(error)),
            Err(_) => return Err(IdMapError::InvalidFile),
        };
        let file: IdMapFile = toml::from_str(&text).map_err(|_| IdMapError::InvalidFile)?;
        if file.version != FILE_VERSION || file.mappings.len() > limit {
            return Err(IdMapError::InvalidFile);
        }
        let mut map = Self::new(limit).at(path);
        for mapping in file.mappings {
            let (Some(source), Some(local)) = (
                normalize_guid(&mapping.source),
                normalize_guid(&mapping.local),
            ) else {
                return Err(IdMapError::InvalidFile);
            };
            if map.by_source.contains_key(&source) || !map.locals.insert(local.clone()) {
                return Err(IdMapError::InvalidFile);
            }
            map.by_source.insert(source, local);
        }
        if map
            .by_source
            .keys()
            .any(|source| map.locals.contains(source))
        {
            return Err(IdMapError::InvalidFile);
        }
        Ok(map)
    }

    fn at(mut self, path: &Path) -> Self {
        self.location = path.parent().map(Path::to_path_buf);
        self
    }

    /// Writes the map to `path` so that only the current user can open it,
    /// replacing an earlier file. Hold the [`IdMapLock`] taken before the
    /// map was loaded. Does blocking file I/O and, on Windows,
    /// runs a program: call it off the async threads.
    ///
    /// # Errors
    ///
    /// Returns [`IdMapError::Io`] if the file can't be written.
    pub fn save(&self, path: &Path) -> Result<(), IdMapError> {
        let file = IdMapFile {
            version: FILE_VERSION,
            mappings: self.list().collect(),
        };
        let text = toml::to_string(&file).map_err(|_| IdMapError::InvalidFile)?;
        azuniverse_runtime::write_private_file(path, text.as_bytes()).map_err(IdMapError::Io)
    }

    /// The local GUID for `source`, if it is mapped.
    pub fn get(&self, source: &str) -> Option<&str> {
        self.by_source
            .get(&normalize_guid(source)?)
            .map(String::as_str)
    }

    /// Every mapping, ordered by source GUID.
    pub fn list(&self) -> impl Iterator<Item = IdMapping> + '_ {
        self.by_source.iter().map(|(source, local)| IdMapping {
            source: source.clone(),
            local: local.clone(),
        })
    }

    /// The most mappings the map holds.
    pub fn limit(&self) -> usize {
        self.limit
    }

    /// Whether `guid` is a local GUID this map generated.
    pub(crate) fn is_local(&self, guid: &str) -> bool {
        self.locals.contains(guid)
    }

    /// The number of mappings.
    pub fn len(&self) -> usize {
        self.by_source.len()
    }

    /// Whether the map is empty.
    pub fn is_empty(&self) -> bool {
        self.by_source.is_empty()
    }

    /// Removes the mapping for `source` and returns its local GUID. The next
    /// import that sees `source` generates a new one.
    pub fn purge(&mut self, source: &str) -> Option<String> {
        let local = self.by_source.remove(&normalize_guid(source)?)?;
        self.locals.remove(&local);
        Some(local)
    }

    /// Removes every mapping and returns how many there were.
    pub fn purge_all(&mut self) -> usize {
        let count = self.by_source.len();
        self.by_source.clear();
        self.locals.clear();
        count
    }

    /// Maps `source`, generating a local GUID on first sight. Returns `None`
    /// when `source` is not a GUID.
    pub(crate) fn map(
        &mut self,
        source: &str,
        ids: &mut dyn IdSource,
        reserved: &BTreeSet<String>,
    ) -> Result<Option<Mapped>, IdMapError> {
        let Some(source) = normalize_guid(source) else {
            return Ok(None);
        };
        if let Some(local) = self.by_source.get(&source) {
            return Ok(Some(Mapped::Reused(local.clone())));
        }
        if self.locals.contains(&source) {
            return Ok(Some(Mapped::AlreadyLocal));
        }
        if self.by_source.len() >= self.limit {
            return Err(IdMapError::Full {
                limit: self.limit,
                location: self.location.clone(),
            });
        }
        for _ in 0..MAX_DRAWS {
            let local = format_guid(ids.next_bytes());
            if local != source
                && !self.locals.contains(&local)
                && !self.by_source.contains_key(&local)
                && !reserved.contains(&local)
            {
                self.locals.insert(local.clone());
                self.by_source.insert(source, local.clone());
                return Ok(Some(Mapped::Generated(local)));
            }
        }
        Err(IdMapError::Exhausted)
    }
}

/// An ID map could not be read, written or extended.
#[derive(Debug)]
#[non_exhaustive]
pub enum IdMapError {
    /// Reading or writing the file failed.
    Io(io::Error),
    /// The file is too large, not UTF-8, or not a valid map. Its content is
    /// not repeated, because it holds foreign identifiers.
    InvalidFile,
    /// The map already holds its limit of mappings.
    Full {
        /// The limit.
        limit: usize,
        /// The data directory of the map file, when it was loaded from one.
        location: Option<PathBuf>,
    },
    /// The [`IdSource`] kept producing GUIDs that are already in use.
    Exhausted,
}

impl fmt::Display for IdMapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "could not read or write the ID map: {error}"),
            Self::InvalidFile => f.write_str("the ID map file is not valid"),
            Self::Full { limit, location } => {
                let location = location.as_deref().map_or_else(
                    || "<data directory>".to_owned(),
                    |dir| format!("\"{}\"", dir.display()),
                );
                write!(
                    f,
                    "the ID map holds its limit of {limit} mappings; free space with `azuniverse --location {location} id-map purge <source-guid>` or `azuniverse --location {location} id-map purge --all`"
                )
            }
            Self::Exhausted => f.write_str("the ID source kept producing GUIDs already in use"),
        }
    }
}

impl std::error::Error for IdMapError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}
