//! Server functions over HTTP: `/…/_fn/<name>` runs the published script `…/_fn/<name>.js`.

use crate::func::{self, Again, Call};
use crate::site::Mode;
use crate::{App, Shared};
use axum::extract::Request;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use crate::db::Connection;
use serde_json::{json, Value};

fn answer(status: u16, body: &Value) -> Response {
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::OK);
    let headers = [(header::CONTENT_TYPE, "application/json; charset=utf-8"), (header::CACHE_CONTROL, "no-store")];
    (status, headers, body.to_string()).into_response()
}

fn refuse(status: StatusCode, why: &str) -> Response {
    answer(status.as_u16(), &json!({ "error": why }))
}


/// `a=1&b=%E5%B0%8F` as an object of text.
fn form(text: &str) -> Value {
    crate::func::pairs(text).into_iter().map(|(k, v)| (k, json!(v))).collect::<serde_json::Map<_, _>>().into()
}

/// The body as the function sees it, by its content type; or why it cannot be read.
fn body_of(headers: &HeaderMap, bytes: &[u8]) -> Result<Value, &'static str> {
    if bytes.is_empty() {
        return Ok(Value::Null);
    }
    let kind = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or_default().to_ascii_lowercase();
    let text = std::str::from_utf8(bytes).map_err(|_| "请求的内容不是 UTF-8 文字。")?;
    if kind.starts_with("application/x-www-form-urlencoded") {
        Ok(form(text))
    } else if kind.starts_with("application/json") || kind.is_empty() {
        serde_json::from_str(text).map_err(|_| "请求的内容不是有效的 JSON。")
    } else {
        Ok(json!(text))
    }
}

/// Runs the function a request names and answers for it. `mode`: the live site runs published scripts and keeps
/// what they write; the admin's preview runs the drafts as trials.
pub fn respond(app: &App, conn: &Connection, mode: Mode, call: Call) -> Response {
    let asked = call.path.clone();
    match respond_as(app, conn, mode, call, &asked, None) {
        Ran::Answered(resp, _) => resp,
        Ran::Writes | Ran::Fetches => refuse(StatusCode::INTERNAL_SERVER_ERROR, func::FAILED),
    }
}

/// How a run went: answered (and, on a reader, what is left to write down in the log); or it asked to write on a
/// reader and is to run again at the writer; or it asked for a service at the writer and is to run again on a reader.
enum Ran {
    Answered(Response, Option<Box<(Call, func::Outcome)>>),
    Writes,
    Fetches,
}

/// `asked`: the address the request came for, which `call.path` is not when the site's function answers on a
/// surface's own address (`ready`). It is the address a function is remembered by when it writes (`App::fn_writes`),
/// for that is all a request has to look it up by before it has a connection.
fn respond_as(app: &App, conn: &Connection, mode: Mode, call: Call, asked: &str, reading: Option<&func::OnReader<'_>>) -> Ran {
    let rel = call.path.trim_start_matches('/');
    // A surface only members may enter: its functions are behind the same door as its pages.
    if mode == Mode::Live {
        match crate::ends::door(conn, &crate::ends::load(conn, false), rel, call.member.as_ref()) {
            crate::ends::Door::Open => {}
            crate::ends::Door::Login => return Ran::Answered(refuse(StatusCode::UNAUTHORIZED, "请先登录。"), None),
            crate::ends::Door::Refused => return Ran::Answered(refuse(StatusCode::FORBIDDEN, "你的账号不能用这个功能。"), None),
        }
    }
    let Some((name, source)) = func::file_of(conn, mode, &call.path) else { return Ran::Answered(refuse(StatusCode::NOT_FOUND, "没有这个功能。"), None) };
    let uploads = app.data_dir.join("uploads");
    let out = match reading {
        Some(on) => func::run_reading(conn, &uploads, &name, &source, &call, on),
        None => func::run(conn, &uploads, &name, &source, &call, mode == Mode::Preview),
    };
    match out.again {
        Again::AtWriter => return Ran::Writes,
        Again::OnReader => return Ran::Fetches,
        Again::No => {}
    }
    let resp = match (&out.error, mode) {
        // The script's own words go to the log (and to the builder in preview), never to a visitor.
        (Some(_), Mode::Live) => refuse(StatusCode::INTERNAL_SERVER_ERROR, func::FAILED),
        (Some(e), Mode::Preview) => answer(500, &json!({ "error": e, "logs": out.logs })),
        (None, _) => answer(out.status, &out.body),
    };
    match (mode, reading.is_some()) {
        (Mode::Live, false) => {
            func::record(conn, &call, &out);
            let mut writes = app.fn_writes.lock().unwrap_or_else(|e| e.into_inner());
            if out.wrote { writes.insert(asked.to_string()) } else { writes.remove(asked) };
            Ran::Answered(resp, None)
        }
        // The log is written at the writer, once the reader is given back.
        (Mode::Live, true) => Ran::Answered(resp, Some(Box::new((call, out)))),
        _ => Ran::Answered(resp, None),
    }
}

/// A live request to a function: any method, a small body, the member from their cookie.
pub async fn live(app: Shared, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, func::MAX_BODY).await else {
        return refuse(StatusCode::PAYLOAD_TOO_LARGE, "请求的内容太大了。");
    };
    let body = match body_of(&parts.headers, &bytes) {
        Ok(b) => b,
        Err(why) => return refuse(StatusCode::BAD_REQUEST, why),
    };
    let query = axum::extract::Query::<Vec<(String, String)>>::try_from_uri(&parts.uri).map(|q| q.0).unwrap_or_default();
    let token = super::members::session_token(&parts.headers);
    let (method, path) = (parts.method.as_str().to_string(), parts.uri.path().to_string());
    // On a surface's own address a function the surface does not have is the site's own (`/_fn/order` called from its pages),
    // never another surface's: only a path under the site's `_fn` falls back. (The door is asked again of whatever path
    // runs, in `respond_as`.)
    let site_path = parts
        .extensions
        .get::<super::address::Moved>()
        .map(|m| m.0.split('?').next().unwrap_or_default().to_string())
        .filter(|p| p.starts_with(&format!("/{}/", func::DIR)));
    // What was sent, as it was sent: the headers a script may see, a header sent twice as one value.
    let mut headers = serde_json::Map::new();
    for (name, value) in parts.headers.iter().filter(|(name, _)| !func::hidden_header(name.as_str())) {
        let value = String::from_utf8_lossy(value.as_bytes());
        match headers.get_mut(name.as_str()) {
            Some(Value::String(had)) => *had = format!("{had}, {value}"),
            _ => drop(headers.insert(name.as_str().to_string(), json!(value))),
        }
    }
    // `body_of` let it through, so it is text (or empty).
    let raw = String::from_utf8_lossy(&bytes).into_owned();
    let peer = parts.extensions.get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|c| c.0);
    let ip = super::client_key(&parts.headers, peer, super::trust_proxy());
    let call = Call { method, path, query, body, member: None, headers, raw, ip, timer: None };
    let failed = |e: tokio::task::JoinError| refuse(StatusCode::INTERNAL_SERVER_ERROR, &format!("服务器内部错误：{e}"));
    // A function that only reads runs on a reader, beside the others; one that writes waits its turn at the
    // writer. Which is which is learnt from its runs (`App::fn_writes`): one that asks to write on a reader is
    // stopped there, having written nothing, and run again at the writer.
    let known = app.fn_writes.lock().unwrap_or_else(|e| e.into_inner()).contains(&call.path);
    if !known {
        let (a, c, t, s) = (app.clone(), call.clone(), token.clone(), site_path.clone());
        match tokio::task::spawn_blocking(move || on_reader(&a, &c, t.as_deref(), s.as_deref(), false)).await {
            Ok(Some(resp)) => return resp,
            Ok(None) => {}
            Err(e) => return failed(e),
        }
    }
    // One run at the writer for each client address at a time: the others from that address wait here, holding
    // nothing, so one client cannot fill the line at the one writer and keep everyone else's writes waiting.
    let turn = Turn::take(&app, &call.ip).await;
    tokio::task::spawn_blocking(move || {
        let _turn = turn;
        let ran = {
            let conn = app.conn();
            let to_run = ready(&app, &conn, call.clone(), token.as_deref(), site_path.as_deref());
            respond_as(&app, &conn, Mode::Live, to_run, &call.path, None)
        };
        match ran {
            Ran::Answered(resp, _) => resp,
            // A run that calls a service (Outside services) stays on a reader while it waits, and moves to the
            // writer only when it starts to write: it is known to call a service first and write after.
            Ran::Fetches => {
                let _ = app.fn_writes.lock().unwrap_or_else(|e| e.into_inner()).remove(&call.path);
                on_reader(&app, &call, token.as_deref(), site_path.as_deref(), true).unwrap_or_else(|| refuse(StatusCode::INTERNAL_SERVER_ERROR, func::FAILED))
            }
            Ran::Writes => refuse(StatusCode::INTERNAL_SERVER_ERROR, func::FAILED),
        }
    })
    .await
    .unwrap_or_else(failed)
}

/// A live run on a reader, answered; `None` when it asked to write and is to run again at the writer (its address
/// is then remembered as one that writes). With `at_once` it is not run again: it moves to the writer itself when
/// it first writes.
fn on_reader(app: &App, call: &Call, token: Option<&str>, site_path: Option<&str>, at_once: bool) -> Option<Response> {
    let ran = {
        let reader = app.read();
        let upgrade = || (!reader.is_writer()).then(|| app.conn());
        let on = app.on_reader(&upgrade, at_once);
        respond_as(app, &reader, Mode::Live, ready(app, &reader, call.clone(), token, site_path), &call.path, Some(&on))
    };
    match ran {
        Ran::Answered(resp, logged) => {
            // The log is written at the writer, once the reader is given back.
            if let Some((call, out)) = logged.map(|b| *b).filter(|(_, out)| out.error.is_some() || !out.logs.is_empty()) {
                func::record(&app.conn(), &call, &out);
            }
            Some(resp)
        }
        Ran::Writes if !at_once => {
            let mut writes = app.fn_writes.lock().unwrap_or_else(|e| e.into_inner());
            // A function file answers every address under it, so the addresses are the caller's to make
            // up: past this many, what was learnt is learnt again rather than kept without end.
            if writes.len() >= 10_000 {
                writes.clear();
            }
            writes.insert(call.path.clone());
            None
        }
        _ => Some(refuse(StatusCode::INTERNAL_SERVER_ERROR, func::FAILED)),
    }
}

/// A client address's turn to run a function at the writer (`App::fn_turns`), given back when dropped.
struct Turn {
    app: Shared,
    client: String,
    _held: tokio::sync::OwnedMutexGuard<()>,
}

impl Turn {
    async fn take(app: &Shared, client: &str) -> Turn {
        let line = app.fn_turns.lock().unwrap_or_else(|e| e.into_inner()).entry(client.to_string()).or_default().clone();
        Turn { app: app.clone(), client: client.to_string(), _held: line.lock_owned().await }
    }
}

impl Drop for Turn {
    /// An address nobody waits for any more is forgotten: the map holds one, this turn the other.
    fn drop(&mut self) {
        let mut turns = self.app.fn_turns.lock().unwrap_or_else(|e| e.into_inner());
        if turns.get(&self.client).is_some_and(|line| std::sync::Arc::strong_count(line) <= 2) {
            turns.remove(&self.client);
        }
    }
}

/// `call` with its member, and on a surface's own address the site's function when the surface has none at that path.
/// The member is looked up for the function that will run: the site's function knows the site's accounts on a
/// surface's address too, as it does at the site's own, and another surface's account is nobody to it.
fn ready(app: &App, conn: &Connection, mut call: Call, token: Option<&str>, site_path: Option<&str>) -> Call {
    if let Some(site) = site_path.filter(|_| func::file_of(conn, Mode::Live, &call.path).is_none()) {
        call.path = site.to_string();
    }
    call.member = member(app, conn, token, &call.path);
    call
}

/// The logged-in member behind a cookie, while member login is live: an account of the surface whose accounts
/// the function at `path` takes, else nobody.
fn member(_app: &App, conn: &Connection, token: Option<&str>, path: &str) -> Option<Value> {
    token.filter(|_| crate::members::login_enabled(conn, false)).and_then(|t| crate::members::at(conn, t, path)).map(|m| crate::members::member_json(&m))
}
