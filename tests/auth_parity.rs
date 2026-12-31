//! Cross-crate authentication and ABAC parity conformance suite (`T-218`).
//!
//! Exercises the exact same security invariants against both `axa::paseto::Guard` (with
//! a registered external `TokenVerifier` / `axa::oidc::OidcVerifier`) and
//! `axa::keycloak::Guard` (with a registered `PasetoVerifier`), proving the standalone
//! Keycloak copy and the PASETO+OIDC stack stay in lockstep on every refusal status,
//! header, RFC 9457 body, path boundary, obligation check, and tenant boundary.

#![cfg(all(feature = "paseto", feature = "oidc", feature = "keycloak"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "RCA-SCOPE-4: integration test helpers may unwrap"
)]

use std::{collections::BTreeMap, sync::Arc};

use axa::{
    keycloak::{self as kc, PasetoVerifier as KcPasetoVerifier},
    oidc::{
        OidcSettings, OidcVerifier,
        jsonwebtoken::{Algorithm, EncodingKey, Header, jwk::JwkSet},
    },
    paseto::{
        self as pa, TokenVerifier, VerifyFuture,
        authentication_verifier::{self as av, ReloadablePolicy, ReloadableVerifier, Verifier},
    },
};
use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode, header},
    middleware::from_fn_with_state,
    routing::{delete, get, post},
};
use serde_json::{Value, json};
use tower::ServiceExt as _;

const POLICY_JSON: &str = r#"{
    "rules": [
        {
            "name": "audited-read-obligation",
            "effect": "allow",
            "actions": ["read"],
            "when": { "needs_obligation": ["yes"] },
            "obligations": ["unhandled_obligation"]
        },
        {
            "name": "read-any",
            "effect": "allow",
            "actions": ["read"],
            "when": {}
        },
        {
            "name": "write-writers",
            "effect": "allow",
            "actions": ["write"],
            "when": { "access": ["write", "admin"] }
        },
        {
            "name": "delete-admins",
            "effect": "allow",
            "actions": ["destructive"],
            "when": { "access": ["admin"] }
        }
    ]
}"#;

/// Deterministic offline verifier mapping named synthetic tokens (`v4.public.<case>`)
/// onto identical claims for both `axa-paseto-auth` and `axa-keycloak-auth`.
struct ParityTokens;

impl ParityTokens {
    fn claims_for(token: &str) -> Result<BTreeMap<String, Vec<String>>, &'static str> {
        match token {
            "v4.public.reader-acme" => Ok(BTreeMap::from([("tenant".into(), vec!["acme".into()])])),
            "v4.public.writer-acme" => Ok(BTreeMap::from([
                ("tenant".into(), vec!["acme".into()]),
                ("access".into(), vec!["write".into()]),
            ])),
            "v4.public.admin-acme" => Ok(BTreeMap::from([
                ("tenant".into(), vec!["acme".into()]),
                ("access".into(), vec!["admin".into()]),
            ])),
            "v4.public.no-tenant" => Ok(BTreeMap::from([("access".into(), vec!["write".into()])])),
            "v4.public.suspended-tenant" => {
                Ok(BTreeMap::from([("tenant".into(), vec!["blocked".into()])]))
            }
            "v4.public.obligated" => Ok(BTreeMap::from([
                ("tenant".into(), vec!["acme".into()]),
                ("needs_obligation".into(), vec!["yes".into()]),
            ])),
            _ => Err("invalid token"),
        }
    }
}

impl TokenVerifier for ParityTokens {
    fn matches(&self, token: &str) -> bool {
        token.starts_with("v4.public.")
    }

    fn verify<'a>(&'a self, token: &'a str) -> VerifyFuture<'a> {
        Box::pin(async move {
            let attrs = Self::claims_for(token).map_err(str::to_string)?;
            serde_json::from_value(json!({
                "sub": "u-1", "email": "u@example.org", "name": "U",
                "iss": "parity", "aud": "svc", "exp": 4_102_444_800_i64,
                "iat": 0_i64, "sid": "s1", "attrs": attrs,
            }))
            .map_err(|e| e.to_string())
        })
    }
}

impl KcPasetoVerifier for ParityTokens {
    fn verify(&self, token: &str) -> Result<kc::Claims, kc::VerifyError> {
        let attrs =
            Self::claims_for(token).map_err(|e| kc::VerifyError::Keycloak(e.to_string()))?;
        Ok(kc::Claims {
            sub: "u-1".to_string(),
            email: "u@example.org".to_string(),
            name: "U".to_string(),
            iss: "parity".to_string(),
            aud: "svc".to_string(),
            exp: 4_102_444_800,
            iat: 0,
            nbf: None,
            sid: "s1".to_string(),
            scope: Vec::new(),
            roles: Vec::new(),
            attrs,
        })
    }
}

fn paseto_parity_router() -> Router {
    let empty = Verifier::from_paseto_keys_value(&json!({ "keys": [] }), "parity", "svc").unwrap();
    let policy: av::Policy = serde_json::from_str(POLICY_JSON).unwrap();
    let guard = Arc::new(
        pa::Guard::new(
            pa::GuardConfig::new("item")
                .public_path("/public-exact")
                .public_prefix("/docs")
                .destructive_post_suffix("/merge"),
            Arc::new(ReloadableVerifier::new(empty)),
            Arc::new(ReloadablePolicy::new(policy)),
        )
        .with_verifier(Arc::new(ParityTokens)),
    );
    let suspended = pa::SuspendedCheck::new(|tenant: &pa::Tenant| tenant.as_str() == "blocked");
    Router::new()
        .route("/public-exact", get(|| async { "pub" }))
        .route("/docs/guide", get(|| async { "doc" }))
        .route("/docs-secret", get(|| async { "secret" }))
        .route(
            "/api/items",
            get(|t: pa::Tenant| async move { t.as_str().to_string() }).post(|| async { "created" }),
        )
        .route("/api/items/merge", post(|| async { "merged" }))
        .route("/api/items/merge/", post(|| async { "merged-slash" }))
        .route("/api/items/1", delete(|| async { "deleted" }))
        .layer(from_fn_with_state(suspended, pa::refuse_suspended))
        .layer(from_fn_with_state(guard, pa::middleware))
}

fn keycloak_parity_router() -> Router {
    let settings = kc::KeycloakSettings {
        url: "https://id.example.invalid".to_string(),
        realm: "parity".to_string(),
        audiences: vec!["svc".to_string()],
        role_map: BTreeMap::new(),
        require_verified_email: true,
    };
    let verifier = Arc::new(kc::KeycloakVerifier::new(settings).unwrap());
    let policy: kc::Policy = serde_json::from_str(POLICY_JSON).unwrap();
    let guard = Arc::new(
        kc::Guard::new(
            kc::GuardConfig::new("item")
                .public_path("/public-exact")
                .public_prefix("/docs")
                .destructive_post_suffix("/merge"),
            verifier,
            Arc::new(kc::ReloadablePolicy::new(policy)),
        )
        .with_paseto(Arc::new(ParityTokens)),
    );
    let suspended = kc::SuspendedCheck::new(|tenant: &kc::Tenant| tenant.as_str() == "blocked");
    Router::new()
        .route("/public-exact", get(|| async { "pub" }))
        .route("/docs/guide", get(|| async { "doc" }))
        .route("/docs-secret", get(|| async { "secret" }))
        .route(
            "/api/items",
            get(|t: kc::Tenant| async move { t.as_str().to_string() }).post(|| async { "created" }),
        )
        .route("/api/items/merge", post(|| async { "merged" }))
        .route("/api/items/merge/", post(|| async { "merged-slash" }))
        .route("/api/items/1", delete(|| async { "deleted" }))
        .layer(from_fn_with_state(suspended, kc::refuse_suspended))
        .layer(from_fn_with_state(guard, kc::middleware))
}

async fn call(
    app: &Router,
    method: &str,
    uri: &str,
    token: Option<&str>,
) -> (StatusCode, Option<String>, Option<String>, Vec<u8>) {
    let mut req = Request::builder().method(method).uri(uri);
    if let Some(tok) = token {
        req = req.header(header::AUTHORIZATION, format!("Bearer {tok}"));
    }
    let resp = app
        .clone()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let ct = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let www = resp
        .headers()
        .get(header::WWW_AUTHENTICATE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap()
        .to_vec();
    (status, ct, www, body)
}

const PARITY_CASES: &[(&str, &str, Option<&str>, StatusCode)] = &[
    // Public paths & segment boundaries.
    ("GET", "/public-exact", None, StatusCode::OK),
    ("GET", "/docs/guide", None, StatusCode::OK),
    ("GET", "/docs-secret", None, StatusCode::UNAUTHORIZED),
    (
        "GET",
        "/docs/..%2fapi/items",
        None,
        StatusCode::UNAUTHORIZED,
    ),
    // Missing / invalid tokens -> 401.
    ("GET", "/api/items", None, StatusCode::UNAUTHORIZED),
    (
        "GET",
        "/api/items",
        Some("v4.public.unknown"),
        StatusCode::UNAUTHORIZED,
    ),
    (
        "GET",
        "/api/items",
        Some("garbage"),
        StatusCode::UNAUTHORIZED,
    ),
    // Valid token, tenant & role enforcement.
    (
        "GET",
        "/api/items",
        Some("v4.public.reader-acme"),
        StatusCode::OK,
    ),
    (
        "POST",
        "/api/items",
        Some("v4.public.reader-acme"),
        StatusCode::FORBIDDEN,
    ),
    (
        "POST",
        "/api/items",
        Some("v4.public.writer-acme"),
        StatusCode::OK,
    ),
    // Destructive POST suffix + trailing-slash anti-downgrade.
    (
        "POST",
        "/api/items/merge",
        Some("v4.public.writer-acme"),
        StatusCode::FORBIDDEN,
    ),
    (
        "POST",
        "/api/items/merge/",
        Some("v4.public.writer-acme"),
        StatusCode::FORBIDDEN,
    ),
    (
        "POST",
        "/api/items/merge",
        Some("v4.public.admin-acme"),
        StatusCode::OK,
    ),
    (
        "DELETE",
        "/api/items/1",
        Some("v4.public.writer-acme"),
        StatusCode::FORBIDDEN,
    ),
    (
        "DELETE",
        "/api/items/1",
        Some("v4.public.admin-acme"),
        StatusCode::OK,
    ),
    // Missing tenant & suspended tenant -> 403.
    (
        "GET",
        "/api/items",
        Some("v4.public.no-tenant"),
        StatusCode::FORBIDDEN,
    ),
    (
        "GET",
        "/api/items",
        Some("v4.public.suspended-tenant"),
        StatusCode::FORBIDDEN,
    ),
    // Undeclared obligation -> 403.
    (
        "GET",
        "/api/items",
        Some("v4.public.obligated"),
        StatusCode::FORBIDDEN,
    ),
];

#[tokio::test]
async fn paseto_and_keycloak_guards_enforce_identical_security_contracts() {
    let paseto_app = paseto_parity_router();
    let keycloak_app = keycloak_parity_router();

    for &(method, uri, tok, expected) in PARITY_CASES {
        let p = call(&paseto_app, method, uri, tok).await;
        let k = call(&keycloak_app, method, uri, tok).await;
        assert_eq!(p.0, expected, "paseto mismatch on {method} {uri} {tok:?}");
        assert_eq!(k.0, expected, "keycloak mismatch on {method} {uri} {tok:?}");
        assert_eq!(p.0, k.0, "status drift on {method} {uri}");
        if expected == StatusCode::UNAUTHORIZED {
            assert_eq!(p.2.as_deref(), Some("Bearer"), "paseto WWW-Authenticate");
            assert_eq!(k.2.as_deref(), Some("Bearer"), "keycloak WWW-Authenticate");
        } else if expected == StatusCode::FORBIDDEN {
            assert_eq!(p.2, None, "paseto 403 must not carry WWW-Authenticate");
            assert_eq!(k.2, None, "keycloak 403 must not carry WWW-Authenticate");
        }
        if expected.is_client_error() {
            assert_eq!(p.1.as_deref(), Some("application/problem+json"));
            assert_eq!(k.1.as_deref(), Some("application/problem+json"));
            let pj: Value = serde_json::from_slice(&p.3).unwrap();
            let kj: Value = serde_json::from_slice(&k.3).unwrap();
            assert_eq!(
                pj["status"], kj["status"],
                "problem status on {method} {uri}"
            );
            assert_eq!(pj["code"], kj["code"], "problem code on {method} {uri}");
            assert!(!pj.to_string().contains("unhandled_obligation"));
            assert!(!kj.to_string().contains("unhandled_obligation"));
        }
    }
}

#[tokio::test]
async fn paseto_guard_with_oidc_verifier_enforces_same_policy_and_tenant_contract() {
    const EC_DER: &[u8] = &[
        0x30, 0x81, 0x87, 0x02, 0x01, 0x00, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d,
        0x02, 0x01, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x04, 0x6d, 0x30,
        0x6b, 0x02, 0x01, 0x01, 0x04, 0x20, 0x9b, 0xab, 0xa9, 0x80, 0xaa, 0x6b, 0x11, 0xda, 0x2c,
        0xa4, 0xcc, 0x79, 0x15, 0x43, 0x2d, 0x17, 0x6b, 0xf1, 0x76, 0x5b, 0x15, 0xdd, 0xc1, 0x46,
        0x7e, 0x79, 0xfe, 0x7c, 0xdb, 0xc2, 0xa0, 0xfd, 0xa1, 0x44, 0x03, 0x42, 0x00, 0x04, 0x62,
        0x7c, 0x1e, 0x0b, 0x2a, 0x00, 0x3c, 0xec, 0xe8, 0x88, 0x5f, 0x19, 0x94, 0x6d, 0x98, 0x49,
        0xcf, 0xb6, 0x2e, 0x09, 0xc0, 0xa6, 0x19, 0xcf, 0xe0, 0xb4, 0x88, 0x53, 0xca, 0x5f, 0x82,
        0x64, 0x94, 0x4d, 0xbc, 0x80, 0x3a, 0x2c, 0xb6, 0xf7, 0x3d, 0xf2, 0x87, 0x15, 0xb5, 0xc3,
        0xb6, 0xbd, 0xdf, 0xa1, 0x53, 0xaa, 0x5a, 0xc6, 0xee, 0x9d, 0xc8, 0x1c, 0x31, 0x79, 0xbe,
        0xfe, 0xf7, 0x7b,
    ];
    let jwks: JwkSet = serde_json::from_value(json!({ "keys": [{
        "kty": "EC", "crv": "P-256", "kid": "k1", "use": "sig", "alg": "ES256",
        "x": "YnweCyoAPOzoiF8ZlG2YSc-2LgnAphnP4LSIU8pfgmQ",
        "y": "lE28gDostvc98ocVtcO2vd-hU6paxu6dyBwxeb7-93s",
    }]}))
    .unwrap();
    let mut cfg =
        OidcSettings::new("https://id.example.org/oidc", vec!["svc".to_string()]).unwrap();
    cfg.role_map.insert(
        "acme-editor".to_string(),
        BTreeMap::from([
            ("access".into(), vec!["write".into()]),
            ("tenant".into(), vec!["acme".into()]),
        ]),
    );
    let oidc = Arc::new(OidcVerifier::with_keys(cfg, jwks).unwrap());
    let empty = Verifier::from_paseto_keys_value(&json!({ "keys": [] }), "parity", "svc").unwrap();
    let guard = Arc::new(
        pa::Guard::new(
            pa::GuardConfig::new("item"),
            Arc::new(ReloadableVerifier::new(empty)),
            Arc::new(ReloadablePolicy::new(av::Policy::default_policy())),
        )
        .with_verifier(oidc),
    );
    let app = Router::new()
        .route(
            "/api/items",
            post(|t: pa::Tenant| async move { t.as_str().to_string() }),
        )
        .layer(from_fn_with_state(guard, pa::middleware));

    let mut header = Header::new(Algorithm::ES256);
    header.kid = Some("k1".to_string());
    let jwt = axa::oidc::jsonwebtoken::encode(
        &header,
        &json!({
            "sub": "u-oidc", "email": "u@example.org", "email_verified": true,
            "iss": "https://id.example.org/oidc", "aud": "svc",
            "exp": 4_102_444_800_i64, "roles": ["acme-editor"],
        }),
        &EncodingKey::from_ec_der(EC_DER),
    )
    .unwrap();

    let ok = call(&app, "POST", "/api/items", Some(&jwt)).await;
    assert_eq!(ok.0, StatusCode::OK);
    assert_eq!(ok.3, b"acme");
}
