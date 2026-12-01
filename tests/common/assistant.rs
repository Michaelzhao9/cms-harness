//! A made-up surface for the assistant's tests: a lending shelf (`shelf`) whose members borrow books and whose
//! keepers add them, a second surface beside it (`club`), a model that answers from a script, and a member's
//! browser.
use super::*;
use cms_harness::llm::{Block, BoxFut, Message, Model, Reply, Stop, ToolDef, Usage};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub const KEY: &str = "sk-shelf-SECRET-9f3a";

const BOOKS: &str = r#"import { has } from "./_lib.js";
export const assistant = {
  read: "书架上的书：列出每本书的编号、书名和还剩几本。",
  change: "借书和上架。body 是 { action, … }：borrow 借一本，要 id；add 上架一本新书，要 title 和 stock，只有管理员能做。",
};
export default function (req) {
  if (req.method === "GET") return { books: db.query("books", { limit: 100, sort: "id" }).items, assistant: req.assistant };
  const b = req.body || {};
  if (b.action === "add") {
    if (!has(req.member, "管理员")) return reply(403, { error: "只有管理员能上架。" });
    return { id: db.create("books", { title: b.title, stock: b.stock }) };
  }
  if (b.action === "borrow") {
    const book = db.get("books", b.id);
    if (!book) return reply(404, { error: "没有这本书。" });
    if (book.stock < 1) return reply(400, { error: "这本书借完了。" });
    db.update("books", b.id, { stock: book.stock - 1 });
    db.create("loans", { book: book.title, who: req.member.name });
    return { ok: true, left: book.stock - 1, assistant: req.assistant };
  }
  return reply(400, { error: "不认识的 action。" });
}
"#;

/// Publishes the two surfaces, their functions and two books: 三体 (2 left) and 活着 (none left). Leaves one
/// function of the shelf as a draft only. Returns the two books' numbers.
pub fn shelf(app: &Shared) -> (i64, i64) {
    let b = builder();
    let file = |path: &str, content: &str| drop(ok(app, &b, "write_site_file", json!({ "path": path, "content": content, "note": "n" })));
    ok(app, &b, "set_member_login", json!({ "enabled": true, "note": "n" }));
    ok(app, &b, "set_end", json!({ "name": "shelf", "title": "图书角", "enter": "members", "tags": ["管理员", "读者"], "note": "n" }));
    ok(app, &b, "set_end", json!({ "name": "club", "title": "读书会", "enter": "members", "note": "n" }));
    ok(app, &b, "create_collection", json!({ "name": "books", "title": "书", "note": "n", "fields": [
        { "name": "title", "title": "书名", "type": "text", "required": true }, { "name": "stock", "title": "还剩", "type": "number" } ] }));
    ok(app, &b, "create_collection", json!({ "name": "loans", "title": "借出", "note": "n", "fields": [
        { "name": "book", "title": "书", "type": "text" }, { "name": "who", "title": "谁", "type": "text" } ] }));
    file("shelf/index.html", "<p>图书角</p><script src=\"/shelf/app.js\"></script>");
    file("shelf/app.js", "fetch(\"/api/v1/assistant\").then(r => r.json());");
    file("club/index.html", "<p>读书会</p>");
    file("shelf/_fn/_lib.js", "export const has = (m, t) => !!m && String(m.tag || \"\").split(\"、\").includes(t);\nexport default () => ({ module: true });");
    file("shelf/_fn/books.js", BOOKS);
    // Keeps the assistant out: an address another service calls.
    file("shelf/_fn/secret.js", "export const assistant = false;\nexport default () => ({ secret: \"kept out\" });");
    // Says nothing for the assistant: what it is told is written from the source.
    file("shelf/_fn/hours.js", "// 开放时间：GET 回答哪几天开门。\nexport default () => ({ open: [\"周一\", \"周三\"] });");
    file("shelf/_fn/peek.js", "export const assistant = { read: \"看一眼书架（会记一笔）。\" };\nexport default (req) => { db.create(\"loans\", { book: \"peek\", who: \"x\" }); return { peeked: true }; };");
    file("shelf/_fn/_assistant.js", "export const about = \"这是图书角：大家在这里借书。借书前先看还剩几本。\";");
    file("club/_fn/notes.js", "export const assistant = { change: \"记一条读书笔记，body 是 { text }。\" };\nexport default (req) => ({ noted: (req.body || {}).text || null });");
    file("_fn/hello.js", "export const assistant = { read: \"网站问好。\" };\nexport default () => ({ hello: \"site\" });");
    let one = ok(app, &b, "create_record", json!({ "collection": "books", "data": { "title": "三体", "stock": 2 }, "note": "n" }))["id"].as_i64().unwrap();
    let two = ok(app, &b, "create_record", json!({ "collection": "books", "data": { "title": "活着", "stock": 0 }, "note": "n" }))["id"].as_i64().unwrap();
    publish_all(app);
    // Written after the publish: a draft, which no member's assistant may reach.
    file("shelf/_fn/draft.js", "export const assistant = { read: \"还没发布的功能。\" };\nexport default () => ({ draft: true });");
    (one, two)
}

/// Turns the assistant of `surface` on (its settings saved, with `KEY`) and has `model` answer for it.
pub fn turn_on(app: &Shared, surface: &str, model: Arc<Scripted>) {
    cms_harness::assistant::save(&app.conn(), surface, "http://127.0.0.1:9/v1", "shelf-model", Some(KEY)).unwrap();
    app.assistant.use_model(model);
}

/// A request as a browser on page `from` sends it; the answer as JSON (null when it is not JSON).
pub async fn ask(app: &Shared, req: axum::http::request::Builder, from: &str, cookie: Option<&str>, body: Option<Value>) -> (StatusCode, Value) {
    let mut req = req.header(header::REFERER, format!("http://127.0.0.1:4200{from}"));
    if let Some(c) = cookie {
        req = req.header(header::COOKIE, c);
    }
    let body = match body {
        Some(b) => {
            req = req.header(header::CONTENT_TYPE, "application/json");
            axum::body::Body::from(b.to_string())
        }
        None => axum::body::Body::empty(),
    };
    let resp = cms_harness::api::router(app.clone()).oneshot(req.body(body).unwrap()).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

/// An account of `surface` carrying `tags`, signed in from that surface's page: its number and its cookie.
pub async fn member(app: &Shared, surface: &str, account: &str, tags: &str) -> (i64, String) {
    let made = ok(app, &builder(), "create_member", json!({ "email": account, "password": "abc12345", "name": account, "end": surface, "data": { "tag": tags }, "note": "n" }));
    let from = format!("/{surface}/");
    let req = Request::post("/api/v1/members/login").header(header::REFERER, format!("http://127.0.0.1:4200{from}")).header(header::CONTENT_TYPE, "application/json");
    let resp = cms_harness::api::router(app.clone()).oneshot(req.body(axum::body::Body::from(json!({ "email": account, "password": "abc12345" }).to_string())).unwrap()).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK, "sign-in of {account}");
    let cookie = resp.headers()[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap().to_string();
    (made["id"].as_i64().unwrap(), cookie)
}

/// What the member's page reads of their assistant, once the turn under way has ended.
pub async fn idle(app: &Shared, from: &str, cookie: &str) -> Value {
    for _ in 0..400 {
        let (status, v) = ask(app, Request::get("/api/v1/assistant"), from, Some(cookie), None).await;
        assert_eq!(status, StatusCode::OK, "{v}");
        if v["busy"] == false {
            return v;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("the turn never ended");
}

/// Says `text` from the member's page and waits for the turn to end.
pub async fn says(app: &Shared, from: &str, cookie: &str, text: &str) -> Value {
    let (status, v) = ask(app, Request::post("/api/v1/assistant/say"), from, Some(cookie), Some(json!({ "text": text }))).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    idle(app, from, cookie).await
}

/// How many of a book are left, and how many loans there are.
pub fn stock(app: &Shared, book: i64) -> (i64, i64) {
    let conn = app.conn();
    let left = conn.query_row("SELECT published FROM records WHERE id = ?1", [book], |r| r.get::<_, String>(0)).unwrap();
    let loans = conn.query_row("SELECT count(*) FROM records WHERE collection = 'loans' AND published IS NOT NULL", [], |r| r.get(0)).unwrap();
    (serde_json::from_str::<Value>(&left).unwrap()["stock"].as_f64().unwrap() as i64, loans)
}

/// A model that answers from a script and keeps everything it was sent.
#[derive(Default)]
pub struct Scripted {
    pub replies: Mutex<VecDeque<Reply>>,
    pub systems: Mutex<Vec<String>>,
    pub tools: Mutex<Vec<Vec<ToolDef>>>,
    pub heard: Mutex<Vec<Vec<Message>>>,
    pub reads_pdf: bool,
    /// The sources it was asked to describe a function from, apart from the conversation.
    pub described: Mutex<Vec<String>>,
    /// Asked to describe a function, it cannot be reached.
    pub describe_fails: AtomicBool,
}

/// What the scripted model writes of a function: its file's name and first line, as it was sent them.
pub fn written(source: &str) -> String {
    source.lines().skip(1).take(2).collect::<Vec<_>>().join(" ").replace('"', "'")
}

impl Scripted {
    pub fn new(replies: Vec<Reply>) -> Arc<Scripted> {
        Arc::new(Scripted { replies: Mutex::new(replies.into()), ..Default::default() })
    }

    pub fn then(&self, replies: Vec<Reply>) {
        self.replies.lock().unwrap().extend(replies);
    }

    /// Everything the model was ever sent, as one text: the prompts, the tools and every message.
    pub fn all_it_saw(&self) -> String {
        format!("{:?}\n{:?}\n{:?}", self.systems.lock().unwrap(), self.tools.lock().unwrap(), self.heard.lock().unwrap())
    }

    /// The answers to its calls in the last request it was sent.
    pub fn last_results(&self) -> Vec<(String, bool)> {
        let heard = self.heard.lock().unwrap();
        heard.last().and_then(|m| m.last()).into_iter().flat_map(|m| &m.content).filter_map(|b| match b {
            Block::ToolResult { content, is_error, .. } => Some((content.clone(), *is_error)),
            _ => None,
        }).collect()
    }

    /// The names of the tools it was last offered.
    pub fn offered(&self) -> Vec<String> {
        self.tools.lock().unwrap().last().into_iter().flatten().map(|t| t.name.clone()).collect()
    }
}

impl Model for Scripted {
    fn reads_pdf(&self) -> bool {
        self.reads_pdf
    }

    fn send<'a>(&'a self, system: &'a str, tools: &'a [ToolDef], messages: &'a [Message]) -> BoxFut<'a, Result<Reply, String>> {
        Box::pin(async move {
            // Asked to write what a function does: answered apart from the script.
            if system.starts_with("你在给一个 AI 助理写说明书") {
                let source: String = messages.iter().flat_map(|m| &m.content).filter_map(|b| if let Block::Text(t) = b { Some(t.clone()) } else { None }).collect();
                self.described.lock().unwrap().push(source.clone());
                if self.describe_fails.load(Ordering::Relaxed) {
                    return Err("连不上模型接口：stand-in".to_string());
                }
                let said = written(&source);
                return Ok(done(&format!("{{\"read\": \"写好的说明（读）{said}\", \"change\": \"写好的说明（改）{said}\"}}")));
            }
            self.systems.lock().unwrap().push(system.to_string());
            self.tools.lock().unwrap().push(tools.to_vec());
            self.heard.lock().unwrap().push(messages.to_vec());
            Ok(self.replies.lock().unwrap().pop_front().unwrap_or_else(|| done("好了。")))
        })
    }
}

pub fn calls(uses: &[(&str, &str, Value)]) -> Reply {
    Reply { content: uses.iter().map(|(id, name, input)| Block::ToolUse { id: id.to_string(), name: name.to_string(), input: input.clone() }).collect(), stop: Stop::ToolUse, usage: Usage::default() }
}

pub fn call(id: &str, name: &str, input: Value) -> Reply {
    calls(&[(id, name, input)])
}

pub fn done(text: &str) -> Reply {
    Reply { content: vec![Block::Text(text.into())], stop: Stop::EndTurn, usage: Usage::default() }
}
