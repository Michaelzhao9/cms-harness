//! Server functions over HTTP: `/…/_fn/<name>` runs the published script `…/_fn/<name>.js`.

use crate::calls::{self, Ran, Said, Who};
use crate::func::{self, Call};
use crate::site::Mode;
use crate::Shared;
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

fn response((status, body): Said) -> Response {
    answer(status, &body)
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
pub fn respond(sys: &crate::System, conn: &Connection, mode: Mode, call: Call) -> Response {
    let asked = call.path.clone();
    match calls::respond_as(sys, conn, mode, call, &asked, None) {
        Ran::Answered(resp, _) => response(resp),
        Ran::Writes | Ran::Fetches => refuse(StatusCode::INTERNAL_SERVER_ERROR, func::FAILED),
    }
}

/// A live request to a function: any method, a small body, the member from their cookie.
pub async fn live(app: Shared, req: Request) -> Response {
    run(app, req, None).await
}

/// A live request to one of the system's routes (`appdata`): the route's function runs, with what its pattern took
/// as `req.params`.
pub async fn routed(app: Shared, req: Request, func_path: String, params: serde_json::Map<String, Value>) -> Response {
    run(app, req, Some((func_path, params))).await
}

async fn run(app: Shared, req: Request, route: Option<(String, serde_json::Map<String, Value>)>) -> Response {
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
    let (path, params, who) = match route {
        Some((to, params)) => (to, params, Who::Page { token, page: super::members::sent_from(&parts.headers) }),
        None => (path, Default::default(), Who::Session { token, site_path }),
    };
    let call = Call { method, path, query, body, member: None, headers, raw, ip, timer: None, assistant: false, params, wait: None, turn: None };
    response(calls::run_live(super::Sys::of(&app, &parts.extensions), call, who).await)
}
