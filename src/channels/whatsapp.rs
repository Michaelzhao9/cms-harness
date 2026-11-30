//! WhatsApp, through Meta's WhatsApp Business Cloud API and nothing else (WhatsApp Web is not imitated): Meta
//! checks the connection's address once with a GET that carries a word the admin made up (the Verify token),
//! then sends each message there as a `messages` webhook signed with the app's secret (`X-Hub-Signature-256` =
//! `sha256=` and the HMAC-SHA256 of the body). Answers go out through the Graph API with the access token, from
//! the business's phone number.
//!
//! A business may write freely only within 24 hours of the person's last message to it. An answer to someone who
//! just wrote is always inside that; nothing here writes first.

use super::hooked::{self, Answer, Asked, Event, Field, Received};
use super::link::Outgoing;
use super::Fault;
use serde_json::{json, Value};

pub const FIELDS: &[Field] = &[
    Field { name: "access_token", label: "Access token", secret: true, optional: false },
    Field { name: "phone_id", label: "Phone number ID", secret: false, optional: false },
    Field { name: "app_secret", label: "App secret", secret: true, optional: false },
    // Made up by the admin and typed twice, here and at Meta: it only answers the address check.
    Field { name: "verify_token", label: "Verify token", secret: false, optional: false },
];

pub const STEPS: &str = "在 developers.facebook.com/apps 点 Create App，用途选「Connect with customers through WhatsApp」，选好（或新建）你的 business portfolio，把应用建好。\n\
打开应用的 API Setup 页（Quickstart 里点 Start using the API），选好用来发消息的号码，把它下面的 Phone number ID 填在这里（是一串数字，不是电话号码本身）。\n\
把 Access token 填在这里：API Setup 页上 Generate access token 得到的是临时的，很快就过期；要长期用，请到 Business Settings → System users 里建一个系统用户，把这个应用和 WhatsApp 账号分配给它，再点 Generate token（勾上 whatsapp_business_messaging 和 whatsapp_business_management）。\n\
在 App settings → Basic 里找到 App secret，填在这里；Verify token 是你自己起的一串字母数字，随便起，填在这里，下一步还要再填一次。\n\
在应用的 Configuration 页（Use cases → Customize → Configuration）里，Callback URL 填 {url} ，Verify token 填刚才起的那一串，点 Verify and save，再在下面的 webhook fields 里订阅 messages。\n\
WhatsApp 只让机器人在你最后一次发言后的 24 小时内回话，隔得久了要你先说一句它才能回。现在用你自己的 WhatsApp 给这个号码发消息，把配对码发给它。";

/// One text message holds 4096 characters.
const MAX_TEXT: usize = 4000;
/// The text over reply buttons holds 1024.
const MAX_BODY: usize = 1000;
/// Reply buttons: at most three, each with a title of at most 20 characters and an id of at most 256.
const MAX_BUTTONS: usize = 3;
const MAX_TITLE: usize = 20;
const MAX_ID: usize = 256;
/// The Graph API's version these calls were written against.
const VERSION: &str = "v26.0";

/// The Graph API. `HC_WHATSAPP_API` points it elsewhere, for the tests.
fn api() -> String {
    std::env::var("HC_WHATSAPP_API").unwrap_or_else(|_| "https://graph.facebook.com".into())
}

fn field<'a>(secret: &'a Value, name: &str) -> &'a str {
    secret[name].as_str().unwrap_or_default()
}

/// Asks the Graph API about the business's phone number (`path` is what follows its id), or posts `body` there.
async fn call(secret: &Value, path: &str, body: Option<&Value>) -> Result<Value, Fault> {
    let (token, id) = (field(secret, "access_token"), field(secret, "phone_id"));
    // The id becomes part of the address: digits and nothing else.
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
        return Err(Fault::Other("Phone number ID 应该是一串数字：请从 API Setup 页上复制（不是电话号码本身）。".into()));
    }
    let url = format!("{}/{VERSION}/{id}{path}", api());
    let req = match body {
        Some(body) => hooked::http().post(url).json(body),
        None => hooked::http().get(url),
    };
    // Meta's proof that whoever holds the token holds the app's secret too: an app set to require it takes
    // nothing without, and a secret that is not this app's is found out here rather than by silence later.
    let proof = hex::encode(hooked::hmac_sha256(field(secret, "app_secret").as_bytes(), token.as_bytes()));
    let (status, v) = hooked::ask(req.bearer_auth(token).query(&[("appsecret_proof", proof)])).await?;
    let e = &v["error"];
    if e.is_null() && (200..300).contains(&status) {
        return Ok(v);
    }
    let said = e["error_data"]["details"].as_str().or(e["message"].as_str()).unwrap_or_default();
    Err(match e["code"].as_i64().unwrap_or(-1) {
        100 if e["message"].as_str().is_some_and(|m| m.contains("appsecret_proof")) => Fault::Other("App secret 和 Access token 对不上：请检查 App secret 是不是从同一个应用的 App settings → Basic 里完整复制的。".into()),
        // The token ran out, was revoked, or never was one.
        0 | 190 => Fault::SignedOut,
        _ if status == 401 => Fault::SignedOut,
        // The app, the account, the number or this pair of numbers wrote too fast.
        4 | 80007 | 130429 | 131048 | 131056 => Fault::Slow(30),
        131047 => Fault::Other("对方超过 24 小时没有在 WhatsApp 上说话了，WhatsApp 不让机器人先开口：请先给它发一句话。".into()),
        // Asked about the number itself, and Meta knows no such thing this token may see.
        100 if body.is_none() => Fault::Other("WhatsApp 找不到这个 Phone number ID，或者这个 Access token 管不了它：请检查是不是 API Setup 页上的 Phone number ID（不是电话号码本身）。".into()),
        // In Meta's own words, which never hold the token; were they to, it is taken out.
        code => Fault::Other(format!("WhatsApp 没有接受（{code}：{}）。", if token.is_empty() { said.to_string() } else { said.replace(token, "…") })),
    })
}

pub async fn check(secret: &Value) -> Result<Value, String> {
    match call(secret, "?fields=display_phone_number,verified_name", None).await {
        // The number people write to, and the name they see.
        Ok(v) => Ok(json!({ "number": v["display_phone_number"], "name": v["verified_name"] })),
        Err(Fault::SignedOut) => Err("WhatsApp 不认这个 Access token：请检查是不是完整复制的；API Setup 页上临时生成的那种很快就过期，要用系统用户（System user）生成的。".into()),
        Err(Fault::Slow(_)) => Err("WhatsApp 说问得太频繁了，请过一会儿再试。".into()),
        Err(Fault::Other(e)) => Err(e),
    }
}

/// A message sent longer ago than this is not heard.
const FRESH: i64 = 15 * 60;

pub fn receive(secret: &Value, asked: &Asked) -> Result<Received, u16> {
    // Meta checks the address with a GET: the word made up for it, and a number to say back.
    if asked.method.eq_ignore_ascii_case("GET") {
        let theirs = asked.param("hub.verify_token").unwrap_or_default();
        if asked.param("hub.mode").as_deref() != Some("subscribe") || !hooked::same(theirs.as_bytes(), field(secret, "verify_token").as_bytes()) {
            return Err(401);
        }
        return Ok(Received::only(Answer::text(asked.param("hub.challenge").unwrap_or_default())));
    }
    // Everything else is signed with the app's secret, over the body as it came.
    let app_secret = field(secret, "app_secret");
    let theirs = asked.header("x-hub-signature-256").strip_prefix("sha256=").and_then(|h| hex::decode(h).ok()).unwrap_or_default();
    if app_secret.is_empty() || !hooked::same(&hooked::hmac_sha256(app_secret.as_bytes(), asked.body), &theirs) {
        return Err(401);
    }
    let v = asked.json().ok_or(400u16)?;
    let mut events = vec![];
    let changes = v["entry"].as_array().into_iter().flatten().flat_map(|e| e["changes"].as_array().into_iter().flatten());
    for value in changes.filter(|c| c["field"] == "messages").map(|c| &c["value"]) {
        // An app hears every number of its business: only this connection's own is answered from here.
        if value["metadata"]["phone_number_id"].as_str() != Some(field(secret, "phone_id")) {
            continue;
        }
        // What became of a message of ours comes the same way, as `statuses`, and is nothing to hear.
        for m in value["messages"].as_array().into_iter().flatten() {
            let kind = m["type"].as_str().unwrap_or_default();
            // A reaction, or a notice from WhatsApp itself, is nothing said.
            if matches!(kind, "reaction" | "system") {
                continue;
            }
            // Meta keeps trying for days when an answer was missed: a message that old is not heard, and an old
            // request sent again by someone else is not either.
            if !m["timestamp"].as_str().and_then(|t| t.parse::<i64>().ok()).is_some_and(|t| hooked::fresh(t, FRESH)) {
                continue;
            }
            let mut event = Event {
                id: m["id"].as_str().unwrap_or_default().to_string(),
                // The id Meta gives a person for this business, which every message carries; their phone number
                // is left out of some, and stands in only where there is no such id.
                from: m["from_user_id"].as_str().or(m["from"].as_str()).unwrap_or_default().to_string(),
                private: m["group_id"].is_null(),
                // The phone number, when it came: what an answer is addressed to.
                context: json!({ "phone": m["from"] }),
                ..Default::default()
            };
            match kind {
                "text" => event.text = m["text"]["body"].as_str().unwrap_or_default().to_string(),
                // One of our own buttons, by the meaning it was sent with.
                "interactive" => event.pressed = m["interactive"]["button_reply"]["id"].as_str().map(str::to_string),
                other => {
                    let what = match other {
                        "image" => "一张图片",
                        "audio" => "一段语音",
                        "video" => "一段视频",
                        "document" => "一个文件",
                        "sticker" => "一个贴图",
                        "location" => "一个位置",
                        _ => "一条不是文字的消息",
                    };
                    // The words written under a picture are words all the same.
                    event.text = m[other]["caption"].as_str().unwrap_or_default().to_string();
                    event.unread.push(format!("{what}（WhatsApp 里发来的这类消息这里还读不了）"));
                }
            }
            events.push(event);
        }
    }
    Ok(Received { answer: Answer::ok(), events })
}

pub async fn send(secret: &Value, to: &str, context: &Value, out: &Outgoing) -> Result<(), Fault> {
    // Reply buttons hold little, and no two may say the same. What does not fit goes as words alone: the words
    // already say what to answer.
    let fit = |(i, (title, what)): (usize, &(String, String))| (1..=MAX_TITLE).contains(&title.chars().count()) && (1..=MAX_ID).contains(&what.chars().count()) && out.buttons[..i].iter().all(|b| b.0 != *title);
    let buttons = !out.buttons.is_empty() && out.buttons.len() <= MAX_BUTTONS && out.buttons.iter().enumerate().all(fit);
    let pieces = super::split(&out.text, if buttons { MAX_BODY } else { MAX_TEXT });
    let last = pieces.len().saturating_sub(1);
    for (i, piece) in pieces.iter().enumerate() {
        let mut body = json!({ "messaging_product": "whatsapp", "recipient_type": "individual" });
        // By phone number when the message brought one, else by the id Meta gave the person (a country, a dot
        // and a number).
        match context["phone"].as_str() {
            Some(phone) => body["to"] = json!(phone),
            None if to.contains('.') => body["recipient"] = json!(to),
            None => body["to"] = json!(to),
        }
        if i == last && buttons {
            let replies: Vec<Value> = out.buttons.iter().map(|(title, what)| json!({ "type": "reply", "reply": { "id": what, "title": title } })).collect();
            body["type"] = json!("interactive");
            body["interactive"] = json!({ "type": "button", "body": { "text": piece }, "action": { "buttons": replies } });
        } else {
            body["type"] = json!("text");
            body["text"] = json!({ "body": piece });
        }
        call(secret, "/messages", Some(&body)).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderMap, HeaderValue};
    use std::sync::{Arc, Mutex};

    fn signed(app_secret: &str, body: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        let sig = format!("sha256={}", hex::encode(hooked::hmac_sha256(app_secret.as_bytes(), body.as_bytes())));
        h.insert("x-hub-signature-256", HeaderValue::from_str(&sig).unwrap());
        h
    }

    fn got(secret: &Value, headers: &HeaderMap, body: &str) -> Result<Received, u16> {
        receive(secret, &Asked { method: "POST", query: "", headers, body: body.as_bytes() })
    }

    /// A `messages` webhook to the number `phone_id`, as Meta wraps it.
    fn webhook(phone_id: &str, messages: Value) -> String {
        json!({ "object": "whatsapp_business_account", "entry": [{ "id": "waba-1", "changes": [{ "field": "messages", "value": {
            "messaging_product": "whatsapp", "metadata": { "display_phone_number": "15550783881", "phone_number_id": phone_id },
            "contacts": [{ "profile": { "name": "Boss" }, "wa_id": "8613800000000", "user_id": "CN.123456" }], "messages": messages } }] }] })
        .to_string()
    }

    fn secret() -> Value {
        json!({ "access_token": "EAAG-token", "phone_id": "106540352242922", "app_secret": "app-secret-1", "verify_token": "my-word" })
    }

    #[test]
    fn the_address_check_says_the_number_back_to_whoever_knows_the_word() {
        let none = HeaderMap::new();
        let ask = |query: &'static str| receive(&secret(), &Asked { method: "GET", query, headers: &none, body: b"" });
        assert_eq!(ask("hub.mode=subscribe&hub.challenge=1158201444&hub.verify_token=my-word").unwrap(), Received::only(Answer::text("1158201444")));
        assert_eq!(ask("hub.mode=subscribe&hub.challenge=1158201444&hub.verify_token=another"), Err(401));
        assert_eq!(ask("hub.mode=subscribe&hub.challenge=1158201444"), Err(401));
        assert_eq!(ask("hub.mode=unsubscribe&hub.challenge=1&hub.verify_token=my-word"), Err(401));
        // No word was ever set: nothing matches nothing.
        assert_eq!(receive(&json!({}), &Asked { method: "GET", query: "hub.mode=subscribe&hub.challenge=1&hub.verify_token=", headers: &none, body: b"" }), Err(401));
    }

    #[test]
    fn a_message_is_heard_when_meta_signed_it() {
        let text = json!({ "from": "8613800000000", "from_user_id": "CN.123456", "id": "wamid.A1", "timestamp": std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs().to_string(), "type": "text", "text": { "body": "把首页标题改了" } });
        let body = webhook("106540352242922", json!([text]));
        let ok = got(&secret(), &signed("app-secret-1", &body), &body).unwrap();
        assert_eq!(ok.answer, Answer::ok());
        assert_eq!(ok.events, vec![Event { id: "wamid.A1".into(), from: "CN.123456".into(), private: true, text: "把首页标题改了".into(), context: json!({ "phone": "8613800000000" }), ..Default::default() }]);
        assert_eq!(got(&secret(), &signed("another", &body), &body), Err(401), "another secret");
        assert_eq!(got(&secret(), &signed("app-secret-1", "{}"), &body), Err(401), "signed for another body");
        assert_eq!(got(&secret(), &HeaderMap::new(), &body), Err(401), "not signed");
        assert_eq!(got(&json!({ "phone_id": "106540352242922" }), &signed("", &body), &body), Err(401), "no secret is no key");
        assert_eq!(got(&secret(), &signed("app-secret-1", "not json"), "not json"), Err(400));
        // Written to another number of the same business, and what became of a message of ours.
        let other = webhook("999", json!([text]));
        assert!(got(&secret(), &signed("app-secret-1", &other), &other).unwrap().events.is_empty());
        let status = json!({ "object": "whatsapp_business_account", "entry": [{ "changes": [{ "field": "messages", "value": { "metadata": { "phone_number_id": "106540352242922" }, "statuses": [{ "id": "wamid.B", "status": "delivered" }] } }] }] }).to_string();
        assert_eq!(got(&secret(), &signed("app-secret-1", &status), &status).unwrap(), Received::only(Answer::ok()));
    }

    #[test]
    fn several_messages_of_several_kinds_come_in_one_request() {
        let messages = json!([
            // Someone whose phone number Meta does not share: known by the id alone.
            { "from_user_id": "US.777", "id": "wamid.1", "type": "text", "text": { "body": "hi" } },
            // An older delivery, by phone number alone.
            { "from": "8613800000000", "id": "wamid.2", "type": "text", "text": { "body": "你好" } },
            { "from": "8613800000000", "from_user_id": "CN.123456", "group_id": "G1", "id": "wamid.3", "type": "text", "text": { "body": "群里的话" } },
            { "from": "8613800000000", "from_user_id": "CN.123456", "id": "wamid.4", "type": "image", "image": { "id": "m1", "mime_type": "image/jpeg", "caption": "换成这张" } },
            { "from": "8613800000000", "from_user_id": "CN.123456", "id": "wamid.5", "type": "audio", "audio": { "id": "m2" } },
            { "from": "8613800000000", "from_user_id": "CN.123456", "id": "wamid.6", "type": "interactive", "interactive": { "type": "button_reply", "button_reply": { "id": "yes:7", "title": "同意发布" } } },
            { "from": "8613800000000", "from_user_id": "CN.123456", "id": "wamid.7", "type": "reaction", "reaction": { "message_id": "wamid.0", "emoji": "👍" } },
        ]);
        let mut messages = messages;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        messages.as_array_mut().unwrap().iter_mut().for_each(|m| m["timestamp"] = json!(now.to_string()));
        // One more, from last year: Meta sending it again, or someone else sending an old request again.
        messages.as_array_mut().unwrap().push(json!({ "from_user_id": "US.777", "id": "wamid.old", "timestamp": "1700000000", "type": "text", "text": { "body": "old" } }));
        let body = webhook("106540352242922", messages);
        let e = got(&secret(), &signed("app-secret-1", &body), &body).unwrap().events;
        assert_eq!(e.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["wamid.1", "wamid.2", "wamid.3", "wamid.4", "wamid.5", "wamid.6"], "a reaction is nothing said, and nothing old is heard");
        assert_eq!((e[0].from.as_str(), &e[0].context, e[0].private), ("US.777", &json!({ "phone": null }), true));
        assert_eq!((e[1].from.as_str(), &e[1].context), ("8613800000000", &json!({ "phone": "8613800000000" })));
        assert!(!e[2].private, "said in a group");
        assert_eq!((e[3].text.as_str(), e[3].unread.len()), ("换成这张", 1), "a picture is named, and its caption read");
        assert!(e[4].text.is_empty() && e[4].unread[0].starts_with("一段语音"));
        assert_eq!((e[5].pressed.as_deref(), e[5].from.as_str(), e[5].private), (Some("yes:7"), "CN.123456", true));
    }

    type Calls = Arc<Mutex<Vec<(String, String, Value)>>>;

    /// Meta's Graph API, as far as these calls go: it keeps what it was asked (the path, the query, the body) and
    /// answers by who asks and what they send.
    async fn stand_in(calls: Calls) -> String {
        use axum::extract::{Path, RawQuery, State};
        use axum::http::StatusCode;
        use axum::routing::get;
        use axum::Json;
        async fn about(State(calls): State<Calls>, Path((_, id)): Path<(String, String)>, RawQuery(query): RawQuery, headers: HeaderMap) -> (StatusCode, Json<Value>) {
            let query = query.unwrap_or_default();
            calls.lock().unwrap().push((id.clone(), query.clone(), Value::Null));
            let proof = format!("appsecret_proof={}", hex::encode(hooked::hmac_sha256(b"app-secret-1", b"EAAG-token")));
            if headers.get("authorization").and_then(|v| v.to_str().ok()) != Some("Bearer EAAG-token") {
                (StatusCode::UNAUTHORIZED, Json(json!({ "error": { "message": "Error validating access token: Session has expired", "type": "OAuthException", "code": 190 } })))
            } else if !query.contains(&proof) {
                (StatusCode::BAD_REQUEST, Json(json!({ "error": { "message": "Invalid appsecret_proof provided in the API argument", "type": "GraphMethodException", "code": 100 } })))
            } else if id != "106540352242922" {
                (StatusCode::BAD_REQUEST, Json(json!({ "error": { "message": "Unsupported get request. Object with ID '1' does not exist", "type": "GraphMethodException", "code": 100 } })))
            } else {
                (StatusCode::OK, Json(json!({ "display_phone_number": "15550783881", "verified_name": "Support Number", "id": id })))
            }
        }
        async fn messages(State(calls): State<Calls>, Path((_, id)): Path<(String, String)>, headers: HeaderMap, Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
            calls.lock().unwrap().push((format!("{id}/messages"), String::new(), body.clone()));
            if headers.get("authorization").and_then(|v| v.to_str().ok()) != Some("Bearer EAAG-token") {
                return (StatusCode::UNAUTHORIZED, Json(json!({ "error": { "message": "Error validating access token: Session has expired", "type": "OAuthException", "code": 190 } })));
            }
            match body["to"].as_str() {
                Some("late") => (StatusCode::BAD_REQUEST, Json(json!({ "error": { "message": "(#131047) Re-engagement message", "code": 131047, "error_data": { "details": "More than 24 hours have passed" } } }))),
                Some("fast") => (StatusCode::BAD_REQUEST, Json(json!({ "error": { "message": "(#131056) pair rate limit hit", "code": 131056 } }))),
                Some("odd") => (StatusCode::BAD_REQUEST, Json(json!({ "error": { "message": "(#131026) Message undeliverable for EAAG-token", "code": 131026 } }))),
                _ => (StatusCode::OK, Json(json!({ "messaging_product": "whatsapp", "messages": [{ "id": "wamid.out" }] }))),
            }
        }
        let app = axum::Router::new().route("/{version}/{id}", get(about)).route("/{version}/{id}/messages", axum::routing::post(messages)).with_state(calls);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        base
    }

    #[tokio::test]
    async fn the_graph_api_is_asked_and_written_to_as_meta_documents() {
        let calls: Calls = Default::default();
        // Set before anything reads it; this test is the only one that does.
        std::env::set_var("HC_WHATSAPP_API", stand_in(calls.clone()).await);
        let secret = secret();
        let with = |name: &str, value: &str| {
            let mut s = secret.clone();
            s[name] = json!(value);
            s
        };

        // The credentials: good, and each of the ways they are not.
        assert_eq!(check(&secret).await, Ok(json!({ "number": "15550783881", "name": "Support Number" })));
        assert!(calls.lock().unwrap()[0].1.contains("fields=display_phone_number"));
        assert!(check(&with("access_token", "expired")).await.unwrap_err().contains("Access token"));
        assert!(check(&with("app_secret", "another")).await.unwrap_err().contains("App secret"));
        assert!(check(&with("phone_id", "1")).await.unwrap_err().contains("找不到"));
        let before = calls.lock().unwrap().len();
        assert!(check(&with("phone_id", "../me")).await.unwrap_err().contains("一串数字"));
        assert_eq!(calls.lock().unwrap().len(), before, "an id that is not digits is never put into an address");

        // Words alone, to the phone number the message came from.
        let said = |text: &str, buttons: &[(&str, &str)]| Outgoing { text: text.into(), buttons: buttons.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect() };
        let sent = |from: usize| calls.lock().unwrap()[from..].iter().map(|c| c.2.clone()).collect::<Vec<_>>();
        let at = calls.lock().unwrap().len();
        send(&secret, "CN.123456", &json!({ "phone": "8613800000000" }), &said("做完了。", &[])).await.unwrap();
        assert_eq!(sent(at), [json!({ "messaging_product": "whatsapp", "recipient_type": "individual", "to": "8613800000000", "type": "text", "text": { "body": "做完了。" } })]);
        assert_eq!(calls.lock().unwrap()[at].0, "106540352242922/messages");

        // Buttons under the last piece, to someone known by Meta's id alone.
        let at = calls.lock().unwrap().len();
        let long = format!("{}\n\n要发布 2 处改动。", "很长的一段。".repeat(200));
        send(&secret, "US.777", &json!({ "phone": null }), &said(&long, &[("同意发布", "yes:7"), ("先不发布", "no:7")])).await.unwrap();
        let bodies = sent(at);
        assert!(bodies.len() > 1 && bodies.iter().all(|b| b["recipient"] == "US.777" && b["to"].is_null()));
        assert!(bodies[..bodies.len() - 1].iter().all(|b| b["type"] == "text" && b["text"]["body"].as_str().unwrap().chars().count() <= MAX_BODY));
        let last = &bodies.last().unwrap()["interactive"];
        assert!(last["type"] == "button" && last["body"]["text"].as_str().unwrap().ends_with("要发布 2 处改动。"));
        assert_eq!(last["action"]["buttons"], json!([{ "type": "reply", "reply": { "id": "yes:7", "title": "同意发布" } }, { "type": "reply", "reply": { "id": "no:7", "title": "先不发布" } }]));

        // Buttons that would not fit (too long a title, too many, two alike) go as words alone.
        for buttons in [vec![("一个长得放不进按钮里的说法，超过了二十个字的上限", "yes:1")], vec![("一", "a"), ("二", "b"), ("三", "c"), ("四", "d")], vec![("同意", "a"), ("同意", "b")]] {
            let at = calls.lock().unwrap().len();
            send(&secret, "8613800000000", &json!({}), &said("要发布吗？", &buttons)).await.unwrap();
            assert_eq!(sent(at), [json!({ "messaging_product": "whatsapp", "recipient_type": "individual", "to": "8613800000000", "type": "text", "text": { "body": "要发布吗？" } })]);
        }

        // What Meta refuses, as far as it changes what to do next; the token is in none of it.
        assert_eq!(send(&with("access_token", "expired"), "1", &json!({}), &said("x", &[])).await, Err(Fault::SignedOut));
        assert_eq!(send(&secret, "fast", &json!({}), &said("x", &[])).await, Err(Fault::Slow(30)));
        assert!(matches!(send(&secret, "late", &json!({}), &said("x", &[])).await, Err(Fault::Other(e)) if e.contains("24 小时")));
        assert_eq!(send(&secret, "odd", &json!({}), &said("x", &[])).await, Err(Fault::Other("WhatsApp 没有接受（131026：(#131026) Message undeliverable for …）。".into())));
    }
}
