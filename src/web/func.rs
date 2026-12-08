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

pub(super) fn refuse(status: StatusCode, why: &str) -> Response {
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
        Ran::Writes | Ran::Fetches | Ran::Alone => refuse(StatusCode::INTERNAL_SERVER_ERROR, func::FAILED),
    }
}

/// A live request to a function: any method, a small body, the member from their cookie.
pub async fn live(app: Shared, req: Request) -> Response {
    run(app, req, None).await
}

/// A live request to one of the system's routes (`appdata`): the route's function runs, with what its pattern took
/// as `req.params`; or, for a stream, a socket or a Socket.IO route, the connection opens.
pub async fn routed(app: Shared, req: Request, func_path: String, params: serde_json::Map<String, Value>) -> Response {
    if let Some((name, func)) = crate::appdata::socketio_of(&func_path) {
        return super::socketio::live(app, req, name.to_string(), func).await;
    }
    if let Some(name) = crate::appdata::stream_of(&func_path) {
        return stream(&app, req, name.to_string());
    }
    if let Some((name, func)) = crate::appdata::socket_of(&func_path) {
        return socket(app, req, name.to_string(), func, params).await;
    }
    run(app, req, Some((func_path, params))).await
}

/// The largest message a socket takes, and the most it takes from one connection in a second: more ends it.
pub(crate) const MAX_MESSAGE: usize = 64 * 1024;
pub(crate) const MESSAGES_A_SECOND: u32 = 20;

/// The request's headers and cookies as a script sees them (`func::hidden_header`, `func::cookie_header`): a header
/// sent twice as one value.
pub(super) fn seen(sent: &HeaderMap) -> (serde_json::Map<String, Value>, serde_json::Map<String, Value>) {
    let mut headers = serde_json::Map::new();
    for (name, value) in sent.iter() {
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
    let cookies = sent.get_all(header::COOKIE).iter().filter_map(|v| v.to_str().ok()).flat_map(func::cookies_of).collect();
    (headers, cookies)
}

/// A socket route: a WebSocket the front end opens (`new WebSocket("/ws")`). Whatever a kept run of the system's
/// functions sends with the signal the route names (`signal(name, data, { to })`) goes to everyone connected, or to
/// the members it is for; each message that comes in runs the route's function, when it names one, as a request
/// of whoever is connected (`req.method` is `"MESSAGE"`, `req.body` what was sent: JSON read as JSON, anything
/// else as text; the headers and cookies are those the connection was opened with), and what the function
/// returns goes back to the one who sent it. Counted with the streams, and open as long as one.
async fn socket(app: Shared, req: Request, name: String, func: Option<String>, params: serde_json::Map<String, Value>) -> Response {
    use axum::extract::ws::WebSocketUpgrade;
    use axum::extract::FromRequestParts;
    let (mut parts, _) = req.into_parts();
    // A page of another site may not open it in a visitor's name: a browser says where the page is from.
    let here = parts.extensions.get::<super::Address>().map_or(app.origin.clone(), |a| a.here.clone());
    if parts.headers.get(header::ORIGIN).is_some_and(|o| o.as_bytes() != here.as_bytes()) {
        return refuse(StatusCode::FORBIDDEN, "请求来源与这个网址不一致，已拒绝。");
    }
    let sys = super::Sys::of(&app, &parts.extensions);
    let peer = parts.extensions.get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|c| c.0);
    let ip = super::client_key(&parts.headers, peer, super::trust_proxy());
    let (headers, cookies) = seen(&parts.headers);
    let query = axum::extract::Query::<Vec<(String, String)>>::try_from_uri(&parts.uri).map(|q| q.0).unwrap_or_default();
    let who = Who::Page { token: super::members::session_token(&parts.headers), page: super::members::sent_from(&parts.headers) };
    let me = listener(&sys, &parts.headers, parts.uri.query());
    let Ok(upgrade) = WebSocketUpgrade::from_request_parts(&mut parts, &()).await else {
        return refuse(StatusCode::UPGRADE_REQUIRED, "这个地址是一条 WebSocket：页面里用 new WebSocket(…) 连它。");
    };
    let Some(slot) = crate::api::Slot::take(ip.clone()) else {
        let mut resp = refuse(StatusCode::TOO_MANY_REQUESTS, "现在开着的实时连接太多了，过一会儿再连。");
        resp.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from_static("30"));
        return resp;
    };
    let heard = func::listen(&sys);
    // Every message is a call like this one, with its own body.
    let call = func.map(|path| Call { method: "MESSAGE".into(), path, query, headers, cookies, ip, params, ..Default::default() });
    upgrade.max_message_size(MAX_MESSAGE).max_frame_size(MAX_MESSAGE).on_upgrade(move |ws| carry(sys, ws, name, call, Some(who), me, heard, slot))
}

/// A stream route opened from the frame of an admin's preview (`site::preview`): the events are what the trial
/// runs asked from previews of this system signal (`func::listen_preview`), for the member the preview stands in
/// as. No visitor's connection hears them, and none of a kept run's reach here.
pub(super) fn preview_stream(sys: &crate::System, client: String, name: String, me: Option<i64>) -> Response {
    let Some(slot) = crate::api::Slot::take(client) else {
        return refuse(StatusCode::TOO_MANY_REQUESTS, "现在开着的实时连接太多了，过一会儿再连。");
    };
    let mut resp = events(func::listen_preview(sys), me, name, slot);
    // The frame is sandboxed (an opaque origin): its EventSource is a cross-origin request.
    resp.headers_mut().insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
    resp
}

/// A socket route opened from the frame of an admin's preview: each message runs the drafted function as a trial
/// that keeps nothing, for the member the preview stands in as, and what trial runs signal is carried to it as to
/// `preview_stream`. The preview's token, in the address, is what lets it in: a sandboxed frame names no origin.
pub(super) async fn preview_socket(sys: std::sync::Arc<crate::System>, parts: &mut axum::http::request::Parts, client: String, name: String, func: Option<String>, params: serde_json::Map<String, Value>, member: Option<Value>) -> Response {
    use axum::extract::ws::WebSocketUpgrade;
    use axum::extract::FromRequestParts;
    let (headers, cookies) = seen(&parts.headers);
    let query = axum::extract::Query::<Vec<(String, String)>>::try_from_uri(&parts.uri).map(|q| q.0).unwrap_or_default();
    let Ok(upgrade) = WebSocketUpgrade::from_request_parts(parts, &()).await else {
        return refuse(StatusCode::UPGRADE_REQUIRED, "这个地址是一条 WebSocket：页面里用 new WebSocket(…) 连它。");
    };
    let Some(slot) = crate::api::Slot::take(client.clone()) else {
        return refuse(StatusCode::TOO_MANY_REQUESTS, "现在开着的实时连接太多了，过一会儿再连。");
    };
    let me = member.as_ref().and_then(|m| m["id"].as_i64());
    let heard = func::listen_preview(&sys);
    let call = func.map(|path| Call { method: "MESSAGE".into(), path, query, headers, cookies, ip: client, params, member, frame: true, ..Default::default() });
    upgrade.max_message_size(MAX_MESSAGE).max_frame_size(MAX_MESSAGE).on_upgrade(move |ws| carry(sys, ws, name, call, None, me, heard, slot))
}

/// One open socket, until either side closes it or its hour is up (`socket`). `who`: whose live call each message
/// is; none for a socket of a preview's frame, whose messages are trials for whom `call` names (`preview_socket`).
#[allow(clippy::too_many_arguments)]
async fn carry(sys: std::sync::Arc<crate::System>, mut ws: axum::extract::ws::WebSocket, name: String, call: Option<Call>, who: Option<Who>, me: Option<i64>, mut heard: tokio::sync::broadcast::Receiver<func::Signal>, slot: crate::api::Slot) {
    use axum::extract::ws::Message;
    use tokio::sync::broadcast::error::RecvError;
    let ends = tokio::time::Instant::now() + crate::api::STREAM_LIFE;
    let (mut second, mut count) = (std::time::Instant::now(), 0u32);
    // What goes out: text as it is, anything else as JSON; the bytes of a `reply` made of bytes as bytes.
    let out = |v: &Value| -> Option<Message> {
        match func::http_reply(v) {
            Some(Ok(http)) => Some(match String::from_utf8(http.body) {
                Ok(text) => Message::Text(text.into()),
                Err(e) => Message::Binary(e.into_bytes().into()),
            }),
            Some(Err(_)) => None,
            None if v.is_null() => None,
            None => Some(Message::Text(v.as_str().map_or_else(|| v.to_string(), String::from).into())),
        }
    };
    loop {
        tokio::select! {
            got = ws.recv() => {
                let (text, bytes): (String, Vec<u8>) = match got {
                    Some(Ok(Message::Text(t))) => (t.to_string(), t.as_bytes().to_vec()),
                    Some(Ok(Message::Binary(b))) => (std::str::from_utf8(&b).map(String::from).unwrap_or_default(), b.to_vec()),
                    // Pings are answered by the socket itself.
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                };
                if second.elapsed() >= std::time::Duration::from_secs(1) {
                    (second, count) = (std::time::Instant::now(), 0);
                }
                count += 1;
                if count > MESSAGES_A_SECOND {
                    break;
                }
                let Some(call) = &call else { continue };
                let body = serde_json::from_str::<Value>(&text).unwrap_or_else(|_| if text.is_empty() { Value::Null } else { json!(text) });
                let call = Call { body, raw: text, bytes: bytes.into(), ..call.clone() };
                let (_, said) = match &who {
                    Some(who) => calls::run_live(sys.clone(), call, who.clone()).await,
                    None => calls::run_frame(sys.clone(), call).await,
                };
                if let Some(message) = out(&said) {
                    if ws.send(message).await.is_err() {
                        break;
                    }
                }
            }
            signalled = heard.recv() => match signalled {
                Ok(s) if s.name == name && s.to.as_ref().is_none_or(|to| me.is_some_and(|me| to.contains(&me))) => {
                    if let Some(message) = out(&s.data) {
                        if ws.send(message).await.is_err() {
                            break;
                        }
                    }
                }
                Ok(_) | Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => break,
            },
            _ = tokio::time::sleep_until(ends) => break,
        }
    }
    drop(slot);
}

/// The member a stream or a socket is open for: the one whose session token the request carries, wherever the front
/// end puts it — the harness's own cookie or `Authorization: Bearer`, a cookie of the system's own naming (`sid`,
/// as its sign-in set it), or the address (`?token=`, `?access_token=`: a browser's `EventSource` and `WebSocket`
/// can send no header). Asked once, as the connection opens.
pub(crate) fn listener(sys: &crate::System, headers: &axum::http::HeaderMap, query: Option<&str>) -> Option<i64> {
    let mut tokens: Vec<String> = super::members::session_token(headers).into_iter().collect();
    tokens.extend(headers.get_all(header::COOKIE).iter().filter_map(|v| v.to_str().ok()).flat_map(func::cookies_of).filter_map(|(_, v)| v.as_str().map(String::from)));
    tokens.extend(["token", "access_token"].iter().filter_map(|key| super::address::param(query, key)));
    tokens.retain(|t| (16..=200).contains(&t.len()));
    if tokens.is_empty() {
        return None;
    }
    let conn = sys.read();
    tokens.iter().find_map(|t| crate::members::from_token(&conn, t)).map(|m| m.id)
}

/// A stream route: server-sent events, one each time a kept run of the system's functions sends the signal the
/// route names (`signal(name, data, { event, id, to })`): its data as the event's (text as it is, anything else as
/// JSON), named and numbered when the signal says so, and sent only to the members it is for when it names some.
/// Open as long as a stream of the content API is, and counted with those.
fn stream(app: &Shared, req: Request, name: String) -> Response {
    let peer = req.extensions().get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|c| c.0);
    let client = super::client_key(req.headers(), peer, super::trust_proxy());
    let Some(slot) = crate::api::Slot::take(client) else {
        let mut resp = refuse(StatusCode::TOO_MANY_REQUESTS, "现在开着的实时连接太多了，过一会儿再连。");
        resp.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from_static("30"));
        return resp;
    };
    let sys = super::Sys::of(app, req.extensions());
    let heard = func::listen(&sys);
    // Whose connection it is, for what is signalled to some members only (`signal(…, { to })`).
    let me = listener(&sys, req.headers(), req.uri().query());
    events(heard, me, name, slot)
}

/// The events of one open stream: each signal called `name` that `heard` brings and that is for `me` (or for
/// everyone), until the stream's hour is up.
fn events(heard: tokio::sync::broadcast::Receiver<func::Signal>, me: Option<i64>, name: String, slot: crate::api::Slot) -> Response {
    use axum::response::sse::{Event, KeepAlive, Sse};
    let ends = tokio::time::Instant::now() + crate::api::STREAM_LIFE;
    let events = futures_util::stream::unfold((heard, slot), move |(mut heard, slot)| {
        let name = name.clone();
        async move {
            loop {
                let got = tokio::time::timeout_at(ends, heard.recv()).await.ok()?;
                match got {
                    Ok(s) if s.name == name && s.to.as_ref().is_none_or(|to| me.is_some_and(|me| to.contains(&me))) => {
                        let text = s.data.as_str().map_or_else(|| s.data.to_string(), String::from).replace('\r', "");
                        let mut event = Event::default().data(text);
                        if let Some(called) = &s.event {
                            event = event.event(called);
                        }
                        if let Some(id) = &s.id {
                            event = event.id(id);
                        }
                        return Some((Ok::<_, std::convert::Infallible>(event), (heard, slot)));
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
    // As last read, while nothing was written since (`cache::Recent`): most calls take no connection for it. Else
    // read again, waiting for a reader if need be: a limit a publish has raised is not refused meanwhile.
    let limit = match sys.fns.max_body.fresh(sys.cache.writes()) {
        Some(limit) => limit,
        None => {
            let read = |s: &crate::System, c: &crate::Read| s.fns.max_body.get(c.writes(), || Some(crate::appdata::max_body(c))).map_or(func::BODY, |(limit, _)| limit);
            match super::reading(sys.clone(), read).await {
                Ok(limit) => limit,
                Err(busy) => return busy.into_response(),
            }
        }
    };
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
    // What was sent, as it was sent.
    let (headers, cookies) = seen(&parts.headers);
    let peer = parts.extensions.get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|c| c.0);
    let ip = super::client_key(&parts.headers, peer, super::trust_proxy());
    let (path, params, time, who) = match route {
        Some((to, params)) => {
            let (path, time) = crate::appdata::timed(&to);
            (path.to_string(), params, time, Who::Page { token, page: super::members::sent_from(&parts.headers) })
        }
        None => (path, Default::default(), None, Who::Session { token, site_path }),
    };
    let call = Call { method, path, query, body, headers, cookies, files, raw, bytes: bytes.to_vec().into(), ip, params, time, ..Default::default() };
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
