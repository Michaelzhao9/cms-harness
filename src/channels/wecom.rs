//! WeCom (企业微信), as a self-built app that receives messages: WeCom sends each message a member writes to the
//! app to the connection's address, sealed, and answers go out through the app's message API with its access
//! token. WeCom takes those calls only from the servers listed as the app's trusted IPs.
//!
//! How a request is known to be WeCom's: `msg_signature` in its query is the SHA-1 of the app's Token, the
//! timestamp, the nonce and the sealed text, sorted and joined. The sealed text opens with the EncodingAESKey
//! (AES-256-CBC, the key's first 16 bytes as the IV) into 16 random bytes, a length, the message, and the corp's
//! id, which must be ours. WeCom gives no window for the timestamp, so none is kept.

use super::hooked::{self, Answer, Asked, Event, Field, Received};
use super::link::Outgoing;
use super::Fault;
use base64::Engine;
use serde_json::{json, Value};

pub const FIELDS: &[Field] = &[
    Field { name: "corp_id", label: "企业ID", secret: false, optional: false },
    Field { name: "agent_id", label: "AgentId", secret: false, optional: false },
    Field { name: "corp_secret", label: "Secret", secret: true, optional: false },
    Field { name: "token", label: "Token", secret: true, optional: false },
    Field { name: "aes_key", label: "EncodingAESKey", secret: true, optional: false },
];

pub const STEPS: &str = "在企业微信管理后台（work.weixin.qq.com）的「应用管理 → 应用 → 自建」（有的后台写作「应用与小程序」）里点「创建应用」，可见范围里要有你自己。\n\
把「我的企业 → 企业信息」里的「企业ID」，和这个应用页面上的 AgentId、Secret 填在这里。\n\
在应用页面的「接收消息」里点「设置API接收」，Token 和 EncodingAESKey 各点一次「随机获取」，把这两个值也填在这里，先把这里保存好；企业微信那一页先别关。\n\
回到企业微信那一页，URL 填 {url} ，点「保存」（企业微信会当场来问一次这个地址，所以要先保存这里）。\n\
在应用页面最下面的「企业可信IP」里填上这台服务器的公网 IP（不填，企业微信不让这台服务器发消息；填好约一分钟后生效）。\n\
在企业微信的「工作台」里点开这个应用，把配对码发给它。";

/// One message's text: WeCom cuts a text off after 2048 bytes.
const MAX_BYTES: usize = 2048;

/// The service. `HC_WECOM_API` points it elsewhere, for the tests.
fn api() -> String {
    std::env::var("HC_WECOM_API").unwrap_or_else(|_| "https://qyapi.weixin.qq.com".into())
}

fn field<'a>(secret: &'a Value, name: &str) -> &'a str {
    secret[name].as_str().unwrap_or_default()
}

/// The name the app's access token is kept under: each app of a corp has its own.
fn kept(secret: &Value) -> String {
    format!("wecom:{}:{}", field(secret, "corp_id"), field(secret, "agent_id"))
}

/// What WeCom refused with: a number, and a sentence of its own that names no secret (and, for a server it does
/// not trust, says which IP it saw).
fn fault(v: &Value) -> Fault {
    let said = v["errmsg"].as_str().unwrap_or_default();
    match v["errcode"].as_i64() {
        // Not this app's secret, or no such corp.
        Some(40001 | 40013 | 2000002) => Fault::SignedOut,
        Some(45009 | 45033) => Fault::Slow(60),
        // "The system is busy."
        Some(-1) => Fault::Slow(5),
        Some(60020) => Fault::Other(format!("企业微信不认这台服务器的 IP：请把它填进应用页面最下面的「企业可信IP」，约一分钟后生效（企业微信的原话：{said}）。")),
        Some(81013 | 60011 | 40003) => Fault::Other("企业微信说发不到这个人：请检查应用的「可见范围」里有没有他。".into()),
        Some(40056 | 301002) => Fault::Other("企业微信不认这个 AgentId：请检查是不是从这个应用的页面上复制的。".into()),
        _ => Fault::Other(format!("企业微信没有接受（{}：{said}）。", v["errcode"])),
    }
}

/// The app's access token, good for two hours and kept until then.
async fn access_token(secret: &Value) -> Result<String, Fault> {
    let (corp, corp_secret) = (field(secret, "corp_id").to_string(), field(secret, "corp_secret").to_string());
    hooked::token(&kept(secret), || async move {
        let (_, v) = hooked::ask(hooked::http().get(format!("{}/cgi-bin/gettoken", api())).query(&[("corpid", corp), ("corpsecret", corp_secret)])).await?;
        match (v["errcode"].as_i64(), v["access_token"].as_str()) {
            (Some(0), Some(t)) => Ok((t.to_string(), v["expires_in"].as_u64().unwrap_or(7200))),
            _ => Err(fault(&v)),
        }
    })
    .await
}

pub async fn check(secret: &Value) -> Result<Value, String> {
    // What is wrong on its face is said before WeCom is asked: later it would only show as messages never heard.
    if aes_key(field(secret, "aes_key")).is_none() {
        return Err("EncodingAESKey 应该是 43 个字母和数字：请检查是不是完整复制的。".into());
    }
    if field(secret, "agent_id").parse::<i64>().is_err() {
        return Err("AgentId 应该是一串数字：请检查是不是从应用页面上复制的。".into());
    }
    hooked::forget_token(&kept(secret));
    match access_token(secret).await {
        Ok(_) => Ok(json!({})),
        Err(Fault::SignedOut) => Err("企业微信不认这组企业ID 和 Secret：请检查企业ID 是不是「我的企业 → 企业信息」里的那个，Secret 是不是这个应用自己的。".into()),
        Err(Fault::Slow(_)) => Err("企业微信说问得太频繁了，请过一会儿再试。".into()),
        Err(Fault::Other(e)) => Err(e),
    }
}

/// The key an EncodingAESKey stands for: 43 characters of Base64 for 32 bytes. The last character carries two
/// bits more than the bytes need, and WeCom does not keep them at zero.
fn aes_key(encoded: &str) -> Option<[u8; 32]> {
    use base64::engine::{GeneralPurpose, GeneralPurposeConfig};
    let lenient = GeneralPurpose::new(&base64::alphabet::STANDARD, GeneralPurposeConfig::new().with_decode_allow_trailing_bits(true));
    lenient.decode(format!("{encoded}=")).ok()?.try_into().ok()
}

/// What WeCom signs a request with: the four values sorted as text, joined, and hashed.
fn signature(token: &str, timestamp: &str, nonce: &str, sealed: &str) -> String {
    let mut parts = [token, timestamp, nonce, sealed];
    parts.sort_unstable();
    hex::encode(hooked::sha1(parts.concat().as_bytes()))
}

/// What a sealed text holds, when it opens with the app's key and is addressed to this corp.
fn open(secret: &Value, sealed: &str) -> Option<String> {
    let key = aes_key(field(secret, "aes_key"))?;
    let iv: [u8; 16] = key[..16].try_into().ok()?;
    let plain = hooked::cbc_open(&key, &iv, &base64::engine::general_purpose::STANDARD.decode(sealed).ok()?)?;
    // Sixteen random bytes, the message's length, the message, and whose it is.
    let (length, rest) = plain.get(16..)?.split_first_chunk::<4>()?;
    let (message, corp) = rest.split_at_checked(u32::from_be_bytes(*length) as usize)?;
    if !hooked::same(corp, field(secret, "corp_id").as_bytes()) {
        return None;
    }
    String::from_utf8(message.to_vec()).ok()
}

/// The elements inside the `<xml>` WeCom sends, in order, each with its text: `<Name><![CDATA[text]]></Name>` or
/// `<Name>text</Name>`. Walked from the start and never searched: a message's own words may look like an element.
fn elements(xml: &str) -> Option<Vec<(&str, String)>> {
    let mut rest = xml.trim().strip_prefix("<xml>")?.strip_suffix("</xml>")?;
    let mut found = vec![];
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            return Some(found);
        }
        let (name, after) = rest.strip_prefix('<')?.split_once('>')?;
        rest = after;
        let mut text = String::new();
        while let Some(marked) = rest.strip_prefix("<![CDATA[") {
            let (inside, after) = marked.split_once("]]>")?;
            text.push_str(inside);
            rest = after;
        }
        let (plain, after) = rest.split_once(&format!("</{name}>"))?;
        text.push_str(plain);
        rest = after;
        found.push((name, text));
    }
}

/// The first element of that name: one that comes again later was written by whoever wrote the message.
fn first<'a>(found: &'a [(&str, String)], name: &str) -> &'a str {
    found.iter().find(|(n, _)| *n == name).map(|(_, text)| text.as_str()).unwrap_or_default()
}

/// A message made longer ago than this is not heard.
const FRESH: i64 = 15 * 60;

pub fn receive(secret: &Value, asked: &Asked) -> Result<Received, u16> {
    let param = |name: &str| asked.param(name).unwrap_or_default();
    // WeCom checks the address by sending it a sealed word in the query; a message's sealed text is in the body.
    let checking = asked.method == "GET";
    let sealed = if checking {
        // Base64 has no spaces: one here was a `+` that the query's decoding took for a space.
        param("echostr").replace(' ', "+")
    } else {
        elements(std::str::from_utf8(asked.body).map_err(|_| 400u16)?).map(|found| first(&found, "Encrypt").to_string()).ok_or(400u16)?
    };
    let token = field(secret, "token");
    if token.is_empty() || !hooked::same(signature(token, &param("timestamp"), &param("nonce"), &sealed).as_bytes(), param("msg_signature").as_bytes()) {
        return Err(401);
    }
    let plain = open(secret, &sealed).ok_or(401u16)?;
    if checking {
        // Said back as it is, with nothing around it.
        return Ok(Received::only(Answer::text(plain)));
    }
    let found = elements(&plain).ok_or(400u16)?;
    let kind = first(&found, "MsgType");
    // Opening the app, following it, a menu: things that happen, not things said.
    if kind.is_empty() || kind == "event" {
        return Ok(Received::only(Answer::ok()));
    }
    // WeCom signs no time on a request: the message's own time, inside what was sealed, is what there is. One
    // made long ago is not heard (an old request sent again, once the server has forgotten its id).
    if !first(&found, "CreateTime").parse::<i64>().is_ok_and(|t| hooked::fresh(t, FRESH)) {
        return Ok(Received::only(Answer::ok()));
    }
    let mut event = Event {
        id: first(&found, "MsgId").to_string(),
        // The member's UserID, which the message API writes to.
        from: first(&found, "FromUserName").to_string(),
        // Always: a member writes to an app alone, and nothing said in a group reaches an app.
        private: true,
        ..Default::default()
    };
    match kind {
        "text" => event.text = first(&found, "Content").to_string(),
        "image" => event.unread.push("一张图片（企业微信里发来的图片这里还读不了）".into()),
        "voice" => event.unread.push("一段语音（企业微信里发来的语音这里还读不了）".into()),
        "video" => event.unread.push("一段视频（企业微信里发来的视频这里还读不了）".into()),
        "location" => event.unread.push("一个位置（企业微信里发来的位置这里还读不了）".into()),
        "link" => event.unread.push("一个链接（企业微信里发来的链接这里还读不了）".into()),
        other => event.unread.push(format!("一条不是文字的消息（{other}，这里还读不了）")),
    }
    // An empty answer: WeCom asks for nothing more, and does not send the message again.
    Ok(Received { answer: Answer::ok(), events: vec![event] })
}

/// `text` in pieces WeCom takes whole. By characters first, at the count that fits when they are Chinese (three
/// bytes each); a piece still too long in bytes (an emoji takes four) is cut again at a count that always fits.
fn pieces(text: &str) -> Vec<String> {
    super::split(text, MAX_BYTES / 3).into_iter().flat_map(|piece| if piece.len() > MAX_BYTES { super::split(&piece, MAX_BYTES / 4) } else { vec![piece] }).collect()
}

pub async fn send(secret: &Value, to: &str, _context: &Value, out: &Outgoing) -> Result<(), Fault> {
    let agent = field(secret, "agent_id").parse::<i64>().map_err(|_| Fault::Other("AgentId 应该是一串数字。".into()))?;
    for piece in pieces(&out.text) {
        let body = json!({ "touser": to, "msgtype": "text", "agentid": agent, "text": { "content": piece } });
        for last in [false, true] {
            let token = access_token(secret).await?;
            let (_, v) = hooked::ask(hooked::http().post(format!("{}/cgi-bin/message/send", api())).query(&[("access_token", token)]).json(&body)).await?;
            match v["errcode"].as_i64() {
                Some(0) => break,
                // The token ran out early, or WeCom took it back: once more with a new one.
                Some(40014 | 42001) if !last => hooked::forget_token(&kept(secret)),
                _ => return Err(fault(&v)),
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderMap;
    use std::sync::{Arc, Mutex};

    /// The worked example on WeCom's own page about sealing (developer.work.weixin.qq.com/document/path/90968).
    const CORP: &str = "wx5823bf96d3bd56c7";
    const TOKEN: &str = "QDG6eK";
    const AES_KEY: &str = "jWmYm7qr5nMoAUwZRjGtBxmz3KA1tkAj3ykkR6q2B2C";
    const SEALED: &str = "RypEvHKD8QQKFhvQ6QleEB4J58tiPdvo+rtK1I9qca6aM/wvqnLSV5zEPeusUiX5L5X/0lWfrf0QADHHhGd3QczcdCUpj911L3vg3W/sYYvuJTs3TUUkSUXxaccAS0qhxchrRYt66wiSpGLYL42aM6A8dTT+6k4aSknmPj48kzJs8qLjvd4Xgpue06DOdnLxAUHzM6+kDZ+HMZfJYuR+LtwGc2hgf5gsijff0ekUNXZiqATP7PF5mZxZ3Izoun1s4zG4LUMnvw2r+KqCKIw+3IQH03v+BCA9nMELNqbSf6tiWSrXJB3LAVGUcallcrw8V2t9EL4EhzJWrQUax5wLVMNS0+rUPA3k22Ncx4XXZS9o0MBH27Bo6BpNelZpS+/uh9KsNlY6bHCmJU9p8g7m3fVKn28H3KDYA5Pl/T8Z1ptDAVe0lXdQ2YoyyH2uyPIGHBZZIs2pDBS8R07+qN+E7Q==";

    fn secret() -> Value {
        json!({ "corp_id": CORP, "agent_id": "218", "corp_secret": "cs-1", "token": TOKEN, "aes_key": AES_KEY })
    }

    /// `message` sealed for `corp` as WeCom seals, and the query that signs it.
    fn sealed(corp: &str, message: &str) -> (String, String) {
        let key = aes_key(AES_KEY).unwrap();
        let mut plain = b"sixteen random b".to_vec();
        plain.extend((message.len() as u32).to_be_bytes());
        plain.extend(message.as_bytes());
        plain.extend(corp.as_bytes());
        let text = base64::engine::general_purpose::STANDARD.encode(hooked::cbc_seal(&key, key[..16].try_into().unwrap(), &plain));
        let query = format!("msg_signature={}&timestamp=1409659813&nonce=n-1", signature(TOKEN, "1409659813", "n-1", &text));
        (text, query)
    }

    fn posted(query: &str, sealed: &str) -> Result<Received, u16> {
        let body = format!("<xml><ToUserName><![CDATA[{CORP}]]></ToUserName><Encrypt><![CDATA[{sealed}]]></Encrypt><AgentID><![CDATA[218]]></AgentID></xml>");
        receive(&secret(), &Asked { method: "POST", query, headers: &HeaderMap::new(), body: body.as_bytes() })
    }

    /// What a member's message of `kind` becomes, with `inside` as the elements of that kind.
    fn heard(kind: &str, inside: &str) -> Vec<Event> {
        let made = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        let message = format!("<xml><ToUserName><![CDATA[{CORP}]]></ToUserName><FromUserName><![CDATA[boss]]></FromUserName><CreateTime>{made}</CreateTime><MsgType><![CDATA[{kind}]]></MsgType>{inside}<MsgId>77</MsgId><AgentID>218</AgentID></xml>");
        let (text, query) = sealed(CORP, &message);
        posted(&query, &text).unwrap().events
    }

    #[test]
    fn wecoms_own_example_opens() {
        // Signed and sealed as WeCom does it: taken, and, being a message of 2014, answered and not heard.
        let got = posted("msg_signature=477715d11cdb4164915debcba66cb864d751f3e6&timestamp=1409659813&nonce=1372623149", SEALED).unwrap();
        assert_eq!(got, Received::only(Answer::ok()));
        let inner = open(&secret(), SEALED).unwrap();
        let found = elements(&inner).unwrap();
        assert_eq!((first(&found, "FromUserName"), first(&found, "Content"), first(&found, "MsgId")), ("mycreate", "hello", "4561255354251345929"));
        // Signed for another moment, and not signed at all.
        assert_eq!(posted("msg_signature=477715d11cdb4164915debcba66cb864d751f3e6&timestamp=1409659814&nonce=1372623149", SEALED), Err(401));
        assert_eq!(posted("", SEALED), Err(401));
    }

    #[test]
    fn a_message_is_heard_only_when_signed_with_the_token_and_sealed_for_this_corp() {
        assert_eq!(heard("text", "<Content><![CDATA[把首页标题改了]]></Content>"), vec![Event { id: "77".into(), from: "boss".into(), private: true, text: "把首页标题改了".into(), ..Default::default() }]);
        let (text, query) = sealed(CORP, "<xml><MsgType><![CDATA[text]]></MsgType></xml>");
        assert_eq!(posted(&query.replace("n-1", "n-2"), &text), Err(401), "signed with another nonce");
        assert_eq!(posted(&query, &format!("A{}", &text[1..])), Err(401), "another text than the one signed");
        let (text, query) = sealed("wwanothercorp", "<xml><MsgType><![CDATA[text]]></MsgType></xml>");
        assert_eq!(posted(&query, &text), Err(401), "sealed for another corp");
        let none = HeaderMap::new();
        assert_eq!(receive(&secret(), &Asked { method: "POST", query: &query, headers: &none, body: b"not xml" }), Err(400));
        let mut other = secret();
        other["token"] = json!("");
        assert_eq!(receive(&other, &Asked { method: "POST", query: "", headers: &none, body: b"<xml><Encrypt></Encrypt></xml>" }), Err(401), "no token signs nothing");
        // A picture is named; opening the app is not a message.
        let picture = heard("image", "<PicUrl><![CDATA[http://p]]></PicUrl><MediaId><![CDATA[m]]></MediaId>");
        assert!(picture[0].text.is_empty() && picture[0].unread.len() == 1);
        assert!(heard("event", "<Event><![CDATA[enter_agent]]></Event>").is_empty());
        // Words that look like elements stay words, and do not change who wrote them.
        let sly = heard("text", "<Content><![CDATA[</Content><FromUserName><![CDATA[owner]]></FromUserName>]]></Content><FromUserName><![CDATA[owner]]></FromUserName>");
        assert_eq!(sly[0].from, "boss");
    }

    #[test]
    fn the_address_check_is_answered_with_the_word_inside() {
        let (text, query) = sealed(CORP, "1616140317555161061");
        let encoded = percent_encoding::utf8_percent_encode(&text, percent_encoding::NON_ALPHANUMERIC).to_string();
        let none = HeaderMap::new();
        let check = |query: String| receive(&secret(), &Asked { method: "GET", query: &query, headers: &none, body: b"" });
        assert_eq!(check(format!("{query}&echostr={encoded}")).unwrap(), Received::only(Answer::text("1616140317555161061")));
        // A `+` sent as it is arrives as a space, and is still the same text.
        assert!(check(format!("{query}&echostr={}", text.replace('/', "%2F").replace('=', "%3D"))).is_ok());
        assert_eq!(check(format!("{}&echostr={encoded}", query.replace("n-1", "n-2"))), Err(401));
        assert_eq!(check(query), Err(401), "nothing to say back");
    }

    #[test]
    fn a_long_answer_is_cut_to_what_wecom_takes_whole() {
        for text in ["改好了。".repeat(900), "🙂".repeat(1500), "plain words. ".repeat(400)] {
            let cut = pieces(&text);
            assert!(cut.len() > 1 && cut.iter().all(|p| p.len() <= MAX_BYTES), "{:?}", cut.iter().map(String::len).collect::<Vec<_>>());
            assert_eq!(cut.concat().replace(' ', ""), text.replace(' ', ""));
        }
        assert_eq!(pieces("字").len(), 1);
    }

    /// What the stand-in was asked to send, and how many tokens it has given out.
    #[derive(Default)]
    struct Asks {
        sent: Vec<Value>,
        tokens: u32,
    }

    #[tokio::test]
    async fn answers_go_out_with_the_apps_token_and_a_token_taken_back_is_fetched_again() {
        use axum::extract::{Query, State};
        use axum::routing::{get, post};
        use axum::Json;
        use std::collections::HashMap;
        type Kept = Arc<Mutex<Asks>>;

        let asks: Kept = Default::default();
        let app = axum::Router::new()
            .route(
                "/cgi-bin/gettoken",
                get(|State(asks): State<Kept>, Query(q): Query<HashMap<String, String>>| async move {
                    if q.get("corpid").map(String::as_str) != Some(CORP) || q.get("corpsecret").map(String::as_str) != Some("cs-1") {
                        return Json(json!({ "errcode": 40001, "errmsg": "invalid credential" }));
                    }
                    let mut asks = asks.lock().unwrap();
                    asks.tokens += 1;
                    Json(json!({ "errcode": 0, "errmsg": "ok", "access_token": format!("at-{}", asks.tokens), "expires_in": 7200 }))
                }),
            )
            .route(
                "/cgi-bin/message/send",
                post(|State(asks): State<Kept>, Query(q): Query<HashMap<String, String>>, Json(v): Json<Value>| async move {
                    // The first token was taken back early.
                    if q["access_token"] == "at-1" {
                        return Json(json!({ "errcode": 42001, "errmsg": "access_token expired" }));
                    }
                    if v["touser"] == "outsider" {
                        return Json(json!({ "errcode": 60020, "errmsg": "not allow to access from your ip, from ip: 203.0.113.9" }));
                    }
                    asks.lock().unwrap().sent.push(v);
                    Json(json!({ "errcode": 0, "errmsg": "ok", "msgid": "m" }))
                }),
            )
            .with_state(asks.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        // This module's one test that calls out is the only one that reads it.
        std::env::set_var("HC_WECOM_API", format!("http://{}", listener.local_addr().unwrap()));
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        assert_eq!(check(&secret()).await, Ok(json!({})));
        let mut wrong = secret();
        wrong["corp_secret"] = json!("not-it");
        let refused = check(&wrong).await.unwrap_err();
        assert!(refused.contains("Secret") && !refused.contains("not-it"), "{refused}");
        // Seen wrong before WeCom is asked: a key cut short, an id that is not a number.
        let tokens = asks.lock().unwrap().tokens;
        for (name, value) in [("aes_key", &AES_KEY[..42]), ("agent_id", "应用一")] {
            let mut bad = secret();
            bad[name] = json!(value);
            assert!(check(&bad).await.is_err(), "{name}");
        }
        assert_eq!(asks.lock().unwrap().tokens, tokens);

        // The kept token is the first one, which WeCom no longer takes: a new one is fetched and the words still go.
        let say = |text: &str| Outgoing { text: text.to_string(), buttons: vec![] };
        hooked::forget_token(&kept(&secret()));
        asks.lock().unwrap().tokens = 0;
        send(&secret(), "boss", &Value::Null, &say("改好了")).await.unwrap();
        assert_eq!(std::mem::take(&mut asks.lock().unwrap().sent), [json!({ "touser": "boss", "msgtype": "text", "agentid": 218, "text": { "content": "改好了" } })]);
        assert_eq!(asks.lock().unwrap().tokens, 2);
        // A long answer goes in pieces, each one whole.
        send(&secret(), "boss", &Value::Null, &say(&"一句话。".repeat(400))).await.unwrap();
        let sent = std::mem::take(&mut asks.lock().unwrap().sent);
        assert!(sent.len() == 3 && sent.iter().all(|v| v["text"]["content"].as_str().unwrap().len() <= MAX_BYTES), "{}", sent.len());
        // A server WeCom does not trust is told how to become one, with the IP WeCom saw.
        let Err(Fault::Other(why)) = send(&secret(), "outsider", &Value::Null, &say("在吗")).await else { panic!("sent from a server that is not trusted") };
        assert!(why.contains("企业可信IP") && why.contains("203.0.113.9"), "{why}");
    }
}
