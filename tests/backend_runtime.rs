//! What a back end grown for a front end written elsewhere must be able to do, beyond answering JSON: events with
//! the names the front end listens for, sent to the people they are for; a function that takes longer than a
//! half second where its route says so; another server's address, written into the front end, answered here; and
//! a file of any kind kept as it came.
mod common;
use axum::http::{header, Request, StatusCode};
use common::*;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

fn write(app: &cms_harness::Shared, path: &str, content: &str) {
    // A back end's addresses are written with their description: no release adds one without it.
    if path == "_server/routes.json" {
        return write_routes(app, "site", content);
    }
    ok(app, &builder(), "write_site_file", json!({ "path": path, "content": content, "note": "t" }));
}

async fn raw(app: &cms_harness::Shared, req: Request<axum::body::Body>) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let resp = cms_harness::api::router(app.clone()).oneshot(req).await.unwrap();
    let (status, headers) = (resp.status(), resp.headers().clone());
    (status, headers, resp.into_body().collect().await.unwrap().to_bytes().to_vec())
}

async fn text(app: &cms_harness::Shared, path: &str) -> String {
    String::from_utf8(raw(app, Request::get(path).body(axum::body::Body::empty()).unwrap()).await.2).unwrap()
}

/// The next event of an open stream, as the browser is sent it; `None` when none comes in a moment.
async fn next_event(body: &mut axum::body::Body) -> Option<String> {
    let frame = tokio::time::timeout(std::time::Duration::from_millis(600), body.frame()).await.ok()??.ok()?;
    Some(String::from_utf8(frame.into_data().ok()?.to_vec()).unwrap().trim().to_string())
}

#[tokio::test]
async fn a_stream_names_its_events_and_sends_each_to_whom_it_is_for() {
    let app = app();
    ok(&app, &builder(), "set_member_login", json!({ "enabled": true, "note": "t" }));
    for who in ["ann", "bob"] {
        ok(&app, &builder(), "create_member", json!({ "email": who, "password": "secret1", "name": who, "note": "t" }));
    }
    write(&app, "_server/_fn/login.js", r#"export default (req) => { const { token } = members.login(req.body.email, "secret1"); return { token }; }"#);
    write(&app, "_server/_fn/say.js", r#"
export default function (req) {
  const b = req.body;
  signal("notes", b.data, { event: b.event, id: b.id, to: b.to });
  return {};
}
"#);
    write(&app, "_server/routes.json", r#"[{"method": "POST", "path": "/login", "fn": "login"}, {"method": "POST", "path": "/say", "fn": "say"}, {"path": "/api/events", "stream": "notes"}]"#);
    publish_all(&app);
    let token = |who: &'static str| {
        let app = app.clone();
        async move { post_json(&app, "/login", None, json!({ "email": who })).await.1["token"].as_str().unwrap().to_string() }
    };
    let (ann, bob) = (token("ann").await, token("bob").await);
    let open = |req: axum::http::request::Builder| {
        let app = app.clone();
        async move { cms_harness::api::router(app).oneshot(req.body(axum::body::Body::empty()).unwrap()).await.unwrap().into_body() }
    };
    // A browser's EventSource sends no header: the system's own cookie, or the token in the address, says who listens.
    let mut anns = open(Request::get("/api/events").header(header::COOKIE, format!("sid={ann}"))).await;
    let mut bobs = open(Request::get(format!("/api/events?token={bob}"))).await;
    let mut nobody = open(Request::get("/api/events")).await;

    // Named and numbered as the front end listens for it (`source.addEventListener("note", …)`).
    post_json(&app, "/say", None, json!({ "data": { "title": "一" }, "event": "note", "id": "7" })).await;
    for body in [&mut anns, &mut bobs, &mut nobody] {
        let got = next_event(body).await.expect("everyone listening hears it");
        let lines: Vec<&str> = got.lines().collect();
        assert!(lines.contains(&"event: note") && lines.contains(&"id: 7") && lines.contains(&"data: {\"title\":\"一\"}"), "{got}");
    }
    // With neither, it is the plain event it always was.
    post_json(&app, "/say", None, json!({ "data": "plain" })).await;
    assert_eq!(next_event(&mut nobody).await.as_deref(), Some("data: plain"));
    assert_eq!((next_event(&mut anns).await.as_deref(), next_event(&mut bobs).await.as_deref()), (Some("data: plain"), Some("data: plain")));
    // For one member: only the connection that is theirs.
    post_json(&app, "/say", None, json!({ "data": "给 bob", "to": 2 })).await;
    assert_eq!(next_event(&mut bobs).await.as_deref(), Some("data: 给 bob"));
    assert_eq!((next_event(&mut anns).await, next_event(&mut nobody).await), (None, None), "nobody else is sent it");
    post_json(&app, "/say", None, json!({ "data": "给两个人", "to": [1, 2] })).await;
    assert!(next_event(&mut anns).await.is_some() && next_event(&mut bobs).await.is_some());
    assert_eq!(next_event(&mut nobody).await, None);
}

const SLOW: &str = "export default function () { let x = 0; const until = Date.now() + 900; while (Date.now() < until) x++; return { done: true }; }";

#[tokio::test(flavor = "multi_thread")]
async fn a_route_may_give_its_function_longer_than_half_a_second() {
    let app = app();
    write(&app, "_server/_fn/report.js", SLOW);
    write(&app, "_server/routes.json", r#"[{"path": "/api/report", "fn": "report", "time_ms": 4000}, {"path": "/api/quick", "fn": "report"}]"#);
    publish_all(&app);
    let (status, _, body) = get(&app, "/api/report", None).await;
    assert_eq!((status.as_u16(), body), (200, json!({ "done": true })));
    // Without it, the same function is stopped where every function is, and the log says at what.
    assert_eq!(get(&app, "/api/quick", None).await.0.as_u16(), 500);
    let log = ok(&app, &builder(), "function_log", json!({})).to_string();
    assert!(log.contains("时间上限（500 毫秒）"), "{log}");
    // The limit it asked for is its own limit, said as such when it runs out.
    write(&app, "_server/routes.json", r#"[{"path": "/api/report", "fn": "report", "time_ms": 600}]"#);
    publish_all(&app);
    assert_eq!(get(&app, "/api/report", None).await.0.as_u16(), 500);
    assert!(ok(&app, &builder(), "function_log", json!({})).to_string().contains("时间上限（600 毫秒）"));
    // No route lets a function run without end.
    for bad in [r#"[{"path": "/x", "fn": "report", "time_ms": 60000}]"#, r#"[{"path": "/x", "fn": "report", "time_ms": 0}]"#, r#"[{"path": "/x", "fn": "report", "time_ms": "long"}]"#, r#"[{"path": "/x", "stream": "s", "time_ms": 900}]"#] {
        assert!(err(&app, &builder(), "write_site_file", json!({ "path": "_server/routes.json", "content": bad, "note": "t" })).contains("time_ms"), "{bad}");
    }
}

#[tokio::test]
async fn another_server_written_into_the_front_end_is_answered_here_without_changing_a_byte_of_it() {
    let app = app();
    let script = "const HOST = \"https://api.teamnotes.example\";\nexport const status = () => fetch(HOST + \"/v1/status\").then(r => r.json());\nexport const notes = () => fetch(`https://api.teamnotes.example/v1/notes?n=${3}`);\nconst docs = \"https://api.teamnotes.example.org/docs\";\nconst other = \"https://cdn.example.com/x.js\";\nexport const settings = () => fetch(\"/config.json\");\n";
    let page = "<!doctype html><html><body><script>window.CONFIG = { api: \"https://api.teamnotes.example/v1\" };</script><script type=\"module\" src=\"/app.js\"></script></body></html>";
    ok(&app, &builder(), "wrap_project", json!({ "zip_base64": zip_of(&[("index.html", page.as_bytes()), ("app.js", script.as_bytes()), ("config.json", br#"{"apiUrl": "https://api.teamnotes.example"}"#)]), "note": "t" }));
    write(&app, "_server/_fn/status.js", "export default () => ({ state: \"up\" })");
    write(&app, "_server/routes.json", r#"[{"path": "/v1/status", "fn": "status"}]"#);
    publish_all(&app);
    // Until the system says the server is its own to answer for, the front end goes out as it came.
    assert_eq!(text(&app, "/app.js").await, script);

    write(&app, "_server/server.json", r#"{"hosts": ["https://api.teamnotes.example"]}"#);
    publish_all(&app);
    let sent = text(&app, "/app.js").await;
    assert!(sent.contains("const HOST = \"\";") && sent.contains("fetch(`/v1/notes?n=${3}`)"), "the server's address is gone from what it asks: {sent}");
    assert!(sent.contains("\"https://api.teamnotes.example.org/docs\"") && sent.contains("\"https://cdn.example.com/x.js\""), "another server is left alone: {sent}");
    let home = text(&app, "/").await;
    assert!(home.contains("window.CONFIG = { api: \"/v1\" };"), "the scripts a page writes into itself too: {home}");
    assert_eq!(text(&app, "/config.json").await, r#"{"apiUrl": ""}"#);
    // What the front end now asks is answered by the system's route.
    assert_eq!(get(&app, "/v1/status", None).await.2, json!({ "state": "up" }));
    // What is stored is what came, byte for byte: taken out, it names its own server again.
    let kept = ok(&app, &builder(), "get_site_file", json!({ "path": "app.js" }));
    assert_eq!(kept["content"].as_str(), Some(script));
    // Said no longer, it goes out as it came once more.
    write(&app, "_server/server.json", "{}");
    publish_all(&app);
    assert_eq!(text(&app, "/app.js").await, script);
    // Only a server's address may be named.
    write(&app, "_server/server.json", r#"{"hosts": ["api.teamnotes.example/v1"]}"#);
    assert!(ok(&app, &builder(), "check_system", json!({}))["problems"].to_string().contains("hosts"));
}

fn zip_of(files: &[(&str, &[u8])]) -> String {
    use base64::Engine;
    use std::io::Write;
    let mut out = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut out);
        for (name, bytes) in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
    }
    base64::engine::general_purpose::STANDARD.encode(out.into_inner())
}

fn multipart(name: &str, bytes: &[u8]) -> Request<axum::body::Body> {
    let mut body = format!("--XX\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: application/octet-stream\r\n\r\n").into_bytes();
    body.extend_from_slice(bytes);
    body.extend_from_slice(b"\r\n--XX--\r\n");
    Request::post("/api/upload").header(header::CONTENT_TYPE, "multipart/form-data; boundary=XX").body(body.into()).unwrap()
}

#[tokio::test]
async fn a_function_keeps_a_file_of_any_kind_as_it_came() {
    let app = app();
    write(&app, "_server/_fn/upload.js", "export default (req) => ({ url: files.save(req.files[0]).path })");
    write(&app, "_server/routes.json", r#"[{"method": "POST", "path": "/api/upload", "fn": "upload"}]"#);
    publish_all(&app);
    let sheet: Vec<u8> = (0u8..=255).cycle().take(3000).collect();
    for (name, bytes, ext, kind, download) in [
        ("报表.xlsx", sheet.as_slice(), "xlsx", "application/octet-stream", true),
        ("notes.txt", "你好".as_bytes(), "txt", "application/octet-stream", true),
        ("page.html", b"<script>alert(1)</script>".as_slice(), "bin", "application/octet-stream", true),
        ("evil.svg", b"<svg onload=\"alert(1)\"/>".as_slice(), "svg", "application/octet-stream", true),
        ("song.mp3", b"ID3\x03\x00\x00\x00".as_slice(), "mp3", "audio/mpeg", false),
    ] {
        let (status, _, body) = raw(&app, multipart(name, bytes)).await;
        let url = serde_json::from_slice::<Value>(&body).unwrap()["url"].as_str().unwrap_or_default().to_string();
        assert!(status == StatusCode::OK && url.starts_with("/uploads/") && url.ends_with(&format!(".{ext}")), "{name}: {status} {}", String::from_utf8_lossy(&body));
        let (status, headers, back) = raw(&app, Request::get(&url).body(axum::body::Body::empty()).unwrap()).await;
        assert_eq!((status, back.as_slice()), (StatusCode::OK, bytes), "{name} comes back byte for byte");
        assert_eq!(headers[header::CONTENT_TYPE], kind, "{name}");
        assert_eq!(headers.get(header::CONTENT_DISPOSITION).is_some_and(|v| v == "attachment"), download, "{name}: what is no picture, sound or video is only ever a download");
        assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    }
    // A picture is still kept as pictures are, and an empty file is still nothing.
    let png = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13, b'I', b'H', b'D', b'R', 0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0, 0x1F, 0x15, 0xC4, 0x89, 0, 0, 0, 13, b'I', b'D', b'A', b'T', 0x78, 0x9C, 0x62, 0, 1, 0, 0, 5, 0, 1, 0x0D, 0x0A, 0x2D, 0xB4, 0, 0, 0, 0, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82];
    let (status, _, body) = raw(&app, multipart("dot.png", &png)).await;
    assert!(status == StatusCode::OK && String::from_utf8_lossy(&body).contains(".png"), "{}", String::from_utf8_lossy(&body));
    assert_eq!(raw(&app, multipart("empty.txt", b"")).await.0, StatusCode::INTERNAL_SERVER_ERROR);
}

// ---- a socket route ----

type Socket = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Connects as a browser would, with the cookie the system's own sign-in set (when there is one).
async fn connect(port: u16, cookie: Option<&str>, origin: Option<&str>) -> Result<Socket, String> {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let mut req = format!("ws://127.0.0.1:{port}/ws").into_client_request().unwrap();
    if let Some(c) = cookie {
        req.headers_mut().insert(header::COOKIE, c.parse().unwrap());
    }
    if let Some(o) = origin {
        req.headers_mut().insert(header::ORIGIN, o.parse().unwrap());
    }
    tokio_tungstenite::connect_async(req).await.map(|(ws, _)| ws).map_err(|e| e.to_string())
}

/// The next message a socket is sent, as text; `None` when none comes in a moment.
async fn heard(ws: &mut Socket) -> Option<String> {
    use futures_util::StreamExt;
    let got = tokio::time::timeout(std::time::Duration::from_millis(700), ws.next()).await.ok()??.ok()?;
    got.into_text().ok().map(|t| t.to_string())
}

async fn say(ws: &mut Socket, text: &str) {
    use futures_util::SinkExt;
    ws.send(tokio_tungstenite::tungstenite::Message::Text(text.into())).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_socket_route_runs_its_function_for_each_message_and_carries_signals_to_everyone_connected() {
    let app = app();
    ok(&app, &builder(), "set_member_login", json!({ "enabled": true, "note": "t" }));
    for who in ["ann", "bob"] {
        ok(&app, &builder(), "create_member", json!({ "email": who, "password": "secret1", "name": who, "note": "t" }));
    }
    write(&app, "_server/_fn/login.js", r#"export default (req) => ({ token: members.login(req.body.email, "secret1").token })"#);
    write(&app, "_server/_fn/chat.js", r#"
export default function (req) {
  const me = req.cookies.sid ? members.session(req.cookies.sid) : null;
  if (req.method !== "MESSAGE") return reply(405, { error: "a socket's function" });
  if (typeof req.body === "string") return "you said " + req.body;
  if (req.body.type === "ping") return { type: "pong", you: me ? me.name : null };
  if (req.body.type === "fail") throw new Error("no");
  signal("chat", { from: me ? me.name : "guest", text: req.body.text });
  return null;
}
"#);
    write(&app, "_server/_fn/tell.js", r#"export default (req) => { signal("chat", req.body.data, { to: req.body.to }); return {}; }"#);
    write(&app, "_server/routes.json", r#"[{"method": "POST", "path": "/login", "fn": "login"}, {"method": "POST", "path": "/tell", "fn": "tell"}, {"path": "/ws", "socket": "chat", "fn": "chat"}]"#);
    write(&app, "_server/interface.md", "POST /login\nPOST /tell\n/ws：聊天的 socket\n");
    assert_eq!(ok(&app, &builder(), "check_system", json!({}))["ok"], true);
    publish_all(&app);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(cms_harness::serve::serve(listener, cms_harness::api::router(app.clone()), None, std::future::pending()));
    let token = post_json(&app, "/login", None, json!({ "email": "ann" })).await.1["token"].as_str().unwrap().to_string();

    let mut ann = connect(port, Some(&format!("sid={token}")), None).await.unwrap();
    let mut guest = connect(port, None, None).await.unwrap();
    // What the function returns goes back to the one who sent the message: as the member the connection is.
    say(&mut ann, r#"{"type": "ping"}"#).await;
    assert_eq!(heard(&mut ann).await.map(|t| serde_json::from_str::<Value>(&t).unwrap()), Some(json!({ "type": "pong", "you": "ann" })));
    assert_eq!(heard(&mut guest).await, None, "an answer is the asker's alone");
    say(&mut guest, "hello").await;
    assert_eq!(heard(&mut guest).await.as_deref(), Some("you said hello"), "text that is no JSON is text");
    // What it signals goes to everyone connected.
    say(&mut ann, r#"{"text": "大家好"}"#).await;
    for ws in [&mut ann, &mut guest] {
        assert_eq!(heard(ws).await.map(|t| serde_json::from_str::<Value>(&t).unwrap()), Some(json!({ "from": "ann", "text": "大家好" })));
    }
    // A run that fails sends nothing and ends nothing.
    say(&mut guest, r#"{"type": "fail"}"#).await;
    assert!(heard(&mut guest).await.is_some_and(|t| t.contains("error")), "the sender is told it failed");
    say(&mut guest, r#"{"type": "ping"}"#).await;
    assert!(heard(&mut guest).await.is_some_and(|t| t.contains("pong")), "the socket is still open");
    // A signal from any other function of the system comes through too, for everyone or for some.
    post_json(&app, "/tell", None, json!({ "data": "系统通知" })).await;
    assert_eq!((heard(&mut ann).await.as_deref(), heard(&mut guest).await.as_deref()), (Some("系统通知"), Some("系统通知")));
    post_json(&app, "/tell", None, json!({ "data": "只给 ann", "to": 1 })).await;
    assert_eq!((heard(&mut ann).await.as_deref(), heard(&mut guest).await), (Some("只给 ann"), None));

    // Asked for as a page it says what it is; a page of another site may not open it.
    let plain = raw(&app, Request::get("/ws").body(axum::body::Body::empty()).unwrap()).await;
    assert_eq!(plain.0, StatusCode::UPGRADE_REQUIRED);
    assert!(connect(port, None, Some("https://evil.example")).await.is_err(), "another site's page is refused");
    // One that sends without end is cut off.
    for _ in 0..40 {
        use futures_util::SinkExt;
        if guest.send(tokio_tungstenite::tungstenite::Message::Text(r#"{"type": "ping"}"#.into())).await.is_err() {
            break;
        }
    }
    let mut closed = false;
    for _ in 0..60 {
        use futures_util::StreamExt;
        match tokio::time::timeout(std::time::Duration::from_secs(2), guest.next()).await {
            Ok(Some(Ok(m))) if !m.is_close() => continue,
            _ => {
                closed = true;
                break;
            }
        }
    }
    assert!(closed, "forty messages in a moment end the connection");
}
