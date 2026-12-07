//! A connection: one chat-app account tied to one admin of this environment. What the paired person sends the
//! bot is what that admin types in the admin's chat box: a turn of their assistant, with their rights and the same
//! rules for publishing. Nobody else who finds the bot is heard.
//!
//! A connection's credentials (the bot's token, where its poll left off) are kept sealed in its row; its
//! conversation is the assistant's conversation named `channel:<id>`, apart from the one in the admin's browser.

use super::{telegram, weixin, Fault};
use crate::chat::{self, Attachment, Card};
use crate::db::{self, OptionalExtension};
use crate::auth::AdminUser;
use crate::Shared;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS connections(id INTEGER PRIMARY KEY AUTOINCREMENT, kind TEXT NOT NULL,
  admin_id INTEGER NOT NULL REFERENCES admins(id) ON DELETE CASCADE,
  peer TEXT NOT NULL DEFAULT '', sealed TEXT NOT NULL, state TEXT NOT NULL DEFAULT 'on', note TEXT NOT NULL DEFAULT '',
  created_at TEXT NOT NULL DEFAULT (datetime('now')), last_at TEXT);";

/// A turn is given this long before the person is told it is still going.
const TURN_WAIT: Duration = Duration::from_secs(20 * 60);
/// How often a waiting turn is looked at, and "typing" shown again.
const LOOK: Duration = Duration::from_millis(700);
const TYPING: Duration = Duration::from_secs(4);
/// A stranger who writes to a bot that is waiting to be paired is told how at most this often.
const HINT_EVERY: Duration = Duration::from_secs(60 * 60);
/// Messages already handled, by the service's id for them: WeChat sends some twice.
const REMEMBERED: usize = 200;

/// Whose a WeChat sign-in is, and the connection it ends in: an admin's, to the back office's assistant. (A
/// member's own chat app is their 端's business, written in its own files: `relay`.)
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Owner {
    Admin(i64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Weixin,
    Telegram,
    // The ones that call in (`hooked`).
    Feishu,
    Dingtalk,
    Wecom,
    Slack,
    Discord,
    Whatsapp,
    Line,
    Qq,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Weixin => "weixin",
            Kind::Telegram => "telegram",
            Kind::Feishu => "feishu",
            Kind::Dingtalk => "dingtalk",
            Kind::Wecom => "wecom",
            Kind::Slack => "slack",
            Kind::Discord => "discord",
            Kind::Whatsapp => "whatsapp",
            Kind::Line => "line",
            Kind::Qq => "qq",
        }
    }

    pub fn parse(s: &str) -> Option<Kind> {
        [Kind::Weixin, Kind::Telegram].into_iter().chain(super::hooked::ALL).find(|k| k.as_str() == s)
    }

    /// What people call it.
    pub fn title(self) -> &'static str {
        match self {
            Kind::Weixin => "微信",
            Kind::Telegram => "Telegram",
            Kind::Feishu => "飞书",
            Kind::Dingtalk => "钉钉",
            Kind::Wecom => "企业微信",
            Kind::Slack => "Slack",
            Kind::Discord => "Discord",
            Kind::Whatsapp => "WhatsApp",
            Kind::Line => "LINE",
            Kind::Qq => "QQ",
        }
    }
}

/// A connection as its row has it. The credentials stay sealed until `secret` opens them.
#[derive(Clone, Debug)]
pub struct Connection {
    pub id: i64,
    pub kind: Kind,
    pub admin_id: i64,
    /// The one person who is heard, as the platform names them. Empty: nobody yet (a Telegram bot not paired).
    pub peer: String,
    /// `on`, or `expired` when the platform no longer takes the credentials.
    pub state: String,
    /// The last thing that went wrong, in words for a person.
    pub note: String,
    pub created_at: String,
    pub last_at: Option<String>,
    sealed: String,
}

impl Connection {
    /// The credentials. `None`: they were sealed on another server, and the account has to be connected again.
    pub fn secret(&self) -> Option<Value> {
        crate::services::open_own("connection", &self.sealed).and_then(|s| serde_json::from_str(&s).ok())
    }

    /// The assistant's conversation this connection talks in.
    pub fn conversation(&self) -> String {
        format!("channel:{}", self.id)
    }
}

fn row(r: &db::Row) -> db::Result<Connection> {
    Ok(Connection {
        id: r.get(0)?,
        kind: Kind::parse(&r.get::<_, String>(1)?).unwrap_or(Kind::Telegram),
        admin_id: r.get(2)?,
        peer: r.get(3)?,
        sealed: r.get(4)?,
        state: r.get(5)?,
        note: r.get(6)?,
        created_at: r.get(7)?,
        last_at: r.get(8)?,
    })
}

const COLUMNS: &str = "id, kind, admin_id, peer, sealed, state, note, created_at, last_at";

fn failed(e: db::Error) -> String {
    format!("读写连接失败：{e}")
}

pub fn list(ledger: &db::Connection) -> Result<Vec<Connection>, String> {
    let mut q = ledger.prepare(&format!("SELECT {COLUMNS} FROM connections ORDER BY id")).map_err(failed)?;
    let rows = q.query_map([], row).map_err(failed)?.collect::<db::Result<Vec<_>>>().map_err(failed)?;
    Ok(rows)
}

pub fn get(ledger: &db::Connection, id: i64) -> Option<Connection> {
    ledger.query_row(&format!("SELECT {COLUMNS} FROM connections WHERE id = ?1"), [id], row).optional().ok().flatten()
}

fn seal(secret: &Value) -> Result<String, String> {
    crate::services::seal_own("connection", &secret.to_string())
}

/// Keeps a new connection and gives its number.
pub fn create(ledger: &db::Connection, kind: Kind, admin_id: i64, peer: &str, secret: &Value) -> Result<i64, String> {
    ledger.query_row("INSERT INTO connections (kind, admin_id, peer, sealed) VALUES (?1, ?2, ?3, ?4) RETURNING id", db::params![kind.as_str(), admin_id, peer, seal(secret)?], |r| r.get(0)).map_err(failed)
}

pub fn set_secret(ledger: &db::Connection, id: i64, secret: &Value) -> Result<(), String> {
    ledger.execute("UPDATE connections SET sealed = ?2 WHERE id = ?1", db::params![id, seal(secret)?]).map(|_| ()).map_err(failed)
}

pub fn set_peer(ledger: &db::Connection, id: i64, peer: &str) -> Result<(), String> {
    ledger.execute("UPDATE connections SET peer = ?2 WHERE id = ?1", db::params![id, peer]).map(|_| ()).map_err(failed)
}

/// Says how a connection stands: `on` with nothing to say, or what went wrong.
pub fn mark(ledger: &db::Connection, id: i64, state: &str, note: &str) {
    let _ = ledger.execute("UPDATE connections SET state = ?2, note = ?3 WHERE id = ?1", db::params![id, state, note]);
}

fn heard(ledger: &db::Connection, id: i64) {
    let _ = ledger.execute("UPDATE connections SET last_at = datetime('now') WHERE id = ?1", [id]);
}

pub fn remove(ledger: &db::Connection, id: i64) -> Result<bool, String> {
    ledger.execute("DELETE FROM connections WHERE id = ?1", [id]).map(|n| n > 0).map_err(failed)
}

/// The connections of one admin, by number.
pub fn of_admin(ledger: &db::Connection, admin_id: i64) -> Vec<i64> {
    list(ledger).unwrap_or_default().into_iter().filter(|c| c.admin_id == admin_id).map(|c| c.id).collect()
}

/// Ends these connections: a paired chat app is a way in to an account like a logged-in browser, and goes when the
/// account does or when it is given a new password. An admin's number may be given to the next admin (SQLite
/// numbers them so), and a connection left behind would then speak as that one.
pub fn end(app: &crate::App, ledger: &db::Connection, ids: &[i64]) {
    for id in ids {
        if let Some(task) = app.channels.lock().unwrap_or_else(|e| e.into_inner()).remove(id) {
            task.abort();
        }
        app.chat.reset(&format!("channel:{id}"));
        let _ = remove(ledger, *id);
    }
}

/// The admin a connection speaks as, as they are now: their role today, not the day they connected. `None` once
/// the account is gone, and the connection then says nothing for anyone.
fn admin(ledger: &db::Connection, c: &Connection) -> Option<AdminUser> {
    ledger.query_row("SELECT email, role, prefs, ends, top FROM admins WHERE id = ?1", [c.admin_id], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, Option<String>>(3)?, r.get::<_, bool>(4)?))
    })
    .optional()
    .ok()
    .flatten()
    // The surfaces they manage are read with the role, as they are now.
    .map(|(email, role, prefs, ends, top)| AdminUser {
        id: c.admin_id,
        email,
        role,
        csrf: String::new(),
        token_hash: c.conversation(),
        prefs: serde_json::from_str(&prefs).unwrap_or_else(|_| json!({})),
        ends: crate::reach::parse(ends),
        top,
    })
}

// ---------- a message in, messages out ----------

/// What the paired person sent.
#[derive(Default)]
pub struct Incoming {
    pub text: String,
    pub files: Vec<Attachment>,
    /// What to tell the assistant about things sent that could not be fetched.
    pub lost: Vec<String>,
}

/// One message back, with the buttons to put under it where the platform has buttons: (what it says, what
/// pressing it means: `yes:<request>`, `no:<request>` or `undo:<release>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outgoing {
    pub text: String,
    pub buttons: Vec<(String, String)>,
}

pub(crate) fn say(text: impl Into<String>) -> Vec<Outgoing> {
    vec![Outgoing { text: text.into(), buttons: vec![] }]
}

/// The words that decide a waiting request or take back a publish, typed where a platform has no buttons. They
/// mean this only while there is something to decide; otherwise they are words for the assistant like any other.
///
/// Only words that say it. "好", "可以" or "ok" answer whatever was asked last, and the assistant words what it
/// asks: text it read somewhere could have it ask a harmless question while a request waits, and the answer would
/// publish.
fn word(text: &str) -> Option<&'static str> {
    let t = text.trim().trim_end_matches(['。', '.', '！', '!']).to_lowercase();
    if ["同意", "同意发布", "发布", "yes"].contains(&t.as_str()) {
        Some("yes")
    } else if ["不同意", "先不发布", "不发布", "no"].contains(&t.as_str()) {
        Some("no")
    } else if ["撤回", "撤回发布", "撤回这次发布", "undo"].contains(&t.as_str()) {
        Some("undo")
    } else {
        None
    }
}

/// The request this conversation is waiting on a person for, if any.
fn waiting_request(app: &Shared, key: &str) -> Option<i64> {
    let asked = app.chat.get(key).cards.iter().rev().find_map(|c| if let Card::Request { id, .. } = c { Some(*id) } else { None })?;
    // Reading a request lapses those nobody decided on in time: a write, so the writer's connection. Of the system
    // the conversation is about.
    let sys = chat::system_of(app, key, &app.site());
    let conn = sys.conn();
    crate::requests::get(&conn, asked).ok().flatten().filter(|r| r.status == "pending").map(|r| r.id)
}

/// The last direct publish of this conversation that can still be taken back.
fn last_published(app: &Shared, key: &str) -> Option<i64> {
    app.chat.get(key).cards.iter().rev().find_map(|c| match c {
        Card::Published { release, undone: None, .. } => Some(*release),
        _ => None,
    })
}

/// What the person decided about a request or a publish: `yes:<id>`, `no:<id>` or `undo:<release>`, from a
/// button or from a word. The decision is the connection's admin's, made with their rights, and only about
/// something of this conversation's own.
pub async fn decide(app: &Shared, id: i64, what: &str) -> String {
    let (a, w) = (app.clone(), what.to_string());
    tokio::task::spawn_blocking(move || decide_now(&a, id, &w)).await.unwrap_or_else(|e| e.to_string())
}

fn decide_now(app: &Shared, id: i64, what: &str) -> String {
    let found = {
        let ledger = app.ledger().read();
        get(&ledger, id).map(|c| (admin(&ledger, &c), c))
    };
    let Some((user, c)) = found else { return "这个连接已经断开了。".into() };
    let Some(user) = user else { return "这个连接的管理员账号已经不在了。".into() };
    let (key, actor) = (c.conversation(), user.actor());
    // In the system the conversation is about.
    let Ok(sys) = crate::systems::for_actor(app, &actor, None) else { return "这个连接的管理员账号已经不在了。".into() };
    let sys = chat::system_of(app, &key, &sys);
    let conn = sys.conn();
    let Some((verb, n)) = what.split_once(':').and_then(|(v, n)| Some((v, n.parse::<i64>().ok()?))) else { return "没看懂这个操作。".into() };
    match verb {
        "yes" | "no" => {
            // Only a request this conversation made: a number from anywhere else decides nothing.
            let ours = crate::requests::get(&conn, n).ok().flatten().filter(|r| r.origin == format!("chat:{key}"));
            if ours.is_none() {
                return "这里没有这张发布申请。".into();
            }
            if verb == "yes" {
                match crate::requests::approve(&conn, &app.ledger().read(), &actor, n) {
                    Ok(release) => {
                        chat::notice(app, &key, format!("（管理员同意了发布申请 #{n}，已经上线：第 {} 次发布。）", release.id));
                        "已发布，线上已经是新的了。".into()
                    }
                    Err(e) => e,
                }
            } else {
                match crate::requests::decline(&conn, &actor, n) {
                    Ok(()) => {
                        chat::notice(app, &key, format!("（管理员没有同意发布申请 #{n}，改动还是草稿。）"));
                        "好，先不发布，改动还留着草稿。".into()
                    }
                    Err(e) => e,
                }
            }
        }
        "undo" => {
            if !chat::published_here(app, &key, n) {
                return "这里没有这次直接发布，或者它已经撤回过了。".into();
            }
            let note = format!("撤回第 {n} 次发布");
            let (back, left) = match crate::changes::undo(&conn, &actor, n, &note) {
                Ok(done) => done,
                Err(e) => return e,
            };
            if back.is_empty() {
                return "这次发布的东西之后都又改过了，没有可以撤回的。".into();
            }
            let Ok(list) = back.iter().map(|t| crate::changes::Target::parse(t)).collect::<Result<Vec<_>, _>>() else { return "没有撤回。".into() };
            if let Err(e) = crate::changes::publish(&conn, &app.ledger().read(), &actor, Some(&list), &note) {
                // Nothing half done: the drafts put back are dropped again.
                list.iter().for_each(|t| drop(crate::changes::discard(&conn, t)));
                return format!("没有撤回：{e}");
            }
            let left = crate::changes::describe(&conn, &left);
            chat::notice(app, &key, format!("（管理员撤回了第 {n} 次发布：线上回到了那次发布之前的样子。）"));
            chat::undone(app, &key, n, left);
            "已撤回，线上回到了那次发布之前的样子。".into()
        }
        _ => "没看懂这个操作。".into(),
    }
}

/// What a request would publish, by name, as the kernel has it: the note beside it is the assistant's own words,
/// and a yes given on a phone is a yes to these.
fn named(targets: &[String]) -> String {
    const SHOWN: usize = 6;
    let more = if targets.len() > SHOWN { " …" } else { "" };
    format!("\n（{}{more}）", targets.iter().take(SHOWN).map(String::as_str).collect::<Vec<_>>().join("、"))
}

/// What a turn came to, as messages for the chat app: the assistant's last words, its question if it asked one,
/// and each publish with how to decide on it or take it back.
fn outcome(before: (usize, usize, usize), c: &chat::Conversation) -> Vec<Outgoing> {
    let mut out = vec![];
    let (messages, cards, changes) = before;
    let reply = c.messages.iter().skip(messages).rev().find(|m| m.role == crate::llm::Role::Assistant).map(|m| crate::llm::Reply { content: m.content.clone(), stop: crate::llm::Stop::EndTurn, usage: Default::default() }.text()).unwrap_or_default();
    if !reply.trim().is_empty() {
        out.push(Outgoing { text: reply.trim().to_string(), buttons: vec![] });
    }
    if let Some(e) = &c.error {
        out.push(Outgoing { text: format!("这一轮停下了：{e}"), buttons: vec![] });
    }
    if let Some(q) = &c.question {
        let options: String = q.options.iter().enumerate().map(|(i, o)| format!("\n{}. {o}", i + 1)).collect();
        out.push(Outgoing { text: format!("{}{options}{}", q.text, if q.options.is_empty() { "" } else { "\n（回复序号，或者直接回答）" }), buttons: vec![] });
    }
    for card in c.cards.iter().skip(cards) {
        match card {
            Card::Request { id, targets, note, outside, others, lost } => {
                let why = if !lost.is_empty() {
                    format!("\n这次发布里的迁移会删掉数据，或者没能先试、看不出会删什么：{}。", lost.join("；"))
                } else if !outside.is_empty() {
                    format!("\n这次对话读过外面来的内容（{}），所以这次发布请你点一下同意。", outside.join("、"))
                } else if *others {
                    "\n里面有不是这次对话改的东西，所以请你点一下同意。".to_string()
                } else {
                    String::new()
                };
                out.push(Outgoing {
                    text: format!("要发布 {} 处改动：{note}{}{why}\n回复「同意」发布，回复「先不发布」留着草稿。", targets.len(), named(targets)),
                    buttons: vec![("同意发布".into(), format!("yes:{id}")), ("先不发布".into(), format!("no:{id}"))],
                });
            }
            Card::Published { release, targets, basis, undone: None } => out.push(Outgoing {
                text: format!("已经发布 {} 处改动（依据：{basis}）。回复「撤回」可以撤回这次发布。", targets.len()),
                buttons: vec![("撤回这次发布".into(), format!("undo:{release}"))],
            }),
            Card::System { name, title } => out.push(Outgoing { text: format!("这次对话换到了系统「{title}」（{name}）：接下来说的都在它里面做。"), buttons: vec![] }),
            // What the assistant asks to do to one of the system's people is never done from a chat app: said, and
            // left to the back office.
            Card::People { what, state, .. } if state == "pending" => out.push(Outgoing { text: format!("要动人员：{what}。这件事在聊天软件里做不了：请到后台的人员页自己做，或者在后台的对话框里再说一遍，在那里点同意。"), buttons: vec![] }),
            // A connect card is never made in a chat app's own conversation.
            Card::Published { .. } | Card::Connect { .. } | Card::People { .. } => {}
        }
    }
    if out.is_empty() {
        let n = c.changes.len().saturating_sub(changes);
        out.push(Outgoing { text: if n > 0 { format!("做完了，改了 {n} 处，都还是草稿。") } else { "做完了。".into() }, buttons: vec![] });
    }
    out
}

/// A message from the paired person: a decision when one is waited for, a word to the conversation itself
/// (`/new`, `/stop`), or a turn of the assistant. `typing` is called every few seconds while a turn runs.
pub async fn incoming<F: std::future::Future<Output = ()>>(app: &Shared, id: i64, msg: Incoming, typing: impl Fn() -> F) -> Vec<Outgoing> {
    match at_once(app, id, msg).await {
        Ok(turn) => turn.ended(app, typing).await,
        Err(said) => said,
    }
}

/// A turn of the assistant that a message started and that is still running.
pub struct Turn {
    key: String,
    /// Which conversation it runs in: one begun anew meanwhile (`/new`, a disconnect) is not this turn's to speak of.
    conversation: u64,
    /// How long the conversation's lists were before it.
    before: (usize, usize, usize),
}

/// `incoming`, as far as it is answered at once: `Err` is that answer; `Ok` is the turn the message started, to
/// be waited for (`Turn::ended`). A worker that asks its platform for messages waits apart from the asking, so
/// that the person's next message ("停") is read while the turn runs.
pub async fn at_once(app: &Shared, id: i64, mut msg: Incoming) -> Result<Turn, Vec<Outgoing>> {
    let said = |text: String| Err(say(text));
    let a = app.clone();
    let found = tokio::task::spawn_blocking(move || {
        let ledger = a.ledger().conn();
        heard(&ledger, id);
        get(&ledger, id).and_then(|c| admin(&ledger, &c))
    })
    .await
    .ok()
    .flatten();
    let Some(user) = found else { return said("这个连接的管理员账号已经不在了，所以这里什么也做不了。".into()) };
    let key = user.token_hash.clone();
    let text = msg.text.trim().to_string();
    match text.as_str() {
        "/new" | "新对话" | "重新开始" => {
            chat::reset(app, &key);
            return said("好，开始一段新的对话。之前没发布的草稿都还在。".into());
        }
        "/stop" | "停" | "停下" => return said(if chat::stop(app, &key) { "好，停下了。" } else { "现在没有在做的事。" }.into()),
        _ => {}
    }
    let was = app.chat.get(&key);
    // While a question of the assistant's own waits, a word is the answer to that question and nothing else.
    if msg.files.is_empty() && was.question.is_none() {
        match word(&text) {
            Some("undo") => {
                if let Some(release) = last_published(app, &key) {
                    return said(decide(app, id, &format!("undo:{release}")).await);
                }
            }
            Some(verb) => {
                if let Some(request) = waiting_request(app, &key) {
                    return said(decide(app, id, &format!("{verb}:{request}")).await);
                }
            }
            None => {}
        }
    }
    if was.running {
        return said("上一条还在处理，等它做完再说下一件（回复「停」可以让它停下）。".into());
    }
    // A number answers the assistant's question with that option.
    if let Some(option) = was.question.as_ref().and_then(|q| text.parse::<usize>().ok().and_then(|n| q.options.get(n.wrapping_sub(1)))) {
        msg.text = option.clone();
    }
    if !msg.lost.is_empty() {
        msg.text = format!("{}\n\n（一起发来但没有取到的：{}）", msg.text, msg.lost.join("；"));
    }
    let before = (was.messages.len(), was.cards.len(), was.changes.len());
    // Off the worker's own thread: reading the files sent takes a while, and a file that makes the reader fall
    // over must not take the connection with it.
    // About the admin's own system (`systems::for_actor`), until the conversation is about one.
    let (a, u) = (app.clone(), user.clone());
    let started = tokio::task::spawn_blocking(move || {
        let shown = crate::systems::for_actor(&a, &u.actor(), None)?;
        chat::start_in(a, &shown, &u, msg.text, msg.files, None)
    })
    .await;
    match started.unwrap_or_else(|_| Err("发来的文件读不了，这条消息没有处理。".into())) {
        Ok(()) => Ok(Turn { conversation: app.chat.version(&key).0, key, before }),
        Err(e) => said(e),
    }
}

impl Turn {
    /// Waits for the turn and says what it came to. `typing` is called every few seconds meanwhile.
    pub async fn ended<F: std::future::Future<Output = ()>>(self, app: &Shared, typing: impl Fn() -> F) -> Vec<Outgoing> {
        let (began, mut shown) = (Instant::now(), None::<Instant>);
        loop {
            if shown.is_none_or(|t| t.elapsed() >= TYPING) {
                typing().await;
                shown = Some(Instant::now());
            }
            tokio::time::sleep(LOOK).await;
            if !app.chat.version(&self.key).2 {
                break;
            }
            if began.elapsed() > TURN_WAIT {
                return say("这件事还在做，时间比较长。做完以后发一句话过来，我告诉你结果；回复「停」可以让它停下。");
            }
        }
        let c = app.chat.get(&self.key);
        if c.id != self.conversation {
            return vec![];
        }
        outcome(self.before, &c)
    }
}

// ---------- the workers ----------

/// Starts the worker of every connection that is on. Called once when the server starts.
pub fn start_all(app: &Shared) {
    let on: Vec<i64> = list(&app.ledger().read()).unwrap_or_default().into_iter().filter(|c| c.state == "on").map(|c| c.id).collect();
    on.into_iter().for_each(|id| start(app, id));
}

/// Starts (or starts again) the worker that waits for a connection's messages.
pub fn start(app: &Shared, id: i64) {
    let a = app.clone();
    let task = tokio::spawn(async move {
        let Some(c) = get(&a.ledger().read(), id) else { return };
        match c.kind {
            Kind::Weixin => weixin_worker(a, c).await,
            Kind::Telegram => telegram_worker(a, c).await,
            // The others call in: nothing waits for them.
            _ => {}
        }
    });
    if let Some(old) = app.channels.lock().unwrap_or_else(|e| e.into_inner()).insert(id, task.abort_handle()) {
        old.abort();
    }
}

/// Stops a connection's worker and forgets the connection.
pub fn disconnect(app: &Shared, id: i64) -> Result<bool, String> {
    if let Some(task) = app.channels.lock().unwrap_or_else(|e| e.into_inner()).remove(&id) {
        task.abort();
    }
    chat::reset(app, &format!("channel:{id}"));
    remove(&app.ledger().conn(), id)
}

/// How long to wait after a failed call, by how many have failed in a row: the reference clients' pace.
fn pause(failures: u32) -> Duration {
    Duration::from_secs(if failures >= 3 { 30 } else { 2 })
}

/// What went wrong with a platform, kept on the connection; a sign-in that ended also turns the connection off.
/// True when the worker should stop.
pub(super) fn failed_call(app: &Shared, id: i64, kind: Kind, fault: &Fault) -> bool {
    let ledger = app.ledger().conn();
    match fault {
        Fault::SignedOut => {
            mark(&ledger, id, "expired", &format!("{}那边的登录失效了：请断开后重新连接一次。", kind.title()));
            true
        }
        Fault::Slow(_) => false,
        Fault::Other(e) => {
            mark(&ledger, id, "on", e);
            false
        }
    }
}

/// What the WeChat worker asks of whoever its connection belongs to (`OfAdmin`). The worker speaks the protocol;
/// this says what a message becomes and where the connection is kept.
pub(crate) trait Wire: Clone + Send + Sync + 'static {
    /// A turn a message started, still running.
    type Turn: Send + 'static;
    /// The connection is no more: nothing further is asked of the service.
    fn gone(&self, app: &Shared) -> bool;
    /// Writes down what went wrong with the service; true when the worker should stop.
    fn failed(&self, app: &Shared, fault: &Fault) -> bool;
    /// Keeps the credentials, where the poll left off among them.
    fn keep(&self, app: &Shared, secret: &Value);
    /// A message from the paired person: answered at once (`Err`), or the turn it started.
    fn heard(&self, app: &Shared, msg: Incoming) -> impl std::future::Future<Output = Result<Self::Turn, Vec<Outgoing>>> + Send;
    /// Waits for a turn and says what it came to; `typing` is called every few seconds meanwhile.
    fn ended<F: std::future::Future<Output = ()> + Send>(&self, app: &Shared, turn: Self::Turn, typing: impl Fn() -> F + Send) -> impl std::future::Future<Output = Vec<Outgoing>> + Send;
}

/// An admin's connection, by its number.
#[derive(Clone)]
struct OfAdmin(i64);

impl Wire for OfAdmin {
    type Turn = Turn;

    fn gone(&self, app: &Shared) -> bool {
        get(&app.ledger().read(), self.0).is_none()
    }

    fn failed(&self, app: &Shared, fault: &Fault) -> bool {
        failed_call(app, self.0, Kind::Weixin, fault)
    }

    fn keep(&self, app: &Shared, secret: &Value) {
        let _ = set_secret(&app.ledger().conn(), self.0, secret);
    }

    async fn heard(&self, app: &Shared, msg: Incoming) -> Result<Turn, Vec<Outgoing>> {
        at_once(app, self.0, msg).await
    }

    async fn ended<F: std::future::Future<Output = ()> + Send>(&self, app: &Shared, turn: Turn, typing: impl Fn() -> F + Send) -> Vec<Outgoing> {
        turn.ended(app, typing).await
    }
}

/// Sends a message's answers to the person in WeChat. True when the sign-in turned out to be over.
async fn weixin_says<W: Wire>(app: &Shared, wire: &W, account: &weixin::Account, to: &str, context: &str, replies: Vec<Outgoing>) -> bool {
    for reply in replies {
        // WeChat shows no Markdown: the marks are made into plain text that reads well (`render::reply_plain`).
        for piece in super::split(&crate::render::reply_plain(&reply.text), weixin::MAX_TEXT) {
            if let Err(fault) = weixin::send(account, to, context, &piece).await {
                return wire.failed(app, &fault);
            }
            // The service drops messages sent too close together.
            tokio::time::sleep(Duration::from_millis(1500)).await;
        }
    }
    false
}

async fn weixin_worker(app: Shared, c: Connection) {
    let Some(secret) = c.secret() else { return mark(&app.ledger().conn(), c.id, "expired", crate::services::LOST) };
    weixin_loop(app, OfAdmin(c.id), c.peer, secret).await
}

/// Waits for the messages of one WeChat connection and answers them, until the connection is gone or its sign-in
/// is over. `peer`: the one person who is heard. `secret`: the bot's credentials and where the poll left off.
pub(crate) async fn weixin_loop<W: Wire>(app: Shared, wire: W, peer: String, mut secret: Value) {
    let field = |s: &Value, k: &str| s[k].as_str().unwrap_or_default().to_string();
    let account = weixin::Account { token: field(&secret, "token"), bot_id: field(&secret, "bot_id"), base_url: field(&secret, "base_url"), user_id: peer.clone() };
    let (mut hold, mut failures, mut seen) = (None, 0u32, VecDeque::<String>::new());
    loop {
        // The row is the connection: gone (disconnected, its account removed or given a new password, here or from
        // the command line), nothing more is asked of the service.
        if wire.gone(&app) {
            return;
        }
        let cursor = field(&secret, "cursor");
        let polled = match weixin::updates(&account, &cursor, hold).await {
            Ok(p) => p,
            Err(fault) => {
                if wire.failed(&app, &fault) {
                    return;
                }
                failures += 1;
                tokio::time::sleep(if let Fault::Slow(s) = fault { Duration::from_secs(s) } else { pause(failures) }).await;
                continue;
            }
        };
        failures = 0;
        hold = polled.hold.or(hold);
        for u in polled.updates {
            // Only the person who scanned, writing to the bot directly; and each message once.
            if u.from != peer || u.in_group || seen.contains(&u.id) {
                continue;
            }
            seen.push_back(u.id.clone());
            if seen.len() > REMEMBERED {
                seen.pop_front();
            }
            let mut msg = Incoming { text: u.text.clone(), ..Default::default() };
            for (n, sent) in u.sent.iter().enumerate() {
                match (sent.kind, &sent.transcript) {
                    (weixin::Kind::Voice, Some(said)) => msg.text = format!("{}\n（语音，微信转写的文字）{said}", msg.text).trim().to_string(),
                    (weixin::Kind::Video, _) => msg.lost.push("一段视频（视频读不了）".into()),
                    (kind, _) => match weixin::download(sent).await {
                        Ok(bytes) => {
                            let fallback = if kind == weixin::Kind::Picture { format!("picture-{}.jpg", n + 1) } else if kind == weixin::Kind::Voice { format!("voice-{}.silk", n + 1) } else { format!("file-{}", n + 1) };
                            msg.files.push(Attachment { filename: sent.name.clone().unwrap_or(fallback), bytes });
                        }
                        Err(e) => msg.lost.push(e),
                    },
                }
            }
            match wire.heard(&app, msg).await {
                Err(said) => {
                    if weixin_says(&app, &wire, &account, &u.from, &u.context, said).await {
                        return;
                    }
                }
                // Waited for apart from the asking: the person's next message ("停") is read while the turn runs.
                Ok(turn) => {
                    let (a, w, acct, to, context) = (app.clone(), wire.clone(), account.clone(), u.from.clone(), u.context.clone());
                    tokio::spawn(async move {
                        let replies = w.ended(&a, turn, || weixin::typing(&acct, &to, &context, true)).await;
                        weixin_says(&a, &w, &acct, &to, &context, replies).await;
                    });
                }
            }
        }
        // Kept only after the messages were taken in (a turn one of them started may still be running): a crash
        // between the two takes them in again, never loses them.
        if let Some(next) = polled.cursor.filter(|n| *n != cursor) {
            secret["cursor"] = json!(next);
            wire.keep(&app, &secret);
        }
    }
}

/// Whether `given` is the pairing secret, compared without telling how much of it was right.
pub(super) fn pairs(secret: &str, given: &str) -> bool {
    let (a, b) = (secret.as_bytes(), given.as_bytes());
    !a.is_empty() && a.len() == b.len() && a.iter().zip(b).fold(0u8, |differ, (x, y)| differ | (x ^ y)) == 0
}

/// Sends a message's answers to a Telegram chat. True when the bot's token turned out to be no good any more.
async fn telegram_says(app: &Shared, id: i64, token: &str, chat: i64, replies: Vec<Outgoing>) -> bool {
    for reply in replies {
        // Cut before the text is made plain, so a cut never lands inside `&amp;`.
        let pieces = super::split(&reply.text, telegram::MAX_TEXT - 600);
        let last = pieces.len().saturating_sub(1);
        for (i, piece) in pieces.iter().enumerate() {
            let buttons: Vec<(&str, &str)> = if i == last { reply.buttons.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect() } else { vec![] };
            if let Err(fault) = telegram::send(token, chat, &telegram::plain(piece), &buttons).await {
                if failed_call(app, id, Kind::Telegram, &fault) {
                    return true;
                }
            }
        }
    }
    false
}

async fn telegram_worker(app: Shared, c: Connection) {
    let Some(mut secret) = c.secret() else { return mark(&app.ledger().conn(), c.id, "expired", crate::services::LOST) };
    let token = secret["token"].as_str().unwrap_or_default().to_string();
    let mut peer = c.peer.clone();
    let (mut failures, mut hinted) = (0u32, None::<Instant>);
    loop {
        let gone = get(&app.ledger().read(), c.id).is_none();
        if gone {
            return;
        }
        let offset = secret["offset"].as_i64().unwrap_or(0);
        let (events, next) = match telegram::poll(&token, offset).await {
            Ok(polled) => polled,
            Err(fault) => {
                if failed_call(&app, c.id, Kind::Telegram, &fault) {
                    return;
                }
                failures += 1;
                tokio::time::sleep(if let Fault::Slow(s) = fault { Duration::from_secs(s) } else { pause(failures) }).await;
                continue;
            }
        };
        failures = 0;
        let Some(next) = next else { continue };
        // Confirmed before they are handled: a message that makes the server fall over must not be handed out
        // again and again.
        secret["offset"] = json!(next);
        let _ = set_secret(&app.ledger().conn(), c.id, &secret);
        for (_, event) in events {
            match event {
                telegram::Event::Message { chat, from, private, text, sent } => {
                    if !private {
                        continue;
                    }
                    // Not paired yet: only the link's secret pairs, once.
                    if peer.is_empty() {
                        let given = text.strip_prefix("/start").map(str::trim).unwrap_or_default();
                        if pairs(secret["pair"].as_str().unwrap_or_default(), given) {
                            peer = from.to_string();
                            secret["pair"] = Value::Null;
                            secret["chat"] = json!(chat);
                            {
                                let ledger = app.ledger().conn();
                                let _ = set_secret(&ledger, c.id, &secret);
                                let _ = set_peer(&ledger, c.id, &peer);
                            }
                            let _ = telegram::send(&token, chat, "连上了。以后在这里说想改什么，就和在后台的对话框里说一样。", &[]).await;
                        } else if hinted.is_none_or(|t| t.elapsed() >= HINT_EVERY) {
                            hinted = Some(Instant::now());
                            let _ = telegram::send(&token, chat, "这个机器人还没有配对：请在后台「设置 → 连接聊天软件」里点开配对链接。", &[]).await;
                        }
                        continue;
                    }
                    if from.to_string() != peer {
                        continue;
                    }
                    let mut msg = Incoming { text: if text == "/start" { String::new() } else { text }, ..Default::default() };
                    for s in &sent {
                        match telegram::download(&token, s).await {
                            Ok(bytes) => msg.files.push(Attachment { filename: s.name.clone(), bytes }),
                            Err(Fault::Other(e)) => msg.lost.push(format!("{}：{e}", s.name)),
                            Err(_) => msg.lost.push(s.name.clone()),
                        }
                    }
                    if msg.text.is_empty() && msg.files.is_empty() && msg.lost.is_empty() {
                        continue;
                    }
                    match at_once(&app, c.id, msg).await {
                        Err(said) => {
                            if telegram_says(&app, c.id, &token, chat, said).await {
                                return;
                            }
                        }
                        // Waited for apart from the asking: the person's next message ("停") is read while the
                        // turn runs.
                        Ok(turn) => {
                            let (a, id, t) = (app.clone(), c.id, token.clone());
                            tokio::spawn(async move {
                                let replies = turn.ended(&a, || telegram::typing(&t, chat)).await;
                                telegram_says(&a, id, &t, chat, replies).await;
                            });
                        }
                    }
                }
                telegram::Event::Pressed { id, chat, from, data } => {
                    // A button counts only from the paired person.
                    let said = if !peer.is_empty() && from.to_string() == peer { decide(&app, c.id, &data).await } else { "这个机器人只听它的主人的。".to_string() };
                    telegram::answer(&token, &id, &said.chars().take(190).collect::<String>()).await;
                    if !peer.is_empty() && from.to_string() == peer {
                        let _ = telegram::send(&token, chat, &telegram::plain(&said), &[]).await;
                    }
                }
            }
        }
    }
}
