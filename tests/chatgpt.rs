//! Signing in with a ChatGPT account and running the chat on its plan, against a stand-in for OpenAI's sign-in
//! service and API. One test walks the whole of it, since both are found through the process's environment.
mod common;
use axum::extract::{Form, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use cms_harness::chatgpt;
use cms_harness::llm::{Block, Message, Stop, ToolDef};
use common::*;
use serde_json::{json, Value};
use sha2::Digest;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

const CLIENT: &str = "oaiapp_test";

#[derive(Default)]
struct OpenAi {
    base: String,
    /// What the authorize address carried, as the real service would remember it for the code.
    nonce: String,
    challenge: String,
    /// The sign-in is given without the plan.
    declines: bool,
    token_forms: Vec<HashMap<String, String>>,
    revoked: Vec<HashMap<String, String>>,
    asked: Vec<(String, Value)>,
    /// What `/v1/responses` answers next: (status, body).
    answers: Vec<(u16, String)>,
}

type Shared = Arc<Mutex<OpenAi>>;

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::URL_SAFE_NO_PAD
}

fn key() -> ring::signature::RsaKeyPair {
    let pem = include_str!("keys/key.pkcs8.pem");
    let der = base64::engine::general_purpose::STANDARD.decode(pem.lines().filter(|l| !l.starts_with("-----")).collect::<String>()).unwrap();
    ring::signature::RsaKeyPair::from_pkcs8(&der).unwrap()
}

fn id_token(claims: Value) -> String {
    let signed = format!("{}.{}", b64().encode(json!({"alg": "RS256", "kid": "k1"}).to_string()), b64().encode(claims.to_string()));
    let key = key();
    let mut sig = vec![0; key.public().modulus_len()];
    key.sign(&ring::signature::RSA_PKCS1_SHA256, &ring::rand::SystemRandom::new(), signed.as_bytes(), &mut sig).unwrap();
    format!("{signed}.{}", b64().encode(sig))
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()
}

async fn token(State(s): State<Shared>, Form(form): Form<HashMap<String, String>>) -> impl IntoResponse {
    let mut s = s.lock().unwrap();
    s.token_forms.push(form.clone());
    let n = s.token_forms.len();
    if form["grant_type"] == "authorization_code" {
        let proved = b64().encode(sha2::Sha256::digest(form["code_verifier"].as_bytes())) == s.challenge;
        if !proved || form["client_id"] != CLIENT || form["resource"] != chatgpt::API_URL || !form["redirect_uri"].ends_with("/auth/callback") {
            return (StatusCode::BAD_REQUEST, Json(json!({"error": "invalid_grant"})));
        }
    } else if form["refresh_token"] == "rt-dead" {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": "invalid_grant", "error_description": "refresh token reused"})));
    }
    let id = id_token(json!({"iss": s.base, "aud": CLIENT, "sub": "user-1", "email": "me@example.test", "nonce": s.nonce, "exp": now() + 600}));
    let scope = if s.declines { "email offline_access openid profile" } else { "chatgpt.tokens.use.direct email offline_access openid profile resource.invoke" };
    (StatusCode::OK, Json(json!({"access_token": format!("at-{n}"), "refresh_token": format!("rt-{n}"), "id_token": id, "token_type": "Bearer", "expires_in": 3600, "scope": scope})))
}

async fn jwks() -> Json<Value> {
    let parts: ring::rsa::PublicKeyComponents<Vec<u8>> = key().public().into();
    Json(json!({"keys": [{"kty": "RSA", "alg": "RS256", "kid": "k1", "n": b64().encode(parts.n), "e": b64().encode(parts.e)}]}))
}

async fn revoke(State(s): State<Shared>, Form(form): Form<HashMap<String, String>>) -> StatusCode {
    s.lock().unwrap().revoked.push(form);
    StatusCode::OK
}

fn bearer(h: &HeaderMap) -> String {
    h.get("authorization").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string()
}

async fn models(State(s): State<Shared>, h: HeaderMap) -> Json<Value> {
    s.lock().unwrap().asked.push((bearer(&h), Value::Null));
    Json(json!({"models": [
        {"slug": "gpt-hidden", "display_name": "Hidden", "visibility": "hide"},
        {"slug": "gpt-big", "display_name": "GPT Big", "visibility": "list"},
        {"slug": "gpt-small", "display_name": "GPT Small", "visibility": "list"},
    ]}))
}

async fn responses(State(s): State<Shared>, h: HeaderMap, Json(body): Json<Value>) -> impl IntoResponse {
    let mut s = s.lock().unwrap();
    s.asked.push((bearer(&h), body));
    let (status, body) = s.answers.remove(0);
    (StatusCode::from_u16(status).unwrap(), [("content-type", if status == 200 { "text/event-stream" } else { "application/json" })], body)
}

async fn openai() -> Shared {
    let s: Shared = Default::default();
    let app = Router::new()
        .route("/api/accounts/oauth/token", post(token))
        .route("/api/accounts/oauth/revoke", post(revoke))
        .route("/.well-known/jwks.json", get(jwks))
        .route("/v1/models", get(models))
        .route("/v1/responses", post(responses))
        .with_state(s.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    s.lock().unwrap().base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    s
}

fn sse(events: &[Value]) -> String {
    events.iter().map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap())).collect()
}

/// The sign-in link on the Settings page, and what it asks OpenAI for. The stand-in remembers the nonce and the
/// challenge, as the real service does behind the code it hands out.
async fn link(app: &cms_harness::Shared, openai: &Shared, cookie: &str) -> (String, HashMap<String, String>) {
    let (_, _, page) = get_with(app, "/admin/settings", Some(cookie)).await;
    let button = page.find(">Continue with ChatGPT</a>").expect("the sign-in button");
    let start = page[..button].rfind("href=\"").unwrap() + 6;
    let url = page[start..start + page[start..].find('"').unwrap()].replace("&#x2f;", "/").replace("&amp;", "&");
    assert!(url.starts_with(&format!("{}/api/accounts/authorize?", openai.lock().unwrap().base)), "{url}");
    let asks: HashMap<String, String> = reqwest::Url::parse(&url).unwrap().query_pairs().into_owned().collect();
    let mut o = openai.lock().unwrap();
    o.nonce = asks["nonce"].clone();
    o.challenge = asks["code_challenge"].clone();
    (page, asks)
}

fn tools() -> Vec<ToolDef> {
    vec![ToolDef { name: "get_record".into(), description: "读一条记录".into(), input_schema: json!({"type": "object"}) }]
}

#[tokio::test(flavor = "multi_thread")]
async fn a_builder_signs_in_with_chatgpt_and_the_chat_runs_on_the_plan() {
    let openai = openai().await;
    let base = openai.lock().unwrap().base.clone();
    // Set before anything reads them; no other test in this file looks at the environment.
    std::env::set_var("HC_CHATGPT_AUTH_URL", &base);
    std::env::set_var("HC_CHATGPT_API_URL", format!("{base}/v1"));

    // ---- a server on another computer: the address the browser stops at is pasted in ----
    let app = app_at("https://example.com");
    let boss = admin_session(&app, "builder").await;
    let (page, asks) = link(&app, &openai, &boss.0).await;
    assert!(page.contains(">Continue with ChatGPT</a>") && page.contains("name=\"pasted\""), "the button, and where to paste");
    assert_eq!(asks["client_id"], "dynamic_agent_client", "a first sign-in registers this installation");
    assert_eq!(asks["redirect_uri"], "http://127.0.0.1:1455/auth/callback");
    assert_eq!((asks["resource"].as_str(), asks["code_challenge_method"].as_str(), asks["response_type"].as_str()), (chatgpt::API_URL, "S256", "code"));
    assert!(asks["scope"].contains("chatgpt.tokens.use.direct") && asks["scope"].contains("offline_access"));
    assert!(asks["ext_agent_host_id"].starts_with("urn:uuid:") && asks.contains_key("agent_name_hint") && !asks.contains_key("id_token_hint"));
    let host = asks["ext_agent_host_id"].clone();
    // The same link while the attempt is young: the page can be opened again while the person is away.
    assert_eq!(link(&app, &openai, &boss.0).await.1["state"], asks["state"]);

    // An editor cannot finish it, a wrong state finishes nothing, and neither uses the attempt up.
    let editor = admin_session(&app, "editor").await;
    let pasted = format!("http://127.0.0.1:1455/auth/callback?code=c1&scope=openid&state={}&client_id={CLIENT}", asks["state"]);
    assert_eq!(post_form(&app, "/admin/settings/chatgpt/finish", Some(&editor), &[("pasted", &pasted)]).await.0, StatusCode::FORBIDDEN);
    let (status, _, body) = post_form(&app, "/admin/settings/chatgpt/finish", Some(&boss), &[("pasted", "http://127.0.0.1:1455/auth/callback?code=c1&state=guessed")]).await;
    assert!(status == StatusCode::BAD_REQUEST && body.contains("对不上"), "{status}");
    assert!(!chatgpt::load(&app.data_dir).signed_in());

    let (status, headers, body) = post_form(&app, "/admin/settings/chatgpt/finish", Some(&boss), &[("pasted", &pasted)]).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
    assert_eq!(headers["location"], "/admin/settings?saved=chatgpt-first#s-model", "the first time says what it means");
    let login = chatgpt::load(&app.data_dir);
    assert!(login.signed_in());
    assert_eq!((login.client_id.as_deref(), login.email.as_deref(), login.subject.as_deref(), login.host_id.as_str()), (Some(CLIENT), Some("me@example.test"), Some("user-1"), host.as_str()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(app.data_dir.join("chatgpt.json")).unwrap().permissions().mode() & 0o777, 0o600, "the server's user only");
    }
    // It is the chat's model now, with the first model the account lists, and the key column holds nothing.
    let (preset, saved) = cms_harness::llm::load_saved(&app.ledger().conn()).unwrap().unwrap();
    assert_eq!((preset.as_str(), saved.model.as_str(), saved.api_key), ("chatgpt", "gpt-big", None));
    let (_, _, page) = get_with(&app, "/admin/settings?saved=chatgpt-first", Some(&boss.0)).await;
    assert!(page.contains("你正在用自己的 ChatGPT 套餐") && page.contains("me@example.test") && page.contains(chatgpt::USAGE_URL) && !page.contains("at-1"), "who, where usage is managed, and no token");
    let (_, _, home) = get_with(&app, "/admin", Some(&boss.0)).await;
    assert!(home.contains("正在使用 ChatGPT 套餐"), "the chat says whose plan it runs on");

    // ---- a request: the Responses API, streamed, never stored, tools in a namespace ----
    let model = app.model().unwrap();
    let call = json!({"type": "function_call", "call_id": "call_1", "name": "get_record", "namespace": "harness", "arguments": "{\"id\":7}"});
    openai.lock().unwrap().answers.push((200, sse(&[
        json!({"type": "response.output_text.delta", "delta": "我先"}),
        json!({"type": "response.output_text.delta", "delta": "看看"}),
        json!({"type": "response.output_item.done", "item": {"type": "reasoning", "id": "rs_1"}}),
        json!({"type": "response.output_item.done", "item": {"type": "message", "content": [{"type": "output_text", "text": "我先看看"}]}}),
        json!({"type": "response.output_item.done", "item": call}),
        json!({"type": "response.completed", "response": {"usage": {"input_tokens": 12, "output_tokens": 5}}}),
    ])));
    let heard = Arc::new(Mutex::new(String::new()));
    let h = heard.clone();
    let history = vec![Message::user_text("第 7 条写了什么")];
    let reply = model.stream("你是助手", &tools(), &history, Arc::new(move |t: &str| h.lock().unwrap().push_str(t))).await.unwrap();
    assert_eq!(*heard.lock().unwrap(), "我先看看");
    assert_eq!(reply.stop, Stop::ToolUse);
    assert_eq!(reply.content, vec![Block::Text("我先看看".into()), Block::ToolUse { id: "call_1".into(), name: "get_record".into(), input: json!({"id": 7}) }]);
    assert_eq!((reply.usage.input_tokens, reply.usage.output_tokens), (12, 5));
    let (auth, body) = openai.lock().unwrap().asked.last().unwrap().clone();
    assert_eq!(auth, "Bearer at-1");
    assert_eq!((&body["model"], &body["store"], &body["stream"], &body["instructions"]), (&json!("gpt-big"), &json!(false), &json!(true), &json!("你是助手")));
    assert_eq!(body["input"], json!([{"role": "user", "content": [{"type": "input_text", "text": "第 7 条写了什么"}]}]));
    assert_eq!((&body["tools"][0]["type"], &body["tools"][0]["tools"][0]["name"], &body["tools"][0]["tools"][0]["type"]), (&json!("namespace"), &json!("get_record"), &json!("function")));
    assert!(body.get("max_output_tokens").is_none() && body.get("temperature").is_none(), "fields this route refuses");

    // The next request carries the call and its result back, in the order they happened.
    let mut history = history;
    history.push(reply.into_message());
    history.push(Message { role: cms_harness::llm::Role::User, content: vec![Block::ToolResult { tool_use_id: "call_1".into(), content: "标题：开业".into(), is_error: false }] });
    openai.lock().unwrap().answers.push((200, sse(&[
        json!({"type": "response.output_item.done", "item": {"type": "message", "content": [{"type": "output_text", "text": "写的是开业。"}]}}),
        json!({"type": "response.completed", "response": {"usage": {}}}),
    ])));
    let reply = model.send("", &tools(), &history).await.unwrap();
    assert_eq!((reply.text().as_str(), &reply.stop), ("写的是开业。", &Stop::EndTurn));
    let body = openai.lock().unwrap().asked.last().unwrap().1.clone();
    assert_eq!(body["input"].as_array().unwrap().iter().map(|i| i["type"].as_str().or(i["role"].as_str()).unwrap().to_string()).collect::<Vec<_>>(), ["user", "assistant", "function_call", "function_call_output"]);
    assert_eq!((&body["input"][2]["namespace"], &body["input"][3]["output"]), (&json!("harness"), &json!("标题：开业")));

    // ---- what can go wrong with a request ----
    let limit = json!({"error": {"code": "subscription_sharing_usage_limit_exceeded", "message": "limit"}}).to_string();
    openai.lock().unwrap().answers.push((429, limit));
    let said = model.send("", &[], &[Message::user_text("x")]).await.unwrap_err();
    assert!(said.contains(chatgpt::USAGE_URL), "a limit points to where it is managed: {said}");
    openai.lock().unwrap().answers.push((200, sse(&[json!({"type": "response.output_text.delta", "delta": "半句"})])));
    assert!(model.send("", &[], &[Message::user_text("x")]).await.unwrap_err().contains("没有说完"), "a stream that never finished is no answer");
    openai.lock().unwrap().answers.push((200, sse(&[json!({"type": "response.failed", "response": {"error": {"code": "subscription_sharing_user_not_eligible", "message": "no"}}})])));
    assert!(model.send("", &[], &[Message::user_text("x")]).await.unwrap_err().contains("不能在别的应用里使用套餐"));

    // ---- the token runs out: renewed once, the replacement refresh token kept ----
    let mut login = chatgpt::load(&app.data_dir);
    login.expires_at = now() + 60;
    chatgpt::save(&app.data_dir, &login).unwrap();
    openai.lock().unwrap().answers.push((200, sse(&[json!({"type": "response.completed", "response": {}})])));
    model.send("", &[], &[Message::user_text("x")]).await.unwrap();
    {
        let o = openai.lock().unwrap();
        let renew = o.token_forms.last().unwrap();
        assert_eq!((renew["grant_type"].as_str(), renew["client_id"].as_str(), renew["refresh_token"].as_str(), renew["resource"].as_str()), ("refresh_token", CLIENT, "rt-1", chatgpt::API_URL));
        assert_eq!(o.asked.last().unwrap().0, "Bearer at-2");
    }
    assert_eq!(chatgpt::load(&app.data_dir).refresh_token.as_deref(), Some("rt-2"));
    // The model list on the page is asked for with the sign-in, not a key.
    let (status, _, page) = post_form(&app, "/admin/settings/model/detect", Some(&boss), &[("preset", "chatgpt"), ("base_url", ""), ("key", "")]).await;
    assert!(status == StatusCode::OK && page.contains("GPT Small") && !page.contains("Hidden"), "{status}");

    // A refresh token OpenAI no longer takes: the sign-in is over, and says so; the registration stays.
    let mut login = chatgpt::load(&app.data_dir);
    login.expires_at = 0;
    login.refresh_token = Some("rt-dead".into());
    chatgpt::save(&app.data_dir, &login).unwrap();
    assert!(model.send("", &[], &[Message::user_text("x")]).await.unwrap_err().contains("重新登录"));
    let login = chatgpt::load(&app.data_dir);
    assert!(!login.signed_in() && login.client_id.as_deref() == Some(CLIENT));

    // ---- back in: a returning sign-in to the same client, and out again ----
    let (page, asks) = link(&app, &openai, &boss.0).await;
    assert_eq!(asks["client_id"], CLIENT);
    assert!(asks.contains_key("id_token_hint") && asks["login_hint"] == "me@example.test" && !asks.contains_key("agent_name_hint") && asks["ext_agent_host_id"] == host);
    assert!(page.contains("换一个账号"));
    // The callback of a returning sign-in may leave the client out.
    let pasted = format!("?code=c2&state={}", asks["state"]);
    let (status, headers, _) = post_form(&app, "/admin/settings/chatgpt/finish", Some(&boss), &[("pasted", &pasted)]).await;
    assert_eq!((status, headers["location"].to_str().unwrap()), (StatusCode::SEE_OTHER, "/admin/settings?saved=chatgpt#s-model"), "no welcome the second time");
    let (status, headers, _) = post_form(&app, "/admin/settings/chatgpt/signout", Some(&boss), &[]).await;
    assert_eq!((status, headers["location"].to_str().unwrap()), (StatusCode::SEE_OTHER, "/admin/settings?saved=chatgpt-out#s-model"));
    let revoked = openai.lock().unwrap().revoked.last().unwrap().clone();
    assert_eq!((revoked["token_type_hint"].as_str(), revoked["client_id"].as_str()), ("refresh_token", CLIENT));
    let login = chatgpt::load(&app.data_dir);
    assert!(login.access_token.is_none() && login.refresh_token.is_none() && login.id_token.is_none() && login.client_id.is_some());
    assert!(model.send("", &[], &[Message::user_text("x")]).await.unwrap_err().contains("还没有用 ChatGPT 账号登录"));
    // Another account: the registration is forgotten, the host keeps its name.
    post_form(&app, "/admin/settings/chatgpt/forget", Some(&boss), &[]).await;
    let asks = link(&app, &openai, &boss.0).await.1;
    assert_eq!((asks["client_id"].as_str(), &asks["ext_agent_host_id"]), ("dynamic_agent_client", &host));

    // A sign-in that comes back without the plan pays for nothing, and says what to do.
    openai.lock().unwrap().declines = true;
    let pasted = format!("?code=c3&state={}&client_id={CLIENT}", asks["state"]);
    let (status, _, body) = post_form(&app, "/admin/settings/chatgpt/finish", Some(&boss), &[("pasted", &pasted)]).await;
    assert!(status == StatusCode::BAD_REQUEST && body.contains("没有同意让这个应用使用你的 ChatGPT 套餐"), "{status}");
    assert!(!chatgpt::load(&app.data_dir).signed_in());
    assert_eq!(link(&app, &openai, &boss.0).await.1["prompt"], "consent", "the next try asks again");
    openai.lock().unwrap().declines = false;

    // ---- a server on this computer: the callback comes back by itself ----
    let app = common::app();
    let boss = admin_session(&app, "builder").await;
    let (page, asks) = link(&app, &openai, &boss.0).await;
    assert_eq!(asks["redirect_uri"], "http://127.0.0.1:4200/auth/callback");
    assert!(!page.contains("name=\"pasted\""), "nothing to paste");
    // The address is the site's for anyone without the state of an attempt.
    assert_eq!(get_with(&app, "/auth/callback?code=x&state=guessed", None).await.0, StatusCode::NOT_FOUND);
    let (status, headers, _) = get_with(&app, &format!("/auth/callback?code=c4&state={}&client_id={CLIENT}", asks["state"]), None).await;
    assert_eq!((status, headers["location"].to_str().unwrap()), (StatusCode::SEE_OTHER, "http://127.0.0.1:4200/admin/settings?saved=chatgpt-first#s-model"));
    assert!(chatgpt::load(&app.data_dir).signed_in() && app.model().is_some());
    // Used once: the same callback again is nobody's.
    assert_eq!(get_with(&app, &format!("/auth/callback?code=c4&state={}&client_id={CLIENT}", asks["state"]), None).await.0, StatusCode::NOT_FOUND);
    // One that fails says why on the Settings page, once.
    post_form(&app, "/admin/settings/chatgpt/signout", Some(&boss), &[]).await;
    let asks = link(&app, &openai, &boss.0).await.1;
    let (_, headers, _) = get_with(&app, &format!("/auth/callback?error=access_denied&state={}", asks["state"]), None).await;
    assert!(headers["location"].to_str().unwrap().ends_with("/admin/settings?saved=chatgpt-failed#s-model"));
    let (_, _, page) = get_with(&app, "/admin/settings?saved=chatgpt-failed", Some(&boss.0)).await;
    assert!(page.contains("没有同意"), "why it failed");
    let (_, _, page) = get_with(&app, "/admin/settings?saved=chatgpt-failed", Some(&boss.0)).await;
    assert!(!page.contains("你在 ChatGPT 那边没有同意"), "said once");
}

#[test]
fn an_id_token_is_only_taken_from_openai_for_this_client_and_this_attempt() {
    let parts: ring::rsa::PublicKeyComponents<Vec<u8>> = key().public().into();
    let jwks = json!({"keys": [{"kty": "RSA", "kid": "k1", "n": b64().encode(parts.n), "e": b64().encode(parts.e)}]});
    let claims = |change: (&str, Value)| {
        let mut c = json!({"iss": "https://auth.openai.com", "aud": CLIENT, "sub": "u", "nonce": "n1", "exp": now() + 60});
        c[change.0] = change.1;
        c
    };
    let check = |token: &str| chatgpt::id_claims(token, &jwks, "https://auth.openai.com", CLIENT, "n1");
    let good = id_token(claims(("sub", json!("u"))));
    assert_eq!(check(&good).unwrap()["sub"], "u");
    assert!(check(&id_token(claims(("aud", json!([CLIENT, "other"]))))).is_ok(), "one audience among several");
    for (what, changed) in [("another issuer", ("iss", json!("https://evil.example"))), ("another client", ("aud", json!("oaiapp_other"))), ("another attempt", ("nonce", json!("n2"))), ("run out", ("exp", json!(now() - 1)))] {
        assert!(check(&id_token(claims(changed))).is_err(), "{what}");
    }
    // Claims changed after signing, a token signed by nobody, and one that is not a token.
    let mut forged: Vec<&str> = good.split('.').collect();
    let other = b64().encode(claims(("sub", json!("someone-else"))).to_string());
    forged[1] = &other;
    assert!(check(&forged.join(".")).is_err());
    let unsigned = format!("{}.{}.", b64().encode(json!({"alg": "none", "kid": "k1"}).to_string()), other);
    assert!(check(&unsigned).is_err() && check("not-a-token").is_err());
}
