//! LINE, as an official account with the Messaging API: LINE sends what happens in a chat to the connection's
//! address as webhook events, signed with the channel secret (`X-Line-Signature` = Base64 of the HMAC-SHA256 of
//! the body); answers go out with the channel access token.
//!
//! There are two ways to answer, and they are not worth the same. An event brings a reply token, good once and
//! for a minute: what is sent with it costs nothing. Anything else is pushed, and pushed messages count against
//! the account's monthly allowance (a small one on the free plan). So the first answer to an event replies when
//! it is quick enough, and whatever comes later is pushed.

use super::hooked::{self, Answer, Asked, Event, Field, Received};
use super::link::Outgoing;
use super::Fault;
use base64::Engine;
use serde_json::{json, Value};

pub const FIELDS: &[Field] = &[
    Field { name: "access_token", label: "Channel access token", secret: true, optional: false },
    Field { name: "channel_secret", label: "Channel secret", secret: true, optional: false },
];

pub const STEPS: &str = "在 LINE Official Account Manager（manager.line.biz）建一个官方账号，在它的设置里启用 Messaging API，按提示选一个 provider。\n\
用同一个账号登录 LINE Developers Console（developers.line.biz/console），点开那个 provider 下面的 Messaging API channel：Basic settings 页上的 Channel secret，和 Messaging API 页最下面 Channel access token (long-lived) 点 Issue 得到的那一长串，都填在这里。\n\
在 Messaging API 页的 Webhook URL 点 Edit，填 {url} ，点 Update，再点 Verify（显示 Success 就对了），然后打开 Use webhook 的开关。\n\
在同一页把 Auto-reply messages 和 Greeting messages 都改成 Disabled（点 Edit 会打开 LINE Official Account Manager），不然官方账号自己会抢着回话。\n\
LINE 的免费方案每月只能主动发很少的消息（在日本是 200 条），你说话后一分钟内的第一条回复不算：机器人回得慢或者一次回好几条时会用到这个额度，用完后当月只有及时的第一条回复发得出去。\n\
用手机上的 LINE 扫 Messaging API 页上的二维码，加这个官方账号为好友，把配对码发给它。";

/// One text message holds 5000 characters as LINE counts them (UTF-16 units, two for an emoji): this many of
/// ours never come to more.
const MAX_TEXT: usize = 2500;
/// One call carries at most five messages.
const MAX_AT_ONCE: usize = 5;
/// Quick-reply buttons: at most 13, each with a label of at most 20 characters and at most 300 of data.
const MAX_BUTTONS: usize = 13;
const MAX_LABEL: usize = 20;
const MAX_DATA: usize = 300;
/// A reply token is good for a minute after its event arrived; later than this, it is not tried.
const REPLY_WITHIN: i64 = 50_000;

/// The Messaging API. `HC_LINE_API` points it elsewhere, for the tests.
fn api() -> String {
    std::env::var("HC_LINE_API").unwrap_or_else(|_| "https://api.line.me".into())
}

fn field<'a>(secret: &'a Value, name: &str) -> &'a str {
    secret[name].as_str().unwrap_or_default()
}

/// Now, in the milliseconds LINE counts time in.
fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// Calls the Messaging API (a GET of `path`, or `body` posted there) and gives back its status and answer. Not
/// through `hooked::ask`: LINE says 429 for a month's allowance used up as well as for asking too fast, and only
/// the answer's own words tell the two apart.
async fn call(secret: &Value, path: &str, body: Option<&Value>) -> Result<(u16, Value), Fault> {
    let url = format!("{}/v2/bot/{path}", api());
    let req = match body {
        Some(body) => hooked::http().post(url).json(body),
        None => hooked::http().get(url),
    };
    let resp = req.bearer_auth(field(secret, "access_token")).send().await.map_err(Fault::net)?;
    let status = resp.status().as_u16();
    Ok((status, resp.json().await.unwrap_or(Value::Null)))
}

/// What a refusal means for what to do next.
fn refused(status: u16, v: &Value) -> Fault {
    let said = v["message"].as_str().unwrap_or_default();
    match status {
        // The token was reissued or revoked, or never was one.
        401 => Fault::SignedOut,
        429 if said.contains("monthly limit") => Fault::Other("这个月 LINE 的主动消息额度用完了：下个月恢复，或者在 LINE Official Account Manager 里升级方案。这期间只有你说话后一分钟内的第一条回复发得出去。".into()),
        429 => Fault::Slow(5),
        _ => Fault::Other(format!("LINE 没有接受（{status}：{said}{}）。", v["details"][0]["message"].as_str().map(|d| format!("，{d}")).unwrap_or_default())),
    }
}

pub async fn check(secret: &Value) -> Result<Value, String> {
    let fault = match call(secret, "info", None).await {
        // The account's own id, its name, and the id people find it by.
        Ok((200, v)) => return Ok(json!({ "bot_user": v["userId"], "name": v["displayName"], "basic_id": v["basicId"] })),
        Ok((status, v)) => refused(status, &v),
        Err(fault) => fault,
    };
    Err(match fault {
        Fault::SignedOut => "LINE 不认这个 Channel access token：请检查是不是 Messaging API 页上 Issue 出来后完整复制的（重新 Issue 以后，旧的就失效了）。".into(),
        Fault::Slow(_) => "LINE 说问得太频繁了，请过一会儿再试。".into(),
        Fault::Other(e) => e,
    })
}

/// An event made longer ago than this is not heard.
const FRESH: i64 = 15 * 60;

pub fn receive(secret: &Value, asked: &Asked) -> Result<Received, u16> {
    // Signed with the channel secret, over the body as it came.
    let channel_secret = field(secret, "channel_secret");
    let theirs = base64::engine::general_purpose::STANDARD.decode(asked.header("x-line-signature")).unwrap_or_default();
    if channel_secret.is_empty() || !hooked::same(&hooked::hmac_sha256(channel_secret.as_bytes(), asked.body), &theirs) {
        return Err(401);
    }
    let v = asked.json().ok_or(400u16)?;
    let at = now();
    let mut events = vec![];
    // LINE checks the address by sending no events at all: the answer is the same 200.
    for e in v["events"].as_array().into_iter().flatten() {
        // Standby: something else answers for this account, and LINE asks this side to say nothing.
        if e["mode"] == "standby" {
            continue;
        }
        // An event made long ago (LINE can send one again after a failure) is not heard, nor an old request sent
        // again by someone else.
        if !e["timestamp"].as_i64().is_some_and(|ms| hooked::fresh(ms / 1000, FRESH)) {
            continue;
        }
        let mut event = Event {
            id: e["webhookEventId"].as_str().or(e["message"]["id"].as_str()).unwrap_or_default().to_string(),
            from: e["source"]["userId"].as_str().unwrap_or_default().to_string(),
            private: e["source"]["type"] == "user",
            // The token to answer with, and when its minute began.
            context: json!({ "reply": e["replyToken"], "at": at }),
            ..Default::default()
        };
        match (e["type"].as_str(), e["message"]["type"].as_str()) {
            (Some("message"), Some("text")) => event.text = e["message"]["text"].as_str().unwrap_or_default().to_string(),
            (Some("message"), other) => {
                let what = match other {
                    Some("image") => "一张图片",
                    Some("audio") => "一段语音",
                    Some("video") => "一段视频",
                    Some("file") => "一个文件",
                    Some("sticker") => "一个贴图",
                    Some("location") => "一个位置",
                    _ => "一条不是文字的消息",
                };
                event.unread.push(format!("{what}（LINE 里发来的这类消息这里还读不了）"));
            }
            // One of our own buttons, by the meaning it was sent with.
            (Some("postback"), _) => event.pressed = e["postback"]["data"].as_str().map(str::to_string),
            // Added as a friend, blocked, invited to a group: nothing said.
            _ => continue,
        }
        events.push(event);
    }
    Ok(Received { answer: Answer::ok(), events })
}

pub async fn send(secret: &Value, to: &str, context: &Value, out: &Outgoing) -> Result<(), Fault> {
    let mut messages: Vec<Value> = super::split(&out.text, MAX_TEXT).into_iter().map(|piece| json!({ "type": "text", "text": piece })).collect();
    // Buttons under the last piece, where they fit; where they do not, the words already say what to answer.
    let fit = |(label, what): &(String, String)| (1..=MAX_LABEL).contains(&label.encode_utf16().count()) && (1..=MAX_DATA).contains(&what.encode_utf16().count());
    if let Some(last) = messages.last_mut().filter(|_| !out.buttons.is_empty() && out.buttons.len() <= MAX_BUTTONS && out.buttons.iter().all(fit)) {
        // Pressing one says its label in the chat, and tells us its meaning.
        let items: Vec<Value> = out.buttons.iter().map(|(label, what)| json!({ "type": "action", "action": { "type": "postback", "label": label, "data": what, "displayText": label } })).collect();
        last["quickReply"] = json!({ "items": items });
    }
    let mut reply = context["reply"].as_str().filter(|_| context["at"].as_i64().is_some_and(|at| now() - at < REPLY_WITHIN));
    for batch in messages.chunks(MAX_AT_ONCE) {
        // ponytail: every answer to an event carries the same token, so each after the first is refused once
        // before it is pushed: one wasted call. Remember used tokens if that ever shows.
        if let Some(token) = reply.take() {
            match call(secret, "message/reply", Some(&json!({ "replyToken": token, "messages": batch }))).await? {
                (200, _) => continue,
                // Used by an earlier answer, or run out after all: pushed instead. A message LINE would not take
                // either way is refused again there, and said so.
                (400, _) => {}
                (status, v) => return Err(refused(status, &v)),
            }
        }
        let (status, v) = call(secret, "message/push", Some(&json!({ "to": to, "messages": batch }))).await?;
        if status != 200 {
            return Err(refused(status, &v));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderMap, HeaderValue};
    use std::sync::{Arc, Mutex};

    fn signed(channel_secret: &str, body: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        let sig = base64::engine::general_purpose::STANDARD.encode(hooked::hmac_sha256(channel_secret.as_bytes(), body.as_bytes()));
        h.insert("x-line-signature", HeaderValue::from_str(&sig).unwrap());
        h
    }

    fn got(secret: &Value, headers: &HeaderMap, body: &str) -> Result<Received, u16> {
        receive(secret, &Asked { method: "POST", query: "", headers, body: body.as_bytes() })
    }

    /// One webhook event, with what every event carries.
    fn event(id: &str, kind: &str, source: Value, more: Value) -> Value {
        let mut e = json!({ "type": kind, "mode": "active", "timestamp": now(), "webhookEventId": id, "deliveryContext": { "isRedelivery": false }, "source": source, "replyToken": format!("reply-{id}") });
        more.as_object().unwrap().iter().for_each(|(k, v)| e[k] = v.clone());
        e
    }

    fn webhook(events: Value) -> String {
        json!({ "destination": "Ubot", "events": events }).to_string()
    }

    #[test]
    fn a_message_is_heard_when_line_signed_it() {
        let secret = json!({ "channel_secret": "cs-1" });
        let user = json!({ "type": "user", "userId": "Uboss" });
        let body = webhook(json!([event("01H1", "message", user, json!({ "message": { "id": "444", "type": "text", "text": "把首页标题改了", "quoteToken": "q" } }))]));
        let before = now();
        let ok = got(&secret, &signed("cs-1", &body), &body).unwrap();
        assert_eq!(ok.answer, Answer::ok());
        let at = ok.events[0].context["at"].as_i64().unwrap();
        assert!((before..=now()).contains(&at), "the minute of the reply token begins when the event arrives");
        assert_eq!(ok.events, vec![Event { id: "01H1".into(), from: "Uboss".into(), private: true, text: "把首页标题改了".into(), context: json!({ "reply": "reply-01H1", "at": at }), ..Default::default() }]);
        assert_eq!(got(&secret, &signed("another", &body), &body), Err(401), "another secret");
        assert_eq!(got(&secret, &signed("cs-1", "{}"), &body), Err(401), "signed for another body");
        assert_eq!(got(&secret, &HeaderMap::new(), &body), Err(401), "not signed");
        assert_eq!(got(&json!({}), &signed("", &body), &body), Err(401), "no secret is no key");
        assert_eq!(got(&secret, &signed("cs-1", "not json"), "not json"), Err(400));
        // The address check: signed like the rest, with nothing in it.
        let check = webhook(json!([]));
        assert_eq!(got(&secret, &signed("cs-1", &check), &check).unwrap(), Received::only(Answer::ok()));
        assert_eq!(got(&secret, &signed("another", &check), &check), Err(401));
    }

    #[test]
    fn several_events_of_several_kinds_come_in_one_request() {
        let secret = json!({ "channel_secret": "cs-1" });
        let user = json!({ "type": "user", "userId": "Uboss" });
        let mut quiet = event("01H7", "message", user.clone(), json!({ "message": { "id": "7", "type": "text", "text": "别人在答" } }));
        quiet["mode"] = json!("standby");
        let body = webhook(json!([
            event("01H2", "message", json!({ "type": "group", "groupId": "C1", "userId": "Uboss" }), json!({ "message": { "id": "2", "type": "text", "text": "群里的话" } })),
            event("01H3", "message", json!({ "type": "room", "roomId": "R1", "userId": "Uboss" }), json!({ "message": { "id": "3", "type": "text", "text": "多人聊天里的话" } })),
            event("01H4", "message", user.clone(), json!({ "message": { "id": "4", "type": "sticker", "packageId": "1", "stickerId": "2" } })),
            event("01H5", "postback", user.clone(), json!({ "postback": { "data": "yes:7" } })),
            event("01H6", "follow", user.clone(), json!({})),
            quiet,
        ]));
        let e = got(&secret, &signed("cs-1", &body), &body).unwrap().events;
        assert_eq!(e.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["01H2", "01H3", "01H4", "01H5"], "a new friend and a standby event are nothing said");
        assert!(!e[0].private && !e[1].private, "said in a group or among several");
        assert!(e[2].private && e[2].text.is_empty() && e[2].unread[0].starts_with("一个贴图"));
        assert_eq!((e[3].pressed.as_deref(), e[3].from.as_str(), e[3].private, e[3].context["reply"].as_str()), (Some("yes:7"), "Uboss", true, Some("reply-01H5")));
    }

    /// What the stand-in was asked (the path and the body), and the reply tokens it has taken.
    #[derive(Default)]
    struct Line {
        calls: Vec<(String, Value)>,
        used: Vec<String>,
    }

    /// LINE's Messaging API, as far as these calls go: a reply token is taken once, and never one named `old`.
    async fn stand_in(line: Arc<Mutex<Line>>) -> String {
        use axum::extract::{Path, State};
        use axum::http::StatusCode;
        use axum::routing::{get, post};
        use axum::Json;
        type Said = (StatusCode, Json<Value>);
        fn known(headers: &HeaderMap) -> Option<Said> {
            (headers.get("authorization").and_then(|v| v.to_str().ok()) != Some("Bearer line-token")).then(|| (StatusCode::UNAUTHORIZED, Json(json!({ "message": "Authentication failed. Confirm that the access token in the authorization header is valid." }))))
        }
        async fn info(headers: HeaderMap) -> Said {
            known(&headers).unwrap_or((StatusCode::OK, Json(json!({ "userId": "Ubot", "basicId": "@216ru", "displayName": "Example name", "chatMode": "bot", "markAsReadMode": "auto" }))))
        }
        async fn message(State(line): State<Arc<Mutex<Line>>>, Path(how): Path<String>, headers: HeaderMap, Json(body): Json<Value>) -> Said {
            let mut line = line.lock().unwrap();
            line.calls.push((how.clone(), body.clone()));
            if let Some(no) = known(&headers) {
                return no;
            }
            let no = |status: StatusCode, message: &str| (status, Json(json!({ "message": message })));
            if how == "reply" {
                let token = body["replyToken"].as_str().unwrap_or_default().to_string();
                if token == "old" || line.used.contains(&token) {
                    return no(StatusCode::BAD_REQUEST, "Invalid reply token");
                }
                line.used.push(token);
            }
            match body["to"].as_str() {
                Some("Ufull") => no(StatusCode::TOO_MANY_REQUESTS, "You have reached your monthly limit."),
                Some("Ufast") => no(StatusCode::TOO_MANY_REQUESTS, "The API rate limit has been exceeded. Try again later."),
                Some("Unobody") => (StatusCode::BAD_REQUEST, Json(json!({ "message": "The request body has 1 error(s)", "details": [{ "message": "The property, 'to', in the request body is invalid", "property": "to" }] }))),
                _ => (StatusCode::OK, Json(json!({ "sentMessages": [{ "id": "461230966842064897" }] }))),
            }
        }
        let app = axum::Router::new().route("/v2/bot/info", get(info)).route("/v2/bot/message/{how}", post(message)).with_state(line);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        base
    }

    #[tokio::test]
    async fn the_first_answer_replies_and_the_rest_is_pushed() {
        let line: Arc<Mutex<Line>> = Default::default();
        // Set before anything reads it; this test is the only one that does.
        std::env::set_var("HC_LINE_API", stand_in(line.clone()).await);
        let secret = json!({ "access_token": "line-token", "channel_secret": "cs-1" });
        let gone = json!({ "access_token": "reissued", "channel_secret": "cs-1" });

        assert_eq!(check(&secret).await, Ok(json!({ "bot_user": "Ubot", "name": "Example name", "basic_id": "@216ru" })));
        assert!(check(&gone).await.unwrap_err().contains("Channel access token"));

        let said = |text: &str, buttons: &[(&str, &str)]| Outgoing { text: text.into(), buttons: buttons.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect() };
        let since = |from: usize| line.lock().unwrap().calls[from..].to_vec();
        let mark = || line.lock().unwrap().calls.len();
        let fresh = |token: &str| json!({ "reply": token, "at": now() });

        // Two answers to one event: the first replies, the second finds the token used and is pushed.
        let (at, context) = (mark(), fresh("r1"));
        send(&secret, "Uboss", &context, &said("改好了。", &[])).await.unwrap();
        assert_eq!(since(at), [("reply".to_string(), json!({ "replyToken": "r1", "messages": [{ "type": "text", "text": "改好了。" }] }))]);
        let at = mark();
        send(&secret, "Uboss", &context, &said("要发布 2 处改动。", &[("同意发布", "yes:7"), ("先不发布", "no:7")])).await.unwrap();
        let quick = json!({ "items": [
            { "type": "action", "action": { "type": "postback", "label": "同意发布", "data": "yes:7", "displayText": "同意发布" } },
            { "type": "action", "action": { "type": "postback", "label": "先不发布", "data": "no:7", "displayText": "先不发布" } }] });
        let pushed = json!({ "to": "Uboss", "messages": [{ "type": "text", "text": "要发布 2 处改动。", "quickReply": quick }] });
        assert_eq!(since(at).iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["reply", "push"]);
        assert_eq!(since(at)[1].1, pushed);

        // An answer that took longer than the token lasts, or to an event that brought none: pushed, and the
        // token not tried.
        for context in [json!({ "reply": "r2", "at": now() - 120_000 }), json!({ "reply": null, "at": now() }), json!({})] {
            let at = mark();
            send(&secret, "Uboss", &context, &said("慢了一点。", &[])).await.unwrap();
            assert_eq!(since(at), [("push".to_string(), json!({ "to": "Uboss", "messages": [{ "type": "text", "text": "慢了一点。" }] }))]);
        }
        // A token LINE no longer takes, though it looked fresh.
        let at = mark();
        send(&secret, "Uboss", &fresh("old"), &said("x", &[])).await.unwrap();
        assert_eq!(since(at).iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["reply", "push"]);

        // A long answer: five pieces in the reply, the rest pushed, the buttons under the very last.
        let at = mark();
        let long = (1..=7).map(|n| format!("第 {n} 段。{}", "字".repeat(MAX_TEXT - 10))).collect::<Vec<_>>().join("\n\n");
        send(&secret, "Uboss", &fresh("r3"), &said(&long, &[("撤回这次发布", "undo:3")])).await.unwrap();
        let calls = since(at);
        assert_eq!(calls.iter().map(|c| (c.0.as_str(), c.1["messages"].as_array().unwrap().len())).collect::<Vec<_>>(), [("reply", 5), ("push", 2)]);
        assert!(calls[0].1["messages"].as_array().unwrap().iter().all(|m| m["quickReply"].is_null()) && calls[1].1["messages"][0]["quickReply"].is_null());
        assert_eq!(calls[1].1["messages"][1]["quickReply"]["items"][0]["action"]["data"], "undo:3");

        // Buttons that would not fit go as words alone.
        let at = mark();
        send(&secret, "Uboss", &json!({}), &said("要发布吗？", &[("一个长得放不进按钮里的说法，超过了二十个字的上限", "yes:1")])).await.unwrap();
        assert_eq!(since(at)[0].1["messages"], json!([{ "type": "text", "text": "要发布吗？" }]));

        // What LINE refuses, as far as it changes what to do next.
        assert_eq!(send(&gone, "Uboss", &fresh("r4"), &said("x", &[])).await, Err(Fault::SignedOut));
        assert_eq!(send(&gone, "Uboss", &json!({}), &said("x", &[])).await, Err(Fault::SignedOut));
        assert_eq!(send(&secret, "Ufast", &json!({}), &said("x", &[])).await, Err(Fault::Slow(5)));
        assert!(matches!(send(&secret, "Ufull", &json!({}), &said("x", &[])).await, Err(Fault::Other(e)) if e.contains("额度")));
        assert_eq!(send(&secret, "Unobody", &json!({}), &said("x", &[])).await, Err(Fault::Other("LINE 没有接受（400：The request body has 1 error(s)，The property, 'to', in the request body is invalid）。".into())));
    }
}
