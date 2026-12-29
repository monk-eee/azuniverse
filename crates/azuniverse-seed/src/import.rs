use std::collections::BTreeSet;
use std::fmt;
use std::path::Path;

use serde::de::DeserializeOwned;
use toml::{Table, Value};

use crate::cloud::{UrlRefusal, rewrite_urls};
use crate::declaration::{FieldPath, FieldRole, ImportDeclaration, PathSegment, UnmappedGuids};
use crate::ids::{IdMap, IdMapError, IdSource, Mapped};
use crate::load::read_bounded_text;
use crate::scan::{GUID_LEN, cloud_host, guids, url_credential, whole_guid};
use crate::{SeedError, parse_seed_str};

/// The most entries one [`ImportReport`] keeps; it counts the rest.
pub const MAX_REPORT_ENTRIES: usize = 4096;

/// Why a field was dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DropReason {
    /// The product does not declare the field.
    NotModelled,
    /// The product declares fields beneath this one, but it holds a value
    /// that has no fields.
    UnexpectedShape,
}

/// Why a field's value was refused. The value itself is never kept.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum RefusalReason {
    /// The product declares the field as a secret.
    SecretValue,
    /// The value has a public-cloud URL with no local rewrite.
    UnmappedCloudUrl,
    /// The value has a public-cloud URL with user information in it.
    CredentialInUrl,
    /// The value names a public-cloud host outside an `http` or `https` URL
    /// that is rewritten, for example in an `sb://` or percent-encoded URL,
    /// as a connection string's `EndpointSuffix`, or on its own. A local
    /// client would reach the real cloud through it, and only a whole URL
    /// can be rewritten.
    CloudHost {
        /// The [`PUBLIC_CLOUD_HOSTS`](crate::PUBLIC_CLOUD_HOSTS) entry.
        cloud_host: &'static str,
    },
    /// The value has a credential parameter in a URL query or fragment or a
    /// connection string.
    CredentialParameter {
        /// The parameter name, lowercase and decoded; never its value.
        parameter: String,
    },
    /// The value has a GUID that is not a known foreign identifier, and the
    /// declaration refuses those here.
    UnmappedGuid {
        /// Byte offset of the first such GUID in the value.
        position: usize,
    },
}

/// What a rewritten value was before.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum RewriteKind {
    /// A URL on this [`PUBLIC_CLOUD_HOSTS`](crate::PUBLIC_CLOUD_HOSTS) entry.
    CloudUrl {
        /// The public-cloud host.
        cloud_host: &'static str,
    },
    /// A foreign GUID, which is not repeated.
    ForeignId {
        /// Whether this import generated the local GUID.
        first_sight: bool,
    },
}

/// One change an import made to the source document.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ImportEntry {
    /// The field and everything beneath it were removed.
    Dropped {
        /// Where the field was.
        path: FieldPath,
        /// Why.
        reason: DropReason,
    },
    /// The value was changed to a local equivalent.
    Rewritten {
        /// Where the field is.
        path: FieldPath,
        /// What the value was.
        from: RewriteKind,
        /// The local origin or GUID it now uses.
        to: String,
    },
    /// The value was removed without being kept anywhere.
    Refused {
        /// Where the field was.
        path: FieldPath,
        /// Why.
        reason: RefusalReason,
    },
    /// The value was kept with a GUID that is not a known foreign identifier,
    /// which is not repeated.
    Unmapped {
        /// Where the field is.
        path: FieldPath,
        /// Byte offset of the GUID in the value.
        position: usize,
    },
}

impl fmt::Display for ImportEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Dropped { path, reason } => {
                let reason = match reason {
                    DropReason::NotModelled => "not modelled",
                    DropReason::UnexpectedShape => "unexpected shape",
                };
                write!(f, "dropped {path}: {reason}")
            }
            Self::Rewritten { path, from, to } => match from {
                RewriteKind::CloudUrl { cloud_host } => {
                    write!(f, "rewrote {path}: {cloud_host} -> {to}")
                }
                RewriteKind::ForeignId { first_sight: true } => {
                    write!(f, "rewrote {path}: foreign GUID -> new {to}")
                }
                RewriteKind::ForeignId { first_sight: false } => {
                    write!(f, "rewrote {path}: foreign GUID -> {to}")
                }
            },
            Self::Refused { path, reason } => {
                write!(f, "refused {path}: ")?;
                match reason {
                    RefusalReason::SecretValue => f.write_str("secret value"),
                    RefusalReason::UnmappedCloudUrl => {
                        f.write_str("public-cloud URL without a local rewrite")
                    }
                    RefusalReason::CredentialInUrl => {
                        f.write_str("credentials in a public-cloud URL")
                    }
                    RefusalReason::CloudHost { cloud_host } => {
                        write!(f, "public-cloud host {cloud_host} outside a rewritable URL")
                    }
                    RefusalReason::CredentialParameter { parameter } => {
                        write!(f, "credential parameter {parameter:?}")
                    }
                    RefusalReason::UnmappedGuid { position } => {
                        write!(f, "unmapped GUID at byte {position}")
                    }
                }
            }
            Self::Unmapped { path, position } => {
                write!(f, "kept {path}: unmapped GUID at byte {position}")
            }
        }
    }
}

/// Every field an import dropped, rewrote or refused, in document order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportReport {
    entries: Vec<ImportEntry>,
    omitted: usize,
}

impl ImportReport {
    /// The entries, at most [`MAX_REPORT_ENTRIES`].
    pub fn entries(&self) -> &[ImportEntry] {
        &self.entries
    }

    /// Entries beyond [`MAX_REPORT_ENTRIES`], counted but not kept.
    pub fn omitted(&self) -> usize {
        self.omitted
    }

    /// Whether the import kept the document unchanged.
    pub fn is_unchanged(&self) -> bool {
        self.entries.is_empty() && self.omitted == 0
    }

    fn push(&mut self, entry: ImportEntry) {
        if self.entries.len() < MAX_REPORT_ENTRIES {
            self.entries.push(entry);
        } else {
            self.omitted = self.omitted.saturating_add(1);
        }
    }
}

impl fmt::Display for ImportReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for entry in &self.entries {
            writeln!(f, "{entry}")?;
        }
        if self.omitted > 0 {
            writeln!(f, "{} more changes not listed", self.omitted)?;
        }
        Ok(())
    }
}

/// A seed parsed through an import, with its report. The product applies
/// the seed with [`apply_all`](crate::apply_all) as usual and returns both
/// reports.
#[derive(Debug)]
pub struct Imported<T> {
    /// The product's schema, built from the fields that were kept.
    pub seed: T,
    /// What the import changed.
    pub report: ImportReport,
}

/// Imports a TOML document from outside this machine into the product
/// schema `T`.
///
/// Undeclared fields are dropped and declared secrets refused. In every
/// kept string, a credential parameter in a URL query or fragment or a
/// connection string is refused, real-cloud `http` and `https` URLs are
/// rewritten through the declaration's rewrites, any other mention of a
/// real-cloud host is refused, and GUIDs that are known foreign identifiers are mapped through
/// `ids`, generating new local GUIDs from `source`. A GUID is known when it
/// is in `ids` or is the whole value of a declared foreign-ID field anywhere in
/// the document; other GUIDs are reported or refused as the declaration says.
/// Each change is reported. The caller saves `ids` after a successful
/// import.
///
/// # Errors
///
/// Returns [`ImportError::Seed`] for invalid TOML or a schema mismatch, and
/// [`ImportError::Ids`] when `ids` is full.
pub fn import_seed_str<T: DeserializeOwned>(
    text: &str,
    declaration: &ImportDeclaration,
    ids: &mut IdMap,
    source: &mut dyn IdSource,
) -> Result<Imported<T>, ImportError> {
    let mut table: Table = parse_seed_str(text)?;
    let mut known = BTreeSet::new();
    let mut path = FieldPath::default();
    for (key, value) in &table {
        path.push(PathSegment::Key(key.clone()));
        collect_known(declaration, value, &mut path, false, &mut known);
        path.pop();
    }
    let mut walker = Walker {
        declaration,
        ids,
        source,
        known,
        report: ImportReport::default(),
        path,
    };
    walker.table(&mut table, false)?;
    let seed = Value::Table(table)
        .try_into()
        .map_err(|_| SeedError::Schema)?;
    Ok(Imported {
        seed,
        report: walker.report,
    })
}

/// Reads a seed file of at most `max_bytes` and imports it as
/// [`import_seed_str`] does. Does blocking file I/O.
///
/// # Errors
///
/// As [`import_seed_str`], and [`ImportError::Seed`] when the file can't be
/// read, is too large or is not UTF-8.
pub fn import_seed_file<T: DeserializeOwned>(
    path: &Path,
    max_bytes: u64,
    declaration: &ImportDeclaration,
    ids: &mut IdMap,
    source: &mut dyn IdSource,
) -> Result<Imported<T>, ImportError> {
    import_seed_str(
        &read_bounded_text(path, max_bytes)?,
        declaration,
        ids,
        source,
    )
}

/// Adds the GUID of every declared foreign-ID field beneath `value` to `known`.
fn collect_known(
    declaration: &ImportDeclaration,
    value: &Value,
    path: &mut FieldPath,
    beneath_modelled: bool,
    known: &mut BTreeSet<String>,
) {
    let beneath = match declaration.role(path.segments(), beneath_modelled) {
        FieldRole::Secret | FieldRole::Unknown => return,
        FieldRole::Ancestor => false,
        FieldRole::ForeignId => {
            if let Value::String(text) = value {
                known.extend(whole_guid(text));
                return;
            }
            true
        }
        FieldRole::Modelled => true,
    };
    match value {
        Value::Table(table) => {
            for (key, child) in table {
                path.push(PathSegment::Key(key.clone()));
                collect_known(declaration, child, path, beneath, known);
                path.pop();
            }
        }
        Value::Array(items) => {
            for (index, child) in items.iter().enumerate() {
                path.push(PathSegment::Index(index));
                collect_known(declaration, child, path, beneath, known);
                path.pop();
            }
        }
        _ => {}
    }
}

struct Walker<'a> {
    declaration: &'a ImportDeclaration,
    ids: &'a mut IdMap,
    source: &'a mut dyn IdSource,
    known: BTreeSet<String>,
    report: ImportReport,
    path: FieldPath,
}

impl Walker<'_> {
    fn table(&mut self, table: &mut Table, beneath_modelled: bool) -> Result<(), IdMapError> {
        let keys: Vec<String> = table.keys().cloned().collect();
        for key in keys {
            self.path.push(PathSegment::Key(key.clone()));
            let keep = match table.get_mut(&key) {
                Some(value) => self.value(value, beneath_modelled)?,
                None => true,
            };
            if !keep {
                table.remove(&key);
            }
            self.path.pop();
        }
        Ok(())
    }

    fn array(&mut self, items: &mut Vec<Value>, beneath_modelled: bool) -> Result<(), IdMapError> {
        for (index, mut item) in std::mem::take(items).into_iter().enumerate() {
            self.path.push(PathSegment::Index(index));
            let keep = self.value(&mut item, beneath_modelled)?;
            self.path.pop();
            if keep {
                items.push(item);
            }
        }
        Ok(())
    }

    /// Imports one value in place and returns whether to keep it.
    fn value(&mut self, value: &mut Value, beneath_modelled: bool) -> Result<bool, IdMapError> {
        match self
            .declaration
            .role(self.path.segments(), beneath_modelled)
        {
            FieldRole::Secret => {
                self.refuse(RefusalReason::SecretValue);
                Ok(false)
            }
            FieldRole::Unknown => {
                self.drop_field(DropReason::NotModelled);
                Ok(false)
            }
            FieldRole::Ancestor => match value {
                Value::Table(table) => self.table(table, false).map(|()| true),
                Value::Array(items) => self.array(items, false).map(|()| true),
                _ => {
                    self.drop_field(DropReason::UnexpectedShape);
                    Ok(false)
                }
            },
            FieldRole::ForeignId => match value {
                Value::String(text) => self.string(text, FieldRole::ForeignId),
                other => self.modelled(other),
            },
            FieldRole::Modelled => self.modelled(value),
        }
    }

    fn modelled(&mut self, value: &mut Value) -> Result<bool, IdMapError> {
        match value {
            Value::Table(table) => self.table(table, true).map(|()| true),
            Value::Array(items) => self.array(items, true).map(|()| true),
            Value::String(text) => self.string(text, FieldRole::Modelled),
            _ => Ok(true),
        }
    }

    /// Imports one kept string in place and returns whether to keep it. A
    /// refused string changes nothing in the ID map.
    fn string(&mut self, text: &mut String, role: FieldRole) -> Result<bool, IdMapError> {
        if let Some(parameter) = url_credential(text, self.declaration.secret_parameters()) {
            self.refuse(RefusalReason::CredentialParameter { parameter });
            return Ok(false);
        }
        let mut known = Vec::new();
        let mut unmapped = Vec::new();
        for (position, guid) in guids(text) {
            if self.ids.get(&guid).is_some() || self.known.contains(&guid) {
                known.push((position, guid));
            } else if !self.ids.is_local(&guid) {
                unmapped.push(position);
            }
        }
        let policy = self.declaration.guid_policy(self.path.segments(), role);
        if let (UnmappedGuids::Refuse, Some(&position)) = (policy, unmapped.first()) {
            self.refuse(RefusalReason::UnmappedGuid { position });
            return Ok(false);
        }
        let rewritten = match rewrite_urls(text, self.declaration.rewrites()) {
            Ok(rewritten) => rewritten,
            Err(refusal) => {
                self.url_refused(refusal);
                return Ok(false);
            }
        };
        let kept = rewritten.as_ref().map_or(text.as_str(), |(kept, _)| kept);
        if let Some(cloud_host) = cloud_host(kept) {
            self.refuse(RefusalReason::CloudHost { cloud_host });
            return Ok(false);
        }
        for (position, guid) in known {
            let (local, first_sight) = match self.ids.map(&guid, &mut *self.source, &self.known)? {
                Some(Mapped::Generated(local)) => (local, true),
                Some(Mapped::Reused(local)) => (local, false),
                Some(Mapped::AlreadyLocal) | None => continue,
            };
            text.replace_range(position..position + GUID_LEN, &local);
            self.rewritten(RewriteKind::ForeignId { first_sight }, local);
        }
        for position in unmapped {
            let path = self.path.clone();
            self.report.push(ImportEntry::Unmapped { path, position });
        }
        match rewrite_urls(text, self.declaration.rewrites()) {
            Ok(None) => {}
            Ok(Some((rewritten, rewrites))) => {
                *text = rewritten;
                for rewrite in rewrites {
                    self.rewritten(
                        RewriteKind::CloudUrl {
                            cloud_host: rewrite.cloud_host,
                        },
                        rewrite.local_origin,
                    );
                }
            }
            Err(refusal) => {
                self.url_refused(refusal);
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn url_refused(&mut self, refusal: UrlRefusal) {
        self.refuse(match refusal {
            UrlRefusal::Unmapped => RefusalReason::UnmappedCloudUrl,
            UrlRefusal::Credential => RefusalReason::CredentialInUrl,
        });
    }

    fn drop_field(&mut self, reason: DropReason) {
        let path = self.path.clone();
        self.report.push(ImportEntry::Dropped { path, reason });
    }

    fn refuse(&mut self, reason: RefusalReason) {
        let path = self.path.clone();
        self.report.push(ImportEntry::Refused { path, reason });
    }

    fn rewritten(&mut self, from: RewriteKind, to: String) {
        let path = self.path.clone();
        self.report.push(ImportEntry::Rewritten { path, from, to });
    }
}

/// An import failed.
#[derive(Debug)]
#[non_exhaustive]
pub enum ImportError {
    /// The document could not be read or does not fit the product schema.
    Seed(SeedError),
    /// The ID map could not take a new mapping.
    Ids(IdMapError),
}

impl From<SeedError> for ImportError {
    fn from(error: SeedError) -> Self {
        Self::Seed(error)
    }
}

impl From<IdMapError> for ImportError {
    fn from(error: IdMapError) -> Self {
        Self::Ids(error)
    }
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Seed(error) => error.fmt(f),
            Self::Ids(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for ImportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Seed(error) => Some(error),
            Self::Ids(error) => Some(error),
        }
    }
}

#[cfg(test)]
#[path = "import_tests.rs"]
mod tests;
