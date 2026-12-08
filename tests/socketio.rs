//! A front end written for a Socket.IO server (socket.io-client 3.x and 4.x: Engine.IO 4, Socket.IO 5) talks to a
//! `socketio` route with nothing of it changed: by long polling, by a WebSocket straight away, or by polling first
//! and then the upgrade. Each event runs the route's function, which joins rooms, answers acks and emits; any run
//! of the system reaches a room with `signal(room, …)`; `rooms.size` counts who is in one.
//! The frames expected here are those recorded from socket.io 4.8.1 and socket.io-client 4.8.4.
mod common;
use axum::http::{header, Request, StatusCode};
use common::*;
use futures_util::{SinkExt, StreamExt};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message};
use tower::ServiceExt;

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Where some built front ends connect: `io('/?XTransformPort=3003', { path: '/' })`.
const AT: &str = "/?XTransformPort=3003&EIO=4";

fn write(app: &cms_harness::Shared, path: &str, content: &str) {
    if path == "_server/routes.json" {
        return write_routes(app, "site", content);
    }
    ok(app, &builder(), "write_site_file", json!({ "path": path, "content": content, "note": "t" }));
}

/// A chess site's back end, as its own Socket.IO server had it: games are rooms, moves come in over HTTP and go out
/// to the game's room, presence is the room's size.
fn chess(app: &cms_harness::Shared, routes: &str) {
    write(app, "index.html", "<!doctype html><title>chess</title><p>the home page</p>");
    write(app, "_server/_fn/game.js", r#"
export default function (req) {
  const e = req.event;
  if (e === "connect") {
    if (req.body && req.body.refuse) return reply(401, { error: "no entry" });
    socket.emit("hello", req.socket.id);
    return;
  }
  if (e === "ask") return { got: req.body, args: req.args.length };
  if (e === "join_game") {
    socket.join(req.body.room);
    signal(req.body.room, { count: rooms.size(req.body.room) }, { event: "presence" });
    return rooms.size(req.body.room);
  }
  if (e === "leave_game") { socket.leave(req.body.room); return rooms.size(req.body.room); }
  if (e === "rooms") return req.socket.rooms;
  if (e === "bad_room") { socket.join("no rooms with spaces"); return "joined"; }
  if (e === "fail") throw new Error("no");
  if (e === "disconnect") {
    for (const r of req.socket.rooms) signal(r, { count: rooms.size(r), why: req.body }, { event: "presence" });
    return;
  }
  return null;
}
"#);
    write(app, "_server/_fn/move.js", r#"export default (req) => { signal(req.body.room, req.body.move, { event: "move_made" }); return {}; }"#);
    write(app, "_server/_fn/feed.js", r#"export default (req) => { signal("game", { n: 1 }, { event: "feed_changed" }); return {}; }"#);
    write(app, "_server/_fn/size.js", r#"export default (req) => ({ n: rooms.size(req.params.room) })"#);
    write(app, "_server/routes.json", routes);
}

const ROUTES: &str = r#"[{"method": "POST", "path": "/api/move", "fn": "move"}, {"method": "POST", "path": "/api/feed", "fn": "feed"},
  {"path": "/api/size/:room", "fn": "size"}, {"path": "/", "socketio": "game", "fn": "game"}]"#;

async fn serve(app: &cms_harness::Shared) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(cms_harness::serve::serve(listener, cms_harness::api::router(app.clone()), None, std::future::pending()));
    port
}

/// One request, its answer's body as text.
async fn http(app: &cms_harness::Shared, req: axum::http::request::Builder, body: &str) -> (StatusCode, axum::http::HeaderMap, String) {
    let resp = cms_harness::api::router(app.clone()).oneshot(req.body(axum::body::Body::from(body.to_string())).unwrap()).await.unwrap();
    let (status, headers) = (resp.status(), resp.headers().clone());
    (status, headers, String::from_utf8(resp.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap())
}

async fn poll(app: &cms_harness::Shared, at: &str) -> (StatusCode, String) {
    let (s, _, b) = http(app, Request::get(at), "").await;
    (s, b)
}

/// `n` packets a polling client is sent, in as many GETs as they come in: packets queued apart may be sent together
/// or apart, as Engine.IO allows.
async fn packets(app: &cms_harness::Shared, at: &str, n: usize) -> String {
    let mut got: Vec<String> = vec![];
    while got.len() < n {
        let (status, batch) = poll(app, at).await;
        assert_eq!(status, StatusCode::OK, "{batch}");
        got.extend(batch.split('\x1e').map(String::from));
    }
    got.join("\x1e")
}

async fn push(app: &cms_harness::Shared, at: &str, packets: &str) -> (StatusCode, String) {
    let (s, _, b) = http(app, Request::post(at).header(header::CONTENT_TYPE, "text/plain;charset=UTF-8"), packets).await;
    (s, b)
}

async fn open(port: u16, at: &str, origin: Option<&str>) -> Result<Ws, String> {
    let mut req = format!("ws://127.0.0.1:{port}{at}").into_client_request().unwrap();
    if let Some(o) = origin {
        req.headers_mut().insert(header::ORIGIN, o.parse().unwrap());
    }
    tokio_tungstenite::connect_async(req).await.map(|(ws, _)| ws).map_err(|e| e.to_string())
}

/// The next frame a socket is sent, as text; `None` when none comes in a moment, or the socket closed.
async fn next(ws: &mut Ws) -> Option<String> {
    match tokio::time::timeout(std::time::Duration::from_millis(800), ws.next()).await.ok()??.ok()? {
        Message::Text(t) => Some(t.to_string()),
        Message::Close(_) => None,
        other => Some(format!("{other:?}")),
    }
}

async fn say(ws: &mut Ws, text: &str) {
    ws.send(Message::Text(text.into())).await.unwrap();
}

/// A WebSocket opened straight away and connected to `/`: the engine's sid and the socket's id.
async fn connected(port: u16, at: &str) -> (Ws, String, String) {
    let mut ws = open(port, &format!("{at}&transport=websocket"), None).await.unwrap();
    let hello = next(&mut ws).await.unwrap();
    let hs: Value = serde_json::from_str(hello.strip_prefix('0').expect("the open packet first")).unwrap();
    say(&mut ws, "40").await;
    let id: Value = serde_json::from_str(next(&mut ws).await.unwrap().strip_prefix("40").unwrap()).unwrap();
    let id = id["sid"].as_str().unwrap().to_string();
    assert_eq!(next(&mut ws).await, Some(format!(r#"42["hello","{id}"]"#)), "what the connect run emits comes after the connect");
    (ws, hs["sid"].as_str().unwrap().to_string(), id)
}

/// Until `f` holds, for two seconds at most.
async fn soon<F: std::future::Future<Output = bool>>(mut f: impl FnMut() -> F) -> bool {
    for _ in 0..40 {
        if f().await {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    false
}

async fn size(app: &cms_harness::Shared, room: &str) -> Value {
    get(app, &format!("/api/size/{room}"), None).await.2["n"].clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_websocket_client_handshakes_connects_and_is_answered_its_acks() {
    let app = app();
    chess(&app, ROUTES);
    publish_all(&app);
    let port = serve(&app).await;

    let mut ws = open(port, &format!("{AT}&transport=websocket"), None).await.unwrap();
    let hello = next(&mut ws).await.unwrap();
    let hs: Value = serde_json::from_str(hello.strip_prefix('0').unwrap()).unwrap();
    assert_eq!(hs["upgrades"], json!([]), "{hello}");
    assert_eq!((hs["pingInterval"].as_u64(), hs["pingTimeout"].as_u64(), hs["maxPayload"].as_u64()), (Some(25000), Some(20000), Some(64 * 1024)), "{hello}");
    let sid = hs["sid"].as_str().unwrap().to_string();
    say(&mut ws, "40").await;
    let joined: Value = serde_json::from_str(next(&mut ws).await.unwrap().strip_prefix("40").unwrap()).unwrap();
    let id = joined["sid"].as_str().unwrap();
    assert!(id.len() >= 16 && id != sid, "the socket's own id, not the engine's");
    assert_eq!(next(&mut ws).await, Some(format!(r#"42["hello","{id}"]"#)));

    // An event asking for an ack is answered with what the function returned; one that does not is answered nothing.
    say(&mut ws, r#"420["ask",7]"#).await;
    assert_eq!(next(&mut ws).await.as_deref(), Some(r#"430[{"args":1,"got":7}]"#));
    say(&mut ws, r#"42["ask",1,2]"#).await;
    assert_eq!(next(&mut ws).await, None);
    say(&mut ws, r#"4212["ask",{"a":[1]},"two"]"#).await;
    assert_eq!(next(&mut ws).await.as_deref(), Some(r#"4312[{"args":2,"got":{"a":[1]}}]"#));
    // A run that fails is answered so, and the connection stays.
    say(&mut ws, r#"421["fail"]"#).await;
    assert!(next(&mut ws).await.is_some_and(|t| t.starts_with("431[{\"error\"")));
    say(&mut ws, r#"422["ask",2]"#).await;
    assert_eq!(next(&mut ws).await.as_deref(), Some(r#"432[{"args":1,"got":2}]"#));
    // A room no signal could name is refused in the run.
    say(&mut ws, r#"423["bad_room"]"#).await;
    assert!(next(&mut ws).await.is_some_and(|t| t.starts_with("433[{\"error\"")));
    // Only `/` is there.
    say(&mut ws, "40/other,").await;
    assert_eq!(next(&mut ws).await.as_deref(), Some(r#"44/other,{"message":"Invalid namespace"}"#));

    // A connect the function refuses is told why, as a middleware's error is.
    let mut refused = open(port, &format!("{AT}&transport=websocket"), None).await.unwrap();
    next(&mut refused).await.unwrap();
    say(&mut refused, r#"40{"refuse":true}"#).await;
    assert_eq!(next(&mut refused).await.as_deref(), Some(r#"44{"message":"no entry"}"#));

    // Binary packets are not taken: the client is told so and the connection ends.
    ws.send(Message::Binary(vec![1, 2, 3].into())).await.unwrap();
    assert!(next(&mut ws).await.is_some_and(|t| t.starts_with("44{\"message\"") && t.contains("binary")));
    assert_eq!(next(&mut ws).await, None);
    // Nor what does not parse.
    let (mut bad, _, _) = connected(port, AT).await;
    say(&mut bad, "42not json").await;
    assert_eq!(next(&mut bad).await, None, "a packet that does not parse ends it");
}

#[tokio::test(flavor = "multi_thread")]
async fn rooms_hear_signals_from_any_run_and_are_counted() {
    let app = app();
    chess(&app, ROUTES);
    publish_all(&app);
    let port = serve(&app).await;
    let (mut a, _, _) = connected(port, AT).await;
    let (mut b, _, _) = connected(port, AT).await;
    let (mut c, _, _) = connected(port, AT).await;

    // Joining counts the one who joins, in the run that joins: its own presence is sent to it before its ack.
    say(&mut a, r#"420["join_game",{"room":"g1"}]"#).await;
    assert_eq!(next(&mut a).await.as_deref(), Some(r#"42["presence",{"count":1}]"#));
    assert_eq!(next(&mut a).await.as_deref(), Some("430[1]"));
    say(&mut b, r#"420["join_game",{"room":"g1"}]"#).await;
    assert_eq!(next(&mut a).await.as_deref(), Some(r#"42["presence",{"count":2}]"#));
    assert_eq!(next(&mut b).await.as_deref(), Some(r#"42["presence",{"count":2}]"#));
    assert_eq!(next(&mut b).await.as_deref(), Some("430[2]"));
    say(&mut c, r#"42["join_game",{"room":"g2"}]"#).await;
    assert_eq!(next(&mut c).await.as_deref(), Some(r#"42["presence",{"count":1}]"#));
    assert_eq!((size(&app, "g1").await, size(&app, "g2").await, size(&app, "g3").await), (json!(2), json!(1), json!(0)));

    // A move made over HTTP goes to the game's room only, under the event's name.
    post_json(&app, "/api/move", None, json!({ "room": "g1", "move": { "from": "e2", "to": "e4" } })).await;
    for ws in [&mut a, &mut b] {
        assert_eq!(next(ws).await.as_deref(), Some(r#"42["move_made",{"from":"e2","to":"e4"}]"#));
    }
    assert_eq!(next(&mut c).await, None, "another game's room hears nothing of it");
    // A signal named after the route reaches all of its connections, as io.emit does.
    post_json(&app, "/api/feed", None, json!({})).await;
    for ws in [&mut a, &mut b, &mut c] {
        assert_eq!(next(ws).await.as_deref(), Some(r#"42["feed_changed",{"n":1}]"#));
    }
    say(&mut a, r#"425["rooms"]"#).await;
    assert_eq!(next(&mut a).await.as_deref(), Some(r#"435[["g1"]]"#));

    // Leaving: no more of the room's signals.
    say(&mut c, r#"421["leave_game",{"room":"g2"}]"#).await;
    assert_eq!(next(&mut c).await.as_deref(), Some("431[0]"));
    post_json(&app, "/api/move", None, json!({ "room": "g2", "move": 1 })).await;
    assert_eq!(next(&mut c).await, None);

    // A disconnect runs the function with the rooms it was in, after it has left them.
    say(&mut a, "41").await;
    assert_eq!(next(&mut b).await.as_deref(), Some(r#"42["presence",{"count":1,"why":"client namespace disconnect"}]"#));
    assert_eq!(size(&app, "g1").await, json!(1));
    // And a connection that just goes.
    drop(b);
    assert!(soon(|| async { size(&app, "g1").await == json!(0) }).await, "a closed socket leaves its rooms");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_polling_client_batches_both_ways_and_upgrades() {
    let app = app();
    chess(&app, ROUTES);
    publish_all(&app);
    let port = serve(&app).await;

    let (status, headers, hello) = http(&app, Request::get(format!("{AT}&transport=polling")), "").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "text/plain; charset=UTF-8");
    let hs: Value = serde_json::from_str(hello.strip_prefix('0').unwrap()).unwrap();
    assert_eq!(hs["upgrades"], json!(["websocket"]), "{hello}");
    let at = format!("{AT}&transport=polling&sid={}", hs["sid"].as_str().unwrap());
    assert_eq!(push(&app, &at, "40").await, (StatusCode::OK, "ok".to_string()));
    let got = packets(&app, &at, 2).await;
    let (connect, hello) = got.split_once('\x1e').unwrap();
    let id: Value = serde_json::from_str(connect.strip_prefix("40").unwrap()).unwrap();
    assert_eq!(hello, format!(r#"42["hello","{}"]"#, id["sid"].as_str().unwrap()));

    // Several packets in one POST, several in one GET.
    assert_eq!(push(&app, &at, "42[\"join_game\",{\"room\":\"p\"}]\x1e420[\"ask\",3]").await.1, "ok");
    assert_eq!(packets(&app, &at, 2).await, "42[\"presence\",{\"count\":1}]\x1e430[{\"args\":1,\"got\":3}]");
    post_json(&app, "/api/move", None, json!({ "room": "p", "move": "e4" })).await;
    post_json(&app, "/api/feed", None, json!({})).await;
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    // Both queued before the GET: they come in it as one batch.
    assert_eq!(poll(&app, &at).await.1, "42[\"move_made\",\"e4\"]\x1e42[\"feed_changed\",{\"n\":1}]");

    // A GET with nothing queued waits; the probe of the upgrade answers it with a noop.
    let waiting = tokio::spawn({
        let (app, at) = (app.clone(), at.clone());
        async move { poll(&app, &at).await }
    });
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert!(!waiting.is_finished(), "a long poll");
    let mut ws = open(port, &format!("{}&transport=websocket&sid={}", AT, hs["sid"].as_str().unwrap()), None).await.unwrap();
    say(&mut ws, "2probe").await;
    assert_eq!(next(&mut ws).await.as_deref(), Some("3probe"));
    assert_eq!(waiting.await.unwrap(), (StatusCode::OK, "6".to_string()));
    say(&mut ws, "5").await;
    say(&mut ws, r#"424["ask",4]"#).await;
    assert_eq!(next(&mut ws).await.as_deref(), Some(r#"434[{"args":1,"got":4}]"#), "everything goes over the WebSocket now");
    let (status, refused) = poll(&app, &at).await;
    assert_eq!((status, refused.as_str()), (StatusCode::BAD_REQUEST, r#"{"code":3,"message":"Bad request"}"#), "polling ends with the upgrade");
    post_json(&app, "/api/move", None, json!({ "room": "p", "move": "d4" })).await;
    assert_eq!(next(&mut ws).await.as_deref(), Some(r#"42["move_made","d4"]"#), "its rooms came along");
    assert_eq!(size(&app, "p").await, json!(1), "one connection, counted once");
}

#[tokio::test(flavor = "multi_thread")]
async fn only_engine_io_requests_reach_the_route() {
    let app = app();
    chess(&app, ROUTES);
    publish_all(&app);
    let port = serve(&app).await;
    // The route is at `/`, as the front end's client asked: the home page is still the home page.
    for page in ["/", "/?XTransformPort=3003"] {
        let (status, _, body) = http(&app, Request::get(page), "").await;
        assert_eq!(status, StatusCode::OK, "{page}");
        assert!(body.contains("the home page"), "{page}: {body}");
    }
    let refused = |at: &'static str, method: &'static str| {
        let app = app.clone();
        async move {
            let (s, _, b) = http(&app, Request::builder().method(method).uri(at), "").await;
            (s, serde_json::from_str::<Value>(&b).unwrap_or(json!(b)))
        }
    };
    assert_eq!(refused("/?EIO=3&transport=polling", "GET").await, (StatusCode::BAD_REQUEST, json!({ "code": 5, "message": "Unsupported protocol version" })), "socket.io 2.x");
    assert_eq!(refused("/?EIO=4&transport=polling&sid=nobody", "GET").await, (StatusCode::BAD_REQUEST, json!({ "code": 1, "message": "Session ID unknown" })));
    assert_eq!(refused("/?EIO=4&transport=pigeon", "GET").await, (StatusCode::BAD_REQUEST, json!({ "code": 0, "message": "Transport unknown" })));
    assert_eq!(refused("/?EIO=4&transport=polling", "POST").await, (StatusCode::BAD_REQUEST, json!({ "code": 2, "message": "Bad handshake method" })));
    // A page of another site may not open it.
    let (status, _, _) = http(&app, Request::get(format!("{AT}&transport=polling")).header(header::ORIGIN, "https://evil.example"), "").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(open(port, &format!("{AT}&transport=websocket"), Some("https://evil.example")).await.is_err());

    // At the client's default path, with or without its slash, and nothing beside it.
    let other = common::app();
    chess(&other, r#"[{"path": "/socket.io/", "socketio": "game", "fn": "game"}, {"path": "/api/size/:room", "fn": "size"}]"#);
    publish_all(&other);
    for at in ["/socket.io/?EIO=4&transport=polling", "/socket.io?EIO=4&transport=polling", "/socket.io/x?EIO=4&transport=polling"] {
        assert!(poll(&other, at).await.1.starts_with("0{"), "{at}");
    }
    assert_ne!(poll(&other, "/socket.iox?EIO=4&transport=polling").await.0, StatusCode::OK);
    assert!(!poll(&other, "/?EIO=4&transport=polling").await.1.starts_with("0{"));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_assistant_tries_a_socketio_function_and_checks_its_route() {
    let app = app();
    chess(&app, ROUTES);
    assert_eq!(ok(&app, &builder(), "check_system", json!({}))["ok"], true);
    let tried = ok(&app, &reader(), "run_function", json!({ "path": "/", "method": "MESSAGE", "event": "ask", "args": [5, "x"] }));
    assert_eq!(tried["body"], json!({ "got": 5, "args": 2 }), "{tried}");
    let joined = ok(&app, &reader(), "run_function", json!({ "path": "/", "method": "MESSAGE", "event": "join_game", "args": [{ "room": "r" }] }));
    assert_eq!(joined["body"], json!(1), "a trial's join is counted in its own run: {joined}");
    assert!(joined["logs"].to_string().contains("socket.join r"), "{joined}");
    // Asked another way, it says what the route is.
    let asked = ok(&app, &reader(), "run_function", json!({ "path": "/?EIO=4&transport=polling", "method": "GET" }));
    assert_eq!(asked["socketio"], "game", "{asked}");
    assert!(cms_harness::tools::call(&app, &reader(), "run_function", json!({ "path": "/", "method": "MESSAGE" })).is_err_and(|e| e.contains("event")), "an event needs its name");
    // A plain WebSocket's message is its own route's, though the Socket.IO server at `/` is at every path.
    write(&app, "_server/routes.json", r#"[{"path": "/", "socketio": "game", "fn": "game"}, {"path": "/ws", "socket": "chat", "fn": "feed"}]"#);
    let message = ok(&app, &reader(), "run_function", json!({ "path": "/ws", "method": "MESSAGE", "body": "hi" }));
    assert_eq!(message["body"], json!({}), "{message}");
    for bad in [r#"[{"path": "/", "socketio": "a b"}]"#, r#"[{"method": "POST", "path": "/", "socketio": "a"}]"#, r#"[{"path": "/:x", "socketio": "a"}]"#, r#"[{"path": "/", "socketio": "a", "socket": "b"}]"#] {
        let said = cms_harness::tools::call(&app, &builder(), "write_site_file", json!({ "path": "_server/routes.json", "content": bad, "note": "t" }));
        let checked = said.and_then(|_| cms_harness::tools::call(&app, &builder(), "check_system", json!({})).map(|v| v.to_string()));
        assert!(checked.is_err() || checked.as_ref().is_ok_and(|v| v.contains("socketio")), "{bad}: {checked:?}");
    }
}

/// The preview's own address for the builder's session: `/_hc/preview/<token>`.
async fn preview_of(app: &cms_harness::Shared) -> String {
    let s = admin_session(app, "builder").await;
    let (_, _, page) = get_with(app, "/admin", Some(&s.0)).await;
    let at = page.find("/_hc/preview/").expect("the admin frames the preview");
    page[at..at + "/_hc/preview/".len() + 32].to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn in_the_preview_a_drafted_socketio_route_runs_trials_and_hears_the_previews_signals() {
    let app = app();
    chess(&app, ROUTES);
    let base = preview_of(&app).await;
    let port = serve(&app).await;
    let at = format!("{base}{AT}");
    // Polling from the frame, which has no origin of its own.
    let (status, headers, hello) = http(&app, Request::get(format!("{at}&transport=polling")).header(header::ORIGIN, "null"), "").await;
    assert_eq!((status, headers.get(header::ACCESS_CONTROL_ALLOW_ORIGIN).map(|v| v.to_str().unwrap())), (StatusCode::OK, Some("*")), "{hello}");
    let hs: Value = serde_json::from_str(hello.strip_prefix('0').unwrap()).unwrap();
    let polled = format!("{at}&transport=polling&sid={}", hs["sid"].as_str().unwrap());
    assert_eq!(push(&app, &polled, "40\x1e42[\"join_game\",{\"room\":\"t\"}]").await.1, "ok");
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let got = poll(&app, &polled).await.1;
    assert!(got.contains("42[\"presence\",{\"count\":1}]"), "{got}");
    // And a WebSocket from the frame.
    let (mut ws, _, _) = connected(port, &at).await;
    say(&mut ws, r#"420["join_game",{"room":"t"}]"#).await;
    assert_eq!(next(&mut ws).await.as_deref(), Some(r#"42["presence",{"count":2}]"#));
    assert_eq!(next(&mut ws).await.as_deref(), Some("430[2]"));
    // A move the page makes in the preview (a trial) reaches the preview's room.
    let (status, _, _) = http(&app, Request::post(format!("{base}/api/move")).header(header::CONTENT_TYPE, "application/json"), r#"{"room": "t", "move": "e4"}"#).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(next(&mut ws).await.as_deref(), Some(r#"42["move_made","e4"]"#));
    // Nothing of it is the live site's: the route is not published, and the preview's rooms are counted apart.
    assert!(!poll(&app, &format!("{AT}&transport=polling")).await.1.starts_with("0{"));
    publish_all(&app);
    assert_eq!(size(&app, "t").await, json!(0));
    let (mut visitor, _, _) = connected(port, AT).await;
    say(&mut visitor, r#"42["join_game",{"room":"t"}]"#).await;
    assert_eq!(next(&mut visitor).await.as_deref(), Some(r#"42["presence",{"count":1}]"#));
    assert_eq!(next(&mut ws).await, None, "a visitor's join is no preview's");
}

/// Another system's 端 in its folder (`/bend/`, subdomains off) whose page's client asks at the default `/socket.io/`,
/// an address no 端 names: the page it was sent from says whose route it is, and the upgrade to a WebSocket, which
/// a browser sends with no Referer, goes to the system whose session it is.
#[tokio::test(flavor = "multi_thread")]
async fn a_socketio_client_on_another_system_s_end_in_its_folder_reaches_that_system() {
    let app = app_at("https://example.com");
    // The environment's first admin may make systems.
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    ok(&app, &builder(), "create_system", json!({ "name": "b", "title": "B", "note": "x" }));
    ok(&app, &builder(), "set_end", json!({ "system": "b", "name": "bend", "title": "B 端", "note": "x" }));
    for (path, content) in [
        ("bend/index.html", "<p>B</p>"),
        ("_server/_fn/game.js", "export default (req) => req.event === 'ask' ? { got: req.body, system: 'b' } : null;"),
        ("_server/routes.json", r#"[{"path": "/socket.io/", "socketio": "game", "fn": "game"}]"#),
        ("_server/interface.md", "- GET /socket.io/\n"),
    ] {
        ok(&app, &builder(), "write_site_file", json!({ "system": "b", "path": path, "content": content, "note": "x" }));
    }
    write(&app, "index.html", "<p>the site</p>");
    for sys in ["site", "b"] {
        ok(&app, &builder(), "publish", json!({ "system": sys, "note": "x" }));
    }
    let port = serve(&app).await;
    let from_b = |r: axum::http::request::Builder| r.header(header::HOST, "example.com").header(header::REFERER, "https://example.com/bend/");
    // Asked by nobody's page: the site's, which has no such route.
    let (status, _, said) = http(&app, Request::get("/socket.io/?EIO=4&transport=polling").header(header::HOST, "example.com"), "").await;
    assert!(!said.starts_with("0{"), "{status} {said}");
    let (status, _, hello) = http(&app, from_b(Request::get("/socket.io/?EIO=4&transport=polling")), "").await;
    assert_eq!(status, StatusCode::OK, "{hello}");
    let hs: Value = serde_json::from_str(hello.strip_prefix('0').expect("the open packet")).unwrap();
    let polled = format!("/socket.io/?EIO=4&transport=polling&sid={}", hs["sid"].as_str().unwrap());
    let (_, _, posted) = http(&app, from_b(Request::post(&polled)), "40\x1e420[\"ask\",3]").await;
    assert_eq!(posted, "ok");
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let (_, _, got) = http(&app, from_b(Request::get(&polled)), "").await;
    assert!(got.starts_with("40{\"sid\":") && got.ends_with("\x1e430[{\"got\":3,\"system\":\"b\"}]"), "{got}");
    // The upgrade: no Referer, only the session's id.
    let mut req = format!("ws://127.0.0.1:{port}/socket.io/?EIO=4&transport=websocket&sid={}", hs["sid"].as_str().unwrap()).into_client_request().unwrap();
    req.headers_mut().insert(header::HOST, "example.com".parse().unwrap());
    req.headers_mut().insert(header::ORIGIN, "https://example.com".parse().unwrap());
    let (mut ws, _) = tokio_tungstenite::connect_async(req).await.expect("the upgrade reaches B's session");
    say(&mut ws, "2probe").await;
    assert_eq!(next(&mut ws).await.as_deref(), Some("3probe"));
    say(&mut ws, "5").await;
    say(&mut ws, r#"421["ask",4]"#).await;
    // The noop meant for a poll comes first when no poll was waiting; a client takes it as nothing.
    let got = match next(&mut ws).await {
        Some(noop) if noop == "6" => next(&mut ws).await,
        other => other,
    };
    assert_eq!(got.as_deref(), Some(r#"431[{"got":4,"system":"b"}]"#));
}
