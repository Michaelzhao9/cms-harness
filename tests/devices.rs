//! A browser that has logged in to an account before is left a token, and is known by it. A flood of guesses at
//! the account's email (many addresses, so the email's line is always full) does not stand between that browser
//! and logging in again. The token is no key: the password is still asked, and five wrong ones spend the token.

mod common;

use cms_harness::auth;
use cms_harness::db::Connection;
use cms_harness::members;
use cms_harness::web::session;
use common::*;

/// Guesses at an administrator's email from many addresses until a stranger is told to come back later.
fn flood_admin(conn: &Connection, email: &str) {
    for i in 0..200 {
        match session::login_begin(conn, email, &format!("7.7.{}.{}", i / 5, i % 5)) {
            Ok(attempt) if i < 50 => drop(session::login_finish(conn, email, attempt, false, "zh")),
            Ok(_) => {}
            Err(e) => return assert_eq!(e, auth::BUSY),
        }
    }
    panic!("the line never filled");
}

/// An administrator who has logged in once from a browser: that browser's token.
fn admin_with_a_browser(conn: &Connection, email: &str) -> String {
    auth::create_admin(conn, email, "builder", Some("secret-pass")).unwrap();
    let attempt = session::login_begin_known(conn, email, "9.9.9.9", None).unwrap();
    assert!(!attempt.known, "nobody is known before they have logged in");
    let who = attempt.who().unwrap();
    session::login_finish(conn, email, attempt, true, "zh").unwrap();
    auth::remember_device(conn, &who, None).unwrap().expect("a browser seen for the first time is left a token")
}

#[test]
fn a_browser_that_logged_in_before_gets_in_through_a_flood() {
    let conn = ledger();
    let device = admin_with_a_browser(&conn, "a@test");
    flood_admin(&conn, "a@test");
    // The same person from a browser that was never here stands in the line like everyone else.
    assert_eq!(session::login_begin_known(&conn, "a@test", "9.9.9.9", None).err(), Some(auth::BUSY.to_string()));
    assert_eq!(session::login_begin_known(&conn, "a@test", "9.9.9.9", Some("not-a-token")).err(), Some(auth::BUSY.to_string()));

    let attempt = session::login_begin_known(&conn, "a@test", "9.9.9.9", Some(&device)).expect("the browser that was here before");
    assert!(attempt.known && attempt.wait.is_zero());
    let who = attempt.who().unwrap();
    assert_eq!(session::login_finish(&conn, "a@test", attempt, true, "zh").unwrap().len(), 64);
    // It keeps the token it has: a new one is only made for a browser without one.
    assert_eq!(auth::remember_device(&conn, &who, Some(&device)).unwrap(), None);
}

#[test]
fn the_token_is_no_key_and_wrong_passwords_spend_it() {
    let conn = ledger();
    let device = admin_with_a_browser(&conn, "a@test");
    for _ in 0..5 {
        let attempt = session::login_begin_known(&conn, "a@test", "5.5.5.5", Some(&device)).unwrap();
        assert!(attempt.known);
        assert_eq!(session::login_finish(&conn, "a@test", attempt, false, "zh").unwrap_err(), session::BAD_LOGIN);
    }
    // Five wrong passwords: the token counts for nothing any more, here or from anywhere else.
    assert!(!session::login_begin_known(&conn, "a@test", "5.5.5.5", Some(&device)).unwrap().known);
    flood_admin(&conn, "a@test");
    assert_eq!(session::login_begin_known(&conn, "a@test", "4.4.4.4", Some(&device)).err(), Some(auth::BUSY.to_string()));
}

#[test]
fn a_token_is_known_for_its_own_account_only() {
    let conn = ledger();
    let device = admin_with_a_browser(&conn, "a@test");
    auth::create_admin(&conn, "b@test", "editor", Some("secret-pass")).unwrap();
    assert!(!session::login_begin_known(&conn, "b@test", "9.9.9.9", Some(&device)).unwrap().known);
    assert!(!session::login_begin_known(&conn, "nobody@test", "9.9.9.9", Some(&device)).unwrap().known);
    assert!(session::login_begin_known(&conn, "a@test", "9.9.9.9", Some(&device)).unwrap().known);
}

#[test]
fn a_new_password_from_the_command_line_forgets_the_browsers() {
    let conn = ledger();
    let device = admin_with_a_browser(&conn, "a@test");
    assert!(session::login_begin_known(&conn, "a@test", "9.9.9.9", Some(&device)).unwrap().known);
    // What `cms-harness admin <email>` does: whoever had the old password, and a browser of theirs, is out.
    auth::create_admin(&conn, "a@test", "builder", Some("new-secret-pass")).unwrap();
    assert!(!session::login_begin_known(&conn, "a@test", "9.9.9.9", Some(&device)).unwrap().known);
}

#[test]
fn an_account_keeps_its_ten_newest_browsers() {
    let conn = ledger();
    let first = admin_with_a_browser(&conn, "a@test");
    let more: Vec<String> = (0..10).map(|_| auth::remember_device(&conn, "admin:1", None).unwrap().unwrap()).collect();
    assert!(!session::login_begin_known(&conn, "a@test", "9.9.9.9", Some(&first)).unwrap().known, "the oldest made room");
    assert!(session::login_begin_known(&conn, "a@test", "9.9.9.9", Some(&more[0])).unwrap().known);
    assert!(session::login_begin_known(&conn, "a@test", "9.9.9.9", Some(&more[9])).unwrap().known);
}

#[test]
fn a_member_s_browser_gets_in_through_a_flood_too() {
    let conn = store();
    members::signup(&conn, "m@example.com", "long-enough-1", "小王", "9.9.9.9").unwrap();
    let attempt = members::login_begin_known(&conn, "m@example.com", "9.9.9.9", None, "").unwrap();
    let who = attempt.who().unwrap();
    members::login_finish(&conn, "m@example.com", attempt, true).unwrap();
    let device = auth::remember_device(&conn, &who, None).unwrap().unwrap();
    // An administrator's token of the same number is another account's, and kept in the ledger, not here.
    let ledger = ledger();
    auth::create_admin(&ledger, "a@test", "builder", Some("secret-pass")).unwrap();
    let admins = auth::remember_device(&ledger, "admin:1", None).unwrap().unwrap();

    let mut turned_away = false;
    for i in 0..200 {
        match members::login_begin(&conn, "m@example.com", &format!("7.7.{}.{}", i / 5, i % 5)) {
            Ok(attempt) if i < 50 => drop(members::login_finish(&conn, "m@example.com", attempt, false)),
            Ok(_) => {}
            Err(e) => {
                assert_eq!(e, auth::BUSY);
                turned_away = true;
                break;
            }
        }
    }
    assert!(turned_away);
    assert_eq!(members::login_begin_known(&conn, "m@example.com", "9.9.9.9", Some(&admins), "").err(), Some(auth::BUSY.to_string()));
    let attempt = members::login_begin_known(&conn, "m@example.com", "9.9.9.9", Some(&device), "").expect("the member's own browser");
    assert!(attempt.known && attempt.wait.is_zero());
    members::login_finish(&conn, "m@example.com", attempt, true).unwrap();
}

// ---- through the doors: the token travels as a cookie, or in the answer for a client that keeps no cookies ----

use axum::http::{header, HeaderMap, Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

/// The whole line of the cookie `name` among those a response sets.
fn set_cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers.get_all(header::SET_COOKIE).iter().filter_map(|v| v.to_str().ok()).find(|c| c.starts_with(&format!("{name}="))).map(String::from)
}

async fn send_json(app: &cms_harness::Shared, path: &str, body: Value, cookie: Option<&str>) -> (StatusCode, HeaderMap, Value) {
    let mut r = Request::post(path).header(header::CONTENT_TYPE, "application/json");
    if let Some(c) = cookie {
        r = r.header(header::COOKIE, c).header(header::ORIGIN, "http://127.0.0.1:4200");
    }
    let resp = cms_harness::api::router(app.clone()).oneshot(r.body(axum::body::Body::from(body.to_string())).unwrap()).await.unwrap();
    let (status, headers) = (resp.status(), resp.headers().clone());
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, headers, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

#[tokio::test]
async fn the_admin_login_leaves_a_token_and_takes_it_back() {
    let app = app();
    auth::create_admin(&app.ledger().conn(), "a@test", "builder", Some("secret-pass")).unwrap();
    let fields = [("email", "a@test"), ("password", "secret-pass")];
    let (status, headers, _) = post_form(&app, "/admin/login", None, &fields).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let left = set_cookie(&headers, "hc_device").expect("a first login leaves the browser a token");
    // Scripts cannot read it, other sites cannot make the browser send it, and it goes nowhere but back to the login.
    assert!(left.contains("HttpOnly") && left.contains("SameSite=Strict") && left.contains("Path=/admin/login"), "{left}");
    let device = left.split(';').next().unwrap().to_string();

    flood_admin(&app.ledger().conn(), "a@test");
    let (status, _, _) = post_form(&app, "/admin/login", None, &fields).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "a browser nobody knows is told to come back");
    let (status, headers, _) = post_form_with(&app, "/admin/login", None, &fields, &[("cookie", &device)]).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "the one that was here before gets in");
    assert!(set_cookie(&headers, "hc_admin").is_some());
    assert!(set_cookie(&headers, "hc_device").is_none(), "and keeps the token it has");
    // A wrong password leaves nothing.
    let (status, headers, _) = post_form_with(&app, "/admin/login", None, &[("email", "a@test"), ("password", "wrong-pass")], &[("cookie", &device)]).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(set_cookie(&headers, "hc_device").is_none() && set_cookie(&headers, "hc_admin").is_none());
}

#[tokio::test]
async fn a_member_login_leaves_a_token_as_a_cookie_or_in_the_answer() {
    let app = app();
    ok(&app, &builder(), "set_member_login", json!({"enabled": true, "note": "登录"}));
    publish_all(&app);
    let who = json!({"email": "m@example.com", "password": "long-enough-1"});
    assert_eq!(send_json(&app, "/api/v1/members/signup", who.clone(), None).await.0, StatusCode::OK);

    // A browser: the token is a cookie beside the session's.
    let (status, headers, _) = send_json(&app, "/api/v1/members/login", who.clone(), None).await;
    assert_eq!(status, StatusCode::OK);
    let left = set_cookie(&headers, "hc_member_device").expect("a first login leaves the browser a token");
    assert!(left.contains("HttpOnly") && left.contains("SameSite=Lax"), "{left}");
    let cookie = left.split(';').next().unwrap().to_string();
    // A client that keeps no cookies (a mini-program, an app): the token is in the answer, and comes back in the body.
    let mut asked = who.clone();
    asked["session"] = json!("token");
    let (status, headers, answer) = send_json(&app, "/api/v1/members/login", asked.clone(), None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers.get(header::SET_COOKIE).is_none(), "{headers:?}");
    let device = answer["device"].as_str().expect("the token, for the client to keep").to_string();
    assert_eq!(device.len(), 64);

    let mut turned_away = false;
    for i in 0..200 {
        let begun = members::login_begin(&app.conn(), "m@example.com", &format!("7.7.{}.{}", i / 5, i % 5));
        match begun {
            Ok(attempt) if i < 50 => drop(members::login_finish(&app.conn(), "m@example.com", attempt, false)),
            Ok(_) => {}
            Err(_) => {
                turned_away = true;
                break;
            }
        }
    }
    assert!(turned_away);
    assert_eq!(send_json(&app, "/api/v1/members/login", who.clone(), None).await.0, StatusCode::TOO_MANY_REQUESTS);
    let (status, headers, _) = send_json(&app, "/api/v1/members/login", who.clone(), Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK, "the browser that was here before");
    assert!(set_cookie(&headers, "hc_member_device").is_none(), "it keeps the token it has");
    asked["device"] = json!(device);
    let (status, _, answer) = send_json(&app, "/api/v1/members/login", asked, None).await;
    assert_eq!(status, StatusCode::OK, "the client that was here before");
    assert!(answer["token"].is_string() && answer.get("device").is_none(), "{answer}");
}

/// The owner getting in, from a browser known or not, takes nobody else's place: the guessers' line at the email
/// stays as full as they made it, so each of the owner's logins does not hand them a fresh run of fast guesses.
#[test]
fn a_login_that_gets_in_leaves_the_guessers_where_they_were() {
    let conn = ledger();
    let device = admin_with_a_browser(&conn, "a@test");
    flood_admin(&conn, "a@test");
    let attempt = session::login_begin_known(&conn, "a@test", "9.9.9.9", Some(&device)).unwrap();
    session::login_finish(&conn, "a@test", attempt, true, "zh").unwrap();
    assert_eq!(session::login_begin(&conn, "a@test", "6.6.6.6").err(), Some(auth::BUSY.to_string()), "an admin's login");

    // A member is the site's: their line is counted there.
    let conn = store();
    members::signup(&conn, "m@example.com", "long-enough-1", "小王", "9.9.9.9").unwrap();
    for i in 0..200 {
        match members::login_begin(&conn, "m@example.com", &format!("7.7.{}.{}", i / 5, i % 5)) {
            Ok(attempt) if i < 50 => drop(members::login_finish(&conn, "m@example.com", attempt, false)),
            Ok(_) => {}
            Err(_) => break,
        }
    }
    // The member from a browser never seen before still waits in the line, and gets in after their turn.
    let attempt = loop {
        match members::login_begin(&conn, "m@example.com", "9.9.9.9") {
            Ok(a) => break a,
            Err(e) => assert_eq!(e, auth::BUSY),
        }
        conn.execute("UPDATE member_attempts SET at = datetime(at, '-3 seconds') WHERE key = 'login:email:m@example.com'", []).unwrap();
    };
    members::login_finish(&conn, "m@example.com", attempt, true).unwrap();
    let after = members::login_begin(&conn, "m@example.com", "6.6.6.6");
    assert!(after.as_ref().map_or(true, |a| !a.wait.is_zero()), "a stranger is still slowed after the member got in");
}
