//! Routines: an instruction the assistant carries out by itself at set times ("每天早上 8 点把昨天的订单汇总成一篇公告").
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
    Ok(json!({ "name": r.name, "status": "draft" }))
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

/// At publish: a routine whose admin is gone would never run.
pub fn check_live(conn: &Connection, problems: &mut Vec<String>) {
    for r in load(conn, false) {
        if crate::schedule::actor_now(conn, &r.by).is_none() {
            problems.push(format!("例行任务“{}”是 {} 设的，这位管理员已经不在了：请重新设它，或者删掉。", r.name, r.by));
        }
    }
}
