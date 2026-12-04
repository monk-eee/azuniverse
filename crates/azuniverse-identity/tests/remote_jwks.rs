//! Remote JWKS behavior against a real loopback upstream. Tokens and key sets
//! come from `LocalIssuer`; nothing sleeps on wall time.

use std::error::Error;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::http::StatusCode;
use axum::routing::get;
use azuniverse_clock::{Clock, SystemClock};
use azuniverse_http::{GetError, Uri};
use azuniverse_identity::{
    ClientPolicy, IssuerConfig, JwksCache, JwksFetchError, LocalIssuer, MintRequest,
    RemoteJwksOptions, RemoteJwksValidator, SigningKey, ValidationMode, ValidatorConfig,
};
use future_assert::poll_once;
use futures_util::future::join_all;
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
        let uri = Uri::try_from(format!("http://{}/keys", listener.local_addr()?).as_str())?;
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

fn options() -> RemoteJwksOptions {
    RemoteJwksOptions {
        retry_delay: Duration::ZERO,
        ..RemoteJwksOptions::default()
    }
}

fn validator(
    upstream: &Upstream,
    clock: &tick::Clock,
    options: RemoteJwksOptions,
) -> Result<RemoteJwksValidator, Box<dyn Error + Send + Sync>> {
    let client = azuniverse_http::client(clock, Duration::from_secs(2))?;
    let cache = Arc::new(JwksCache::new(
        client,
        upstream.uri.clone(),
        clock.clone(),
        options,
    )?);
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
    let validator = validator(&upstream, &tick::Clock::new_tokio(), options())?;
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
    let validator = validator(&upstream, &tick::Clock::new_tokio(), options())?;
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
        let validator = validator(&upstream, &tick::Clock::new_tokio(), options())?;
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
        let validator = validator(&upstream, &tick::Clock::new_tokio(), options())?;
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
    let validator = validator(&upstream, &tick::Clock::new_tokio(), options())?;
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
    let validator = validator(&upstream, &tick::Clock::new_tokio(), options())?;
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
