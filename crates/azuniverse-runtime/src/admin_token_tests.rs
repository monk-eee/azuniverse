use std::error::Error;

use hyper::header::{AUTHORIZATION, HeaderMap, WWW_AUTHENTICATE};

use super::*;

type TestResult = Result<(), Box<dyn Error>>;

const TOKEN: &str = "azadm_0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn auth() -> Result<AdminAuth, Box<dyn Error>> {
    Ok(AdminAuth::new("az-demo", AdminToken::parse(TOKEN)?))
}

fn headers(values: &[&str]) -> Result<HeaderMap, Box<dyn Error>> {
    let mut map = HeaderMap::new();
    for value in values {
        map.append(AUTHORIZATION, value.parse()?);
    }
    Ok(map)
}

#[test]
fn a_generated_token_has_256_random_bits_and_the_prefix() -> TestResult {
    let first = AdminToken::generate()?;
    let second = AdminToken::generate()?;
    let hex = first
        .expose()
        .strip_prefix(ADMIN_TOKEN_PREFIX)
        .ok_or("no prefix")?;
    assert_eq!(hex.len(), 64);
    assert!(
        hex.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    );
    assert_ne!(first, second);
    assert_eq!(AdminToken::parse(first.expose())?, first);
    Ok(())
}

#[test]
fn a_chosen_token_needs_32_to_512_visible_characters() {
    assert!(AdminToken::parse(&"a".repeat(31)).is_err());
    assert!(AdminToken::parse(&"a".repeat(32)).is_ok());
    assert!(AdminToken::parse(&format!("  {}\n", "a".repeat(32))).is_ok());
    assert!(AdminToken::parse(&"a".repeat(512)).is_ok());
    assert!(AdminToken::parse(&"a".repeat(513)).is_err());
    assert!(AdminToken::parse(&format!("{} {}", "a".repeat(16), "b".repeat(16))).is_err());
    assert!(AdminToken::parse(&format!("{}é", "a".repeat(32))).is_err());
    assert!(AdminToken::parse(&format!("{}\u{7}", "a".repeat(32))).is_err());
}

#[test]
fn debug_output_never_shows_the_token() -> TestResult {
    let auth = auth()?;
    for text in [format!("{:?}", auth.token()), format!("{auth:?}")] {
        assert!(!text.contains(TOKEN), "{text}");
        assert!(!text.contains("0123456789abcdef"), "{text}");
        assert!(text.contains("REDACTED"), "{text}");
    }
    Ok(())
}

#[test]
fn the_comparison_rejects_a_difference_anywhere() {
    let expected = TOKEN.as_bytes();
    assert!(constant_time_eq(expected, expected));
    let mut first = expected.to_vec();
    first[0] ^= 1;
    let mut last = expected.to_vec();
    if let Some(byte) = last.last_mut() {
        *byte ^= 1;
    }
    let longer = [expected, b"0"].concat();
    for presented in [
        &first[..],
        &last[..],
        &expected[..expected.len() - 1],
        &longer[..],
        b"",
        &[0_u8; 70][..],
    ] {
        assert!(!constant_time_eq(expected, presented));
    }
    // A missing byte is compared with a value that can't match, so a
    // presented prefix padded with zeros is not accepted either.
    assert!(!constant_time_eq(b"\0\0", b"\0"));
}

#[test]
fn the_probes_answer_without_a_token() -> TestResult {
    let auth = auth()?;
    for path in OPEN_ADMIN_PATHS {
        assert_eq!(auth.check(path, &HeaderMap::new()), Ok(()));
    }
    for path in [
        "/status",
        "/metrics",
        "/healthz/",
        "/readyz/x",
        "/HEALTHZ",
        "/",
        "/nope",
    ] {
        assert!(auth.check(path, &HeaderMap::new()).is_err(), "{path}");
    }
    Ok(())
}

#[test]
fn only_the_right_bearer_token_is_accepted() -> TestResult {
    let auth = auth()?;
    let right = format!("Bearer {TOKEN}");
    assert_eq!(auth.check("/status", &headers(&[&right])?), Ok(()));
    assert_eq!(
        auth.check("/status", &headers(&[&format!("bearer   {TOKEN}  ")])?),
        Ok(())
    );

    let missing = auth
        .check("/status", &HeaderMap::new())
        .err()
        .ok_or("accepted")?;
    assert!(!missing.wrong_token());
    assert_eq!(missing.challenge(), r#"Bearer realm="az-demo admin""#);

    for wrong in [
        format!("Bearer {}", &TOKEN[1..]),
        format!("Bearer {TOKEN}0"),
        "Bearer azadm_".to_owned(),
    ] {
        let refusal = auth
            .check("/status", &headers(&[&wrong])?)
            .err()
            .ok_or("accepted")?;
        assert!(refusal.wrong_token(), "{wrong}");
        assert_eq!(
            refusal.challenge(),
            r#"Bearer realm="az-demo admin", error="invalid_token""#
        );
    }
    for unusable in [
        vec![format!("Basic {TOKEN}")],
        vec![TOKEN.to_owned()],
        vec!["Bearer".to_owned()],
        vec!["Bearer    ".to_owned()],
        vec![right.clone(), right.clone()],
    ] {
        let values: Vec<&str> = unusable.iter().map(String::as_str).collect();
        let refusal = auth
            .check("/status", &headers(&values)?)
            .err()
            .ok_or("accepted")?;
        assert!(!refusal.wrong_token(), "{unusable:?}");
    }
    Ok(())
}

#[test]
fn a_refusal_names_where_the_token_is_but_never_the_token() -> TestResult {
    let auth = auth()?;
    let wrong = format!("Bearer {}x", &TOKEN[..40]);
    let refusal = auth
        .check("/status", &headers(&[&wrong])?)
        .err()
        .ok_or("accepted")?;
    let response = refusal.clone().into_response();
    assert_eq!(response.status(), 401);
    assert_eq!(
        response.headers()[WWW_AUTHENTICATE],
        r#"Bearer realm="az-demo admin", error="invalid_token""#
    );
    let body: serde_json::Value = serde_json::from_str(response.body())?;
    assert_eq!(body["error"], "unauthorized");
    let description = body["error_description"].as_str().ok_or("no description")?;
    assert!(description.contains("AZ_DEMO_ADMIN_TOKEN"), "{description}");
    assert!(
        description.contains("AZ_DEMO_ADMIN_TOKEN_FILE"),
        "{description}"
    );
    assert!(description.contains(ADMIN_TOKEN_FILE), "{description}");
    assert!(!response.body().contains(&TOKEN[..40]));
    Ok(())
}

#[test]
fn the_generated_token_is_private_and_kept_across_starts() -> TestResult {
    let folder = tempfile::tempdir()?;
    let path = folder.path().join(ADMIN_TOKEN_FILE);
    let first = load_or_generate(&path)?;
    assert!(first.expose().starts_with(ADMIN_TOKEN_PREFIX));
    assert_eq!(std::fs::read_to_string(&path)?, first.expose());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&path)?.permissions().mode();
        assert_eq!(mode & 0o077, 0, "{mode:o}");
    }
    assert_eq!(load_or_generate(&path)?, first);

    // Deleting the file is how a user rotates the token.
    std::fs::remove_file(&path)?;
    assert_ne!(load_or_generate(&path)?, first);
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_generated_token_refuses_a_symbolic_link() -> TestResult {
    let folder = tempfile::tempdir()?;
    let path = folder.path().join(ADMIN_TOKEN_FILE);
    let target = folder.path().join("elsewhere");
    std::fs::write(&target, TOKEN)?;
    std::os::unix::fs::symlink(&target, &path)?;
    assert!(load_or_generate(&path).is_err());
    assert_eq!(std::fs::read_to_string(&target)?, TOKEN);
    Ok(())
}

#[test]
fn a_damaged_token_file_stops_the_start_and_is_kept() -> TestResult {
    let folder = tempfile::tempdir()?;
    let path = folder.path().join(ADMIN_TOKEN_FILE);
    std::fs::write(&path, "short")?;
    let error = load_or_generate(&path).err().ok_or("accepted")?;
    assert!(
        error.to_string().contains(&path.display().to_string()),
        "{error}"
    );
    assert_eq!(std::fs::read_to_string(&path)?, "short");

    std::fs::write(&path, vec![b'a'; 5000])?;
    assert!(AdminToken::read_file(&path).is_err());
    let missing = folder.path().join("missing");
    let error = AdminToken::read_file(&missing).err().ok_or("accepted")?;
    assert!(matches!(error, AdminTokenError::Read { .. }), "{error}");
    Ok(())
}

#[test]
fn a_temporary_token_disappears_with_its_folder() -> TestResult {
    let (token, path, folder) = generate_temporary()?;
    assert_eq!(AdminToken::read_file(&path)?, token);
    assert!(crate::keep_private(&path).is_ok());
    drop(folder);
    assert!(!path.exists());
    Ok(())
}

#[test]
fn product_variables_are_upper_case_with_underscores() {
    assert_eq!(
        product_variable("azcrate", "ADMIN_TOKEN"),
        "AZCRATE_ADMIN_TOKEN"
    );
    assert_eq!(
        product_variable("az-demo", "ADMIN_BIND"),
        "AZ_DEMO_ADMIN_BIND"
    );
}
