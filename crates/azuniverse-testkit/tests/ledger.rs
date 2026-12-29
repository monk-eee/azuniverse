//! Ledgers come from pinned operations, the product's operation table and test
//! markers, and fail on anything that would let a hand-written claim through
//! (ADR-0024).

use std::{
    error::Error,
    path::{Path, PathBuf},
};

use azuniverse_testkit::{
    CoverMarker, CoverageState, Ledger, LedgerCounts, LedgerError, LedgerSync,
    MAX_LEDGER_INPUT_BYTES, PinnedOperations, scan_marker_dir, scan_markers,
};

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURES: &str = "tests/fixtures/ledger";

fn pinned() -> Result<PinnedOperations, Box<dyn Error>> {
    let json = std::fs::read(Path::new(FIXTURES).join("pinned.json"))?;
    Ok(PinnedOperations::from_json(&json)?)
}

fn markers() -> Result<Vec<CoverMarker>, Box<dyn Error>> {
    Ok(scan_marker_dir(&Path::new(FIXTURES).join("tests"))?)
}

const REGISTERED: [(&str, &str); 4] = [
    ("demo-vault", "SetSecret"),
    ("demo-vault", "GetSecret"),
    ("demo-vault", "DeleteSecret"),
    ("demo-vault", "GetSecrets"),
];

fn fixture_ledger() -> Result<Ledger, Box<dyn Error>> {
    Ok(Ledger::build(&pinned()?, &REGISTERED, &markers()?)?)
}

#[test]
fn each_pinned_operation_is_covered_uncovered_or_unsupported() -> TestResult {
    let ledger = Ledger::build(&pinned()?, &REGISTERED, &markers()?)?;

    assert_eq!(
        ledger.counts,
        LedgerCounts {
            pinned: 5,
            implemented: 4,
            covered: 3,
            uncovered: 1,
            unsupported: 1,
        }
    );
    let states: Vec<(&str, CoverageState, Vec<&str>)> = ledger
        .operations
        .iter()
        .map(|row| {
            let tests = row.tests.iter().map(String::as_str).collect();
            (row.id.as_str(), row.state, tests)
        })
        .collect();
    assert_eq!(
        states,
        [
            ("DeleteSecret", CoverageState::Uncovered, vec![]),
            (
                "GetSecret",
                CoverageState::Covered,
                vec!["http.rs:3", "http.rs:8"]
            ),
            ("GetSecrets", CoverageState::Covered, vec!["http.rs:9"]),
            ("PurgeDeletedSecret", CoverageState::Unsupported, vec![]),
            (
                "SetSecret",
                CoverageState::Covered,
                vec!["nested/more.rs:1"]
            ),
        ]
    );
    Ok(())
}

#[test]
fn input_order_does_not_change_the_ledger() -> TestResult {
    let pinned = pinned()?;
    let mut markers = markers()?;
    let first = Ledger::build(&pinned, &REGISTERED, &markers)?;
    markers.reverse();
    let mut registered = REGISTERED;
    registered.reverse();
    let mut shuffled = pinned.clone();
    shuffled.operations.reverse();
    let second = Ledger::build(&shuffled, &registered, &markers)?;

    assert_eq!(first.to_markdown(), second.to_markdown());
    assert_eq!(first.to_json()?, second.to_json()?);
    Ok(())
}

#[test]
fn a_route_for_an_operation_nobody_pinned_fails() -> TestResult {
    let error = Ledger::build(
        &pinned()?,
        &[("demo-vault", "GetSecret"), ("demo-vault", "Invented")],
        &[],
    );
    assert_eq!(error, Err(LedgerError::NotPinned("Invented".to_owned())));
    Ok(())
}

#[test]
fn a_table_with_a_repeat_or_another_service_fails() -> TestResult {
    let twice = Ledger::build(
        &pinned()?,
        &[("demo-vault", "GetSecret"), ("demo-vault", "GetSecret")],
        &[],
    );
    assert_eq!(
        twice,
        Err(LedgerError::RegisteredTwice("GetSecret".to_owned()))
    );
    let other = Ledger::build(&pinned()?, &[("demo-queue", "GetSecret")], &[]);
    assert_eq!(
        other.err().map(|e| e.to_string()).as_deref(),
        Some("the operation table has 'demo-queue GetSecret', which belongs to another service")
    );
    Ok(())
}

#[test]
fn a_marker_for_an_unregistered_operation_fails_and_names_it() -> TestResult {
    let error = Ledger::build(&pinned()?, &[("demo-vault", "GetSecret")], &markers()?);
    let Err(error) = error else {
        return Err("a marker for an unregistered operation was accepted".into());
    };
    assert_eq!(
        error.to_string(),
        "http.rs:9 covers 'GetSecrets', which no route registers"
    );
    Ok(())
}

#[test]
fn markers_must_mark_a_test_that_runs() {
    let cases = [
        ("// covers: s Op\n#[ignore]\n#[test]\nfn t() {}", "ignored"),
        (
            "// covers: s Op\n#[test]\n#[ignore = \"slow\"]\nfn t() {}",
            "ignored",
        ),
        (
            "// covers: s Op\n#[test]\n#[cfg_attr(miri, ignore)]\nfn t() {}",
            "ignored in some builds",
        ),
        ("// covers: s Op\nfn helper() {}", "no test function"),
        ("// covers: s Op\n\n#[test]\nfn t() {}", "no test function"),
        ("// covers: s Op\n#[test]\nstruct Nope;", "no test function"),
        (
            "// covers: s\n#[test]\nfn t() {}",
            "covers: <service> <operation>",
        ),
        (
            "// covers: s Op Extra\n#[test]\nfn t() {}",
            "covers: <service> <operation>",
        ),
        ("// covers: s Op", "no test function"),
    ];
    for (source, why) in cases {
        let error = scan_markers(source, "x.rs").err().map(|e| e.to_string());
        assert!(
            error
                .as_deref()
                .is_some_and(|e| e.starts_with("x.rs:1:") && e.contains(why)),
            "{source:?} gave {error:?}"
        );
    }
}

#[test]
fn only_actual_marker_comments_count() -> TestResult {
    let source = r###"
let s = "// covers: s Inline";
foo(); // covers: s Trailing
let raw = r#"
// covers: s Raw
#[test]
fn raw_example() {}
"#;
let cooked = "
// covers: s Cooked
#[test]
fn cooked_example() {}
";
/* outside
/* inside */
// covers: s Block
#[test]
fn block_example() {}
*/
let quote = '"';
// covers: s Real
#[test]
fn real_test() {}
"###;
    let markers = scan_markers(source, "x.rs")?;
    assert_eq!(markers.len(), 1);
    assert_eq!(markers[0].operation, "Real");
    Ok(())
}

#[test]
fn test_source_limit_is_inclusive() -> TestResult {
    let mut source = " ".repeat(MAX_LEDGER_INPUT_BYTES);
    assert!(scan_markers(&source, "boundary.rs")?.is_empty());
    source.push(' ');
    assert_eq!(
        scan_markers(&source, "boundary.rs"),
        Err(LedgerError::TooLarge(Some(PathBuf::from("boundary.rs"))))
    );
    Ok(())
}

#[test]
fn pinned_lists_need_unique_named_operations() {
    for (json, why) in [
        (
            r#"{"service":"s","operations":[{"id":"A"},{"id":"A"}]}"#,
            "listed twice",
        ),
        (
            r#"{"service":"s","operations":[{"id":"A B"}]}"#,
            "not a name",
        ),
        (r#"{"service":"","operations":[]}"#, "not a name"),
        (
            r#"{"service":"s","operations":[],"extra":1}"#,
            "unknown field",
        ),
    ] {
        let error = PinnedOperations::from_json(json.as_bytes())
            .err()
            .map(|e| e.to_string());
        assert!(
            error.as_deref().is_some_and(|e| e.contains(why)),
            "{json} gave {error:?}"
        );
    }
}

#[test]
fn building_rejects_duplicate_ids_in_a_structured_pin() -> TestResult {
    let mut pinned = pinned()?;
    pinned.operations.push(pinned.operations[0].clone());
    let error = Ledger::build(&pinned, &REGISTERED, &[]).err();
    assert!(matches!(error, Some(LedgerError::Pinned(why)) if why.contains("listed twice")));
    Ok(())
}

#[test]
fn the_checked_in_fixture_ledgers_are_current() -> TestResult {
    let stale = fixture_ledger()?.sync(
        Some(&Path::new(FIXTURES).join("LEDGER.md")),
        Some(&Path::new(FIXTURES).join("ledger.json")),
        LedgerSync::Update,
    )?;
    assert!(
        stale.is_empty(),
        "rewrote {stale:?}; review and commit them"
    );
    Ok(())
}

#[test]
fn a_stale_or_missing_ledger_is_reported_and_rewritten_only_on_update() -> TestResult {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("ledger-sync");
    std::fs::create_dir_all(&dir)?;
    let markdown = dir.join("LEDGER.md");
    let json = dir.join("ledger.json");
    std::fs::write(&markdown, "# hand-graded\n")?;
    let _ = std::fs::remove_file(&json);
    let ledger = fixture_ledger()?;

    let checked = ledger.sync(Some(&markdown), Some(&json), LedgerSync::Check)?;
    assert_eq!(checked, [markdown.clone(), json.clone()]);
    assert_eq!(std::fs::read_to_string(&markdown)?, "# hand-graded\n");
    assert!(!json.exists());

    let updated = ledger.sync(Some(&markdown), Some(&json), LedgerSync::Update)?;
    assert_eq!(updated, checked);
    assert_eq!(std::fs::read_to_string(&markdown)?, ledger.to_markdown());
    assert_eq!(std::fs::read_to_string(&json)?, ledger.to_json()?);

    std::fs::write(&markdown, ledger.to_markdown().replace('\n', "\r\n"))?;
    assert!(
        ledger
            .sync(Some(&markdown), Some(&json), LedgerSync::Check)?
            .is_empty()
    );
    Ok(())
}
