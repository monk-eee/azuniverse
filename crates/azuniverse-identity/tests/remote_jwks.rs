//! Remote JWKS behavior against a real loopback upstream. Tokens and key sets
//! come from `LocalIssuer`; nothing sleeps on wall time.

use std::error::Error;
use std::io::{self, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use axum::Router;
use axum::http::StatusCode;
use axum::routing::get;
use azuniverse_clock::{Clock, SystemClock};
use azuniverse_http::{GetError, Uri};
use azuniverse_identity::{
    AllowedAlgorithms, ClientPolicy, ConfigError, IssuerConfig, JwksCache, JwksFetchError,
    JwtError, LocalIssuer, MAX_JWKS_BYTES, MintRequest, Rejected, RemoteJwksOptions,
    RemoteJwksValidator, SigningKey, ValidationMode, ValidatorConfig,
};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use future_assert::poll_once;
use futures_util::future::join_all;
use ring::rand::SystemRandom;
use ring::signature::{RSA_PKCS1_SHA256, RsaKeyPair, RsaPublicKeyComponents};
use tokio::sync::{Notify, Semaphore};

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

const BASE: &str = "http://issuer.test";
const AUDIENCE: &str = "https://service.test";

struct Upstream {
    uri: Uri,
    calls: Arc<AtomicUsize>,
    entered: Arc<Notify>,
    gate: Option<Arc<Semaphore>>,
}

impl Upstream {
    async fn start(
        replies: Vec<(StatusCode, String)>,
        held: bool,
    ) -> Result<Self, Box<dyn Error + Send + Sync>> {
        let calls = Arc::new(AtomicUsize::new(0));
        let entered = Arc::new(Notify::new());
        let gate = held.then(|| Arc::new(Semaphore::new(0)));
        let replies = Arc::new(replies);
        let app = Router::new().route(
            "/keys",
            get({
                let (calls, entered, gate) = (calls.clone(), entered.clone(), gate.clone());
                move || {
                    let index = calls.fetch_add(1, Ordering::SeqCst);
                    let reply = replies[index.min(replies.len() - 1)].clone();
                    let (entered, gate) = (entered.clone(), gate.clone());
                    async move {
                        entered.notify_one();
                        if let Some(gate) = gate
                            && let Ok(permit) = gate.acquire().await
                        {
                            permit.forget();
                        }
                        reply
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let uri = Uri::try_from(
            format!(
                "http://{}/keys?marker=private-query",
                listener.local_addr()?
            )
            .as_str(),
        )?;
        tokio::spawn(async move { axum::serve(listener, app).await });
        Ok(Self {
            uri,
            calls,
            entered,
            gate,
        })
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    async fn wait_for(&self, count: usize) -> TestResult {
        tokio::time::timeout(Duration::from_secs(5), async {
            while self.calls() < count {
                self.entered.notified().await;
            }
        })
        .await?;
        Ok(())
    }

    fn release(&self, permits: usize) {
        if let Some(gate) = &self.gate {
            gate.add_permits(permits);
        }
    }
}

fn issuer() -> Result<LocalIssuer, Box<dyn Error + Send + Sync>> {
    let config = IssuerConfig {
        base_url: BASE.into(),
        tenant: "t".into(),
        token_ttl: Duration::from_secs(3600),
        clients: ClientPolicy::AnyClient,
        managed_identity: None,
    };
    Ok(LocalIssuer::new(
        SigningKey::generate()?.0,
        config,
        Arc::new(SystemClock),
    ))
}

fn token(issuer: &LocalIssuer) -> Result<String, Box<dyn Error + Send + Sync>> {
    let request = MintRequest {
        audience: AUDIENCE.into(),
        object_id: "object".into(),
        ..MintRequest::default()
    };
    Ok(issuer.mint(&request)?.access_token)
}

fn ok(issuer: &LocalIssuer) -> (StatusCode, String) {
    (StatusCode::OK, issuer.jwks().to_string())
}

/// Timers for retries against a real loopback socket, which answers in host time.
#[expect(
    clippy::disallowed_methods,
    reason = "remote JWKS tests drive real sockets, so retry timers run on host time"
)]
fn host_timers() -> tick::Clock {
    tick::Clock::new_tokio()
}

fn options() -> RemoteJwksOptions {
    RemoteJwksOptions {
        retry_delay: Duration::ZERO,
        retry_max_delay: Duration::ZERO,
        ..RemoteJwksOptions::default()
    }
}

fn validator(
    upstream: &Upstream,
    clock: &tick::Clock,
    options: RemoteJwksOptions,
) -> Result<RemoteJwksValidator, Box<dyn Error + Send + Sync>> {
    validator_at(&upstream.uri, clock, options)
}

fn validator_at(
    uri: &Uri,
    clock: &tick::Clock,
    options: RemoteJwksOptions,
) -> Result<RemoteJwksValidator, Box<dyn Error + Send + Sync>> {
    let client = azuniverse_http::client(clock, Duration::from_secs(2))?;
    let cache = Arc::new(JwksCache::new(client, uri.clone(), clock.clone(), options)?);
    let config = ValidatorConfig {
        mode: ValidationMode::Jwks,
        issuers: vec![format!("{BASE}/t/v2.0")],
        audiences: vec![AUDIENCE.into()],
        ..ValidatorConfig::default()
    };
    Ok(RemoteJwksValidator::new(
        config,
        cache,
        Arc::new(SystemClock) as Arc<dyn Clock>,
    )?)
}

#[tokio::test(flavor = "multi_thread")]
async fn sixteen_concurrent_cold_validations_share_one_fetch() -> TestResult {
    let issuer = issuer()?;
    let upstream = Upstream::start(vec![ok(&issuer)], true).await?;
    let validator = validator(&upstream, &host_timers(), options())?;
    let token = token(&issuer)?;
    let mut calls: Vec<_> = (0..16)
        .map(|_| Box::pin(validator.validate(&token)))
        .collect();
    for call in &mut calls {
        assert!(poll_once(call).is_pending());
    }
    let mut results = Box::pin(join_all(calls));
    tokio::select! {
        waited = upstream.wait_for(1) => waited?,
        _ = &mut results => return Err("validated before the upstream answered".into()),
    }
    assert_eq!(upstream.calls(), 1);
    upstream.release(32);
    for result in results.await {
        assert_eq!(result?.oid.as_deref(), Some("object"));
    }
    validator.validate(&token).await?;
    assert_eq!(upstream.calls(), 1, "cached keys need no fetch");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_key_refreshes_once_to_recover_from_rotation() -> TestResult {
    let (old, new) = (issuer()?, issuer()?);
    let upstream = Upstream::start(vec![ok(&old), ok(&new)], false).await?;
    let validator = validator(&upstream, &host_timers(), options())?;
    validator
        .cache()
        .refresh()
        .await
        .map_err(|error| error.to_string())?;
    validator.validate(&token(&old)?).await?;
    assert_eq!(upstream.calls(), 1);
    validator.validate(&token(&new)?).await?;
    assert_eq!(upstream.calls(), 2);
    assert!(
        validator.validate(&token(&old)?).await.is_err(),
        "the rotated-out key is gone"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn transient_failures_retry_and_permanent_ones_stop_at_once() -> TestResult {
    let issuer = issuer()?;
    for (status, attempts, recovers) in [
        (StatusCode::SERVICE_UNAVAILABLE, 2, true),
        (StatusCode::TOO_MANY_REQUESTS, 2, true),
        (StatusCode::NOT_FOUND, 1, false),
        (StatusCode::FORBIDDEN, 1, false),
    ] {
        let upstream = Upstream::start(vec![(status, String::new()), ok(&issuer)], false).await?;
        let validator = validator(&upstream, &host_timers(), options())?;
        let refreshed = validator.cache().refresh().await;
        assert_eq!(refreshed.is_ok(), recovers, "{status}");
        assert_eq!(upstream.calls(), attempts, "{status}");
        if let Err(error) = refreshed {
            assert!(
                matches!(error.as_ref(), JwksFetchError::Fetch(GetError::Status(actual)) if *actual == status),
                "{error:?}"
            );
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn invalid_or_oversized_documents_are_not_retried_and_keep_the_cache() -> TestResult {
    let issuer = issuer()?;
    let oversized = "x".repeat(azuniverse_identity::MAX_JWKS_BYTES + 1);
    for (body, expect_too_large) in [
        (r#"{"keys":[]}"#.to_owned(), false),
        ("not json".to_owned(), false),
        (oversized, true),
    ] {
        let upstream = Upstream::start(vec![ok(&issuer), (StatusCode::OK, body)], false).await?;
        let validator = validator(&upstream, &host_timers(), options())?;
        validator
            .cache()
            .refresh()
            .await
            .map_err(|error| error.to_string())?;
        let error = validator
            .cache()
            .refresh()
            .await
            .err()
            .ok_or("refresh succeeded")?;
        if expect_too_large {
            assert!(
                matches!(error.as_ref(), JwksFetchError::Fetch(GetError::TooLarge)),
                "{error:?}"
            );
        } else {
            assert!(
                matches!(error.as_ref(), JwksFetchError::InvalidDocument(_)),
                "{error:?}"
            );
        }
        assert_eq!(upstream.calls(), 2, "not retried");
        validator.validate(&token(&issuer)?).await?;
        assert_eq!(
            validator.cache().keys().len(),
            1,
            "the last valid keys are kept"
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn exhausted_retries_and_unknown_key_storms_keep_the_last_valid_keys() -> TestResult {
    let (known, stranger) = (issuer()?, issuer()?);
    let upstream = Upstream::start(
        vec![ok(&known), (StatusCode::SERVICE_UNAVAILABLE, String::new())],
        false,
    )
    .await?;
    let validator = validator(&upstream, &host_timers(), options())?;
    validator
        .cache()
        .refresh()
        .await
        .map_err(|error| error.to_string())?;
    assert!(validator.validate(&token(&stranger)?).await.is_err());
    assert_eq!(upstream.calls(), 4, "one plus three attempts");
    for _ in 0..10 {
        assert!(validator.validate(&token(&stranger)?).await.is_err());
    }
    assert_eq!(upstream.calls(), 4, "further unknown keys are rate limited");
    validator.validate(&token(&known)?).await?;
    Ok(())
}

/// An upstream failure and a check of the reason it leaves.
type FailureCase = ((StatusCode, String), fn(&JwksFetchError) -> bool);

fn single_attempt() -> RemoteJwksOptions {
    RemoteJwksOptions {
        retries: 0,
        ..options()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_refresh_refuses_new_keys_with_its_reason_until_one_succeeds() -> TestResult {
    let (known, rotated) = (issuer()?, issuer()?);
    let oversized = (StatusCode::OK, "x".repeat(MAX_JWKS_BYTES + 1));
    let cases: [FailureCase; 4] = [
        (oversized, |error| {
            matches!(error, JwksFetchError::Fetch(GetError::TooLarge))
                && error.to_string().contains("remove old signing keys")
        }),
        ((StatusCode::NOT_FOUND, String::new()), |error| {
            matches!(
                error,
                JwksFetchError::Fetch(GetError::Status(StatusCode::NOT_FOUND))
            )
        }),
        ((StatusCode::SERVICE_UNAVAILABLE, String::new()), |error| {
            matches!(
                error,
                JwksFetchError::Fetch(GetError::Status(StatusCode::SERVICE_UNAVAILABLE))
            )
        }),
        ((StatusCode::OK, "not json".to_owned()), |error| {
            matches!(
                error,
                JwksFetchError::InvalidDocument(JwtError::InvalidJwks)
            )
        }),
    ];
    for (failure, expected) in cases {
        let control = tick::ClockControl::new();
        let upstream = Upstream::start(vec![ok(&known), failure, ok(&rotated)], false).await?;
        let validator = validator(&upstream, &control.to_clock(), single_attempt())?;
        let cache = validator.cache();
        cache.refresh().await.map_err(|error| error.to_string())?;
        assert!(cache.last_refresh_error().is_none());

        for _ in 0..3 {
            assert_eq!(
                validator.validate(&token(&rotated)?).await,
                Err(Rejected::KeysUnavailable)
            );
        }
        assert_eq!(upstream.calls(), 2, "misses stay rate limited");
        let error = cache.last_refresh_error().ok_or("no refresh error")?;
        assert!(expected(&error), "{error:?}");
        assert_eq!(
            Rejected::KeysUnavailable.reason(),
            "the signing keys could not be refreshed"
        );
        validator.validate(&token(&known)?).await?;

        control.advance(RemoteJwksOptions::default().miss_interval);
        validator.validate(&token(&rotated)?).await?;
        assert!(cache.last_refresh_error().is_none(), "success clears it");
        assert_eq!(
            validator.validate(&token(&issuer()?)?).await,
            Err(Rejected::Jwt(JwtError::UnknownKey)),
            "a key missing from a fresh list is unknown, not unavailable"
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unreachable_server_is_reported_as_unavailable_keys() -> TestResult {
    let addr = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await?
        .local_addr()?;
    let uri = Uri::try_from(format!("http://{addr}/keys").as_str())?;
    let validator = validator_at(&uri, &host_timers(), single_attempt())?;
    assert_eq!(
        validator.validate(&token(&issuer()?)?).await,
        Err(Rejected::KeysUnavailable)
    );
    let error = validator
        .cache()
        .last_refresh_error()
        .ok_or("no refresh error")?;
    assert!(
        matches!(
            error.as_ref(),
            JwksFetchError::Fetch(GetError::Transport(_) | GetError::Timeout)
        ),
        "{error:?}"
    );
    Ok(())
}

#[tokio::test]
async fn failed_refreshes_warn_once_without_exposing_request_details() -> TestResult {
    #[derive(Clone, Default)]
    struct LogBuffer(Arc<Mutex<Vec<u8>>>);

    impl Write for LogBuffer {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0
                .lock()
                .map_err(|_| io::Error::other("log buffer lock poisoned"))?
                .write(bytes)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let logs = LogBuffer::default();
    let writer = logs.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .finish();
    tracing::subscriber::set_global_default(subscriber)?;
    let read_logs = |uri: &Uri| -> Result<String, Box<dyn Error + Send + Sync>> {
        let (base, _) = uri.clone().into_parts();
        let origin = base
            .ok_or("expected a loopback origin")?
            .origin()
            .to_string();
        let captured = String::from_utf8(std::mem::take(
            &mut *logs.0.lock().map_err(|_| "log buffer lock poisoned")?,
        ))?;
        Ok(captured
            .lines()
            .filter(|line| line.contains(&format!("issuer={origin} ")))
            .collect::<Vec<_>>()
            .join("\n"))
    };
    let (known, stranger) = (issuer()?, issuer()?);
    let oversized = "x".repeat(azuniverse_identity::MAX_JWKS_BYTES + 1);

    for (status, body, reason) in [
        (StatusCode::OK, oversized, "1048576-byte limit"),
        (StatusCode::SERVICE_UNAVAILABLE, String::new(), "503"),
    ] {
        let upstream = Upstream::start(vec![ok(&known), (status, body)], true).await?;
        let validator = validator(
            &upstream,
            &host_timers(),
            RemoteJwksOptions {
                retries: 0,
                ..options()
            },
        )?;
        upstream.release(1);
        validator.cache().refresh().await?;
        let unknown = token(&stranger)?;
        let mut results = Box::pin(join_all((0..16).map(|_| validator.validate(&unknown))));
        tokio::select! {
            waited = upstream.wait_for(2) => waited?,
            _ = &mut results => return Err("validation finished before the refresh answered".into()),
        }
        upstream.release(1);
        for result in results.await {
            assert!(result.is_err());
        }
        assert!(validator.validate(&unknown).await.is_err());
        validator.validate(&token(&known)?).await?;
        let captured = read_logs(&upstream.uri)?;
        assert_eq!(
            captured.matches("JWKS refresh failed").count(),
            1,
            "{reason}: {captured}"
        );
        assert!(captured.contains(reason), "{captured}");
        assert!(captured.contains("http://127.0.0.1:"), "{captured}");
        assert!(!captured.contains("private-query") && !captured.contains(&unknown));
    }

    // Reserve a port without listening so connection attempts cannot reach a server.
    let socket = tokio::net::TcpSocket::new_v4()?;
    socket.bind("127.0.0.1:0".parse()?)?;
    let uri = Uri::try_from(format!("http://{}/keys", socket.local_addr()?).as_str())?;
    let validator = validator_at(
        &uri,
        &host_timers(),
        RemoteJwksOptions {
            retries: 0,
            ..options()
        },
    )?;
    let unknown = token(&stranger)?;
    assert!(validator.validate(&unknown).await.is_err());
    assert!(validator.validate(&unknown).await.is_err());
    let captured = read_logs(&uri)?;
    assert_eq!(
        captured.matches("JWKS refresh failed").count(),
        1,
        "{captured}"
    );
    assert!(
        captured.contains("outbound HTTP transport failed"),
        "{captured}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn unknown_key_refreshes_are_limited_per_interval_on_the_injected_clock() -> TestResult {
    let (known, stranger) = (issuer()?, issuer()?);
    let control = tick::ClockControl::new();
    let clock = control.to_clock();
    let upstream = Upstream::start(vec![ok(&known)], false).await?;
    let quick = RemoteJwksOptions {
        retries: 0,
        ..options()
    };
    let validator = validator(&upstream, &clock, quick)?;
    assert!(validator.validate(&token(&stranger)?).await.is_err());
    assert_eq!(upstream.calls(), 1, "the cold miss fetches");
    control.advance(Duration::from_millis(29_999));
    assert!(validator.validate(&token(&stranger)?).await.is_err());
    assert_eq!(upstream.calls(), 1, "-1ms: still limited");
    control.advance(Duration::from_millis(1));
    assert!(validator.validate(&token(&stranger)?).await.is_err());
    assert_eq!(upstream.calls(), 2, "0ms: refreshes again");
    validator.validate(&token(&known)?).await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn malformed_tokens_and_known_key_failures_never_fetch() -> TestResult {
    let issuer = issuer()?;
    let upstream = Upstream::start(vec![ok(&issuer)], false).await?;
    let validator = validator(&upstream, &host_timers(), options())?;
    validator
        .cache()
        .refresh()
        .await
        .map_err(|error| error.to_string())?;
    let good = token(&issuer)?;
    for bad in [
        "not-a-jwt".to_owned(),
        format!("{good}x"),
        good.replacen('.', ".e30", 1),
    ] {
        assert!(validator.validate(&bad).await.is_err(), "{bad:.12}");
    }
    assert_eq!(upstream.calls(), 1);
    Ok(())
}

const RSA_TEST_KEY: &str = include_str!("data/rs256-test-key.pk8.b64");

fn rsa_test_key() -> Result<RsaKeyPair, Box<dyn Error + Send + Sync>> {
    let der = STANDARD.decode(RSA_TEST_KEY.trim())?;
    Ok(RsaKeyPair::from_pkcs8(&der).map_err(|_| "rsa test key")?)
}

fn rsa_jwk(kid: &str) -> Result<serde_json::Value, Box<dyn Error + Send + Sync>> {
    let public = RsaPublicKeyComponents::<Vec<u8>>::from(rsa_test_key()?.public());
    Ok(serde_json::json!({
        "kty": "RSA",
        "use": "sig",
        "kid": kid,
        "n": URL_SAFE_NO_PAD.encode(public.n),
        "e": URL_SAFE_NO_PAD.encode(public.e),
    }))
}

#[expect(
    clippy::disallowed_methods,
    reason = "ring signs and generates test keys only with the operating system's RNG"
)]
fn sign_rs256(kid: &str, exp: i64) -> Result<String, Box<dyn Error + Send + Sync>> {
    let header = serde_json::json!({"alg": "RS256", "typ": "JWT", "kid": kid}).to_string();
    let claims = serde_json::json!({
        "iss": format!("{BASE}/t/v2.0"),
        "aud": AUDIENCE,
        "exp": exp,
        "nbf": exp - 3600,
        "oid": "rsa-obj",
    })
    .to_string();
    let input = format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(header),
        URL_SAFE_NO_PAD.encode(claims)
    );
    let key = rsa_test_key()?;
    let mut sig = vec![0; key.public().modulus_len()];
    key.sign(
        &RSA_PKCS1_SHA256,
        &SystemRandom::new(),
        input.as_bytes(),
        &mut sig,
    )
    .map_err(|_| "sign")?;
    Ok(format!("{input}.{}", URL_SAFE_NO_PAD.encode(sig)))
}

#[tokio::test(flavor = "multi_thread")]
async fn rs256_only_remote_cache_rejects_p256_only_jwks_and_ignores_p256_in_mixed_jwks()
-> TestResult {
    let ec_issuer = issuer()?;
    let clock = host_timers();
    let client = azuniverse_http::client(&clock, Duration::from_secs(2))?;

    // P-256-only JWKS MUST fail under RS256-only policy with JwtError::NoUsableKeys.
    let ec_only_upstream = Upstream::start(vec![ok(&ec_issuer)], false).await?;
    let rs_options = RemoteJwksOptions {
        allowed_algorithms: AllowedAlgorithms::rs256_only(),
        ..options()
    };
    let ec_cache = Arc::new(JwksCache::new(
        client.clone(),
        ec_only_upstream.uri.clone(),
        clock.clone(),
        rs_options,
    )?);
    let err = ec_cache
        .refresh()
        .await
        .err()
        .ok_or("expected P-256-only refresh to fail")?;
    assert!(
        matches!(
            err.as_ref(),
            JwksFetchError::InvalidDocument(JwtError::NoUsableKeys)
        ),
        "{err:?}"
    );

    // Mixed RSA + P-256 JWKS loads only the RSA key and rejects ES256 without refetching.
    let mut mixed = ec_issuer.jwks();
    if let Some(keys) = mixed["keys"].as_array_mut() {
        keys.push(rsa_jwk("rsa1")?);
    }
    let mixed_upstream = Upstream::start(vec![(StatusCode::OK, mixed.to_string())], false).await?;
    let mixed_cache = Arc::new(JwksCache::new(
        client,
        mixed_upstream.uri.clone(),
        clock,
        rs_options,
    )?);
    mixed_cache
        .refresh()
        .await
        .map_err(|error| error.to_string())?;
    assert_eq!(mixed_cache.keys().len(), 1);

    let config = ValidatorConfig {
        mode: ValidationMode::Jwks,
        issuers: vec![format!("{BASE}/t/v2.0")],
        audiences: vec![AUDIENCE.into()],
        tolerance: Duration::ZERO,
        allowed_algorithms: AllowedAlgorithms::rs256_only(),
    };
    let validator =
        RemoteJwksValidator::new(config, mixed_cache, Arc::new(SystemClock) as Arc<dyn Clock>)?;

    let es_tok = token(&ec_issuer)?;
    assert_eq!(
        validator.validate(&es_tok).await,
        Err(Rejected::Jwt(JwtError::UnsupportedAlgorithm))
    );
    assert_eq!(
        mixed_upstream.calls(),
        1,
        "disallowed algorithm must not trigger miss refresh"
    );

    let now_secs = SystemClock.now_millis() / 1000;
    let rs_tok = sign_rs256("rsa1", now_secs + 600)?;
    let principal = validator.validate(&rs_tok).await?;
    assert_eq!(principal.oid.as_deref(), Some("rsa-obj"));

    // Per-request `validate_at` checks exact expiry and refuses pre-1970 timestamps.
    let at_exp = UNIX_EPOCH + Duration::from_secs((now_secs + 600) as u64);
    assert!(validator.validate_at(&rs_tok, at_exp).await.is_ok());
    assert_eq!(
        validator
            .validate_at(&rs_tok, at_exp + Duration::from_millis(1))
            .await,
        Err(Rejected::Expired)
    );
    let pre_1970 = UNIX_EPOCH
        .checked_sub(Duration::from_secs(1))
        .ok_or("pre-1970 unavailable")?;
    assert_eq!(
        validator.validate_at(&rs_tok, pre_1970).await,
        Err(Rejected::ClockBeforeEpoch)
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_validator_rejects_disjoint_algorithm_policies_and_invalid_backoff() -> TestResult {
    let clock = host_timers();
    let client = azuniverse_http::client(&clock, Duration::from_secs(2))?;
    let uri = Uri::try_from("http://127.0.0.1:1/keys")?;

    // Invalid exponential backoff (base > max) is rejected.
    let bad_backoff = RemoteJwksOptions {
        retry_delay: Duration::from_secs(2),
        retry_max_delay: Duration::from_secs(1),
        ..RemoteJwksOptions::default()
    };
    assert!(matches!(
        JwksCache::new(client.clone(), uri.clone(), clock.clone(), bad_backoff),
        Err(GetError::InvalidPolicy)
    ));

    // Default exponential backoff (100ms base, 1s cap) succeeds.
    let defaults = RemoteJwksOptions::default();
    assert_eq!(defaults.retry_delay, Duration::from_millis(100));
    assert_eq!(defaults.retry_max_delay, Duration::from_secs(1));

    let rs_cache = Arc::new(JwksCache::new(
        client,
        uri,
        clock,
        RemoteJwksOptions {
            allowed_algorithms: AllowedAlgorithms::rs256_only(),
            ..defaults
        },
    )?);
    let es_config = ValidatorConfig {
        mode: ValidationMode::Jwks,
        issuers: vec![format!("{BASE}/t/v2.0")],
        audiences: vec![AUDIENCE.into()],
        allowed_algorithms: AllowedAlgorithms::es256_only(),
        ..ValidatorConfig::default()
    };
    assert_eq!(
        RemoteJwksValidator::new(es_config, rs_cache, Arc::new(SystemClock)).err(),
        Some(ConfigError::IncompatibleAlgorithms)
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_cache_uses_configured_exponential_backoff() -> TestResult {
    let issuer = issuer()?;
    let upstream = Upstream::start(
        vec![
            (StatusCode::SERVICE_UNAVAILABLE, String::new()),
            (StatusCode::SERVICE_UNAVAILABLE, String::new()),
            ok(&issuer),
        ],
        false,
    )
    .await?;
    let clock = host_timers();
    let backoff_options = RemoteJwksOptions {
        retries: 2,
        retry_delay: Duration::from_millis(15),
        retry_max_delay: Duration::from_millis(60),
        ..RemoteJwksOptions::default()
    };
    let validator = validator(&upstream, &clock, backoff_options)?;
    validator
        .cache()
        .refresh()
        .await
        .map_err(|error| error.to_string())?;
    assert_eq!(upstream.calls(), 3);
    Ok(())
}
