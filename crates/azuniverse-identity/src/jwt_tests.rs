//! Ported from Azuifer's `jwt.rs` tests, plus ES256 and algorithm/key-type
//! binding cases.

use super::*;
use base64::engine::general_purpose::STANDARD;
use ring::rand::SystemRandom;
use ring::signature::{
    ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair as _, RSA_PKCS1_SHA256, RsaKeyPair,
};

pub(crate) type TestResult = Result<(), Box<dyn std::error::Error>>;

// A throwaway 2048-bit key from Azuifer's test data; it protects nothing. It is
// stored as Base64 PKCS#8 DER so secret scanners do not mistake it for a real key.
const TEST_KEY: &str = include_str!("../tests/data/rs256-test-key.pk8.b64");

pub(crate) fn rsa_key() -> Result<RsaKeyPair, Box<dyn std::error::Error>> {
    let der = STANDARD.decode(TEST_KEY.trim())?;
    Ok(RsaKeyPair::from_pkcs8(&der).map_err(|_| "test key")?)
}

pub(crate) fn rsa_jwks(kid: &str) -> Result<String, Box<dyn std::error::Error>> {
    let public = RsaPublicKeyComponents::<Vec<u8>>::from(rsa_key()?.public());
    Ok(format!(
        r#"{{"keys":[{{"kty":"RSA","use":"sig","kid":"{kid}","n":"{}","e":"{}"}}]}}"#,
        URL_SAFE_NO_PAD.encode(public.n),
        URL_SAFE_NO_PAD.encode(public.e),
    ))
}

#[expect(
    clippy::disallowed_methods,
    reason = "ring signs and generates test keys only with the operating system's RNG"
)]
pub(crate) fn rs256(header: &str, claims: &str) -> Result<String, Box<dyn std::error::Error>> {
    let input = format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(header),
        URL_SAFE_NO_PAD.encode(claims)
    );
    let key = rsa_key()?;
    let mut signature = vec![0; key.public().modulus_len()];
    key.sign(
        &RSA_PKCS1_SHA256,
        &SystemRandom::new(),
        input.as_bytes(),
        &mut signature,
    )
    .map_err(|_| "sign")?;
    Ok(format!("{input}.{}", URL_SAFE_NO_PAD.encode(signature)))
}

#[expect(
    clippy::disallowed_methods,
    reason = "ring signs and generates test keys only with the operating system's RNG"
)]
fn p256_key() -> Result<EcdsaKeyPair, Box<dyn std::error::Error>> {
    let rng = SystemRandom::new();
    let der =
        EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).map_err(|_| "gen")?;
    Ok(
        EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, der.as_ref(), &rng)
            .map_err(|_| "key")?,
    )
}

#[expect(
    clippy::disallowed_methods,
    reason = "ring signs and generates test keys only with the operating system's RNG"
)]
fn es256(
    key: &EcdsaKeyPair,
    header: &str,
    claims: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let input = format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(header),
        URL_SAFE_NO_PAD.encode(claims)
    );
    let signature = key
        .sign(&SystemRandom::new(), input.as_bytes())
        .map_err(|_| "sign")?;
    Ok(format!(
        "{input}.{}",
        URL_SAFE_NO_PAD.encode(signature.as_ref())
    ))
}

fn p256_jwks(key: &EcdsaKeyPair, kid: &str) -> String {
    let point = key.public_key().as_ref();
    format!(
        r#"{{"keys":[{{"kty":"EC","crv":"P-256","use":"sig","kid":"{kid}","x":"{}","y":"{}"}}]}}"#,
        URL_SAFE_NO_PAD.encode(&point[1..33]),
        URL_SAFE_NO_PAD.encode(&point[33..65]),
    )
}

const HEADER: &str = r#"{"alg":"RS256","typ":"JWT","kid":"k1"}"#;
const CLAIMS: &str = r#"{"iss":"https://sts.windows.net/t/","aud":["a","b"],"exp":2000000000,"oid":"o","appid":"app","roles":["Reader"]}"#;

#[test]
fn rs256_signature_verifies_against_the_matching_key() -> TestResult {
    let token = rs256(HEADER, CLAIMS)?;
    let jwt = Jwt::parse(&token)?;
    assert_eq!(jwt.claims.aud.values(), ["a", "b"]);
    assert_eq!(jwt.claims.oid.as_deref(), Some("o"));
    assert_eq!(jwt.claims.appid.as_deref(), Some("app"));
    assert_eq!(jwt.claims.roles, Some(vec!["Reader".to_owned()]));
    let keys = KeySet::from_jwks(rsa_jwks("k1")?.as_bytes())?;
    assert_eq!(jwt.verify(&keys, AllowedAlgorithms::all()), Ok(()));
    Ok(())
}

#[test]
fn es256_signature_verifies_against_the_matching_p256_key() -> TestResult {
    let key = p256_key()?;
    let token = es256(&key, r#"{"alg":"ES256","kid":"ec"}"#, CLAIMS)?;
    let keys = KeySet::from_jwks(p256_jwks(&key, "ec").as_bytes())?;
    assert_eq!(
        Jwt::parse(&token)?.verify(&keys, AllowedAlgorithms::all()),
        Ok(())
    );
    let other = KeySet::from_jwks(p256_jwks(&p256_key()?, "ec").as_bytes())?;
    assert_eq!(
        Jwt::parse(&token)?.verify(&other, AllowedAlgorithms::all()),
        Err(JwtError::BadSignature)
    );
    Ok(())
}

#[test]
fn a_tampered_payload_or_foreign_key_is_rejected() -> TestResult {
    let token = rs256(HEADER, CLAIMS)?;
    let mut parts = token.split('.');
    let (Some(head), Some(_), Some(signature)) = (parts.next(), parts.next(), parts.next()) else {
        return Err("split".into());
    };
    let forged = format!(
        "{head}.{}.{signature}",
        URL_SAFE_NO_PAD.encode(CLAIMS.replace("\"o\"", "\"admin\""))
    );
    let keys = KeySet::from_jwks(rsa_jwks("k1")?.as_bytes())?;
    assert_eq!(
        Jwt::parse(&forged)?.verify(&keys, AllowedAlgorithms::all()),
        Err(JwtError::BadSignature)
    );
    let other = KeySet::from_jwks(rsa_jwks("other")?.as_bytes())?;
    assert_eq!(
        Jwt::parse(&token)?.verify(&other, AllowedAlgorithms::all()),
        Err(JwtError::UnknownKey)
    );
    Ok(())
}

#[test]
fn only_rs256_and_es256_are_accepted_and_only_with_their_key_type() -> TestResult {
    let rsa = KeySet::from_jwks(rsa_jwks("k1")?.as_bytes())?;
    for alg in ["none", "HS256", "RS384", "PS256", "ES384"] {
        let token = rs256(&format!(r#"{{"alg":"{alg}","kid":"k1"}}"#), CLAIMS)?;
        assert_eq!(
            Jwt::parse(&token)?.verify(&rsa, AllowedAlgorithms::all()),
            Err(JwtError::UnsupportedAlgorithm),
            "{alg}"
        );
    }
    let relabelled = rs256(r#"{"alg":"ES256","kid":"k1"}"#, CLAIMS)?;
    assert_eq!(
        Jwt::parse(&relabelled)?.verify(&rsa, AllowedAlgorithms::all()),
        Err(JwtError::UnknownKey)
    );
    let key = p256_key()?;
    let ec = KeySet::from_jwks(p256_jwks(&key, "k1").as_bytes())?;
    let as_rsa = es256(&key, r#"{"alg":"RS256","kid":"k1"}"#, CLAIMS)?;
    assert_eq!(
        Jwt::parse(&as_rsa)?.verify(&ec, AllowedAlgorithms::all()),
        Err(JwtError::UnknownKey)
    );
    Ok(())
}

#[test]
fn a_token_without_kid_tries_every_key_of_its_type() -> TestResult {
    let token = rs256(r#"{"alg":"RS256"}"#, CLAIMS)?;
    let keys = KeySet::from_jwks(rsa_jwks("anything")?.as_bytes())?;
    assert_eq!(
        Jwt::parse(&token)?.verify(&keys, AllowedAlgorithms::all()),
        Ok(())
    );
    Ok(())
}

#[test]
fn malformed_tokens_do_not_parse() {
    let oversized = "x".repeat(MAX_TOKEN_BYTES + 1);
    for token in ["", "a.b", "a.b.c.d", "!!.!!.!!", oversized.as_str()] {
        assert!(Jwt::parse(token).is_err(), "{token:.20}");
    }
    let not_json = URL_SAFE_NO_PAD.encode("nope");
    assert!(Jwt::parse(&format!("{not_json}.{not_json}.")).is_err());
    let unsigned = format!(
        "{}.{}.",
        URL_SAFE_NO_PAD.encode(r#"{"alg":"none"}"#),
        URL_SAFE_NO_PAD.encode(CLAIMS)
    );
    assert!(Jwt::parse(&unsigned).is_ok());
}

#[test]
fn jwks_keeps_only_rsa_and_p256_signature_keys() {
    let skipped = r#"{"keys":[{"kty":"EC","crv":"P-384","x":"AA","y":"AA"},
        {"kty":"RSA","use":"enc","n":"AQAB","e":"AQAB"},{"kty":"oct","k":"AA"}]}"#;
    assert_eq!(
        KeySet::from_jwks(skipped.as_bytes()).err(),
        Some(JwtError::NoUsableKeys)
    );
    assert_eq!(KeySet::from_jwks(b"{}").err(), Some(JwtError::InvalidJwks));
    assert_eq!(
        KeySet::from_jwks(br#"{"keys":[{"kty":"RSA","n":"AQAB"}]}"#).err(),
        Some(JwtError::InvalidKeyMaterial)
    );
    assert_eq!(
        KeySet::from_jwks(br#"{"keys":[{"kty":"EC","crv":"P-256","x":"AAAA","y":"AAAA"}]}"#).err(),
        Some(JwtError::InvalidKeyMaterial)
    );
}

#[test]
fn rs256_only_policy_rejects_p256_only_jwks_and_excludes_p256_from_mixed_jwks() -> TestResult {
    let ec_key = p256_key()?;
    let ec_only = p256_jwks(&ec_key, "ec1");
    assert_eq!(
        KeySet::from_jwks_with_algorithms(ec_only.as_bytes(), AllowedAlgorithms::rs256_only())
            .err(),
        Some(JwtError::NoUsableKeys)
    );

    let rsa_public = RsaPublicKeyComponents::<Vec<u8>>::from(rsa_key()?.public());
    let point = ec_key.public_key().as_ref();
    let mixed = format!(
        r#"{{"keys":[
            {{"kty":"RSA","use":"sig","kid":"rsa1","n":"{}","e":"{}"}},
            {{"kty":"EC","crv":"P-256","use":"sig","kid":"ec1","x":"{}","y":"{}"}}
        ]}}"#,
        URL_SAFE_NO_PAD.encode(rsa_public.n),
        URL_SAFE_NO_PAD.encode(rsa_public.e),
        URL_SAFE_NO_PAD.encode(&point[1..33]),
        URL_SAFE_NO_PAD.encode(&point[33..65]),
    );
    let rsa_only_keys =
        KeySet::from_jwks_with_algorithms(mixed.as_bytes(), AllowedAlgorithms::rs256_only())?;
    assert_eq!(rsa_only_keys.len(), 1);

    let rs_token = rs256(r#"{"alg":"RS256","kid":"rsa1"}"#, CLAIMS)?;
    let es_token = es256(&ec_key, r#"{"alg":"ES256","kid":"ec1"}"#, CLAIMS)?;
    assert_eq!(
        Jwt::parse(&rs_token)?.verify(&rsa_only_keys, AllowedAlgorithms::rs256_only()),
        Ok(())
    );
    assert_eq!(
        Jwt::parse(&es_token)?.verify(&rsa_only_keys, AllowedAlgorithms::rs256_only()),
        Err(JwtError::UnsupportedAlgorithm)
    );
    assert_eq!(
        Jwt::parse(&es_token)?.verify(&rsa_only_keys, AllowedAlgorithms::all()),
        Err(JwtError::UnknownKey),
        "P-256 key was never loaded into the RS256-only key set"
    );

    let es_only_keys =
        KeySet::from_jwks_with_algorithms(mixed.as_bytes(), AllowedAlgorithms::es256_only())?;
    assert_eq!(es_only_keys.len(), 1);
    assert_eq!(
        Jwt::parse(&es_token)?.verify(&es_only_keys, AllowedAlgorithms::es256_only()),
        Ok(())
    );
    assert_eq!(
        Jwt::parse(&rs_token)?.verify(&es_only_keys, AllowedAlgorithms::es256_only()),
        Err(JwtError::UnsupportedAlgorithm)
    );
    assert_eq!(
        KeySet::from_jwks_with_algorithms(
            rsa_jwks("rsa1")?.as_bytes(),
            AllowedAlgorithms::es256_only()
        )
        .err(),
        Some(JwtError::NoUsableKeys)
    );
    Ok(())
}

#[test]
fn rs256_only_skips_malformed_ec_entries_without_failing_valid_rsa_keys() -> TestResult {
    let rsa_public = RsaPublicKeyComponents::<Vec<u8>>::from(rsa_key()?.public());
    let doc = format!(
        r#"{{"keys":[
            {{"kty":"EC","crv":"P-256","use":"sig","kid":"bad-ec","x":"short","y":"short"}},
            {{"kty":"RSA","use":"sig","kid":"rsa1","n":"{}","e":"{}"}}
        ]}}"#,
        URL_SAFE_NO_PAD.encode(rsa_public.n),
        URL_SAFE_NO_PAD.encode(rsa_public.e),
    );
    let keys = KeySet::from_jwks_with_algorithms(doc.as_bytes(), AllowedAlgorithms::rs256_only())?;
    assert_eq!(keys.len(), 1);
    Ok(())
}

#[test]
fn deeply_nested_documents_are_errors_not_stack_overflows() {
    let nested = format!("{}1{}", "[".repeat(100_000), "]".repeat(100_000));
    let claims = URL_SAFE_NO_PAD.encode(format!(r#"{{"aud":{nested}}}"#));
    let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"RS256"}"#);
    assert!(Jwt::parse(&format!("{header}.{claims}.AAAA")).is_err());
    assert!(KeySet::from_jwks(format!(r#"{{"keys":{nested}}}"#).as_bytes()).is_err());
}
