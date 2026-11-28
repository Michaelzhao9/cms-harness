//! What a member can do about their own account from any client, a browser or an app without cookies: end every
//! session they have (a lost phone, a shared computer), and change their password.

mod common;

use axum::http::{header, HeaderMap, Request, StatusCode};
use cms_harness::Shared;
use common::*;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

/// POST as a client without cookies: the member's token, if any, as `Authorization: Bearer`.
async fn call(app: &Shared, path: &str, body: Value, token: Option<&str>) -> (StatusCode, HeaderMap, Value) {
    let mut r = Request::post(path).header(header::CONTENT_TYPE, "application/json");
    if let Some(t) = token {
        r = r.header(header::AUTHORIZATION, format!("Bearer {t}"));
    }
    let resp = cms_harness::api::router(app.clone()).oneshot(r.body(axum::body::Body::from(body.to_string())).unwrap()).await.unwrap();
    let (status, headers) = (resp.status(), resp.headers().clone());
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, headers, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn me(app: &Shared, token: &str) -> Value {
    let r = Request::get("/api/v1/members/me").header(header::AUTHORIZATION, format!("Bearer {token}"));
    let resp = cms_harness::api::router(app.clone()).oneshot(r.body(axum::body::Body::empty()).unwrap()).await.unwrap();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice::<Value>(&bytes).unwrap()["member"].clone()
}

/// A member signed up, with login on: `(email, password)`.
async fn member(app: &Shared) -> (&'static str, &'static str) {
    ok(app, &builder(), "set_member_login", json!({"enabled": true, "note": "登录"}));
    publish_all(app);
    let (status, _, v) = call(app, "/api/v1/members/signup", json!({"email": "m@example.com", "password": "long-enough-1"}), None).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    ("m@example.com", "long-enough-1")
}

async fn login(app: &Shared, email: &str, password: &str) -> (StatusCode, Value) {
    let (status, _, v) = call(app, "/api/v1/members/login", json!({"email": email, "password": password, "session": "token"}), None).await;
    (status, v)
}

async fn token(app: &Shared, email: &str, password: &str) -> String {
    let (status, v) = login(app, email, password).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    v["token"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn a_member_ends_every_session_they_have() {
    let app = app();
    let (email, password) = member(&app).await;
    let (phone, laptop) = (token(&app, email, password).await, token(&app, email, password).await);
    assert!(me(&app, &phone).await.is_object() && me(&app, &laptop).await.is_object());

    // Logging out ends the one session, as before.
    assert_eq!(call(&app, "/api/v1/members/logout", json!({}), Some(&laptop)).await.0, StatusCode::OK);
    assert!(me(&app, &laptop).await.is_null() && me(&app, &phone).await.is_object());

    let tablet = token(&app, email, password).await;
    let (status, _, v) = call(&app, "/api/v1/members/logout", json!({"everywhere": true}), Some(&phone)).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["ended"], 3, "the phone's, the tablet's, and the one signing up opened: {v}");
    assert!(me(&app, &phone).await.is_null() && me(&app, &tablet).await.is_null());
    // The member can log in again at once.
    token(&app, email, password).await;
}

#[tokio::test]
async fn ending_every_session_is_only_for_one_s_own() {
    let app = app();
    let (email, password) = member(&app).await;
    let mine = token(&app, email, password).await;
    // Without a session there is nobody's sessions to end.
    let (status, _, v) = call(&app, "/api/v1/members/logout", json!({"everywhere": true}), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{v}");
    let (status, _, _) = call(&app, "/api/v1/members/logout", json!({"everywhere": true}), Some("0000")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(me(&app, &mine).await.is_object());
}

#[tokio::test]
async fn a_member_changes_their_password_and_the_other_sessions_end() {
    let app = app();
    let (email, password) = member(&app).await;
    let (here, elsewhere) = (token(&app, email, password).await, token(&app, email, password).await);

    let change = |old: &str, new: &str| json!({"password": old, "new_password": new});
    let (status, _, v) = call(&app, "/api/v1/members/password", change("not-the-password", "a-new-password-1"), Some(&here)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "the old password is asked: {v}");
    let (status, _, v) = call(&app, "/api/v1/members/password", change(password, "short"), Some(&here)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{v}");
    assert!(v["error"].as_str().unwrap().contains("10"), "{v}");
    let (status, _, _) = call(&app, "/api/v1/members/password", change(password, "a-new-password-1"), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "only from a session");

    let (status, _, v) = call(&app, "/api/v1/members/password", change(password, "a-new-password-1"), Some(&here)).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert!(me(&app, &here).await.is_object(), "the session it was changed from goes on");
    assert!(me(&app, &elsewhere).await.is_null(), "every other one ends");
    assert_eq!(login(&app, email, password).await.0, StatusCode::UNAUTHORIZED);
    token(&app, email, "a-new-password-1").await;
}

#[tokio::test]
async fn guessing_the_old_password_is_limited_like_a_login() {
    let app = app();
    let (email, password) = member(&app).await;
    let stolen = token(&app, email, password).await;
    for _ in 0..5 {
        let (status, _, _) = call(&app, "/api/v1/members/password", json!({"password": "a-guess-at-it", "new_password": "a-new-password-1"}), Some(&stolen)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    let (status, _, v) = call(&app, "/api/v1/members/password", json!({"password": password, "new_password": "a-new-password-1"}), Some(&stolen)).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{v}");
}
