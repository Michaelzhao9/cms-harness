//! WeChat, through Tencent's iLink Bot API: the interface Tencent publishes for agents (its own client is the npm
//! package `@tencent-weixin/openclaw-weixin`, whose protocol document this follows). Scanning a QR code binds a
//! bot identity of its own (`…@im.bot`), not the scanner's WeChat account: the person messages that bot, and it
//! may answer within a day of their last message. Nothing here is a private or reverse-engineered protocol.
//!
//! Signing in: ask for a QR code, show `Login::show` as a QR code, then `Login::poll` until it is confirmed (the
//! phone may ask for digits on the way). After that: `updates` is the long poll, `send` answers, `download`
//! fetches and decrypts a picture or file the person sent.

use super::Fault;
use aes::cipher::{generic_array::GenericArray, BlockDecrypt, KeyInit};
use base64::Engine;
use serde_json::{json, Value};
use std::time::Duration;

/// The version of Tencent's client whose behaviour this follows. The service reads the first three numbers of
/// `channel_version` as the protocol's generation, and asks other hosts to put their own name after them.
const FOLLOWS: (u32, u32, u32) = (2, 4, 10);
/// A request the service holds open comes back within this long, so wait a little longer.
const LONG_POLL: Duration = Duration::from_secs(35);
/// A QR code that ran out is replaced this many times before the person is asked to start again.
const REFRESHES: u32 = 3;
/// The most a file sent in may be, as for a file attached in the admin.
const MAX_DOWNLOAD: usize = crate::media::MAX_BYTES;
/// One message's text: the service cuts longer ones.
pub const MAX_TEXT: usize = 2000;

/// The service. `HC_WEIXIN_API` points it elsewhere, for the tests.
fn api() -> String {
    std::env::var("HC_WEIXIN_API").unwrap_or_else(|_| "https://ilinkai.weixin.qq.com".into())
}

/// Where media is kept. `HC_WEIXIN_CDN` points it elsewhere, for the tests.
fn cdn() -> String {
    std::env::var("HC_WEIXIN_CDN").unwrap_or_else(|_| "https://novac2c.cdn.weixin.qq.com/c2c".into())
}

/// Whether an address the service handed back is one of Tencent's (or the stand-in a test points at): a base
/// address, a redirect or a media link from anywhere else is not followed, whatever the answer says.
fn trusted(url: &str) -> bool {
    let Ok(u) = reqwest::Url::parse(url) else { return false };
    let ours = |base: String| reqwest::Url::parse(&base).is_ok_and(|b| b.origin() == u.origin());
    if ours(api()) || ours(cdn()) {
        return true;
    }
    let host = u.host_str().unwrap_or_default();
    u.scheme() == "https" && ["weixin.qq.com", "wx.qq.com", "qlogo.cn", "qpic.cn"].iter().any(|d| host == *d || host.ends_with(&format!(".{d}")))
}

fn http(timeout: Duration) -> reqwest::Client {
    // Nothing is followed elsewhere: a redirect would carry the bot's token along.
    reqwest::Client::builder().timeout(timeout).redirect(reqwest::redirect::Policy::none()).build().expect("http client")
}

/// The headers every call carries: which app this is and which client version it behaves as.
fn app(req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
    let (a, b, c) = FOLLOWS;
    req.header("iLink-App-Id", "bot").header("iLink-App-ClientVersion", ((a << 16) | (b << 8) | c).to_string())
}

/// A JSON POST as the service wants it: the app headers, a random number in `X-WECHAT-UIN`, and the bot's token
/// once there is one.
fn post(url: &str, token: Option<&str>, timeout: Duration) -> reqwest::RequestBuilder {
    use rand::RngCore;
    let uin = base64::engine::general_purpose::STANDARD.encode(rand::rngs::OsRng.next_u32().to_string());
    let req = app(http(timeout).post(url)).header("AuthorizationType", "ilink_bot_token").header("X-WECHAT-UIN", uin);
    match token {
        Some(t) => req.bearer_auth(t),
        None => req,
    }
}

fn base_info() -> Value {
    let (a, b, c) = FOLLOWS;
    json!({ "channel_version": format!("{a}.{b}.{c}/cms-harness-{}", env!("CARGO_PKG_VERSION")), "bot_agent": format!("CMS-Harness/{}", env!("CARGO_PKG_VERSION")) })
}

// ---------- signing in ----------

/// The bot a scan bound, and how to act as it. `token` is a credential: it is kept sealed and never shown.
#[derive(Clone, PartialEq, Eq)]
pub struct Account {
    pub token: String,
    /// The bot's own id (`…@im.bot`): messages from it are its own and are never answered.
    pub bot_id: String,
    /// Where this bot's calls go from now on.
    pub base_url: String,
    /// The WeChat user who scanned: the one person who may talk to the assistant through it.
    pub user_id: String,
}

impl std::fmt::Debug for Account {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Account").field("bot_id", &self.bot_id).field("base_url", &self.base_url).field("user_id", &self.user_id).finish_non_exhaustive()
    }
}

/// A sign-in under way.
pub struct Login {
    /// What to draw as a QR code for the phone to scan. It changes when a code that ran out is replaced.
    pub show: String,
    /// What the service knows this code by.
    code: String,
    /// Where to ask how the scan is going (the service may move a sign-in to another of its hosts).
    host: String,
    /// The digits the phone showed, typed by the person, for the next ask.
    pin: Option<String>,
    refreshed: u32,
}

/// How a sign-in stands.
#[derive(Debug, PartialEq, Eq)]
pub enum Scan {
    /// Nobody has scanned yet (or the service did not answer in time).
    Waiting,
    /// Scanned; the person has yet to confirm on the phone.
    Scanned,
    /// The phone shows digits: ask the person for them and give them to `Login::pin`.
    NeedsDigits,
    /// The code ran out and `show` is a new one to draw.
    NewCode,
    Confirmed(Account),
    /// This bot is bound here already: there is nothing new to keep.
    AlreadyBound,
    /// Too many codes ran out, or too many wrong digits: start again later.
    GaveUp,
}

async fn new_code() -> Result<(String, String), String> {
    let url = format!("{}/ilink/bot/get_bot_qrcode?bot_type=3", api());
    let resp = post(&url, None, Duration::from_secs(20)).json(&json!({ "local_token_list": [] })).send().await.map_err(|e| format!("连不上微信：{}", e.without_url()))?;
    if !resp.status().is_success() {
        return Err(format!("微信没有给出二维码（{}）。", resp.status().as_u16()));
    }
    let v: Value = resp.json().await.map_err(|_| "微信给的二维码读不懂。".to_string())?;
    match (v["qrcode"].as_str(), v["qrcode_img_content"].as_str()) {
        (Some(code), Some(show)) if !code.is_empty() && !show.is_empty() => Ok((code.to_string(), show.to_string())),
        _ => Err("微信没有给出二维码。".into()),
    }
}

impl Login {
    /// Asks the service for a QR code to scan.
    pub async fn start() -> Result<Login, String> {
        let (code, show) = new_code().await?;
        Ok(Login { show, code, host: api(), pin: None, refreshed: 0 })
    }

    /// The digits the person read off their phone.
    pub fn pin(&mut self, digits: &str) {
        self.pin = Some(digits.chars().filter(char::is_ascii_digit).take(12).collect());
    }

    /// Asks once how the scan is going. The service holds the question open for about half a minute, so this is
    /// called again and again with no pause of its own.
    pub async fn poll(&mut self) -> Result<Scan, String> {
        let mut url = reqwest::Url::parse(&format!("{}/ilink/bot/get_qrcode_status", self.host)).map_err(|e| e.to_string())?;
        url.query_pairs_mut().append_pair("qrcode", &self.code);
        if let Some(pin) = &self.pin {
            url.query_pairs_mut().append_pair("verify_code", pin);
        }
        // A failed or slow ask is no news: the person may still be reaching for the phone.
        let Ok(resp) = app(http(LONG_POLL).get(url)).send().await else { return Ok(Scan::Waiting) };
        let Ok(v) = resp.json::<Value>().await else { return Ok(Scan::Waiting) };
        let status = v["status"].as_str().unwrap_or("wait");
        Ok(match status {
            "confirmed" => {
                let field = |k: &str| v[k].as_str().unwrap_or_default().to_string();
                let account = Account { token: field("bot_token"), bot_id: field("ilink_bot_id"), base_url: field("baseurl").trim_end_matches('/').to_string(), user_id: field("ilink_user_id") };
                if account.token.is_empty() || account.user_id.is_empty() || !trusted(&account.base_url) {
                    return Err("微信确认了，但给回来的登录信息不完整，没有连接上。请再试一次。".into());
                }
                Scan::Confirmed(account)
            }
            "scaned" => {
                // Digits that were sent with this ask were taken: they are not sent again.
                self.pin = None;
                Scan::Scanned
            }
            "scaned_but_redirect" => {
                if let Some(host) = v["redirect_host"].as_str().map(|h| format!("https://{h}")).filter(|h| trusted(h)) {
                    self.host = host;
                }
                Scan::Scanned
            }
            "binded_redirect" => Scan::AlreadyBound,
            "expired" | "verify_code_blocked" => {
                self.pin = None;
                self.refreshed += 1;
                if self.refreshed > REFRESHES {
                    return Ok(Scan::GaveUp);
                }
                (self.code, self.show) = new_code().await?;
                self.host = api();
                Scan::NewCode
            }
            // Asked for digits: with digits already sent, those were wrong.
            s if s.contains("need_verifycode") => {
                self.pin = None;
                Scan::NeedsDigits
            }
            _ => Scan::Waiting,
        })
    }
}

// ---------- messages ----------

/// Something a person sent besides words, still on the service's side until `download`.
#[derive(Debug, Clone, PartialEq)]
pub struct Sent {
    pub kind: Kind,
    /// The name it came with, when it has one.
    pub name: Option<String>,
    /// What the service made of a voice message's words, when it did.
    pub transcript: Option<String>,
    /// Where it is (`None`: the service gave no way to fetch it) and the key that opens it.
    url: Option<String>,
    key: Option<[u8; 16]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Picture,
    File,
    Voice,
    Video,
}

/// One message from a person.
#[derive(Debug, Clone, PartialEq)]
pub struct Update {
    /// The service's own id for it: the same message sent again carries the same one.
    pub id: String,
    pub from: String,
    /// What an answer must carry back so the service knows which conversation it belongs to.
    pub context: String,
    pub text: String,
    pub in_group: bool,
    pub sent: Vec<Sent>,
}

/// What a long poll came back with.
#[derive(Debug, Default)]
pub struct Polled {
    pub updates: Vec<Update>,
    /// Where the next poll starts from, when the service moved it. Kept across restarts.
    pub cursor: Option<String>,
    /// How long the service says it will hold the next poll open.
    pub hold: Option<Duration>,
}

/// The key that opens a piece of media: 16 raw bytes, or 32 hex characters that say them, in base64.
fn media_key(b64: &str) -> Option<[u8; 16]> {
    let raw = base64::engine::general_purpose::STANDARD.decode(b64.trim()).ok()?;
    let bytes = if raw.len() == 32 { hex::decode(&raw).ok()? } else { raw };
    bytes.try_into().ok()
}

fn media(item: &Value, own_key: Option<&str>) -> (Option<String>, Option<[u8; 16]>) {
    let m = &item["media"];
    let url = m["full_url"].as_str().filter(|u| !u.is_empty()).map(str::to_string).or_else(|| {
        let param = m["encrypt_query_param"].as_str().filter(|p| !p.is_empty())?;
        reqwest::Url::parse_with_params(&format!("{}/download", cdn()), &[("encrypted_query_param", param)]).ok().map(Into::into)
    });
    let key = own_key.and_then(|k| hex::decode(k).ok()).and_then(|k| k.try_into().ok()).or_else(|| m["aes_key"].as_str().and_then(media_key));
    (url.filter(|u| trusted(u)), key)
}

fn update(account: &Account, m: &Value) -> Option<Update> {
    let from = m["from_user_id"].as_str().unwrap_or_default();
    // Only what a person sent: not the bot's own messages coming back, not an answer still being written.
    if m["message_type"].as_i64() != Some(1) || from.is_empty() || from == account.bot_id {
        return None;
    }
    let mut text = String::new();
    let mut sent = vec![];
    for item in m["item_list"].as_array().into_iter().flatten() {
        match item["type"].as_i64() {
            Some(1) => text.push_str(item["text_item"]["text"].as_str().unwrap_or_default()),
            Some(2) => {
                let (url, key) = media(&item["image_item"], item["image_item"]["aeskey"].as_str());
                sent.push(Sent { kind: Kind::Picture, name: None, transcript: None, url, key });
            }
            Some(3) => {
                let (url, key) = media(&item["voice_item"], None);
                let transcript = item["voice_item"]["text"].as_str().filter(|t| !t.trim().is_empty()).map(str::to_string);
                sent.push(Sent { kind: Kind::Voice, name: None, transcript, url, key });
            }
            Some(4) => {
                let (url, key) = media(&item["file_item"], None);
                sent.push(Sent { kind: Kind::File, name: item["file_item"]["file_name"].as_str().map(str::to_string), transcript: None, url, key });
            }
            Some(5) => {
                let (url, key) = media(&item["video_item"], None);
                sent.push(Sent { kind: Kind::Video, name: None, transcript: None, url, key });
            }
            _ => {}
        }
    }
    let id = match &m["message_id"] {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    Some(Update { id, from: from.to_string(), context: m["context_token"].as_str().unwrap_or_default().to_string(), text, in_group: m["group_id"].as_str().is_some_and(|g| !g.is_empty()), sent })
}

/// What a call's answer says went wrong, if anything: the service puts it in `ret` or `errcode`.
fn fault(v: &Value) -> Option<Fault> {
    let code = [&v["ret"], &v["errcode"]].into_iter().filter_map(Value::as_i64).find(|c| *c != 0)?;
    let said = v["errmsg"].as_str().unwrap_or_default();
    Some(match code {
        -14 => Fault::SignedOut,
        // The same number is also how a session gone stale shows, with these words.
        -2 if said == "unknown error" || said == "prepare failed" => Fault::SignedOut,
        -2 => Fault::Slow(30),
        _ => Fault::Other(format!("微信没有接受（{code}{}{said}）。", if said.is_empty() { "" } else { "：" })),
    })
}

/// What the service answered, or what it says went wrong.
async fn answer(resp: reqwest::Response) -> Result<Value, Fault> {
    if !resp.status().is_success() {
        return Err(Fault::Other(format!("微信没有接受（{}）。", resp.status().as_u16())));
    }
    let v: Value = resp.json().await.map_err(|_| Fault::Other("微信的回答读不懂。".into()))?;
    fault(&v).map_or(Ok(v), Err)
}

fn ask(account: &Account, path: &str, mut body: Value, timeout: Duration) -> reqwest::RequestBuilder {
    body["base_info"] = base_info();
    post(&format!("{}{path}", account.base_url), Some(&account.token), timeout).json(&body)
}

async fn call(account: &Account, path: &str, body: Value, timeout: Duration) -> Result<Value, Fault> {
    answer(ask(account, path, body, timeout).send().await.map_err(Fault::net)?).await
}

/// Waits for messages: the service holds the question until one arrives or its time is up. `cursor` is where
/// the last poll left off (empty the first time); `hold` is what the last poll said it would wait.
pub async fn updates(account: &Account, cursor: &str, hold: Option<Duration>) -> Result<Polled, Fault> {
    let wait = hold.unwrap_or(LONG_POLL) + Duration::from_secs(5);
    let v = match ask(account, "/ilink/bot/getupdates", json!({ "get_updates_buf": cursor }), wait).send().await {
        Ok(resp) => answer(resp).await?,
        // Nothing came within the time: no news, not a failure.
        Err(e) if e.is_timeout() => return Ok(Polled::default()),
        Err(e) => return Err(Fault::net(e)),
    };
    Ok(Polled {
        updates: v["msgs"].as_array().into_iter().flatten().filter_map(|m| update(account, m)).collect(),
        cursor: v["get_updates_buf"].as_str().filter(|c| !c.is_empty()).map(str::to_string),
        hold: v["longpolling_timeout_ms"].as_u64().map(Duration::from_millis),
    })
}

/// Sends `text` to `to` as one message. `context` is the token of that person's latest message; the caller cuts
/// longer text with `super::split(text, MAX_TEXT)`.
pub async fn send(account: &Account, to: &str, context: &str, text: &str) -> Result<(), Fault> {
    let mut msg = json!({
        "from_user_id": "", "to_user_id": to, "client_id": format!("hc-{}", crate::auth::random_hex()),
        "message_type": 2, "message_state": 2, "item_list": [{ "type": 1, "text_item": { "text": text } }],
    });
    if !context.is_empty() {
        msg["context_token"] = json!(context);
    }
    call(account, "/ilink/bot/sendmessage", json!({ "msg": msg }), Duration::from_secs(20)).await.map(|_| ())
}

/// Shows "typing" to `to`, or takes it away. A nicety: whether it worked is not reported.
pub async fn typing(account: &Account, to: &str, context: &str, on: bool) {
    let Ok(config) = call(account, "/ilink/bot/getconfig", json!({ "ilink_user_id": to, "context_token": context }), Duration::from_secs(10)).await else { return };
    let Some(ticket) = config["typing_ticket"].as_str() else { return };
    let _ = call(account, "/ilink/bot/sendtyping", json!({ "ilink_user_id": to, "typing_ticket": ticket, "status": if on { 1 } else { 2 } }), Duration::from_secs(10)).await;
}

/// AES-128-ECB with PKCS#7 padding, as the service keeps media.
fn decrypt(key: &[u8; 16], data: &[u8]) -> Result<Vec<u8>, String> {
    let bad = || "这个文件解不开。".to_string();
    if data.is_empty() || !data.len().is_multiple_of(16) {
        return Err(bad());
    }
    let cipher = aes::Aes128::new(GenericArray::from_slice(key));
    let mut out = data.to_vec();
    out.as_chunks_mut::<16>().0.iter_mut().for_each(|block| cipher.decrypt_block(GenericArray::from_mut_slice(block)));
    let pad = *out.last().ok_or_else(bad)? as usize;
    if pad == 0 || pad > 16 || out[out.len() - pad..].iter().any(|b| *b as usize != pad) {
        return Err(bad());
    }
    out.truncate(out.len() - pad);
    Ok(out)
}

/// Fetches what a person sent and opens it. A picture may come with no key, as it is; anything else without one
/// cannot be read.
pub async fn download(sent: &Sent) -> Result<Vec<u8>, String> {
    let url = sent.url.as_deref().ok_or("微信没有给出这个文件的地址。")?;
    let mut resp = http(Duration::from_secs(60)).get(url).send().await.map_err(|e| format!("取不到这个文件：{}", e.without_url()))?;
    if !resp.status().is_success() {
        return Err(format!("取不到这个文件（{}）。", resp.status().as_u16()));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| format!("取这个文件时断了：{}", e.without_url()))? {
        if bytes.len() + chunk.len() > MAX_DOWNLOAD + 16 {
            return Err(format!("这个文件太大：最多 {} MB。", MAX_DOWNLOAD >> 20));
        }
        bytes.extend_from_slice(&chunk);
    }
    match (&sent.key, sent.kind) {
        (Some(key), _) => decrypt(key, &bytes),
        (None, Kind::Picture) => Ok(bytes),
        (None, _) => Err("这个文件没有带钥匙，读不了。".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes::cipher::BlockEncrypt;

    fn encrypt(key: &[u8; 16], plain: &[u8]) -> Vec<u8> {
        let pad = 16 - plain.len() % 16;
        let mut out = plain.to_vec();
        out.extend(std::iter::repeat_n(pad as u8, pad));
        let cipher = aes::Aes128::new(GenericArray::from_slice(key));
        out.as_chunks_mut::<16>().0.iter_mut().for_each(|b| cipher.encrypt_block(GenericArray::from_mut_slice(b)));
        out
    }

    #[test]
    fn media_is_opened_with_its_key_and_only_when_whole() {
        let key = *b"0123456789abcdef";
        for plain in [&b"hello"[..], &[7u8; 16], &[1u8; 33], b""] {
            assert_eq!(decrypt(&key, &encrypt(&key, plain)).unwrap(), plain);
        }
        let sealed = encrypt(&key, b"a picture");
        assert!(decrypt(b"fedcba9876543210", &sealed).is_err(), "another key opens nothing");
        assert!(decrypt(&key, &sealed[..15]).is_err() && decrypt(&key, b"").is_err(), "cut short");
    }

    #[test]
    fn a_key_comes_as_raw_bytes_or_as_hex_in_base64() {
        let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
        assert_eq!(media_key(&b64(b"0123456789abcdef")), Some(*b"0123456789abcdef"));
        assert_eq!(media_key(&b64(b"30313233343536373839616263646566")), Some(*b"0123456789abcdef"));
        assert_eq!(media_key(&b64(b"short")), None);
        assert_eq!(media_key("not base64!"), None);
    }

    #[test]
    fn only_tencents_own_addresses_are_followed() {
        for yes in ["https://ilinkai.weixin.qq.com", "https://novac2c.cdn.weixin.qq.com/c2c/download?x=1", "https://szilink.weixin.qq.com", "https://wx.qlogo.cn/a.jpg", "https://mmbiz.qpic.cn/x"] {
            assert!(trusted(yes), "{yes}");
        }
        for no in ["http://ilinkai.weixin.qq.com", "https://weixin.qq.com.evil.example", "https://evil.example/weixin.qq.com", "https://127.0.0.1/x", "file:///etc/passwd", "nonsense"] {
            assert!(!trusted(no), "{no}");
        }
    }

    #[test]
    fn what_went_wrong_is_read_from_either_field() {
        assert_eq!(fault(&json!({ "ret": 0 })), None);
        assert_eq!(fault(&json!({ "msgs": [] })), None);
        assert_eq!(fault(&json!({ "ret": -14 })), Some(Fault::SignedOut));
        assert_eq!(fault(&json!({ "ret": 0, "errcode": -14 })), Some(Fault::SignedOut));
        assert_eq!(fault(&json!({ "ret": -2, "errmsg": "freq limit" })), Some(Fault::Slow(30)));
        assert_eq!(fault(&json!({ "ret": -2, "errmsg": "unknown error" })), Some(Fault::SignedOut), "a stale session, said as a limit");
        assert!(matches!(fault(&json!({ "ret": 7, "errmsg": "bad" })), Some(Fault::Other(e)) if e.contains("bad")));
    }
}
