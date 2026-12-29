//! Checks the root determinism policy against Clippy diagnostics from a fixture.

use std::{collections::BTreeSet, error::Error, path::Path, process::Command};

use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
struct Policy {
    disallowed_methods: Vec<Rule>,
    disallowed_types: Vec<Rule>,
}

#[derive(Deserialize)]
struct Rule {
    path: String,
}

#[derive(Deserialize)]
#[serde(tag = "reason", rename_all = "kebab-case")]
enum CargoMessage {
    CompilerMessage {
        message: Diagnostic,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct Diagnostic {
    code: Option<DiagnosticCode>,
    message: String,
    spans: Vec<Span>,
}

#[derive(Deserialize)]
struct DiagnosticCode {
    code: String,
}

#[derive(Deserialize)]
struct Span {
    file_name: String,
    line_start: usize,
    is_primary: bool,
}

#[test]
#[ignore = "requires a source checkout and Clippy; the CI lint phase runs it explicitly"]
fn every_disallowed_method_and_type_fires_once_in_the_fixture() -> Result<(), Box<dyn Error>> {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = manifest.join("../..");
    let fixture = manifest.join("tests/disallowed_methods_fixture");
    let source_path = Path::new("src/lib.rs");
    let source = std::fs::read_to_string(fixture.join(source_path))?;
    let expected_lines: BTreeSet<_> = source
        .lines()
        .enumerate()
        .filter_map(|(index, line)| line.ends_with("// lint").then_some(index + 1))
        .collect();

    let policy: Policy = toml::from_str(&std::fs::read_to_string(root.join("clippy.toml"))?)?;
    let mut expected = Vec::new();
    for (kind, rules) in [
        ("method", policy.disallowed_methods),
        ("type", policy.disallowed_types),
    ] {
        expected.extend(
            rules
                .into_iter()
                .map(|rule| format!("use of a disallowed {kind} `{}`", rule.path)),
        );
    }

    let mut clippy = Command::new(env!("CARGO"));
    clippy
        .current_dir(&fixture)
        .args(["clippy", "--locked", "--quiet", "--message-format=json"])
        .arg("--target-dir")
        .arg(Path::new(env!("CARGO_TARGET_TMPDIR")).join("disallowed_methods_fixture"))
        .env("CLIPPY_CONF_DIR", &root);
    // Coverage and compiler wrappers from the outer build must not affect the fixture.
    for inherited in [
        "RUSTFLAGS",
        "CARGO_ENCODED_RUSTFLAGS",
        "CARGO_BUILD_RUSTFLAGS",
        "RUSTC_WRAPPER",
        "RUSTC_WORKSPACE_WRAPPER",
        "CARGO_BUILD_RUSTC_WRAPPER",
        "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER",
    ] {
        clippy.env_remove(inherited);
    }
    let output = clippy.output()?;
    let stdout = std::str::from_utf8(&output.stdout)?;
    assert!(
        output.status.success(),
        "fixture Clippy failed ({}):\n{}\n{stdout}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );

    let mut actual = Vec::new();
    let mut actual_lines = BTreeSet::new();
    for line in stdout.lines() {
        let CargoMessage::CompilerMessage { message } = serde_json::from_str(line)? else {
            continue;
        };
        if !message.code.as_ref().is_some_and(|code| {
            matches!(
                code.code.as_str(),
                "clippy::disallowed_methods" | "clippy::disallowed_types"
            )
        }) {
            continue;
        }
        let primary = message
            .spans
            .iter()
            .find(|span| span.is_primary)
            .ok_or("disallowed API diagnostic has no primary span")?;
        assert!(Path::new(&primary.file_name).ends_with(source_path));
        assert!(
            actual_lines.insert(primary.line_start),
            "duplicate diagnostic at fixture line {}",
            primary.line_start
        );
        actual.push(message.message);
    }
    expected.sort_unstable();
    actual.sort_unstable();
    assert_eq!(
        actual, expected,
        "Clippy must flag each configured API once"
    );
    assert_eq!(
        actual_lines, expected_lines,
        "every fixture site marked // lint must be flagged exactly once"
    );
    Ok(())
}
