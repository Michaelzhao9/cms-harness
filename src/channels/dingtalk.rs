//! DingTalk (钉钉), as the robot of an internal app in HTTP mode: DingTalk POSTs each message a person sends the
//! robot to the connection's address. An answer goes back to the address the message itself carries
//! (`sessionWebhook`, good for about an hour and a half), and when that one is past or refuses, through the
//! robot's one-to-one message API with the app's access token.
//!
//! How a request is known to be DingTalk's: its `timestamp` header (milliseconds, within minutes of now) and its
//! `sign` header, the Base64 of the HMAC-SHA256 of `timestamp + "\n" + Client Secret`, keyed by the Client
//! Secret. That signature does not cover the body: what keeps a body from being someone else's is that the two
//! headers only ever travel, under TLS, to an address that only DingTalk was given.

use super::hooked::{self, Answer, Asked, Event, Field, Received};
use super::link::Outgoing;
use super::Fault;
use base64::Engine;
use serde_json::{json, Value};

pub const FIELDS: &[Field] = &[
    Field { name: "client_id", label: "Client ID（原 AppKey）", secret: false, optional: false },
    Field { name: "client_secret", label: "Client Secret（原 AppSecret）", secret: true, optional: false },
];

pub const STEPS: &str = "在钉钉开发者后台（open-dev.dingtalk.com）的「应用开发 → 企业内部应用 → 钉钉应用」里点「创建应用」。\n\
在应用的「凭证与基础信息」里找到 Client ID（原 AppKey）和 Client Secret（原 AppSecret），填在这里。\n\
在「应用能力 → 添加应用能力」里加上「机器人」，打开机器人配置，把名称、图标这些必填的填好，「消息接收模式」选「HTTP 模式」，「消息接收地址」填 {url} ，点「发布」。\n\
在「权限管理」里搜索「企业内机器人发送消息权限」，点「申请权限」。\n\
在「版本管理与发布」里点「创建新版本」，发布内容里勾上机器人，可见范围里要有你自己，保存并发布（应用没发布，钉钉不说消息是谁发的，机器人就不会回话）。\n\
在钉钉的搜索框里搜这个机器人的名字，点开和它的聊天，把配对码发给它。";

/// One message's text. DingTalk publishes no limit for a text; a long answer reads better in pieces anyway.
const MAX_TEXT: usize = 2000;
/// How far the signed time may be from now. DingTalk itself allows an hour; its servers send the time as it is,
/// and the body is not part of what is signed, so a signature seen once would be good for any message until it
/// ran out: minutes here, not an hour.
const FRESH: i64 = 5 * 60;
/// An address in a message is not used this close (milliseconds) to the time it runs out.
const MARGIN: i64 = 10_000;

/// The Open API, and the older host that the address inside a message is on. `HC_DINGTALK_API` points both
/// elsewhere, for the tests.
fn hosts() -> (String, String) {
    match std::env::var("HC_DINGTALK_API") {
        Ok(test) => (test.clone(), test),
        Err(_) => ("https://api.dingtalk.com".into(), "https://oapi.dingtalk.com".into()),
    }
}

fn field<'a>(secret: &'a Value, name: &str) -> &'a str {
    secret[name].as_str().unwrap_or_default()
}

/// The name the app's access token is kept under.
fn kept(secret: &Value) -> String {
    format!("dingtalk:{}", field(secret, "client_id"))
}

/// What the Open API refused with: a `code` in words and a `message`. Its pages write the two names both with a
/// small and with a capital letter.
fn fault(v: &Value) -> Fault {
    let code = v["code"].as_str().or(v["Code"].as_str()).unwrap_or_default();
    match code {
        "invalidClientIdOrSecret" => Fault::SignedOut,
        // Too many calls in a second, or in a minute.
        c if c.contains("QpsLimit") => Fault::Slow(1),
        c if c.contains("QpmLimit") => Fault::Slow(60),
        "Forbidden.AccessDenied.AccessTokenPermissionDenied" => Fault::Other("钉钉说这个应用还没有发消息的权限：请在应用的「权限管理」里申请「企业内机器人发送消息权限」。".into()),
        "Forbidden.AccessDenied.ApiCountLimitForOrg" => Fault::Other("这个月调用钉钉接口的次数用完了：下个月会恢复，或者给钉钉升级版本。".into()),
        "Forbidden.AccessDenied.IpNotInWhiteList" => Fault::Other("钉钉说这台服务器的 IP 不在应用的白名单里：请检查应用里配置的「服务器出口 IP」。".into()),
        _ => Fault::Other(format!("钉钉没有接受（{code}：{}）。", v["message"].as_str().or(v["Message"].as_str()).unwrap_or_default())),
    }
}

/// The app's access token, good for two hours and kept until then.
async fn access_token(secret: &Value) -> Result<String, Fault> {
    let (id, app_secret) = (field(secret, "client_id").to_string(), field(secret, "client_secret").to_string());
    hooked::token(&kept(secret), || async move {
        let (_, v) = hooked::ask(hooked::http().post(format!("{}/v1.0/oauth2/accessToken", hosts().0)).json(&json!({ "appKey": id, "appSecret": app_secret }))).await?;
        match v["accessToken"].as_str() {
            Some(t) => Ok((t.to_string(), v["expireIn"].as_u64().unwrap_or(7200))),
            None => Err(fault(&v)),
        }
    })
    .await
}

pub async fn check(secret: &Value) -> Result<Value, String> {
    hooked::forget_token(&kept(secret));
    match access_token(secret).await {
        Ok(_) => Ok(json!({})),
        Err(Fault::SignedOut) => Err("钉钉不认这组 Client ID 和 Client Secret：请检查是不是从「凭证与基础信息」里完整复制的。".into()),
        Err(Fault::Slow(_)) => Err("钉钉说问得太频繁了，请过一会儿再试。".into()),
        Err(Fault::Other(e)) => Err(e),
    }
}

pub fn receive(secret: &Value, asked: &Asked) -> Result<Received, u16> {
    // Signed with the app's secret, and signed within the hour.
    let (app_secret, timestamp) = (field(secret, "client_secret"), asked.header("timestamp"));
    if app_secret.is_empty() || !timestamp.parse::<i64>().is_ok_and(|ms| hooked::fresh(ms / 1000, FRESH)) {
        return Err(401);
    }
    let ours = base64::engine::general_purpose::STANDARD.encode(hooked::hmac_sha256(app_secret.as_bytes(), format!("{timestamp}\n{app_secret}").as_bytes()));
    if !hooked::same(ours.as_bytes(), asked.header("sign").as_bytes()) {
        return Err(401);
    }
    let v = asked.json().ok_or(400u16)?;
    // Not a message: DingTalk also writes here to say an organization's quota has run out.
    let Some(kind) = v["msgtype"].as_str() else { return Ok(Received::only(Answer::ok())) };
    let mut event = Event {
        id: v["msgId"].as_str().unwrap_or_default().to_string(),
        // The person's userId in the organization, which the message API can write to. DingTalk gives it only
        // once the app is published; until then nobody is heard.
        from: v["senderStaffId"].as_str().unwrap_or_default().to_string(),
        private: v["conversationType"] == "1",
        context: json!({ "webhook": v["sessionWebhook"], "until": v["sessionWebhookExpiredTime"], "robot": v["robotCode"] }),
        ..Default::default()
    };
    match kind {
        "text" => event.text = v["text"]["content"].as_str().unwrap_or_default().trim().to_string(),
        // Words and pictures in one message: the words are read.
        "richText" => {
            let parts = v["content"]["richText"].as_array().map(Vec::as_slice).unwrap_or_default();
            event.text = parts.iter().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join("").trim().to_string();
            if parts.iter().any(|p| p["text"].is_null()) {
                event.unread.push("一起发来的图片（钉钉里发来的图片这里还读不了）".into());
            }
        }
        "picture" => event.unread.push("一张图片（钉钉里发来的图片这里还读不了）".into()),
        "audio" => event.unread.push("一段语音（钉钉里发来的语音这里还读不了）".into()),
        "video" => event.unread.push("一段视频（钉钉里发来的视频这里还读不了）".into()),
        "file" => event.unread.push(format!("一个文件「{}」（钉钉里发来的文件这里还读不了）", v["content"]["fileName"].as_str().unwrap_or_default())),
        other => event.unread.push(format!("一条不是文字的消息（{other}，这里还读不了）")),
    }
    Ok(Received { answer: Answer::ok(), events: vec![event] })
}

/// One piece of text to one person through the robot's one-to-one message API.
async fn direct(secret: &Value, robot: &str, to: &str, piece: &str) -> Result<(), Fault> {
    let body = json!({ "robotCode": robot, "userIds": [to], "msgKey": "sampleText", "msgParam": json!({ "content": piece }).to_string() });
    for last in [false, true] {
        let token = access_token(secret).await?;
        let (status, v) = hooked::ask(hooked::http().post(format!("{}/v1.0/robot/oToMessages/batchSend", hosts().0)).header("x-acs-dingtalk-access-token", token).json(&body)).await?;
        let named = |list: &str| v[list].as_array().is_some_and(|ids| ids.iter().any(|id| id == to));
        return match v["code"].as_str().or(v["Code"].as_str()) {
            // Taken, though not always delivered: the person may be held back or unknown.
            None if status == 200 && named("flowControlledStaffIdList") => Err(Fault::Slow(60)),
            None if status == 200 && named("invalidStaffIdList") => Err(Fault::Other("钉钉说找不到这个人：请检查应用的可见范围里有没有他。".into())),
            None if status == 200 => Ok(()),
            // The token ran out early: once more with a new one.
            Some("InvalidAuthentication" | "invalidParameter.token.invalid" | "token.notExisted") if !last => {
                hooked::forget_token(&kept(secret));
                continue;
            }
            _ => Err(fault(&v)),
        };
    }
    Ok(())
}

pub async fn send(secret: &Value, to: &str, context: &Value, out: &Outgoing) -> Result<(), Fault> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
    // The address the message came with, while it has not run out, and only on DingTalk's own host: the body
    // that named it was not signed.
    let on_dingtalk = format!("{}/robot/sendBySession?", hosts().1);
    let mut webhook = context["webhook"].as_str().filter(|w| w.starts_with(&on_dingtalk) && context["until"].as_i64().is_some_and(|until| until - MARGIN > now));
    for piece in super::split(&out.text, MAX_TEXT) {
        if let Some(url) = webhook {
            let (_, v) = hooked::ask(hooked::http().post(url).json(&json!({ "msgtype": "text", "text": { "content": piece } }))).await?;
            if v["errcode"] == 0 || v["errcode"] == "0" {
                continue;
            }
            // Refused, whatever the reason: this piece and the rest go the other way.
            webhook = None;
        }
        direct(secret, context["robot"].as_str().unwrap_or_default(), to, &piece).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderMap, HeaderValue};
    use std::sync::{Arc, Mutex};

    fn now() -> i64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64
    }

    fn signed(app_secret: &str, at: i64) -> HeaderMap {
        let mut h = HeaderMap::new();
        let sign = base64::engine::general_purpose::STANDARD.encode(hooked::hmac_sha256(app_secret.as_bytes(), format!("{at}\n{app_secret}").as_bytes()));
        h.insert("timestamp", HeaderValue::from_str(&at.to_string()).unwrap());
        h.insert("sign", HeaderValue::from_str(&sign).unwrap());
        h
    }

    /// A message as DingTalk's page shows one, with what differs between kinds put over it.
    fn message(over: Value) -> String {
        let mut v = json!({ "conversationId": "cid1", "chatbotUserId": "$:LWCP_v1:$bot", "msgId": "msg1", "senderNick": "小钉", "senderStaffId": "manager42",
            "sessionWebhookExpiredTime": 1708332604316i64, "createAt": 1708327204136i64, "conversationType": "1", "senderId": "$:LWCP_v1:$boss",
            "sessionWebhook": "https://oapi.dingtalk.com/robot/sendBySession?session=s1", "text": { "content": " 把首页标题改了 " }, "robotCode": "dingrobot1", "msgtype": "text" });
        over.as_object().unwrap().iter().for_each(|(k, val)| v[k] = val.clone());
        v.to_string()
    }

    fn got(secret: &Value, headers: &HeaderMap, body: &str) -> Result<Received, u16> {
        receive(secret, &Asked { method: "POST", query: "", headers, body: body.as_bytes() })
    }

    #[test]
    fn a_message_to_the_robot_is_heard_when_dingtalk_signed_it_within_the_hour() {
        let secret = json!({ "client_id": "dingapp1", "client_secret": "sec-1" });
        let body = message(json!({}));
        let ok = got(&secret, &signed("sec-1", now()), &body).unwrap();
        let context = json!({ "webhook": "https://oapi.dingtalk.com/robot/sendBySession?session=s1", "until": 1708332604316i64, "robot": "dingrobot1" });
        assert_eq!(ok.events, vec![Event { id: "msg1".into(), from: "manager42".into(), private: true, text: "把首页标题改了".into(), context, ..Default::default() }]);
        assert_eq!(ok.answer, Answer::ok());
        assert_eq!(got(&secret, &signed("another", now()), &body), Err(401), "another secret");
        assert_eq!(got(&secret, &signed("sec-1", now() - 10 * 60 * 1000), &body), Err(401), "signed ten minutes ago: the body is not signed, so the time has to be now");
        assert_eq!(got(&secret, &HeaderMap::new(), &body), Err(401));
        assert_eq!(got(&json!({ "client_secret": "" }), &signed("", now()), &body), Err(401), "no secret signs nothing");
        assert_eq!(got(&secret, &signed("sec-1", now()), "not json"), Err(400));
        // A group, an app not published yet (nobody is named), and the notice that carries no message.
        assert!(!got(&secret, &signed("sec-1", now()), &message(json!({ "conversationType": "2" }))).unwrap().events[0].private);
        assert!(got(&secret, &signed("sec-1", now()), &message(json!({ "senderStaffId": null }))).unwrap().events[0].from.is_empty());
        let notice = json!({ "errorCode": 20001, "errorMessage": "当前我的消息服务已经暂停" }).to_string();
        assert_eq!(got(&secret, &signed("sec-1", now()), &notice).unwrap(), Received::only(Answer::ok()));
    }

    #[test]
    fn what_is_not_words_is_named_and_not_read() {
        let secret = json!({ "client_secret": "sec-1" });
        let heard = |over: Value| got(&secret, &signed("sec-1", now()), &message(over)).unwrap().events.remove(0);
        let picture = heard(json!({ "msgtype": "picture", "text": null, "content": { "downloadCode": "c" } }));
        assert!(picture.text.is_empty() && picture.unread.len() == 1);
        let file = heard(json!({ "msgtype": "file", "text": null, "content": { "downloadCode": "c", "fileName": "报价.pdf" } }));
        assert!(file.unread[0].contains("报价.pdf"));
        let mixed = heard(json!({ "msgtype": "richText", "text": null, "content": { "richText": [{ "text": "看这张图，" }, { "type": "picture", "downloadCode": "c" }, { "text": "换到首页" }] } }));
        assert_eq!((mixed.text.as_str(), mixed.unread.len()), ("看这张图，换到首页", 1));
        assert_eq!(heard(json!({ "msgtype": "audio" })).unread.len(), 1);
    }

    /// What the stand-in was asked: which way, and with what.
    type Calls = Arc<Mutex<Vec<(&'static str, Value)>>>;

    #[tokio::test]
    async fn answers_go_to_the_messages_own_address_and_otherwise_through_the_api() {
        use axum::extract::{Query, State};
        use axum::routing::post;
        use axum::Json;
        use std::collections::HashMap;

        let calls: Calls = Default::default();
        let app = axum::Router::new()
            .route(
                "/v1.0/oauth2/accessToken",
                post(|Json(v): Json<Value>| async move {
                    if v == json!({ "appKey": "dingapp1", "appSecret": "sec-1" }) {
                        (axum::http::StatusCode::OK, Json(json!({ "accessToken": "at-1", "expireIn": 7200 })))
                    } else {
                        (axum::http::StatusCode::BAD_REQUEST, Json(json!({ "code": "invalidClientIdOrSecret", "message": "无效的clientId或者clientSecret" })))
                    }
                }),
            )
            .route(
                "/robot/sendBySession",
                post(|State(calls): State<Calls>, Query(q): Query<HashMap<String, String>>, Json(v): Json<Value>| async move {
                    calls.lock().unwrap().push(("webhook", v));
                    Json(if q["session"] == "good" { json!({ "errcode": 0, "errmsg": "ok" }) } else { json!({ "errcode": 400102, "errmsg": "机器人已停用" }) })
                }),
            )
            .route(
                "/v1.0/robot/oToMessages/batchSend",
                post(|State(calls): State<Calls>, headers: HeaderMap, Json(v): Json<Value>| async move {
                    if headers.get("x-acs-dingtalk-access-token").is_none_or(|t| t != "at-1") {
                        return (axum::http::StatusCode::BAD_REQUEST, Json(json!({ "code": "InvalidAuthentication", "message": "不合法的access_token" })));
                    }
                    let stranger = v["userIds"] == json!(["stranger"]);
                    calls.lock().unwrap().push(("api", v));
                    (axum::http::StatusCode::OK, Json(json!({ "processQueryKey": "k", "invalidStaffIdList": if stranger { json!(["stranger"]) } else { json!([]) }, "flowControlledStaffIdList": [] })))
                }),
            )
            .with_state(calls.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        // This module's one test that calls out is the only one that reads it.
        std::env::set_var("HC_DINGTALK_API", &base);

        let secret = json!({ "client_id": "dingapp1", "client_secret": "sec-1" });
        assert_eq!(check(&secret).await, Ok(json!({})));
        let refused = check(&json!({ "client_id": "dingapp1", "client_secret": "not-it" })).await.unwrap_err();
        assert!(refused.contains("Client Secret") && !refused.contains("not-it"), "{refused}");

        let say = |text: &str| Outgoing { text: text.to_string(), buttons: vec![] };
        let context = |session: &str, until: i64| json!({ "webhook": format!("{base}/robot/sendBySession?session={session}"), "until": until, "robot": "dingrobot1" });
        let taken = || std::mem::take(&mut *calls.lock().unwrap());
        // While the message's own address is good, nothing else is asked.
        send(&secret, "manager42", &context("good", now() + 60_000), &say("改好了")).await.unwrap();
        assert_eq!(taken(), [("webhook", json!({ "msgtype": "text", "text": { "content": "改好了" } }))]);
        // Past its time: the API, to the person, as the robot the message named.
        let direct = ("api", json!({ "robotCode": "dingrobot1", "userIds": ["manager42"], "msgKey": "sampleText", "msgParam": "{\"content\":\"改好了\"}" }));
        send(&secret, "manager42", &context("good", now() - 1), &say("改好了")).await.unwrap();
        assert_eq!(taken(), std::slice::from_ref(&direct));
        // Refused there: the same words go through the API, and the rest of the answer does not try the address again.
        let long = format!("{}\n\n{}", "一".repeat(MAX_TEXT), "二".repeat(10));
        send(&secret, "manager42", &context("stopped", now() + 60_000), &say(&long)).await.unwrap();
        assert_eq!(taken().iter().map(|c| c.0).collect::<Vec<_>>(), ["webhook", "api", "api"]);
        // An address that is not DingTalk's is never written to.
        let elsewhere = json!({ "webhook": "https://oapi.dingtalk.com.example.net/robot/sendBySession?session=good", "until": now() + 60_000, "robot": "dingrobot1" });
        send(&secret, "manager42", &elsewhere, &say("改好了")).await.unwrap();
        assert_eq!(taken(), [direct]);
        // Someone DingTalk does not know is said so, not passed over.
        assert!(matches!(send(&secret, "stranger", &json!({ "robot": "dingrobot1" }), &say("在吗")).await, Err(Fault::Other(_))));
    }
}
