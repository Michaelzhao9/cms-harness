//! Feishu (飞书), as a custom app with a bot: Feishu sends each message to the connection's address as an event
//! (`im.message.receive_v1`), and answers go out through the Open API with the app's tenant token.
//!
//! How a request is known to be Feishu's: the Verification Token inside it, always; when the app has an Encrypt
//! Key, the request is also wrapped with it (AES-256-CBC, the key's SHA-256) and signed
//! (`X-Lark-Signature` = SHA-256 of timestamp, nonce, key and body).

use super::hooked::{self, Answer, Asked, Event, Field, Received};
use super::link::Outgoing;
use super::Fault;
use base64::Engine;
use serde_json::{json, Value};

pub const FIELDS: &[Field] = &[
    Field { name: "app_id", label: "App ID", secret: false, optional: false },
    Field { name: "app_secret", label: "App Secret", secret: true, optional: false },
    Field { name: "token", label: "Verification Token", secret: true, optional: false },
    Field { name: "encrypt_key", label: "Encrypt Key", secret: true, optional: true },
];

pub const STEPS: &str = "在飞书开放平台（open.feishu.cn）建一个「企业自建应用」，在「添加应用能力」里加上「机器人」。\n\
在「凭证与基础信息」里找到 App ID 和 App Secret，在「事件与回调 → 加密策略」里找到 Verification Token（Encrypt Key 设了就一起填，没设留空），填在这里。\n\
在「权限管理」里开通「读取用户发给机器人的单聊消息」和「以应用的身份发消息」。\n\
在「事件与回调」里选「将事件发送至开发者服务器」，请求地址填 {url} ，再添加事件「接收消息」。\n\
发布应用（创建版本、申请上线），然后在飞书里找到这个机器人，把配对码发给它。";

/// One message's text: Feishu takes far more, but a long answer reads better in pieces.
const MAX_TEXT: usize = 4000;

/// The Open API. `HC_FEISHU_API` points it elsewhere, for the tests.
fn api() -> String {
    std::env::var("HC_FEISHU_API").unwrap_or_else(|_| "https://open.feishu.cn".into())
}

fn field<'a>(secret: &'a Value, name: &str) -> &'a str {
    secret[name].as_str().unwrap_or_default()
}

/// The app's tenant token, good for about two hours and kept until then.
async fn tenant_token(secret: &Value) -> Result<String, Fault> {
    let (id, app_secret) = (field(secret, "app_id").to_string(), field(secret, "app_secret").to_string());
    hooked::token(&format!("feishu:{id}"), || async move {
        let (_, v) = hooked::ask(hooked::http().post(format!("{}/open-apis/auth/v3/tenant_access_token/internal", api())).json(&json!({ "app_id": id, "app_secret": app_secret }))).await?;
        match (v["code"].as_i64(), v["tenant_access_token"].as_str()) {
            (Some(0), Some(t)) => Ok((t.to_string(), v["expire"].as_u64().unwrap_or(7200))),
            // The app is gone, or the secret is not its secret.
            (Some(10003 | 10014 | 10015), _) => Err(Fault::SignedOut),
            _ => Err(Fault::Other(format!("飞书没有给出访问凭证（{}：{}）。", v["code"], v["msg"].as_str().unwrap_or_default()))),
        }
    })
    .await
}

pub async fn check(secret: &Value) -> Result<Value, String> {
    hooked::forget_token(&format!("feishu:{}", field(secret, "app_id")));
    match tenant_token(secret).await {
        Ok(_) => Ok(json!({})),
        Err(Fault::SignedOut) => Err("飞书不认这组 App ID 和 App Secret：请检查是不是从「凭证与基础信息」里完整复制的。".into()),
        Err(Fault::Slow(_)) => Err("飞书说问得太频繁了，请过一会儿再试。".into()),
        Err(Fault::Other(e)) => Err(e),
    }
}

/// What is inside a wrapped request: `encrypt` opened with the Encrypt Key.
fn open(encrypt_key: &str, sealed: &str) -> Option<Value> {
    let data = base64::engine::general_purpose::STANDARD.decode(sealed).ok()?;
    let (iv, rest) = data.split_first_chunk::<16>()?;
    let key: [u8; 32] = hooked::sha256(encrypt_key.as_bytes()).try_into().ok()?;
    serde_json::from_slice(&hooked::cbc_open(&key, iv, rest)?).ok()
}

pub fn receive(secret: &Value, asked: &Asked) -> Result<Received, u16> {
    let (token, encrypt_key) = (field(secret, "token"), field(secret, "encrypt_key"));
    let outer = asked.json().ok_or(400u16)?;
    let v = match outer["encrypt"].as_str() {
        Some(sealed) => {
            if encrypt_key.is_empty() {
                return Err(401);
            }
            // Signed when it says so: the timestamp, the nonce, the key and the body as it came.
            let signature = asked.header("x-lark-signature");
            if !signature.is_empty() {
                let mut signed = format!("{}{}{encrypt_key}", asked.header("x-lark-request-timestamp"), asked.header("x-lark-request-nonce")).into_bytes();
                signed.extend_from_slice(asked.body);
                if !hooked::same(hex::encode(hooked::sha256(&signed)).as_bytes(), signature.as_bytes()) {
                    return Err(401);
                }
            }
            open(encrypt_key, sealed).ok_or(401u16)?
        }
        // An app with an Encrypt Key sends nothing in the clear.
        None if !encrypt_key.is_empty() => return Err(401),
        None => outer,
    };
    // The token is in every request, in one of two places by the event's format.
    let theirs = v["header"]["token"].as_str().or(v["token"].as_str()).unwrap_or_default();
    if !hooked::same(theirs.as_bytes(), token.as_bytes()) {
        return Err(401);
    }
    // Feishu checks the address by asking it to say a word back.
    if v["type"] == "url_verification" {
        return Ok(Received::only(Answer::json(json!({ "challenge": v["challenge"] }))));
    }
    if v["header"]["event_type"] != "im.message.receive_v1" || v["event"]["sender"]["sender_type"] != "user" {
        return Ok(Received::only(Answer::json(json!({}))));
    }
    let message = &v["event"]["message"];
    let mut event = Event {
        id: message["message_id"].as_str().or(v["header"]["event_id"].as_str()).unwrap_or_default().to_string(),
        from: v["event"]["sender"]["sender_id"]["open_id"].as_str().unwrap_or_default().to_string(),
        private: message["chat_type"] == "p2p",
        ..Default::default()
    };
    match message["message_type"].as_str() {
        // The text arrives as JSON inside a string.
        Some("text") => event.text = message["content"].as_str().and_then(|c| serde_json::from_str::<Value>(c).ok()).and_then(|c| c["text"].as_str().map(str::to_string)).unwrap_or_default(),
        Some("image") => event.unread.push("一张图片（飞书里发来的图片这里还读不了）".into()),
        Some(other) => event.unread.push(format!("一条不是文字的消息（{other}，这里还读不了）")),
        None => {}
    }
    Ok(Received { answer: Answer::json(json!({})), events: vec![event] })
}

pub async fn send(secret: &Value, to: &str, _context: &Value, out: &Outgoing) -> Result<(), Fault> {
    for piece in super::split(&out.text, MAX_TEXT) {
        let token = tenant_token(secret).await?;
        let body = json!({ "receive_id": to, "msg_type": "text", "content": json!({ "text": piece }).to_string() });
        let (_, v) = hooked::ask(hooked::http().post(format!("{}/open-apis/im/v1/messages?receive_id_type=open_id", api())).bearer_auth(token).json(&body)).await?;
        match v["code"].as_i64() {
            Some(0) => {}
            // The token ran out early: the next call fetches a new one.
            Some(99991663 | 99991664 | 99991668) => {
                hooked::forget_token(&format!("feishu:{}", field(secret, "app_id")));
                return Err(Fault::Other("飞书的访问凭证过期了，下一条消息会重新取。".into()));
            }
            code => return Err(Fault::Other(format!("飞书没有收下这条消息（{}：{}）。", code.unwrap_or(-1), v["msg"].as_str().unwrap_or_default()))),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderMap, HeaderValue};

    fn asked<'a>(headers: &'a HeaderMap, body: &'a [u8]) -> Asked<'a> {
        Asked { method: "POST", query: "", headers, body }
    }

    fn message(token: &str, chat_type: &str, kind: &str, content: &str) -> Value {
        json!({ "schema": "2.0", "header": { "event_id": "ev1", "token": token, "event_type": "im.message.receive_v1" },
            "event": { "sender": { "sender_id": { "open_id": "ou_boss" }, "sender_type": "user" },
                "message": { "message_id": "om_1", "chat_type": chat_type, "message_type": kind, "content": content } } })
    }

    #[test]
    fn a_plain_event_is_known_by_its_token() {
        let secret = json!({ "token": "vt-1", "encrypt_key": "" });
        let none = HeaderMap::new();
        let body = message("vt-1", "p2p", "text", "{\"text\":\"把首页标题改了\"}").to_string();
        let got = receive(&secret, &asked(&none, body.as_bytes())).unwrap();
        assert_eq!(got.events, vec![Event { id: "om_1".into(), from: "ou_boss".into(), private: true, text: "把首页标题改了".into(), ..Default::default() }]);
        // Another token, a group, a picture, and the address check.
        assert_eq!(receive(&secret, &asked(&none, message("vt-2", "p2p", "text", "{}").to_string().as_bytes())), Err(401));
        assert!(!receive(&secret, &asked(&none, message("vt-1", "group", "text", "{\"text\":\"x\"}").to_string().as_bytes())).unwrap().events[0].private);
        let picture = receive(&secret, &asked(&none, message("vt-1", "p2p", "image", "{\"image_key\":\"k\"}").to_string().as_bytes())).unwrap();
        assert!(picture.events[0].text.is_empty() && picture.events[0].unread.len() == 1);
        let check = json!({ "type": "url_verification", "token": "vt-1", "challenge": "say-this" }).to_string();
        assert_eq!(receive(&secret, &asked(&none, check.as_bytes())).unwrap(), Received::only(Answer::json(json!({ "challenge": "say-this" }))));
        assert_eq!(receive(&secret, &asked(&none, b"not json")), Err(400));
    }

    #[test]
    fn a_wrapped_event_is_opened_with_the_key_and_its_signature_checked() {
        let secret = json!({ "token": "vt-1", "encrypt_key": "ek-secret" });
        let key: [u8; 32] = hooked::sha256(b"ek-secret").try_into().unwrap();
        let iv = [3u8; 16];
        let inner = message("vt-1", "p2p", "text", "{\"text\":\"你好\"}").to_string();
        let mut sealed = iv.to_vec();
        sealed.extend(hooked::cbc_seal(&key, &iv, inner.as_bytes()));
        let body = json!({ "encrypt": base64::engine::general_purpose::STANDARD.encode(&sealed) }).to_string();
        let sign = |body: &str| hex::encode(hooked::sha256(format!("1700000000nonce-1ek-secret{body}").as_bytes()));
        let headers = |sig: &str| {
            let mut h = HeaderMap::new();
            h.insert("x-lark-request-timestamp", HeaderValue::from_static("1700000000"));
            h.insert("x-lark-request-nonce", HeaderValue::from_static("nonce-1"));
            h.insert("x-lark-signature", HeaderValue::from_str(sig).unwrap());
            h
        };
        assert_eq!(receive(&secret, &asked(&headers(&sign(&body)), body.as_bytes())).unwrap().events[0].text, "你好");
        assert_eq!(receive(&secret, &asked(&headers(&sign("another body")), body.as_bytes())), Err(401), "a signature for something else");
        // Sealed with another key, and sent in the clear to an app that has a key.
        let wrong: [u8; 32] = hooked::sha256(b"not-the-key").try_into().unwrap();
        let mut other = iv.to_vec();
        other.extend(hooked::cbc_seal(&wrong, &iv, inner.as_bytes()));
        let forged = json!({ "encrypt": base64::engine::general_purpose::STANDARD.encode(&other) }).to_string();
        assert_eq!(receive(&secret, &asked(&HeaderMap::new(), forged.as_bytes())), Err(401));
        assert_eq!(receive(&secret, &asked(&HeaderMap::new(), inner.as_bytes())), Err(401));
    }
}
