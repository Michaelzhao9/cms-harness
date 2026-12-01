//! Routines: an instruction the assistant carries out by itself at set times ("every morning at 8, sum up yesterday's orders as a notice").
//! A drafted list, like the function timers (`timers`): it starts running once published. Only an admin sets one,
//! and it runs as that admin. What a run changes are drafts; it publishes through the assistant's `publish`, so a
//! person says yes, unless the routine was set to publish directly on the admin's own words (`approval`).

use crate::auth::Actor;
use crate::changes::{self, Target};
use crate::db::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const KEY: &str = "routines";
const MAX_ROUTINES: usize = 20;
const MAX_INSTRUCTION: usize = 2000;

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Routine {
    pub name: String,
    pub instruction: String,
    pub every_minutes: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    #[serde(default)]
    pub tz_offset_minutes: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weekday: Option<u8>,
    /// "ask": its publishes are requests; "direct": published at once, on `approval`.
    pub publish: String,
    /// The admin's own words it publishes directly on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<String>,
    /// The admin it runs as (their email).
    pub by: String,
}

impl Routine {
    pub fn slot(&self, now: i64) -> i64 {
        crate::timers::slot(self.every_minutes, crate::timers::anchor(self.at.as_deref(), self.tz_offset_minutes, self.weekday), now)
    }

    /// Its times as one word: a routine whose times change counts afresh.
    pub fn plan(&self) -> String {
        format!("{}@{}", self.every_minutes, crate::timers::anchor(self.at.as_deref(), self.tz_offset_minutes, self.weekday))
    }

    fn check(&self) -> Result<(), String> {
        if !crate::schema::valid_name(&self.name) {
            return Err(format!("例行任务的名字（name）“{}”不合法：只能用小写字母开头，后接小写字母、数字或下划线，最长 40 个字符。", self.name));
        }
        let len = self.instruction.trim().chars().count();
        if len == 0 || len > MAX_INSTRUCTION {
            return Err(format!("instruction 是到点交给助手的那句话：不能是空的，最长 {MAX_INSTRUCTION} 个字。"));
        }
        if self.every_minutes < 60 {
            return Err("every_minutes 至少是 60：例行任务最多一小时一次（每次都要调用模型）。".into());
        }
        // The same bounds as a timer's: counted in seconds, a number past them wraps round to times nobody set.
        if self.every_minutes > 366 * 24 * 60 {
            return Err("every_minutes 最多是一年（527040）：例行任务最少一年跑一次。".into());
        }
        if !(-12 * 60..=14 * 60).contains(&self.tz_offset_minutes) {
            return Err("tz_offset_minutes 是所在时区比 UTC 快多少分钟：北京时间 480，范围 -720 到 840。".into());
        }
        if self.at.as_deref().is_some_and(|a| crate::timers::minutes(a).is_none()) {
            return Err("at 要写成 HH:MM，比如 08:00。".into());
        }
        match self.weekday {
            Some(w) if !(1..=7).contains(&w) => return Err("weekday 是 1（星期一）到 7（星期日）。".into()),
            Some(_) if self.every_minutes != 10080 => return Err("weekday 只用在每周一次的任务上：every_minutes 写 10080。".into()),
            _ => {}
        }
        match (self.publish.as_str(), self.approval.as_deref().map(str::trim)) {
            ("ask", _) => Ok(()),
            ("direct", Some(a)) if !a.is_empty() => Ok(()),
            ("direct", _) => Err("publish 是 direct 时要带上 approval：管理员在对话里说“做完直接发布”的那句原话。".into()),
            _ => Err("publish 只能是 ask（做完申请，等人同意）或 direct（直接发布）。".into()),
        }
    }
}

pub fn load(conn: &Connection, preview: bool) -> Vec<Routine> {
    serde_json::from_value(changes::setting(conn, KEY, preview)).unwrap_or_default()
}

fn save(conn: &Connection, actor: &Actor, all: &[Routine], note: &str) -> Result<(), String> {
    let target = Target::Setting(KEY.into());
    if !all.is_empty() {
        changes::save_draft(conn, actor, &target, &json!(all), note)
    } else if changes::target_status(conn, &target)? != "deleted" {
        changes::mark_deleted(conn, actor, &target, note)
    } else {
        Ok(())
    }
}

/// Sets a routine (a draft), replacing one of the same name. `actor` must be an admin: it runs as them.
pub fn set(conn: &Connection, actor: &Actor, mut r: Routine, note: &str) -> Result<Value, String> {
    if !actor.admin {
        return Err("例行任务只能由管理员在后台对话里设：它到点要以那位管理员的身份去做。".into());
    }
    r.by = actor.name.clone();
    r.check()?;
    let mut all = load(conn, true);
    all.retain(|x| x.name != r.name);
    if all.len() >= MAX_ROUTINES {
        return Err(format!("例行任务最多 {MAX_ROUTINES} 个：先删掉用不着的。"));
    }
    all.push(r.clone());
    save(conn, actor, &all, note)?;
    Ok(json!({ "name": r.name, "status": "draft", "publish_target": format!("setting:{KEY}") }))
}

pub fn delete(conn: &Connection, actor: &Actor, name: &str, note: &str) -> Result<Value, String> {
    let mut all = load(conn, true);
    let before = all.len();
    all.retain(|x| x.name != name);
    if all.len() == before {
        return Err(format!("没有叫“{name}”的例行任务：用 list_routines 看有哪些。"));
    }
    save(conn, actor, &all, note)?;
    Ok(json!({ "name": name, "status": "deleting" }))
}

/// Every routine with its status (draft, changed, published, deleting).
pub fn list(conn: &Connection) -> Result<Value, String> {
    let (live, now) = (load(conn, false), load(conn, true));
    let mut out = vec![];
    for r in &now {
        let mut v = json!(r);
        v["status"] = json!(match live.iter().find(|l| l.name == r.name) {
            None => "draft",
            Some(l) if l != r => "changed",
            Some(_) => "published",
        });
        out.push(v);
    }
    for r in live.iter().filter(|l| !now.iter().any(|n| n.name == l.name)) {
        let mut v = json!(r);
        v["status"] = json!("deleting");
        out.push(v);
    }
    Ok(Value::Array(out))
}

/// At publish: a routine whose admin is gone (as the `ledger` has them) would never run.
pub fn check_live(conn: &Connection, ledger: &Connection, problems: &mut Vec<String>) {
    for r in load(conn, false) {
        if crate::schedule::actor_now(ledger, &r.by).is_none() {
            problems.push(format!("例行任务“{}”是 {} 设的，这位管理员已经不在了：请重新设它，或者删掉。", r.name, r.by));
        }
    }
}

/// What is remembered of each live routine (its times, when it was last due and handled, whether a run is going,
/// whether the last one failed), and a record of each run.
pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS routine_state(name TEXT PRIMARY KEY, plan TEXT NOT NULL, due INTEGER NOT NULL,
  running INTEGER NOT NULL DEFAULT 0, failed INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS routine_runs(id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL,
  started_at TEXT NOT NULL DEFAULT (datetime('now')), finished_at TEXT, steps INTEGER NOT NULL DEFAULT 0,
  status TEXT NOT NULL DEFAULT 'running', error TEXT, request_id INTEGER, release_id INTEGER, transcript TEXT);
CREATE INDEX IF NOT EXISTS routine_runs_name ON routine_runs(name, id);
";

pub const MAX_STEPS: usize = 30;
pub const MAX_TIME: std::time::Duration = std::time::Duration::from_secs(10 * 60);
const KEEP_RUNS: i64 = 20;
const ROUND: std::time::Duration = std::time::Duration::from_secs(30);

/// The live routines due at `now` (Unix seconds) and not already running. Each is marked running, and the time
/// written down, before it is handed out: a time is never run twice, and a run that is going is never doubled.
/// A routine first seen, or whose times changed, counts from now.
pub fn take_due(conn: &Connection, now: i64) -> Vec<Routine> {
    use crate::db::{params, OptionalExtension};
    let all = load(conn, false);
    let names = format!("{}''", "?, ".repeat(all.len()));
    let _ = conn.execute(&format!("DELETE FROM routine_state WHERE name NOT IN ({names})"), crate::db::params_from_iter(all.iter().map(|r| r.name.as_str())));
    let mut due = vec![];
    for r in all {
        let (slot, plan) = (r.slot(now), r.plan());
        let seen: Option<(String, i64, bool)> =
            conn.query_row("SELECT plan, due, running FROM routine_state WHERE name = ?1", [&r.name], |x| Ok((x.get(0)?, x.get(1)?, x.get(2)?))).optional().ok().flatten();
        match seen {
            Some((p, d, running)) if p == plan && slot > d && !running => {
                if let Ok(1) = conn.execute("UPDATE routine_state SET due = ?2, running = 1 WHERE name = ?1 AND due = ?3 AND running = 0", params![r.name, slot, d]) {
                    due.push(r);
                }
            }
            Some((p, ..)) if p == plan => {}
            _ => {
                let _ = conn.execute(
                    "INSERT INTO routine_state(name, plan, due) VALUES (?1, ?2, ?3) ON CONFLICT(name) DO UPDATE SET plan = excluded.plan, due = excluded.due, running = 0",
                    params![r.name, plan, slot],
                );
            }
        }
    }
    due
}

/// One run of `r`, within `time`, recorded in `routine_runs`. Destinations that take `routine` are told once
/// when it starts to fail.
pub async fn run_one(app: crate::Shared, sys: std::sync::Arc<crate::System>, r: Routine, time: std::time::Duration) {
    use crate::db::params;
    let (a, s, name, by) = (app.clone(), sys.clone(), r.name.clone(), r.by.clone());
    let (run_id, actor, failed_before) = tokio::task::spawn_blocking(move || {
        let conn = s.conn();
        let id: i64 = conn.query_row("INSERT INTO routine_runs(name) VALUES (?1) RETURNING id", [&name], |x| x.get(0)).unwrap_or(0);
        let failed: bool = conn.query_row("SELECT failed FROM routine_state WHERE name = ?1", [&name], |x| x.get(0)).unwrap_or(false);
        drop(conn);
        (id, crate::schedule::actor_now(&a.ledger().read(), &by), failed)
    })
    .await
    .unwrap_or((0, None, false));
    let (status, steps, error, request, release, transcript) = match actor {
        None => ("no_admin", 0, Some(format!("设这个例行任务的管理员 {} 已经不在了。", r.by)), None, None, Value::Null),
        Some(actor) => {
            let approval = (r.publish == "direct").then(|| r.approval.clone().map(crate::chat::Approval::Words)).flatten();
            match crate::chat::unattended(app.clone(), &sys, actor, &r.name, &r.instruction, approval, MAX_STEPS, time).await {
                Err(e) => ("no_model", 0, Some(e), None, None, Value::Null),
                Ok(ran) => {
                    let request = ran.cards.iter().rev().find_map(|c| if let crate::chat::Card::Request { id, .. } = c { Some(*id) } else { None });
                    let release = ran.cards.iter().rev().find_map(|c| if let crate::chat::Card::Published { release, .. } = c { Some(*release) } else { None });
                    let status = if ran.timed_out || ran.error.as_deref().is_some_and(|e| e.contains("最多")) { "unfinished" } else if ran.error.is_some() { "failed" } else { "ok" };
                    (status, ran.steps, ran.error, request, release, ran.transcript)
                }
            }
        }
    };
    let failed = matches!(status, "failed" | "no_admin" | "no_model");
    let (s, name) = (sys.clone(), r.name.clone());
    let _ = tokio::task::spawn_blocking(move || {
        let conn = s.conn();
        let _ = conn.execute(
            "UPDATE routine_runs SET finished_at = datetime('now'), status = ?2, steps = ?3, error = ?4, request_id = ?5, release_id = ?6, transcript = ?7 WHERE id = ?1",
            params![run_id, status, steps as i64, error, request, release, transcript.to_string()],
        );
        let _ = conn.execute("UPDATE routine_state SET running = 0, failed = ?2 WHERE name = ?1", params![name, failed]);
        let _ = conn.execute(&format!("DELETE FROM routine_runs WHERE name = ?1 AND id NOT IN (SELECT id FROM routine_runs WHERE name = ?1 ORDER BY id DESC LIMIT {KEEP_RUNS})"), [&name]);
        if failed && !failed_before {
            crate::hooks::fire(&conn, "routine", &format!("例行任务“{name}”没做成：{}", error.clone().unwrap_or_default()), json!({ "routine": name, "status": status, "error": error }));
        }
    })
    .await;
}

/// The loop behind the routines, over every system. A run left marked as going by a server that stopped is let go
/// first.
pub async fn run(app: crate::Shared) {
    let a = app.clone();
    let _ = tokio::task::spawn_blocking(move || a.systems().iter().for_each(|s| drop(s.conn().execute("UPDATE routine_state SET running = 0", [])))).await;
    let mut tick = tokio::time::interval(ROUND);
    loop {
        tick.tick().await;
        let a = app.clone();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        let due = tokio::task::spawn_blocking(move || a.systems().into_iter().map(|s| (take_due(&s.conn(), now), s.clone())).collect::<Vec<_>>()).await.unwrap_or_default();
        for (due, sys) in due {
            for r in due {
                tokio::spawn(run_one(app.clone(), sys.clone(), r, MAX_TIME));
            }
        }
    }
}

/// The latest runs, newest first: of one routine, or of all.
pub fn runs(conn: &Connection, name: Option<&str>, limit: i64) -> Result<Vec<Value>, String> {
    let fail = |e: crate::db::Error| format!("读取例行任务的记录失败：{e}");
    let sql = "SELECT id, name, started_at, finished_at, steps, status, error, request_id, release_id, transcript FROM routine_runs WHERE ?1 IS NULL OR name = ?1 ORDER BY id DESC LIMIT ?2";
    let mut stmt = conn.prepare(sql).map_err(fail)?;
    let rows = stmt
        .query_map(crate::db::params![name, limit], |r| {
            let transcript: Option<String> = r.get(9)?;
            Ok(json!({ "id": r.get::<_, i64>(0)?, "name": r.get::<_, String>(1)?, "started_at": r.get::<_, String>(2)?,
                "finished_at": r.get::<_, Option<String>>(3)?, "steps": r.get::<_, i64>(4)?, "status": r.get::<_, String>(5)?,
                "error": r.get::<_, Option<String>>(6)?, "request_id": r.get::<_, Option<i64>>(7)?, "release_id": r.get::<_, Option<i64>>(8)?,
                "transcript": transcript.and_then(|t| serde_json::from_str::<Value>(&t).ok()).unwrap_or(Value::Null) }))
        })
        .map_err(fail)?;
    rows.collect::<crate::db::Result<_>>().map_err(fail)
}
