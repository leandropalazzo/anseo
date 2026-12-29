//! Story 66.1 AC1 — adversarial battery for `WorkOsTokenVerifier`.
//!
//! Keys are generated per run; discovery and JWKS are served by a local mock.

use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use anseo_authn::{AuthnError, WorkOsConfig, WorkOsTokenVerifier};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use jsonwebtoken::{encode, Algorithm, EncodingKey, Header};
use rsa::pkcs1::EncodeRsaPrivateKey;
use rsa::traits::PublicKeyParts;
use rsa::RsaPrivateKey;
use serde_json::{json, Value};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const CLIENT_ID: &str = "client_test_66";
const ISSUER: &str = "https://auth.example.test/user_management/client_test_66";
const KID: &str = "kid-1";

fn key(cell: &'static OnceLock<RsaPrivateKey>) -> &'static RsaPrivateKey {
    cell.get_or_init(|| RsaPrivateKey::new(&mut rand::thread_rng(), 2048).expect("rsa key"))
}

fn signing_key() -> &'static RsaPrivateKey {
    static CELL: OnceLock<RsaPrivateKey> = OnceLock::new();
    key(&CELL)
}

fn attacker_key() -> &'static RsaPrivateKey {
    static CELL: OnceLock<RsaPrivateKey> = OnceLock::new();
    key(&CELL)
}

fn encoding(key: &RsaPrivateKey) -> EncodingKey {
    EncodingKey::from_rsa_der(key.to_pkcs1_der().expect("pkcs1").as_bytes())
}

fn jwks() -> Value {
    let public = signing_key().to_public_key();
    json!({ "keys": [{
        "kty": "RSA", "use": "sig", "alg": "RS256", "kid": KID,
        "n": URL_SAFE_NO_PAD.encode(public.n().to_bytes_be()),
        "e": URL_SAFE_NO_PAD.encode(public.e().to_bytes_be()),
    }]})
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn claims() -> Value {
    json!({
        "sub": "user_01ABC", "sid": "session_01ABC", "iss": ISSUER,
        "client_id": CLIENT_ID, "org_id": "org_01ABC", "role": "admin",
        "iat": now(), "exp": now() + 600,
    })
}

fn with(name: &str, value: Value) -> Value {
    let mut c = claims();
    c[name] = value;
    c
}

fn without(name: &str) -> Value {
    let mut c = claims();
    c.as_object_mut().unwrap().remove(name);
    c
}

fn sign_as(alg: Algorithm, kid: &str, claims: &Value, key: &EncodingKey) -> String {
    let mut header = Header::new(alg);
    header.kid = Some(kid.into());
    encode(&header, claims, key).expect("sign")
}

fn sign(claims: &Value) -> String {
    sign_as(Algorithm::RS256, KID, claims, &encoding(signing_key()))
}

async fn mock_idp() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(format!(
            "/user_management/{CLIENT_ID}/.well-known/openid-configuration"
        )))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "issuer": ISSUER,
            "jwks_uri": format!("{}/sso/jwks/{CLIENT_ID}", server.uri()),
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/sso/jwks/{CLIENT_ID}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(jwks()))
        .mount(&server)
        .await;
    server
}

fn config(server: &MockServer) -> WorkOsConfig {
    WorkOsConfig {
        client_id: CLIENT_ID.into(),
        api_base_url: Some(server.uri()),
        ..Default::default()
    }
}

async fn verifier(server: &MockServer) -> WorkOsTokenVerifier {
    WorkOsTokenVerifier::from_config(config(server))
        .await
        .expect("discovery")
}

async fn jwks_fetches(server: &MockServer) -> usize {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path().starts_with("/sso/jwks/"))
        .count()
}

#[tokio::test]
async fn valid_token_returns_claims_via_discovery() {
    let server = mock_idp().await;
    let v = verifier(&server).await;
    assert_eq!(v.issuer(), ISSUER);
    let c = v.verify(&sign(&claims())).await.expect("valid");
    assert_eq!(c.sub, "user_01ABC");
    assert_eq!(c.sid, "session_01ABC");
    assert_eq!(c.org_id.as_deref(), Some("org_01ABC"));
    assert_eq!(c.role.as_deref(), Some("admin"));
    // Legacy `mfa`, of any type, is not read.
    v.verify(&sign(&with("mfa", json!("not-a-bool"))))
        .await
        .expect("mfa claim ignored");
    // Small skew is tolerated.
    v.verify(&sign(&with("iat", json!(now() + 30))))
        .await
        .expect("iat within skew");
    v.verify(&sign(&with("exp", json!(now() - 30))))
        .await
        .expect("exp within skew");
}

#[tokio::test]
async fn hostile_claims_are_rejected() {
    let server = mock_idp().await;
    let v = verifier(&server).await;
    let cases: Vec<(&str, Value)> = vec![
        ("expired", with("exp", json!(now() - 120))),
        ("missing exp", without("exp")),
        ("future iat", with("iat", json!(now() + 120))),
        ("missing iat", without("iat")),
        ("future nbf", with("nbf", json!(now() + 120))),
        ("wrong iss", with("iss", json!("https://evil.example"))),
        ("missing iss", without("iss")),
        ("iss as array", with("iss", json!([ISSUER]))),
        ("wrong client_id", with("client_id", json!("client_other"))),
        ("missing client_id", without("client_id")),
        ("foreign aud", with("aud", json!("someone-else"))),
        ("missing sub", without("sub")),
        ("empty sub", with("sub", json!(""))),
        ("missing sid", without("sid")),
        ("blank sid", with("sid", json!("  "))),
        ("numeric org_id", with("org_id", json!(7))),
    ];
    for (name, claims) in cases {
        assert!(v.verify(&sign(&claims)).await.is_err(), "{name} accepted");
    }
}

#[tokio::test]
async fn bad_signature_is_rejected() {
    let server = mock_idp().await;
    let v = verifier(&server).await;
    let forged = sign_as(Algorithm::RS256, KID, &claims(), &encoding(attacker_key()));
    assert!(matches!(
        v.verify(&forged).await,
        Err(AuthnError::InvalidSignature)
    ));

    // Payload swapped under a genuine signature.
    let genuine = sign(&claims());
    let parts: Vec<&str> = genuine.split('.').collect();
    let payload = URL_SAFE_NO_PAD.encode(with("role", json!("owner")).to_string());
    let tampered = format!("{}.{payload}.{}", parts[0], parts[2]);
    assert!(matches!(
        v.verify(&tampered).await,
        Err(AuthnError::InvalidSignature)
    ));
}

#[tokio::test]
async fn every_non_rs256_algorithm_is_rejected() {
    let server = mock_idp().await;
    let v = verifier(&server).await;

    for alg in ["none", "None", "NONE"] {
        let header = URL_SAFE_NO_PAD.encode(json!({"alg": alg, "kid": KID}).to_string());
        let payload = URL_SAFE_NO_PAD.encode(claims().to_string());
        let token = format!("{header}.{payload}.");
        assert!(matches!(v.verify(&token).await, Err(AuthnError::AlgNone)));
    }

    // HS256 keyed with the public modulus (algorithm-confusion attempt).
    let public = signing_key().to_public_key().n().to_bytes_be();
    let mut tokens = vec![sign_as(
        Algorithm::HS256,
        KID,
        &claims(),
        &EncodingKey::from_secret(&public),
    )];
    for alg in [Algorithm::RS384, Algorithm::RS512, Algorithm::PS256] {
        tokens.push(sign_as(alg, KID, &claims(), &encoding(signing_key())));
    }
    // ES256/ES384 are refused on the header alone.
    for alg in ["ES256", "ES384", "EdDSA"] {
        let header = URL_SAFE_NO_PAD.encode(json!({"alg": alg, "kid": KID}).to_string());
        let payload = URL_SAFE_NO_PAD.encode(claims().to_string());
        tokens.push(format!("{header}.{payload}.c2ln"));
    }
    for token in tokens {
        assert!(matches!(
            v.verify(&token).await,
            Err(AuthnError::UnsupportedAlgorithm(_))
        ));
    }
    assert_eq!(jwks_fetches(&server).await, 0, "rejected before key lookup");
}

#[tokio::test]
async fn unknown_kid_refreshes_exactly_once() {
    let server = mock_idp().await;
    let v = verifier(&server).await;
    v.verify(&sign(&claims())).await.expect("warm the cache");
    assert_eq!(jwks_fetches(&server).await, 1);
    v.verify(&sign(&claims())).await.expect("cached");
    assert_eq!(jwks_fetches(&server).await, 1);

    let unknown = sign_as(
        Algorithm::RS256,
        "kid-rotated",
        &claims(),
        &encoding(signing_key()),
    );
    assert!(matches!(
        v.verify(&unknown).await,
        Err(AuthnError::NoMatchingKey(_))
    ));
    assert_eq!(jwks_fetches(&server).await, 2);
}

#[tokio::test]
async fn unknown_kids_cannot_force_repeated_refreshes() {
    let server = mock_idp().await;
    let v = verifier(&server).await;
    v.verify(&sign(&claims())).await.expect("warm the cache");

    let forged: Vec<String> = (0..5)
        .map(|i| {
            sign_as(
                Algorithm::RS256,
                &format!("kid-forged-{i}"),
                &claims(),
                &encoding(signing_key()),
            )
        })
        .collect();
    for token in &forged {
        assert!(matches!(
            v.verify(token).await,
            Err(AuthnError::NoMatchingKey(_))
        ));
    }
    assert_eq!(jwks_fetches(&server).await, 2, "one refresh per window");
    v.verify(&sign(&claims()))
        .await
        .expect("known keys unaffected");
}

fn forged(kid: &str) -> String {
    sign_as(Algorithm::RS256, kid, &claims(), &encoding(signing_key()))
}

#[tokio::test]
async fn unknown_kids_before_any_load_cause_one_refresh() {
    let server = mock_idp().await;
    let v = verifier(&server).await;
    for i in 0..5 {
        assert!(matches!(
            v.verify(&forged(&format!("kid-forged-{i}"))).await,
            Err(AuthnError::NoMatchingKey(_))
        ));
    }
    assert_eq!(jwks_fetches(&server).await, 1, "one refresh per window");
    v.verify(&sign(&claims()))
        .await
        .expect("loaded keys verify");
}

#[tokio::test]
async fn a_failed_first_load_is_not_retried_within_the_cooldown() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    let v = WorkOsTokenVerifier::from_config(WorkOsConfig {
        client_id: CLIENT_ID.into(),
        issuer: Some(ISSUER.into()),
        jwks_url: Some(format!("{}/sso/jwks/{CLIENT_ID}", server.uri())),
        ..Default::default()
    })
    .await
    .expect("explicit urls");

    for token in [sign(&claims()), forged("kid-forged"), sign(&claims())] {
        assert!(matches!(
            v.verify(&token).await,
            Err(AuthnError::JwksFetch(_))
        ));
    }
    assert_eq!(jwks_fetches(&server).await, 1, "one attempt per window");
}

#[tokio::test]
async fn an_abandoned_first_load_still_completes() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(jwks())
                .set_delay(std::time::Duration::from_millis(300)),
        )
        .mount(&server)
        .await;
    let v = WorkOsTokenVerifier::from_config(WorkOsConfig {
        client_id: CLIENT_ID.into(),
        issuer: Some(ISSUER.into()),
        jwks_url: Some(format!("{}/sso/jwks/{CLIENT_ID}", server.uri())),
        ..Default::default()
    })
    .await
    .expect("explicit urls");
    let token = sign(&claims());
    let abandoned =
        tokio::time::timeout(std::time::Duration::from_millis(50), v.verify(&token)).await;
    assert!(abandoned.is_err(), "the caller gave up mid-fetch");
    v.verify(&token)
        .await
        .expect("the load finished without its caller");
    assert_eq!(jwks_fetches(&server).await, 1, "one fetch");
}

#[tokio::test]
async fn missing_kid_and_garbage_are_rejected() {
    let server = mock_idp().await;
    let v = verifier(&server).await;
    let no_kid = encode(
        &Header::new(Algorithm::RS256),
        &claims(),
        &encoding(signing_key()),
    )
    .unwrap();
    for token in [no_kid.as_str(), "", "abc", "a.b.c"] {
        assert!(v.verify(token).await.is_err(), "{token:?} accepted");
    }
}

#[tokio::test]
async fn configured_audience_is_required() {
    let server = mock_idp().await;
    let v = WorkOsTokenVerifier::from_config(WorkOsConfig {
        audience: Some("anseo-api".into()),
        ..config(&server)
    })
    .await
    .unwrap();
    assert!(matches!(
        v.verify(&sign(&claims())).await,
        Err(AuthnError::WrongAudience)
    ));
    v.verify(&sign(&with("aud", json!(["anseo-api"]))))
        .await
        .expect("configured audience present");
}

#[tokio::test]
async fn explicit_urls_skip_discovery_and_plain_http_is_refused() {
    let server = mock_idp().await;
    let v = WorkOsTokenVerifier::from_config(WorkOsConfig {
        client_id: CLIENT_ID.into(),
        issuer: Some(ISSUER.into()),
        jwks_url: Some(format!("{}/sso/jwks/{CLIENT_ID}", server.uri())),
        api_base_url: Some("http://127.0.0.1:1".into()),
        audience: None,
    })
    .await
    .expect("no discovery needed");
    v.verify(&sign(&claims())).await.expect("valid");

    let insecure = WorkOsTokenVerifier::from_config(WorkOsConfig {
        client_id: CLIENT_ID.into(),
        issuer: Some(ISSUER.into()),
        jwks_url: Some("http://keys.example.com/jwks".into()),
        ..Default::default()
    })
    .await;
    assert!(matches!(insecure, Err(AuthnError::Config(_))));
}

#[test]
fn default_discovery_url_is_the_application_openid_configuration() {
    let config = WorkOsConfig {
        client_id: "client_X".into(),
        ..Default::default()
    };
    assert_eq!(
        config.discovery_url(),
        "https://api.workos.com/user_management/client_X/.well-known/openid-configuration"
    );
}
