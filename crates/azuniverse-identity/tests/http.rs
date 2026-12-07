//! Serves the local issuer on an ephemeral loopback port and drives it over
//! real TCP: discovery, JWKS, `client_credentials`, JWKS-mode validation and
//! the experimental managed-identity endpoint.

use std::error::Error;
use std::io::{Read as _, Write as _};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use azuniverse_clock::{TestClock, from_unix_millis};
use azuniverse_identity::{
    ClientPolicy, ClientRegistration, IssuerConfig, KeySet, LocalIssuer, ManagedIdentityConfig,
    Secret, SigningKey, TokenAudit, ValidationMode, Validator, ValidatorConfig,
};
use serde_json::Value;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

const NOW_MS: i64 = 1_800_000_000_000;
const AUDIENCE: &str = "https://vault.example.test";

struct Response {
    status: u16,
    body: String,
}

impl Response {
    fn json(&self) -> Result<Value, serde_json::Error> {
        serde_json::from_str(&self.body)
    }
}

fn http(address: SocketAddr, request: String) -> Result<Response, Box<dyn Error + Send + Sync>> {
    let mut stream = TcpStream::connect(address)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.write_all(request.as_bytes())?;
    let mut raw = String::new();
    stream.read_to_string(&mut raw)?;
    let (head, body) = raw.split_once("\r\n\r\n").ok_or("malformed response")?;
    let status = head.split_whitespace().nth(1).ok_or("no status")?.parse()?;
    Ok(Response {
        status,
        body: body.to_owned(),
    })
}

async fn get(
    address: SocketAddr,
    path: &str,
    headers: &str,
) -> Result<Response, Box<dyn Error + Send + Sync>> {
    let request =
        format!("GET {path} HTTP/1.0\r\nHost: localhost\r\n{headers}Connection: close\r\n\r\n");
    tokio::task::spawn_blocking(move || http(address, request)).await?
}

async fn post_form(
    address: SocketAddr,
    path: &str,
    form: &str,
) -> Result<Response, Box<dyn Error + Send + Sync>> {
    let request = format!(
        "POST {path} HTTP/1.0\r\nHost: localhost\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{form}",
        form.len()
    );
    tokio::task::spawn_blocking(move || http(address, request)).await?
}

struct Server {
    address: SocketAddr,
    clock: TestClock,
    identity_secret: Secret,
}

async fn serve(clients: ClientPolicy) -> Result<Server, Box<dyn Error + Send + Sync>> {
    let listener =
        tokio::net::TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).await?;
    let address = listener.local_addr()?;
    let clock = TestClock::frozen(from_unix_millis(NOW_MS)?);
    let identity_secret = Secret::generate()?;
    let config = IssuerConfig {
        base_url: format!("http://{address}"),
        tenant: "tenant-1".into(),
        token_ttl: Duration::from_secs(3600),
        clients,
        managed_identity: Some(ManagedIdentityConfig {
            header_secret: identity_secret.clone(),
            client_id: "mi-client".into(),
            object_id: "mi-object".into(),
            roles: vec!["Secrets.Reader".into()],
        }),
    };
    let issuer = Arc::new(LocalIssuer::new(
        SigningKey::generate()?.0,
        config,
        Arc::new(clock.clone()),
    ));
    tokio::spawn(async move { axum::serve(listener, issuer.router()).await });
    Ok(Server {
        address,
        clock,
        identity_secret,
    })
}

async fn discovered_validator(server: &Server) -> Result<Validator, Box<dyn Error + Send + Sync>> {
    let openid = get(server.address, "/.well-known/openid-configuration", "").await?;
    assert_eq!(openid.status, 200);
    let openid = openid.json()?;
    let tenant = get(
        server.address,
        "/tenant-1/v2.0/.well-known/openid-configuration",
        "",
    )
    .await?;
    assert_eq!(tenant.json()?, openid);
    let issuer = openid["issuer"].as_str().ok_or("issuer")?.to_owned();
    let jwks_path = openid["jwks_uri"]
        .as_str()
        .and_then(|uri| uri.strip_prefix(&format!("http://{}", server.address)))
        .ok_or("jwks_uri")?
        .to_owned();
    let jwks = get(server.address, &jwks_path, "").await?;
    assert_eq!(jwks.status, 200);
    Ok(Validator::new(
        ValidatorConfig {
            mode: ValidationMode::Jwks,
            issuers: vec![issuer],
            audiences: vec![AUDIENCE.into()],
            tolerance: Duration::ZERO,
            ..ValidatorConfig::default()
        },
        KeySet::from_jwks(jwks.body.as_bytes())?,
        Arc::new(server.clock.clone()),
    )?)
}

#[tokio::test(flavor = "multi_thread")]
async fn discovery_jwks_and_client_credentials_produce_verifiable_tokens() -> TestResult {
    let server = serve(ClientPolicy::Registered(vec![ClientRegistration {
        client_id: "app-1".into(),
        secret: Secret::new("s3cret"),
        roles: vec!["Writer".into()],
    }]))
    .await?;
    let validator = discovered_validator(&server).await?;

    let form = "grant_type=client_credentials&client_id=app-1&client_secret=s3cret&scope=https%3A%2F%2Fvault.example.test%2F.default";
    let minted = post_form(server.address, "/tenant-1/oauth2/v2.0/token", form).await?;
    assert_eq!(minted.status, 200, "{}", minted.body);
    let minted = minted.json()?;
    assert_eq!(minted["token_type"], "Bearer");
    assert_eq!(minted["expires_in"], 3600);
    let token = minted["access_token"].as_str().ok_or("access_token")?;

    let principal = validator.validate(token)?;
    assert_eq!(principal.appid.as_deref(), Some("app-1"));
    assert_eq!(principal.tid.as_deref(), Some("tenant-1"));
    assert_eq!(principal.trusted_roles(), Some(&["Writer".to_owned()][..]));
    assert!(!format!("{:?}", TokenAudit::of(token)).contains(token));

    server.clock.advance(Duration::from_secs(3600));
    assert!(validator.validate(token).is_ok(), "valid at exp");
    server.clock.advance(Duration::from_secs(1));
    assert!(
        validator.validate(token).is_err(),
        "expired one second later"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn token_endpoint_errors_follow_oauth2() -> TestResult {
    let server = serve(ClientPolicy::Registered(vec![ClientRegistration {
        client_id: "app-1".into(),
        secret: Secret::new("s3cret"),
        roles: Vec::new(),
    }]))
    .await?;
    let scope = "scope=https%3A%2F%2Fvault.example.test%2F.default";
    for (path, form, status, error) in [
        (
            "/oauth2/v2.0/token",
            format!("grant_type=password&client_id=app-1&client_secret=s3cret&{scope}"),
            400,
            "unsupported_grant_type",
        ),
        (
            "/oauth2/v2.0/token",
            format!("grant_type=client_credentials&client_id=app-1&client_secret=wrong&{scope}"),
            401,
            "invalid_client",
        ),
        (
            "/oauth2/v2.0/token",
            format!("grant_type=client_credentials&client_id=other&client_secret=s3cret&{scope}"),
            401,
            "invalid_client",
        ),
        (
            "/oauth2/v2.0/token",
            "grant_type=client_credentials&client_id=app-1&client_secret=s3cret&scope=openid"
                .into(),
            400,
            "invalid_scope",
        ),
        (
            "/wrong-tenant/oauth2/v2.0/token",
            format!("grant_type=client_credentials&client_id=app-1&client_secret=s3cret&{scope}"),
            400,
            "invalid_tenant",
        ),
    ] {
        let response = post_form(server.address, path, &form).await?;
        assert_eq!(
            (response.status, response.json()?["error"].as_str()),
            (status, Some(error)),
            "{form}"
        );
        assert!(!response.body.contains("s3cret"));
    }
    let oversized = format!(
        "grant_type=client_credentials&pad={}",
        "x".repeat(70 * 1024)
    );
    assert_eq!(
        post_form(server.address, "/oauth2/v2.0/token", &oversized)
            .await?
            .status,
        413
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn any_client_policy_issues_tokens_without_registration() -> TestResult {
    let server = serve(ClientPolicy::AnyClient).await?;
    let form = "grant_type=client_credentials&client_id=whoever&client_secret=x&scope=https%3A%2F%2Fvault.example.test%2F.default";
    let response = post_form(server.address, "/oauth2/v2.0/token", form).await?;
    assert_eq!(response.status, 200);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn managed_identity_requires_its_header_and_returns_app_service_json() -> TestResult {
    let server = serve(ClientPolicy::AnyClient).await?;
    let validator = discovered_validator(&server).await?;
    let path = "/metadata/identity/oauth2/token?resource=https%3A%2F%2Fvault.example.test&api-version=2019-08-01";
    let header = format!("X-IDENTITY-HEADER: {}\r\n", server.identity_secret.expose());

    let ok = get(server.address, path, &header).await?;
    assert_eq!(ok.status, 200, "{}", ok.body);
    let ok = ok.json()?;
    assert_eq!(ok["token_type"], "Bearer");
    assert_eq!(ok["resource"], AUDIENCE);
    assert_eq!(ok["client_id"], "mi-client");
    assert_eq!(ok["expires_on"], (NOW_MS / 1000 + 3600).to_string());
    let principal = validator.validate(ok["access_token"].as_str().ok_or("token")?)?;
    assert_eq!(principal.oid.as_deref(), Some("mi-object"));
    assert_eq!(
        principal.trusted_roles(),
        Some(&["Secrets.Reader".to_owned()][..])
    );

    assert_eq!(
        get(server.address, path, "").await?.status,
        401,
        "missing header"
    );
    let wrong = get(server.address, path, "X-IDENTITY-HEADER: wrong\r\n").await?;
    assert_eq!(wrong.status, 403, "wrong header");
    assert!(!wrong.body.contains(server.identity_secret.expose()));
    let no_resource = "/metadata/identity/oauth2/token?api-version=2019-08-01";
    assert_eq!(get(server.address, no_resource, &header).await?.status, 400);
    let old_version = "/metadata/identity/oauth2/token?resource=https%3A%2F%2Fvault.example.test&api-version=2017-09-01";
    assert_eq!(get(server.address, old_version, &header).await?.status, 400);
    Ok(())
}
