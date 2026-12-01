//! Chat apps that call in. Feishu, Slack and the others here do not wait to be asked: they send each message to
//! an address of ours (a webhook), signed their own way. This environment is a public server, so that address is
//! simply one of its own: `/_hc/chat/<connection>/<key>`.
//!
//! A platform is a module with five things and nothing else: the `FIELDS` Settings asks for, the `STEPS` to take
//! on the platform's side, `check` (are these credentials good), `receive` (is this request the platform's, and
//! what does it say) and `send`. None of them knows about admins, conversations or consent. This module ties them
//! to a connection: which key the address carries, who is paired, which messages were seen already, and what a
//! message becomes (`link::incoming`).
//!
//! Only words are read from these platforms for now: a picture or a file is named to the assistant as something
//! it could not read.

use super::link::{self, Incoming, Kind, Outgoing};
use super::{dingtalk, discord, feishu, line, qq, slack, wecom, whatsapp, Fault};
use crate::Shared;
use axum::http::HeaderMap;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

/// A stranger who writes to a bot that is waiting to be paired is told how at most this often.
const HINT_EVERY: Duration = Duration::from_secs(60 * 60);
/// Events already handled, by the platform's id for them: every platform sends again when an answer is slow.
const REMEMBERED: usize = 300;
/// How much of what went wrong is kept on a connection.
const NOTE_CHARS: usize = 300;
/// The largest request a platform sends for a text message, with room to spare.
pub const MAX_BODY: usize = 1 << 20;

/// Something Settings asks for when a connection is made.
pub struct Field {
    pub name: &'static str,
    /// What the platform's own console calls it.
    pub label: &'static str,
    /// Shown as dots and never put back into a page.
    pub secret: bool,
    pub optional: bool,
}

/// A request that reached a connection's address.
pub struct Asked<'a> {
    pub method: &'a str,
    /// The query as it was sent, without the `?`.
    pub query: &'a str,
    pub headers: &'a HeaderMap,
    pub body: &'a [u8],
}

impl Asked<'_> {
    pub fn header(&self, name: &str) -> &str {
        self.headers.get(name).and_then(|v| v.to_str().ok()).unwrap_or_default()
    }

    /// One value of the query, decoded.
    pub fn param(&self, name: &str) -> Option<String> {
        crate::func::pairs(self.query).into_iter().find(|(k, _)| k == name).map(|(_, v)| v)
    }

    pub fn json(&self) -> Option<Value> {
        serde_json::from_slice(self.body).ok()
    }
}

/// What the platform is told back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub status: u16,
    pub content_type: &'static str,
    pub body: String,
}

impl Answer {
    pub fn ok() -> Answer {
        Answer { status: 200, content_type: "text/plain; charset=utf-8", body: String::new() }
    }

    pub fn text(body: impl Into<String>) -> Answer {
        Answer { body: body.into(), ..Answer::ok() }
    }

    pub fn json(body: Value) -> Answer {
        Answer { status: 200, content_type: "application/json", body: body.to_string() }
    }
}

/// One thing a person did in the chat app: wrote, or pressed a button.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Event {
    /// The platform's id for it, by which a second delivery is known.
    pub id: String,
    /// Who, as the platform names them.
    pub from: String,
    /// Written to the bot alone. Anything said in a group is never heard.
    pub private: bool,
    pub text: String,
    /// A button's meaning (`yes:<request>`, `no:<request>`, `undo:<release>`), when one was pressed.
    pub pressed: Option<String>,
    /// What `send` needs to answer this very message (a reply token, a channel), as the platform gave it.
    pub context: Value,
    /// Things sent that are not read here, named for the assistant ("一张图片").
    pub unread: Vec<String>,
}

/// A request found to be the platform's own: what to tell it, and what happened.
#[derive(Debug, Clone, PartialEq)]
pub struct Received {
    pub answer: Answer,
    pub events: Vec<Event>,
}

impl Received {
    /// An answer and nothing to do: an address check, or something that is not a message.
    pub fn only(answer: Answer) -> Received {
        Received { answer, events: vec![] }
    }
}

pub fn is(kind: Kind) -> bool {
    !matches!(kind, Kind::Weixin | Kind::Telegram)
}

/// Every platform here, in the order Settings lists them.
pub const ALL: [Kind; 8] = [Kind::Feishu, Kind::Dingtalk, Kind::Wecom, Kind::Slack, Kind::Discord, Kind::Whatsapp, Kind::Line, Kind::Qq];

pub fn fields(kind: Kind) -> &'static [Field] {
    match kind {
        Kind::Feishu => feishu::FIELDS,
        Kind::Slack => slack::FIELDS,
        Kind::Dingtalk => dingtalk::FIELDS,
        Kind::Wecom => wecom::FIELDS,
        Kind::Whatsapp => whatsapp::FIELDS,
        Kind::Line => line::FIELDS,
        Kind::Discord => discord::FIELDS,
        Kind::Qq => qq::FIELDS,
        Kind::Weixin | Kind::Telegram => &[],
    }
}

/// What to do on the platform's side, one step a line. `{url}` is where the connection's address goes.
pub fn steps(kind: Kind) -> &'static str {
    match kind {
        Kind::Feishu => feishu::STEPS,
        Kind::Slack => slack::STEPS,
        Kind::Dingtalk => dingtalk::STEPS,
        Kind::Wecom => wecom::STEPS,
        Kind::Whatsapp => whatsapp::STEPS,
        Kind::Line => line::STEPS,
        Kind::Discord => discord::STEPS,
        Kind::Qq => qq::STEPS,
        Kind::Weixin | Kind::Telegram => "",
    }
}

/// Asks the platform whether the credentials are good. What comes back is kept with them (the bot's own id).
pub async fn check(kind: Kind, secret: &Value) -> Result<Value, String> {
    match kind {
        Kind::Feishu => feishu::check(secret).await,
        Kind::Slack => slack::check(secret).await,
        Kind::Dingtalk => dingtalk::check(secret).await,
        Kind::Wecom => wecom::check(secret).await,
        Kind::Whatsapp => whatsapp::check(secret).await,
        Kind::Line => line::check(secret).await,
        Kind::Discord => discord::check(secret).await,
        Kind::Qq => qq::check(secret).await,
        Kind::Weixin | Kind::Telegram => Err("这种连接不是这样加的。".into()),
    }
}

/// Whether the request is the platform's own, by its signature or token, and what it says. `Err`: the status to
/// refuse it with.
pub fn receive(kind: Kind, secret: &Value, asked: &Asked) -> Result<Received, u16> {
    match kind {
        Kind::Feishu => feishu::receive(secret, asked),
        Kind::Slack => slack::receive(secret, asked),
        Kind::Dingtalk => dingtalk::receive(secret, asked),
        Kind::Wecom => wecom::receive(secret, asked),
        Kind::Whatsapp => whatsapp::receive(secret, asked),
        Kind::Line => line::receive(secret, asked),
        Kind::Discord => discord::receive(secret, asked),
        Kind::Qq => qq::receive(secret, asked),
        Kind::Weixin | Kind::Telegram => Err(404),
    }
}

/// Sends one message to `to`, in answer to the event whose `context` this is.
pub async fn send(kind: Kind, secret: &Value, to: &str, context: &Value, out: &Outgoing) -> Result<(), Fault> {
    match kind {
        Kind::Feishu => feishu::send(secret, to, context, out).await,
        Kind::Slack => slack::send(secret, to, context, out).await,
        Kind::Dingtalk => dingtalk::send(secret, to, context, out).await,
        Kind::Wecom => wecom::send(secret, to, context, out).await,
        Kind::Whatsapp => whatsapp::send(secret, to, context, out).await,
        Kind::Line => line::send(secret, to, context, out).await,
        Kind::Discord => discord::send(secret, to, context, out).await,
        Kind::Qq => qq::send(secret, to, context, out).await,
        Kind::Weixin | Kind::Telegram => Err(Fault::Other("这种连接不是这样发的。".into())),
    }
}

/// A new connection of this kind for `admin`, once the platform took the credentials. Nobody is paired yet: the
/// first person to send the bot the pairing code is.
pub async fn connect(app: &Shared, kind: Kind, admin: i64, given: &HashMap<String, String>) -> Result<i64, String> {
    let mut secret = json!({});
    for f in fields(kind) {
        let value = given.get(f.name).map(|v| v.trim()).unwrap_or_default();
        if value.is_empty() && !f.optional {
            return Err(format!("请填「{}」。", f.label));
        }
        secret[f.name] = json!(value);
    }
    if let Value::Object(learned) = check(kind, &secret).await? {
        learned.into_iter().for_each(|(k, v)| secret[k] = v);
    }
    // The address's own key, and the code that pairs: each 64 random bits or more, each used for one thing.
    secret["hook"] = json!(crate::auth::random_hex()[..32]);
    secret["pair"] = json!(crate::auth::random_hex()[..16]);
    let a = app.clone();
    tokio::task::spawn_blocking(move || link::create(&a.ledger().conn(), kind, admin, "", &secret)).await.map_err(|e| e.to_string())?
}

/// The address a connection's platform is given, under the environment's own.
pub fn address(origin: &str, id: i64, secret: &Value) -> String {
    format!("{origin}/_hc/chat/{id}/{}", secret["hook"].as_str().unwrap_or_default())
}

/// What a connection remembers between requests, in memory: a restart forgets it, and the worst of that is one
/// message handled twice or one hint sent early.
#[derive(Default)]
struct Seen {
    ids: VecDeque<String>,
    hinted: Option<Instant>,
}

/// By environment (several can live in one process) and connection.
static SEEN: LazyLock<Mutex<HashMap<(usize, i64), Seen>>> = LazyLock::new(Mutex::default);

fn seen<T>(app: &Shared, id: i64, f: impl FnOnce(&mut Seen) -> T) -> T {
    f(SEEN.lock().unwrap_or_else(|e| e.into_inner()).entry((std::sync::Arc::as_ptr(app) as usize, id)).or_default())
}

/// A request to `/_hc/chat/<id>/<key>`: answered at once (platforms give a few seconds), with what it asks for
/// done afterwards. Anything that is not a connection's own platform at its own address gets "not found".
pub async fn arrived(app: &Shared, id: i64, key: &str, asked: Asked<'_>) -> Answer {
    let missing = Answer { status: 404, ..Answer::ok() };
    let a = app.clone();
    let Some(c) = tokio::task::spawn_blocking(move || link::get(&a.ledger().read(), id)).await.ok().flatten() else { return missing };
    let Some(secret) = c.secret().filter(|_| is(c.kind)) else { return missing };
    if !link::pairs(secret["hook"].as_str().unwrap_or_default(), key) {
        return missing;
    }
    let received = match receive(c.kind, &secret, &asked) {
        Ok(r) => r,
        Err(status) => return Answer { status, ..Answer::ok() },
    };
    for event in received.events {
        // Once each: a platform that did not hear the answer in time sends the same event again.
        let again = seen(app, id, |s| {
            let again = !event.id.is_empty() && s.ids.contains(&event.id);
            if !again && !event.id.is_empty() {
                s.ids.push_back(event.id.clone());
                if s.ids.len() > REMEMBERED {
                    s.ids.pop_front();
                }
            }
            again
        });
        if !again {
            tokio::spawn(handle(app.clone(), id, event));
        }
    }
    received.answer
}

/// What one event becomes: the pairing, a decision, or a turn of the assistant, and its answers sent back.
async fn handle(app: Shared, id: i64, e: Event) {
    // Read again: the events of one request may pair and then speak.
    let a = app.clone();
    let Some(c) = tokio::task::spawn_blocking(move || link::get(&a.ledger().read(), id)).await.ok().flatten() else { return };
    let Some(mut secret) = c.secret() else { return };
    if !e.private || c.state != "on" {
        return;
    }
    if e.from.is_empty() {
        // DingTalk, for one, does not say who wrote until the app is published: said where the admin will look.
        let a = app.clone();
        let _ = tokio::task::spawn_blocking(move || link::mark(&a.ledger().conn(), id, "on", "收到了一条消息，但那边没有说是谁发的，所以没有理它：应用还没有发布（上线）时会这样。")).await;
        return;
    }
    let say = |text: &str| Outgoing { text: text.to_string(), buttons: vec![] };
    if c.peer.is_empty() {
        // Not paired yet: only the code pairs, once.
        if link::pairs(secret["pair"].as_str().unwrap_or_default(), e.text.trim()) {
            secret["pair"] = Value::Null;
            let (a, from, kept) = (app.clone(), e.from.clone(), secret.clone());
            let paired = tokio::task::spawn_blocking(move || {
                let ledger = a.ledger().conn();
                // Whoever was first: a second sender of the code finds the place taken.
                let free = link::get(&ledger, id).is_some_and(|c| c.peer.is_empty());
                free && link::set_secret(&ledger, id, &kept).is_ok() && link::set_peer(&ledger, id, &from).is_ok()
            })
            .await
            .unwrap_or(false);
            if paired {
                let _ = send(c.kind, &secret, &e.from, &e.context, &say("连上了。以后在这里说想改什么，就和在后台的对话框里说一样。")).await;
            }
        } else if seen(&app, id, |s| {
            let due = s.hinted.is_none_or(|t| t.elapsed() >= HINT_EVERY);
            if due {
                s.hinted = Some(Instant::now());
            }
            due
        }) {
            let _ = send(c.kind, &secret, &e.from, &e.context, &say("这个机器人还没有配对：请把后台「设置 → 连接聊天软件」里显示的配对码发给它。")).await;
        }
        return;
    }
    if e.from != c.peer {
        return;
    }
    let replies = match &e.pressed {
        Some(what) => vec![say(&link::decide(&app, id, what).await)],
        None if e.text.trim().is_empty() && e.unread.is_empty() => return,
        None => link::incoming(&app, id, Incoming { text: e.text.clone(), files: vec![], lost: e.unread.clone() }, || async {}).await,
    };
    for reply in replies {
        if let Err(fault) = send(c.kind, &secret, &e.from, &e.context, &reply).await {
            // Kept on the connection, where Settings shows it; the rest of this answer is not tried. A platform's
            // own words are part of what went wrong, and are kept only as far as a person would read.
            let fault = match fault {
                Fault::Other(said) => Fault::Other(said.chars().take(NOTE_CHARS).collect()),
                other => other,
            };
            link::failed_call(&app, id, c.kind, &fault);
            return;
        }
    }
}

// ---------- what the platforms share ----------

/// One client for every platform. Nothing is followed elsewhere: a redirect would carry a token along.
pub(super) fn http() -> &'static reqwest::Client {
    static CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| reqwest::Client::builder().timeout(Duration::from_secs(20)).redirect(reqwest::redirect::Policy::none()).build().expect("http client"));
    &CLIENT
}

/// Sends a request and reads the answer as JSON (an empty or unreadable body is `null`), with its status. Asked
/// too often is told apart here, for every platform alike.
pub(super) async fn ask(req: reqwest::RequestBuilder) -> Result<(u16, Value), Fault> {
    let resp = req.send().await.map_err(Fault::net)?;
    let status = resp.status().as_u16();
    if status == 429 {
        let after = resp.headers().get("retry-after").and_then(|v| v.to_str().ok()).and_then(|v| v.parse().ok()).unwrap_or(5);
        return Err(Fault::Slow(after));
    }
    Ok((status, resp.json().await.unwrap_or(Value::Null)))
}

static TOKENS: LazyLock<Mutex<HashMap<String, (String, Instant)>>> = LazyLock::new(Mutex::default);

/// A platform's access token, fetched with `fetch` (the token, and for how many seconds it is good) and kept
/// until shortly before it runs out. `key` names whose it is.
pub(super) async fn token<F: std::future::Future<Output = Result<(String, u64), Fault>>>(key: &str, fetch: impl FnOnce() -> F) -> Result<String, Fault> {
    if let Some((t, until)) = TOKENS.lock().unwrap_or_else(|e| e.into_inner()).get(key) {
        if Instant::now() < *until {
            return Ok(t.clone());
        }
    }
    let (t, good_for) = fetch().await?;
    let until = Instant::now() + Duration::from_secs(good_for.saturating_sub(300).max(60));
    TOKENS.lock().unwrap_or_else(|e| e.into_inner()).insert(key.to_string(), (t.clone(), until));
    Ok(t)
}

/// Forgets a kept token the platform no longer takes, so the next call fetches a new one.
pub(super) fn forget_token(key: &str) {
    TOKENS.lock().unwrap_or_else(|e| e.into_inner()).remove(key);
}

pub(super) fn hmac_sha256(key: &[u8], data: &[u8]) -> Vec<u8> {
    ring::hmac::sign(&ring::hmac::Key::new(ring::hmac::HMAC_SHA256, key), data).as_ref().to_vec()
}

pub(super) fn sha256(data: &[u8]) -> Vec<u8> {
    ring::digest::digest(&ring::digest::SHA256, data).as_ref().to_vec()
}

pub(super) fn sha1(data: &[u8]) -> Vec<u8> {
    ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, data).as_ref().to_vec()
}

/// Whether two signatures are the same, compared without telling how much of one was right.
pub(super) fn same(a: &[u8], b: &[u8]) -> bool {
    !a.is_empty() && a.len() == b.len() && a.iter().zip(b).fold(0u8, |differ, (x, y)| differ | (x ^ y)) == 0
}

/// How far a request's own timestamp (seconds) may be from now: an old request sent again is refused.
pub(super) fn fresh(timestamp: i64, within: i64) -> bool {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    (now - timestamp).abs() <= within
}

/// Whether a signed time is recent: seconds since 1970, or milliseconds, as text. A time written some other way
/// is let through, since the platforms that sign theirs do not say how it is written; the signature holds either
/// way, and such a request is still known by its id.
pub(super) fn recent(signed_time: &str) -> bool {
    match signed_time.trim().parse::<i64>() {
        Ok(t) if t > 100_000_000_000 => fresh(t / 1000, 15 * 60),
        Ok(t) => fresh(t, 15 * 60),
        Err(_) => true,
    }
}

/// AES-256-CBC with PKCS#7 padding, as Feishu and WeCom wrap what they send.
pub(super) fn cbc_open(key: &[u8; 32], iv: &[u8; 16], data: &[u8]) -> Option<Vec<u8>> {
    use aes::cipher::{generic_array::GenericArray, BlockDecrypt, KeyInit};
    if data.is_empty() || !data.len().is_multiple_of(16) {
        return None;
    }
    let cipher = aes::Aes256::new(GenericArray::from_slice(key));
    let mut out = data.to_vec();
    let mut before = *iv;
    for block in out.as_chunks_mut::<16>().0 {
        let sealed = *block;
        cipher.decrypt_block(GenericArray::from_mut_slice(block));
        block.iter_mut().zip(before).for_each(|(b, p)| *b ^= p);
        before = sealed;
    }
    let pad = *out.last()? as usize;
    if pad == 0 || pad > 32 || pad > out.len() || out[out.len() - pad..].iter().any(|b| *b as usize != pad) {
        return None;
    }
    out.truncate(out.len() - pad);
    Some(out)
}

/// The other way, for the tests of the platforms that wrap: what `cbc_open` opens.
#[cfg(test)]
pub(super) fn cbc_seal(key: &[u8; 32], iv: &[u8; 16], plain: &[u8]) -> Vec<u8> {
    use aes::cipher::{generic_array::GenericArray, BlockEncrypt, KeyInit};
    let cipher = aes::Aes256::new(GenericArray::from_slice(key));
    let pad = 16 - plain.len() % 16;
    let mut out = plain.to_vec();
    out.extend(std::iter::repeat_n(pad as u8, pad));
    let mut before = *iv;
    for block in out.as_chunks_mut::<16>().0 {
        block.iter_mut().zip(before).for_each(|(b, p)| *b ^= p);
        cipher.encrypt_block(GenericArray::from_mut_slice(block));
        before = *block;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_sealed_opens_and_a_changed_byte_does_not() {
        let (key, iv) = ([7u8; 32], [9u8; 16]);
        for plain in ["", "a", "sixteen bytes!!!", "飞书发来的一段比一个块长的文字"] {
            let sealed = cbc_seal(&key, &iv, plain.as_bytes());
            assert_eq!(cbc_open(&key, &iv, &sealed).as_deref(), Some(plain.as_bytes()));
        }
        assert_eq!(cbc_open(&key, &iv, &[1, 2, 3]), None, "not whole blocks");
        assert_eq!(cbc_open(&[8u8; 32], &iv, &cbc_seal(&key, &iv, b"another key")), None);
    }

    #[test]
    fn signatures_compare_whole() {
        assert!(same(b"abc", b"abc") && !same(b"abc", b"abd") && !same(b"abc", b"ab") && !same(b"", b""));
    }
}
