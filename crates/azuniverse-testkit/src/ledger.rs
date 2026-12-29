//! Operation coverage ledgers generated from code and tests (ADR-0024).
//!
//! A ledger joins three inputs: the pinned operations of one service, the
//! operation IDs a product's routes register, and `// covers: <service>
//! <operation>` markers before tests. Nothing in it is graded by hand.

use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    fmt,
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

/// The largest pinned-operation list or test source a ledger reads.
pub const MAX_LEDGER_INPUT_BYTES: usize = 4 * 1024 * 1024;

const MARKER: &str = "// covers:";

/// The operations of one service at a pinned specification revision.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PinnedOperations {
    pub service: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spec: Option<PinnedSpec>,
    pub operations: Vec<PinnedOperation>,
}

/// Where the pinned operations come from.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PinnedSpec {
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_version: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PinnedOperation {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

impl PinnedOperations {
    /// Parses and checks a pinned list: a service name and unique operation IDs.
    pub fn from_json(json: &[u8]) -> Result<Self, LedgerError> {
        if json.len() > MAX_LEDGER_INPUT_BYTES {
            return Err(LedgerError::TooLarge(None));
        }
        let pinned: Self =
            serde_json::from_slice(json).map_err(|e| LedgerError::Pinned(e.to_string()))?;
        drop(pinned.by_id()?);
        Ok(pinned)
    }

    fn by_id(&self) -> Result<BTreeMap<&str, &PinnedOperation>, LedgerError> {
        if !is_name(&self.service) {
            return Err(LedgerError::Pinned(format!(
                "service '{}' is not a name",
                self.service
            )));
        }
        let mut known = BTreeMap::new();
        for operation in &self.operations {
            if !is_name(&operation.id) {
                return Err(LedgerError::Pinned(format!(
                    "operation '{}' is not a name",
                    operation.id
                )));
            }
            if known.insert(operation.id.as_str(), operation).is_some() {
                return Err(LedgerError::Pinned(format!(
                    "operation '{}' is listed twice",
                    operation.id
                )));
            }
        }
        Ok(known)
    }
}

/// A `// covers: <service> <operation>` comment before a test.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct CoverMarker {
    pub service: String,
    pub operation: String,
    /// The test source, relative to the scanned folder, with `/` separators.
    pub file: String,
    pub line: usize,
}

impl CoverMarker {
    fn place(&self) -> String {
        format!("{}:{}", self.file, self.line)
    }
}

/// Reads the markers in one test source called `file`.
///
/// A marker line is `// covers: <service> <operation>`. Comments and
/// attributes may follow it, then the test function. One attribute must
/// name a test, such as `#[test]` or `#[tokio::test]`, and none may be
/// `#[ignore]`, because a test run skips that test.
pub fn scan_markers(source: &str, file: &str) -> Result<Vec<CoverMarker>, LedgerError> {
    if source.len() > MAX_LEDGER_INPUT_BYTES {
        return Err(LedgerError::TooLarge(Some(PathBuf::from(file))));
    }
    let lines: Vec<&str> = source.lines().map(str::trim).collect();
    let mut markers = Vec::new();
    let mut context = SourceContext::Code;
    for (index, line) in lines.iter().enumerate() {
        let marker = if matches!(context, SourceContext::Code) {
            line.strip_prefix(MARKER)
        } else {
            None
        };
        context.advance(line);
        let Some(rest) = marker else {
            continue;
        };
        let place = format!("{file}:{}", index + 1);
        let words: Vec<&str> = rest.split_whitespace().collect();
        let [service, operation] = words[..] else {
            return Err(LedgerError::Marker(
                place,
                "write `// covers: <service> <operation>`".to_owned(),
            ));
        };
        check_marks_a_test(&lines[index + 1..]).map_err(|why| LedgerError::Marker(place, why))?;
        markers.push(CoverMarker {
            service: service.to_owned(),
            operation: operation.to_owned(),
            file: file.to_owned(),
            line: index + 1,
        });
    }
    Ok(markers)
}

// Only find line comments in Rust code, not examples inside literals or
// nested block comments. The test attributes still use the line convention.
enum SourceContext {
    Code,
    BlockComment(usize),
    Quoted,
    Raw(usize),
}

impl SourceContext {
    fn advance(&mut self, line: &str) {
        let bytes = line.as_bytes();
        let mut index = 0;
        while let Some(&byte) = bytes.get(index) {
            let tail = &bytes[index..];
            index += match self {
                Self::Code => match tail {
                    [b'/', b'/', ..] => return,
                    [b'/', b'*', ..] => {
                        *self = Self::BlockComment(1);
                        2
                    }
                    [b'"', ..] => {
                        *self = Self::Quoted;
                        1
                    }
                    [b'\'', ..] => 1 + character_tail_len(&line[index + 1..]),
                    [b'r', rest @ ..] => {
                        let hashes = rest.iter().take_while(|b| **b == b'#').count();
                        if rest.get(hashes) == Some(&b'"') {
                            *self = Self::Raw(hashes);
                            hashes + 2
                        } else {
                            1
                        }
                    }
                    _ => 1,
                },
                Self::BlockComment(depth) if tail.starts_with(b"/*") => {
                    *depth += 1;
                    2
                }
                Self::BlockComment(depth) if tail.starts_with(b"*/") => {
                    *depth -= 1;
                    if *depth == 0 {
                        *self = Self::Code;
                    }
                    2
                }
                Self::Quoted if byte == b'\\' => 2,
                Self::Quoted if byte == b'"' => {
                    *self = Self::Code;
                    1
                }
                Self::Raw(hashes)
                    if byte == b'"'
                        && tail
                            .get(1..1 + *hashes)
                            .is_some_and(|end| end.iter().all(|b| *b == b'#')) =>
                {
                    let width = 1 + *hashes;
                    *self = Self::Code;
                    width
                }
                _ => 1,
            };
        }
    }
}

fn character_tail_len(tail: &str) -> usize {
    let mut chars = tail.chars();
    let width = match chars.next() {
        Some('\\') => match chars.next() {
            Some('u') => tail.find('}').map_or(0, |end| end + 1),
            Some('x') => 4,
            Some(c) => 1 + c.len_utf8(),
            None => 0,
        },
        Some(c) => c.len_utf8(),
        None => 0,
    };
    if width > 0 && tail.as_bytes().get(width) == Some(&b'\'') {
        width + 1
    } else {
        0
    }
}

fn check_marks_a_test(after: &[&str]) -> Result<(), String> {
    let mut test = false;
    for line in after {
        if line.starts_with("//") {
            continue;
        }
        if line.starts_with("#[") {
            if line.starts_with("#[ignore") {
                return Err("the test it marks is ignored".to_owned());
            }
            if line.starts_with("#[cfg_attr(")
                && line
                    .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                    .any(|word| word == "ignore")
            {
                return Err("the test it marks is ignored in some builds".to_owned());
            }
            let name = line.trim_start_matches("#[");
            let name = name.split(['(', ']']).next().unwrap_or_default();
            test |= name == "test" || name.ends_with("::test");
            continue;
        }
        let item = ["pub(crate) ", "pub ", "async "]
            .iter()
            .fold(*line, |item, prefix| item.trim_start_matches(prefix));
        if item.starts_with("fn ") && test {
            return Ok(());
        }
        break;
    }
    Err("no test function follows it".to_owned())
}

/// Reads the markers in every `.rs` file under `root`, in path order.
///
/// This reads files, so call it from a test or a tool, not an async task.
pub fn scan_marker_dir(root: &Path) -> Result<Vec<CoverMarker>, LedgerError> {
    let mut files = Vec::new();
    collect_rust_files(root, &mut files)?;
    files.sort();
    let mut markers = Vec::new();
    for path in files {
        let relative = path.strip_prefix(root).unwrap_or(&path);
        let name = relative
            .components()
            .map(|part| part.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        let mut bytes = Vec::new();
        File::open(&path)
            .and_then(|file| {
                file.take(MAX_LEDGER_INPUT_BYTES as u64 + 1)
                    .read_to_end(&mut bytes)
            })
            .map_err(|e| LedgerError::Io(path.clone(), e.to_string()))?;
        if bytes.len() > MAX_LEDGER_INPUT_BYTES {
            return Err(LedgerError::TooLarge(Some(path)));
        }
        let source = std::str::from_utf8(&bytes)
            .map_err(|e| LedgerError::Io(path.clone(), e.to_string()))?;
        markers.extend(scan_markers(source, &name)?);
    }
    Ok(markers)
}

fn collect_rust_files(dir: &Path, files: &mut Vec<PathBuf>) -> Result<(), LedgerError> {
    let entries =
        std::fs::read_dir(dir).map_err(|e| LedgerError::Io(dir.to_owned(), e.to_string()))?;
    for entry in entries {
        let entry = entry.map_err(|e| LedgerError::Io(dir.to_owned(), e.to_string()))?;
        let kind = entry
            .file_type()
            .map_err(|e| LedgerError::Io(entry.path(), e.to_string()))?;
        let path = entry.path();
        if kind.is_dir() {
            collect_rust_files(&path, files)?;
        } else if kind.is_file() && path.extension().is_some_and(|ext| ext == "rs") {
            files.push(path);
        }
    }
    Ok(())
}

/// Why a ledger can't be built. Each names the operation or marker at fault.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LedgerError {
    Pinned(String),
    /// The product's operation table has an entry for another service.
    OtherService {
        service: String,
        operation: String,
    },
    /// The product's operation table lists an operation twice.
    RegisteredTwice(String),
    /// The product registers an operation the pinned list doesn't have.
    NotPinned(String),
    /// A marker names an operation that isn't pinned, or one the product
    /// doesn't register.
    MarkerNotRegistered {
        place: String,
        operation: String,
    },
    Marker(String, String),
    TooLarge(Option<PathBuf>),
    Io(PathBuf, String),
}

impl fmt::Display for LedgerError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pinned(why) => write!(out, "pinned operations: {why}"),
            Self::OtherService { service, operation } => write!(
                out,
                "the operation table has '{service} {operation}', which belongs to another service"
            ),
            Self::RegisteredTwice(operation) => {
                write!(out, "the operation table lists '{operation}' twice")
            }
            Self::NotPinned(operation) => write!(
                out,
                "a route registers '{operation}', which the pinned operations don't list"
            ),
            Self::MarkerNotRegistered { place, operation } => write!(
                out,
                "{place} covers '{operation}', which no route registers"
            ),
            Self::Marker(place, why) => write!(out, "{place}: {why}"),
            Self::TooLarge(Some(path)) => write!(
                out,
                "{} is larger than {MAX_LEDGER_INPUT_BYTES} bytes",
                path.display()
            ),
            Self::TooLarge(None) => {
                write!(out, "input is larger than {MAX_LEDGER_INPUT_BYTES} bytes")
            }
            Self::Io(path, why) => write!(out, "{}: {why}", path.display()),
        }
    }
}

impl Error for LedgerError {}

/// Whether [`Ledger::sync`] only reports stale ledger files or also rewrites them.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LedgerSync {
    Check,
    Update,
}

/// Where one pinned operation stands.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum CoverageState {
    /// A route registers it and a marked test covers it.
    Covered,
    /// A route registers it, but no marked test covers it.
    Uncovered,
    /// No route registers it, so the product refuses it by name.
    Unsupported,
}

impl CoverageState {
    fn label(self) -> &'static str {
        match self {
            Self::Covered => "covered",
            Self::Uncovered => "uncovered",
            Self::Unsupported => "unsupported",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct LedgerRow {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub state: CoverageState,
    pub tests: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize)]
pub struct LedgerCounts {
    pub pinned: usize,
    pub implemented: usize,
    pub covered: usize,
    pub uncovered: usize,
    pub unsupported: usize,
}

/// One service's ledger, ordered by operation ID.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Ledger {
    pub service: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spec: Option<PinnedSpec>,
    pub counts: LedgerCounts,
    pub operations: Vec<LedgerRow>,
}

impl Ledger {
    /// Joins the inputs. `registered` is the product's operation table as
    /// `(service, operation)` pairs, such as each `OperationId`'s `service()`
    /// and `operation()`, so the ledger reads the same table the routes use.
    /// Markers for other services are ignored, so one test folder can serve
    /// several ledgers.
    pub fn build(
        pinned: &PinnedOperations,
        registered: &[(&str, &str)],
        markers: &[CoverMarker],
    ) -> Result<Self, LedgerError> {
        let known = pinned.by_id()?;
        let mut sorted: Vec<(&str, &str)> = registered.to_vec();
        sorted.sort_unstable();
        let mut ids = BTreeSet::new();
        for (service, operation) in sorted {
            if service != pinned.service {
                return Err(LedgerError::OtherService {
                    service: service.to_owned(),
                    operation: operation.to_owned(),
                });
            }
            if !known.contains_key(operation) {
                return Err(LedgerError::NotPinned(operation.to_owned()));
            }
            if !ids.insert(operation) {
                return Err(LedgerError::RegisteredTwice(operation.to_owned()));
            }
        }
        let registered = ids;
        let mut tests: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
        for marker in markers.iter().filter(|m| m.service == pinned.service) {
            if !registered.contains(marker.operation.as_str()) {
                return Err(LedgerError::MarkerNotRegistered {
                    place: marker.place(),
                    operation: marker.operation.clone(),
                });
            }
            tests
                .entry(marker.operation.as_str())
                .or_default()
                .insert(marker.place());
        }
        let mut counts = LedgerCounts {
            pinned: known.len(),
            implemented: registered.len(),
            ..LedgerCounts::default()
        };
        let operations = known
            .values()
            .map(|op| {
                let tests: Vec<String> = tests
                    .remove(op.id.as_str())
                    .map(|set| set.into_iter().collect())
                    .unwrap_or_default();
                let state = if !registered.contains(op.id.as_str()) {
                    counts.unsupported += 1;
                    CoverageState::Unsupported
                } else if tests.is_empty() {
                    counts.uncovered += 1;
                    CoverageState::Uncovered
                } else {
                    counts.covered += 1;
                    CoverageState::Covered
                };
                LedgerRow {
                    id: op.id.clone(),
                    method: op.method.clone(),
                    path: op.path.clone(),
                    state,
                    tests,
                }
            })
            .collect();
        Ok(Self {
            service: pinned.service.clone(),
            spec: pinned.spec.clone(),
            counts,
            operations,
        })
    }

    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        let mut json = serde_json::to_string_pretty(self)?;
        json.push('\n');
        Ok(json)
    }

    /// Compares this ledger with the checked-in Markdown and JSON files and
    /// returns the stale ones, in that order. A missing file is stale. With
    /// [`LedgerSync::Update`] it also rewrites them, so a test that asserts
    /// the result is empty fails once and then passes on the next run, and a
    /// CI run with a stale ledger fails.
    pub fn sync(
        &self,
        markdown: Option<&Path>,
        json: Option<&Path>,
        mode: LedgerSync,
    ) -> Result<Vec<PathBuf>, LedgerError> {
        let mut outputs = Vec::new();
        if let Some(path) = markdown {
            outputs.push((path, self.to_markdown()));
        }
        if let Some(path) = json {
            let text = self
                .to_json()
                .map_err(|e| LedgerError::Io(path.to_owned(), e.to_string()))?;
            outputs.push((path, text));
        }
        let mut stale = Vec::new();
        for (path, text) in outputs {
            let current = match std::fs::read_to_string(path) {
                Ok(current) => Some(current),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(LedgerError::Io(path.to_owned(), e.to_string())),
            };
            if current.is_some_and(|current| current.replace("\r\n", "\n") == text) {
                continue;
            }
            if mode == LedgerSync::Update {
                std::fs::write(path, &text)
                    .map_err(|e| LedgerError::Io(path.to_owned(), e.to_string()))?;
            }
            stale.push(path.to_owned());
        }
        Ok(stale)
    }

    pub fn to_markdown(&self) -> String {
        let mut out = Vec::new();
        // Writing to a Vec<u8> cannot fail.
        let _ = self.write_markdown(&mut out);
        String::from_utf8_lossy(&out).into_owned()
    }

    pub fn write_markdown(&self, mut out: impl Write) -> std::io::Result<()> {
        let LedgerCounts {
            pinned,
            implemented,
            covered,
            uncovered,
            unsupported,
        } = self.counts;
        writeln!(out, "# {} operations\n", cell(&self.service))?;
        writeln!(
            out,
            "<!-- Generated by azuniverse_testkit::Ledger from pinned operations, the product's operation table and `// covers:` markers. Do not edit. -->\n"
        )?;
        if let Some(spec) = &self.spec {
            let mut pin = cell(&spec.source);
            if let Some(revision) = &spec.revision {
                pin.push_str(&format!(" at `{}`", cell(revision)));
            }
            if let Some(version) = &spec.api_version {
                pin.push_str(&format!(", API version `{}`", cell(version)));
            }
            writeln!(out, "Pinned to {pin}.\n")?;
        }
        writeln!(
            out,
            "Implements {implemented} of {pinned} pinned operations: {covered} covered by a marked test, {uncovered} not covered. {unsupported} of {pinned} have no route and are unsupported.\n"
        )?;
        writeln!(out, "| Operation | Method | Path | State | Tests |")?;
        writeln!(out, "| --- | --- | --- | --- | --- |")?;
        for row in &self.operations {
            let tests = if row.tests.is_empty() {
                "-".to_owned()
            } else {
                row.tests
                    .iter()
                    .map(String::as_str)
                    .map(cell)
                    .collect::<Vec<_>>()
                    .join("<br>")
            };
            writeln!(
                out,
                "| {} | {} | {} | {} | {tests} |",
                cell(&row.id),
                row.method.as_deref().map_or("-".to_owned(), cell),
                row.path
                    .as_deref()
                    .map_or("-".to_owned(), |path| format!("`{}`", cell(path))),
                row.state.label(),
            )?;
        }
        Ok(())
    }
}

fn is_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

fn cell(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('|', "\\|")
        .replace('`', "'")
        .replace(['\r', '\n'], " ")
}
