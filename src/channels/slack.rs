//! Slack, as an app with a bot user: Slack sends each direct message to the connection's address through its
//! Events API and each button press through Interactivity, both signed with the app's signing secret
//! (`X-Slack-Signature` = `v0=` and the HMAC-SHA256 of `v0:<timestamp>:<body>`); answers go out with
//! `chat.postMessage` and the bot's token.

use super::hooked::{self, Answer, Asked, Event, Field, Received};
use super::link::Outgoing;
use super::Fault;
use serde_json::{json, Value};

pub const FIELDS: &[Field] = &[
    Field { name: "bot_token", label: "Bot User OAuth Token", secret: true, optional: false },
    Field { name: "signing_secret", label: "Signing Secret", secret: true, optional: false },
];

pub const STEPS: &str = "在 api.slack.com/apps 点 Create New App（From scratch），选你的工作区。\n\
在 OAuth & Permissions 的 Bot Token Scopes 里加上 chat:write 和 im:history，点 Install to Workspace，把得到的 Bot User OAuth Token（xoxb- 开头）填在这里；Basic Information 里的 Signing Secret 也填在这里。\n\
在 Event Subscriptions 里打开开关，Request URL 填 {url} ，在 Subscribe to bot events 里加上 message.im，保存。\n\
在 Interactivity & Shortcuts 里打开开关，Request URL 也填 {url} （「同意发布」这些按钮要用它）。\n\
在 App Home 里勾上「Allow users to send Slash commands and messages from the messages tab」，然后在 Slack 里找到这个应用，把配对码发给它。";

/// One message's text. Slack takes much more, but a block of text with buttons under it holds 3000 characters.
const MAX_TEXT: usize = 2900;
/// A request older than this is not Slack asking now: someone is sending an old one again.
const FRESH: i64 = 5 * 60;

/// The Web API. `HC_SLACK_API` points it elsewhere, for the tests.
fn api() -> String {
    std::env::var("HC_SLACK_API").unwrap_or_else(|_| "https://slack.com".into())
}

/// Calls one method of the Web API and gives back its answer.
async fn call(secret: &Value, method: &str, body: Value) -> Result<Value, Fault> {
    let (_, v) = hooked::ask(hooked::http().post(format!("{}/api/{method}", api())).bearer_auth(secret["bot_token"].as_str().unwrap_or_default()).json(&body)).await?;
    if v["ok"] == true {
        return Ok(v);
    }
    Err(match v["error"].as_str().unwrap_or_default() {
        // The token was revoked, the app removed, or it never was a token.
        "invalid_auth" | "not_authed" | "account_inactive" | "token_revoked" | "token_expired" => Fault::SignedOut,
        "ratelimited" => Fault::Slow(5),
        other => Fault::Other(format!("Slack 没有接受（{other}）。")),
    })
}

pub async fn check(secret: &Value) -> Result<Value, String> {
    match call(secret, "auth.test", json!({})).await {
        // The bot's own id: what it says itself is never taken for a person's message.
        Ok(v) => Ok(json!({ "bot_user": v["user_id"], "team": v["team"] })),
        Err(Fault::SignedOut) => Err("Slack 不认这个 Token：请检查是不是 xoxb- 开头的 Bot User OAuth Token，完整复制的。".into()),
        Err(Fault::Slow(_)) => Err("Slack 说问得太频繁了，请过一会儿再试。".into()),
        Err(Fault::Other(e)) => Err(e),
    }
}

pub fn receive(secret: &Value, asked: &Asked) -> Result<Received, u16> {
    // Signed, and signed now.
    let timestamp = asked.header("x-slack-request-timestamp");
    if !timestamp.parse::<i64>().is_ok_and(|t| hooked::fresh(t, FRESH)) {
        return Err(401);
    }
    let mut signed = format!("v0:{timestamp}:").into_bytes();
    signed.extend_from_slice(asked.body);
    let ours = format!("v0={}", hex::encode(hooked::hmac_sha256(secret["signing_secret"].as_str().unwrap_or_default().as_bytes(), &signed)));
    if !hooked::same(ours.as_bytes(), asked.header("x-slack-signature").as_bytes()) {
        return Err(401);
    }
    // A button press comes as a form with the JSON in one field.
    if asked.header("content-type").starts_with("application/x-www-form-urlencoded") {
        let payload = crate::func::pairs(&String::from_utf8_lossy(asked.body)).into_iter().find(|(k, _)| k == "payload").and_then(|(_, v)| serde_json::from_str::<Value>(&v).ok()).ok_or(400u16)?;
        let pressed = payload["actions"][0]["value"].as_str().map(str::to_string);
        if payload["type"] != "block_actions" || pressed.is_none() {
            return Ok(Received::only(Answer::ok()));
        }
        let channel = &payload["channel"]["id"];
        return Ok(Received {
            answer: Answer::ok(),
            events: vec![Event {
                id: format!("{}:{}", payload["trigger_id"].as_str().unwrap_or_default(), payload["actions"][0]["action_ts"].as_str().unwrap_or_default()),
                from: payload["user"]["id"].as_str().unwrap_or_default().to_string(),
                // Buttons are only ever sent into a direct message, and a direct message's channel starts with D.
                private: channel.as_str().is_some_and(|c| c.starts_with('D')),
                pressed,
                context: json!({ "channel": channel }),
                ..Default::default()
            }],
        });
    }
    let v = asked.json().ok_or(400u16)?;
    // Slack checks the address by asking it to say a word back.
    if v["type"] == "url_verification" {
        return Ok(Received::only(Answer::text(v["challenge"].as_str().unwrap_or_default())));
    }
    let e = &v["event"];
    // A person's own message: not the bot's, not an edit, a deletion or a join.
    let theirs = v["type"] == "event_callback" && e["type"] == "message" && e["bot_id"].is_null() && matches!(e["subtype"].as_str(), None | Some("file_share")) && e["user"] != secret["bot_user"];
    if !theirs {
        return Ok(Received::only(Answer::ok()));
    }
    let mut event = Event {
        id: v["event_id"].as_str().or(e["client_msg_id"].as_str()).unwrap_or_default().to_string(),
        from: e["user"].as_str().unwrap_or_default().to_string(),
        private: e["channel_type"] == "im",
        text: unescape(e["text"].as_str().unwrap_or_default()),
        context: json!({ "channel": e["channel"] }),
        ..Default::default()
    };
    if e["files"].as_array().is_some_and(|f| !f.is_empty()) {
        event.unread.push("一起发来的文件或图片（Slack 里发来的文件这里还读不了）".into());
    }
    Ok(Received { answer: Answer::ok(), events: vec![event] })
}

/// Slack writes `&`, `<` and `>` as entities in what it sends, and wants them so in what it is sent.
fn unescape(text: &str) -> String {
    text.replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

pub async fn send(secret: &Value, to: &str, context: &Value, out: &Outgoing) -> Result<(), Fault> {
    // The direct message the event came from; without one, the person's own id opens theirs.
    let channel = context["channel"].as_str().unwrap_or(to);
    let pieces = super::split(&out.text, MAX_TEXT);
    let last = pieces.len().saturating_sub(1);
    for (i, piece) in pieces.iter().enumerate() {
        let text = escape(piece);
        let mut body = json!({ "channel": channel, "text": text });
        if i == last && !out.buttons.is_empty() {
            let buttons: Vec<Value> = out.buttons.iter().map(|(label, what)| json!({ "type": "button", "text": { "type": "plain_text", "text": label }, "value": what, "action_id": what })).collect();
            body["blocks"] = json!([{ "type": "section", "text": { "type": "mrkdwn", "text": text } }, { "type": "actions", "elements": buttons }]);
        }
        call(secret, "chat.postMessage", body).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderMap, HeaderValue};

    fn now() -> i64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64
    }

    fn signed(secret: &str, at: i64, content_type: &'static str, body: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        let sig = format!("v0={}", hex::encode(hooked::hmac_sha256(secret.as_bytes(), format!("v0:{at}:{body}").as_bytes())));
        h.insert("x-slack-request-timestamp", HeaderValue::from_str(&at.to_string()).unwrap());
        h.insert("x-slack-signature", HeaderValue::from_str(&sig).unwrap());
        h.insert("content-type", HeaderValue::from_static(content_type));
        h
    }

    fn got(secret: &Value, headers: &HeaderMap, body: &str) -> Result<Received, u16> {
        receive(secret, &Asked { method: "POST", query: "", headers, body: body.as_bytes() })
    }

    #[test]
    fn a_direct_message_is_heard_when_slack_signed_it_just_now() {
        let secret = json!({ "signing_secret": "sign-1", "bot_user": "UBOT" });
        let body = json!({ "type": "event_callback", "event_id": "Ev1", "event": { "type": "message", "channel_type": "im", "channel": "D1", "user": "UBOSS", "text": "标题改成 A &amp; B" } }).to_string();
        let ok = got(&secret, &signed("sign-1", now(), "application/json", &body), &body).unwrap();
        assert_eq!(ok.events, vec![Event { id: "Ev1".into(), from: "UBOSS".into(), private: true, text: "标题改成 A & B".into(), context: json!({ "channel": "D1" }), ..Default::default() }]);
        assert_eq!(got(&secret, &signed("another", now(), "application/json", &body), &body), Err(401), "another secret");
        assert_eq!(got(&secret, &signed("sign-1", now() - 3600, "application/json", &body), &body), Err(401), "an old request sent again");
        assert_eq!(got(&secret, &signed("sign-1", now(), "application/json", "{}"), &body), Err(401), "signed for another body");
        assert_eq!(got(&secret, &HeaderMap::new(), &body), Err(401));
        // The bot's own words, an edit, and a channel are not a person writing to the bot.
        for (change, heard, private) in [(json!({ "bot_id": "B1" }), false, true), (json!({ "user": "UBOT" }), false, true), (json!({ "subtype": "message_changed" }), false, true), (json!({ "channel_type": "channel" }), true, false)] {
            let mut v: Value = serde_json::from_str(&body).unwrap();
            change.as_object().unwrap().iter().for_each(|(k, val)| v["event"][k] = val.clone());
            let body = v.to_string();
            let r = got(&secret, &signed("sign-1", now(), "application/json", &body), &body).unwrap();
            assert_eq!(r.events.len(), heard as usize, "{change}");
            assert!(r.events.iter().all(|e| e.private == private), "{change}");
        }
        let check = json!({ "type": "url_verification", "challenge": "say-this" }).to_string();
        assert_eq!(got(&secret, &signed("sign-1", now(), "application/json", &check), &check).unwrap(), Received::only(Answer::text("say-this")));
    }

    #[test]
    fn a_button_press_carries_what_it_means() {
        let secret = json!({ "signing_secret": "sign-1" });
        let payload = json!({ "type": "block_actions", "trigger_id": "T1", "user": { "id": "UBOSS" }, "channel": { "id": "D1" }, "actions": [{ "value": "yes:7", "action_ts": "1.2" }] }).to_string();
        let body = format!("payload={}", percent_encoding::utf8_percent_encode(&payload, percent_encoding::NON_ALPHANUMERIC));
        let r = got(&secret, &signed("sign-1", now(), "application/x-www-form-urlencoded", &body), &body).unwrap();
        assert_eq!((r.events[0].pressed.as_deref(), r.events[0].from.as_str(), r.events[0].private), (Some("yes:7"), "UBOSS", true));
    }
}
