//! Signing in with a ChatGPT account, so the admin chat runs on the admin's own ChatGPT plan with no API key.
//!
//! This is OpenAI's flow for open-source, self-hosted apps (developers.openai.com/siwc/token-sharing-open-source):
//! the first sign-in registers this installation as a client of the account, the callback comes back to
//! `127.0.0.1` on the computer the browser runs on, and the tokens it ends with pay for requests to the public
//! Responses API. Nothing here goes near ChatGPT's own `backend-api`, and nothing borrows another app's client.
//!
//! The sign-in lives in `chatgpt.json` in the data directory, readable by the server's user only, as that flow
//! asks: not in the database, so a backup or a copy of the database carries no tokens.

use crate::llm::{Block, BoxFut, Message, Model, Reply, Role, Stop, TextSink, ToolDef, Usage};
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::Digest;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const API_URL: &str = "https://api.openai.com/v1";
/// Where the person reviews what this app used of their plan, and sets its limit.
pub const USAGE_URL: &str = "https://chatgpt.com/settings/usage";
/// The path of the callback: the one thing about it that may never change between sign-ins.
pub const CALLBACK: &str = "/auth/callback";
/// The callback for a server the browser is not on: nothing listens there, the person copies the address.
pub const ELSEWHERE: &str = "http://127.0.0.1:1455/auth/callback";
const APP_NAME: &str = "CMS Harness";
const NEW_CLIENT: &str = "dynamic_agent_client";
const SCOPE: &str = "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
/// The scope that lets requests draw on the plan. A sign-in without it proves who someone is and pays for nothing.
const PLAN: &str = "chatgpt.tokens.use.direct";
/// A sign-in the person has not come back from within this long is forgotten.
const ATTEMPT_LIVES: Duration = Duration::from_secs(60 * 60);
/// The access token is renewed this long before it runs out.
const RENEW_BEFORE: u64 = 300;
const NOT_SIGNED_IN: &str = "还没有用 ChatGPT 账号登录：请到 设置 → 对话用的模型 登录。";
const SIGN_IN_AGAIN: &str = "ChatGPT 的登录失效了：请到 设置 → 对话用的模型 重新登录。";

/// OpenAI's sign-in service. `HC_CHATGPT_AUTH_URL` points it elsewhere, for the tests.
fn auth_url() -> String {
    std::env::var("HC_CHATGPT_AUTH_URL").unwrap_or_else(|_| "https://auth.openai.com".into())
}

/// The API the plan pays for. `HC_CHATGPT_API_URL` points it elsewhere, for the tests.
pub fn api_url() -> String {
    std::env::var("HC_CHATGPT_API_URL").unwrap_or_else(|_| API_URL.into())
}

/// A client that goes where it is sent and nowhere else: a redirect would carry a code or a token along.
fn http_for(timeout: Duration) -> reqwest::Client {
    reqwest::Client::builder().timeout(timeout).redirect(reqwest::redirect::Policy::none()).build().expect("http client")
}

fn http() -> reqwest::Client {
    http_for(Duration::from_secs(30))
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn b64url() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::URL_SAFE_NO_PAD
}

fn random(bytes: usize) -> String {
    use rand::RngCore;
    let mut buf = vec![0u8; bytes];
    rand::rngs::OsRng.fill_bytes(&mut buf);
    b64url().encode(buf)
}

// ---------- what is kept ----------

/// What this installation knows of its ChatGPT sign-in. Signing out clears the three tokens and keeps the rest,
/// so the next sign-in to the same account is a returning one.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Login {
    /// This installation, as OpenAI tells one host of a client from another: made once, never a credential.
    pub host_id: String,
    /// The client the first sign-in registered for the account (`oaiapp_…`).
    pub client_id: Option<String>,
    pub email: Option<String>,
    pub subject: Option<String>,
    pub id_token: Option<String>,
    pub access_token: Option<String>,
    pub refresh_token: Option<String>,
    /// When the access token runs out, in Unix seconds.
    pub expires_at: u64,
    pub scopes: Vec<String>,
    /// The last sign-in came back without the plan: the next one asks for consent again.
    pub declined: bool,
    /// The one-time note that requests now use the plan has been shown.
    pub welcomed: bool,
}

impl Login {
    pub fn signed_in(&self) -> bool {
        self.refresh_token.is_some() && self.scopes.iter().any(|s| s == PLAN)
    }
}

fn file(data_dir: &Path) -> PathBuf {
    data_dir.join("chatgpt.json")
}

/// The sign-in as saved; an empty one when there is none (or the file cannot be read: signing in writes it anew).
pub fn load(data_dir: &Path) -> Login {
    std::fs::read_to_string(file(data_dir)).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

/// Written whole beside it, then moved into place: a crash leaves the old file or the new one, never half.
pub fn save(data_dir: &Path, login: &Login) -> Result<(), String> {
    use std::io::Write;
    let fail = |e: std::io::Error| format!("写不了 chatgpt.json：{e}");
    let tmp = data_dir.join(".chatgpt.json.tmp");
    let mut f = crate::store::private_file(&tmp).map_err(fail)?;
    f.write_all(serde_json::to_string(login).unwrap_or_default().as_bytes()).and_then(|()| f.sync_all()).map_err(fail)?;
    std::fs::rename(&tmp, file(data_dir)).map_err(fail)
}

// ---------- signing in ----------

/// A sign-in the person has been sent to OpenAI for. Kept in memory until they come back.
pub struct Pending {
    state: String,
    nonce: String,
    verifier: String,
    pub redirect_uri: String,
    /// The client this sign-in is for; `None` registers a new one.
    client_id: Option<String>,
    /// Where to send the person, kept so the page can offer the link again.
    pub url: String,
    started: Instant,
}

impl Pending {
    pub fn is(&self, state: &str) -> bool {
        self.started.elapsed() < ATTEMPT_LIVES && self.state == state
    }

    /// Young enough to put in front of the person again: they still have most of its life to come back in.
    pub fn fresh(&self) -> bool {
        self.started.elapsed() < ATTEMPT_LIVES / 2
    }
}

/// The sign-in under way, and why the last one that came back by itself failed (said once, on the Settings page).
#[derive(Default)]
pub struct Attempt {
    pub pending: Option<Pending>,
    pub failed: Option<String>,
}

/// Starts a sign-in whose callback is `redirect_uri` (on `127.0.0.1`, path `CALLBACK`): to the account this
/// installation is registered with, or a first one that registers it.
pub fn start(data_dir: &Path, redirect_uri: String) -> Result<Pending, String> {
    let mut login = load(data_dir);
    if login.host_id.is_empty() {
        login.host_id = format!("urn:uuid:{}", uuid4());
        save(data_dir, &login)?;
    }
    let client_id = login.client_id.clone();
    let (state, nonce, verifier) = (random(24), random(24), random(48));
    let challenge = b64url().encode(sha2::Sha256::digest(verifier.as_bytes()));
    let mut params = vec![
        ("client_id", client_id.clone().unwrap_or_else(|| NEW_CLIENT.into())),
        ("ext_agent_host_id", login.host_id.clone()),
        ("response_type", "code".into()),
        ("redirect_uri", redirect_uri.clone()),
        ("scope", SCOPE.into()),
        ("resource", API_URL.into()),
        ("state", state.clone()),
        ("nonce", nonce.clone()),
        ("code_challenge_method", "S256".into()),
        ("code_challenge", challenge),
    ];
    match &client_id {
        None => params.push(("agent_name_hint", APP_NAME.into())),
        Some(_) => {
            params.extend(login.id_token.clone().map(|t| ("id_token_hint", t)));
            params.extend(login.email.clone().map(|e| ("login_hint", e)));
            if login.declined {
                params.push(("prompt", "consent".into()));
            }
        }
    }
    let url = reqwest::Url::parse_with_params(&format!("{}/api/accounts/authorize", auth_url()), &params).map_err(|e| e.to_string())?;
    Ok(Pending { state, nonce, verifier, redirect_uri, client_id, url: url.into(), started: Instant::now() })
}

fn uuid4() -> String {
    use rand::RngCore;
    let mut b = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h = hex::encode(b);
    format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
}

/// What came back on the callback's address.
#[derive(Default, Deserialize)]
pub struct Callback {
    #[serde(default)]
    pub state: String,
    pub code: Option<String>,
    pub client_id: Option<String>,
    pub error: Option<String>,
}

impl Callback {
    /// From an address the person copied out of their browser (or just its query).
    pub fn pasted(text: &str) -> Callback {
        let query = text.trim().split_once('?').map_or(text.trim(), |(_, q)| q);
        let query = query.split('#').next().unwrap_or_default();
        let mut cb = Callback::default();
        for (k, v) in reqwest::Url::parse(&format!("http://x/?{query}")).map(|u| u.query_pairs().into_owned().collect::<Vec<_>>()).unwrap_or_default() {
            match k.as_str() {
                "state" => cb.state = v,
                "code" => cb.code = Some(v),
                "client_id" => cb.client_id = Some(v),
                "error" => cb.error = Some(v),
                _ => {}
            }
        }
        cb
    }
}

/// Finishes the sign-in `pending` with what the callback brought: trades the code for tokens, checks who signed
/// in and that they let this app use their plan, and saves it. The caller has matched `state` already.
pub async fn finish(data_dir: &Path, pending: Pending, cb: Callback) -> Result<Login, String> {
    if !pending.is(&cb.state) {
        return Err("这次登录对不上（或者等得太久了）：请重新点一次登录。".into());
    }
    if let Some(e) = cb.error {
        return Err(if e == "access_denied" { "没有登录：你在 ChatGPT 那边没有同意。".into() } else { format!("ChatGPT 登录没有成功：{e}") });
    }
    let code = cb.code.ok_or("回来的地址里没有登录码：请把浏览器地址栏里的整行地址都复制过来。")?;
    let client_id = match (&pending.client_id, cb.client_id) {
        (None, Some(issued)) if issued != NEW_CLIENT => issued,
        (None, _) => return Err("ChatGPT 没有给这次登录发应用编号：登记没有完成，请再试一次。".into()),
        (Some(saved), Some(other)) if *saved != other => return Err("回来的登录不是给这个账号的：没有改动原来的登录。".into()),
        (Some(saved), _) => saved.clone(),
    };
    let form = [
        ("grant_type", "authorization_code"),
        ("client_id", &client_id),
        ("code", &code),
        ("code_verifier", &pending.verifier),
        ("redirect_uri", &pending.redirect_uri),
        ("resource", API_URL),
    ];
    let tokens = token_request(&form).await.map_err(|(_, e)| format!("换取登录凭证失败：{e}。请重新点一次登录。"))?;
    let jwks: Value = http().get(format!("{}/.well-known/jwks.json", auth_url())).send().await.map_err(|e| format!("取不到 OpenAI 的签名公钥：{e}"))?.json().await.map_err(|e| format!("OpenAI 的签名公钥读不懂：{e}"))?;
    let id_token = tokens["id_token"].as_str().ok_or("ChatGPT 的回复里没有身份凭证。")?;
    let claims = id_claims(id_token, &jwks, &auth_url(), &client_id, &pending.nonce)?;
    let subject = claims["sub"].as_str().ok_or("身份凭证里没有账号。")?.to_string();

    let mut login = load(data_dir);
    if pending.client_id.is_some() && login.subject.as_ref().is_some_and(|s| *s != subject) {
        return Err("登录的不是原来那个 ChatGPT 账号：没有改动原来的登录。要换账号，请先点「换一个账号」。".into());
    }
    login.client_id = Some(client_id);
    login.subject = Some(subject);
    login.email = claims["email"].as_str().map(str::to_string);
    login.id_token = Some(id_token.to_string());
    take_tokens(&mut login, &tokens);
    login.declined = !login.scopes.iter().any(|s| s == PLAN);
    if login.declined {
        // Who they are is kept, so the next try returns to this registration; the tokens pay for nothing.
        login.access_token = None;
        login.refresh_token = None;
        save(data_dir, &login)?;
        return Err("登录了，但没有同意让这个应用使用你的 ChatGPT 套餐，所以对话还用不了它。要用的话请再点一次登录并同意；或者改用别家的密钥。".into());
    }
    save(data_dir, &login)?;
    Ok(login)
}

/// The access token, its expiry, its scopes and the refresh token that replaces the last: always together.
fn take_tokens(login: &mut Login, tokens: &Value) {
    login.access_token = tokens["access_token"].as_str().map(str::to_string);
    if let Some(r) = tokens["refresh_token"].as_str() {
        login.refresh_token = Some(r.to_string());
    }
    login.expires_at = now() + tokens["expires_in"].as_u64().unwrap_or(3600);
    if let Some(scope) = tokens["scope"].as_str() {
        login.scopes = scope.split_whitespace().map(str::to_string).collect();
    }
}

/// A form posted to the token endpoint. The error is (OAuth's code for it, words for a person).
async fn token_request(form: &[(&str, &str)]) -> Result<Value, (String, String)> {
    let unreachable = |e: reqwest::Error| (String::new(), format!("连不上 OpenAI 的登录服务：{e}"));
    let resp = http().post(format!("{}/api/accounts/oauth/token", auth_url())).form(form).send().await.map_err(unreachable)?;
    let status = resp.status();
    let v: Value = resp.json().await.unwrap_or(Value::Null);
    if status.is_success() {
        return Ok(v);
    }
    let code = v["error"].as_str().or(v["error"]["code"].as_str()).unwrap_or_default().to_string();
    let said = v["error_description"].as_str().or(v["error"]["message"].as_str()).unwrap_or(&code);
    Err((code.clone(), format!("{}（{}）", said, status.as_u16())))
}

/// The claims of an ID token that OpenAI signed for this client and this attempt, not yet run out.
pub fn id_claims(token: &str, jwks: &Value, issuer: &str, client_id: &str, nonce: &str) -> Result<Value, String> {
    let bad = || "ChatGPT 给的身份凭证不对，没有登录。".to_string();
    let mut parts = token.split('.');
    let (Some(h), Some(p), Some(s), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else { return Err(bad()) };
    let part = |t: &str| b64url().decode(t).map_err(|_| bad());
    let header: Value = serde_json::from_slice(&part(h)?).map_err(|_| bad())?;
    let key = jwks["keys"].as_array().into_iter().flatten().find(|k| k["kid"] == header["kid"] && k["kty"] == "RSA").ok_or_else(bad)?;
    if header["alg"] != "RS256" {
        return Err(bad());
    }
    let (n, e) = (part(key["n"].as_str().unwrap_or_default())?, part(key["e"].as_str().unwrap_or_default())?);
    ring::signature::RsaPublicKeyComponents { n: &n, e: &e }
        .verify(&ring::signature::RSA_PKCS1_2048_8192_SHA256, &token.as_bytes()[..h.len() + 1 + p.len()], &part(s)?)
        .map_err(|_| bad())?;
    let claims: Value = serde_json::from_slice(&part(p)?).map_err(|_| bad())?;
    let for_us = claims["aud"] == client_id || claims["aud"].as_array().is_some_and(|a| a.iter().any(|v| v == client_id));
    if claims["iss"] != issuer || !for_us || claims["nonce"] != nonce || claims["exp"].as_u64().is_none_or(|exp| exp <= now()) {
        return Err(bad());
    }
    Ok(claims)
}

// ---------- staying signed in ----------

/// One renewal at a time: each one replaces the refresh token, and two at once would race for it.
static RENEWING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A token good for a request now, renewed first when it is about to run out.
// ponytail: one renewal at a time within this process. Two servers sharing one data directory would race; give
// each its own sign-in if that is ever how it runs.
pub async fn access_token(data_dir: &Path) -> Result<String, String> {
    let _one = RENEWING.lock().await;
    let mut login = load(data_dir);
    let (Some(client_id), Some(refresh)) = (login.client_id.clone(), login.refresh_token.clone()) else { return Err(NOT_SIGNED_IN.into()) };
    if let Some(token) = login.access_token.clone().filter(|_| now() + RENEW_BEFORE < login.expires_at) {
        return Ok(token);
    }
    let form = [("grant_type", "refresh_token"), ("client_id", client_id.as_str()), ("refresh_token", refresh.as_str()), ("resource", API_URL)];
    match token_request(&form).await {
        Ok(tokens) => {
            take_tokens(&mut login, &tokens);
            save(data_dir, &login)?;
            login.access_token.ok_or_else(|| SIGN_IN_AGAIN.into())
        }
        // The refresh token is no good any more (used up, run out, or the app was disconnected in ChatGPT).
        Err((code, _)) if ["invalid_grant", "invalid_refresh_token", "token_expired", "refresh_token_expired", "refresh_token_invalidated", "refresh_token_reused"].contains(&code.as_str()) => {
            login.access_token = None;
            login.refresh_token = None;
            save(data_dir, &login)?;
            Err(SIGN_IN_AGAIN.into())
        }
        // Anything else may pass: the sign-in is kept.
        Err((_, said)) => Err(format!("续不上 ChatGPT 的登录：{said}")),
    }
}

/// Forgets the account this installation was registered with, so the next sign-in registers anew: for signing
/// in with a different account. The host keeps its name.
pub fn forget(data_dir: &Path) -> Result<(), String> {
    save(data_dir, &Login { host_id: load(data_dir).host_id, ..Default::default() })
}

/// Signs out: ends the session at OpenAI, then forgets the tokens here whatever OpenAI answered. False when
/// OpenAI did not confirm, so the person can be told to disconnect the app in ChatGPT's settings themselves.
pub async fn sign_out(data_dir: &Path) -> Result<bool, String> {
    let _one = RENEWING.lock().await;
    let mut login = load(data_dir);
    let mut confirmed = true;
    if let (Some(client_id), Some(refresh)) = (&login.client_id, &login.refresh_token) {
        // ponytail: the revocation address is the one OpenAI's discovery document names today, written out here.
        let form = [("token", refresh.as_str()), ("token_type_hint", "refresh_token"), ("client_id", client_id.as_str())];
        confirmed = http().post(format!("{}/api/accounts/oauth/revoke", auth_url())).form(&form).send().await.is_ok_and(|r| r.status().is_success());
    }
    login.access_token = None;
    login.refresh_token = None;
    login.id_token = None;
    login.scopes.clear();
    save(data_dir, &login)?;
    Ok(confirmed)
}

// ---------- the model ----------

/// The chat model on the signed-in account's plan: the Responses API, streamed and never stored, as the flow
/// requires.
pub struct Client {
    pub model: String,
    pub base_url: String,
    pub data_dir: PathBuf,
    /// The service turned a request with a file down: files go as their text from then on (as `llm::Anthropic`).
    pub files_as_text: std::sync::atomic::AtomicBool,
}

/// The one namespace the tools go in: this route takes function tools grouped in a namespace.
const TOOLS: &str = "harness";

impl Client {
    pub fn body(&self, system: &str, tools: &[ToolDef], messages: &[Message]) -> Value {
        let mut input = Vec::new();
        for m in messages {
            let mut parts = Vec::new();
            for b in &m.content {
                match (m.role, b) {
                    (Role::User, Block::Text(t)) => parts.push(json!({"type": "input_text", "text": t})),
                    (Role::User, Block::Image { media_type, data_base64 }) => {
                        parts.push(json!({"type": "input_image", "image_url": crate::llm::data_url(media_type, data_base64)}))
                    }
                    (Role::User, Block::Document { name, media_type, data_base64, note, .. }) if self.reads_pdf() => {
                        parts.push(json!({"type": "input_file", "filename": name, "file_data": crate::llm::data_url(media_type, data_base64)}));
                        parts.push(json!({"type": "input_text", "text": note}));
                    }
                    (Role::User, Block::Document { text, .. }) => parts.push(json!({"type": "input_text", "text": text})),
                    (Role::Assistant, Block::Text(t)) => parts.push(json!({"type": "output_text", "text": t})),
                    (_, Block::ToolResult { tool_use_id, content, .. }) => input.push(json!({"type": "function_call_output", "call_id": tool_use_id, "output": content})),
                    (_, Block::ToolUse { id, name, input: args }) => {
                        input.push(json!({"type": "function_call", "call_id": id, "name": name, "namespace": TOOLS, "arguments": args.to_string()}))
                    }
                    // ponytail: the model's reasoning between its tool calls is not carried to the next request.
                    // Ask for `reasoning.encrypted_content` and send those items back if long builds lose the thread.
                    _ => {}
                }
            }
            if !parts.is_empty() {
                // What was said comes before the calls of the same turn, and after the results it answers.
                let said = json!({"role": if m.role == Role::User { "user" } else { "assistant" }, "content": parts});
                let at = if m.role == Role::Assistant { input.iter().rposition(|i| i["type"] != "function_call").map_or(0, |i| i + 1) } else { input.len() };
                input.insert(at, said);
            }
        }
        let mut body = json!({"model": self.model, "input": input, "store": false, "stream": true});
        if !system.is_empty() {
            body["instructions"] = json!(system);
        }
        if !tools.is_empty() {
            let list: Vec<Value> = tools.iter().map(|t| json!({"type": "function", "name": t.name, "description": t.description, "parameters": t.input_schema})).collect();
            body["tools"] = json!([{"type": "namespace", "name": TOOLS, "description": "Everything this environment can do: its content, pages, functions and settings.", "tools": list}]);
        }
        body
    }
}

/// Why a request on the plan was turned away, in words for the person at the admin.
fn refusal(status: Option<u16>, code: &str, said: &str) -> String {
    match code {
        "subscription_sharing_usage_limit_exceeded" => format!("ChatGPT 套餐的用量到上限了（也可能是你给这个应用设的上限）。到 ChatGPT 的用量设置里查看和调整：{USAGE_URL}"),
        "subscription_sharing_user_not_eligible" => "这个 ChatGPT 账号（或它所在的工作区）不能在别的应用里使用套餐。可以换一个账号，或者改用密钥。".into(),
        "subscription_sharing_invalid_user" => SIGN_IN_AGAIN.into(),
        _ if status == Some(401) => SIGN_IN_AGAIN.into(),
        _ => {
            let what: Vec<String> = status.map(|s| s.to_string()).into_iter().chain((!code.is_empty()).then(|| code.to_string())).collect();
            format!("ChatGPT 没有接受这次请求（{}）：{said}", what.join(" "))
        }
    }
}

/// What the stream has said so far.
#[derive(Default)]
struct Stream {
    content: Vec<Block>,
    usage: Usage,
    stop: Option<Stop>,
}

impl Stream {
    fn event(&mut self, ev: &Value, on_text: &TextSink) -> Result<(), String> {
        match ev["type"].as_str().unwrap_or_default() {
            "response.output_text.delta" => on_text(ev["delta"].as_str().unwrap_or_default()),
            "response.output_item.done" => match ev["item"]["type"].as_str().unwrap_or_default() {
                "message" => {
                    let text: String = ev["item"]["content"].as_array().into_iter().flatten().filter_map(|c| c["text"].as_str().or(c["refusal"].as_str())).collect();
                    if !text.is_empty() {
                        self.content.push(Block::Text(text));
                    }
                }
                "function_call" => {
                    let args = ev["item"]["arguments"].as_str().unwrap_or("{}");
                    self.content.push(Block::ToolUse {
                        id: ev["item"]["call_id"].as_str().unwrap_or_default().into(),
                        name: ev["item"]["name"].as_str().unwrap_or_default().into(),
                        input: serde_json::from_str(args).unwrap_or_else(|_| json!({"_raw": args})),
                    });
                }
                _ => {}
            },
            "response.completed" | "response.incomplete" => {
                let r = &ev["response"];
                self.usage = Usage { input_tokens: r["usage"]["input_tokens"].as_u64().unwrap_or(0), output_tokens: r["usage"]["output_tokens"].as_u64().unwrap_or(0) };
                let called = self.content.iter().any(|b| matches!(b, Block::ToolUse { .. }));
                self.stop = Some(match r["incomplete_details"]["reason"].as_str() {
                    Some("max_output_tokens") => Stop::MaxTokens,
                    Some("content_filter") => Stop::Refusal(None),
                    Some(other) => Stop::Other(other.into()),
                    None if called => Stop::ToolUse,
                    None => Stop::EndTurn,
                });
            }
            "response.failed" => {
                let e = &ev["response"]["error"];
                return Err(refusal(None, e["code"].as_str().unwrap_or_default(), e["message"].as_str().unwrap_or_default()));
            }
            "error" => return Err(refusal(None, ev["code"].as_str().unwrap_or_default(), ev["message"].as_str().unwrap_or_default())),
            _ => {}
        }
        Ok(())
    }
}

impl Model for Client {
    fn on_chatgpt_plan(&self) -> bool {
        true
    }

    fn reads_pdf(&self) -> bool {
        !self.files_as_text.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn send<'a>(&'a self, system: &'a str, tools: &'a [ToolDef], messages: &'a [Message]) -> BoxFut<'a, Result<Reply, String>> {
        // This route only streams.
        self.stream(system, tools, messages, std::sync::Arc::new(|_| {}))
    }

    fn stream<'a>(&'a self, system: &'a str, tools: &'a [ToolDef], messages: &'a [Message], on_text: TextSink) -> BoxFut<'a, Result<Reply, String>> {
        Box::pin(async move {
            let token = access_token(&self.data_dir).await?;
            // No retries here: a request the plan turned away is not to be sent again as it was. One with a file in
            // it that the service does not take is sent once more, with the file's text in its place.
            let mut resp = loop {
                let resp = http_for(Duration::from_secs(600))
                    .post(format!("{}/responses", self.base_url.trim_end_matches('/')))
                    .bearer_auth(&token)
                    .json(&self.body(system, tools, messages))
                    .send()
                    .await
                    .map_err(|e| format!("连不上模型接口：{e}"))?;
                if resp.status().is_success() {
                    break resp;
                }
                let status = resp.status().as_u16();
                let text = resp.text().await.unwrap_or_default();
                let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
                let code = v["error"]["code"].as_str().unwrap_or_default();
                if crate::llm::turned_down(status) && !code.starts_with("subscription_sharing") && self.reads_pdf() && crate::llm::has_files(messages) {
                    self.files_as_text.store(true, std::sync::atomic::Ordering::Relaxed);
                    continue;
                }
                // Before a stream opens the answer is not always the API's usual error object.
                let said = v["error"]["message"].as_str().or(v["detail"].as_str()).map(str::to_string).unwrap_or_else(|| text.chars().take(300).collect());
                return Err(refusal(Some(status), code, &said));
            };
            let mut state = Stream::default();
            let mut buf: Vec<u8> = Vec::new();
            while let Some(chunk) = resp.chunk().await.map_err(|e| format!("模型流中断了：{e}"))? {
                buf.extend_from_slice(&chunk);
                while let Some(end) = crate::llm::find_event_end(&buf) {
                    let raw: Vec<u8> = buf.drain(..end).collect();
                    for line in String::from_utf8_lossy(&raw).lines() {
                        if let Some(data) = line.strip_prefix("data:").map(str::trim).filter(|d| *d != "[DONE]") {
                            let ev: Value = serde_json::from_str(data).map_err(|e| format!("模型流里有读不懂的事件：{e}"))?;
                            state.event(&ev, &on_text)?;
                        }
                    }
                }
            }
            // Only a stream that said it was done is an answer.
            let stop = state.stop.ok_or("模型流没有说完就断了，请再试一次。")?;
            Ok(Reply { content: state.content, stop, usage: state.usage })
        })
    }
}
