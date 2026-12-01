//! Many logins from one address at the same moment, with the right passwords: a family behind one router, an office,
//! a back end logging its devices in. Each attempt is counted before its password is checked, so that a burst of
//! guesses is held to five; logins still being checked must not count as five failures.

mod common;

use axum::http::{header, Request, StatusCode};
use cms_harness::Shared;
use common::*;
use serde_json::json;
use tower::ServiceExt;

async fn member_login(app: &Shared, email: &str, password: &str) -> StatusCode {
    let body = json!({"email": email, "password": password}).to_string();
    let req = Request::post("/api/v1/members/login").header(header::CONTENT_TYPE, "application/json").body(axum::body::Body::from(body)).unwrap();
    cms_harness::api::router(app.clone()).oneshot(req).await.unwrap().status()
}

async fn signup(app: &Shared, email: &str) {
    let body = json!({"email": email, "password": "long-enough-1"}).to_string();
    let req = Request::post("/api/v1/members/signup").header(header::CONTENT_TYPE, "application/json").body(axum::body::Body::from(body)).unwrap();
    assert_eq!(cms_harness::api::router(app.clone()).oneshot(req).await.unwrap().status(), StatusCode::OK);
}

fn login_on(app: &Shared) {
    ok(app, &builder(), "set_member_login", json!({"enabled": true, "note": "登录"}));
    publish_all(app);
}

/// Runs `n` of `f` at once and gives their answers.
async fn at_once<F, Fut>(n: usize, f: F) -> Vec<StatusCode>
where
    F: Fn(usize) -> Fut,
    Fut: std::future::Future<Output = StatusCode> + Send + 'static,
{
    let tasks: Vec<_> = (0..n).map(|i| tokio::spawn(f(i))).collect();
    let mut out = vec![];
    for t in tasks {
        out.push(t.await.unwrap());
    }
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_member_logging_in_from_many_devices_at_once_gets_in_every_time() {
    let app = app();
    login_on(&app);
    signup(&app, "m@example.com").await;
    let answers = at_once(10, |_| {
        let a = app.clone();
        async move { member_login(&a, "m@example.com", "long-enough-1").await }
    })
    .await;
    assert!(answers.iter().all(|s| *s == StatusCode::OK), "{answers:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn many_members_behind_one_address_get_in_at_once() {
    let app = app();
    login_on(&app);
    for i in 0..8 {
        signup(&app, &format!("m{i}@example.com")).await;
    }
    let answers = at_once(8, |i| {
        let a = app.clone();
        async move { member_login(&a, &format!("m{i}@example.com"), "long-enough-1").await }
    })
    .await;
    assert!(answers.iter().all(|s| *s == StatusCode::OK), "{answers:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn administrators_at_one_address_get_in_at_once() {
    let app = app();
    for i in 0..8 {
        cms_harness::auth::create_admin(&app.ledger().conn(), &format!("a{i}@test"), "editor", Some("secret-pass")).unwrap();
    }
    let answers = at_once(8, |i| {
        let a = app.clone();
        async move { post_form(&a, "/admin/login", None, &[("email", &format!("a{i}@test")), ("password", "secret-pass")]).await.0 }
    })
    .await;
    assert!(answers.iter().all(|s| *s == StatusCode::SEE_OTHER), "{answers:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_burst_of_guesses_is_still_held_to_five_and_then_the_address_is_locked() {
    let app = app();
    login_on(&app);
    signup(&app, "m@example.com").await;
    let answers = at_once(12, |_| {
        let a = app.clone();
        async move { member_login(&a, "m@example.com", "wrong-password-x").await }
    })
    .await;
    let checked = answers.iter().filter(|s| **s == StatusCode::UNAUTHORIZED).count();
    assert_eq!(checked, 5, "five guesses are checked, the rest refused: {answers:?}");
    assert_eq!(member_login(&app, "m@example.com", "long-enough-1").await, StatusCode::TOO_MANY_REQUESTS, "the address is locked");
}
