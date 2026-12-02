//! A member's own WeChat, for their surface's assistant. They connect it themselves from inside the surface (the
//! surface's page draws the QR code), and from then on what their paired account writes to the bot is what they
//! say to their assistant; a change is asked about in the chat and only that account's reply decides it.
//!
//! The protocol, the sign-in and the poll loop are the ones an admin's connection uses (`channels::weixin`,
//! `channels::signin`, `channels::link::weixin_loop`). Everything else is apart: a table of its own
//! (`member_connections`), conversations of its own (`wx:<connection>`), and no right but the member's.
//!
//! The assistant never writes first: Tencent lets a bot write only within a day of the person's last message,
//! and every message here answers one of theirs.

use super::{Entry, Who};
use crate::channels::link::{self, Incoming, Outgoing, Owner, Wire};
use crate::channels::{signin, Fault};
use crate::db::{self, OptionalExtension};
use crate::{Shared, System};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

/// A turn is given this long before the person is told it is still going.
const TURN_WAIT: Duration = Duration::from_secs(10 * 60);
const LOOK: Duration = Duration::from_millis(400);
const TYPING: Duration = Duration::from_secs(4);

/// A member's connection as its row has it.
#[derive(Clone, Debug)]
pub struct Connection {
    pub id: i64,
    pub member_id: i64,
    /// The surface whose assistant it talks to: the member's own when they connected.
    pub surface: String,
    /// The one WeChat account that is heard.
    pub peer: String,
    pub state: String,
    pub note: String,
    pub created_at: String,
    sealed: String,
}

impl Connection {
    fn secret(&self) -> Option<Value> {
        crate::services::open_own("member-connection", &self.sealed).and_then(|s| serde_json::from_str(&s).ok())
    }

    /// The conversation it talks in, as a connection of system `sys`: `wx:<id>` for `site`, `wx:~<system>:<id>`
    /// for another.
    pub fn conversation(&self, sys: &str) -> String {
        talk(sys, self.id)
    }
}

const COLUMNS: &str = "id, member_id, surface, peer, state, note, created_at, sealed";

fn row(r: &db::Row) -> db::Result<Connection> {
    Ok(Connection { id: r.get(0)?, member_id: r.get(1)?, surface: r.get(2)?, peer: r.get(3)?, state: r.get(4)?, note: r.get(5)?, created_at: r.get(6)?, sealed: r.get(7)? })
}

/// The conversation of connection `id` of system `sys`.
fn talk(sys: &str, id: i64) -> String {
    if sys == crate::systems::SITE { format!("wx:{id}") } else { format!("wx:~{sys}:{id}") }
}

fn failed(e: db::Error) -> String {
    format!("读写微信连接失败：{e}")
}

fn get(conn: &db::Connection, id: i64) -> Option<Connection> {
    conn.query_row(&format!("SELECT {COLUMNS} FROM member_connections WHERE id = ?1"), [id], row).optional().ok().flatten()
}

/// The member's connection, if they have one.
pub fn of_member(conn: &db::Connection, member: i64) -> Option<Connection> {
    conn.query_row(&format!("SELECT {COLUMNS} FROM member_connections WHERE member_id = ?1 ORDER BY id DESC LIMIT 1"), [member], row).optional().ok().flatten()
}

fn seal(secret: &Value) -> Result<String, String> {
    crate::services::seal_own("member-connection", &secret.to_string())
}

/// Whether the connection still speaks for someone: its member is there, active, still of the surface they
/// connected in, and has the password they had then. A paired chat app is a way in to an account like a signed-in
/// browser, and goes when the account does.
fn stands(conn: &db::Connection, c: &Connection) -> bool {
    let as_then = c.secret().and_then(|s| s["stamp"].as_str().map(String::from));
    crate::members::by_id(conn, c.member_id).is_some_and(|m| m.surface == c.surface) && as_then.is_some() && as_then == stamp(conn, c.member_id)
}

/// What a member's account is known by now (`signin::stamp`), kept as a digest: the connection's credentials
/// never hold the password's hash itself.
fn stamp(conn: &db::Connection, member: i64) -> Option<String> {
    use sha2::{Digest, Sha256};
    // The system does not matter here: `conn` is the member's own.
    signin::stamp(conn, &Owner::Member(String::new(), member)).map(|hash| hex::encode(Sha256::digest(hash)))
}

/// Keeps the connection a sign-in ended in, as the member's one connection: any they had before is ended.
pub(crate) fn keep(app: &crate::App, sys: &str, conn: &db::Connection, member: i64, peer: &str, mut secret: Value) -> Result<i64, String> {
    let m = crate::members::by_id(conn, member).ok_or("这个账号已经用不了了，所以没有连接。")?;
    secret["stamp"] = json!(stamp(conn, member));
    end(app, sys, conn, member);
    conn.query_row(
        "INSERT INTO member_connections (member_id, surface, peer, sealed) VALUES (?1, ?2, ?3, ?4) RETURNING id",
        db::params![member, m.surface, peer, seal(&secret)?],
        |r| r.get(0),
    )
    .map_err(failed)
}

/// Ends every connection of a member: their workers stop, their conversations are forgotten, their rows go.
fn end(app: &crate::App, sys: &str, conn: &db::Connection, member: i64) -> bool {
    let ids: Vec<i64> = conn
        .prepare("SELECT id FROM member_connections WHERE member_id = ?1")
        .and_then(|mut q| q.query_map([member], |r| r.get(0)).map(|rows| rows.flatten().collect()))
        .unwrap_or_default();
    for id in &ids {
        if let Some(task) = app.assistant.workers.lock().unwrap_or_else(|e| e.into_inner()).remove(&(sys.to_string(), *id)) {
            task.abort();
        }
        app.assistant.reset(&talk(sys, *id));
    }
    let _ = conn.execute("DELETE FROM member_connections WHERE member_id = ?1", [member]);
    !ids.is_empty()
}

/// Asks WeChat for a QR code and follows the member's sign-in.
pub async fn begin(app: &Shared, sys: &System, member: i64) -> Result<(), String> {
    signin::begin(app, Owner::Member(sys.name.clone(), member)).await
}

/// The digits the member's phone shows, for the sign-in under way; false when none is.
pub fn digits(app: &Shared, sys: &System, member: i64, digits: String) -> bool {
    signin::pin(app, &Owner::Member(sys.name.clone(), member), digits)
}

/// Disconnects the member's WeChat and puts away any sign-in of theirs; false when there was nothing.
pub fn disconnect(app: &Shared, sys: &System, member: i64) -> bool {
    let owner = Owner::Member(sys.name.clone(), member);
    let signing = signin::shown(app, &owner).is_some();
    signin::dismiss(app, &owner);
    end(app, &sys.name, &sys.conn(), member) || signing
}

/// Where the member's WeChat stands, for the surface's page. `state` is one of four: `none`, `waiting` (draw `svg`,
/// or `qr` as a QR code of the page's own), `code` (the phone shows digits: ask for them) or `connected` (`since`
/// when). `say` is one sentence for the person; `stage` says it finer (`wait`, `scanned`, `digits`, `failed`,
/// `connected`, `expired`).
pub fn state(app: &Shared, sys: &System, member: i64) -> Value {
    let owner = Owner::Member(sys.name.clone(), member);
    let signing = signin::shown(app, &owner);
    if signing.as_ref().is_some_and(|s| s["stage"] == "done") {
        signin::dismiss(app, &owner);
    } else if let Some(s) = signing {
        let stage = s["stage"].as_str().unwrap_or_default().to_string();
        let (state, say) = match stage.as_str() {
            "wait" => ("waiting", "用微信扫这个二维码。".to_string()),
            "scanned" => ("waiting", "扫好了，请在手机上点确认。".to_string()),
            "digits" => ("code", "手机上显示了几个数字，请填在这里。".to_string()),
            _ => ("none", s["note"].as_str().unwrap_or("这次没有连上，请重新开始。").to_string()),
        };
        let drawn = state == "waiting";
        return json!({ "state": state, "stage": stage, "say": say, "since": null, "svg": if drawn { s["svg"].clone() } else { Value::Null }, "qr": if drawn { s["qr"].clone() } else { Value::Null } });
    }
    match of_member(&sys.read(), member) {
        Some(c) if c.state == "on" => json!({ "state": "connected", "stage": "connected", "say": "已经连上微信。", "since": crate::query::iso(&c.created_at), "svg": null, "qr": null }),
        Some(c) => json!({ "state": "none", "stage": "expired", "say": c.note, "since": null, "svg": null, "qr": null }),
        None => json!({ "state": "none", "stage": "none", "say": "", "since": null, "svg": null, "qr": null }),
    }
}

// ---------- the worker ----------

/// Starts the worker of every member's connection that is on, in every system. Called once when the server starts.
pub fn start_all(app: &Shared) {
    for sys in app.systems() {
        let on: Vec<i64> = sys
            .conn()
            .prepare("SELECT id FROM member_connections WHERE state = 'on' ORDER BY id")
            .and_then(|mut q| q.query_map([], |r| r.get(0)).map(|rows| rows.flatten().collect()))
            .unwrap_or_default();
        on.into_iter().for_each(|id| start(app, &sys.name, id));
    }
}

/// Starts (or starts again) the worker that waits for a member's messages: connection `id` of system `sys`.
pub fn start(app: &Shared, sys: &str, id: i64) {
    let (a, wire) = (app.clone(), OfMember { sys: sys.to_string(), id });
    let task = tokio::spawn(async move {
        let Some(s) = a.system(&wire.sys) else { return };
        let Some(c) = get(&s.conn(), id) else { return };
        let Some(secret) = c.secret() else {
            let _ = s.conn().execute("UPDATE member_connections SET state = 'expired', note = ?2 WHERE id = ?1", db::params![id, crate::services::LOST]);
            return;
        };
        link::weixin_loop(a, wire, c.peer, secret).await
    });
    if let Some(old) = app.assistant.workers.lock().unwrap_or_else(|e| e.into_inner()).insert((sys.to_string(), id), task.abort_handle()) {
        old.abort();
    }
}

/// A member's connection: its system, and its number there.
#[derive(Clone)]
struct OfMember {
    sys: String,
    id: i64,
}

/// A turn a member's message started in WeChat.
pub(crate) struct Turn {
    key: String,
    conversation: u64,
    /// How many lines the conversation had before it.
    before: usize,
}

impl Wire for OfMember {
    type Turn = Turn;

    fn gone(&self, app: &Shared) -> bool {
        // Its system was deleted: nothing of it is left to speak for.
        let Some(sys) = app.system(&self.sys) else { return true };
        let found = {
            let conn = sys.read();
            get(&conn, self.id).map(|c| (stands(&conn, &c), c.member_id))
        };
        match found {
            None => true,
            Some((true, _)) => false,
            // Its member was turned off, moved, given a new password or removed: the connection ends here.
            Some((false, member)) => {
                end(app, &sys.name, &sys.conn(), member);
                true
            }
        }
    }

    fn failed(&self, app: &Shared, fault: &Fault) -> bool {
        let Some(sys) = app.system(&self.sys) else { return true };
        let conn = sys.conn();
        let mark = |state: &str, note: &str| drop(conn.execute("UPDATE member_connections SET state = ?2, note = ?3 WHERE id = ?1", db::params![self.id, state, note]));
        match fault {
            Fault::SignedOut => {
                mark("expired", "微信那边的登录失效了：请断开后重新连接一次。");
                true
            }
            Fault::Slow(_) => false,
            Fault::Other(e) => {
                mark("on", e);
                false
            }
        }
    }

    fn keep(&self, app: &Shared, secret: &Value) {
        if let Ok(sealed) = seal(secret) {
            if let Some(sys) = app.system(&self.sys) {
                let _ = sys.conn().execute("UPDATE member_connections SET sealed = ?2 WHERE id = ?1", db::params![self.id, sealed]);
            }
        }
    }

    async fn heard(&self, app: &Shared, msg: Incoming) -> Result<Turn, Vec<Outgoing>> {
        heard(app, &self.sys, self.id, msg).await
    }

    async fn ended<F: std::future::Future<Output = ()> + Send>(&self, app: &Shared, turn: Turn, typing: impl Fn() -> F + Send) -> Vec<Outgoing> {
        let (began, mut shown) = (Instant::now(), None::<Instant>);
        loop {
            if shown.is_none_or(|t| t.elapsed() >= TYPING) {
                typing().await;
                shown = Some(Instant::now());
            }
            tokio::time::sleep(LOOK).await;
            if !app.assistant.version(&turn.key).2 {
                break;
            }
            if began.elapsed() > TURN_WAIT {
                return link::say("这件事还在做，时间比较长。做完以后发一句话过来，我告诉你结果；回复「停」可以让它停下。");
            }
        }
        let c = app.assistant.get(&turn.key);
        if c.id != turn.conversation {
            return vec![];
        }
        outcome(&c, turn.before)
    }
}

/// The words that decide what is pending, typed by the paired account. They mean this only while something
/// waits; otherwise they are words for the assistant like any other. Only words that say it: "好" or "ok" answer
/// whatever was said last, and the assistant words what it says.
fn word(text: &str) -> Option<bool> {
    let t = text.trim().trim_end_matches(['。', '.', '！', '!']).to_lowercase();
    if ["同意", "yes"].contains(&t.as_str()) {
        Some(true)
    } else if ["不要", "不同意", "no"].contains(&t.as_str()) {
        Some(false)
    } else {
        None
    }
}

/// A message from the paired account (the worker lets nobody else through): a decision when one is waited for, a
/// word to the conversation itself, or what the member says to their assistant. `Err` is what is answered at
/// once; `Ok` is the turn it started.
pub(crate) async fn heard(app: &Shared, sys: &str, id: i64, mut msg: Incoming) -> Result<Turn, Vec<Outgoing>> {
    let said = |text: &str| Err(link::say(text));
    let Some(sys) = app.system(sys) else { return said("这个连接的账号已经用不了了，所以这里什么也做不了。") };
    let s = sys.clone();
    let found = tokio::task::spawn_blocking(move || {
        let conn = s.conn();
        let _ = conn.execute("UPDATE member_connections SET last_at = datetime('now') WHERE id = ?1", [id]);
        get(&conn, id).filter(|c| stands(&conn, c))
    })
    .await
    .ok()
    .flatten();
    let Some(c) = found else { return said("这个连接的账号已经用不了了，所以这里什么也做不了。") };
    // The 端 whose assistant this is: the account's own, or in a system with one list of people the 端 that has one.
    let surface = { let (s, own) = (sys.clone(), c.surface.clone()); tokio::task::spawn_blocking(move || super::assistant_surface(&s.read(), &own)).await.unwrap_or_else(|_| c.surface.clone()) };
    let who = Who { key: c.conversation(&sys.name), sys, surface, member: c.member_id, ip: String::new() };
    let text = msg.text.trim().to_string();
    match text.as_str() {
        "/new" | "新对话" | "重新开始" => {
            app.assistant.reset(&who.key);
            return said("好，开始一段新的对话。");
        }
        "/stop" | "停" | "停下" => return said(if super::stop(app, &who.key) { "好，停下了。" } else { "现在没有在做的事。" }),
        _ => {}
    }
    let was = app.assistant.get(&who.key);
    let before = was.log.len();
    let turn = |app: &Shared| Turn { conversation: app.assistant.version(&who.key).0, key: who.key.clone(), before };
    // Their word about what waits: theirs alone, and only as a message of its own (never words inside a file).
    if let (Some(p), Some(yes), true) = (&was.pending, word(&text), msg.files.is_empty()) {
        return match if yes { super::approve(app, &who, &p.id) } else { super::decline(app, &who, &p.id) } {
            Ok(()) if yes => Ok(turn(app)),
            Ok(()) => said("好，这一步不做。"),
            Err(e) => said(&e),
        };
    }
    if was.running {
        return said("上一条还在处理，等它做完再说下一件（回复「停」可以让它停下）。");
    }
    if !msg.lost.is_empty() {
        msg.text = format!("{}\n\n（一起发来但没有取到的：{}）", msg.text, msg.lost.join("；"));
    }
    // Off the worker's own thread: reading the files sent takes a while.
    let (a, w) = (app.clone(), who.clone());
    let started = tokio::task::spawn_blocking(move || super::say(&a, &w, &msg.text, msg.files)).await;
    match started.unwrap_or_else(|_| Err("发来的文件读不了，这条消息没有处理。".into())) {
        Ok(()) => Ok(turn(app)),
        Err(e) => said(&e),
    }
}

/// A call as a person reads it in a chat: the function, then its body field by field.
fn spelled(function: &str, body: &Value) -> String {
    let fields: Vec<String> = body.as_object().into_iter().flatten().map(|(k, v)| format!("{k}：{}", v.as_str().map_or_else(|| v.to_string(), String::from))).collect();
    format!("{function}\n{}", fields.join("\n"))
}

/// What a turn came to, as messages for the chat: what the assistant said, why it stopped early, and the change
/// that now waits, with the call itself and how to decide.
fn outcome(c: &super::Conversation, before: usize) -> Vec<Outgoing> {
    let mut out: Vec<Outgoing> = c.log.iter().skip(before).filter_map(|e| if let Entry::Assistant { text } = e { Some(Outgoing { text: text.clone(), buttons: vec![] }) } else { None }).collect();
    if let Some(e) = &c.error {
        out.extend(link::say(format!("这一轮停下了：{e}")));
    }
    if let Some(p) = &c.pending {
        out.extend(link::say(format!("要做这件事，等你同意：\n{}\n\n具体是：{}\n\n回复「同意」就做，回复「不要」就不做。一个小时内有效。", p.summary, spelled(&p.function, &p.body))));
    }
    if out.is_empty() {
        out = link::say("做完了。");
    }
    out
}
