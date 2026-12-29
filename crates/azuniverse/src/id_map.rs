//! Listing and purging the foreign-GUID map in a data directory. The admin
//! routes and the `id-map` command share these functions.

use std::fmt::{self, Write as _};
use std::path::Path;

use azuniverse_seed::{
    DEFAULT_MAX_ID_MAPPINGS, IdMap, IdMapError, IdMapLock, IdMapping, id_map_path,
};
use serde_json::{Value, json};

/// What to purge.
#[derive(Debug, Clone, Copy)]
pub enum Purge<'a> {
    One(&'a str),
    All,
}

#[derive(Debug)]
pub enum Problem {
    NotFound,
    Map(IdMapError),
}

impl From<IdMapError> for Problem {
    fn from(error: IdMapError) -> Self {
        Self::Map(error)
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => f.write_str("the ID map has no mapping for that source GUID"),
            Self::Map(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for Problem {}

fn load(location: &Path) -> Result<IdMap, IdMapError> {
    IdMap::load(&id_map_path(location), DEFAULT_MAX_ID_MAPPINGS)
}

/// Every mapping in the map at `location`, read under its [`IdMapLock`].
/// Does blocking file I/O.
///
/// # Errors
///
/// Fails when the map can't be read.
pub fn list(location: &Path) -> Result<Value, IdMapError> {
    let _lock = IdMapLock::acquire(location)?;
    let map = load(location)?;
    Ok(json!({
        "path": id_map_path(location).display().to_string(),
        "limit": map.limit(),
        "count": map.len(),
        "full": map.len() >= map.limit(),
        "mappings": map.list().collect::<Vec<_>>(),
    }))
}

/// Removes mappings from the map at `location` and saves it, holding its
/// [`IdMapLock`] throughout. Does blocking file I/O.
///
/// # Errors
///
/// [`Problem::NotFound`] when `source` has no mapping, or the map can't be
/// read or written.
pub fn purge(location: &Path, what: Purge<'_>) -> Result<Value, Problem> {
    let _lock = IdMapLock::acquire(location)?;
    let mut map = load(location)?;
    let purged: Vec<IdMapping> = match what {
        Purge::One(source) => {
            let local = map.purge(source).ok_or(Problem::NotFound)?;
            vec![IdMapping {
                source: source.to_ascii_lowercase(),
                local,
            }]
        }
        Purge::All => {
            let all = map.list().collect();
            map.purge_all();
            all
        }
    };
    if !purged.is_empty() {
        map.save(&id_map_path(location))?;
    }
    Ok(json!({ "purged": purged, "remaining": map.len() }))
}

/// The person-readable form of [`list`].
pub fn list_text(listing: &Value) -> String {
    let mut text = String::new();
    for mapping in listing["mappings"].as_array().into_iter().flatten() {
        let _ = writeln!(
            text,
            "{} -> {}",
            mapping["source"].as_str().unwrap_or_default(),
            mapping["local"].as_str().unwrap_or_default()
        );
    }
    let _ = writeln!(
        text,
        "{} of {} mappings in {}",
        listing["count"],
        listing["limit"],
        listing["path"].as_str().unwrap_or_default()
    );
    text
}

/// The person-readable form of [`purge`].
pub fn purge_text(outcome: &Value) -> String {
    let mut text = String::new();
    for mapping in outcome["purged"].as_array().into_iter().flatten() {
        let _ = writeln!(
            text,
            "purged {} -> {}",
            mapping["source"].as_str().unwrap_or_default(),
            mapping["local"].as_str().unwrap_or_default()
        );
    }
    let _ = writeln!(text, "{} mappings remain", outcome["remaining"]);
    text
}
