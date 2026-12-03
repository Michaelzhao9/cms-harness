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

/// A small back end as a front end would ask of it: sign in, notes by number, a file sent, a stream, a socket.
fn notes_back_end(app: &cms_harness::Shared) {
    ok(app, &builder(), "set_member_login", json!({ "enabled": true, "note": "t" }));
    ok(app, &builder(), "create_member", json!({ "email": "ann@example.com", "password": "secret12", "name": "Ann", "note": "t" }));
    write(app, "_server/migrations/001.sql", "CREATE TABLE notes (id INTEGER PRIMARY KEY, title TEXT NOT NULL, author INTEGER);");
    write(app, "_server/_fn/_who.js", r#"
export function who(req) {
  if (req.member) return req.member;
  const t = /^Token (.+)$/.exec(req.headers.authorization || "");
  return (t && members.session(t[1])) || (req.cookies.sid && members.session(req.cookies.sid)) || null;
}
"#);
    write(app, "_server/_fn/login.js", r#"
export default function (req) {
  const { token, member } = members.login(req.body.email, req.body.password);
  return reply(200, { user: { id: member.id, token } }, { headers: { "Set-Cookie": "sid=" + token + "; Path=/; HttpOnly" } });
}
"#);
    write(app, "_server/_fn/create.js", r#"
import { who } from "./_who.js";
export default function (req) {
  const me = who(req);
  if (!me) return reply(401, { error: "sign in" });
  const made = sql.run("INSERT INTO notes (title, author) VALUES (?, ?)", [req.body.title, me.id]);
  signal("notes", { id: made.last_id }, { event: "note" });
  return reply(201, { note: { id: made.last_id, title: req.body.title } }, { headers: { Location: "/api/notes/" + made.last_id } });
}
"#);
    write(app, "_server/_fn/one.js", r#"
import { who } from "./_who.js";
export default function (req) {
  const rows = sql("SELECT id, title, author FROM notes WHERE id = ?", [req.params.id]);
  if (!rows.length) return reply(404, { error: "no note " + req.params.id });
  if (req.method === "DELETE") {
    const me = who(req);
    if (!me || me.id !== rows[0].author) return reply(403, { error: "not yours" });
    sql.run("DELETE FROM notes WHERE id = ?", [req.params.id]);
    return reply(204, null);
  }
  return { note: rows[0], limit: req.query.limit || null };
}
"#);
    write(app, "_server/_fn/upload.js", r#"export default (req) => ({ got: req.files.map((f) => [f.field, f.name, f.type, f.size, files.text(f)]), caption: req.body.caption });"#);
    write(app, "_server/_fn/chat.js", r#"export default (req) => { signal("chat", { text: req.body.text }); return { echo: req.body.text }; }"#);
    write(
        app,
        "_server/routes.json",
        r#"[{"method": "POST", "path": "/api/login", "fn": "login"}, {"method": "POST", "path": "/api/notes", "fn": "create"},
           {"method": "GET", "path": "/api/notes/:id", "fn": "one"}, {"method": "DELETE", "path": "/api/notes/:id", "fn": "one"},
           {"method": "POST", "path": "/api/upload", "fn": "upload"}, {"path": "/api/events", "stream": "notes"}, {"path": "/ws", "socket": "chat", "fn": "chat"}]"#,
    );
}

#[tokio::test]
async fn a_route_is_tried_by_the_address_a_visitor_asks_with_what_it_takes_and_what_it_answers_shown_plainly() {
    let app = app();
    notes_back_end(&app);
    let b = builder();
    // By the route's address: the part of it the pattern takes is the function's parameter, the query comes with it.
    let none = ok(&app, &b, "run_function", json!({ "path": "/api/notes/7?limit=3" }));
    assert_eq!((none["status"].as_u64(), none["route"].as_str(), none["file"].as_str()), (Some(404), Some("GET /api/notes/:id"), Some("_server/_fn/one.js")), "{none}");
    assert_eq!(none["body"], json!({ "error": "no note 7" }));
    // An answer with headers of its own is shown as what it sends.
    let made = ok(&app, &b, "run_function", json!({ "path": "/api/notes", "method": "POST", "member": { "id": 9 }, "body": { "title": "一" } }));
    assert_eq!((made["status"].as_u64(), &made["headers"]["Location"], &made["body"]["note"]["title"]), (Some(201), &json!("/api/notes/1"), &json!("一")), "{made}");
    assert!(!made.to_string().contains("__hc_http"), "{made}");
    assert!(made["logs"].to_string().contains("signal"), "what it would have told the stream is in the log: {made}");
    // A file sent with a form.
    let sent = ok(&app, &b, "run_function", json!({ "path": "/api/upload", "method": "POST", "body": { "caption": "c" }, "files": [{ "field": "file", "name": "a.txt", "text": "你好" }] }));
    assert_eq!(sent["body"], json!({ "got": [["file", "a.txt", "text/plain; charset=utf-8", 6, "你好"]], "caption": "c" }), "{sent}");
    // The function's own address still works, with the parameter given by hand.
    let direct = ok(&app, &b, "run_function", json!({ "path": "/_server/_fn/one", "params": { "id": "5" } }));
    assert_eq!(direct["body"], json!({ "error": "no note 5" }), "{direct}");
    // A stream and a socket say how they are tried; a socket's message runs its function.
    let stream = ok(&app, &b, "run_function", json!({ "path": "/api/events" }));
    assert!(stream["stream"] == "notes" && stream["note"].as_str().unwrap().contains("signal(\"notes\""), "{stream}");
    let socket = ok(&app, &b, "run_function", json!({ "path": "/ws" }));
    assert!(socket["note"].as_str().unwrap().contains("MESSAGE"), "{socket}");
    let message = ok(&app, &b, "run_function", json!({ "path": "/ws", "method": "MESSAGE", "body": { "text": "hi" } }));
    assert_eq!(message["body"], json!({ "echo": "hi" }), "{message}");
    // An address nothing answers names the routes there are.
    let lost = ok(&app, &b, "run_function", json!({ "path": "/api/nothing", "method": "POST" }));
    let why = lost["error"].as_str().unwrap();
    assert!(lost["status"] == 404 && why.contains("POST /api/nothing") && why.contains("GET /api/notes/:id"), "{lost}");
    // Nothing of any of it was kept.
    assert_eq!(ok(&app, &b, "app_data", json!({}))["tables"], json!([]), "a trial made the tables");
}

#[tokio::test]
async fn several_requests_are_tried_as_one_visit_and_nothing_of_it_is_kept() {
    let app = app();
    notes_back_end(&app);
    let b = builder();
    let out = ok(
        &app,
        &b,
        "try_requests",
        json!({ "requests": [
            { "path": "/api/login", "method": "POST", "body": { "email": "ann@example.com", "password": "secret12" } },
            // The token of the first answer, in a header the back end reads itself.
            { "path": "/api/notes", "method": "POST", "headers": { "authorization": "Token ${1.body.user.token}" }, "body": { "title": "连着试" } },
            // The number the second one made, read back by the address the answer named, with the query in the address.
            { "path": "${2.headers.location}?limit=${2.body.note.id}" },
            // No header this time: the cookie the first answer set goes with it.
            { "path": "/api/notes/${2.body.note.id}", "method": "DELETE" },
            { "path": "/api/notes/${2.body.note.id}" },
            // Someone else may not.
            { "path": "/api/notes", "method": "POST", "member": { "id": 77 }, "body": { "title": "别人的" } },
            { "path": "/api/notes/${6.body.note.id}", "method": "DELETE", "cookies": { "sid": "nobody" } }
        ] }),
    );
    let a = out["answers"].as_array().unwrap();
    let statuses: Vec<u64> = a.iter().map(|x| x["status"].as_u64().unwrap()).collect();
    assert_eq!(statuses, [200, 201, 200, 204, 404, 201, 403], "{out}");
    assert_eq!(a[2]["body"], json!({ "note": { "id": 1, "title": "连着试", "author": 1 }, "limit": "1" }), "{}", a[2]);
    assert!(out.get("stopped").is_none(), "{out}");
    // All of it undone: no table, no note, and the login it made is gone with it.
    assert_eq!(ok(&app, &b, "app_data", json!({}))["tables"], json!([]));
    let token = a[0]["body"]["user"]["token"].as_str().unwrap();
    let again = ok(&app, &b, "run_function", json!({ "path": "/api/notes", "method": "POST", "headers": { "authorization": format!("Token {token}") }, "body": { "title": "x" } }));
    assert_eq!(again["status"], 401, "a token from a trial was kept: {again}");
    // Published, the same visit against what is live changes nothing live either.
    publish_all(&app);
    ok(&app, &b, "try_requests", json!({ "requests": [{ "path": "/api/notes", "method": "POST", "member": { "id": 1 }, "body": { "title": "不留" } }, { "path": "/api/notes/${1.body.note.id}" }] }));
    let kept = ok(&app, &b, "app_data", json!({ "sql": "SELECT count(*) AS n FROM notes" }));
    assert!(kept.to_string().replace(' ', "").contains("\"n\":0"), "{kept}");

    // A reference that leads nowhere says what the answer it pointed into was; the visit stops there.
    let lost = ok(&app, &b, "try_requests", json!({ "requests": [{ "path": "/api/notes/1" }, { "path": "/api/notes/${1.body.note.id}" }, { "path": "/api/notes/2" }] }));
    assert_eq!(lost["answers"].as_array().unwrap().len(), 1, "{lost}");
    let why = lost["stopped"].as_str().unwrap();
    assert!(why.contains("第 2 个请求") && why.contains("第 1 个请求的回答里没有“note”") && why.contains("no note 1"), "{why}");
    assert!(err(&app, &b, "try_requests", json!({ "requests": [] })).contains("1 到 12"));
}

#[tokio::test]
async fn an_ai_that_comes_with_a_key_is_told_how_things_are_done_here() {
    let app = app();
    let guide = ok(&app, &reader(), "get_guide", json!({}))["guide"].as_str().unwrap().to_string();
    // What the chat's own assistant is told about building a back end, a key's AI is told too.
    for said in ["_server/routes.json", "wrap_project", "run_function", "try_requests", "interface.md", "members.login", "check_end"] {
        assert!(guide.contains(said), "the guide says nothing of {said}");
    }
    // And nothing of what only a conversation in the back office has.
    for chat_only in ["ask_user", "set_tasks", "connect_chat_app", "attachment 写", "卡片交给管理员"] {
        assert!(!guide.contains(chat_only), "the guide speaks of {chat_only}");
    }
    // Every tool it names is one a key can call.
    let k = key(&app, &[cms_harness::auth::Scope::Read, cms_harness::auth::Scope::Write, cms_harness::auth::Scope::Structure, cms_harness::auth::Scope::Publish]);
    let listed = get(&app, "/api/v1/tools", Some(&k)).await.2;
    let names: Vec<&str> = listed["tools"].as_array().or(listed.as_array()).expect("the tools are listed").iter().filter_map(|t| t["name"].as_str()).collect();
    for tool in ["get_guide", "try_requests", "run_function", "wrap_project", "check_system", "check_end", "read_front_end", "app_data", "app_rows", "set_timer", "set_end", "change_records", "publish"] {
        assert!((tool == "get_guide" || guide.contains(tool)) && names.contains(&tool), "{tool}: named in the guide {} and a tool {}", guide.contains(tool), names.contains(&tool));
    }
    // MCP says where to begin.
    let (_, started) = post_json(&app, "/mcp", Some(&k), json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-06-18" } })).await;
    assert!(started["result"]["instructions"].as_str().is_some_and(|told| told.contains("get_guide")), "{started}");
}

#[tokio::test]
async fn the_tables_a_drafted_migration_makes_are_looked_at_before_anything_is_published() {
    let app = app();
    notes_back_end(&app);
    // The live data has not had the migration: said, with how to look past it.
    let live = ok(&app, &reader(), "app_data", json!({}));
    assert_eq!(live["tables"], json!([]), "{live}");
    assert_eq!(live["waiting_migrations"], json!(["001.sql"]), "{live}");
    assert!(live["looking_at"].as_str().unwrap().contains("drafted"), "{live}");
    let e = err(&app, &reader(), "app_data", json!({ "sql": "SELECT count(*) AS n FROM notes" }));
    assert!(e.contains("drafted: true") && e.contains("001.sql"), "{e}");
    // As it will be once published: the table is there, and reading it writes nothing anywhere.
    let drafted = ok(&app, &reader(), "app_data", json!({ "drafted": true }));
    assert_eq!(drafted["tables"][0]["table"], "notes", "{drafted}");
    assert_eq!(ok(&app, &reader(), "app_data", json!({ "sql": "SELECT count(*) AS n FROM notes", "drafted": true })), json!([{ "n": 0 }]));
    assert_eq!(ok(&app, &reader(), "app_data", json!({}))["tables"], json!([]), "the live data is as it was");
    // Once published there is nothing waiting, and nothing more to say.
    publish_all(&app);
    let after = ok(&app, &reader(), "app_data", json!({}));
    assert_eq!(after["tables"][0]["table"], "notes");
    assert!(after.get("waiting_migrations").is_none() && after.get("looking_at").is_none(), "{after}");
}

// ---- live updates in the admin's preview ----

/// The preview's own address for the builder's session: `/_hc/preview/<token>`.
async fn preview_of(app: &cms_harness::Shared) -> String {
    let s = admin_session(app, "builder").await;
    let (_, _, page) = get_with(app, "/admin", Some(&s.0)).await;
    let at = page.find("/_hc/preview/").expect("the admin frames the preview");
    page[at..at + "/_hc/preview/".len() + 32].to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn in_the_preview_a_drafted_stream_and_socket_carry_what_the_previews_own_requests_signal() {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let app = app();
    // Nothing of this back end is published: it is all drafts.
    notes_back_end(&app);
    let base = preview_of(&app).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(cms_harness::serve::serve(listener, cms_harness::api::router(app.clone()), None, std::future::pending()));

    // The page's EventSource, as the preview's script sends it: under the preview, from a frame with no origin.
    let stream = |at: String| {
        let app = app.clone();
        async move {
            let req = Request::get(at).header(header::ACCEPT, "text/event-stream").header(header::ORIGIN, "null").body(axum::body::Body::empty()).unwrap();
            cms_harness::api::router(app).oneshot(req).await.unwrap()
        }
    };
    let opened = stream(format!("{base}/api/events")).await;
    assert_eq!(opened.status(), StatusCode::OK);
    assert_eq!(opened.headers().get(header::ACCESS_CONTROL_ALLOW_ORIGIN).unwrap(), "*", "a sandboxed frame may read it");
    assert!(opened.headers().get(header::CONTENT_TYPE).unwrap().to_str().unwrap().starts_with("text/event-stream"));
    let mut events = opened.into_body();
    // And its WebSocket: no origin to name, the preview's token in the address lets it in.
    let socket = |at: String, origin: Option<&'static str>| async move {
        let mut req = at.into_client_request().unwrap();
        if let Some(o) = origin {
            req.headers_mut().insert(header::ORIGIN, o.parse().unwrap());
        }
        tokio_tungstenite::connect_async(req).await.map(|(ws, _)| ws).map_err(|e| e.to_string())
    };
    let mut ws = socket(format!("ws://127.0.0.1:{port}{base}/ws"), Some("null")).await.unwrap();
    let mut other = socket(format!("ws://127.0.0.1:{port}{base}/ws"), Some("null")).await.unwrap();
    // A visitor's connections, at the site's own addresses: the drafts are not there for them.
    assert!(connect(port, None, None).await.is_err(), "the socket is not published");
    assert_eq!(stream("/api/events".into()).await.status(), StatusCode::NOT_FOUND);

    // The page makes a note in the preview (a trial: nothing is kept), and its stream hears of it.
    let made = cms_harness::api::router(app.clone())
        .oneshot(Request::post(format!("{base}/api/notes")).header(header::CONTENT_TYPE, "application/json").body(axum::body::Body::from(r#"{"title": "seen live"}"#)).unwrap())
        .await
        .unwrap();
    assert_eq!(made.status(), StatusCode::CREATED);
    assert_eq!(made.headers().get(header::ACCESS_CONTROL_EXPOSE_HEADERS).unwrap(), "*", "the page reads the answer's headers (Location) as it would live");
    let event = tokio::time::timeout(std::time::Duration::from_secs(2), next_event(&mut events)).await.expect("the preview's stream hears the preview's trial").unwrap();
    assert!(event.contains("event: note") && event.contains("\"id\""), "{event}");
    assert_eq!(ok(&app, &reader(), "app_data", json!({}))["tables"], json!([]), "nothing was written for it");

    // A message on the socket runs the drafted function: its answer to the sender, its signal to every preview socket.
    say(&mut ws, r#"{"text": "hello"}"#).await;
    let mut got = [heard(&mut ws).await, heard(&mut ws).await];
    got.sort();
    assert_eq!(got, [Some(r#"{"echo":"hello"}"#.to_string()), Some(r#"{"text":"hello"}"#.to_string())], "the answer and the signal");
    assert_eq!(heard(&mut other).await, Some(r#"{"text":"hello"}"#.to_string()));

    // What the assistant tries on its own (run_function) is no page's doing: the preview hears nothing of it.
    ok(&app, &reader(), "run_function", json!({ "path": "/ws", "method": "MESSAGE", "body": { "text": "from a tool" } }));
    assert_eq!(heard(&mut other).await, None);
    // Without a preview's token there is no such address.
    assert!(socket(format!("ws://127.0.0.1:{port}/_hc/preview/{}/ws", "0".repeat(32)), Some("null")).await.is_err());

    // Published, the live site's own connections hear kept runs, and not the preview's trials.
    ok(&app, &builder(), "write_site_file", json!({ "path": "_server/interface.md", "content": "POST /api/login\nPOST /api/notes\nGET /api/notes/:id\nDELETE /api/notes/:id\nPOST /api/upload\n/api/events：笔记的事件\n/ws：聊天\n", "note": "t" }));
    publish_all(&app);
    let mut visitor = connect(port, None, None).await.unwrap();
    say(&mut ws, r#"{"text": "in the preview"}"#).await;
    assert_eq!(heard(&mut visitor).await, None, "a preview's trial reaches no visitor");
    say(&mut visitor, r#"{"text": "for real"}"#).await;
    let mut real = [heard(&mut visitor).await, heard(&mut visitor).await];
    real.sort();
    assert_eq!(real[1], Some(r#"{"text":"for real"}"#.to_string()));
    while let Some(t) = heard(&mut other).await {
        assert!(!t.contains("for real"), "a kept run's signal is not the preview's: {t}");
    }
}
