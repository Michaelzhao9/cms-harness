//! Discord, as an application with a bot user and no connection held open: Discord sends each slash command and
//! each button press (an "interaction") to the connection's address, which is the application's Interactions
//! Endpoint URL, signed with the application's Ed25519 key (`X-Signature-Ed25519` over `X-Signature-Timestamp`
//! and then the body). Answers go out as that interaction's follow-up messages while its token is good (15
//! minutes), and after that as a direct message through the REST API with the bot's token.
//!
//! What cannot be heard this way: words typed straight into the direct message. Those reach only a bot that
//! keeps a gateway connection open, which this is not; so a person talks through `/ask`.

use super::hooked::{self, Answer, Asked, Event, Field, Received};
use super::link::Outgoing;
use super::Fault;
use reqwest::Method;
use serde_json::{json, Value};
use std::time::Duration;

pub const FIELDS: &[Field] = &[Field { name: "bot_token", label: "Bot Token", secret: true, optional: false }];

pub const STEPS: &str = "在 discord.com/developers/applications 点 New Application，专门为这里建一个新应用（它原有的斜杠命令会被换成这里的三个）。\n\
左边点 Bot，在 Token 下面点 Reset Token，把得到的那一串填在这里。\n\
回到 General Information，在 Interactions Endpoint URL 里填 {url} ，点 Save Changes（Discord 会当场来验证这个地址，所以要先做完上一步）。\n\
左边点 Installation：Installation Contexts 勾上 Guild Install，Install Link 选 Discord Provided Link，下面 Guild Install 的 Scopes 里要有 applications.commands 和 bot；复制 Install Link，在浏览器里打开，把机器人加进你自己的一个服务器。\n\
在 Discord 里点开服务器成员列表中的这个机器人，给它发私信（它显示为离线是正常的）。这种接法听不到直接打的字：要输入 /ask 再写想说的话；/new 是开始新对话，/stop 是让它停下。\n\
第一次，用 /ask 把配对码发给它。";

/// One message's text: Discord takes 2000 characters.
const MAX_TEXT: usize = 1900;
/// How Discord asks every client of its API to name itself.
const AGENT: &str = concat!("DiscordBot (cms-harness, ", env!("CARGO_PKG_VERSION"), ")");
/// Message flags: seen by the person who used the command alone, and still showing "thinking".
const EPHEMERAL: u64 = 1 << 6;
const LOADING: u64 = 1 << 7;
/// Between two looks for an interaction Discord does not know yet.
const WAIT: Duration = Duration::from_millis(700);

/// The REST API. `HC_DISCORD_API` points it elsewhere, for the tests.
fn api() -> String {
    std::env::var("HC_DISCORD_API").unwrap_or_else(|_| "https://discord.com/api/v10".into())
}

fn refused(status: u16, v: &Value) -> Fault {
    Fault::Other(format!("Discord 没有接受（{}：{}）。", v["code"].as_i64().unwrap_or(status as i64), v["message"].as_str().unwrap_or_default()))
}

/// Calls the REST API as the bot and gives back its answer.
async fn call(secret: &Value, method: Method, path: &str, body: Option<&Value>) -> Result<Value, Fault> {
    let req = hooked::http().request(method, format!("{}{path}", api())).header("user-agent", AGENT).header("authorization", format!("Bot {}", secret["bot_token"].as_str().unwrap_or_default()));
    let (status, v) = hooked::ask(match body {
        Some(b) => req.json(b),
        None => req,
    })
    .await?;
    match (status, v["code"].as_i64()) {
        (200..=299, _) => Ok(v),
        // The token was reset, or never was one.
        (401, _) => Err(Fault::SignedOut),
        // A bot may write only to someone it shares a server with, who lets that server's members write to them.
        (_, Some(50007 | 50278)) => Err(Fault::Other("Discord 不让机器人私信这个人：请确认机器人和你在同一个服务器里，而且你允许这个服务器的成员私信你。".into())),
        _ => Err(refused(status, &v)),
    }
}

/// The commands a person talks through, offered only in the direct message with the bot (context 1).
fn commands() -> Value {
    json!([
        { "type": 1, "name": "ask", "description": "对助手说一句话（第一次用它发配对码）", "contexts": [1],
          "options": [{ "type": 3, "name": "text", "description": "想说的话", "required": true, "max_length": 6000 }] },
        { "type": 1, "name": "new", "description": "开始一段新的对话", "contexts": [1] },
        { "type": 1, "name": "stop", "description": "让助手停下正在做的事", "contexts": [1] },
    ])
}

pub async fn check(secret: &Value) -> Result<Value, String> {
    let said = |fault| match fault {
        Fault::SignedOut => "Discord 不认这个 Token：请检查是不是在 Bot 页点 Reset Token 得到的那一串，完整复制的。".to_string(),
        Fault::Slow(_) => "Discord 说问得太频繁了，请过一会儿再试。".into(),
        Fault::Other(e) => e,
    };
    // The token's own application: its id, and the key its interactions are signed with.
    let app = call(secret, Method::GET, "/applications/@me", None).await.map_err(said)?;
    let (Some(id), Some(key)) = (app["id"].as_str(), app["verify_key"].as_str()) else {
        return Err("Discord 没有说出这个应用的 ID 和 Public Key，请过一会儿再试。".into());
    };
    // The whole list is replaced: an application has one address for its interactions, so it is this one's alone.
    call(secret, Method::PUT, &format!("/applications/{id}/commands"), Some(&commands())).await.map_err(said)?;
    Ok(json!({ "application_id": id, "public_key": key }))
}

pub fn receive(secret: &Value, asked: &Asked) -> Result<Received, u16> {
    // Signed by Discord: the timestamp and then the body, under the application's public key. Discord also
    // sends wrong signatures on purpose, and takes the address away from an application that lets one through.
    let key = hex::decode(secret["public_key"].as_str().unwrap_or_default()).map_err(|_| 401u16)?;
    let signature = hex::decode(asked.header("x-signature-ed25519")).map_err(|_| 401u16)?;
    let mut signed = asked.header("x-signature-timestamp").as_bytes().to_vec();
    signed.extend_from_slice(asked.body);
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, key).verify(&signed, &signature).map_err(|_| 401u16)?;
    // The time is part of what was signed: an old request sent again by someone else is refused.
    if !hooked::recent(asked.header("x-signature-timestamp")) {
        return Err(401);
    }
    let v = asked.json().ok_or(400u16)?;
    // Said at once, to the person alone, where there is nothing for the assistant to do.
    let say = |text: &str| Answer::json(json!({ "type": 4, "data": { "content": text, "flags": EPHEMERAL } }));
    let mut event = Event {
        id: v["id"].as_str().unwrap_or_default().to_string(),
        // The person is given directly in a direct message, and as a member in a server.
        from: v["user"]["id"].as_str().or(v["member"]["user"]["id"].as_str()).unwrap_or_default().to_string(),
        // The direct message with the bot itself (context 1); where Discord names no context, a one-to-one
        // channel outside any server.
        private: v["context"] == 1 || (v["context"].is_null() && v["guild_id"].is_null() && v["channel"]["type"] == 1),
        context: json!({ "application_id": v["application_id"], "token": v["token"] }),
        ..Default::default()
    };
    match v["type"].as_u64() {
        // Discord checks the address by a ping.
        Some(1) => Ok(Received::only(Answer::json(json!({ "type": 1 })))),
        Some(2) => {
            let data = &v["data"];
            event.text = match data["name"].as_str() {
                Some("ask") => data["options"].as_array().into_iter().flatten().find(|o| o["name"] == "text").and_then(|o| o["value"].as_str()).unwrap_or_default().trim().to_string(),
                Some("new") => "/new".into(),
                Some("stop") => "/stop".into(),
                _ => String::new(),
            };
            if event.text.is_empty() {
                return Ok(Received::only(say("请在 /ask 后面写上想说的话。")));
            }
            if !event.private {
                return Ok(Received { answer: say("请在和这个机器人的私信里用这个命令。"), events: vec![event] });
            }
            // "Thinking", until the first answer takes its place.
            Ok(Received { answer: Answer::json(json!({ "type": 5 })), events: vec![event] })
        }
        Some(3) => {
            event.pressed = v["data"]["custom_id"].as_str().map(str::to_string);
            // The buttons are taken off the message: what was pressed is decided once.
            Ok(Received { answer: Answer::json(json!({ "type": 7, "data": { "components": [] } })), events: vec![event] })
        }
        _ => Err(400),
    }
}

/// Sends one piece as an answer to the interaction at `hook`. False when Discord no longer knows the
/// interaction or takes its token: the piece was not sent.
async fn follow(hook: &str, first: bool, body: &Value) -> Result<bool, Fault> {
    let original = format!("{hook}/messages/@original");
    // The first answer to a command goes into the "thinking" message Discord has shown since; the rest are new
    // messages. Which it is, Discord knows: nothing is kept here between one answer and the next.
    let mut thinking = false;
    if first {
        for tries in 0..3 {
            let (status, v) = hooked::ask(hooked::http().get(&original).header("user-agent", AGENT)).await?;
            match status {
                200 => {
                    thinking = v["flags"].as_u64().unwrap_or(0) & LOADING != 0;
                    break;
                }
                // Not there yet: a quick answer can leave before Discord has taken in our reply to the interaction.
                404 if tries < 2 => tokio::time::sleep(WAIT).await,
                401 => return Ok(false),
                // Not told: sent as a new message, which Discord itself still puts in place of "thinking".
                _ => break,
            }
        }
    }
    let req = if thinking { hooked::http().patch(&original) } else { hooked::http().post(hook) };
    let (status, v) = hooked::ask(req.header("user-agent", AGENT).json(body)).await?;
    match status {
        200..=299 => Ok(true),
        // These carry no bot token: what was refused is the interaction's own, which ran out.
        401 | 404 => Ok(false),
        _ => Err(refused(status, &v)),
    }
}

pub async fn send(secret: &Value, to: &str, context: &Value, out: &Outgoing) -> Result<(), Fault> {
    // The interaction being answered, while its token is good; then the person's direct message.
    let mut hook = context["application_id"].as_str().zip(context["token"].as_str()).map(|(app, token)| format!("{}/webhooks/{app}/{token}", api()));
    let mut channel = None;
    let pieces = super::split(&out.text, MAX_TEXT);
    let last = pieces.len().saturating_sub(1);
    for (i, piece) in pieces.iter().enumerate() {
        // Nobody is pinged by what the assistant happens to write.
        let mut body = json!({ "content": piece, "allowed_mentions": { "parse": [] } });
        if i == last && !out.buttons.is_empty() {
            let buttons: Vec<Value> = out.buttons.iter().take(5).enumerate().map(|(n, (label, what))| json!({ "type": 2, "style": if n == 0 { 1 } else { 2 }, "label": label, "custom_id": what })).collect();
            body["components"] = json!([{ "type": 1, "components": buttons }]);
        }
        if let Some(h) = &hook {
            if follow(h, i == 0, &body).await? {
                continue;
            }
            hook = None;
        }
        if channel.is_none() {
            let dm = call(secret, Method::POST, "/users/@me/channels", Some(&json!({ "recipient_id": to }))).await?;
            channel = dm["id"].as_str().map(str::to_string);
        }
        call(secret, Method::POST, &format!("/channels/{}/messages", channel.as_deref().unwrap_or_default()), Some(&body)).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderMap, HeaderValue};
    use ring::signature::{Ed25519KeyPair, KeyPair};
    use std::sync::{Arc, Mutex};

    fn keys(seed: u8) -> (Ed25519KeyPair, Value) {
        let pair = Ed25519KeyPair::from_seed_unchecked(&[seed; 32]).unwrap();
        let secret = json!({ "public_key": hex::encode(pair.public_key().as_ref()) });
        (pair, secret)
    }

    fn signed(pair: &Ed25519KeyPair, body: &str) -> HeaderMap {
        signed_at(pair, &std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs().to_string(), body)
    }

    fn signed_at(pair: &Ed25519KeyPair, at: &str, body: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert("x-signature-timestamp", HeaderValue::from_str(at).unwrap());
        h.insert("x-signature-ed25519", HeaderValue::from_str(&hex::encode(pair.sign(format!("{at}{body}").as_bytes()).as_ref())).unwrap());
        h
    }

    fn got(secret: &Value, headers: &HeaderMap, body: &str) -> Result<Received, u16> {
        receive(secret, &Asked { method: "POST", query: "", headers, body: body.as_bytes() })
    }

    fn command(name: &str, options: Value, place: Value) -> String {
        let mut v = json!({ "id": "I1", "application_id": "111", "type": 2, "token": "tok-1", "data": { "name": name, "options": options } });
        place.as_object().unwrap().iter().for_each(|(k, val)| v[k] = val.clone());
        v.to_string()
    }

    #[test]
    fn only_what_discord_signed_is_heard_and_its_ping_is_answered() {
        let (pair, secret) = keys(7);
        let ping = json!({ "type": 1 }).to_string();
        assert_eq!(got(&secret, &signed(&pair, &ping), &ping).unwrap(), Received::only(Answer::json(json!({ "type": 1 }))));
        assert_eq!(got(&secret, &signed(&keys(8).0, &ping), &ping), Err(401), "another key");
        assert_eq!(got(&secret, &signed(&pair, "{\"type\":2}"), &ping), Err(401), "signed for another body");
        assert_eq!(got(&secret, &HeaderMap::new(), &ping), Err(401));
        let mut other_time = signed(&pair, &ping);
        other_time.insert("x-signature-timestamp", HeaderValue::from_static("1700000001"));
        assert_eq!(got(&secret, &other_time, &ping), Err(401), "the timestamp is signed too");
        assert_eq!(got(&json!({}), &signed(&pair, &ping), &ping), Err(401), "no key to check against");
        assert_eq!(got(&secret, &signed_at(&pair, "1700000000", &ping), &ping), Err(401), "signed long ago: an old request sent again");
        assert_eq!(got(&secret, &signed(&pair, "not json"), "not json"), Err(400));
    }

    #[test]
    fn a_command_in_the_bots_direct_message_is_what_the_person_said() {
        let (pair, secret) = keys(7);
        let dm = json!({ "context": 1, "user": { "id": "UBOSS" } });
        let body = command("ask", json!([{ "name": "text", "type": 3, "value": " 把首页标题改了 " }]), dm.clone());
        let r = got(&secret, &signed(&pair, &body), &body).unwrap();
        assert_eq!(r.answer, Answer::json(json!({ "type": 5 })), "thinking, until the answer comes");
        assert_eq!(r.events, vec![Event { id: "I1".into(), from: "UBOSS".into(), private: true, text: "把首页标题改了".into(), context: json!({ "application_id": "111", "token": "tok-1" }), ..Default::default() }]);
        for (name, text) in [("new", "/new"), ("stop", "/stop")] {
            let body = command(name, Value::Null, dm.clone());
            assert_eq!(got(&secret, &signed(&pair, &body), &body).unwrap().events[0].text, text);
        }
        // Nothing said, and a command that is not ours: told so at once, and nothing for the assistant.
        for body in [command("ask", json!([{ "name": "text", "type": 3, "value": "  " }]), dm.clone()), command("other", Value::Null, dm.clone())] {
            let r = got(&secret, &signed(&pair, &body), &body).unwrap();
            assert!(r.events.is_empty() && r.answer.body.contains("\"type\":4"), "{}", r.answer.body);
        }
        // In a server, and in two people's own direct message: not a word to the bot alone.
        for place in [json!({ "context": 0, "guild_id": "G1", "member": { "user": { "id": "UBOSS" } } }), json!({ "context": 2, "user": { "id": "UBOSS" }, "channel": { "type": 1 } })] {
            let body = command("ask", json!([{ "name": "text", "type": 3, "value": "你好" }]), place);
            let r = got(&secret, &signed(&pair, &body), &body).unwrap();
            assert_eq!((r.events[0].private, r.events[0].from.as_str()), (false, "UBOSS"));
            assert_eq!(serde_json::from_str::<Value>(&r.answer.body).unwrap()["data"]["flags"], 64, "told so where only they see it");
        }
    }

    #[test]
    fn a_button_press_carries_what_it_means() {
        let (pair, secret) = keys(7);
        let body = json!({ "id": "I2", "application_id": "111", "type": 3, "token": "tok-2", "context": 1, "user": { "id": "UBOSS" }, "data": { "custom_id": "yes:7", "component_type": 2 } }).to_string();
        let r = got(&secret, &signed(&pair, &body), &body).unwrap();
        assert_eq!(r.answer, Answer::json(json!({ "type": 7, "data": { "components": [] } })), "the buttons come off");
        assert_eq!(r.events, vec![Event { id: "I2".into(), from: "UBOSS".into(), private: true, pressed: Some("yes:7".into()), context: json!({ "application_id": "111", "token": "tok-2" }), ..Default::default() }]);
    }

    /// Every request the stand-in got: (method and path, authorization, user agent, body).
    type Calls = Arc<Mutex<Vec<(String, String, String, Value)>>>;

    async fn discord(axum::extract::State(calls): axum::extract::State<Calls>, method: axum::http::Method, uri: axum::http::Uri, h: HeaderMap, body: axum::body::Bytes) -> (axum::http::StatusCode, axum::Json<Value>) {
        let header = |name: &str| h.get(name).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
        let at = format!("{method} {}", uri.path());
        let mut calls = calls.lock().unwrap();
        // "Thinking" until something was put in its place.
        let answered = calls.iter().any(|c| c.0 == "PATCH /webhooks/111/fresh/messages/@original");
        calls.push((at.clone(), header("authorization"), header("user-agent"), serde_json::from_slice(&body).unwrap_or(Value::Null)));
        let (status, v) = match at.as_str() {
            _ if at.contains("/webhooks/111/old") => (401, json!({ "message": "Invalid Webhook Token", "code": 50027 })),
            "GET /webhooks/111/fresh/messages/@original" => (200, json!({ "id": "M1", "flags": if answered { 0 } else { 128 } })),
            _ if at.contains("/webhooks/") => (200, json!({ "id": "M2" })),
            _ if header("authorization") != "Bot good-token" => (401, json!({ "message": "401: Unauthorized", "code": 0 })),
            "GET /applications/@me" => (200, json!({ "id": "111", "verify_key": "ab12", "bot": { "id": "222" } })),
            "POST /users/@me/channels" => (200, json!({ "id": "DM9", "type": 1 })),
            "POST /channels/DM9/messages" if calls.last().unwrap().3["content"] == "不许私信" => (403, json!({ "message": "Cannot send messages to this user", "code": 50007 })),
            _ => (200, json!([])),
        };
        (axum::http::StatusCode::from_u16(status).unwrap(), axum::Json(v))
    }

    #[tokio::test]
    async fn answers_follow_the_interaction_and_then_go_as_a_direct_message() {
        let calls: Calls = Default::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        // Set before anything reads it; this test is the only one that does.
        std::env::set_var("HC_DISCORD_API", format!("http://{}", listener.local_addr().unwrap()));
        let app = axum::Router::new().fallback(discord).with_state(calls.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let since = |n: usize| calls.lock().unwrap()[n..].to_vec();

        // The token is proved, and the commands registered for the bot's direct message.
        assert!(check(&json!({ "bot_token": "wrong" })).await.unwrap_err().contains("Token"));
        let secret = json!({ "bot_token": "good-token" });
        assert_eq!(check(&secret).await.unwrap(), json!({ "application_id": "111", "public_key": "ab12" }));
        let registered = since(1);
        assert_eq!((registered[1].0.as_str(), registered[1].1.as_str()), ("PUT /applications/111/commands", "Bot good-token"));
        assert!(registered[1].2.starts_with("DiscordBot ("), "{}", registered[1].2);
        let names: Vec<&str> = registered[1].3.as_array().unwrap().iter().map(|c| c["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["ask", "new", "stop"]);
        assert!(registered[1].3.as_array().unwrap().iter().all(|c| c["contexts"] == json!([1])));

        // The first answer takes the place of "thinking", with the buttons under it; the next is a new message.
        let fresh = json!({ "application_id": "111", "token": "fresh" });
        let n = since(0).len();
        send(&secret, "UBOSS", &fresh, &Outgoing { text: "要发布 2 处改动".into(), buttons: vec![("同意发布".into(), "yes:7".into()), ("先不发布".into(), "no:7".into())] }).await.unwrap();
        send(&secret, "UBOSS", &fresh, &Outgoing { text: "第二句".into(), buttons: vec![] }).await.unwrap();
        let sent = since(n);
        assert_eq!(sent.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["GET /webhooks/111/fresh/messages/@original", "PATCH /webhooks/111/fresh/messages/@original", "GET /webhooks/111/fresh/messages/@original", "POST /webhooks/111/fresh"]);
        assert!(sent.iter().all(|c| c.1.is_empty()), "the bot's token is not sent along with an interaction's own");
        assert_eq!(sent[1].3["content"], "要发布 2 处改动");
        assert_eq!(sent[1].3["components"], json!([{ "type": 1, "components": [{ "type": 2, "style": 1, "label": "同意发布", "custom_id": "yes:7" }, { "type": 2, "style": 2, "label": "先不发布", "custom_id": "no:7" }] }]));
        assert_eq!((&sent[3].3["content"], &sent[3].3["components"]), (&json!("第二句"), &Value::Null));

        // A long answer, later than the interaction's token lasts: a direct message, opened once.
        let n = since(0).len();
        let long = format!("{}\n\n{}", "第一段。".repeat(300), "第二段。".repeat(300));
        send(&secret, "UBOSS", &json!({ "application_id": "111", "token": "old" }), &Outgoing { text: long, buttons: vec![("撤回这次发布".into(), "undo:3".into())] }).await.unwrap();
        let sent = since(n);
        assert_eq!(sent.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["GET /webhooks/111/old/messages/@original", "POST /users/@me/channels", "POST /channels/DM9/messages", "POST /channels/DM9/messages"]);
        assert_eq!((&sent[1].3, sent[1].1.as_str()), (&json!({ "recipient_id": "UBOSS" }), "Bot good-token"));
        assert!(sent[2].3["components"].is_null() && sent[3].3["components"][0]["components"][0]["custom_id"] == "undo:3", "the buttons go under the last piece");

        // What Discord refuses is told apart: a token that is no longer one, and a person who takes no messages.
        assert_eq!(send(&json!({ "bot_token": "reset" }), "UBOSS", &json!({}), &Outgoing { text: "你好".into(), buttons: vec![] }).await, Err(Fault::SignedOut));
        let closed = send(&secret, "UBOSS", &json!({}), &Outgoing { text: "不许私信".into(), buttons: vec![] }).await;
        assert!(matches!(&closed, Err(Fault::Other(e)) if e.contains("私信") && !e.contains("good-token")), "{closed:?}");
    }
}
