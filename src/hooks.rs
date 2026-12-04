//! Notifications (webhooks): what happens in the environment is passed on to where a builder said — a Feishu group robot, a
//! WeCom group robot, or an address of their own. Which of the three an address is, is read from the address.
//!
//! `fire` only writes the message down, in the transaction of the thing it tells of: what is rolled back tells
//! nobody. `deliver_due` sends what waits, one message a round for each destination, and never to an address
//! inside the private network. Only a builder adds a destination, in Settings: no tool does.

use crate::{Shared, System};
use std::sync::Arc;
use base64::Engine;
use crate::db::{params, Connection};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::net::SocketAddr;
use std::time::Duration;

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS hooks(id INTEGER PRIMARY KEY, kind TEXT NOT NULL, url TEXT NOT NULL, secret TEXT, events TEXT NOT NULL,
  created_at TEXT NOT NULL DEFAULT (datetime('now')), last_at TEXT, last_ok INTEGER, last_note TEXT);
CREATE TABLE IF NOT EXISTS hook_outbox(id INTEGER PRIMARY KEY, hook_id INTEGER NOT NULL REFERENCES hooks(id) ON DELETE CASCADE,
  event TEXT NOT NULL, text TEXT NOT NULL, data TEXT NOT NULL, attempts INTEGER NOT NULL DEFAULT 0, next_at TEXT NOT NULL DEFAULT (datetime('now')));
";

/// What a destination can ask to hear of: (event, what the settings page calls it).
pub const EVENTS: [(&str, &str); 8] = [("submit", "有人提交了内容"), ("publish", "发布了修改"), ("member", "有新会员注册"), ("notify", "函数里的 notify()"), ("timer", "定时任务出错了"), ("publish_request", "助手申请发布，等你同意"), ("routine", "例行任务没做成"), ("upgrade", "有新版本")];

const MAX_HOOKS: i64 = 10;
/// How many messages may wait for one destination; more are not written down.
// ponytail: a flood of forms loses its tail instead of queueing without end; count what was dropped if anyone asks.
pub(crate) const MAX_WAITING: i64 = 100;
pub(crate) const TRIES: i64 = 3;
pub(crate) const MAX_TEXT: usize = 2000;
/// How often the server sends what waits. One message a round for each destination: 20 a minute, WeCom's limit.
pub const ROUND: Duration = Duration::from_secs(3);

fn db(e: crate::db::Error) -> String {
    format!("读写通知设置失败：{e}")
}

pub fn hmac(key: &[u8], msg: &[u8]) -> [u8; 32] {
    let mut block = [0u8; 64];
    if key.len() > 64 {
        block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let inner = Sha256::new().chain_update(block.map(|b| b ^ 0x36)).chain_update(msg).finalize();
    Sha256::new().chain_update(block.map(|b| b ^ 0x5c)).chain_update(inner).finalize().into()
}

/// What an address is, read from the address itself: a group robot or push service that wants the message in a
/// shape of its own, or `custom` for anything else (the event as JSON).
// ponytail: a privately deployed Feishu, Mattermost or ntfy has a host of its own and is taken for `custom`; add a
// choice in the form when someone needs it.
pub fn kind_of(url: &str) -> &'static str {
    let parsed = reqwest::Url::parse(url).ok();
    let host = parsed.as_ref().and_then(|u| u.host_str().map(str::to_ascii_lowercase)).unwrap_or_default();
    let path = parsed.as_ref().map(|u| u.path().to_string()).unwrap_or_default();
    let under = |domain: &str| host == domain || host.ends_with(&format!(".{domain}"));
    match () {
        _ if under("feishu.cn") || under("larksuite.com") => "feishu",
        _ if host == "qyapi.weixin.qq.com" => "wecom",
        _ if host == "oapi.dingtalk.com" => "dingtalk",
        _ if host == "hooks.slack.com" => "slack",
        _ if (under("discord.com") || under("discordapp.com")) && path.starts_with("/api/webhooks/") => "discord",
        _ if host == "api.telegram.org" => "telegram",
        // A Teams workflow. The Office 365 connectors (webhook.office.com) were retired in May 2026.
        _ if under("api.powerplatform.com") => "teams",
        _ if host == "chat.googleapis.com" => "gchat",
        _ if host == "api.day.app" => "bark",
        _ if host == "ntfy.sh" => "ntfy",
        _ if host == "sctapi.ftqq.com" || under("push.ft07.com") => "serverchan",
        _ if under("pushplus.plus") => "pushplus",
        _ => "custom",
    }
}

fn label(kind: &str) -> &'static str {
    match kind {
        "feishu" => "飞书",
        "wecom" => "企业微信",
        "dingtalk" => "钉钉",
        "slack" => "Slack",
        "discord" => "Discord",
        "telegram" => "Telegram",
        "teams" => "Teams",
        "gchat" => "Google Chat",
        "bark" => "Bark",
        "ntfy" => "ntfy",
        "serverchan" => "Server酱",
        "pushplus" => "PushPlus",
        _ => "自定义",
    }
}

/// What a destination's address and its signing secret are sealed as (`services::seal_own`).
const URL: &str = "hook:url";
const SECRET: &str = "hook:secret";

/// A destination's address and signing secret out of its row: what an older version stored as they were, else the
/// sealed ones. No address when it no longer opens (`services::LOST`): nothing can be sent there.
fn opened(url: String, secret: Option<String>, url_sealed: Option<String>, secret_sealed: Option<String>) -> (Option<String>, Option<String>) {
    let open = |what: &str, sealed: Option<String>| sealed.and_then(|s| crate::services::open_own(what, &s));
    (Some(url).filter(|u| !u.is_empty()).or_else(|| open(URL, url_sealed)), secret.or_else(|| open(SECRET, secret_sealed)))
}

/// Why nothing goes to a destination whose address no longer opens.
fn lost() -> String {
    format!("这个去处的地址{}请删掉它，再加一次。", crate::services::LOST)
}

/// Adds a destination. The address is a secret (whoever has it can write into the group): it is stored sealed, as is
/// the signing secret, and never shown again.
pub fn add(conn: &Connection, url: &str, secret: &str, events: &[String]) -> Result<i64, String> {
    let (url, secret) = (url.trim(), secret.trim());
    let parsed = reqwest::Url::parse(url).ok().filter(|u| u.host_str().is_some()).ok_or("这不是一个网址：把机器人的 Webhook 地址整个粘贴进来，以 https:// 开头。")?;
    if !(parsed.scheme() == "https" || parsed.scheme() == "http" && crate::websearch::private_allowed()) {
        return Err("Webhook 地址要以 https:// 开头。".into());
    }
    if url.len() > 500 || secret.chars().count() > 200 {
        return Err("地址或签名密钥太长了。".into());
    }
    if events.is_empty() {
        return Err("请至少勾一样：什么时候发消息。".into());
    }
    if let Some(bad) = events.iter().find(|e| !EVENTS.iter().any(|(k, _)| k == e)) {
        return Err(format!("不认识的事件“{bad}”：可选 {}。", EVENTS.map(|(k, _)| k).join("、")));
    }
    if conn.query_row("SELECT COUNT(*) FROM hooks", [], |r| r.get::<_, i64>(0)).map_err(db)? >= MAX_HOOKS {
        return Err(format!("最多 {MAX_HOOKS} 个去处：先删掉不用的。"));
    }
    let seal = crate::services::seal_own;
    let (url_sealed, secret_sealed) = (seal(URL, url)?, Some(secret).filter(|s| !s.is_empty()).map(|s| seal(SECRET, s)).transpose()?);
    // The columns an older version reads hold nothing: it sends nowhere rather than to a sealed text.
    conn.query_row(
        "INSERT INTO hooks(kind, url, events, url_sealed, secret_sealed) VALUES (?1, '', ?2, ?3, ?4) RETURNING id",
        params![kind_of(url), json!(events).to_string(), url_sealed, secret_sealed],
        |r| r.get(0),
    )
    .map_err(db)
}

pub fn remove(conn: &Connection, id: i64) -> Result<(), String> {
    conn.execute("DELETE FROM hook_outbox WHERE hook_id = ?1", [id]).map_err(db)?;
    conn.execute("DELETE FROM hooks WHERE id = ?1", [id]).map(drop).map_err(db)
}

/// Every destination, for the settings page: what it is, the host of its address, what it hears of, how the last
/// message went.
pub fn list(conn: &Connection) -> Vec<Value> {
    let Ok(mut st) = conn.prepare("SELECT id, kind, url, events, last_at, last_ok, last_note, secret IS NOT NULL OR secret_sealed IS NOT NULL, url_sealed FROM hooks ORDER BY id") else { return vec![] };
    let rows = st.query_map([], |r| {
        let kind: String = r.get(1)?;
        let (url, _) = opened(r.get(2)?, None, r.get(8)?, None);
        let events: Vec<String> = serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or_default();
        let names: Vec<&str> = EVENTS.iter().filter(|(k, _)| events.iter().any(|e| e == k)).map(|(_, name)| *name).collect();
        // An address that no longer opens is said where a failed message is: nothing can be sent there.
        let (last_ok, last_note) = match url {
            Some(_) => (r.get::<_, Option<bool>>(5)?, r.get::<_, Option<String>>(6)?),
            None => (Some(false), Some(lost())),
        };
        Ok(json!({
            "id": r.get::<_, i64>(0)?, "kind": kind, "label": label(&kind),
            "host": url.and_then(|url| reqwest::Url::parse(&url).ok()).and_then(|u| u.host_str().map(String::from)).unwrap_or_default(),
            "events": names, "last_at": r.get::<_, Option<String>>(4)?, "last_ok": last_ok,
            "last_note": last_note, "signed": r.get::<_, bool>(7)?,
        }))
    });
    rows.map(|rows| rows.filter_map(Result::ok).collect()).unwrap_or_default()
}

fn short(s: &str, max: usize) -> String {
    if s.chars().count() <= max { s.to_string() } else { format!("{}…", s.chars().take(max).collect::<String>()) }
}

/// What a group reads of a new record: its collection and its first few values.
pub fn summary(def: &crate::schema::CollectionDef, doc: &Value) -> String {
    let mut out = format!("「{}」有一条新提交", def.title);
    let said = def.fields.iter().filter_map(|f| {
        let v = match &doc[&f.name] {
            Value::Null => return None,
            Value::String(s) if f.kind == crate::schema::FieldType::Richtext => crate::websearch::page_text(s).1,
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        Some((f, v)).filter(|(_, v)| !v.trim().is_empty())
    });
    for (f, v) in said.take(8) {
        out.push_str(&format!("\n{}：{}", f.title, short(v.trim(), 120)));
    }
    out
}

/// Writes `text` down for every destination that asked to hear of `event`. It never fails what it is called from.
/// `<` is taken out of the text: what a visitor typed must not become a mention of everyone in the group.
pub fn fire(conn: &Connection, event: &str, text: &str, data: Value) {
    let text = short(&text.replace('<', "＜"), MAX_TEXT);
    // A statement that fails here must not spoil the caller's transaction, as on Postgres it otherwise would:
    // what fails is undone to this point (dropping the savepoint does it) and the caller carries on.
    let Ok(alone) = conn.savepoint("hc_hook") else { return };
    // Who asked is read here: the engines read a JSON list in SQL each in their own way.
    let Ok(mut st) = conn.prepare("SELECT id, events FROM hooks ORDER BY id") else { return };
    let Ok(hooks) = st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))) else { return };
    for (id, _) in hooks.flatten().filter(|(_, events)| serde_json::from_str::<Vec<String>>(events).is_ok_and(|e| e.iter().any(|e| e == event))) {
        let _ = conn.execute(
            "INSERT INTO hook_outbox(hook_id, event, text, data) SELECT ?1, ?2, ?3, ?4
             WHERE (SELECT COUNT(*) FROM hook_outbox o WHERE o.hook_id = ?1) < ?5",
            params![id, event, text, data.to_string(), MAX_WAITING],
        );
    }
    let _ = alone.release();
}

/// One message as a service wants it.
pub struct Message {
    pub body: String,
    pub headers: Vec<(&'static str, String)>,
    /// Where it goes, when that is not the stored address as it is (a signature in the query, another path).
    pub url: Option<String>,
}

/// The request for one message. A group robot or push service gets a line of text headed by the site's name, in the
/// shape that service takes; an address of the builder's own gets the event as JSON, signed with the secret when
/// there is one (`sha256=` and the HMAC-SHA256 of `<timestamp>.<body>`, so a copy of an old request does not pass
/// for a new one).
pub fn message(url: &str, secret: Option<&str>, site: &str, event: &str, text: &str, data: &Value, now: u64) -> Message {
    let headed = format!("【{site}】{text}");
    let b64 = |bytes: [u8; 32]| base64::engine::general_purpose::STANDARD.encode(bytes);
    let plain = |body: Value| Message { url: None, body: body.to_string(), headers: vec![] };
    let parsed = reqwest::Url::parse(url).ok();
    let query = |key: &str| parsed.as_ref().and_then(|u| u.query_pairs().find(|(k, _)| k == key).map(|(_, v)| v.into_owned())).unwrap_or_default();
    match kind_of(url) {
        "feishu" => {
            let mut body = json!({ "msg_type": "text", "content": { "text": headed } });
            if let Some(secret) = secret {
                // Feishu's signature check: the key is the time and the secret, the message is empty.
                body["timestamp"] = json!(now.to_string());
                body["sign"] = json!(b64(hmac(format!("{now}\n{secret}").as_bytes(), b"")));
            }
            plain(body)
        }
        // WeCom refuses a text over 2048 bytes.
        "wecom" => plain(json!({ "msgtype": "text", "text": { "content": cut_bytes(&headed, 2048) } })),
        "dingtalk" => {
            let mut m = plain(json!({ "msgtype": "text", "text": { "content": headed } }));
            if let (Some(secret), Some(mut to)) = (secret, parsed.clone()) {
                // DingTalk's signing: the time in milliseconds and the secret, signed with the secret, go into the address.
                let ms = now * 1000;
                to.query_pairs_mut().append_pair("timestamp", &ms.to_string()).append_pair("sign", &b64(hmac(secret.as_bytes(), format!("{ms}\n{secret}").as_bytes())));
                m.url = Some(to.into());
            }
            m
        }
        "slack" | "gchat" => plain(json!({ "text": headed })),
        // Discord mentions whoever the text names (`@everyone`, `@here`) unless told to mention nobody.
        "discord" => plain(json!({ "content": cut(&headed, 2000), "allowed_mentions": { "parse": [] } })),
        "telegram" => {
            // The chat is named in the address the builder pasted; the API wants it beside the text.
            let chat = query("chat_id");
            let chat = chat.parse::<i64>().map_or_else(|_| json!(chat), |n| json!(n));
            let mut m = plain(json!({ "chat_id": chat, "text": cut(&headed, 4096) }));
            m.url = parsed.clone().map(|mut u| {
                u.set_query(None);
                u.into()
            });
            m
        }
        // A Teams workflow takes nothing simpler than a card.
        "teams" => plain(json!({ "type": "message", "attachments": [{ "contentType": "application/vnd.microsoft.card.adaptive", "contentUrl": null, "content": {
            "$schema": "http://adaptivecards.io/schemas/adaptive-card.json", "type": "AdaptiveCard", "version": "1.2",
            "body": [{ "type": "TextBlock", "text": headed, "wrap": true }] } }] })),
        "bark" => {
            // The app shows `https://api.day.app/<key>/…`; a message is posted to `/push` with the key inside it.
            let key = parsed.as_ref().and_then(|u| u.path_segments().and_then(|mut s| s.next().map(String::from))).unwrap_or_default();
            let mut m = plain(json!({ "device_key": key, "title": site, "body": text }));
            m.url = parsed.clone().map(|mut u| {
                u.set_path("/push");
                u.set_query(None);
                u.into()
            });
            m
        }
        "ntfy" => {
            // As JSON a message is posted to the server itself, the topic inside it.
            let topic = parsed.as_ref().and_then(|u| u.path_segments().and_then(|mut s| s.next().map(String::from))).unwrap_or_default();
            let mut m = plain(json!({ "topic": topic, "title": site, "message": text }));
            m.url = parsed.clone().map(|mut u| {
                u.set_path("/");
                u.set_query(None);
                u.into()
            });
            m
        }
        "serverchan" => plain(json!({ "title": cut(site, 32), "desp": text })),
        // Without a template PushPlus reads the content as HTML.
        "pushplus" => plain(json!({ "token": query("token"), "title": site, "content": text, "template": "txt" })),
        _ => {
            let body = json!({ "event": event, "text": text, "data": data, "site": site, "at": now }).to_string();
            let mut headers = vec![("X-Harness-Event", event.to_string()), ("X-Harness-Timestamp", now.to_string())];
            if let Some(secret) = secret {
                headers.push(("X-Harness-Signature", format!("sha256={}", hex::encode(hmac(secret.as_bytes(), format!("{now}.{body}").as_bytes())))));
            }
            Message { url: None, body, headers }
        }
    }
}

/// At most `max` characters of a text: what a service takes in one message.
fn cut(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// At most `max` bytes of a text, ending on a whole character.
fn cut_bytes(text: &str, max: usize) -> &str {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Whether the other side took the message. The robots answer 200 to almost anything and say no in the body.
fn judge(kind: &str, status: u16, reply: &str) -> Result<(), String> {
    if !(200..300).contains(&status) {
        return Err(format!("对方返回 {status}：{}", short(reply.trim(), 200)));
    }
    let v: Value = serde_json::from_str(reply).unwrap_or(Value::Null);
    let took = match kind {
        "feishu" => v.get("code").or_else(|| v.get("StatusCode")).and_then(Value::as_i64) == Some(0),
        // DingTalk's own sample writes the code as "0".
        "wecom" | "dingtalk" => v["errcode"].as_i64() == Some(0) || v["errcode"] == "0",
        "serverchan" => v["code"].as_i64() == Some(0),
        "bark" | "pushplus" => v["code"].as_i64() == Some(200),
        "telegram" => v["ok"] == true,
        _ => true,
    };
    if took {
        Ok(())
    } else {
        Err(format!("{}没有收下：{}", label(kind), short(reply.trim(), 200)))
    }
}

/// Posts one message. The name is resolved here, every address it has must be public, and the connection goes to
/// the address that was checked; a redirect is not followed.
async fn post(kind: &str, url: &str, m: Message) -> Result<(), String> {
    let url = reqwest::Url::parse(m.url.as_deref().unwrap_or(url)).map_err(|_| "地址不对。".to_string())?;
    let host = url.host_str().ok_or("地址里没有主机名。")?.to_string();
    let port = url.port_or_known_default().unwrap_or(443);
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.trim_matches(|c| c == '[' || c == ']'), port)).await.map_err(|e| format!("找不到“{host}”：{e}"))?.collect();
    let Some(addr) = addrs.first().copied() else { return Err(format!("找不到“{host}”。")) };
    if addrs.iter().any(|a| !crate::websearch::public(a.ip())) {
        return Err(format!("“{host}”是内网或本机地址：消息不会发到那里。"));
    }
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("cms-harness")
        // Straight to the address that was just checked: a proxy from the environment would connect elsewhere.
        .no_proxy()
        .resolve(&host, addr)
        .build()
        .map_err(|e| e.to_string())?;
    let mut req = http.post(url).header(reqwest::header::CONTENT_TYPE, "application/json").body(m.body);
    for (k, v) in m.headers {
        req = req.header(k, v);
    }
    // The address is a secret: an error must not repeat it.
    let mut resp = req.send().await.map_err(|e| format!("连不上“{host}”：{}", e.without_url()))?;
    let status = resp.status().as_u16();
    let mut reply = Vec::new();
    while let Ok(Some(chunk)) = resp.chunk().await {
        reply.extend_from_slice(&chunk);
        if reply.len() > 4096 {
            break;
        }
    }
    judge(kind, status, &String::from_utf8_lossy(&reply))
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Where in the admin a message's reader would look next.
fn link(event: &str, data: &Value) -> Option<String> {
    match event {
        "submit" => data["collection"].as_str().map(|c| format!("/admin/c/{c}")),
        "member" => Some("/admin/people".into()),
        "publish" => Some("/admin/releases".into()),
        "timer" => Some("/admin/timers".into()),
        _ => None,
    }
}

fn mark(conn: &Connection, id: i64, sent: &Result<(), String>) {
    let note = sent.as_ref().err().map(|e| short(e, 300));
    let _ = conn.execute("UPDATE hooks SET last_at = datetime('now'), last_ok = ?2, last_note = ?3 WHERE id = ?1", params![id, sent.is_ok(), note]);
}

struct Due {
    id: i64,
    hook: i64,
    kind: String,
    /// None: its address no longer opens.
    url: Option<String>,
    secret: Option<String>,
    event: String,
    text: String,
    data: Value,
    attempts: i64,
}

/// An event of the whole environment (an upgrade), fired into every system's hooks.
pub fn fire_everywhere(app: &crate::App, event: &str, text: &str, data: Value) {
    for sys in app.systems() {
        fire(&sys.conn(), event, text, data.clone());
    }
}

/// Sends what waits in every system (`deliver_in`); returns how many were tried.
pub async fn deliver_due(app: &Shared) -> usize {
    let mut n = 0;
    for sys in app.systems() {
        n += deliver_in(app, &sys).await;
    }
    n
}

/// Sends the oldest waiting message of every destination of system `sys`, when its time has come; returns how many
/// were tried. One that fails waits a minute, then five, and is dropped after the third try; those behind it wait
/// their turn.
async fn deliver_in(app: &Shared, sys: &Arc<System>) -> usize {
    let (a, s) = (app.clone(), sys.clone());
    let read = tokio::task::spawn_blocking(move || {
        let admin = a.admin_address().unwrap_or_else(|| a.origin.clone());
        // Looked for on a reader, every few seconds: a round with nothing to send takes no writer, and so does
        // not count as a write here (`Cache::wrote`), after which every open change stream and the page cache
        // would look at the database again.
        let conn = s.read();
        let due: Vec<Due> = conn
            .prepare(
                "SELECT o.id, o.hook_id, h.kind, h.url, h.secret, o.event, o.text, o.data, o.attempts, h.url_sealed, h.secret_sealed FROM hook_outbox o JOIN hooks h ON h.id = o.hook_id
                 WHERE o.id IN (SELECT MIN(id) FROM hook_outbox GROUP BY hook_id) AND o.next_at <= datetime('now')",
            )
            .and_then(|mut st| {
                let rows = st.query_map([], |r| {
                    let (url, secret) = opened(r.get(3)?, r.get(4)?, r.get(9)?, r.get(10)?);
                    Ok(Due { id: r.get(0)?, hook: r.get(1)?, kind: r.get(2)?, url, secret, event: r.get(5)?, text: r.get(6)?,
                        data: serde_json::from_str(&r.get::<_, String>(7)?).unwrap_or(Value::Null), attempts: r.get(8)? })
                })?;
                rows.collect()
            })
            .unwrap_or_default();
        let site = a.name(&conn, false);
        // Given back before the writer is asked for: where there are no readers this is the writer.
        drop(conn);
        if due.is_empty() {
            return (site, admin, due);
        }
        // Each is taken before it is sent, by putting its time off: of two servers on one database that found the
        // same message, only the one that moved it sends it. One taken and never sent (the server stopped) is due
        // again after the minute.
        let conn = s.conn();
        let taken = |d: &Due| matches!(conn.execute("UPDATE hook_outbox SET next_at = datetime('now', '+1 minutes') WHERE id = ?1 AND next_at <= datetime('now')", [d.id]), Ok(1));
        let due = due.into_iter().filter(taken).collect();
        (site, admin, due)
    });
    let Ok((site, admin, due)) = read.await else { return 0 };
    if due.is_empty() {
        return 0;
    }
    let sending = due.iter().map(|d| {
        let text = match link(&d.event, &d.data) {
            Some(path) => format!("{}\n{admin}{path}", d.text),
            None => d.text.clone(),
        };
        let (site, now) = (&site, now());
        async move {
            let url = d.url.as_deref().ok_or_else(lost)?;
            post(&d.kind, url, message(url, d.secret.as_deref(), site, &d.event, &text, &d.data, now)).await
        }
    });
    let sent = futures_util::future::join_all(sending).await;
    let (s, n) = (sys.clone(), due.len());
    let _ = tokio::task::spawn_blocking(move || {
        let conn = s.conn();
        for (d, sent) in due.iter().zip(&sent) {
            let _ = match sent {
                Err(_) if d.attempts + 1 < TRIES => conn.execute(
                    "UPDATE hook_outbox SET attempts = attempts + 1, next_at = datetime('now', ?2) WHERE id = ?1",
                    params![d.id, if d.attempts == 0 { "+1 minutes" } else { "+5 minutes" }],
                ),
                _ => conn.execute("DELETE FROM hook_outbox WHERE id = ?1", [d.id]),
            };
            mark(&conn, d.hook, sent);
        }
    })
    .await;
    n
}

/// Send a test: one message to one destination of system `sys`, now.
pub async fn test(app: &Shared, sys: &Arc<System>, id: i64) -> Result<(), String> {
    let (a, s) = (app.clone(), sys.clone());
    let read = tokio::task::spawn_blocking(move || {
        let conn = s.conn();
        let row = conn.query_row("SELECT kind, url, secret, url_sealed, secret_sealed FROM hooks WHERE id = ?1", [id], |r| Ok((r.get::<_, String>(0)?, opened(r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))));
        row.map(|r| (r, a.name(&conn, false))).map_err(|_| "没有这个去处，可能已经删掉了。".to_string())
    });
    let ((kind, (url, secret)), site) = read.await.map_err(|e| e.to_string())??;
    let sent = match url {
        Some(url) => post(&kind, &url, message(&url, secret.as_deref(), &site, "test", "这是一条测试消息：通知已经接通。", &json!({}), now())).await,
        None => Err(lost()),
    };
    let (s, kept) = (sys.clone(), sent.clone());
    let _ = tokio::task::spawn_blocking(move || mark(&s.conn(), id, &kept)).await;
    sent
}

/// The server's own round: sends what waits, for as long as it runs.
pub async fn run(app: Shared) {
    let mut tick = tokio::time::interval(ROUND);
    loop {
        tick.tick().await;
        deliver_due(&app).await;
    }
}

/// The settings page's part: system `sys`'s destinations and the events to choose from.
pub fn section(sys: &System) -> Value {
    json!({ "list": list(&sys.conn()), "events": EVENTS.map(|(k, name)| json!({ "key": k, "name": name, "on": matches!(k, "submit" | "publish" | "timer" | "publish_request" | "routine" | "upgrade") })) })
}

#[cfg(test)]
mod tests {
    use super::judge;

    #[test]
    fn a_robot_that_answers_200_can_still_have_said_no() {
        assert!(judge("feishu", 200, r#"{"code":0,"msg":"success","data":{}}"#).is_ok());
        assert!(judge("feishu", 200, r#"{"StatusCode":0,"StatusMessage":"success"}"#).is_ok());
        assert!(judge("feishu", 200, r#"{"code":19021,"msg":"sign match fail or timestamp is not within one hour from current time"}"#).unwrap_err().contains("sign match fail"));
        assert!(judge("wecom", 200, r#"{"errcode":0,"errmsg":"ok"}"#).is_ok());
        assert!(judge("wecom", 200, r#"{"errcode":93000,"errmsg":"invalid webhook url"}"#).unwrap_err().contains("93000"));
        assert!(judge("wecom", 200, "<html>").is_err(), "not the robot's answer at all");
        assert!(judge("dingtalk", 200, r#"{"errcode":0,"errmsg":"ok"}"#).is_ok());
        assert!(judge("dingtalk", 200, r#"{"errcode":"0","errmsg":"ok"}"#).is_ok());
        assert!(judge("dingtalk", 200, r#"{"errcode":310000,"errmsg":"sign not match"}"#).unwrap_err().contains("钉钉"));
        assert!(judge("telegram", 200, r#"{"ok":true,"result":{}}"#).is_ok());
        assert!(judge("bark", 200, r#"{"code":200,"message":"success"}"#).is_ok());
        assert!(judge("bark", 200, r#"{"code":400,"message":"failed"}"#).is_err());
        assert!(judge("serverchan", 200, r#"{"code":0,"message":""}"#).is_ok());
        assert!(judge("pushplus", 200, r#"{"code":900,"msg":"token 不正确"}"#).is_err());
        assert!(judge("slack", 200, "ok").is_ok());
        assert!(judge("discord", 204, "").is_ok());
        assert!(judge("custom", 204, "").is_ok());
        assert!(judge("custom", 500, "boom").unwrap_err().contains("500"));
    }
}
