use super::*;
use crate::path::try_symlink;
use crate::test_dir::TestDir;
use crate::{SeedError, parse_seed_str};
use std::error::Error;
use std::fs;

type TestResult = Result<(), Box<dyn Error>>;

fn reader(dir: &TestDir) -> PayloadReader {
    PayloadReader::new(dir.path(), PayloadLimits::default())
}

fn small_limits() -> PayloadLimits {
    PayloadLimits {
        max_payload_bytes: 8,
        max_total_bytes: 16,
        max_payloads: 3,
    }
}

#[test]
fn inline_text_and_base64_become_bytes() -> TestResult {
    let dir = TestDir::new()?;
    let mut reader = reader(&dir);
    assert_eq!(
        reader.read(PayloadSource::Text("héllo".into()))?,
        "héllo".as_bytes()
    );
    assert_eq!(
        reader.read(PayloadSource::Base64("AP8Q".into()))?,
        [0x00, 0xff, 0x10]
    );
    assert_eq!(reader.read(PayloadSource::Base64(String::new()))?, b"");
    for invalid in ["AP8", "not base64!", "AP8Q===="] {
        assert!(
            matches!(
                reader.read(PayloadSource::Base64(invalid.into())),
                Err(PayloadError::InvalidBase64)
            ),
            "{invalid}"
        );
    }
    Ok(())
}

#[test]
fn exactly_one_source_field_is_required() -> TestResult {
    let some = |value: &str| Some(value.to_owned());
    assert_eq!(
        PayloadSource::from_fields(some("x"), None, None)?,
        PayloadSource::Text("x".into())
    );
    assert_eq!(
        PayloadSource::from_fields(None, None, some("a.bin"))?,
        PayloadSource::File("a.bin".into())
    );
    for (content, encoded, file) in [
        (None, None, None),
        (some("x"), some("eA=="), None),
        (some("x"), None, some("a.bin")),
        (None, some("eA=="), some("a.bin")),
    ] {
        assert!(matches!(
            PayloadSource::from_fields(content, encoded, file),
            Err(PayloadError::AmbiguousSource)
        ));
    }
    Ok(())
}

#[test]
fn payload_specs_parse_from_toml_and_reject_unknown_fields() -> TestResult {
    let spec: PayloadSpec = parse_seed_str("content_base64 = \"eA==\"")?;
    assert_eq!(spec.into_source()?, PayloadSource::Base64("eA==".into()));
    assert!(matches!(
        parse_seed_str::<PayloadSpec>("contents = \"typo\""),
        Err(SeedError::Toml { .. })
    ));
    Ok(())
}

#[test]
fn relative_files_load_from_beneath_the_seed_directory() -> TestResult {
    let dir = TestDir::new()?;
    dir.write("fixtures/nested/data.bin", b"payload")?;
    let mut reader = reader(&dir);
    let bytes = reader.read(PayloadSource::File("fixtures/nested/data.bin".into()))?;
    assert_eq!(bytes, b"payload");
    assert_eq!(reader.remaining_payloads(), 1023);
    Ok(())
}

#[test]
fn absolute_traversing_and_non_portable_paths_are_refused_before_io() -> TestResult {
    let dir = TestDir::new()?;
    dir.write("data.bin", b"x")?;
    let outside = TestDir::new()?;
    let outside_file = outside.write("secret.txt", b"secret")?;
    let absolute = outside_file.to_string_lossy().replace('\\', "/");
    let mut reader = reader(&dir);
    for path in [
        "",
        "../secret.txt",
        "fixtures/../data.bin",
        "./data.bin",
        "/etc/passwd",
        absolute.as_str(),
        "C:/Windows/win.ini",
        "C:\\Windows\\win.ini",
        "\\\\server\\share\\file",
        "dir/",
        "dir//data.bin",
        "NUL",
        "data.bin.",
    ] {
        let result = reader.read(PayloadSource::File(path.into()));
        assert!(
            matches!(result, Err(PayloadError::UnsafePath)),
            "{path:?}: {result:?}"
        );
    }
    assert_eq!(reader.remaining_payloads(), 1024, "refusals charge nothing");
    Ok(())
}

#[test]
fn missing_files_directories_and_file_parents_are_refused() -> TestResult {
    let dir = TestDir::new()?;
    dir.write("data.bin", b"x")?;
    fs::create_dir(dir.path().join("folder"))?;
    let mut reader = reader(&dir);
    assert!(matches!(
        reader.read(PayloadSource::File("missing.bin".into())),
        Err(PayloadError::Io(_))
    ));
    for path in ["folder", "data.bin/inner"] {
        let result = reader.read(PayloadSource::File(path.into()));
        assert!(
            matches!(result, Err(PayloadError::NotAFile)),
            "{path}: {result:?}"
        );
    }
    Ok(())
}

#[test]
fn links_are_refused_at_the_leaf_and_in_parent_components() -> TestResult {
    let dir = TestDir::new()?;
    let outside = TestDir::new()?;
    let target = outside.write("data", b"outside")?;
    let file_link = try_symlink(&target, &dir.path().join("linked-file"))?;
    let dir_link = try_symlink(outside.path(), &dir.path().join("linked-dir"))?;
    let cases = [(file_link, "linked-file"), (dir_link, "linked-dir/data")];
    if cases.iter().all(|(created, _)| created.is_none()) {
        eprintln!("skipping: this platform or user cannot create links");
        return Ok(());
    }
    let mut reader = reader(&dir);
    for (_, path) in cases.iter().filter(|(created, _)| created.is_some()) {
        let result = reader.read(PayloadSource::File((*path).into()));
        assert!(
            matches!(result, Err(PayloadError::Link)),
            "{path}: {result:?}"
        );
        eprintln!("refused link at {path}");
    }
    Ok(())
}

#[test]
fn binary_sources_are_bounded_individually_and_across_the_plan() -> TestResult {
    let dir = TestDir::new()?;
    let limits = PayloadLimits::default();
    let source = dir.write("bytes.bin", b"")?;
    let file = fs::OpenOptions::new().write(true).open(&source)?;
    let mut reader = reader(&dir);
    let load = |reader: &mut PayloadReader| reader.read(PayloadSource::File("bytes.bin".into()));
    file.set_len(u64::try_from(limits.max_payload_bytes)? + 1)?;
    assert!(matches!(
        load(&mut reader),
        Err(PayloadError::TooLarge { .. })
    ));
    file.set_len(u64::try_from(limits.max_payload_bytes)?)?;
    for _ in 0..4 {
        assert_eq!(load(&mut reader)?.len(), limits.max_payload_bytes);
    }
    drop(file);
    fs::write(&source, [0xff])?;
    assert!(matches!(
        load(&mut reader),
        Err(PayloadError::TooLarge { limit: 0 })
    ));
    Ok(())
}

#[test]
fn every_source_respects_the_remaining_budget() -> TestResult {
    let dir = TestDir::new()?;
    dir.write("eight.bin", b"12345678")?;
    dir.write("nine.bin", b"123456789")?;
    let mut reader = PayloadReader::new(dir.path(), small_limits());
    let nine = PayloadSource::File("nine.bin".into());
    assert!(matches!(
        reader.read(nine),
        Err(PayloadError::TooLarge { limit: 8 })
    ));
    assert!(matches!(
        reader.read(PayloadSource::Text("123456789".into())),
        Err(PayloadError::TooLarge { limit: 8 })
    ));
    assert!(matches!(
        reader.read(PayloadSource::Base64("MTIzNDU2Nzg5".into())),
        Err(PayloadError::TooLarge { limit: 8 })
    ));
    assert_eq!(
        reader.read(PayloadSource::Base64("MTIzNDU2Nzg=".into()))?,
        b"12345678"
    );
    assert_eq!(
        reader.read(PayloadSource::File("eight.bin".into()))?.len(),
        8
    );
    assert_eq!(reader.remaining_bytes(), 0);
    assert!(matches!(
        reader.read(PayloadSource::Text("x".into())),
        Err(PayloadError::TooLarge { limit: 0 })
    ));
    assert!(matches!(
        reader.charge(1),
        Err(PayloadError::TotalExceeded { limit: 16 })
    ));
    Ok(())
}

#[test]
fn zero_length_payloads_still_consume_an_entry() -> TestResult {
    let dir = TestDir::new()?;
    let mut reader = PayloadReader::new(dir.path(), small_limits());
    for _ in 0..3 {
        reader.read(PayloadSource::Text(String::new()))?;
    }
    assert!(matches!(
        reader.charge(0),
        Err(PayloadError::TooManyPayloads { limit: 3 })
    ));
    Ok(())
}
