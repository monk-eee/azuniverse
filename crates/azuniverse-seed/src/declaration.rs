use std::fmt;

use crate::cloud::{UrlRewrite, UrlRewriteError};

/// Largest number of patterns one declaration may hold.
pub const MAX_DECLARED_FIELDS: usize = 1024;

/// One step of a path into a seed document.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PathSegment {
    /// A table key.
    Key(String),
    /// An array position in the source document.
    Index(usize),
}

/// Where a field sits in the source document, such as `records[2].url`.
///
/// Array positions are those of the source document, before anything was
/// dropped, so a person can find the field in the file they imported.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FieldPath(Vec<PathSegment>);

impl FieldPath {
    /// The segments from the document root.
    pub fn segments(&self) -> &[PathSegment] {
        &self.0
    }

    pub(crate) fn push(&mut self, segment: PathSegment) {
        self.0.push(segment);
    }

    pub(crate) fn pop(&mut self) {
        self.0.pop();
    }
}

impl fmt::Display for FieldPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (position, segment) in self.0.iter().enumerate() {
            match segment {
                PathSegment::Index(index) => write!(f, "[{index}]")?,
                PathSegment::Key(key) => {
                    if position > 0 {
                        f.write_str(".")?;
                    }
                    if bare_key(key) {
                        f.write_str(key)?;
                    } else {
                        write!(f, "{key:?}")?;
                    }
                }
            }
        }
        Ok(())
    }
}

fn bare_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PatternSegment {
    Key(String),
    AnyKey,
    AnyIndex,
}

/// A declared field: `.`-separated keys, `*` for any key, and `[]` after a
/// segment for any array element, such as `records[].payload.content` or
/// `metadata.*`. Declaring a table or array declares everything beneath it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FieldPattern(Vec<PatternSegment>);

impl FieldPattern {
    fn parse(text: &str) -> Result<Self, DeclarationError> {
        let invalid = || DeclarationError::InvalidPattern(text.to_owned());
        let mut segments = Vec::new();
        for part in text.split('.') {
            let mut name = part;
            let mut arrays = 0_usize;
            while let Some(stripped) = name.strip_suffix("[]") {
                name = stripped;
                arrays += 1;
            }
            segments.push(match name {
                "*" => PatternSegment::AnyKey,
                _ if bare_key(name) => PatternSegment::Key(name.to_owned()),
                _ => return Err(invalid()),
            });
            segments.extend(std::iter::repeat_n(PatternSegment::AnyIndex, arrays));
        }
        Ok(Self(segments))
    }

    /// Whether the first `path.len()` segments of the pattern match `path`.
    fn matches_start(&self, path: &[PathSegment]) -> bool {
        path.len() <= self.0.len()
            && self.0.iter().zip(path).all(|(pattern, segment)| {
                matches!(
                    (pattern, segment),
                    (PatternSegment::AnyKey, PathSegment::Key(_))
                        | (PatternSegment::AnyIndex, PathSegment::Index(_))
                ) || matches!((pattern, segment), (PatternSegment::Key(a), PathSegment::Key(b)) if a == b)
            })
    }

    fn matches(&self, path: &[PathSegment]) -> bool {
        path.len() == self.0.len() && self.matches_start(path)
    }

    fn covers(&self, path: &[PathSegment]) -> bool {
        path.len() >= self.0.len() && self.matches_start(&path[..self.0.len()])
    }
}

/// How the import treats one field, decided by the product's declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FieldRole {
    /// A declared secret: its value is refused.
    Secret,
    /// A declared foreign identifier: a GUID is mapped to a local one.
    ForeignId,
    /// Declared, or beneath a declared field: kept.
    Modelled,
    /// Above a declared field: kept, and its children are checked.
    Ancestor,
    /// Not declared: dropped.
    Unknown,
}

/// What an import does with a GUID-shaped substring of a string field that
/// is not a known foreign identifier: not in the [`IdMap`](crate::IdMap) and
/// not the whole value of a declared foreign-ID field in the same document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UnmappedGuids {
    /// Refuse the field. The default for declared foreign-ID fields.
    Refuse,
    /// Keep the field and report where the GUID is. The default for other
    /// fields.
    Report,
}

/// Longest secret query parameter name a declaration accepts.
pub const MAX_PARAMETER_NAME_LEN: usize = 64;

/// The fields a product models, and which of them hold secrets or foreign
/// identifiers. The platform knows paths only, never what they mean.
#[derive(Debug, Clone, Default)]
pub struct ImportDeclaration {
    modelled: Vec<FieldPattern>,
    secrets: Vec<FieldPattern>,
    foreign_ids: Vec<FieldPattern>,
    rewrites: Vec<UrlRewrite>,
    secret_parameters: Vec<String>,
    guid_policies: Vec<(FieldPattern, UnmappedGuids)>,
}

impl ImportDeclaration {
    /// An empty declaration, under which every field is dropped.
    pub fn new() -> Self {
        Self::default()
    }

    /// Declares a field the product models. Strings in it, and beneath it,
    /// have real-cloud URLs rewritten.
    ///
    /// # Errors
    ///
    /// Returns [`DeclarationError`] for an invalid pattern or too many.
    pub fn modelled(mut self, pattern: &str) -> Result<Self, DeclarationError> {
        let pattern = self.checked(pattern)?;
        self.modelled.push(pattern);
        Ok(self)
    }

    /// Declares a field that holds a secret. An import refuses its value and
    /// reports the refusal without the value.
    ///
    /// # Errors
    ///
    /// Returns [`DeclarationError`] for an invalid pattern or too many.
    pub fn secret(mut self, pattern: &str) -> Result<Self, DeclarationError> {
        let pattern = self.checked(pattern)?;
        self.secrets.push(pattern);
        Ok(self)
    }

    /// Declares a modelled field whose value, when it is a GUID, identifies
    /// something outside this machine, such as a tenant. The import maps it
    /// through an [`IdMap`](crate::IdMap).
    ///
    /// # Errors
    ///
    /// Returns [`DeclarationError`] for an invalid pattern or too many.
    pub fn foreign_id(mut self, pattern: &str) -> Result<Self, DeclarationError> {
        let pattern = self.checked(pattern)?;
        self.foreign_ids.push(pattern);
        Ok(self)
    }

    /// Maps a public-cloud host to a local origin for URLs in modelled fields.
    ///
    /// # Errors
    ///
    /// Returns [`DeclarationError::DuplicateRewrite`] when the host already
    /// has a mapping, or [`DeclarationError::TooMany`].
    pub fn rewrite(mut self, rewrite: UrlRewrite) -> Result<Self, DeclarationError> {
        if self.rewrites.len() >= MAX_DECLARED_FIELDS {
            return Err(DeclarationError::TooMany);
        }
        if self
            .rewrites
            .iter()
            .any(|known| known.cloud_host() == rewrite.cloud_host())
        {
            return Err(DeclarationError::DuplicateRewrite(rewrite.cloud_host()));
        }
        self.rewrites.push(rewrite);
        Ok(self)
    }

    /// Declares a parameter name that carries a secret in a URL query or
    /// fragment or a connection string, in addition to the platform's list.
    /// A string that has it is refused. Names compare without regard to case.
    ///
    /// # Errors
    ///
    /// Returns [`DeclarationError::InvalidParameter`] for a name that is
    /// empty, longer than [`MAX_PARAMETER_NAME_LEN`], or has characters other
    /// than ASCII letters, digits, `-`, `_` and `.`, or
    /// [`DeclarationError::TooMany`].
    pub fn secret_parameter(mut self, name: &str) -> Result<Self, DeclarationError> {
        if self.secret_parameters.len() >= MAX_DECLARED_FIELDS {
            return Err(DeclarationError::TooMany);
        }
        if name.is_empty()
            || name.len() > MAX_PARAMETER_NAME_LEN
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        {
            return Err(DeclarationError::InvalidParameter(name.to_owned()));
        }
        self.secret_parameters.push(name.to_ascii_lowercase());
        Ok(self)
    }

    /// Sets what an import does with unknown GUIDs inside strings in the
    /// fields `pattern` covers. The last covering pattern wins.
    ///
    /// # Errors
    ///
    /// Returns [`DeclarationError`] for an invalid pattern or too many.
    pub fn unmapped_guids(
        mut self,
        pattern: &str,
        policy: UnmappedGuids,
    ) -> Result<Self, DeclarationError> {
        let pattern = self.checked(pattern)?;
        self.guid_policies.push((pattern, policy));
        Ok(self)
    }

    pub(crate) fn rewrites(&self) -> &[UrlRewrite] {
        &self.rewrites
    }

    pub(crate) fn secret_parameters(&self) -> &[String] {
        &self.secret_parameters
    }

    pub(crate) fn guid_policy(&self, path: &[PathSegment], role: FieldRole) -> UnmappedGuids {
        self.guid_policies
            .iter()
            .rev()
            .find(|(pattern, _)| pattern.covers(path))
            .map_or(
                if role == FieldRole::ForeignId {
                    UnmappedGuids::Refuse
                } else {
                    UnmappedGuids::Report
                },
                |(_, policy)| *policy,
            )
    }

    fn checked(&self, pattern: &str) -> Result<FieldPattern, DeclarationError> {
        let count = self.modelled.len()
            + self.secrets.len()
            + self.foreign_ids.len()
            + self.guid_policies.len();
        if count >= MAX_DECLARED_FIELDS {
            return Err(DeclarationError::TooMany);
        }
        FieldPattern::parse(pattern)
    }

    pub(crate) fn role(&self, path: &[PathSegment], beneath_modelled: bool) -> FieldRole {
        if self.secrets.iter().any(|pattern| pattern.matches(path)) {
            FieldRole::Secret
        } else if self.foreign_ids.iter().any(|pattern| pattern.matches(path)) {
            FieldRole::ForeignId
        } else if beneath_modelled || self.modelled.iter().any(|pattern| pattern.covers(path)) {
            FieldRole::Modelled
        } else if self
            .modelled
            .iter()
            .chain(&self.secrets)
            .chain(&self.foreign_ids)
            .any(|pattern| pattern.0.len() > path.len() && pattern.matches_start(path))
        {
            FieldRole::Ancestor
        } else {
            FieldRole::Unknown
        }
    }
}

/// A declaration was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum DeclarationError {
    /// A pattern is empty, has an empty segment, or a key with characters
    /// other than ASCII letters, digits, `_` and `-`.
    InvalidPattern(String),
    /// The declaration exceeds [`MAX_DECLARED_FIELDS`].
    TooMany,
    /// A secret parameter name is empty, too long, or has other characters
    /// than ASCII letters, digits, `-`, `_` and `.`.
    InvalidParameter(String),
    /// Two rewrites name the same public-cloud host.
    DuplicateRewrite(&'static str),
    /// A rewrite was refused.
    Rewrite(UrlRewriteError),
}

impl From<UrlRewriteError> for DeclarationError {
    fn from(error: UrlRewriteError) -> Self {
        Self::Rewrite(error)
    }
}

impl fmt::Display for DeclarationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPattern(pattern) => write!(f, "invalid import field pattern {pattern:?}"),
            Self::TooMany => write!(
                f,
                "an import declaration holds at most {MAX_DECLARED_FIELDS} field patterns, {MAX_DECLARED_FIELDS} rewrites and {MAX_DECLARED_FIELDS} secret parameters"
            ),
            Self::InvalidParameter(name) => write!(f, "invalid secret parameter name {name:?}"),
            Self::DuplicateRewrite(host) => write!(f, "{host} already has a local rewrite"),
            Self::Rewrite(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for DeclarationError {}
