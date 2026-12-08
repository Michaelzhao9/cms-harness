//! Socket.IO routes (`appdata::Route::socketio`): a front end written for a Socket.IO server (socket.io-client 3.x
//! and 4.x, which speak Engine.IO 4 and Socket.IO 5) talks to its system's back end with nothing of it changed.
//!
//! Each client has one session, whatever carries it: long polling (a GET waits for what is queued for it, a POST
//! brings its packets), a WebSocket from the start, or polling first and then the upgrade to a WebSocket. A task of
//! the session's own (`Conn::run`) takes the client's packets in order, runs the route's function for each event as
//! a call of whoever is connected, answers acks, pings, and carries to the client what the system's kept runs
//! signal: to the route's name, to a room it is in (`func::socket_in`), or to it alone (`socket.emit`).
//!
//! Only the namespace `/` is there. Binary packets (Socket.IO's types 5 and 6, Engine.IO's binary frames) are not
//! taken: a client that sends one is told so (`44`) and its connection ends.

use super::func::{listener, seen, MAX_MESSAGE, MESSAGES_A_SECOND};
use crate::calls::{self, Said, Who};
use crate::func::{self, Call, Signal};
use axum::body::Body;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::FromRequestParts;
use axum::http::{header, request::Parts, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;
use tokio::sync::{broadcast, mpsc};
use tokio::time::Instant;

/// How long a client waits between the server's pings, and how long it has to answer one: what the open packet
/// tells it. One that does not answer in time is ended, and so is a polling session nobody polls any more: it
/// never gets the ping to answer.
fn pings() -> (Duration, Duration) {
    // Quick ones for the tests of it.
    let quick = std::env::var("HC_TEST_SOCKETIO_PING").ok().filter(|_| cfg!(debug_assertions));
    match quick.as_deref().and_then(|v| v.split_once(',')).and_then(|(a, b)| Some((a.trim().parse().ok()?, b.trim().parse().ok()?))) {
        Some((every, wait)) => (Duration::from_millis(every), Duration::from_millis(wait)),
        None => (Duration::from_secs(25), Duration::from_secs(20)),
    }
}

/// How long a client has to connect to `/` once its session is open, as a Socket.IO server's `connectTimeout`.
const CONNECT_TIME: Duration = Duration::from_secs(45);
/// How long an upgrade to a WebSocket may take, from the probe to its `5`.
const UPGRADE_TIME: Duration = Duration::from_secs(10);
/// Packets waiting for a client that does not take them: one more ends its session.
const QUEUE: usize = 256;

/// What a session's task is brought by whatever carries it.
enum In {
    Packet(String),
    /// A binary frame, or a polling packet in base64 (`b…`).
    Binary,
    /// The probe of an upgrade was answered: the poll waiting, if one does, is answered too (`6`), so the client
    /// can move.
    Probe,
    /// Its WebSocket closed.
    Gone,
}

/// One client's Engine.IO session.
struct Session {
    /// Whose connections it is among: its system's (`func::signals_of`), live or a preview's.
    of: (std::path::PathBuf, bool),
    /// Its system's name (`system_of`).
    system: String,
    to: mpsc::Sender<In>,
    /// What is queued for the client: a poll takes it, or the WebSocket once the session is carried by one. Closed
    /// when the session ends.
    out: tokio::sync::Mutex<mpsc::Receiver<String>>,
    /// Carried by a WebSocket: polling is refused, and so is another upgrade.
    websocket: AtomicBool,
}

static SESSIONS: LazyLock<Mutex<HashMap<String, Arc<Session>>>> = LazyLock::new(Default::default);

fn sessions() -> std::sync::MutexGuard<'static, HashMap<String, Arc<Session>>> {
    SESSIONS.lock().unwrap_or_else(|e| e.into_inner())
}

/// The system whose session `sid` is: what its upgrade to a WebSocket is for, which a browser sends with no Referer
/// to tell which 端's page asked (`address::system_for`).
pub(crate) fn system_of(sid: &str) -> Option<String> {
    sessions().get(sid).map(|s| s.system.clone())
}

/// What an id of Engine.IO's or Socket.IO's looks like: twenty letters and digits.
fn new_id() -> String {
    use rand::Rng;
    rand::thread_rng().sample_iter(&rand::distributions::Alphanumeric).take(20).map(char::from).collect()
}

/// Engine.IO's own refusals, as its server words them.
fn refused(code: u8) -> Response {
    let (status, message) = match code {
        0 => (StatusCode::BAD_REQUEST, "Transport unknown"),
        1 => (StatusCode::BAD_REQUEST, "Session ID unknown"),
        2 => (StatusCode::BAD_REQUEST, "Bad handshake method"),
        3 => (StatusCode::BAD_REQUEST, "Bad request"),
        4 => (StatusCode::FORBIDDEN, "Forbidden"),
        _ => (StatusCode::BAD_REQUEST, "Unsupported protocol version"),
    };
    (status, [(header::CONTENT_TYPE, "application/json")], format!(r#"{{"code":{code},"message":"{message}"}}"#)).into_response()
}

fn text(body: String) -> Response {
    ([(header::CONTENT_TYPE, "text/plain; charset=UTF-8"), (header::CACHE_CONTROL, "no-store")], body).into_response()
}

/// Whose a new session is, and how its events run.
struct Ctx {
    sys: Arc<crate::System>,
    /// The route's name: a signal called so reaches all its connections.
    name: String,
    /// Each event is a call like this one; none when the route names no function.
    call: Option<Call>,
    /// Whose live call each event is; none in a preview's frame, where each is a trial (`calls::run_frame`).
    who: Option<Who>,
    /// The member the connection is for, for what is signalled to some members only (`signal(…, { to })`).
    me: Option<i64>,
    client: String,
}

/// A request at a socketio route of the live site.
pub(super) async fn live(app: crate::Shared, req: axum::extract::Request, name: String, func: Option<String>) -> Response {
    let (mut parts, body) = req.into_parts();
    // A page of another site may not open it in a visitor's name: a browser says where the page is from.
    let here = parts.extensions.get::<super::Address>().map_or(app.origin.clone(), |a| a.here.clone());
    if parts.headers.get(header::ORIGIN).is_some_and(|o| o.as_bytes() != here.as_bytes()) {
        return refused(4);
    }
    let sys = super::Sys::of(&app, &parts.extensions);
    let peer = parts.extensions.get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|c| c.0);
    let client = super::client_key(&parts.headers, peer, super::trust_proxy());
    // Asked once, as the session opens, as a Socket.IO server reads its handshake.
    let new = |parts: &Parts| {
        let (headers, cookies) = seen(&parts.headers);
        let query = axum::extract::Query::<Vec<(String, String)>>::try_from_uri(&parts.uri).map(|q| q.0).unwrap_or_default();
        let who = Who::Page { token: super::members::session_token(&parts.headers), page: super::members::sent_from(&parts.headers) };
        let me = listener(&sys, &parts.headers, parts.uri.query());
        let call = func.map(|path| Call { method: "MESSAGE".into(), path, query, headers, cookies, ip: client.clone(), ..Default::default() });
        Ctx { sys: sys.clone(), name, call, who: Some(who), me, client: client.clone() }
    };
    answer(&mut parts, body, &sys, false, new).await
}

/// A request at a drafted socketio route from the frame of an admin's preview, which its token let in: each event
/// runs the drafted function as a trial that keeps nothing, for the member the preview stands in as, and what the
/// preview's trial runs signal reaches its connections (`func::listen_preview`), counted apart from the live ones.
pub(super) async fn preview(sys: Arc<crate::System>, parts: &mut Parts, body: Body, client: String, name: String, func: Option<String>, member: Option<Value>) -> Response {
    let new = |parts: &Parts| {
        let (headers, cookies) = seen(&parts.headers);
        let query = axum::extract::Query::<Vec<(String, String)>>::try_from_uri(&parts.uri).map(|q| q.0).unwrap_or_default();
        let me = member.as_ref().and_then(|m| m["id"].as_i64());
        let call = func.map(|path| Call { method: "MESSAGE".into(), path, query, headers, cookies, ip: client.clone(), member, frame: true, ..Default::default() });
        Ctx { sys: sys.clone(), name, call, who: None, me, client: client.clone() }
    };
    let mut resp = answer(parts, body, &sys, true, new).await;
    // The frame is sandboxed (an opaque origin): its polling is a cross-origin request.
    resp.headers_mut().insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
    resp
}

/// One request of Engine.IO's: a handshake, a poll, packets posted, or a WebSocket (from the start, or an upgrade).
async fn answer(parts: &mut Parts, body: Body, sys: &Arc<crate::System>, preview: bool, new: impl FnOnce(&Parts) -> Ctx) -> Response {
    let asked = |key: &str| super::address::param(parts.uri.query(), key);
    // socket.io-client 2.x (Engine.IO 3) is refused as Socket.IO's own server refuses it.
    if asked("EIO").as_deref() != Some("4") {
        return refused(5);
    }
    let websocket = match asked("transport").as_deref() {
        Some("polling") => false,
        Some("websocket") => true,
        _ => return refused(0),
    };
    let of = (func::signals_of(sys, preview), preview);
    let Some(sid) = asked("sid") else {
        if parts.method != Method::GET {
            return refused(2);
        }
        return open(parts, of, websocket, new(parts)).await;
    };
    let Some(session) = sessions().get(&sid).filter(|s| s.of == of).cloned() else { return refused(1) };
    match (websocket, &parts.method) {
        (true, _) => upgrade(parts, session).await,
        (false, &Method::GET) => poll(session).await,
        (false, &Method::POST) => post(session, body).await,
        _ => refused(3),
    }
}

/// A new session: its open packet, as the answer to the poll that asked, or as the WebSocket's first frame.
async fn open(parts: &mut Parts, of: (std::path::PathBuf, bool), websocket: bool, ctx: Ctx) -> Response {
    let upgrade = match websocket {
        true => match WebSocketUpgrade::from_request_parts(parts, &()).await {
            Ok(u) => Some(u),
            Err(_) => return refused(3),
        },
        false => None,
    };
    let Some(slot) = crate::api::Slot::take(ctx.client.clone()) else {
        let mut resp = super::func::refuse(StatusCode::TOO_MANY_REQUESTS, "现在开着的实时连接太多了，过一会儿再连。");
        resp.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from_static("30"));
        return resp;
    };
    let sid = new_id();
    let ((to, from), (queue, out)) = (mpsc::channel(64), mpsc::channel(QUEUE));
    let preview = of.1;
    let session = Arc::new(Session { of, system: ctx.sys.name.clone(), to, out: tokio::sync::Mutex::new(out), websocket: AtomicBool::new(websocket) });
    sessions().insert(sid.clone(), session.clone());
    let (every, wait) = pings();
    let upgrades = if websocket { "[]" } else { r#"["websocket"]"# };
    let hello = format!(r#"0{{"sid":"{sid}","upgrades":{upgrades},"pingInterval":{},"pingTimeout":{},"maxPayload":{MAX_MESSAGE}}}"#, every.as_millis(), wait.as_millis());
    let heard = if preview { func::listen_preview(&ctx.sys) } else { func::listen(&ctx.sys) };
    let conn = Conn { ctx, preview, sid, id: String::new(), connected: false, out: queue, heard };
    tokio::spawn(conn.run(from, slot));
    match upgrade {
        Some(u) => u.max_message_size(MAX_MESSAGE).max_frame_size(MAX_MESSAGE).on_upgrade(move |mut ws| async move {
            match ws.send(Message::Text(hello.into())).await {
                Ok(()) => carry(ws, session).await,
                Err(_) => drop(session.to.send(In::Gone).await),
            }
        }),
        None => text(hello),
    }
}

/// A poll: everything queued for the client, one batch, waiting until there is something. Answered `1` once the
/// session is over.
async fn poll(session: Arc<Session>) -> Response {
    if session.websocket.load(Ordering::SeqCst) {
        return refused(3);
    }
    // One poll at a time, as Engine.IO's server allows.
    let Ok(mut out) = session.out.try_lock() else { return refused(3) };
    let Some(first) = out.recv().await else { return text("1".into()) };
    let mut batch = vec![first];
    while let Ok(more) = out.try_recv() {
        batch.push(more);
    }
    text(batch.join("\x1e"))
}

/// Packets the client posts, one or several (joined by `\x1e`), handed to the session in their order.
async fn post(session: Arc<Session>, body: Body) -> Response {
    if session.websocket.load(Ordering::SeqCst) {
        return refused(3);
    }
    let Ok(bytes) = axum::body::to_bytes(body, MAX_MESSAGE).await else { return StatusCode::PAYLOAD_TOO_LARGE.into_response() };
    let Ok(sent) = std::str::from_utf8(&bytes) else { return refused(3) };
    for packet in sent.split('\x1e') {
        let packet = if packet.starts_with('b') { In::Binary } else { In::Packet(packet.to_string()) };
        if session.to.send(packet).await.is_err() {
            return refused(1);
        }
    }
    ([(header::CONTENT_TYPE, "text/html"), (header::CACHE_CONTROL, "no-store")], "ok").into_response()
}

/// A WebSocket for a session that polls: the probe (`2probe`, answered `3probe`), then the client's `5`, and the
/// session is carried by it from then on. A probe that does not finish leaves the session to its polling.
async fn upgrade(parts: &mut Parts, session: Arc<Session>) -> Response {
    if session.websocket.load(Ordering::SeqCst) {
        return refused(3);
    }
    let Ok(upgrade) = WebSocketUpgrade::from_request_parts(parts, &()).await else { return refused(3) };
    upgrade.max_message_size(MAX_MESSAGE).max_frame_size(MAX_MESSAGE).on_upgrade(move |mut ws| async move {
        let said = |m: Option<Result<Message, axum::Error>>, what: &str| matches!(m, Some(Ok(Message::Text(t))) if t.as_str() == what);
        let moved = tokio::time::timeout(UPGRADE_TIME, async {
            said(ws.recv().await, "2probe") && ws.send(Message::Text("3probe".into())).await.is_ok() && session.to.send(In::Probe).await.is_ok() && said(ws.recv().await, "5")
        });
        if moved.await.unwrap_or(false) && !session.websocket.swap(true, Ordering::SeqCst) {
            carry(ws, session).await;
        }
    })
}

/// A session carried by a WebSocket: each frame the client sends is one packet for it, and what is queued for the
/// client goes out, until either side ends.
async fn carry(mut ws: WebSocket, session: Arc<Session>) {
    let mut out = session.out.lock().await;
    loop {
        tokio::select! {
            got = ws.recv() => {
                let packet = match got {
                    Some(Ok(Message::Text(t))) => In::Packet(t.to_string()),
                    Some(Ok(Message::Binary(_))) => In::Binary,
                    // Pings of the WebSocket's own are answered by the socket itself.
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                    Some(Ok(Message::Close(_)) | Err(_)) | None => In::Gone,
                };
                let gone = matches!(packet, In::Gone);
                if session.to.send(packet).await.is_err() || gone {
                    break;
                }
            }
            queued = out.recv() => match queued {
                Some(p) => {
                    if ws.send(Message::Text(p.into())).await.is_err() {
                        let _ = session.to.send(In::Gone).await;
                        break;
                    }
                }
                // The session is over.
                None => break,
            },
        }
    }
    let _ = ws.send(Message::Close(None)).await;
}

/// One Socket.IO packet (what follows Engine.IO's `4`): `<type>[<namespace>,][<ack id>][<JSON>]`.
struct Packet<'a> {
    kind: u8,
    nsp: &'a str,
    ack: Option<u64>,
    data: Option<Value>,
}

/// Events a client may not send: Socket.IO's own.
const RESERVED: [&str; 6] = ["connect", "connect_error", "disconnect", "disconnecting", "newListener", "removeListener"];

impl<'a> Packet<'a> {
    /// The packet, when it is one Socket.IO's server would take; binary ones are read no further.
    fn read(text: &'a str) -> Option<Packet<'a>> {
        let kind = text.as_bytes().first().copied().filter(|k| (b'0'..=b'6').contains(k))?;
        let mut rest = &text[1..];
        if kind >= b'5' {
            return Some(Packet { kind, nsp: "/", ack: None, data: None });
        }
        let mut nsp = "/";
        if rest.starts_with('/') {
            let end = rest.find(',').unwrap_or(rest.len());
            nsp = &rest[..end];
            rest = rest.get(end + 1..).unwrap_or_default();
        }
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        let ack = match digits {
            0 => None,
            _ => Some(rest[..digits].parse().ok()?),
        };
        rest = &rest[digits..];
        let data: Option<Value> = match rest.is_empty() {
            true => None,
            false => Some(serde_json::from_str(rest).ok()?),
        };
        let fits = match (kind, &data) {
            (b'0', None | Some(Value::Object(_))) | (b'1', None) | (b'3', Some(Value::Array(_))) | (b'4', _) => true,
            (b'2', Some(Value::Array(a))) => a.first().and_then(Value::as_str).is_some_and(|e| !RESERVED.contains(&e)),
            _ => false,
        };
        fits.then_some(Packet { kind, nsp, ack, data })
    }
}

/// What a run answered, as an event's ack or a refusal carries it: a `reply(…)` with headers as its body.
fn plain(body: Value) -> Value {
    match func::http_reply(&body) {
        None => body,
        Some(Err(_)) => json!({ "error": func::FAILED }),
        Some(Ok(http)) => match String::from_utf8(http.body) {
            Ok(t) => serde_json::from_str(&t).unwrap_or(Value::String(t)),
            Err(_) => Value::Null,
        },
    }
}

/// A session's task: everything it does, in order.
struct Conn {
    ctx: Ctx,
    preview: bool,
    sid: String,
    /// The socket's id once it is connected to `/`: what `req.socket.id` is, and rooms know it by.
    id: String,
    connected: bool,
    out: mpsc::Sender<String>,
    heard: broadcast::Receiver<Signal>,
}

impl Conn {
    async fn run(mut self, mut from: mpsc::Receiver<In>, slot: crate::api::Slot) {
        let (every, wait) = pings();
        let began = Instant::now();
        let ends = began + crate::api::STREAM_LIFE;
        let (mut ping_at, mut pong_by) = (began + every, None::<Instant>);
        let (mut second, mut count) = (Instant::now(), 0u32);
        let why = loop {
            tokio::select! {
                got = from.recv() => {
                    let packet = match got {
                        Some(In::Packet(p)) => p,
                        Some(In::Probe) => match self.send("6".into()) {
                            true => continue,
                            false => break "forced server close",
                        },
                        Some(In::Binary) => {
                            self.binary();
                            break "parse error";
                        }
                        Some(In::Gone) | None => break "transport close",
                    };
                    if second.elapsed() >= Duration::from_secs(1) {
                        (second, count) = (Instant::now(), 0);
                    }
                    count += 1;
                    if count > MESSAGES_A_SECOND {
                        break "forced server close";
                    }
                    match packet.as_str() {
                        "3" => (ping_at, pong_by) = (Instant::now() + every, None),
                        "1" => break "transport close",
                        // A client's ping, a noop, an upgrade's leftovers: nothing to do.
                        "2" | "6" | "5" | "2probe" => {}
                        _ => match packet.strip_prefix('4') {
                            Some(p) => {
                                if let Err(why) = self.packet(p).await {
                                    break why;
                                }
                            }
                            None => break "parse error",
                        },
                    }
                }
                signalled = self.heard.recv() => match signalled {
                    Ok(s) => {
                        if !self.deliver(&s) {
                            break "forced server close";
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => break "server shutting down",
                },
                _ = tokio::time::sleep_until(ping_at), if pong_by.is_none() => {
                    if !self.send("2".into()) {
                        break "forced server close";
                    }
                    pong_by = Some(Instant::now() + wait);
                }
                _ = tokio::time::sleep_until(pong_by.unwrap_or(ends)), if pong_by.is_some() => break "ping timeout",
                _ = tokio::time::sleep_until(began + CONNECT_TIME), if !self.connected => break "forced server close",
                _ = tokio::time::sleep_until(ends) => break "server shutting down",
            }
        };
        sessions().remove(&self.sid);
        // Gone from its rooms before its function hears of it, as a Socket.IO server's `disconnect`.
        if self.connected {
            let rooms = func::socket_close(&self.ctx.sys, self.preview, &self.id);
            self.run_fn("disconnect", vec![json!(why)], rooms).await;
        }
        // Its queue closes with it: a poll waiting is answered `1`, a WebSocket is closed.
        drop(self);
        drop(slot);
    }

    /// Queues a packet for the client: false when it is not taking them, which ends its session.
    fn send(&self, packet: String) -> bool {
        self.out.try_send(packet).is_ok()
    }

    /// A binary packet: not taken, and the client is told so.
    fn binary(&self) {
        let _ = self.send(r#"44{"message":"binary packets are not supported here"}"#.into());
    }

    async fn packet(&mut self, text: &str) -> Result<(), &'static str> {
        let Some(p) = Packet::read(text) else { return Err("parse error") };
        match p.kind {
            b'5' | b'6' => {
                self.binary();
                Err("parse error")
            }
            b'0' if p.nsp != "/" => self.sent(format!(r#"44{},{{"message":"Invalid namespace"}}"#, p.nsp)),
            b'0' if !self.connected => self.connect(p.data).await,
            b'1' if p.nsp == "/" => Err("client namespace disconnect"),
            b'2' if self.connected && p.nsp == "/" => {
                let Some(Value::Array(mut args)) = p.data else { return Err("parse error") };
                let event = args.remove(0);
                self.event(event.as_str().unwrap_or_default(), args, p.ack).await
            }
            // Connected already, another namespace's, the client's own ack: nothing to do.
            _ => Ok(()),
        }
    }

    fn sent(&self, packet: String) -> Result<(), &'static str> {
        self.send(packet).then_some(()).ok_or("forced server close")
    }

    /// `40`: the connect run (its auth as the body) lets it in, or refuses it as a middleware's error does (`44`).
    async fn connect(&mut self, auth: Option<Value>) -> Result<(), &'static str> {
        self.id = new_id();
        func::socket_open(&self.ctx.sys, self.preview, &self.id);
        if let Some((status, body)) = self.run_fn("connect", auth.into_iter().collect(), vec![]).await.filter(|(status, _)| *status >= 400) {
            func::socket_close(&self.ctx.sys, self.preview, &self.id);
            let body = plain(body);
            let said = body["error"].as_str().or(body["message"].as_str()).or(body.as_str()).map_or_else(|| format!("refused ({status})"), String::from);
            return self.sent(format!("44{}", json!({ "message": said })));
        }
        self.connected = true;
        self.sent(format!(r#"40{{"sid":"{}"}}"#, self.id))?;
        self.drain()
    }

    /// An event: its run, what that signalled for this connection, then its ack when the client asked for one.
    async fn event(&mut self, event: &str, args: Vec<Value>, ack: Option<u64>) -> Result<(), &'static str> {
        let rooms = func::socket_rooms(&self.ctx.sys, self.preview, &self.id);
        let said = self.run_fn(event, args, rooms).await;
        self.drain()?;
        match (ack, said) {
            (Some(ack), Some((_, body))) => self.sent(format!("43{ack}{}", json!([plain(body)]))),
            _ => Ok(()),
        }
    }

    /// The route's function for an event, as a call of whoever is connected: its answer, or none without one.
    async fn run_fn(&self, event: &str, args: Vec<Value>, rooms: Vec<String>) -> Option<Said> {
        let call = self.ctx.call.as_ref()?;
        let raw = Value::Array(args.clone()).to_string();
        let on = json!({ "event": event, "args": args, "socket": { "id": self.id, "rooms": rooms } });
        let call = Call { body: on["args"][0].clone(), bytes: raw.as_bytes().into(), raw, socket: Some(on), ..call.clone() };
        let sys = self.ctx.sys.clone();
        Some(match &self.ctx.who {
            Some(who) => calls::run_live(sys, call, who.clone()).await,
            None => calls::run_frame(sys, call).await,
        })
    }

    /// What the runs signalled so far, sent before anything that comes after them (an ack, the connect).
    fn drain(&mut self) -> Result<(), &'static str> {
        loop {
            match self.heard.try_recv() {
                Ok(s) => {
                    if !self.deliver(&s) {
                        return Err("forced server close");
                    }
                }
                Err(broadcast::error::TryRecvError::Lagged(_)) => {}
                Err(_) => return Ok(()),
            }
        }
    }

    /// A signal of a kept run, as this connection hears it: `42[event, data]` when it is for the route or a room
    /// the connection is in (and for its member, when it names some); what a run emitted for this connection alone.
    fn deliver(&mut self, s: &Signal) -> bool {
        if !self.connected {
            return true;
        }
        let packet = if s.name == func::IO {
            if s.data["op"] != "emit" || s.data["socket"] != self.id.as_str() {
                return true;
            }
            let mut args = vec![s.data["event"].clone()];
            args.extend(s.data["args"].as_array().cloned().unwrap_or_default());
            format!("42{}", Value::Array(args))
        } else {
            let for_me = s.to.as_ref().is_none_or(|to| self.ctx.me.is_some_and(|me| to.contains(&me)));
            if !for_me || (s.name != self.ctx.name && !func::socket_in(&self.ctx.sys, self.preview, &self.id, &s.name)) {
                return true;
            }
            let event = json!(s.event.as_deref().unwrap_or(&s.name));
            match &s.data {
                Value::Null => format!("42{}", json!([event])),
                data => format!("42{}", json!([event, data])),
            }
        };
        self.send(packet)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packets_are_read_as_socket_io_writes_them() {
        let p = Packet::read(r#"2["join_game",{"room":"g"}]"#).unwrap();
        assert_eq!((p.kind, p.nsp, p.ack), (b'2', "/", None));
        let p = Packet::read(r#"212["ask",7]"#).unwrap();
        assert_eq!((p.ack, p.data), (Some(12), Some(json!(["ask", 7]))));
        let p = Packet::read("0/other,").unwrap();
        assert_eq!((p.kind, p.nsp, p.data), (b'0', "/other", None));
        assert_eq!(Packet::read(r#"0{"token":"x"}"#).unwrap().data, Some(json!({ "token": "x" })));
        assert_eq!(Packet::read("5-0[]").unwrap().kind, b'5', "binary is known and refused, not parsed");
        for bad in ["", "9", "2", "2{}", "2[]", "2[1]", r#"2["disconnect"]"#, "2not json", "1[]", "0[1]", "3{}"] {
            assert!(Packet::read(bad).is_none(), "{bad}");
        }
    }
}
