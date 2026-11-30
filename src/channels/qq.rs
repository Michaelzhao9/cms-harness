//! QQ, as a bot of the official QQ bot open platform (q.qq.com, API v2) in webhook mode: QQ sends each message
//! written to the bot one-to-one (`C2C_MESSAGE_CREATE`) to the connection's address, and answers go out through
//! the OpenAPI with the bot's access token.
//!
//! How a request is known to be QQ's: an Ed25519 signature (`X-Signature-Ed25519` over `X-Signature-Timestamp`
//! and then the body) under a key both sides derive from the AppSecret, repeated to 32 bytes as the key's seed.
//! QQ checks the address the other way round: it sends a token (op 13) to be signed with that same key.
//!
//! An answer names the message it answers (a "passive" reply): QQ takes 4 of those for one message, within 60
//! minutes of it. Past either, the rest goes as an "active" message, which the person can switch off.

use super::hooked::{self, Answer, Asked, Event, Field, Received};
use super::link::Outgoing;
use super::Fault;
use ring::signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519};
use serde_json::{json, Value};

pub const FIELDS: &[Field] = &[Field { name: "app_id", label: "AppID", secret: false, optional: false }, Field { name: "app_secret", label: "AppSecret", secret: true, optional: false }];

pub const STEPS: &str = "在 QQ 开放平台（q.qq.com）登录并完成认证，进机器人管理端点「创建机器人」；问到「设置 AI 服务」时点「稍后连接」。\n\
进这个机器人的管理页，在开发设置里找到 AppID 和 AppSecret，填在这里。\n\
在「事件订阅与回调地址」里选 Webhook，回调地址填 {url} （QQ 只接受 443、80、8080、8443 端口的 https 地址），再勾上单聊消息事件（C2C_MESSAGE_CREATE）。\n\
如果设了「服务器 IP 白名单」，把这台服务器的公网 IP 加进去；机器人还没公开时，在「内部体验号码」里加上你自己的 QQ 号。\n\
QQ 规定一条消息最多回 4 次、60 分钟内有效：答案很长或来得晚时，后面的部分按「主动消息」发，你要是在机器人资料页关了主动消息就收不到。\n\
在 QQ 里找到这个机器人，把配对码发给它。";

/// One message's text. QQ's pages give no number; its own client cuts at 5000.
const MAX_TEXT: usize = 4000;
/// QQ's codes for an answer that came after the message's 60 minutes or its 4 answers.
const LATE: [i64; 4] = [304027, 304103, 40034005, 40034128];

/// The OpenAPI, which also hands out the access token. `HC_QQ_API` points it elsewhere, for the tests.
fn api() -> String {
    std::env::var("HC_QQ_API").unwrap_or_else(|_| "https://api.bot.qq.com".into())
}

fn field<'a>(secret: &'a Value, name: &str) -> &'a str {
    secret[name].as_str().unwrap_or_default()
}

/// The key QQ signs with and checks against: the AppSecret, repeated until it is 32 bytes long, as the seed.
fn key(secret: &Value) -> Option<Ed25519KeyPair> {
    let seed: Vec<u8> = field(secret, "app_secret").bytes().cycle().take(32).collect();
    Ed25519KeyPair::from_seed_unchecked(&seed).ok()
}

/// The code of a refusal, wherever this API puts it; 0 when there is none.
fn code(v: &Value) -> i64 {
    v["err_code"].as_i64().or(v["code"].as_i64()).unwrap_or(0)
}

/// The bot's access token, good for up to two hours and kept until then.
async fn access_token(secret: &Value) -> Result<String, Fault> {
    let (id, app_secret) = (field(secret, "app_id").to_string(), field(secret, "app_secret").to_string());
    hooked::token(&format!("qq:{id}"), || async move {
        let (_, v) = hooked::ask(hooked::http().post(format!("{}/app/getAppAccessToken", api())).json(&json!({ "appId": id, "clientSecret": app_secret }))).await?;
        match (v["access_token"].as_str().filter(|t| !t.is_empty()), code(&v)) {
            // The time left comes as a number on one page and as a string on another.
            (Some(t), _) => Ok((t.to_string(), v["expires_in"].as_u64().or_else(|| v["expires_in"].as_str()?.parse().ok()).unwrap_or(7200))),
            (None, 100001) => Err(Fault::Slow(5)),
            // The bot is gone or banned, or the secret is not its secret.
            (None, 100007 | 100016 | 10004) => Err(Fault::SignedOut),
            (None, other) => Err(Fault::Other(format!("QQ 没有给出访问凭证（{other}：{}）。", v["message"].as_str().unwrap_or_default()))),
        }
    })
    .await
}

pub async fn check(secret: &Value) -> Result<Value, String> {
    hooked::forget_token(&format!("qq:{}", field(secret, "app_id")));
    match access_token(secret).await {
        Ok(_) => Ok(json!({})),
        Err(Fault::SignedOut) => Err("QQ 不认这组 AppID 和 AppSecret：请检查是不是从机器人管理页的开发设置里完整复制的，机器人有没有被停用。".into()),
        Err(Fault::Slow(_)) => Err("QQ 说问得太频繁了，请过一会儿再试。".into()),
        Err(Fault::Other(e)) => Err(e),
    }
}

pub fn receive(secret: &Value, asked: &Asked) -> Result<Received, u16> {
    // Signed by QQ, the address check included: the timestamp and then the body.
    let key = key(secret).ok_or(401u16)?;
    let signature = hex::decode(asked.header("x-signature-ed25519")).map_err(|_| 401u16)?;
    let mut signed = asked.header("x-signature-timestamp").as_bytes().to_vec();
    signed.extend_from_slice(asked.body);
    UnparsedPublicKey::new(&ED25519, key.public_key().as_ref()).verify(&signed, &signature).map_err(|_| 401u16)?;
    let v = asked.json().ok_or(400u16)?;
    let d = &v["d"];
    // The time is part of what was signed: an old event sent again by someone else is refused. (The address
    // check, said again, only gets the same answer again.)
    if v["op"] != 13 && !hooked::recent(asked.header("x-signature-timestamp")) {
        return Err(401);
    }
    // QQ checks the address by asking for its token back, signed after the time it names.
    if v["op"] == 13 {
        let plain = d["plain_token"].as_str().unwrap_or_default();
        let signature = hex::encode(key.sign(format!("{}{plain}", d["event_ts"].as_str().unwrap_or_default()).as_bytes()).as_ref());
        return Ok(Received::only(Answer::json(json!({ "plain_token": plain, "signature": signature }))));
    }
    // Received (op 12), and nothing for QQ to send again.
    let taken = Answer::json(json!({ "op": 12, "d": 0 }));
    let kind = v["t"].as_str().unwrap_or_default();
    if v["op"] != 0 || !matches!(kind, "C2C_MESSAGE_CREATE" | "GROUP_AT_MESSAGE_CREATE" | "GROUP_MESSAGE_CREATE") {
        return Ok(Received::only(taken));
    }
    let id = d["id"].as_str().unwrap_or_default();
    let mut event = Event {
        // The message's own id: QQ may deliver one message more than once.
        id: id.to_string(),
        from: d["author"]["user_openid"].as_str().or(d["author"]["member_openid"].as_str()).unwrap_or_default().to_string(),
        private: kind == "C2C_MESSAGE_CREATE",
        text: d["content"].as_str().unwrap_or_default().trim().to_string(),
        context: json!({ "msg_id": id }),
        ..Default::default()
    };
    for a in d["attachments"].as_array().into_iter().flatten() {
        let picture = a["content_type"].as_str().is_some_and(|c| c.starts_with("image/"));
        event.unread.push(if picture { "一张图片（QQ 里发来的图片这里还读不了）" } else { "一个文件、一段语音或视频（QQ 里发来的这些这里还读不了）" }.into());
    }
    Ok(Received { answer: taken, events: vec![event] })
}

/// Where the numbers of one answer's pieces start. Each reply to a message carries a number (`msg_seq`), and QQ
/// drops a reply whose number that message has seen. Nothing is kept here between answers, so the number comes
/// from the clock's microseconds, within the 16 bits QQ's own client keeps to.
fn first_seq() -> u32 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| (d.as_micros() % 65535) as u32)
}

/// Sends one message to one person, and gives back what QQ said to it: its status, and its answer.
async fn post(secret: &Value, to: &str, body: &Value) -> Result<(u16, Value), Fault> {
    let token = access_token(secret).await?;
    let (status, v) = hooked::ask(hooked::http().post(format!("{}/v2/users/{to}/messages", api())).header("authorization", format!("QQBot {token}")).json(body)).await?;
    if status == 401 {
        // The token ran out early: the next call fetches a new one.
        hooked::forget_token(&format!("qq:{}", field(secret, "app_id")));
        return Err(Fault::Other("QQ 的访问凭证过期了，下一条消息会重新取。".into()));
    }
    Ok((status, v))
}

pub async fn send(secret: &Value, to: &str, context: &Value, out: &Outgoing) -> Result<(), Fault> {
    // The message being answered, while QQ still takes answers to it.
    let mut answering = context["msg_id"].as_str().filter(|id| !id.is_empty());
    let first = first_seq();
    for (i, piece) in super::split(&out.text, MAX_TEXT).iter().enumerate() {
        let mut body = json!({ "msg_type": 0, "content": piece });
        if let Some(id) = answering {
            body["msg_id"] = json!(id);
            body["msg_seq"] = json!((first + i as u32) % 65535 + 1);
        }
        let (mut status, mut v) = post(secret, to, &body).await?;
        if answering.is_some() && LATE.contains(&code(&v)) {
            // Too late or too many for this message: said without naming it, from here on.
            answering = None;
            (status, v) = post(secret, to, &json!({ "msg_type": 0, "content": piece })).await?;
        }
        // 201 and 202 carry a code and still mean taken.
        if !(200..300).contains(&status) || (status == 200 && code(&v) != 0) {
            return Err(Fault::Other(format!("QQ 没有收下这条消息（{}：{}）。", code(&v), v["message"].as_str().unwrap_or_default())));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderMap, HeaderValue};
    use std::sync::{Arc, Mutex};

    fn now() -> String {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs().to_string()
    }

    fn signed(app_secret: &str, timestamp: &str, body: &str) -> HeaderMap {
        let pair = key(&json!({ "app_secret": app_secret })).unwrap();
        let mut h = HeaderMap::new();
        h.insert("x-signature-timestamp", HeaderValue::from_str(timestamp).unwrap());
        h.insert("x-signature-ed25519", HeaderValue::from_str(&hex::encode(pair.sign(format!("{timestamp}{body}").as_bytes()).as_ref())).unwrap());
        h
    }

    fn got(secret: &Value, headers: &HeaderMap, body: &str) -> Result<Received, u16> {
        receive(secret, &Asked { method: "POST", query: "", headers, body: body.as_bytes() })
    }

    /// The examples on QQ's own pages ("安全和授权" and "Webhook 方式"), number for number.
    #[test]
    fn the_key_and_the_signatures_are_the_ones_qq_documents() {
        let secret = json!({ "app_secret": "naOC0ocQE3shWLAfffVLB1rhYPG7" });
        let public = [215, 195, 98, 254, 120, 174, 248, 31, 242, 50, 135, 180, 147, 98, 139, 93, 176, 42, 60, 79, 227, 11, 33, 94, 77, 25, 96, 155, 93, 118, 103, 58];
        assert_eq!(key(&secret).unwrap().public_key().as_ref(), public);
        assert!(key(&json!({ "app_secret": "" })).is_none());
        // The address check, and the answer QQ expects to it.
        let secret = json!({ "app_secret": "DG5g3B4j9X2KOErG" });
        let body = "{\"d\":{\"plain_token\":\"Arq0D5A61EgUu4OxUvOp\",\"event_ts\":\"1725442341\"},\"op\":13}";
        let expected = "87befc99c42c651b3aac0278e71ada338433ae26fcb24307bdc5ad38c1adc2d01bcfcadc0842edac85e85205028a1132afe09280305f13aa6909ffc2d652c706";
        assert_eq!(got(&secret, &signed("DG5g3B4j9X2KOErG", "1725442399", body), body).unwrap(), Received::only(Answer::json(json!({ "plain_token": "Arq0D5A61EgUu4OxUvOp", "signature": expected }))));
        assert_eq!(got(&secret, &HeaderMap::new(), body), Err(401), "nothing is signed for whoever asks");
    }

    #[test]
    fn a_message_to_the_bot_alone_is_heard_when_qq_signed_it() {
        let secret = json!({ "app_secret": "sec-1" });
        let message = |kind: &str, d: Value| json!({ "id": format!("{kind}:ev1"), "op": 0, "t": kind, "d": d }).to_string();
        let body = message("C2C_MESSAGE_CREATE", json!({ "id": "ROBOT1.0_m1", "author": { "id": "OPENID1", "user_openid": "OPENID1" }, "content": " 把首页标题改了 ", "message_type": 0, "timestamp": "2026-07-21T10:00:00+08:00" }));
        let ok = got(&secret, &signed("sec-1", &now(), &body), &body).unwrap();
        assert_eq!(ok.answer, Answer::json(json!({ "op": 12, "d": 0 })));
        assert_eq!(ok.events, vec![Event { id: "ROBOT1.0_m1".into(), from: "OPENID1".into(), private: true, text: "把首页标题改了".into(), context: json!({ "msg_id": "ROBOT1.0_m1" }), ..Default::default() }]);
        assert_eq!(got(&secret, &signed("another", &now(), &body), &body), Err(401), "another secret");
        assert_eq!(got(&secret, &signed("sec-1", &now(), "{}"), &body), Err(401), "signed for another body");
        let mut other_time = signed("sec-1", &now(), &body);
        other_time.insert("x-signature-timestamp", HeaderValue::from_static("1700000001"));
        assert_eq!(got(&secret, &other_time, &body), Err(401), "the timestamp is signed too");
        assert_eq!(got(&secret, &signed("sec-1", "1700000000", &body), &body), Err(401), "signed long ago: an old event sent again");
        assert_eq!(got(&secret, &signed("sec-1", &now(), "not json"), "not json"), Err(400));
        // A group is not the bot alone; a picture is named, not read; a friend added is not a message.
        let body = message("GROUP_AT_MESSAGE_CREATE", json!({ "id": "ROBOT1.0_g1", "author": { "member_openid": "MEMBER1" }, "content": " 你好", "group_openid": "GROUP1" }));
        let group = got(&secret, &signed("sec-1", &now(), &body), &body).unwrap();
        assert_eq!((group.events[0].private, group.events[0].from.as_str()), (false, "MEMBER1"));
        let body = message("C2C_MESSAGE_CREATE", json!({ "id": "ROBOT1.0_m2", "author": { "user_openid": "OPENID1" }, "content": "", "attachments": [{ "content_type": "image/png", "url": "https://example.com/a.png" }, { "content_type": "voice" }] }));
        let picture = got(&secret, &signed("sec-1", &now(), &body), &body).unwrap();
        assert!(picture.events[0].text.is_empty() && picture.events[0].unread.len() == 2 && picture.events[0].unread[0].contains("图片"));
        let body = message("FRIEND_ADD", json!({ "openid": "OPENID1", "timestamp": 1700000000 }));
        assert_eq!(got(&secret, &signed("sec-1", &now(), &body), &body).unwrap(), Received::only(Answer::json(json!({ "op": 12, "d": 0 }))));
    }

    /// Every request the stand-in got: (path, authorization, body).
    type Calls = Arc<Mutex<Vec<(String, String, Value)>>>;

    async fn qq(axum::extract::State(calls): axum::extract::State<Calls>, uri: axum::http::Uri, h: HeaderMap, axum::Json(body): axum::Json<Value>) -> (axum::http::StatusCode, axum::Json<Value>) {
        let authorization = h.get("authorization").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
        calls.lock().unwrap().push((uri.path().to_string(), authorization.clone(), body.clone()));
        let (status, v) = match uri.path() {
            // A refusal here still comes with status 200.
            "/app/getAppAccessToken" if body == json!({ "appId": "app-1", "clientSecret": "sec-1" }) => (200, json!({ "access_token": "tok-1", "expires_in": "7200" })),
            "/app/getAppAccessToken" => (200, json!({ "code": 100016, "message": "invalid appid or secret" })),
            _ if authorization != "QQBot tok-1" => (401, json!({ "err_code": 11243, "message": "token 校验未通过" })),
            "/v2/users/OPENID1/messages" if body["msg_id"] == "late" => (400, json!({ "err_code": 40034128, "message": "被动回复时间或次数超限", "trace_id": "t1" })),
            "/v2/users/OPENID1/messages" => (200, json!({ "id": "ROBOT1.0_out", "timestamp": "2026-07-21T10:30:00+08:00" })),
            _ => (400, json!({ "err_code": 40054004, "message": "无好友关系" })),
        };
        (axum::http::StatusCode::from_u16(status).unwrap(), axum::Json(v))
    }

    #[tokio::test]
    async fn answers_name_the_message_they_answer_until_qq_takes_no_more() {
        let calls: Calls = Default::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        // Set before anything reads it; this test is the only one that does.
        std::env::set_var("HC_QQ_API", format!("http://{}", listener.local_addr().unwrap()));
        let app = axum::Router::new().fallback(qq).with_state(calls.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let since = |n: usize| calls.lock().unwrap()[n..].to_vec();
        let say = |text: &str| Outgoing { text: text.to_string(), buttons: vec![("同意发布".into(), "yes:7".into())] };

        // The credentials are proved by asking for a token.
        let wrong = json!({ "app_id": "app-2", "app_secret": "no" });
        assert!(check(&wrong).await.unwrap_err().contains("AppSecret"));
        assert_eq!(send(&wrong, "OPENID1", &json!({ "msg_id": "m1" }), &say("你好")).await, Err(Fault::SignedOut));
        let secret = json!({ "app_id": "app-1", "app_secret": "sec-1" });
        assert_eq!(check(&secret).await.unwrap(), json!({}));

        // A long answer: each piece names the message, with a number of its own; the token is asked for once.
        let n = since(0).len();
        send(&secret, "OPENID1", &json!({ "msg_id": "m1" }), &say(&format!("{}\n\n{}", "第一段。".repeat(600), "第二段。".repeat(600)))).await.unwrap();
        let sent = since(n);
        assert_eq!(sent.iter().map(|c| (c.0.as_str(), c.1.as_str())).collect::<Vec<_>>(), [("/v2/users/OPENID1/messages", "QQBot tok-1"); 2]);
        assert_eq!((&sent[0].2["msg_type"], &sent[0].2["msg_id"], &sent[0].2["content"]), (&json!(0), &json!("m1"), &json!("第一段。".repeat(600))));
        let (a, b) = (sent[0].2["msg_seq"].as_u64().unwrap(), sent[1].2["msg_seq"].as_u64().unwrap());
        assert!(a != b && (1..=65535).contains(&a) && (1..=65535).contains(&b), "{a} {b}");
        assert!(sent.iter().all(|c| c.2.get("keyboard").is_none()), "no buttons here: the person types the word");

        // Past the message's window or count: the same words again, without naming it.
        let n = since(0).len();
        send(&secret, "OPENID1", &json!({ "msg_id": "late" }), &say("晚到的答案")).await.unwrap();
        let sent = since(n);
        assert_eq!(sent.len(), 2);
        assert_eq!((&sent[0].2["msg_id"], &sent[1].2), (&json!("late"), &json!({ "msg_type": 0, "content": "晚到的答案" })));

        // Anything else QQ refuses is said in its own words, without the token.
        let refused = send(&secret, "STRANGER", &json!({}), &say("你好")).await;
        assert!(matches!(&refused, Err(Fault::Other(e)) if e.contains("40054004") && e.contains("无好友关系") && !e.contains("tok-1")), "{refused:?}");
    }
}
