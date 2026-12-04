//! What a 端's functions keep going between their runs, for talking to another service that talks back: a chat
//! app, a payment that answers later. A function sets it up in its run; the server carries it on outside any run.
//!
//! - **Waits** (`waits.set(key, spec)`): a request to a registered outside service (`services`) that the server
//!   makes again and again, holding no database connection while it waits (up to `services::LONGEST`), and hands
//!   every answer to a function: `req.method` `"WAIT"`, `req.wait` `{key, data, status, ok, headers, body, text,
//!   error}`. It goes on until stopped; that function changes it (a new cursor) with `waits.set` on the same key.
//! - **A member's assistant** (`ai.say(member, {...})` and `decide`, `stop`, `reset`): carried out after the
//!   run, as that member, by the assistant of the 端 the calling function belongs to, in a conversation the
//!   function names. When the turn ends, its `then` function is run: `req.method` `"ASSISTANT"`, `req.turn`
//!   `{member, conversation, data, said, pending, error}`. A file is handed over as a service request the server
//!   makes before the turn (and opens, `decrypt`), so it never passes through a run.
//! - **Secrets** (`secrets.get(name)`, `secrets.set(name, value)`): values a function keeps sealed (a token).
//!
//! All three are written in the run's own transaction: a run that fails, or a trial, sets up nothing. The kernel
//! knows nothing of what is on the other side: the 端's own files do.

use crate::assistant::{self, Entry, Who};
use crate::chat::Attachment;
use crate::db::{params, Connection, OptionalExtension};
use crate::func::Call;
use crate::{services, Shared, System};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS fn_waits(key TEXT PRIMARY KEY, sealed TEXT NOT NULL, rev INTEGER NOT NULL DEFAULT 1,
  set_by TEXT NOT NULL, last_at TEXT, last_error TEXT);
CREATE TABLE IF NOT EXISTS fn_asks(id INTEGER PRIMARY KEY AUTOINCREMENT, sealed TEXT NOT NULL, set_by TEXT NOT NULL,
  at TEXT NOT NULL DEFAULT (datetime('now')));
CREATE TABLE IF NOT EXISTS fn_secrets(name TEXT PRIMARY KEY, sealed TEXT NOT NULL, updated_at TEXT NOT NULL DEFAULT (datetime('now')));
";

/// Waits one system may keep.
pub(crate) const MAX_WAITS: i64 = 50;
/// What may be waiting to be carried out for the assistants of one system.
pub(crate) const MAX_ASKS: i64 = 100;
/// A wait's spec, a secret's value, an ask: at most this much, as JSON.
pub(crate) const MAX_SPEC: usize = 32 * 1024;
/// A file handed to an assistant (`say`'s `files`): at most this large, fetched within `services::LONGEST`.
const MAX_FILE: usize = crate::media::MAX_BYTES;
/// After an answer, the next request goes out this much later; after a failure to reach the service, `AFTER_FAULT`;
/// after the function itself failed, `AFTER_FAILED`.
pub(crate) const AFTER_ANSWER: Duration = Duration::from_millis(300);
pub(crate) const AFTER_FAULT: Duration = Duration::from_secs(5);
pub(crate) const AFTER_FAILED: Duration = Duration::from_secs(30);

fn db(e: crate::db::Error) -> String {
    format!("读写数据库失败：{e}")
}

fn sized(v: &Value, what: &str) -> Result<String, String> {
    let text = v.to_string();
    if text.len() > MAX_SPEC {
        return Err(format!("{what}太大了：最多 {} KB。", MAX_SPEC / 1024));
    }
    Ok(text)
}

fn name_ok(name: &str, what: &str) -> Result<(), String> {
    if name.is_empty() || name.chars().count() > 100 || name.chars().any(char::is_control) {
        return Err(format!("{what}是 1 到 100 个字的文字。"));
    }
    Ok(())
}

/// A function's address, as `then` names it: `/login/_fn/wx-event`.
fn fn_path(v: &Value, what: &str) -> Result<String, String> {
    let p = v.as_str().unwrap_or_default();
    if !p.starts_with('/') || !crate::func::is_fn_path(p.trim_start_matches('/')) || p.contains("..") {
        return Err(format!("{what}是一个函数的地址，比如 \"/login/_fn/wx-event\"。"));
    }
    Ok(p.to_string())
}

// ---------- the calls a run makes ----------

/// One of the calls a function makes here (`func`): `wait_set`, `wait_stop`, `wait_get`, `ask`, `secret_get`,
/// `secret_set`, `member_stamp`. `path` is the calling function's address; `home` the data folder, whose key the
/// services' requests are checked with.
pub fn op(conn: &Connection, home: &std::path::Path, path: &str, op: &str, a: &Value) -> Result<Value, String> {
    let set_by = path.to_string();
    match op {
        "wait_set" => {
            let key = a[0].as_str().unwrap_or_default();
            name_ok(key, "waits.set 的第一个参数（名字）")?;
            let spec = &a[1];
            let service = spec["service"].as_str().ok_or("waits.set 的第二个参数要有 service：登记过的外部服务的名字。")?;
            let at = spec["path"].as_str().ok_or("waits.set 的第二个参数要有 path：发到服务的哪个路径。")?;
            fn_path(&spec["then"], "then ")?;
            // Checked now as the request it will be, so a mistake shows in this run and not later in the log.
            services::prepare(conn, home, &json!([service, at, request_options(spec)]))?;
            let sealed = services::seal_own(&format!("fn-wait:{key}"), &sized(spec, "waits.set 的内容")?)?;
            let n: i64 = conn.query_row("SELECT COUNT(*) FROM fn_waits WHERE key <> ?1", [key], |r| r.get(0)).map_err(db)?;
            if n >= MAX_WAITS {
                return Err(format!("一个系统最多同时有 {MAX_WAITS} 个 waits：先 waits.stop 不用的。"));
            }
            conn.execute(
                "INSERT INTO fn_waits(key, sealed, set_by) VALUES (?1, ?2, ?3) ON CONFLICT(key) DO UPDATE SET sealed = excluded.sealed, set_by = excluded.set_by, rev = rev + 1",
                params![key, sealed, set_by],
            )
            .map_err(db)?;
            Ok(Value::Null)
        }
        "wait_stop" => {
            let key = a[0].as_str().unwrap_or_default();
            Ok(json!(conn.execute("DELETE FROM fn_waits WHERE key = ?1", [key]).map_err(db)? > 0))
        }
        "wait_get" => Ok(wait_spec(conn, a[0].as_str().unwrap_or_default()).unwrap_or(Value::Null)),
        "secret_get" => {
            let name = a[0].as_str().unwrap_or_default();
            let sealed: Option<String> = conn.query_row("SELECT sealed FROM fn_secrets WHERE name = ?1", [name], |r| r.get(0)).optional().map_err(db)?;
            Ok(sealed.and_then(|s| services::open_own(&format!("fn-secret:{name}"), &s)).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null))
        }
        "secret_set" => {
            let name = a[0].as_str().unwrap_or_default();
            name_ok(name, "secrets.set 的第一个参数（名字）")?;
            if a[1].is_null() {
                conn.execute("DELETE FROM fn_secrets WHERE name = ?1", [name]).map_err(db)?;
            } else {
                let sealed = services::seal_own(&format!("fn-secret:{name}"), &sized(&a[1], "secrets.set 的值")?)?;
                conn.execute(
                    "INSERT INTO fn_secrets(name, sealed) VALUES (?1, ?2) ON CONFLICT(name) DO UPDATE SET sealed = excluded.sealed, updated_at = datetime('now')",
                    params![name, sealed],
                )
                .map_err(db)?;
            }
            Ok(Value::Null)
        }
        "member_stamp" => {
            use sha2::{Digest, Sha256};
            let id = a[0].as_i64().ok_or("members.stamp(id) 的 id 是会员的编号。")?;
            let hash: Option<String> = conn.query_row("SELECT password_hash FROM members WHERE id = ?1 AND status = 'active'", [id], |r| r.get(0)).optional().map_err(db)?;
            Ok(hash.map_or(Value::Null, |h| json!(hex::encode(&Sha256::digest(h.as_bytes())[..12]))))
        }
        "ask" => ask(conn, path, a),
        other => Err(format!("没有 {other} 这个操作。")),
    }
}

/// The options of a service request out of a wait's spec or a file's: what `services.call` takes.
fn request_options(spec: &Value) -> Value {
    let mut o = serde_json::Map::new();
    for k in ["method", "query", "headers", "json", "form", "body", "host", "timeout"] {
        if let Some(v) = spec.get(k).filter(|v| !v.is_null()) {
            o.insert(k.into(), v.clone());
        }
    }
    Value::Object(o)
}

fn wait_spec(conn: &Connection, key: &str) -> Option<Value> {
    let sealed: String = conn.query_row("SELECT sealed FROM fn_waits WHERE key = ?1", [key], |r| r.get(0)).optional().ok().flatten()?;
    services::open_own(&format!("fn-wait:{key}"), &sealed).and_then(|t| serde_json::from_str(&t).ok())
}

/// `ai.say / decide / stop / reset (member, options)`: checked, and queued for after the run.
fn ask(conn: &Connection, path: &str, a: &Value) -> Result<Value, String> {
    let kind = a[0].as_str().unwrap_or_default();
    if !["say", "decide", "stop", "reset"].contains(&kind) {
        return Err(format!("ai 没有 {kind}：只有 say、decide、stop、reset。"));
    }
    let member = a[1].as_i64().ok_or(format!("ai.{kind} 的第一个参数是会员的编号。"))?;
    let o = &a[2];
    let rel = path.trim_start_matches('/');
    let ends = crate::ends::load(conn, false);
    // The assistant of the 端 the function is in; the site's (`""`) for one in no 端's folder.
    let end = crate::ends::of(&ends, rel).map(|e| e.name.clone()).unwrap_or_default();
    crate::members::by_id(conn, member)
        .and_then(|m| m.on(&crate::ends::accounts_at(conn, rel, false)))
        .ok_or(format!("没有编号为 {member} 的会员，或者他不是这个端的人。"))?;
    let conversation = o["conversation"].as_str().unwrap_or_default();
    if conversation.is_empty() || conversation.len() > 32 || !conversation.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err("conversation 是这段对话的名字：字母、数字、- 和 _，最多 32 个，比如 \"wx\"。".into());
    }
    if !o["then"].is_null() {
        fn_path(&o["then"], "then ")?;
    }
    match kind {
        "say" => {
            let text = o["text"].as_str().unwrap_or_default();
            let files = o["files"].as_array().map_or(0, Vec::len);
            if text.trim().is_empty() && files == 0 {
                return Err("ai.say 要有 text 或 files。".into());
            }
            if files > crate::attach::MAX_FILES {
                return Err(format!("一次最多 {} 个文件。", crate::attach::MAX_FILES));
            }
        }
        "decide" if !o["yes"].is_boolean() => return Err("ai.decide 要说 yes: true 还是 false。".into()),
        _ => {}
    }
    let n: i64 = conn.query_row("SELECT COUNT(*) FROM fn_asks", [], |r| r.get(0)).map_err(db)?;
    if n >= MAX_ASKS {
        return Err("等着交给 AI 助理的事太多了，请稍后再试。".into());
    }
    let job = json!({ "kind": kind, "member": member, "surface": end, "options": o });
    let sealed = services::seal_own("fn-ask", &sized(&job, "交给 AI 助理的内容")?)?;
    conn.execute("INSERT INTO fn_asks(sealed, set_by) VALUES (?1, ?2)", params![sealed, path]).map_err(db)?;
    Ok(Value::Null)
}

// ---------- carried on outside the runs ----------

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    tokio::task::spawn_blocking(f).await.ok()
}

/// The loop that carries out what the runs set up: a worker for each wait, and what was asked of the assistants.
pub async fn run(app: Shared) {
    let mut waiting: HashMap<(String, String), tokio::task::JoinHandle<()>> = HashMap::new();
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    loop {
        tick.tick().await;
        let systems = app.systems();
        // (system, its waits, what was asked of its assistants, taken off the list)
        let a = app.clone();
        let found = blocking(move || {
            a.systems()
                .iter()
                .map(|sys| {
                    let conn = sys.conn();
                    let keys: Vec<String> = conn.prepare("SELECT key FROM fn_waits").and_then(|mut q| q.query_map([], |r| r.get(0)).map(|r| r.flatten().collect())).unwrap_or_default();
                    let asks: Vec<(i64, String)> = conn
                        .prepare("SELECT id, sealed FROM fn_asks ORDER BY id LIMIT 20")
                        .and_then(|mut q| q.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map(|r| r.flatten().collect()))
                        .unwrap_or_default();
                    for (id, _) in &asks {
                        let _ = conn.execute("DELETE FROM fn_asks WHERE id = ?1", [id]);
                    }
                    (sys.name.clone(), keys, asks)
                })
                .collect::<Vec<_>>()
        })
        .await
        .unwrap_or_default();
        let mut live = std::collections::HashSet::new();
        for (sys, keys, asks) in found {
            for key in keys {
                live.insert((sys.clone(), key.clone()));
                let id = (sys.clone(), key.clone());
                if waiting.get(&id).is_none_or(|t| t.is_finished()) {
                    waiting.insert(id, tokio::spawn(keep_waiting(app.clone(), sys.clone(), key)));
                }
            }
            for (_, sealed) in asks {
                match services::open_own("fn-ask", &sealed).and_then(|t| serde_json::from_str::<Value>(&t).ok()) {
                    Some(job) => drop(tokio::spawn(carry_out(app.clone(), sys.clone(), job))),
                    None => eprintln!("系统“{sys}”有一件交给 AI 助理的事解不开：{}", services::LOST),
                }
            }
        }
        // A wait that was stopped (or whose system is gone) ends now, not after its request comes back.
        waiting.retain(|id, task| {
            let keep = live.contains(id) && !task.is_finished();
            if !keep {
                task.abort();
            }
            keep
        });
        drop(systems);
    }
}

/// What a wait's row is now: (its spec, its revision); `None` once stopped.
fn wait_now(sys: &System, key: &str) -> Option<(Value, i64, String)> {
    let conn = sys.read();
    let (rev, set_by): (i64, String) = conn.query_row("SELECT rev, set_by FROM fn_waits WHERE key = ?1", [key], |r| Ok((r.get(0)?, r.get(1)?))).optional().ok().flatten()?;
    Some((wait_spec(&conn, key).unwrap_or(Value::Null), rev, set_by))
}

/// Makes one wait's request again and again, and hands each answer to its function, until it is stopped.
async fn keep_waiting(app: Shared, sys_name: String, key: String) {
    loop {
        let Some(sys) = app.system(&sys_name) else { return };
        let (s, k) = (sys.clone(), key.clone());
        let Some(Some((spec, rev, _))) = blocking(move || wait_now(&s, &k)).await else { return };
        let note = |sys: Arc<System>, key: String, error: Option<String>| {
            blocking(move || drop(sys.conn().execute("UPDATE fn_waits SET last_at = datetime('now'), last_error = ?2 WHERE key = ?1", params![key, error])))
        };
        if spec.is_null() {
            note(sys.clone(), key.clone(), Some(services::LOST.into())).await;
            tokio::time::sleep(AFTER_FAILED).await;
            continue;
        }
        // The request goes out with no connection held: only its checking reads the database.
        let (s, args) = (sys.clone(), json!([spec["service"], spec["path"], request_options(&spec)]));
        let ready = blocking(move || services::prepare(&s.read(), &s.home, &args)).await.unwrap_or_else(|| Err("检查请求时出错了。".into()));
        let got = match ready {
            Ok(r) => {
                let hidden = r.hidden.clone();
                r.send(1024 * 1024).await.map(|(status, heads, bytes)| services::answer(&hidden, status, heads, &bytes))
            }
            Err(e) => Err(e),
        };
        // Stopped or changed while it waited: what came back is for a wait that is no longer this one.
        let (s, k) = (sys.clone(), key.clone());
        match blocking(move || wait_now(&s, &k)).await.flatten() {
            Some((_, now, _)) if now == rev => {}
            Some(_) => continue,
            None => return,
        }
        let fault = got.as_ref().err().cloned();
        let mut wait = got.unwrap_or_else(|_| json!({ "status": 0, "ok": false, "headers": {}, "text": "", "body": null }));
        wait["key"] = json!(key);
        wait["data"] = spec["data"].clone();
        wait["error"] = json!(fault);
        let then = spec["then"].as_str().unwrap_or_default().to_string();
        let (s, call) = (sys.clone(), Call { method: "WAIT".into(), path: then.clone(), wait: Some(wait), ..Default::default() });
        let out = blocking(move || crate::timers::run_env(&s, &call, &format!("等待“{}”要交给的函数 {} 没有发布。", call.wait.as_ref().map_or("", |w| w["key"].as_str().unwrap_or("")), call.path))).await;
        let failed = out.as_ref().map_or(Some("运行出错了。".to_string()), |o| o.error.clone().or_else(|| (o.status >= 400).then(|| format!("函数回答了 {}", o.status))));
        note(sys, key.clone(), failed.clone().or_else(|| fault.clone())).await;
        tokio::time::sleep(if failed.is_some() { AFTER_FAILED } else if fault.is_some() { AFTER_FAULT } else { AFTER_ANSWER }).await;
    }
}

/// AES-128-ECB with PKCS#7 padding. The key: 32 hex characters, or base64 of its 16 bytes (or of those 32 hex
/// characters, as some services give it).
fn decrypt(key: &str, data: &[u8]) -> Result<Vec<u8>, String> {
    use aes::cipher::{generic_array::GenericArray, BlockDecrypt, KeyInit};
    use base64::Engine;
    let bad = || "这个文件解不开。".to_string();
    let key = key.trim();
    let raw = hex::decode(key).ok().filter(|k| k.len() == 16).or_else(|| {
        let b = base64::engine::general_purpose::STANDARD.decode(key).ok()?;
        if b.len() == 32 { hex::decode(&b).ok() } else { Some(b) }
    });
    let key: [u8; 16] = raw.and_then(|k| k.try_into().ok()).ok_or("钥匙不对：要 32 个十六进制字符，或者 16 个字节的 base64。")?;
    if data.is_empty() || !data.len().is_multiple_of(16) {
        return Err(bad());
    }
    let cipher = aes::Aes128::new(GenericArray::from_slice(&key));
    let mut out = data.to_vec();
    out.as_chunks_mut::<16>().0.iter_mut().for_each(|block| cipher.decrypt_block(GenericArray::from_mut_slice(block)));
    let pad = *out.last().ok_or_else(bad)? as usize;
    if pad == 0 || pad > 16 || out[out.len() - pad..].iter().any(|b| *b as usize != pad) {
        return Err(bad());
    }
    out.truncate(out.len() - pad);
    Ok(out)
}

/// Fetches a file `say` was given, and opens it when asked to.
async fn fetch(sys: Arc<System>, f: Value) -> Result<Attachment, String> {
    let name: String = f["name"].as_str().unwrap_or("文件").chars().filter(|c| !c.is_control() && *c != '/' && *c != '\\').take(120).collect();
    let mut o = request_options(&f);
    o["timeout"] = json!(services::LONGEST);
    let args = json!([f["service"], f["path"], o]);
    let s = sys.clone();
    let ready = blocking(move || services::prepare(&s.read(), &s.home, &args)).await.unwrap_or_else(|| Err("检查请求时出错了。".into()))?;
    let (status, _, bytes) = ready.send(MAX_FILE + 16).await?;
    if !(200..300).contains(&status) {
        return Err(format!("取不到（{status}）"));
    }
    let bytes = match f["decrypt"]["key"].as_str() {
        Some(key) if f["decrypt"]["alg"].as_str().unwrap_or("aes-128-ecb") == "aes-128-ecb" => decrypt(key, &bytes)?,
        Some(_) => return Err("decrypt 的 alg 只有 aes-128-ecb。".into()),
        None => bytes,
    };
    Ok(Attachment { filename: if name.is_empty() { "文件".into() } else { name }, bytes })
}

/// What a turn came to, from line `before` of its conversation on: for `req.turn`.
fn turn_of(app: &Shared, key: &str, before: usize) -> Value {
    let c = app.assistant.get(key);
    let said: Vec<&str> = c.log.iter().skip(before).filter_map(|e| if let Entry::Assistant { text } = e { Some(text.as_str()) } else { None }).collect();
    let pending = c.pending.as_ref().map(|p| json!({ "id": p.id, "summary": p.summary, "function": p.function, "body": p.body }));
    json!({ "said": said, "pending": pending, "error": c.error, "busy": c.running })
}

/// Carries out one thing a run asked of a member's assistant, and runs its `then` when the turn has ended.
async fn carry_out(app: Shared, sys_name: String, job: Value) {
    let Some(sys) = app.system(&sys_name) else { return };
    let (kind, member, surface, o) = (job["kind"].as_str().unwrap_or_default().to_string(), job["member"].as_i64().unwrap_or_default(), job["surface"].as_str().unwrap_or_default().to_string(), job["options"].clone());
    let conversation = o["conversation"].as_str().unwrap_or_default();
    let key = format!("fn:~{}/{surface}:{member}:{conversation}", sys.name);
    let who = Who { sys: sys.clone(), surface: surface.clone(), member, key: key.clone(), ip: String::new() };
    let before = app.assistant.get(&key).log.len();
    let (s, m) = (sys.clone(), member);
    let active = blocking(move || crate::members::by_id(&s.read(), m).is_some()).await.unwrap_or(false);
    let started: Result<bool, String> = if !active {
        Err("这个账号已经用不了了。".into())
    } else {
        match kind.as_str() {
            "say" => {
                let mut text = o["text"].as_str().unwrap_or_default().to_string();
                let (mut files, mut lost) = (vec![], vec![]);
                for f in o["files"].as_array().cloned().unwrap_or_default() {
                    let name = f["name"].as_str().unwrap_or("文件").to_string();
                    match fetch(sys.clone(), f).await {
                        Ok(a) => files.push(a),
                        Err(e) => lost.push(format!("{name}：{e}")),
                    }
                }
                if !lost.is_empty() {
                    text = format!("{text}\n\n（一起发来但没有取到的：{}）", lost.join("；"));
                }
                let (a, w) = (app.clone(), who.clone());
                blocking(move || assistant::say(&a, &w, text.trim(), files)).await.unwrap_or_else(|| Err("出错了。".into())).map(|()| true)
            }
            "decide" => match app.assistant.get(&key).pending {
                None => Err("没有等着同意的事：它已经做了、放弃了，或者过了一个小时。".into()),
                Some(p) if o["yes"] == json!(true) => assistant::approve(&app, &who, &p.id).map(|()| true),
                Some(p) => assistant::decline(&app, &who, &p.id).map(|()| false),
            },
            "stop" => {
                assistant::stop(&app, &key);
                Ok(false)
            }
            _ => {
                app.assistant.reset(&key);
                Ok(false)
            }
        }
    };
    // A turn began: its `then` waits for it to end.
    if started == Ok(true) {
        loop {
            let (id, rev, running) = app.assistant.version(&key);
            if !running {
                break;
            }
            app.assistant.wait_change(&key, (id, rev), Duration::from_secs(30)).await;
        }
    }
    let Some(then) = o["then"].as_str().filter(|t| !t.is_empty()).map(String::from) else { return };
    let mut turn = turn_of(&app, &key, before);
    if let Err(e) = started {
        turn["error"] = json!(e);
    }
    turn["member"] = json!(member);
    turn["conversation"] = json!(conversation);
    turn["kind"] = json!(kind);
    turn["data"] = o["data"].clone();
    let call = Call { method: "ASSISTANT".into(), path: then.clone(), turn: Some(turn), ..Default::default() };
    blocking(move || drop(crate::timers::run_env(&sys, &call, &format!("AI 助理说完以后要交给的函数 {then} 没有发布。")))).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_opens_with_its_key_however_the_key_is_written() {
        use aes::cipher::{generic_array::GenericArray, BlockEncrypt, KeyInit};
        use base64::Engine;
        let key = *b"0123456789abcdef";
        let mut sealed = b"a picture".to_vec();
        sealed.extend(std::iter::repeat_n(7u8, 7));
        let cipher = aes::Aes128::new(GenericArray::from_slice(&key));
        sealed.as_chunks_mut::<16>().0.iter_mut().for_each(|b| cipher.encrypt_block(GenericArray::from_mut_slice(b)));
        let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
        for k in [hex::encode(key), b64(&key), b64(hex::encode(key).as_bytes())] {
            assert_eq!(decrypt(&k, &sealed).unwrap(), b"a picture", "{k}");
        }
        assert!(decrypt(&hex::encode(b"fedcba9876543210"), &sealed).is_err());
        assert!(decrypt("short", &sealed).is_err());
    }
}
