//! Model clients for the admin chat: the Anthropic Messages API over raw HTTP (Rust has no official SDK),
//! any OpenAI-compatible endpoint, and a ChatGPT account's plan (`chatgpt`), behind one provider-neutral `Model`
//! trait.

use serde_json::{json, Map, Value};
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub const ANTHROPIC_VERSION: &str = "2026-10-21";
pub const FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";
pub const DEFAULT_MODEL: &str = "claude-opus-5-5";
pub const DEFAULT_ANTHROPIC_URL: &str = "https://api.anthropic.com";
pub const MAX_TOKENS: u32 = 16000;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(600);
const MAX_RETRIES: u32 = 2;
const MAX_RETRY_WAIT: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    Anthropic,
    OpenAi,
    /// A signed-in ChatGPT account's plan (`chatgpt`): no key, a sign-in kept in the data directory.
    ChatGpt,
    /// The Claude Code installed on this server, on the Claude account it is signed in to (`claude_code`).
    ClaudeCode,
}

/// Where the chat model lives. The key is never printed: `Debug` hides it.
#[derive(Clone, PartialEq, Eq)]
pub struct Settings {
    pub provider: Provider,
    pub api_key: Option<String>,
    pub model: String,
    pub base_url: String,
}

impl fmt::Debug for Settings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Settings")
            .field("provider", &self.provider)
            .field("api_key", &self.api_key.as_ref().map(|_| "<set>"))
            .field("model", &self.model)
            .field("base_url", &self.base_url)
            .finish()
    }
}

impl Settings {
    pub fn from_env() -> Option<Settings> {
        Self::from_vars(|k| std::env::var(k).ok())
    }

    /// `LLM_PROVIDER` (anthropic | openai), `LLM_API_KEY` (falls back to `ANTHROPIC_API_KEY`), `LLM_MODEL`, `LLM_BASE_URL`.
    /// None when the chat cannot run: Anthropic without a key, OpenAI-compatible without a model or base URL.
    pub fn from_vars(get: impl Fn(&str) -> Option<String>) -> Option<Settings> {
        let var = |k: &str| get(k).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let api_key = var("LLM_API_KEY").or_else(|| var("ANTHROPIC_API_KEY"));
        let provider = match var("LLM_PROVIDER").as_deref().map(str::to_ascii_lowercase).as_deref() {
            Some("openai") => Provider::OpenAi,
            _ => Provider::Anthropic,
        };
        match provider {
            Provider::Anthropic => Some(Settings {
                provider,
                api_key: Some(api_key?),
                model: var("LLM_MODEL").unwrap_or_else(|| DEFAULT_MODEL.into()),
                base_url: var("LLM_BASE_URL").unwrap_or_else(|| DEFAULT_ANTHROPIC_URL.into()),
            }),
            Provider::OpenAi => Some(Settings { provider, api_key, model: var("LLM_MODEL")?, base_url: var("LLM_BASE_URL")? }),
            // A sign-in is made in the admin (or in Claude Code itself), never in the environment.
            Provider::ChatGpt | Provider::ClaudeCode => None,
        }
    }

    /// The client for these settings. `data_dir` is where a ChatGPT sign-in is kept; the others do not look there.
    pub fn client(&self, data_dir: &std::path::Path) -> Arc<dyn Model> {
        match self.provider {
            Provider::Anthropic => Arc::new(Anthropic::new(self.clone())),
            Provider::OpenAi => Arc::new(OpenAiCompatible::new(self.clone())),
            Provider::ChatGpt => Arc::new(crate::chatgpt::Client { model: self.model.clone(), base_url: self.base_url.clone(), data_dir: data_dir.into(), files_as_text: AtomicBool::new(false) }),
            Provider::ClaudeCode => Arc::new(crate::claude_code::Client { model: self.model.clone(), data_dir: data_dir.into(), files_as_text: AtomicBool::new(false) }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Text(String),
    Image { media_type: String, data_base64: String },
    /// A file a person attached that some providers read themselves (a PDF). Such a provider is sent the file and
    /// `note` (what it is, and that its content is material); any other is sent `text` in its place: what was read
    /// out of the file here, or the plain statement that nothing could be.
    Document { name: String, media_type: String, data_base64: Arc<str>, note: String, text: String },
    ToolUse { id: String, name: String, input: Value },
    ToolResult { tool_use_id: String, content: String, is_error: bool },
    /// Any other block (thinking, citations-bearing text, server blocks): sent back exactly as received.
    Opaque(Value),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    pub role: Role,
    pub content: Vec<Block>,
}

impl Message {
    pub fn user_text(text: impl Into<String>) -> Message {
        Message { role: Role::User, content: vec![Block::Text(text.into())] }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Stop {
    EndTurn,
    ToolUse,
    MaxTokens,
    /// The policy category from `stop_details`, when the API gives one.
    Refusal(Option<String>),
    PauseTurn,
    Other(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Reply {
    pub content: Vec<Block>,
    pub stop: Stop,
    pub usage: Usage,
}

impl Reply {
    /// The visible text of the reply, including text blocks kept opaque because they carry extra fields.
    pub fn text(&self) -> String {
        let mut out = String::new();
        for b in &self.content {
            match b {
                Block::Text(t) => out.push_str(t),
                Block::Opaque(v) if v["type"] == "text" => out.push_str(v["text"].as_str().unwrap_or("")),
                _ => {}
            }
        }
        out
    }

    pub fn tool_uses(&self) -> impl Iterator<Item = (&str, &str, &Value)> {
        self.content.iter().filter_map(|b| match b {
            Block::ToolUse { id, name, input } => Some((id.as_str(), name.as_str(), input)),
            _ => None,
        })
    }

    /// The assistant message to append to the history: the content unchanged.
    pub fn into_message(self) -> Message {
        Message { role: Role::Assistant, content: self.content }
    }
}

pub type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
/// Receives visible text as it streams in.
/// Takes the reply's text as it arrives. A piece that begins with `THOUGHT` is not part of the reply: it is the
/// model thinking aloud before it answers, for whoever is watching to see go by.
pub type TextSink = Arc<dyn Fn(&str) + Send + Sync>;
/// Marks a piece handed to a `TextSink` as the model's reasoning.
pub const THOUGHT: char = '\u{1}';

pub trait Model: Send + Sync {
    /// Requests are paid for by a signed-in ChatGPT account's plan: the chat says so beside its box.
    fn on_chatgpt_plan(&self) -> bool {
        false
    }

    /// Whether a PDF goes to this model as the file itself (`Block::Document`); when not, its text does.
    fn reads_pdf(&self) -> bool {
        false
    }

    fn send<'a>(&'a self, system: &'a str, tools: &'a [ToolDef], messages: &'a [Message]) -> BoxFut<'a, Result<Reply, String>>;

    /// Like `send`, reporting visible text as it arrives. Providers that cannot stream deliver it all at the end.
    fn stream<'a>(&'a self, system: &'a str, tools: &'a [ToolDef], messages: &'a [Message], on_text: TextSink) -> BoxFut<'a, Result<Reply, String>> {
        Box::pin(async move {
            let reply = self.send(system, tools, messages).await?;
            let text = reply.text();
            if !text.is_empty() {
                on_text(&text);
            }
            Ok(reply)
        })
    }
}

fn http() -> reqwest::Client {
    // No redirects: a model's address that answers "go there" would carry the key along to wherever it says.
    reqwest::Client::builder().timeout(REQUEST_TIMEOUT).redirect(reqwest::redirect::Policy::none()).build().expect("http client")
}

/// Whether any message carries a file for the provider to read.
pub(crate) fn has_files(messages: &[Message]) -> bool {
    messages.iter().any(|m| m.content.iter().any(|b| matches!(b, Block::Document { .. })))
}

/// The address of a file's content, as OpenAI's interfaces take it.
pub(crate) fn data_url(media_type: &str, data_base64: &str) -> String {
    format!("data:{media_type};base64,{data_base64}")
}

/// Whether a service that answered `status` turned the request itself down (too large, a part it does not take),
/// as it does a file it will not read: not who asked, how often, or a fault of its own.
pub(crate) fn turned_down(status: u16) -> bool {
    matches!(status, 400 | 413 | 415 | 422)
}

/// A request that did not go through: the status when the service answered, and words for a person.
struct Failed {
    status: Option<u16>,
    said: String,
}

impl From<Failed> for String {
    fn from(f: Failed) -> String {
        f.said
    }
}

/// Sends with up to two retries on 429, 5xx and connection errors, honouring `retry-after` (capped at 30 s).
async fn send_with_retries(build: impl Fn() -> reqwest::RequestBuilder) -> Result<reqwest::Response, Failed> {
    let mut attempt = 0;
    loop {
        let wait = match build().send().await {
            Ok(r) if r.status().is_success() => return Ok(r),
            Ok(r) => {
                let status = r.status();
                let retryable = status.as_u16() == 429 || status.is_server_error();
                let after = r.headers().get("retry-after").and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse::<u64>().ok());
                let body = r.text().await.unwrap_or_default();
                if !retryable || attempt >= MAX_RETRIES {
                    return Err(Failed { status: Some(status.as_u16()), said: format!("模型接口返回 {}：{}", status.as_u16(), error_message(&body)) });
                }
                after.map(Duration::from_secs).unwrap_or(Duration::from_secs(1 << attempt))
            }
            Err(e) if attempt < MAX_RETRIES && e.is_connect() => Duration::from_secs(1 << attempt),
            Err(e) => return Err(Failed { status: None, said: format!("连不上模型接口：{e}") }),
        };
        tokio::time::sleep(wait.min(MAX_RETRY_WAIT)).await;
        attempt += 1;
    }
}

fn error_message(body: &str) -> String {
    let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    v["error"]["message"].as_str().map(str::to_string).unwrap_or_else(|| body.chars().take(300).collect())
}

// ---------- Anthropic ----------

pub struct Anthropic {
    settings: Settings,
    http: reqwest::Client,
    /// The service turned a request with a file down: files go as their text from then on.
    // ponytail: remembered until the model is set again or the server restarts, whatever the refusal was about
    // (one PDF too long for the model sends the next, short one as text too). Remember it by file if that hurts.
    files_as_text: AtomicBool,
}

impl Anthropic {
    pub fn new(settings: Settings) -> Anthropic {
        Anthropic { settings, http: http(), files_as_text: AtomicBool::new(false) }
    }

    pub fn body(&self, system: &str, tools: &[ToolDef], messages: &[Message], stream: bool) -> Value {
        let mut body = json!({
            "model": self.settings.model,
            "max_tokens": MAX_TOKENS,
            "output_config": {"effort": "medium"},
            "fallbacks": "default",
            "messages": messages.iter().map(|m| anthropic_message(m, self.reads_pdf())).collect::<Vec<_>>(),
        });
        if !system.is_empty() {
            body["system"] = json!(system);
        }
        if !tools.is_empty() {
            let mut list: Vec<Value> =
                tools.iter().map(|t| json!({"name": t.name, "description": t.description, "input_schema": t.input_schema})).collect();
            if let Some(last) = list.last_mut() {
                last["cache_control"] = json!({"type": "ephemeral"});
            }
            body["tools"] = Value::Array(list);
        }
        if stream {
            body["stream"] = json!(true);
        }
        body
    }

    /// Posts the conversation. A request with a file in it that the service turns down is sent once more with the
    /// file's text in its place.
    async fn ask(&self, system: &str, tools: &[ToolDef], messages: &[Message], stream: bool) -> Result<reqwest::Response, String> {
        match self.post(&self.body(system, tools, messages, stream)).await {
            Err(Failed { status: Some(status), .. }) if turned_down(status) && self.reads_pdf() && has_files(messages) => {
                self.files_as_text.store(true, Ordering::Relaxed);
                Ok(self.post(&self.body(system, tools, messages, stream)).await?)
            }
            other => Ok(other?),
        }
    }

    async fn post(&self, body: &Value) -> Result<reqwest::Response, Failed> {
        let url = format!("{}/v1/messages", self.settings.base_url.trim_end_matches('/'));
        let key = self.settings.api_key.clone().unwrap_or_default();
        send_with_retries(|| {
            self.http
                .post(&url)
                .header("x-api-key", &key)
                .header("anthropic-version", ANTHROPIC_VERSION)
                .header("anthropic-beta", FALLBACK_BETA)
                .header("content-type", "application/json")
                .json(body)
        })
        .await
    }
}

/// A message as the Messages API takes it; `files` says whether a document goes as the file or as its text.
fn anthropic_message(m: &Message, files: bool) -> Value {
    let role = match m.role {
        Role::User => "user",
        Role::Assistant => "assistant",
    };
    let mut out: Vec<Value> = vec![];
    for b in &m.content {
        let block = match b {
            Block::Text(t) => json!({"type": "text", "text": t}),
            Block::Image { media_type, data_base64 } => {
                json!({"type": "image", "source": {"type": "base64", "media_type": media_type, "data": data_base64}})
            }
            Block::Document { name, media_type, data_base64, note, .. } if files => {
                out.push(json!({"type": "document", "source": {"type": "base64", "media_type": media_type, "data": &**data_base64}, "title": name}));
                json!({"type": "text", "text": note})
            }
            Block::Document { text, .. } => json!({"type": "text", "text": text}),
            Block::ToolUse { id, name, input } => json!({"type": "tool_use", "id": id, "name": name, "input": input}),
            Block::ToolResult { tool_use_id, content, is_error } => {
                json!({"type": "tool_result", "tool_use_id": tool_use_id, "content": content, "is_error": is_error})
            }
            Block::Opaque(v) => v.clone(),
        };
        out.push(block);
    }
    json!({"role": role, "content": out})
}

fn has_only(o: &Map<String, Value>, keys: &[&str]) -> bool {
    o.keys().all(|k| keys.contains(&k.as_str()))
}

/// Text and tool_use become typed blocks only when they carry nothing else; everything else stays opaque so the
/// next request sends it back byte-for-byte equivalent.
fn anthropic_block(v: Value) -> Block {
    if let Some(o) = v.as_object() {
        match o.get("type").and_then(Value::as_str) {
            Some("text") if has_only(o, &["type", "text"]) => return Block::Text(o["text"].as_str().unwrap_or("").into()),
            Some("tool_use") if has_only(o, &["type", "id", "name", "input"]) => {
                return Block::ToolUse {
                    id: o["id"].as_str().unwrap_or("").into(),
                    name: o["name"].as_str().unwrap_or("").into(),
                    input: o["input"].clone(),
                }
            }
            _ => {}
        }
    }
    Block::Opaque(v)
}

fn anthropic_stop(reason: &str, details: &Value) -> Stop {
    match reason {
        "end_turn" | "stop_sequence" => Stop::EndTurn,
        "tool_use" => Stop::ToolUse,
        "max_tokens" => Stop::MaxTokens,
        "refusal" => Stop::Refusal(details["category"].as_str().map(str::to_string)),
        "pause_turn" => Stop::PauseTurn,
        other => Stop::Other(other.to_string()),
    }
}

fn anthropic_usage(u: &Value) -> Usage {
    Usage { input_tokens: u["input_tokens"].as_u64().unwrap_or(0), output_tokens: u["output_tokens"].as_u64().unwrap_or(0) }
}

pub fn parse_anthropic(v: Value) -> Reply {
    let content = v["content"].as_array().cloned().unwrap_or_default().into_iter().map(anthropic_block).collect();
    Reply {
        content,
        stop: anthropic_stop(v["stop_reason"].as_str().unwrap_or(""), &v["stop_details"]),
        usage: anthropic_usage(&v["usage"]),
    }
}

/// Rebuilds the final message from a Messages API event stream, forwarding text deltas.
#[derive(Default)]
struct StreamState {
    blocks: Vec<Value>,
    partial_json: Vec<String>,
    stop_reason: String,
    stop_details: Value,
    usage: Usage,
    /// A tool call whose arguments did not read as JSON, in words: the model's mistake, unless the reply turns
    /// out to have been cut off at the limit, where the last call is simply unfinished.
    unread: Option<String>,
}

impl StreamState {
    fn event(&mut self, ev: &Value, on_text: &TextSink) -> Result<(), String> {
        match ev["type"].as_str().unwrap_or("") {
            "message_start" => {
                let u = &ev["message"]["usage"];
                self.usage.input_tokens = u["input_tokens"].as_u64().unwrap_or(0);
            }
            "content_block_start" => {
                let i = ev["index"].as_u64().unwrap_or(0) as usize;
                while self.blocks.len() <= i {
                    self.blocks.push(Value::Null);
                    self.partial_json.push(String::new());
                }
                self.blocks[i] = ev["content_block"].clone();
            }
            "content_block_delta" => {
                let i = ev["index"].as_u64().unwrap_or(0) as usize;
                let d = &ev["delta"];
                let block = self.blocks.get_mut(i).ok_or("模型流里出现了未开始的内容块")?;
                let append = |block: &mut Value, field: &str, piece: &str| {
                    let cur = block[field].as_str().unwrap_or("").to_string();
                    block[field] = json!(cur + piece);
                };
                match d["type"].as_str().unwrap_or("") {
                    "text_delta" => {
                        let t = d["text"].as_str().unwrap_or("");
                        append(block, "text", t);
                        on_text(t);
                    }
                    "input_json_delta" => self.partial_json[i].push_str(d["partial_json"].as_str().unwrap_or("")),
                    "thinking_delta" => {
                        let t = d["thinking"].as_str().unwrap_or("");
                        append(block, "thinking", t);
                        if !t.is_empty() {
                            on_text(&format!("{THOUGHT}{t}"));
                        }
                    }
                    "signature_delta" => block["signature"] = d["signature"].clone(),
                    "citations_delta" => {
                        if !block["citations"].is_array() {
                            block["citations"] = json!([]);
                        }
                        block["citations"].as_array_mut().expect("array").push(d["citation"].clone());
                    }
                    other => return Err(format!("模型流里有不认识的增量类型：{other}")),
                }
            }
            "content_block_stop" => {
                let i = ev["index"].as_u64().unwrap_or(0) as usize;
                if let Some(raw) = self.partial_json.get(i).filter(|s| !s.is_empty()) {
                    match serde_json::from_str::<Value>(raw) {
                        Ok(input) => self.blocks[i]["input"] = input,
                        // Why the reply stopped is only said after its blocks: judged in `finish`.
                        Err(e) => {
                            self.blocks[i] = Value::Null;
                            self.unread.get_or_insert(format!("模型给的工具参数不是合法 JSON：{e}"));
                        }
                    }
                }
            }
            "message_delta" => {
                if let Some(r) = ev["delta"]["stop_reason"].as_str() {
                    self.stop_reason = r.to_string();
                }
                if !ev["delta"]["stop_details"].is_null() {
                    self.stop_details = ev["delta"]["stop_details"].clone();
                }
                if let Some(n) = ev["usage"]["output_tokens"].as_u64() {
                    self.usage.output_tokens = n;
                }
            }
            "error" => return Err(format!("模型接口出错：{}", ev["error"]["message"].as_str().unwrap_or("未知错误"))),
            _ => {} // message_stop, ping
        }
        Ok(())
    }

    /// The reply. One cut off at the limit in the middle of a tool call is a reply cut short, without that call;
    /// arguments that do not read anywhere else are an error.
    fn finish(self) -> Result<Reply, String> {
        if let Some(e) = self.unread.filter(|_| self.stop_reason != "max_tokens") {
            return Err(e);
        }
        Ok(Reply {
            content: self.blocks.into_iter().filter(|b| !b.is_null()).map(anthropic_block).collect(),
            stop: anthropic_stop(&self.stop_reason, &self.stop_details),
            usage: self.usage,
        })
    }
}

impl Model for Anthropic {
    fn reads_pdf(&self) -> bool {
        !self.files_as_text.load(Ordering::Relaxed)
    }

    fn send<'a>(&'a self, system: &'a str, tools: &'a [ToolDef], messages: &'a [Message]) -> BoxFut<'a, Result<Reply, String>> {
        Box::pin(async move {
            let resp = self.ask(system, tools, messages, false).await?;
            let v: Value = resp.json().await.map_err(|e| format!("模型接口的回复读不懂：{e}"))?;
            Ok(parse_anthropic(v))
        })
    }

    fn stream<'a>(&'a self, system: &'a str, tools: &'a [ToolDef], messages: &'a [Message], on_text: TextSink) -> BoxFut<'a, Result<Reply, String>> {
        Box::pin(async move {
            let mut resp = self.ask(system, tools, messages, true).await?;
            let mut state = StreamState::default();
            let mut buf: Vec<u8> = Vec::new();
            while let Some(chunk) = resp.chunk().await.map_err(|e| format!("模型流中断了：{e}"))? {
                buf.extend_from_slice(&chunk);
                while let Some(end) = find_event_end(&buf) {
                    let raw: Vec<u8> = buf.drain(..end).collect();
                    let text = String::from_utf8_lossy(&raw);
                    for line in text.lines() {
                        if let Some(data) = line.strip_prefix("data:") {
                            let ev: Value = serde_json::from_str(data.trim()).map_err(|e| format!("模型流里有读不懂的事件：{e}"))?;
                            state.event(&ev, &on_text)?;
                        }
                    }
                }
            }
            state.finish()
        })
    }
}

/// End of the next complete SSE event (including its blank-line separator), if the buffer holds one.
pub(crate) fn find_event_end(buf: &[u8]) -> Option<usize> {
    let lf = buf.windows(2).position(|w| w == b"\n\n").map(|p| p + 2);
    let crlf = buf.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4);
    match (lf, crlf) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

// ---------- OpenAI-compatible ----------

pub struct OpenAiCompatible {
    settings: Settings,
    http: reqwest::Client,
    /// As for `Anthropic`: the service turned a request with a file down.
    files_as_text: AtomicBool,
}

impl OpenAiCompatible {
    pub fn new(settings: Settings) -> OpenAiCompatible {
        OpenAiCompatible { settings, http: http(), files_as_text: AtomicBool::new(false) }
    }

    pub fn body(&self, system: &str, tools: &[ToolDef], messages: &[Message]) -> Value {
        let mut out = Vec::new();
        if !system.is_empty() {
            out.push(json!({"role": "system", "content": system}));
        }
        for m in messages {
            openai_messages(m, self.reads_pdf(), &mut out);
        }
        let mut body = json!({"model": self.settings.model, "max_tokens": MAX_TOKENS, "messages": out});
        if !tools.is_empty() {
            body["tools"] = tools
                .iter()
                .map(|t| json!({"type": "function", "function": {"name": t.name, "description": t.description, "parameters": t.input_schema}}))
                .collect();
        }
        body
    }
}

fn openai_messages(m: &Message, files: bool, out: &mut Vec<Value>) {
    match m.role {
        Role::User => {
            let mut parts = Vec::new();
            for b in &m.content {
                match b {
                    Block::Text(t) => parts.push(json!({"type": "text", "text": t})),
                    Block::Image { media_type, data_base64 } => {
                        parts.push(json!({"type": "image_url", "image_url": {"url": data_url(media_type, data_base64)}}))
                    }
                    Block::Document { name, media_type, data_base64, note, .. } if files => {
                        parts.push(json!({"type": "file", "file": {"filename": name, "file_data": data_url(media_type, data_base64)}}));
                        parts.push(json!({"type": "text", "text": note}));
                    }
                    Block::Document { text, .. } => parts.push(json!({"type": "text", "text": text})),
                    Block::ToolResult { tool_use_id, content, .. } => {
                        out.push(json!({"role": "tool", "tool_call_id": tool_use_id, "content": content}))
                    }
                    Block::ToolUse { .. } | Block::Opaque(_) => {}
                }
            }
            if parts.len() == 1 && parts[0]["type"] == "text" {
                out.push(json!({"role": "user", "content": parts[0]["text"]}));
            } else if !parts.is_empty() {
                out.push(json!({"role": "user", "content": parts}));
            }
        }
        Role::Assistant => {
            let reply = Reply { content: m.content.clone(), stop: Stop::EndTurn, usage: Usage::default() };
            let text = reply.text();
            let calls: Vec<Value> = reply
                .tool_uses()
                .map(|(id, name, input)| json!({"id": id, "type": "function", "function": {"name": name, "arguments": input.to_string()}}))
                .collect();
            let mut msg = json!({"role": "assistant", "content": if text.is_empty() { Value::Null } else { json!(text) }});
            if !calls.is_empty() {
                msg["tool_calls"] = Value::Array(calls);
            }
            out.push(msg);
        }
    }
}

pub fn parse_openai(v: Value) -> Result<Reply, String> {
    let choice = &v["choices"][0];
    if choice.is_null() {
        return Err(format!("模型接口的回复里没有内容：{}", error_message(&v.to_string())));
    }
    let msg = &choice["message"];
    let mut content = Vec::new();
    if let Some(t) = msg["content"].as_str().filter(|t| !t.is_empty()) {
        content.push(Block::Text(t.to_string()));
    }
    for call in msg["tool_calls"].as_array().into_iter().flatten() {
        let args = call["function"]["arguments"].as_str().unwrap_or("{}");
        let input = serde_json::from_str(args).unwrap_or_else(|_| json!({"_raw": args}));
        content.push(Block::ToolUse {
            id: call["id"].as_str().unwrap_or("").into(),
            name: call["function"]["name"].as_str().unwrap_or("").into(),
            input,
        });
    }
    let called = content.iter().any(|b| matches!(b, Block::ToolUse { .. }));
    let stop = match choice["finish_reason"].as_str().unwrap_or("") {
        // Some services say "stop", or nothing, on an answer that calls tools: the calls are what it stopped for.
        "stop" | "" if called => Stop::ToolUse,
        "stop" => Stop::EndTurn,
        "tool_calls" | "function_call" => Stop::ToolUse,
        "length" => Stop::MaxTokens,
        "content_filter" => Stop::Refusal(None),
        other => Stop::Other(other.to_string()),
    };
    let u = &v["usage"];
    Ok(Reply {
        content,
        stop,
        usage: Usage { input_tokens: u["prompt_tokens"].as_u64().unwrap_or(0), output_tokens: u["completion_tokens"].as_u64().unwrap_or(0) },
    })
}

impl OpenAiCompatible {
    /// Asks the service once, and once more with a file's text in the file's place when it turns the file down.
    /// `stream`: the answer is asked for piece by piece.
    async fn ask(&self, system: &str, tools: &[ToolDef], messages: &[Message], stream: bool) -> Result<reqwest::Response, String> {
        let url = format!("{}/chat/completions", self.settings.base_url.trim_end_matches('/'));
        let url = &url;
        let post = |mut body: Value| async move {
            if stream {
                body["stream"] = json!(true);
                body["stream_options"] = json!({"include_usage": true});
            }
            send_with_retries(|| {
                let req = self.http.post(url).header("content-type", "application/json").json(&body);
                match &self.settings.api_key {
                    Some(k) => req.bearer_auth(k),
                    None => req,
                }
            })
            .await
        };
        Ok(match post(self.body(system, tools, messages)).await {
            // A request with a file in it that the service turns down: once more, with the file's text in its place.
            Err(Failed { status: Some(status), .. }) if turned_down(status) && self.reads_pdf() && has_files(messages) => {
                self.files_as_text.store(true, Ordering::Relaxed);
                post(self.body(system, tools, messages)).await?
            }
            other => other?,
        })
    }
}

/// An answer arriving piece by piece from a service that speaks OpenAI's chat API: the text so far, the tool
/// calls as their arguments fill in, and how it ended. Put back together it is read as a whole answer is.
#[derive(Default)]
struct OpenAiStream {
    text: String,
    /// (id, name, arguments so far), by the call's index.
    calls: Vec<(String, String, String)>,
    finish: Option<String>,
    usage: Value,
}

impl OpenAiStream {
    fn event(&mut self, ev: &Value, on_text: &TextSink) -> Result<(), String> {
        if !ev["error"].is_null() {
            return Err(format!("模型接口报错：{}", error_message(&ev.to_string())));
        }
        if ev["usage"].is_object() {
            self.usage = ev["usage"].clone();
        }
        let choice = &ev["choices"][0];
        let d = &choice["delta"];
        // What the model thinks before it answers (DeepSeek, Qwen and Kimi say `reasoning_content`, OpenRouter
        // `reasoning`): shown as it comes, kept nowhere.
        if let Some(t) = d["reasoning_content"].as_str().or_else(|| d["reasoning"].as_str()).filter(|t| !t.is_empty()) {
            on_text(&format!("{THOUGHT}{t}"));
        }
        if let Some(t) = d["content"].as_str().filter(|t| !t.is_empty()) {
            self.text.push_str(t);
            on_text(t);
        }
        for (at, call) in d["tool_calls"].as_array().into_iter().flatten().enumerate() {
            let i = call["index"].as_u64().map_or(at, |i| i as usize);
            if i > 64 {
                return Err("模型流里的工具调用编号不对。".into());
            }
            while self.calls.len() <= i {
                self.calls.push(Default::default());
            }
            let (id, name, args) = &mut self.calls[i];
            if let Some(v) = call["id"].as_str().filter(|v| !v.is_empty()) {
                *id = v.to_string();
            }
            name.push_str(call["function"]["name"].as_str().unwrap_or(""));
            args.push_str(call["function"]["arguments"].as_str().unwrap_or(""));
        }
        if let Some(why) = choice["finish_reason"].as_str() {
            self.finish = Some(why.to_string());
        }
        Ok(())
    }

    /// The pieces as one answer, in the shape the service gives an answer that was not streamed.
    fn whole(self) -> Result<Value, String> {
        if self.text.is_empty() && self.calls.is_empty() && self.finish.is_none() {
            return Err("模型接口的回复里没有内容。".into());
        }
        let calls: Vec<Value> = self.calls.iter().map(|(id, name, args)| json!({"id": id, "type": "function", "function": {"name": name, "arguments": if args.is_empty() { "{}" } else { args.as_str() }}})).collect();
        let finish = self.finish.unwrap_or_else(|| if calls.is_empty() { "stop" } else { "tool_calls" }.to_string());
        let mut message = json!({"role": "assistant", "content": if self.text.is_empty() { Value::Null } else { json!(self.text) }});
        if !calls.is_empty() {
            message["tool_calls"] = Value::Array(calls);
        }
        Ok(json!({"choices": [{"message": message, "finish_reason": finish}], "usage": self.usage}))
    }
}

impl Model for OpenAiCompatible {
    /// OpenAI's own service takes a PDF as a file. The many services that speak its chat API mostly do not, and
    /// each in its own way where they do: they get the text.
    fn reads_pdf(&self) -> bool {
        let host = self.settings.base_url.trim_start_matches("https://").split('/').next().unwrap_or_default();
        host == "api.openai.com" && !self.files_as_text.load(Ordering::Relaxed)
    }

    fn send<'a>(&'a self, system: &'a str, tools: &'a [ToolDef], messages: &'a [Message]) -> BoxFut<'a, Result<Reply, String>> {
        Box::pin(async move {
            let resp = self.ask(system, tools, messages, false).await?;
            let v: Value = resp.json().await.map_err(|e| format!("模型接口的回复读不懂：{e}"))?;
            parse_openai(v)
        })
    }

    /// The answer as it is written. A service that will not stream (it refuses the request, or answers whole all
    /// the same) is asked the plain way, and its answer handed over at the end.
    fn stream<'a>(&'a self, system: &'a str, tools: &'a [ToolDef], messages: &'a [Message], on_text: TextSink) -> BoxFut<'a, Result<Reply, String>> {
        Box::pin(async move {
            let whole = |reply: Reply| {
                let text = reply.text();
                if !text.is_empty() {
                    on_text(&text);
                }
                reply
            };
            let Ok(mut resp) = self.ask(system, tools, messages, true).await else { return self.send(system, tools, messages).await.map(whole) };
            if !resp.headers().get("content-type").and_then(|v| v.to_str().ok()).is_some_and(|t| t.contains("text/event-stream")) {
                let v: Value = resp.json().await.map_err(|e| format!("模型接口的回复读不懂：{e}"))?;
                return parse_openai(v).map(whole);
            }
            let mut state = OpenAiStream::default();
            let mut buf: Vec<u8> = Vec::new();
            let read = |raw: &[u8], state: &mut OpenAiStream| -> Result<(), String> {
                for line in String::from_utf8_lossy(raw).lines() {
                    if let Some(data) = line.strip_prefix("data:").map(str::trim).filter(|d| !d.is_empty() && *d != "[DONE]") {
                        let ev: Value = serde_json::from_str(data).map_err(|e| format!("模型流里有读不懂的事件：{e}"))?;
                        state.event(&ev, &on_text)?;
                    }
                }
                Ok(())
            };
            while let Some(chunk) = resp.chunk().await.map_err(|e| format!("模型流中断了：{e}"))? {
                buf.extend_from_slice(&chunk);
                while let Some(end) = find_event_end(&buf) {
                    let raw: Vec<u8> = buf.drain(..end).collect();
                    read(&raw, &mut state)?;
                }
            }
            // A last event that was not followed by a blank line.
            read(&buf, &mut state)?;
            parse_openai(state.whole()?)
        })
    }
}

// ---------- Providers and model discovery ----------

/// A known service. Everything except Anthropic and a ChatGPT sign-in speaks the OpenAI-compatible chat API.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Preset {
    pub id: &'static str,
    pub name: &'static str,
    pub provider: Provider,
    pub base_url: &'static str,
    pub needs_key: bool,
}

const fn openai(id: &'static str, name: &'static str, base_url: &'static str, needs_key: bool) -> Preset {
    Preset { id, name, provider: Provider::OpenAi, base_url, needs_key }
}

pub const PRESETS: &[Preset] = &[
    Preset { id: "anthropic", name: "Anthropic Claude", provider: Provider::Anthropic, base_url: DEFAULT_ANTHROPIC_URL, needs_key: true },
    Preset { id: "chatgpt", name: "ChatGPT（用账号登录，不用密钥）", provider: Provider::ChatGpt, base_url: crate::chatgpt::API_URL, needs_key: false },
    Preset { id: "claude-code", name: "Claude（用这台服务器上登录的 Claude Code，不用密钥）", provider: Provider::ClaudeCode, base_url: "", needs_key: false },
    openai("openai", "OpenAI", "https://api.openai.com/v1", true),
    openai("gemini", "Google Gemini", "https://generativelanguage.googleapis.com/v1beta/openai", true),
    openai("deepseek", "DeepSeek 深度求索", "https://api.deepseek.com/v1", true),
    openai("qwen", "通义千问（阿里云百炼）", "https://dashscope.aliyuncs.com/compatible-mode/v1", true),
    openai("moonshot", "Kimi（月之暗面）", "https://api.moonshot.cn/v1", true),
    openai("zhipu", "智谱 GLM", "https://open.bigmodel.cn/api/paas/v4", true),
    openai("doubao", "豆包（火山方舟）", "https://ark.cn-beijing.volces.com/api/v3", true),
    openai("siliconflow", "硅基流动", "https://api.siliconflow.cn/v1", true),
    openai("mistral", "Mistral", "https://api.mistral.ai/v1", true),
    openai("xai", "xAI Grok", "https://api.x.ai/v1", true),
    openai("groq", "Groq", "https://api.groq.com/openai/v1", true),
    openai("openrouter", "OpenRouter（几百个模型）", "https://openrouter.ai/api/v1", true),
    openai("ollama", "Ollama（本机）", "http://localhost:11434/v1", false),
    openai("lmstudio", "LM Studio（本机）", "http://localhost:1234/v1", false),
    openai("custom", "其他兼容 OpenAI 的接口", "", false),
];

pub fn preset(id: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| p.id == id)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelInfo {
    pub id: String,
    /// What the service calls it, when it says.
    pub name: String,
}

/// Models that cannot chat (embeddings, speech, images, moderation) are left out of the list.
fn chat_capable(id: &str) -> bool {
    let id = id.to_ascii_lowercase();
    !["embed", "whisper", "tts", "dall-e", "moderation", "transcribe", "rerank", "audio"].iter().any(|w| id.contains(w))
}

/// Asks the service which models this key can use. Needs the base URL and, for most services, the key;
/// the model in `settings` is ignored.
pub async fn list_models(settings: &Settings) -> Result<Vec<ModelInfo>, String> {
    let http = reqwest::Client::builder().timeout(Duration::from_secs(20)).build().map_err(|e| e.to_string())?;
    if settings.provider == Provider::ClaudeCode {
        return crate::claude_code::models().await;
    }
    let base = settings.base_url.trim_end_matches('/');
    if base.is_empty() {
        return Err("请先填接口地址。".into());
    }
    let key = settings.api_key.clone().unwrap_or_default();
    let mut out = vec![];
    match settings.provider {
        Provider::Anthropic => {
            let mut after: Option<String> = None;
            loop {
                let mut url = format!("{base}/v1/models?limit=100");
                if let Some(a) = &after {
                    url.push_str(&format!("&after_id={a}"));
                }
                let resp = send_with_retries(|| http.get(&url).header("x-api-key", &key).header("anthropic-version", ANTHROPIC_VERSION)).await?;
                let v: Value = resp.json().await.map_err(|e| format!("模型列表读不懂：{e}"))?;
                for m in v["data"].as_array().into_iter().flatten() {
                    let id = m["id"].as_str().unwrap_or("").to_string();
                    out.push(ModelInfo { name: m["display_name"].as_str().unwrap_or(&id).to_string(), id });
                }
                match (v["has_more"].as_bool(), v["last_id"].as_str()) {
                    (Some(true), Some(last)) if out.len() < 1000 => after = Some(last.to_string()),
                    _ => break,
                }
            }
        }
        Provider::OpenAi => {
            let url = format!("{base}/models");
            let resp = send_with_retries(|| {
                let req = http.get(&url);
                if key.is_empty() { req } else { req.bearer_auth(&key) }
            })
            .await?;
            let v: Value = resp.json().await.map_err(|e| format!("模型列表读不懂：{e}"))?;
            for m in v["data"].as_array().into_iter().flatten() {
                let id = m["id"].as_str().unwrap_or("").to_string();
                if !id.is_empty() && chat_capable(&id) {
                    out.push(ModelInfo { name: m["name"].as_str().unwrap_or(&id).to_string(), id });
                }
            }
            out.sort_by(|a, b| a.id.cmp(&b.id));
        }
        Provider::ClaudeCode => {}
        // The account's own catalogue, in the order the service gives it; `key` is the sign-in's access token.
        Provider::ChatGpt => {
            let resp = send_with_retries(|| http.get(format!("{base}/models")).bearer_auth(&key)).await?;
            let v: Value = resp.json().await.map_err(|e| format!("模型列表读不懂：{e}"))?;
            for m in v["models"].as_array().into_iter().flatten().filter(|m| m["visibility"] == "list") {
                let id = m["slug"].as_str().unwrap_or("").to_string();
                out.push(ModelInfo { name: m["display_name"].as_str().unwrap_or(&id).to_string(), id });
            }
        }
    }
    if out.is_empty() {
        return Err("接口没有返回可用的模型：请检查密钥，或者直接填模型名。".into());
    }
    Ok(out)
}

/// The model picked when the admin has not chosen one: Claude's default if offered, else the first listed.
pub fn default_model(provider: Provider, models: &[ModelInfo]) -> Option<String> {
    if provider == Provider::Anthropic && models.iter().any(|m| m.id == DEFAULT_MODEL) {
        return Some(DEFAULT_MODEL.into());
    }
    models.first().map(|m| m.id.clone())
}

// ---------- Settings saved from the admin ----------

pub(crate) fn ensure_table(conn: &crate::db::Connection) -> Result<(), String> {
    conn.execute(
        "CREATE TABLE IF NOT EXISTS llm_settings (id INTEGER PRIMARY KEY CHECK (id = 1), preset TEXT NOT NULL, base_url TEXT NOT NULL,
         model TEXT NOT NULL, api_key TEXT, updated_at TEXT NOT NULL DEFAULT (datetime('now')), api_key_sealed TEXT)",
        [],
    )
    .map(|_| ())
    .map_err(|e| format!("准备模型设置表失败：{e}"))
}

/// What the key is sealed as (`services::seal_own`): the key sent to that address, and to no other.
fn key_owner(base_url: &str) -> String {
    format!("llm:api_key@{base_url}")
}

/// What the admin saved, if anything: (preset id, settings). The key is the one an older version stored as it
/// was, else the sealed one; none when that no longer opens (the database came from another server without its
/// `secret.key`), and it is asked for again like a key never entered.
pub fn load_saved(conn: &crate::db::Connection) -> Result<Option<(String, Settings)>, String> {
    ensure_table(conn)?;
    use crate::db::OptionalExtension;
    conn.query_row("SELECT preset, base_url, model, api_key, api_key_sealed FROM llm_settings WHERE id = 1", [], |r| {
        let (preset_id, base_url): (String, String) = (r.get(0)?, r.get(1)?);
        let provider = preset(&preset_id).map(|p| p.provider).unwrap_or(Provider::OpenAi);
        let sealed: Option<String> = r.get(4)?;
        let api_key = r.get::<_, Option<String>>(3)?.or_else(|| sealed.and_then(|s| crate::services::open_own(&key_owner(&base_url), &s)));
        Ok((preset_id, Settings { provider, base_url, model: r.get(2)?, api_key }))
    })
    .optional()
    .map_err(|e| format!("读取模型设置失败：{e}"))
}

/// Saves the admin's choice. `api_key: None` keeps the key already saved (the form never shows it back).
pub fn save(conn: &crate::db::Connection, preset_id: &str, base_url: &str, model: &str, api_key: Option<&str>) -> Result<Settings, String> {
    let p = preset(preset_id).ok_or("不认识这个模型服务。")?;
    let base_url = if base_url.trim().is_empty() { p.base_url } else { base_url.trim() };
    // Claude Code is a program on this server, not an address.
    if p.provider != Provider::ClaudeCode && !(base_url.starts_with("https://") || base_url.starts_with("http://")) {
        return Err("接口地址要以 https:// 或 http:// 开头。".into());
    }
    if model.trim().is_empty() {
        return Err("请选一个模型，或者直接填模型名。".into());
    }
    ensure_table(conn)?;
    let key = match api_key.map(str::trim).filter(|k| !k.is_empty()) {
        // A sign-in has no key, and another service's is not kept beside it.
        _ if matches!(p.provider, Provider::ChatGpt | Provider::ClaudeCode) => None,
        Some(k) => Some(k.to_string()),
        None => load_saved(conn)?.and_then(|(_, s)| s.api_key),
    };
    if p.needs_key && key.is_none() {
        // A key is saved but does not open here: said so, rather than as if none had ever been entered.
        let kept = conn.query_row("SELECT api_key_sealed IS NOT NULL FROM llm_settings WHERE id = 1 AND preset = ?1", [preset_id], |r| r.get::<_, bool>(0));
        return Err(if kept.unwrap_or(false) { format!("{} 的密钥{}请把密钥重新填一遍。", p.name, crate::services::LOST) } else { format!("{} 需要密钥。", p.name) });
    }
    // Stored sealed, in a column of its own; the one an older version reads is left empty.
    let base_url = base_url.trim_end_matches('/');
    let sealed = key.as_deref().map(|k| crate::services::seal_own(&key_owner(base_url), k)).transpose()?;
    conn.execute(
        "INSERT INTO llm_settings (id, preset, base_url, model, api_key, api_key_sealed) VALUES (1, ?1, ?2, ?3, NULL, ?4)
         ON CONFLICT(id) DO UPDATE SET preset = ?1, base_url = ?2, model = ?3, api_key = NULL, api_key_sealed = ?4, updated_at = datetime('now')",
        crate::db::params![preset_id, base_url, model.trim(), sealed],
    )
    .map_err(|e| format!("保存模型设置失败：{e}"))?;
    Ok(Settings { provider: p.provider, base_url: base_url.trim_end_matches('/').to_string(), model: model.trim().to_string(), api_key: key })
}

/// Environment settings win (the server operator's choice); otherwise what the admin saved.
pub fn effective(conn: &crate::db::Connection) -> Option<Settings> {
    Settings::from_env().or_else(|| load_saved(conn).ok().flatten().map(|(_, s)| s))
}
