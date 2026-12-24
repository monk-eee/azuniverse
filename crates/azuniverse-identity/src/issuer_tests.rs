use super::*;
use crate::jwt::tests::TestResult;
use crate::{ValidationMode, Validator, ValidatorConfig};
use azuniverse_clock::{TestClock, from_unix_millis};

const NOW: i64 = 1_800_000_000;

fn config() -> IssuerConfig {
    IssuerConfig {
        base_url: "http://127.0.0.1:10011".into(),
        tenant: "tenant-1".into(),
        token_ttl: Duration::from_secs(3600),
        clients: ClientPolicy::AnyClient,
        managed_identity: None,
    }
}

fn issuer(clock: &TestClock) -> Result<LocalIssuer, IssuerError> {
    Ok(LocalIssuer::new(
        SigningKey::generate()?.0,
        config(),
        Arc::new(clock.clone()),
    ))
}

fn request() -> MintRequest {
    let mut extra = Map::new();
    extra.insert("custom".into(), "kept".into());
    extra.insert("oid".into(), "spoofed".into());
    extra.insert("exp".into(), 9_999_999_999_i64.into());
    MintRequest {
        audience: "https://service.example.test".into(),
        object_id: "object-1".into(),
        app_id: Some("app-1".into()),
        roles: vec!["Writer".into()],
        extra,
    }
}

#[test]
fn minted_tokens_validate_in_jwks_mode_until_their_clock_expiry() -> TestResult {
    let clock = TestClock::frozen(from_unix_millis(NOW * 1000 + 999)?);
    let issuer = issuer(&clock)?;
    let minted = issuer.mint(&request())?;
    assert_eq!((minted.expires_on, minted.expires_in), (NOW + 3600, 3600));

    let validator = Validator::new(
        ValidatorConfig {
            mode: ValidationMode::Jwks,
            issuers: vec![issuer.issuer()],
            audiences: vec!["https://service.example.test".into()],
            tolerance: Duration::ZERO,
            ..ValidatorConfig::default()
        },
        issuer.key_set(),
        Arc::new(clock.clone()),
    )?;
    let principal = validator.validate(&minted.access_token)?;
    assert_eq!(
        principal.oid.as_deref(),
        Some("object-1"),
        "reserved claims are not overridable"
    );
    assert_eq!(principal.tid.as_deref(), Some("tenant-1"));
    assert_eq!(principal.appid.as_deref(), Some("app-1"));
    assert_eq!(principal.trusted_roles(), Some(&["Writer".to_owned()][..]));

    clock.set(from_unix_millis((NOW + 3600) * 1000)?);
    assert!(validator.validate(&minted.access_token).is_ok(), "at exp");
    clock.advance(Duration::from_secs(1));
    assert!(validator.validate(&minted.access_token).is_err(), "+1s");
    Ok(())
}

#[test]
fn documents_describe_the_issuer_and_its_key() -> TestResult {
    let issuer = issuer(&TestClock::frozen(from_unix_millis(NOW * 1000)?))?;
    let jwks = issuer.jwks();
    assert_eq!(jwks["keys"][0]["kid"], issuer.key.kid());
    assert_eq!(KeySet::from_jwks(jwks.to_string().as_bytes())?.len(), 1);
    let openid = issuer.openid_configuration();
    assert_eq!(openid["issuer"], "http://127.0.0.1:10011/tenant-1/v2.0");
    assert_eq!(openid["jwks_uri"], "http://127.0.0.1:10011/jwks");
    assert_eq!(
        openid["token_endpoint"],
        "http://127.0.0.1:10011/tenant-1/oauth2/v2.0/token"
    );
    Ok(())
}

#[test]
fn keys_persist_across_restarts_and_links_are_refused() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("issuer.pk8");
    let first = SigningKey::load_or_generate(&path)?;
    let second = SigningKey::load_or_generate(&path)?;
    assert_eq!(first.kid(), second.kid());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o777, 0o600);
        std::os::unix::fs::symlink(&path, dir.path().join("link.pk8"))?;
        assert!(matches!(
            SigningKey::load_or_generate(&dir.path().join("link.pk8")),
            Err(IssuerError::Link)
        ));
    }
    assert!(matches!(
        SigningKey::load_or_generate(dir.path()),
        Err(IssuerError::NotAFile)
    ));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644))?;
        assert_eq!(SigningKey::load_or_generate(&path)?.kid(), first.kid());
        assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o777, 0o600);
    }
    fs::write(dir.path().join("bad.pk8"), b"not a key")?;
    assert!(matches!(
        SigningKey::load_or_generate(&dir.path().join("bad.pk8")),
        Err(IssuerError::InvalidKey)
    ));
    Ok(())
}

#[test]
fn secrets_and_tokens_are_redacted() -> TestResult {
    let secret = Secret::generate()?;
    assert!(secret.matches(secret.expose()));
    assert!(!secret.matches("wrong"));
    assert!(!secret.matches(""));
    let issuer = issuer(&TestClock::frozen(from_unix_millis(NOW * 1000)?))?;
    let minted = issuer.mint(&request())?;
    let rendered = format!(
        "{secret:?} {minted:?} {issuer:?} {:?}",
        ClientRegistration {
            client_id: "c".into(),
            secret: secret.clone(),
            roles: Vec::new()
        }
    );
    assert!(!rendered.contains(secret.expose()), "{rendered}");
    assert!(!rendered.contains(&minted.access_token), "{rendered}");
    assert!(rendered.contains("<redacted>"));
    Ok(())
}

/// `icacls` names a file only if it has an entry for the group.
#[cfg(windows)]
#[test]
fn a_key_in_an_open_folder_is_private_on_windows() -> TestResult {
    const SIGNED_IN: &str = "*S-1-5-11";
    let icacls = |path: &std::path::Path, arguments: [&str; 2]| {
        let output = std::process::Command::new("icacls")
            .arg(path)
            .args(arguments)
            .output()?;
        assert!(output.status.success());
        Ok::<_, io::Error>(String::from_utf8_lossy(&output.stdout).contains("issuer.pk8"))
    };
    let dir = tempfile::tempdir()?;
    icacls(dir.path(), ["/grant", &format!("{SIGNED_IN}:(OI)(CI)M")])?;
    let path = dir.path().join("issuer.pk8");
    let first = SigningKey::load_or_generate(&path)?;
    assert!(!icacls(&path, ["/findsid", SIGNED_IN])?);

    icacls(&path, ["/grant", &format!("{SIGNED_IN}:M")])?;
    assert!(icacls(&path, ["/findsid", SIGNED_IN])?);
    assert_eq!(SigningKey::load_or_generate(&path)?.kid(), first.kid());
    assert!(!icacls(&path, ["/findsid", SIGNED_IN])?);
    Ok(())
}
