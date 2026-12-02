//! Server functions over HTTP: `/…/_fn/<name>` runs the published script `…/_fn/<name>.js`.

use crate::calls::{self, Ran, Said, Who};
use crate::func::{self, Call};
use crate::site::Mode;
use crate::Shared;
use axum::extract::Request;
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode};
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

/// What a function answered, as HTTP: JSON, or what its `reply(…, { headers })` asked for (`func::http_reply`,
/// checked again here: an answer is only ever sent as that allows).
fn response((status, body): Said) -> Response {
    match func::http_reply(&body) {
        None => answer(status, &body),
        Some(Err(_)) => refuse(StatusCode::INTERNAL_SERVER_ERROR, func::FAILED),
        Some(Ok(http)) => {
            let status = StatusCode::from_u16(status).unwrap_or(StatusCode::OK);
            let mut resp = (status, [(header::CACHE_CONTROL, "no-store")], http.body).into_response();
            for (name, value) in http.headers {
                let (Ok(name), Ok(value)) = (HeaderName::try_from(name), HeaderValue::from_str(&value)) else { continue };
                if name == header::SET_COOKIE {
                    resp.headers_mut().append(name, value);
                } else {
                    resp.headers_mut().insert(name, value);
                }
            }
            resp
        }
    }
}

/// `a=1&b=%E5%B0%8F` as an object of text.
fn form(text: &str) -> Value {
    crate::func::pairs(text).into_iter().map(|(k, v)| (k, json!(v))).collect::<serde_json::Map<_, _>>().into()
}

/// The body as the function sees it, by its content type: a form as an object of text, JSON as it is, other text
/// as text. Null when it cannot be read so (binary, JSON that is not): the function has it whole in `req.raw` and
/// `req.bytes()`, and decides.
fn body_of(headers: &HeaderMap, bytes: &[u8]) -> Value {
    let kind = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or_default().to_ascii_lowercase();
    let Some(text) = std::str::from_utf8(bytes).ok().filter(|t| !t.is_empty()) else { return Value::Null };
    if kind.starts_with("application/x-www-form-urlencoded") {
        form(text)
    } else if kind.contains("json") || kind.is_empty() {
        serde_json::from_str(text).unwrap_or(Value::Null)
    } else {
        json!(text)
    }
}

/// A multipart body (a form with files): its text fields as the body, its files as `req.files`.
async fn multipart(boundary: String, bytes: axum::body::Bytes) -> Result<(Value, Vec<func::Upload>), String> {
    let stream = futures_util::stream::once(async move { Ok::<_, std::convert::Infallible>(bytes) });
    let mut form = multer::Multipart::new(stream, boundary);
    let (mut fields, mut files) = (serde_json::Map::new(), vec![]);
    let bad = |e: multer::Error| format!("读取上传内容失败：{e}。");
    while let Some(field) = form.next_field().await.map_err(bad)? {
        let name = field.name().unwrap_or_default().to_string();
        match field.file_name().map(String::from) {
            Some(file) => {
                let kind = field.content_type().map_or_else(|| "application/octet-stream".to_string(), ToString::to_string);
                let bytes = field.bytes().await.map_err(bad)?;
                files.push(func::Upload { field: name, name: file, kind, bytes: bytes.to_vec().into() });
            }
            None => {
                let text = field.text().await.map_err(bad)?;
                fields.insert(name, json!(text));
            }
        }
    }
    Ok((Value::Object(fields), files))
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
/// as `req.params`; or, for a stream route, the stream opens.
pub async fn routed(app: Shared, req: Request, func_path: String, params: serde_json::Map<String, Value>) -> Response {
    if let Some(name) = crate::appdata::stream_of(&func_path) {
        return stream(&app, req, name.to_string());
    }
    run(app, req, Some((func_path, params))).await
}

/// A stream route: server-sent events, one each time a kept run of the system's functions sends the signal the
/// route names (`signal(name, data)`): its data as the event's (text as it is, anything else as JSON). Open as long
/// as a stream of the content API is, and counted with those.
fn stream(app: &Shared, req: Request, name: String) -> Response {
    use axum::response::sse::{Event, KeepAlive, Sse};
    let peer = req.extensions().get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|c| c.0);
    let client = super::client_key(req.headers(), peer, super::trust_proxy());
    let Some(slot) = crate::api::Slot::take(client) else {
        let mut resp = refuse(StatusCode::TOO_MANY_REQUESTS, "现在开着的实时连接太多了，过一会儿再连。");
        resp.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from_static("30"));
        return resp;
    };
    let heard = func::listen(&super::Sys::of(app, req.extensions()));
    let ends = tokio::time::Instant::now() + crate::api::STREAM_LIFE;
    let events = futures_util::stream::unfold((heard, slot), move |(mut heard, slot)| {
        let name = name.clone();
        async move {
            loop {
                let got = tokio::time::timeout_at(ends, heard.recv()).await.ok()?;
                match got {
                    Ok((said, data)) if said == name => {
                        let text = data.as_str().map_or_else(|| data.to_string(), String::from).replace('\r', "");
                        return Some((Ok::<_, std::convert::Infallible>(Event::default().data(text)), (heard, slot)));
                    }
                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
                }
            }
        }
    });
    let mut resp = Sse::new(events).keep_alive(KeepAlive::new().interval(std::time::Duration::from_secs(15))).into_response();
    // A proxy in front must pass each event on as it comes, not hold them back.
    resp.headers_mut().insert("x-accel-buffering", HeaderValue::from_static("no"));
    resp
}

async fn run(app: Shared, req: Request, route: Option<(String, serde_json::Map<String, Value>)>) -> Response {
    let (parts, body) = req.into_parts();
    let sys = super::Sys::of(&app, &parts.extensions);
    let s = sys.clone();
    let limit = tokio::task::spawn_blocking(move || crate::appdata::max_body(&s.read())).await.unwrap_or(func::BODY);
    let Ok(bytes) = axum::body::to_bytes(body, limit).await else {
        return refuse(StatusCode::PAYLOAD_TOO_LARGE, &format!("请求的内容太大了：最多 {} MB。", limit >> 20));
    };
    let boundary = parts.headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).and_then(|t| multer::parse_boundary(t).ok());
    let (body, files, raw) = match boundary {
        Some(b) => match multipart(b, bytes.clone()).await {
            Ok((body, files)) => (body, files, String::new()),
            Err(why) => return refuse(StatusCode::BAD_REQUEST, &why),
        },
        None => (body_of(&parts.headers, &bytes), vec![], std::str::from_utf8(&bytes).map(String::from).unwrap_or_default()),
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
    for (name, value) in parts.headers.iter() {
        let value = String::from_utf8_lossy(value.as_bytes());
        if func::hidden_header(name.as_str(), &value) {
            continue;
        }
        let value = if name == header::COOKIE { func::cookie_header(&value).into() } else { value };
        if value.is_empty() {
            continue;
        }
        match headers.get_mut(name.as_str()) {
            Some(Value::String(had)) => *had = format!("{had}, {value}"),
            _ => drop(headers.insert(name.as_str().to_string(), json!(value))),
        }
    }
    let cookies = parts.headers.get_all(header::COOKIE).iter().filter_map(|v| v.to_str().ok()).flat_map(func::cookies_of).collect();
    let peer = parts.extensions.get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|c| c.0);
    let ip = super::client_key(&parts.headers, peer, super::trust_proxy());
    let (path, params, who) = match route {
        Some((to, params)) => (to, params, Who::Page { token, page: super::members::sent_from(&parts.headers) }),
        None => (path, Default::default(), Who::Session { token, site_path }),
    };
    let call = Call { method, path, query, body, headers, cookies, files, raw, bytes: bytes.to_vec().into(), ip, params, ..Default::default() };
    response(calls::run_live(sys, call, who).await)
}

#[cfg(test)]
mod tests {
    use super::*;
    /// An answer marked as `reply(…, { headers })` makes it (`func::HTTP` is made at start).
    fn marked(v: Value) -> Value {
        Value::Object([(func::HTTP.clone(), v)].into_iter().collect())
    }

    #[tokio::test]
    async fn a_reply_sends_text_bytes_and_its_own_cookies_only() {
        let body = |r: Response| async move { axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap().to_vec() };
        let text = response((201, marked(json!({ "headers": { "Content-Type": "text/csv", "Set-Cookie": ["sid=1; Path=/", "b=2"] }, "body": "a,b\n1,2" }))));
        assert_eq!(text.status(), 201);
        assert_eq!(text.headers()[header::CONTENT_TYPE], "text/csv");
        assert_eq!(text.headers().get_all(header::SET_COOKIE).iter().count(), 2);
        assert_eq!(body(text).await, b"a,b\n1,2");
        let bytes = response((200, Value::Object([(func::HTTP.clone(), json!({ "headers": null, "body": "AAEC", "bin": true }))].into_iter().collect())));
        assert_eq!(bytes.headers()[header::CONTENT_TYPE], "application/octet-stream");
        assert_eq!(body(bytes).await, [0, 1, 2]);
        // The harness's own cookies are never a function's to set, however the answer came to carry them.
        let theirs = response((200, marked(json!({ "headers": { "set-cookie": "hc_member=x" }, "body": 1 }))));
        assert_eq!(theirs.status(), 500);
        assert!(theirs.headers().get(header::SET_COOKIE).is_none());
        // A plain answer stays JSON.
        assert_eq!(body(response((200, json!("hi")))).await, b"\"hi\"");
    }

    #[tokio::test]
    async fn a_form_with_files_is_read_as_fields_and_files() {
        let sent = "--XX\r\nContent-Disposition: form-data; name=\"title\"\r\n\r\nhello\r\n--XX\r\nContent-Disposition: form-data; name=\"doc\"; filename=\"a.csv\"\r\nContent-Type: text/csv\r\n\r\na,b\r\n--XX--\r\n";
        let (body, files) = multipart("XX".into(), sent.into()).await.unwrap();
        assert_eq!(body["title"], "hello");
        assert_eq!((files[0].field.as_str(), files[0].name.as_str(), files[0].kind.as_str(), &files[0].bytes[..]), ("doc", "a.csv", "text/csv", &b"a,b"[..]));
    }
}
