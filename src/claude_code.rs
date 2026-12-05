//! The admin chat on a Claude subscription, by running Claude Code itself.
//!
//! Anthropic lets a subscriber's plan pay for programmatic use through the real Claude Code program (`claude -p`,
//! which is also what its Agent SDK runs), signed in through Anthropic's own flow. It does not let another app
//! offer a Claude.ai sign-in of its own or hold those tokens. So nothing here signs anyone in or sees a token:
//! whoever runs the server signs in once with `claude auth login`, and this module starts that program as it
//! was installed, with the environment's own prompt and tools in place of its own.
//!
//! One `claude` process serves one turn of the conversation and keeps the history itself. The tools it is shown
//! are the chat's own (`chat_tools`), handed over a private socket by a small relay (`cms-harness cc-bridge`),
//! and none of them runs inside it: when the model calls one, the call waits on the socket while the reply goes
//! back to the chat's loop, which runs the tool with every check it always makes and brings the result here.

use crate::llm::{Block, BoxFut, Message, Model, ModelInfo, Reply, Role, Stop, TextSink, ToolDef, Usage};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

/// The names Claude Code takes for a model. It decides which version each one is.
pub const MODELS: [(&str, &str); 3] = [("opus", "Claude Opus"), ("sonnet", "Claude Sonnet"), ("haiku", "Claude Haiku")];
/// The tools' server as Claude Code names it, and so the prefix it puts before each tool.
const SERVER: &str = "harness";
const PREFIX: &str = "mcp__harness__";
/// A process the chat has not come back to within this long is ended (an admin who never answered a question).
const IDLE: Duration = Duration::from_secs(2 * 60 * 60);
const NOT_INSTALLED: &str = "这台服务器上找不到 Claude Code（claude 命令）：请先在服务器上安装它。";
const NOT_SIGNED_IN: &str = "这台服务器上的 Claude Code 还没有登录：请在服务器的终端里运行 claude auth login 登录你的 Claude 账号，再回来点「检测」。";

/// The program to run. `HC_CLAUDE_BIN` names another, for a `claude` that is not on the path (and for the tests).
fn bin() -> String {
    std::env::var("HC_CLAUDE_BIN").unwrap_or_else(|_| "claude".into())
}

/// `claude` with these arguments, as someone at the server's terminal would run it: nothing of this process's
/// that would sign it in some other way (a key, or the session of an app this server was started from). Two
/// things of Claude Code's own stay, for a server with no browser to sign in with: the token `claude setup-token`
/// prints (`CLAUDE_CODE_OAUTH_TOKEN`, which only that program reads) and where its files are (`CLAUDE_CONFIG_DIR`).
fn claude() -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(bin());
    for (name, _) in std::env::vars_os() {
        let n = name.to_string_lossy();
        if (n.starts_with("CLAUDE") || n.starts_with("ANTHROPIC")) && n != "CLAUDE_CODE_OAUTH_TOKEN" && n != "CLAUDE_CONFIG_DIR" {
            cmd.env_remove(name);
        }
    }
    cmd.kill_on_drop(true);
    cmd
}

/// The models to choose from, once Claude Code is there and signed in.
pub async fn models() -> Result<Vec<ModelInfo>, String> {
    let out = tokio::time::timeout(Duration::from_secs(20), claude().args(["auth", "status"]).stdin(std::process::Stdio::null()).output())
        .await
        .map_err(|_| NOT_SIGNED_IN.to_string())?
        .map_err(|_| NOT_INSTALLED.to_string())?;
    let status: Value = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
    if status["loggedIn"] != true {
        return Err(NOT_SIGNED_IN.into());
    }
    Ok(MODELS.iter().map(|(id, name)| ModelInfo { id: id.to_string(), name: name.to_string() }).collect())
}

// ---------- one running Claude Code ----------

enum Event {
    /// A line of Claude Code's output.
    Said(Value),
    /// The model called a tool: the request waits for `answer` with this id.
    Call { rpc: Value, name: String, input: Value, tool_use: Option<String> },
    Gone,
}

/// A Claude Code process in the middle of a turn.
struct Run {
    /// Killed when this is dropped.
    _child: tokio::process::Child,
    /// Kept open until the turn's result: closing it tells Claude Code no more is coming.
    stdin: Option<tokio::process::ChildStdin>,
    events: mpsc::UnboundedReceiver<Event>,
    /// Lines back to Claude Code over the socket.
    answer: mpsc::UnboundedSender<String>,
    session: String,
    /// Tool calls the chat was handed and has not answered: (id, name, input).
    asked: Vec<(String, String, Value)>,
    /// Calls waiting on the socket for a result.
    waiting: Vec<(Value, String, Value, Option<String>)>,
    /// Results the chat brought, by tool call: (text, is an error).
    results: HashMap<String, (String, bool)>,
    /// The private folder with the socket and the prompt, removed with the run.
    _folder: Folder,
    touched: Instant,
}

/// A run's private folder, removed when it is let go: with the run, or by a start that fails after making it (no
/// Claude Code on this machine, a channel that will not open), which used to leave it and the prompt in it behind.
struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Processes waiting for the chat to bring a tool's result.
static WAITING: LazyLock<Mutex<Vec<Run>>> = LazyLock::new(Mutex::default);
/// The Claude Code session that holds a conversation, by what the conversation looked like when its turn ended.
// ponytail: in memory and never trimmed below a restart. A conversation whose session is not found here (after a
// restart, or once the chat has rewritten its history) starts a new session from a written-out record instead.
static SESSIONS: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Mutex::default);

/// What a conversation looked like, and which tools its admin has: a builder's and an editor's are never the same
/// conversation, whatever was said in them, so neither goes on in a session that holds what the other was shown.
/// A hash nobody can aim at: two conversations do not meet by someone's choice of words.
fn mark(tools: &[ToolDef], messages: &[Message]) -> String {
    let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
    crate::auth::sha256_hex(&format!("{names:?}\n{messages:?}"))
}

fn hex(bytes: usize) -> String {
    use rand::RngCore;
    let mut buf = vec![0u8; bytes];
    rand::rngs::OsRng.fill_bytes(&mut buf);
    hex::encode(buf)
}

fn uuid() -> String {
    let h = hex(16);
    // Version 4, variant 1: the shape Claude Code asks of a session's name.
    format!("{}-{}-4{}-a{}-{}", &h[..8], &h[8..12], &h[13..16], &h[17..20], &h[20..])
}

/// A folder only this user can open, with a path short enough to hold a socket.
fn private_folder() -> Result<Folder, String> {
    let name = format!("hc-cc-{}", hex(8));
    let mut dir = std::env::temp_dir().join(&name);
    if dir.as_os_str().len() > 80 {
        dir = Path::new("/tmp").join(&name);
    }
    let mut make = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut make, 0o700);
    make.create(&dir).map_err(|e| format!("建不了临时目录：{e}"))?;
    Ok(Folder(dir))
}

/// The tools' side of the socket: answers what Claude Code asks about the tools and passes on each call.
async fn serve_tools(listener: tokio::net::UnixListener, tools: Vec<ToolDef>, events: mpsc::UnboundedSender<Event>, mut answers: mpsc::UnboundedReceiver<String>) {
    let Ok((stream, _)) = listener.accept().await else { return };
    let (read, mut write) = stream.into_split();
    let mut lines = BufReader::new(read).lines();
    loop {
        tokio::select! {
            line = lines.next_line() => {
                let Ok(Some(line)) = line else { return };
                let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
                // A notification asks for nothing.
                let Some(id) = msg.get("id").cloned() else { continue };
                let result = match msg["method"].as_str().unwrap_or_default() {
                    "initialize" => json!({"protocolVersion": msg["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18"), "capabilities": {"tools": {}}, "serverInfo": {"name": SERVER, "version": env!("CARGO_PKG_VERSION")}}),
                    "tools/list" => json!({"tools": tools.iter().map(|t| json!({"name": t.name, "description": t.description, "inputSchema": t.input_schema})).collect::<Vec<_>>()}),
                    "tools/call" => {
                        let p = &msg["params"];
                        let tool_use = p["_meta"]["claudecode/toolUseId"].as_str().map(str::to_string);
                        let call = Event::Call { rpc: id, name: p["name"].as_str().unwrap_or_default().into(), input: p["arguments"].clone(), tool_use };
                        if events.send(call).is_err() {
                            return;
                        }
                        continue;
                    }
                    "ping" => json!({}),
                    _ => {
                        let _ = write.write_all(format!("{}\n", json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "method not found"}})).as_bytes()).await;
                        continue;
                    }
                };
                if write.write_all(format!("{}\n", json!({"jsonrpc": "2.0", "id": id, "result": result})).as_bytes()).await.is_err() {
                    return;
                }
            }
            line = answers.recv() => {
                let Some(line) = line else { return };
                if write.write_all(format!("{line}\n").as_bytes()).await.is_err() {
                    return;
                }
            }
        }
    }
}

/// What a person's message holds, as Claude Code reads it on its input. `files`: a document goes as the file
/// itself, else as the text read out of it.
fn said_by_user(m: &Message, files: bool) -> Vec<Value> {
    let mut out = vec![];
    for b in &m.content {
        match b {
            Block::Text(t) => out.push(json!({"type": "text", "text": t})),
            Block::Image { media_type, data_base64 } => out.push(json!({"type": "image", "source": {"type": "base64", "media_type": media_type, "data": data_base64}})),
            Block::Document { name, media_type, data_base64, note, .. } if files => {
                out.push(json!({"type": "document", "source": {"type": "base64", "media_type": media_type, "data": &**data_base64}, "title": name}));
                out.push(json!({"type": "text", "text": note}));
            }
            Block::Document { text, .. } => out.push(json!({"type": "text", "text": text})),
            _ => {}
        }
    }
    out
}

/// A conversation written out, for a Claude Code session that was not there for it.
fn record(messages: &[Message]) -> String {
    let mut out = String::from("The conversation so far, written out because you were not there for it. Carry on from where it ends.\n");
    for m in messages {
        for b in &m.content {
            match (m.role, b) {
                (Role::User, Block::Text(t)) => out.push_str(&format!("\n[The admin] {t}\n")),
                (Role::Assistant, Block::Text(t)) => out.push_str(&format!("\n[You] {t}\n")),
                (_, Block::ToolUse { id, name, input }) => out.push_str(&format!("\n[You called {name} ({id}) with {input}]\n")),
                (_, Block::ToolResult { tool_use_id, content, is_error }) => out.push_str(&format!("\n[{} of {tool_use_id}] {content}\n", if *is_error { "Error" } else { "Result" })),
                (_, Block::Image { .. }) => out.push_str("\n[A picture, not shown again]\n"),
                (_, Block::Document { text, .. }) => out.push_str(&format!("\n[The admin attached a file] {text}\n")),
                _ => {}
            }
        }
    }
    out.push_str("\n[End of the record]\n");
    out
}

impl Run {
    /// Starts Claude Code on `content` (a user message): in the session `resume` names, or a new one.
    async fn start(model: &str, data_dir: &Path, system: &str, tools: &[ToolDef], resume: Option<String>, content: Vec<Value>) -> Result<Run, String> {
        let folder = private_folder()?;
        let socket = folder.0.join("s");
        let listener = tokio::net::UnixListener::bind(&socket).map_err(|e| format!("开不了给 Claude Code 的通道：{e}"))?;
        // The same folder every time: Claude Code keeps a session under the folder it was started in.
        let home = data_dir.join("claude-code");
        std::fs::create_dir_all(&home).map_err(|e| format!("建不了 claude-code 目录：{e}"))?;
        let me = std::env::current_exe().map_err(|e| e.to_string())?;
        let servers = json!({"mcpServers": {SERVER: {"command": me, "args": ["cc-bridge", socket]}}});
        let session = resume.clone().unwrap_or_else(uuid);
        let mut cmd = claude();
        cmd.current_dir(&home)
            .args(["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--include-partial-messages"])
            // No tools of its own, no settings, hooks, memory files, skills or servers from this machine: the
            // environment's prompt and tools only.
            .args(["--tools", "", "--setting-sources", "", "--disable-slash-commands", "--strict-mcp-config"])
            .args(["--mcp-config", &servers.to_string(), "--allowedTools", &format!("mcp__{SERVER}")])
            .args(["--model", model])
            .args(if resume.is_some() { ["--resume", &session] } else { ["--session-id", &session] })
            // A call waits for as long as the chat takes to run the tool, or the admin to answer a question.
            .env("MCP_TOOL_TIMEOUT", IDLE.as_millis().to_string())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
        if !system.is_empty() {
            let prompt = folder.0.join("system.txt");
            std::fs::write(&prompt, system).map_err(|e| format!("写不了给 Claude Code 的说明：{e}"))?;
            cmd.arg("--system-prompt-file").arg(prompt);
        }
        let mut child = cmd.spawn().map_err(|_| NOT_INSTALLED.to_string())?;
        let (events_in, events) = mpsc::unbounded_channel();
        let (answer, answers) = mpsc::unbounded_channel();
        tokio::spawn(serve_tools(listener, tools.to_vec(), events_in.clone(), answers));
        let out = child.stdout.take().ok_or("读不到 Claude Code 的输出。")?;
        tokio::spawn(async move {
            let mut lines = BufReader::new(out).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Ok(v) = serde_json::from_str::<Value>(&line) {
                    if events_in.send(Event::Said(v)).is_err() {
                        return;
                    }
                }
            }
            let _ = events_in.send(Event::Gone);
        });
        let mut stdin = child.stdin.take().ok_or("写不进 Claude Code。")?;
        let line = json!({"type": "user", "message": {"role": "user", "content": content}});
        stdin.write_all(format!("{line}\n").as_bytes()).await.map_err(|e| format!("写不进 Claude Code：{e}"))?;
        Ok(Run { _child: child, stdin: Some(stdin), events, answer, session, asked: vec![], waiting: vec![], results: HashMap::new(), _folder: folder, touched: Instant::now() })
    }

    /// Answers every waiting call whose result the chat has brought.
    fn settle(&mut self) {
        let mut i = 0;
        while i < self.waiting.len() {
            let (rpc, name, input, tool_use) = &self.waiting[i];
            // Claude Code says which call this is; one that does not is the first unanswered call that looks like it.
            let id = tool_use.clone().filter(|id| self.asked.iter().any(|a| a.0 == *id)).or_else(|| self.asked.iter().find(|a| a.1 == *name && a.2 == *input).map(|a| a.0.clone()));
            match id.and_then(|id| self.results.remove(&id).map(|r| (id, r))) {
                Some((id, (text, is_error))) => {
                    let _ = self.answer.send(json!({"jsonrpc": "2.0", "id": rpc, "result": {"content": [{"type": "text", "text": text}], "isError": is_error}}).to_string());
                    self.asked.retain(|a| a.0 != id);
                    self.waiting.remove(i);
                }
                None => i += 1,
            }
        }
    }

    /// Reads on until the model has said its next piece: a reply that calls tools (the process then waits for
    /// their results), or the end of the turn.
    async fn next(&mut self, on_text: &TextSink) -> Result<Reply, String> {
        // (kind, text or partial input, tool id, tool name) for each block of the message being written.
        let mut blocks: Vec<(String, String, String, String)> = vec![];
        let mut stop = String::new();
        let mut usage = Usage::default();
        let mut done: Option<Vec<Block>> = None;
        loop {
            self.settle();
            match self.events.recv().await.unwrap_or(Event::Gone) {
                Event::Call { rpc, name, input, tool_use } => self.waiting.push((rpc, name, input, tool_use)),
                Event::Gone => return done.map(|content| Reply { content, stop: Stop::EndTurn, usage }).ok_or_else(|| "Claude Code 没说完就退出了，请再试一次。".into()),
                Event::Said(v) if v["type"] == "stream_event" && v["parent_tool_use_id"].is_null() => {
                    let ev = &v["event"];
                    match ev["type"].as_str().unwrap_or_default() {
                        "message_start" => {
                            blocks.clear();
                            usage.input_tokens += ev["message"]["usage"]["input_tokens"].as_u64().unwrap_or(0);
                        }
                        "content_block_start" => {
                            let b = &ev["content_block"];
                            blocks.push((b["type"].as_str().unwrap_or_default().into(), String::new(), b["id"].as_str().unwrap_or_default().into(), b["name"].as_str().unwrap_or_default().into()));
                        }
                        "content_block_delta" => {
                            if let Some(b) = blocks.last_mut() {
                                if let Some(t) = ev["delta"]["text"].as_str() {
                                    on_text(t);
                                    b.1.push_str(t);
                                } else if let Some(j) = ev["delta"]["partial_json"].as_str() {
                                    b.1.push_str(j);
                                }
                            }
                        }
                        "message_delta" => {
                            stop = ev["delta"]["stop_reason"].as_str().unwrap_or_default().into();
                            usage.output_tokens += ev["usage"]["output_tokens"].as_u64().unwrap_or(0);
                        }
                        "message_stop" => {
                            let mut content = vec![];
                            for (kind, text, id, name) in blocks.drain(..) {
                                match kind.as_str() {
                                    "text" if !text.is_empty() => content.push(Block::Text(text)),
                                    "tool_use" => {
                                        let input: Value = serde_json::from_str(if text.is_empty() { "{}" } else { &text }).unwrap_or_else(|_| json!({"_raw": text}));
                                        let name = name.strip_prefix(PREFIX).unwrap_or(&name).to_string();
                                        self.asked.push((id.clone(), name.clone(), input.clone()));
                                        content.push(Block::ToolUse { id, name, input });
                                    }
                                    _ => {}
                                }
                            }
                            if stop == "tool_use" {
                                return Ok(Reply { content, stop: Stop::ToolUse, usage });
                            }
                            done = Some(content);
                        }
                        _ => {}
                    }
                }
                // The turn is over. Closing the input lets the process go.
                Event::Said(v) if v["type"] == "result" => {
                    self.stdin = None;
                    if v["is_error"] == true {
                        let said = v["result"].as_str().unwrap_or("Claude Code 报了错。");
                        return Err(if said.contains("authenticat") || said.contains("log in") || said.contains("/login") { NOT_SIGNED_IN.into() } else { format!("Claude Code：{said}") });
                    }
                    let content = done.take().unwrap_or_else(|| v["result"].as_str().filter(|t| !t.is_empty()).map(|t| vec![Block::Text(t.into())]).unwrap_or_default());
                    let stop = match stop.as_str() {
                        "max_tokens" => Stop::MaxTokens,
                        "refusal" => Stop::Refusal(None),
                        _ => Stop::EndTurn,
                    };
                    return Ok(Reply { content, stop, usage });
                }
                Event::Said(_) => {}
            }
        }
    }
}

// ---------- the model ----------

pub struct Client {
    pub model: String,
    pub data_dir: PathBuf,
    /// Claude Code did not take a message with a file in it: files go as their text from then on (as `llm::Anthropic`).
    pub files_as_text: std::sync::atomic::AtomicBool,
}

impl Model for Client {
    fn reads_pdf(&self) -> bool {
        !self.files_as_text.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn send<'a>(&'a self, system: &'a str, tools: &'a [ToolDef], messages: &'a [Message]) -> BoxFut<'a, Result<Reply, String>> {
        self.stream(system, tools, messages, std::sync::Arc::new(|_| {}))
    }

    fn stream<'a>(&'a self, system: &'a str, tools: &'a [ToolDef], messages: &'a [Message], on_text: TextSink) -> BoxFut<'a, Result<Reply, String>> {
        Box::pin(async move {
            let (last, before) = messages.split_last().ok_or("没有要说的话。")?;
            let brought: Vec<(&String, &String, bool)> = last.content.iter().filter_map(|b| if let Block::ToolResult { tool_use_id, content, is_error } = b { Some((tool_use_id, content, *is_error)) } else { None }).collect();
            let waiting = {
                let mut all = WAITING.lock().unwrap_or_else(|e| e.into_inner());
                // Whoever never came back is let go.
                all.retain(|r| r.touched.elapsed() < IDLE);
                let asked = all.iter().position(|r| brought.iter().any(|(id, ..)| r.asked.iter().any(|a| a.0 == **id))).map(|i| all.swap_remove(i));
                // So is one whose calls the chat answered without coming back with the answers (the admin stopped
                // the turn, or it ran into its cap): they are in the history before this message, and nobody will
                // bring them now.
                let answered: std::collections::HashSet<&str> =
                    before.iter().flat_map(|m| &m.content).filter_map(|b| if let Block::ToolResult { tool_use_id, .. } = b { Some(tool_use_id.as_str()) } else { None }).collect();
                all.retain(|r| !r.asked.iter().any(|a| answered.contains(a.0.as_str())));
                asked
            };
            let mut run = match waiting {
                // The process that asked is still there: hand it the results and let it go on.
                Some(mut run) => {
                    // Anything the admin said along with an answer goes with the first result; a file, as its text.
                    let also: String = last
                        .content
                        .iter()
                        .filter_map(|b| match b {
                            Block::Text(t) | Block::Document { text: t, .. } => Some(format!("\n\n[The admin adds] {t}")),
                            _ => None,
                        })
                        .collect();
                    for (i, (id, content, is_error)) in brought.iter().enumerate() {
                        run.results.insert((*id).clone(), (format!("{content}{}", if i == 0 { also.as_str() } else { "" }), *is_error));
                    }
                    run
                }
                // A new message in a conversation Claude Code holds: the same session goes on.
                None if brought.is_empty() => {
                    let session = SESSIONS.lock().unwrap_or_else(|e| e.into_inner()).remove(&mark(tools, before));
                    let mut content = said_by_user(last, self.reads_pdf());
                    if session.is_none() && !before.is_empty() {
                        content.insert(0, json!({"type": "text", "text": record(before)}));
                    }
                    let mut run = Run::start(&self.model, &self.data_dir, system, tools, session, content).await?;
                    if !(self.reads_pdf() && crate::llm::has_files(std::slice::from_ref(last))) {
                        run
                    } else {
                        // A message with a file in it that Claude Code does not take: said once more in a session of
                        // its own (the first may hold the message it choked on), with the file's text in its place.
                        match run.next(&on_text).await {
                            Ok(reply) => return Ok(self.keep(run, reply, tools, messages)),
                            Err(e) if e == NOT_SIGNED_IN => return Err(e),
                            Err(_) => {
                                self.files_as_text.store(true, std::sync::atomic::Ordering::Relaxed);
                                Run::start(&self.model, &self.data_dir, system, tools, None, vec![json!({"type": "text", "text": record(messages)})]).await?
                            }
                        }
                    }
                }
                // The process that asked is gone (the server restarted, or the wait was too long): a new one reads
                // what happened, results included.
                None => Run::start(&self.model, &self.data_dir, system, tools, None, vec![json!({"type": "text", "text": record(messages)})]).await?,
            };
            let reply = run.next(&on_text).await?;
            Ok(self.keep(run, reply, tools, messages))
        })
    }
}

impl Client {
    /// After a reply: a run that waits for tool results is kept to be handed them, and one that ended its turn is
    /// remembered as the session that holds the conversation so far.
    fn keep(&self, mut run: Run, reply: Reply, tools: &[ToolDef], messages: &[Message]) -> Reply {
        run.touched = Instant::now();
        if reply.stop == Stop::ToolUse {
            WAITING.lock().unwrap_or_else(|e| e.into_inner()).push(run);
        } else {
            let mut after = messages.to_vec();
            after.push(Message { role: Role::Assistant, content: reply.content.clone() });
            SESSIONS.lock().unwrap_or_else(|e| e.into_inner()).insert(mark(tools, &after), run.session.clone());
        }
        reply
    }
}

/// `cms-harness cc-bridge <socket>`: what Claude Code starts to reach the tools. It only carries lines between
/// its own input and output and the socket the server listens on.
pub fn bridge(socket: &str) -> std::io::Result<()> {
    let stream = std::os::unix::net::UnixStream::connect(socket)?;
    let mut to_server = stream.try_clone()?;
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut std::io::stdin().lock(), &mut to_server);
        let _ = to_server.shutdown(std::net::Shutdown::Write);
    });
    std::io::copy(&mut &stream, &mut std::io::stdout().lock()).map(|_| ())
}

#[cfg(test)]
mod tests {
    /// The private folder goes when it is let go, with what was written in it: a start that fails drops it.
    #[test]
    fn a_private_folder_let_go_is_removed_with_the_prompt_in_it() {
        let at = {
            let folder = super::private_folder().unwrap();
            std::fs::write(folder.0.join("system.txt"), "prompt").unwrap();
            folder.0.clone()
        };
        assert!(!at.exists(), "{} is left behind", at.display());
    }
}
