//! Telegram, through its Bot API by long polling: the owner makes a bot with @BotFather and gives its token
//! once; from then on `updates` waits for messages and `send` answers. A bot cannot write to a person first, so
//! pairing starts with the person opening a link that makes them send `/start <secret>`.
//!
//! The token is part of every address this module calls, so nothing here ever reports an address: every error
//! is reported without it.

use super::Fault;
use serde_json::{json, Value};
use std::time::Duration;

/// One message's text, after formatting is read: the service refuses longer ones.
pub const MAX_TEXT: usize = 4096;
/// How long the service holds a poll open when nothing arrives.
const HOLD: u64 = 50;
/// The largest file a bot may fetch.
const MAX_DOWNLOAD: usize = 20 << 20;

/// The service. `HC_TELEGRAM_API` points it elsewhere, for the tests.
fn api() -> String {
    std::env::var("HC_TELEGRAM_API").unwrap_or_else(|_| "https://api.telegram.org".into())
}

fn http(timeout: Duration) -> reqwest::Client {
    reqwest::Client::builder().timeout(timeout).redirect(reqwest::redirect::Policy::none()).build().expect("http client")
}

/// Calls one method of the Bot API and gives back its `result`.
async fn call(token: &str, method: &str, body: Value, timeout: Duration) -> Result<Value, Fault> {
    let resp = http(timeout).post(format!("{}/bot{token}/{method}", api())).json(&body).send().await.map_err(Fault::net)?;
    let status = resp.status().as_u16();
    let v: Value = resp.json().await.map_err(|_| Fault::Other("Telegram 的回答读不懂。".into()))?;
    if v["ok"] == true {
        return Ok(v["result"].clone());
    }
    Err(match (v["error_code"].as_u64().unwrap_or(status as u64), v["parameters"]["retry_after"].as_u64()) {
        // The token was revoked, or never was one.
        (401 | 404, _) => Fault::SignedOut,
        (_, Some(after)) => Fault::Slow(after),
        (429, None) => Fault::Slow(5),
        (code, None) => Fault::Other(format!("Telegram 没有接受（{code}：{}）。", v["description"].as_str().unwrap_or_default())),
    })
}

/// The bot a token belongs to: checks the token and learns the name its pairing link needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bot {
    pub id: i64,
    pub username: String,
    pub name: String,
}

pub async fn me(token: &str) -> Result<Bot, Fault> {
    let v = call(token, "getMe", json!({}), Duration::from_secs(15)).await?;
    let username = v["username"].as_str().unwrap_or_default().to_string();
    if username.is_empty() {
        return Err(Fault::Other("这个口令不是一个机器人的。".into()));
    }
    Ok(Bot { id: v["id"].as_i64().unwrap_or(0), username, name: v["first_name"].as_str().unwrap_or_default().to_string() })
}

/// The link that makes whoever opens it send the bot `/start <secret>`: how a chat is tied to this environment
/// without anyone typing an id.
pub fn pairing_link(bot: &Bot, secret: &str) -> String {
    format!("https://t.me/{}?start={secret}", bot.username)
}

/// A file a person sent, still on the service's side until `download`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sent {
    pub id: String,
    pub name: String,
    pub picture: bool,
}

/// One thing that happened in a chat with the bot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// Words, a caption, or files from a person. `chat` and `from` are equal in a private chat.
    Message { chat: i64, from: i64, private: bool, text: String, sent: Vec<Sent> },
    /// A button under one of the bot's messages was pressed. It shows as busy until `answer`.
    Pressed { id: String, chat: i64, from: i64, data: String },
}

/// One poll's worth: each event with the number that confirms it, and the number the next poll asks from (none
/// when nothing came). Asking from there tells the service the earlier ones arrived. It is one past the highest
/// number that came, heard or not: what is passed over (another bot's message, an anonymous admin's in a group)
/// would otherwise be handed out again at once, poll after poll.
pub async fn poll(token: &str, offset: i64) -> Result<(Vec<(i64, Event)>, Option<i64>), Fault> {
    let body = json!({ "offset": offset, "timeout": HOLD, "allowed_updates": ["message", "callback_query"] });
    let list = call(token, "getUpdates", body, Duration::from_secs(HOLD + 10)).await?;
    let all = || list.as_array().into_iter().flatten();
    let next = all().filter_map(|u| u["update_id"].as_i64()).max().map(|n| n + 1);
    Ok((all().filter_map(|u| Some((u["update_id"].as_i64()?, event(u)?))).collect(), next))
}

/// The events of one poll, without where the next one starts.
pub async fn updates(token: &str, offset: i64) -> Result<Vec<(i64, Event)>, Fault> {
    poll(token, offset).await.map(|(events, _)| events)
}

fn event(u: &Value) -> Option<Event> {
    if let Some(q) = u.get("callback_query") {
        return Some(Event::Pressed {
            id: q["id"].as_str()?.to_string(),
            chat: q["message"]["chat"]["id"].as_i64()?,
            from: q["from"]["id"].as_i64()?,
            data: q["data"].as_str().unwrap_or_default().to_string(),
        });
    }
    let m = u.get("message")?;
    // A bot's own messages and other bots are not people.
    if m["from"]["is_bot"] == true {
        return None;
    }
    let mut sent = vec![];
    // A picture comes in several sizes, smallest first: the last is the one sent.
    if let Some(photo) = m["photo"].as_array().and_then(|sizes| sizes.last()) {
        sent.push(Sent { id: photo["file_id"].as_str()?.to_string(), name: "photo.jpg".into(), picture: true });
    }
    for (key, fallback) in [("document", "file"), ("voice", "voice.ogg"), ("audio", "audio"), ("video", "video.mp4")] {
        if let Some(id) = m[key]["file_id"].as_str() {
            sent.push(Sent { id: id.to_string(), name: m[key]["file_name"].as_str().unwrap_or(fallback).to_string(), picture: false });
        }
    }
    Some(Event::Message {
        chat: m["chat"]["id"].as_i64()?,
        from: m["from"]["id"].as_i64()?,
        private: m["chat"]["type"] == "private",
        text: m["text"].as_str().or(m["caption"].as_str()).unwrap_or_default().to_string(),
        sent,
    })
}

/// `text` with the three characters Telegram's HTML mode reads as markup made plain: what the assistant wrote
/// is shown as written, never interpreted.
pub fn plain(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Sends `html` (text already through `plain`, with any markup of ours around it) to a chat, with a row of
/// buttons under it when `buttons` is not empty: (what it says, what pressing it sends back, at most 64 bytes).
pub async fn send(token: &str, chat: i64, html: &str, buttons: &[(&str, &str)]) -> Result<(), Fault> {
    let mut body = json!({ "chat_id": chat, "text": html, "parse_mode": "HTML", "link_preview_options": { "is_disabled": true } });
    if !buttons.is_empty() {
        let row: Vec<Value> = buttons.iter().map(|(text, data)| json!({ "text": text, "callback_data": data })).collect();
        body["reply_markup"] = json!({ "inline_keyboard": [row] });
    }
    call(token, "sendMessage", body, Duration::from_secs(20)).await.map(|_| ())
}

/// Shows "typing" in a chat for a few seconds. A nicety: whether it worked is not reported.
pub async fn typing(token: &str, chat: i64) {
    let _ = call(token, "sendChatAction", json!({ "chat_id": chat, "action": "typing" }), Duration::from_secs(10)).await;
}

/// Ends the busy mark on a pressed button, with a few words shown to whoever pressed it.
pub async fn answer(token: &str, pressed: &str, text: &str) {
    let _ = call(token, "answerCallbackQuery", json!({ "callback_query_id": pressed, "text": text }), Duration::from_secs(10)).await;
}

/// Sets the bot's menu: (command, what it does).
pub async fn commands(token: &str, list: &[(&str, &str)]) -> Result<(), Fault> {
    let commands: Vec<Value> = list.iter().map(|(c, d)| json!({ "command": c, "description": d })).collect();
    call(token, "setMyCommands", json!({ "commands": commands }), Duration::from_secs(15)).await.map(|_| ())
}

/// Fetches a file a person sent.
pub async fn download(token: &str, sent: &Sent) -> Result<Vec<u8>, Fault> {
    let file = call(token, "getFile", json!({ "file_id": sent.id }), Duration::from_secs(20)).await?;
    let path = file["file_path"].as_str().ok_or_else(|| Fault::Other("Telegram 没有给出这个文件。".into()))?;
    // The path is the service's own, but it goes into an address: nothing that could leave the files folder.
    if path.contains("..") || path.starts_with('/') {
        return Err(Fault::Other("Telegram 给的文件地址不对。".into()));
    }
    let mut resp = http(Duration::from_secs(120)).get(format!("{}/file/bot{token}/{path}", api())).send().await.map_err(Fault::net)?;
    if !resp.status().is_success() {
        return Err(Fault::Other(format!("取不到这个文件（{}）。", resp.status().as_u16())));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(Fault::net)? {
        if bytes.len() + chunk.len() > MAX_DOWNLOAD {
            return Err(Fault::Other(format!("这个文件太大：Telegram 的机器人最多取 {} MB。", MAX_DOWNLOAD >> 20)));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_assistant_wrote_is_never_read_as_markup() {
        assert_eq!(plain("a < b && c > d"), "a &lt; b &amp;&amp; c &gt; d");
        assert_eq!(plain("<b>粗</b> &amp;"), "&lt;b&gt;粗&lt;/b&gt; &amp;amp;");
    }

    #[test]
    fn a_picture_is_its_largest_size_and_bots_are_not_people() {
        let photo = json!({ "message": { "chat": { "id": 5, "type": "private" }, "from": { "id": 5 }, "caption": "看这张",
            "photo": [{ "file_id": "small" }, { "file_id": "big" }] } });
        assert_eq!(event(&photo), Some(Event::Message { chat: 5, from: 5, private: true, text: "看这张".into(), sent: vec![Sent { id: "big".into(), name: "photo.jpg".into(), picture: true }] }));
        let doc = json!({ "message": { "chat": { "id": -9, "type": "group" }, "from": { "id": 5 }, "document": { "file_id": "d1", "file_name": "报价.pdf" } } });
        assert!(matches!(event(&doc), Some(Event::Message { private: false, sent, .. }) if sent[0].name == "报价.pdf" && !sent[0].picture));
        assert_eq!(event(&json!({ "message": { "chat": { "id": 5, "type": "private" }, "from": { "id": 7, "is_bot": true }, "text": "hi" } })), None);
        let pressed = json!({ "callback_query": { "id": "q1", "from": { "id": 5 }, "message": { "chat": { "id": 5 } }, "data": "yes:3" } });
        assert_eq!(event(&pressed), Some(Event::Pressed { id: "q1".into(), chat: 5, from: 5, data: "yes:3".into() }));
        assert_eq!(event(&json!({ "edited_message": {} })), None);
    }
}
