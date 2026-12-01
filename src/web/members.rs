//! The website's member sign-up, login and logout: HTML forms at /account/* and JSON at /api/v1/members/*.
//! Both answer only while member login is live. Cross-site posts are already refused by the Origin check, and the
//! member cookie is SameSite=Lax, so no other site can act with it.

use super::address::Address;
use super::{client_key, session};
use crate::members::{self, COOKIE};
use super::Sys;
use crate::{Shared, System};
use std::sync::Arc;
use axum::extract::{ConnectInfo, Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::{Extension, Form, Json};
use serde::Deserialize;
use serde_json::{json, Value};
use std::net::SocketAddr;

#[derive(Deserialize, Default)]
pub struct AccountForm {
    #[serde(default)]
    email: String,
    #[serde(default)]
    password: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    next: String,
}

// ponytail: one cookie name for every system: on one host (端 by folder) signing in to another system's 端
// replaces the session the browser had. Name the cookie by system if people use two systems in one browser.
fn cookie(token: &str, addr: &Address) -> String {
    format!("{COOKIE}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age=2592000{}{}", addr.domain(), if addr.secure() { "; Secure" } else { "" })
}

/// The token a member's browser is left when it logs in, to be known by the next time (`auth::device_turn`).
const DEVICE_COOKIE: &str = "hc_member_device";

/// The cookie that leaves it. Scripts cannot read it. (It goes with every request, as the session's does: a
/// member logs in at a page's form and through the API, and the cookie has one path.)
fn device_cookie(token: &str, addr: &Address) -> String {
    format!("{DEVICE_COOKIE}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={}{}{}", crate::auth::DEVICE_DAYS * 24 * 3600, addr.domain(), if addr.secure() { "; Secure" } else { "" })
}

fn clear_cookie(addr: &Address) -> String {
    format!("{COOKIE}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0{}{}", addr.domain(), if addr.secure() { "; Secure" } else { "" })
}

fn client(headers: &HeaderMap, peer: Option<Extension<ConnectInfo<SocketAddr>>>) -> String {
    client_key(headers, peer.map(|Extension(ConnectInfo(a))| a), super::trust_proxy())
}

fn not_found() -> Response {
    (StatusCode::NOT_FOUND, Json(json!({ "ok": false, "error": "这个网站没有开放会员登录。" }))).into_response()
}

fn status_of(e: &str) -> StatusCode {
    match e {
        members::LOCKED | crate::auth::BUSY | crate::auth::CROWDED => StatusCode::TOO_MANY_REQUESTS,
        members::BAD_LOGIN | members::NOT_LOGGED_IN | members::WRONG_PASSWORD => StatusCode::UNAUTHORIZED,
        _ if e.contains("太频繁") => StatusCode::TOO_MANY_REQUESTS,
        _ if e.contains("停用") => StatusCode::FORBIDDEN,
        _ if e.contains("已经注册") => StatusCode::CONFLICT,
        _ if e.starts_with("读取数据库") => StatusCode::INTERNAL_SERVER_ERROR,
        _ => StatusCode::BAD_REQUEST,
    }
}

/// Runs sign-up or login: Ok((the session's token, a token to leave the browser when it has none that is good))
/// or Err(message), None when member login is off. `device`: the token the browser was left before, if any.
// ponytail: signing up leaves no token, only logging in does; leave one there too if members who never logged
// in a second time are kept out by a flood.
/// `at`: the page it was asked from (or the one it returns to), whose surface's accounts are the ones meant.
#[allow(clippy::too_many_arguments)]
async fn enter(app: &Shared, sys: &Arc<System>, which: &str, f: &AccountForm, who: String, device: Option<String>, at: String, headers: &HeaderMap) -> Option<Result<(String, Option<String>), String>> {
    let client = who.clone();
    let done = entered(sys, which, f, who, device, at).await;
    // A wrong password, or one try too many: on record with the address it came from, beside what the shield
    // stopped and an admin's wrong passwords (once a minute for an address, like those).
    if matches!(&done, Some(Err(e)) if e == members::BAD_LOGIN || e == members::LOCKED) && app.shield.may_log(&client, "login", std::time::Instant::now()) {
        let (a, ua) = (app.clone(), headers.get(header::USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string());
        let _ = tokio::task::spawn_blocking(move || crate::shield::log(&a.ledger().conn(), &client, "login", "/account/login", &ua)).await;
    }
    done
}

async fn entered(app: &Arc<System>, which: &str, f: &AccountForm, who: String, device: Option<String>, at: String) -> Option<Result<(String, Option<String>), String>> {
    let (a, which) = (app.clone(), which.to_string());
    let (email, password, name) = (f.email.clone(), f.password.clone(), f.name.clone());
    fn failed<T>(e: tokio::task::JoinError) -> Option<Result<T, String>> {
        Some(Err(format!("服务器内部错误：{e}")))
    }
    // A login is counted first; when many addresses are guessing at its email it then waits its turn, holding
    // no lock and no thread.
    let mut begun = None;
    // Whose accounts: the surface of the page the visitor is on, or the one they go back to.
    let owner = {
        let a = a.clone();
        tokio::task::spawn_blocking(move || crate::ends::accounts_at(&a.read(), at.trim_start_matches('/'), false)).await.unwrap_or_default()
    };
    if which == "login" {
        let (a, email, who, shown, owner) = (a.clone(), email.clone(), who.clone(), device.clone(), owner.clone());
        let attempt = crate::auth::begin(move || {
            let conn = a.conn();
            if !members::login_enabled(&conn, false) {
                return Ok(None);
            }
            members::login_begin_known(&conn, &email, &who, shown.as_deref(), &owner).map(Some)
        })
        .await;
        match attempt {
            Ok(None) => return None,
            Ok(Some(attempt)) => {
                tokio::time::sleep(attempt.wait).await;
                begun = Some(attempt);
            }
            Err(e) => return Some(Err(e)),
        }
    }
    // Argon2 is slow on purpose: never under the database lock, and only a few at a time. A browser the member is
    // known by has a line of its own: not behind a flood's passwords.
    let line: &std::sync::Arc<tokio::sync::Semaphore> = if begun.as_ref().is_some_and(|attempt| attempt.known) { &crate::auth::HASHING_KNOWN } else { &crate::auth::HASHING };
    let permit = line.clone().acquire_owned().await;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        if let Some(attempt) = begun {
            let ok = crate::auth::verify_password(attempt.found.as_ref().map_or(members::dummy_hash(), |f| f.1.as_str()), &password);
            let member = attempt.who();
            // Two statements: the connection is held to the end of the one that takes it.
            let done = members::login_finish(&a.conn(), &email, attempt, ok);
            return Some(done.map(|token| {
                let left = member.and_then(|member| crate::auth::remember_device(&a.conn(), &member, device.as_deref()).ok().flatten());
                (token, left)
            }));
        }
        if !crate::ends::signup_open(&a.conn(), &owner) {
            return None;
        }
        let email = match members::signup_begin(&a.conn(), &email, &password, &who, &owner) {
            Ok(e) => e,
            Err(e) => return Some(Err(e)),
        };
        let hash = crate::auth::hash_password(&password);
        Some(members::signup_finish(&a.conn(), &email, &hash, &name, &owner).map(|token| (token, None)))
    })
    .await
    .unwrap_or_else(failed)
}

/// `POST /account/login` and `/account/signup` (form posts from the site).
pub async fn form(
    State(app): State<Shared>,
    Path(which): Path<String>,
    Extension(addr): Extension<Address>,
    Extension(Sys(sys)): Extension<Sys>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Form(f): Form<AccountForm>,
) -> Response {
    if which == "logout" {
        return logout_form(sys, addr, headers).await;
    }
    if which != "login" && which != "signup" {
        return StatusCode::NOT_FOUND.into_response();
    }
    let at = Some(crate::pages::safe_next(&f.next)).filter(|n| !n.is_empty()).unwrap_or_else(|| sent_from(&headers));
    match enter(&app, &sys, &which, &f, client(&headers, peer), session::cookie_value(&headers, DEVICE_COOKIE), at, &headers).await {
        None => StatusCode::NOT_FOUND.into_response(),
        Some(Ok((token, left))) => {
            let next = crate::pages::safe_next(&f.next);
            let resp = ([(header::SET_COOKIE, cookie(&token, &addr))], Redirect::to(if next.is_empty() { "/" } else { &next })).into_response();
            leaving(resp, left, &addr)
        }
        Some(Err(e)) => {
            let a = app.clone();
            let form = json!({ "error": e, "email": f.email, "name": f.name, "next": crate::pages::safe_next(&f.next) });
            let status = status_of(&e);
            let lang = crate::i18n::for_visitor(&headers, None);
            tokio::task::spawn_blocking(move || crate::pages::account_page(&a, &sys, &sys.conn(), &which, form, status, lang)).await.unwrap_or_else(|e| e.to_string().into_response())
        }
    }
}

/// `POST /api/v1/members/password` with `{"password": the old one, "new_password": …}`, from a member's session.
async fn change_password(app: &Arc<System>, headers: &HeaderMap, client: String, body: &[u8]) -> Result<(), String> {
    let v: Value = serde_json::from_slice(body).unwrap_or_default();
    let (old, new) = (v["password"].as_str().unwrap_or_default().to_string(), v["new_password"].as_str().unwrap_or_default().to_string());
    // Refused before anything is counted: a new password too short says nothing about the old one.
    if new.chars().count() < members::MIN_PASSWORD {
        return Err(format!("新密码至少 {} 个字符。", members::MIN_PASSWORD));
    }
    let token = session_token(headers).ok_or(members::NOT_LOGGED_IN)?;
    let (a, t) = (app.clone(), token.clone());
    let change = crate::auth::begin(move || members::password_begin(&a.conn(), &t, &client)).await?;
    tokio::time::sleep(change.wait).await;
    // Argon2 twice, outside the database lock and among the few allowed at a time.
    let permit = crate::auth::HASHING.clone().acquire_owned().await;
    let a = app.clone();
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let ok = crate::auth::verify_password(&change.hash, &old);
        let hash = if ok { crate::auth::hash_password(&new) } else { String::new() };
        members::password_finish(&a.conn(), &token, change, ok, &hash)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// `resp`, also leaving the browser the token it is to be known by (`left`), when there is one to leave.
fn leaving(mut resp: Response, left: Option<String>, addr: &Address) -> Response {
    if let Some(Ok(cookie)) = left.map(|token| device_cookie(&token, addr).parse()) {
        resp.headers_mut().append(header::SET_COOKIE, cookie);
    }
    resp
}

async fn logout_form(app: Arc<System>, addr: Address, headers: HeaderMap) -> Response {
    if let Some(t) = session::cookie_value(&headers, COOKIE) {
        let _ = tokio::task::spawn_blocking(move || members::logout(&app.conn(), &t)).await;
    }
    ([(header::SET_COOKIE, clear_cookie(&addr))], Redirect::to("/")).into_response()
}

/// The request header in which the front door says a request came in at a surface's own address (surfaces on
/// subdomains): the surface's name. A header, not an extension: the handlers that ask `sent_from` hold the headers.
pub const AT_SURFACE: &str = "x-hc-surface";

/// The request header in which a client without pages (an app, a mini-program) names the 端 it is for.
pub const NAMED_END: &str = "x-hc-end";

/// Says in the request at which surface's own address it came in (`origin`: `https://teacher.example.com`), or
/// that it came in at none. The front door calls it for every request, so the header is its word alone: one a
/// client sent is dropped.
pub fn at_surface(headers: &mut HeaderMap, origin: Option<&str>) {
    headers.remove(AT_SURFACE);
    let name = origin.and_then(|o| o.split_once("://")).and_then(|(_, host)| host.split('.').next());
    if let Some(Ok(name)) = name.map(axum::http::HeaderValue::from_str) {
        headers.insert(AT_SURFACE, name);
    }
}

/// The path of the page a request was sent from (`Referer`, on this server): the page whose surface's accounts a
/// sign-in or a sign-up means, and on which a session is somebody or a visitor.
/// - On a surface's own address (`at_surface`) its pages have no folder in their paths (`/grade` is
///   `/teacher/grade`): the folder is put back.
/// - Nothing at all (`""`) when the request names no page: an app, a mini-program. A sign-in then means the
///   site's accounts unless it says `end`, and a session is its own account (`members::at`).
pub fn sent_from(headers: &HeaderMap) -> String {
    let uri = headers.get(header::REFERER).and_then(|v| v.to_str().ok()).and_then(|r| r.parse::<axum::http::Uri>().ok());
    // A form on the built-in account pages is sent for the page it goes back to (`/account/login?next=/bend/x`).
    let back = uri.as_ref().filter(|u| u.path().starts_with("/account/")).and_then(|u| super::address::param(u.query(), "next")).filter(|n| n.starts_with('/'));
    // An app or a mini-program has no page: it names its 端 (`X-HC-End: bend`).
    let named = headers.get(NAMED_END).and_then(|v| v.to_str().ok()).filter(|e| !e.is_empty() && !e.contains('/')).map(|e| format!("/{e}/"));
    let page = back.or(named).or_else(|| uri.map(|u| u.path().to_string()));
    match headers.get(AT_SURFACE).and_then(|v| v.to_str().ok()) {
        Some(surface) => format!("/{surface}{}", page.as_deref().unwrap_or("/")),
        None => page.unwrap_or_default(),
    }
}

/// A member's session as a request carries it: the cookie a browser holds, or the token a client without
/// cookies (a mini-program, an app) sends as `Authorization: Bearer`. API keys (`hc_…`) are not sessions.
pub fn session_token(headers: &HeaderMap) -> Option<String> {
    session::cookie_value(headers, COOKIE).or_else(|| crate::api::bearer(headers).filter(|t| !t.starts_with("hc_")))
}

/// `POST /api/v1/members/{signup|login|logout}` with a JSON body; `GET /api/v1/members/me`. With
/// `"session": "token"` a sign-in answers with the session token instead of setting a cookie.
pub async fn api(
    State(app): State<Shared>,
    Path(which): Path<String>,
    Extension(addr): Extension<Address>,
    Extension(Sys(sys)): Extension<Sys>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let s = sys.clone();
    let on = tokio::task::spawn_blocking(move || members::login_enabled(&s.conn(), false)).await.unwrap_or(false);
    if !on {
        return not_found();
    }
    match which.as_str() {
        // `{"everywhere": true}` ends every session the member has, not only this one.
        "logout" if serde_json::from_slice::<Value>(&body).is_ok_and(|v| v["everywhere"] == true) => {
            let token = session_token(&headers).unwrap_or_default();
            match tokio::task::spawn_blocking(move || members::logout_everywhere(&sys.conn(), &token)).await.unwrap_or_else(|e| Err(e.to_string())) {
                Ok(Some(ended)) => ([(header::SET_COOKIE, clear_cookie(&addr))], Json(json!({ "ok": true, "ended": ended }))).into_response(),
                Ok(None) => (StatusCode::UNAUTHORIZED, Json(json!({ "ok": false, "error": members::NOT_LOGGED_IN }))).into_response(),
                Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": e }))).into_response(),
            }
        }
        "logout" => {
            if let Some(t) = session_token(&headers) {
                let _ = tokio::task::spawn_blocking(move || members::logout(&sys.conn(), &t)).await;
            }
            ([(header::SET_COOKIE, clear_cookie(&addr))], Json(json!({ "ok": true }))).into_response()
        }
        "password" => match change_password(&sys, &headers, client(&headers, peer), &body).await {
            Ok(()) => Json(json!({ "ok": true })).into_response(),
            Err(e) => (status_of(&e), Json(json!({ "ok": false, "error": e }))).into_response(),
        },
        "signup" | "login" => {
            // Signing out sends no body; one that is not JSON is an empty form, refused for what it lacks.
            let v: Value = serde_json::from_slice(&body).unwrap_or_default();
            let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
            let f = AccountForm { email: s("email"), password: s("password"), name: s("name"), next: String::new() };
            // What the client was left the last time it logged in: a browser's cookie, or `device` in the body
            // from a client that keeps no cookies.
            let device = v["device"].as_str().map(String::from).or_else(|| session::cookie_value(&headers, DEVICE_COOKIE));
            // `end` says whose accounts a client without a page means (an app, a mini-program); a page's script
            // need not: the page it runs on says it.
            let at = match v["end"].as_str() {
                Some(end) if !matches!(end, "" | "site" | "网站") => format!("/{end}/"),
                Some(_) => "/".to_string(),
                None => sent_from(&headers),
            };
            match enter(&app, &sys, &which, &f, client(&headers, peer), device, at, &headers).await {
                None => not_found(),
                Some(Ok((token, left))) => {
                    let s = sys.clone();
                    let me = tokio::task::spawn_blocking(move || members::from_token(&s.conn(), &token).map(|m| (members::member_json(&m), token))).await.ok().flatten();
                    match me {
                        // A page's script never needs the token: only a client that asks for it gets it, and no cookie.
                        // The same goes for what it is to be known by next time: `device`, to send back with a login.
                        Some((m, token)) if v["session"] == "token" => {
                            let mut answer = json!({ "ok": true, "member": m, "token": token });
                            if let Some(left) = left {
                                answer["device"] = json!(left);
                            }
                            ([(header::CACHE_CONTROL, "no-store")], Json(answer)).into_response()
                        }
                        Some((m, token)) => leaving(([(header::SET_COOKIE, cookie(&token, &addr))], Json(json!({ "ok": true, "member": m }))).into_response(), left, &addr),
                        None => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": "登录后没找到这个会员。" }))).into_response(),
                    }
                }
                Some(Err(e)) => (status_of(&e), Json(json!({ "ok": false, "error": e }))).into_response(),
            }
        }
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

/// `POST /api/v1/members/upload`: a logged-in member's file, in a multipart field named `file`. It is theirs:
/// see `media`'s word on members' files for who may open it.
pub async fn upload(Extension(Sys(app)): Extension<Sys>, headers: HeaderMap, form: axum::extract::Multipart) -> Response {
    let (token, at) = (session_token(&headers), sent_from(&headers));
    let a = app.clone();
    let who = tokio::task::spawn_blocking(move || {
        let conn = a.read();
        members::login_enabled(&conn, false).then(|| token.and_then(|t| members::at(&conn, &t, &at)).map(|m| m.id))
    })
    .await
    .ok()
    .flatten();
    let member = match who {
        None => return not_found(),
        Some(None) => return (StatusCode::UNAUTHORIZED, Json(json!({ "ok": false, "error": members::NOT_LOGGED_IN }))).into_response(),
        Some(Some(id)) => id,
    };
    let (name, bytes) = match crate::api::one_file(form).await {
        Ok(f) => f,
        Err(refused) => return *refused,
    };
    let done = tokio::task::spawn_blocking(move || crate::media::store_member_upload(&app, member, &name, &bytes).map(|path| crate::media::stored(&app, path))).await;
    match done.unwrap_or_else(|e| Err(e.to_string())) {
        Ok(kept) => Json(json!({ "ok": true, "result": kept })).into_response(),
        Err(e) => {
            let status = if e.starts_with(crate::media::QUOTA) { StatusCode::TOO_MANY_REQUESTS } else { StatusCode::BAD_REQUEST };
            (status, Json(json!({ "ok": false, "error": e }))).into_response()
        }
    }
}

/// `GET /api/v1/members/me`: who is signed in, as the page asking takes accounts: an account of another surface
/// is nobody there.
pub async fn me(Extension(Sys(app)): Extension<Sys>, headers: HeaderMap) -> Response {
    let (token, at) = (session_token(&headers), sent_from(&headers));
    let found = tokio::task::spawn_blocking(move || {
        // Two lookups and no write: a reader's.
        let conn = app.read();
        if !members::login_enabled(&conn, false) {
            return None;
        }
        Some(token.and_then(|t| members::at(&conn, &t, &at)).map(|m| members::member_json(&m)))
    })
    .await
    .ok()
    .flatten();
    match found {
        None => not_found(),
        Some(m) => ([(header::CACHE_CONTROL, "no-store")], Json(json!({ "ok": true, "member": m }))).into_response(),
    }
}

/// `POST /<collection>/new` from a form on the site: a visitor (or the logged-in member) adds a record when the
/// collection's `create` rule allows it. Fields arrive as text and are typed by the live definition. On success
/// it goes back to `next` (or `/`) with `?sent=1`.
pub async fn submit_form(
    Extension(Sys(app)): Extension<Sys>,
    Path(collection): Path<String>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Form(pairs): Form<Vec<(String, String)>>,
) -> Response {
    let who_client = client(&headers, peer);
    let token = session::cookie_value(&headers, COOKIE);
    let next = pairs.iter().find(|(k, _)| k == "next").map(|(_, v)| crate::pages::safe_next(v)).unwrap_or_default();
    let sent = sent_from(&headers);
    // The member as the page the form was on takes accounts. Where it goes back to says so only when the browser
    // did not: a form on a surface's page often goes back to the site's.
    let at = if sent.is_empty() { next.clone() } else { sent };
    let a = app.clone();
    let done = tokio::task::spawn_blocking(move || {
        let conn = a.conn();
        let def = crate::changes::live_def(&conn, &collection).map_err(|_| format!("没有可以提交的“{collection}”。"))?;
        let data = typed_form(&def, &pairs)?;
        let who = match crate::access::viewer(&conn, false, token.as_deref(), &at) {
            crate::access::Viewer::Member(id) => crate::access::Submitter::Member(id),
            _ => crate::access::Submitter::Public(who_client),
        };
        crate::media::check_sent(&a, &conn, &collection, &data)?;
        crate::access::submit(&conn, &collection, &data, &who)
    })
    .await
    .unwrap_or_else(|e| Err(format!("服务器内部错误：{e}")));
    match done {
        Ok(_) => {
            let back = if next.is_empty() { "/".to_string() } else { next };
            let sep = if back.contains('?') { '&' } else { '?' };
            Redirect::to(&format!("{back}{sep}sent=1")).into_response()
        }
        Err(e) => {
            let status = if e.contains("太频繁") { StatusCode::TOO_MANY_REQUESTS } else if e.contains("登录") { StatusCode::UNAUTHORIZED } else if e.contains("不接受") || e.starts_with("没有可以提交") { StatusCode::FORBIDDEN } else { StatusCode::BAD_REQUEST };
            let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;");
            let lang = crate::i18n::for_visitor(&headers, None);
            let t = |s: &str| crate::i18n::tr(lang, s).into_owned();
            let html = format!("<!doctype html><html lang=\"{}\"><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>{title}</title><body style=\"font:16px/1.6 -apple-system,'PingFang SC',sans-serif;max-width:36rem;margin:15vh auto;padding:0 24px\"><h1 style=\"font-size:22px\">{title}</h1><p>{}</p><p><a href=\"javascript:history.back()\">{}</a></p>", lang.html(), esc(&t(&e)), t("返回修改"), title = t("没有提交成功"));
            (status, [(header::CONTENT_TYPE, "text/html; charset=utf-8"), (header::CONTENT_SECURITY_POLICY, "default-src 'none'; style-src 'unsafe-inline'")], html).into_response()
        }
    }
}

/// Form text typed by the definition: numbers parsed, checkboxes as booleans, repeated keys as lists for
/// multiple fields; unknown keys and `next` ignored; empty text leaves the field out.
fn typed_form(def: &crate::schema::CollectionDef, pairs: &[(String, String)]) -> Result<Value, String> {
    use crate::schema::FieldType;
    let mut out = serde_json::Map::new();
    for f in &def.fields {
        let vals: Vec<&str> = pairs.iter().filter(|(k, _)| *k == f.name).map(|(_, v)| v.trim()).filter(|v| !v.is_empty()).collect();
        let one = |v: &str| -> Result<Value, String> {
            Ok(match f.kind {
                FieldType::Number => json!(v.parse::<f64>().map_err(|_| format!("“{}”要填数字。", f.title))?),
                FieldType::Relation => json!(v.parse::<i64>().map_err(|_| format!("“{}”的选项不对。", f.title))?),
                FieldType::Boolean => json!(matches!(v, "on" | "true" | "1" | "yes")),
                _ => json!(v),
            })
        };
        if f.kind == FieldType::Boolean {
            if !vals.is_empty() || pairs.iter().any(|(k, _)| *k == f.name) {
                out.insert(f.name.clone(), one(vals.first().copied().unwrap_or("false"))?);
            }
            continue;
        }
        match (f.multiple, vals.as_slice()) {
            (_, []) => {}
            (true, many) => {
                out.insert(f.name.clone(), Value::Array(many.iter().map(|v| one(v)).collect::<Result<_, _>>()?));
            }
            (false, [v, ..]) => {
                out.insert(f.name.clone(), one(v)?);
            }
        }
    }
    Ok(Value::Object(out))
}
