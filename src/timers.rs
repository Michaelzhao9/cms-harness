//! Timers: a function the environment calls by itself, every so many minutes or at a time of day. Nothing else
//! calls a function unless a visitor does, so this is how unpaid stock is released, a month is closed, or a long
//! clean-up is finished.
//!
//! The list lives in the drafted option `timers`, so setting and deleting one are drafts like everything else
//! and only what is published runs. A run is an ordinary function run (same limits, one transaction, the
//! function log) with `req.method` `"TIMER"`, `req.timer` `{name, due}`, no member, and no door in the way: it
//! is the environment calling, not a visitor.

use crate::auth::Actor;
use crate::changes::{self, Target};
use crate::func::{self, Call, Outcome};
use crate::site::Mode;
use crate::{App, Shared};
use crate::db::{params, params_from_iter, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// What is remembered of each live timer: the times it runs by (`plan`), the last time it was due and was
/// handled (`due`, Unix seconds), whether its job asked to go on (`more`), and how its last run went.
pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS timer_runs(name TEXT PRIMARY KEY, plan TEXT NOT NULL, due INTEGER NOT NULL,
  more INTEGER NOT NULL DEFAULT 0, ran_at TEXT, failed INTEGER NOT NULL DEFAULT 0, ms INTEGER, slices INTEGER);
";

/// A database from before the last run's length was kept (`ms`, `slices`): the columns are added.
pub fn upgrade(conn: &Connection) -> crate::db::Result<()> {
    for column in ["ms", "slices"] {
        if !conn.has_column("timer_runs", column)? {
            conn.execute(&format!("ALTER TABLE timer_runs ADD COLUMN {column} INTEGER"), [])?;
        }
    }
    Ok(())
}

/// The drafted option holding the list.
pub const KEY: &str = "timers";
/// How often the loop looks for timers that are due.
pub(crate) const ROUND: std::time::Duration = std::time::Duration::from_secs(30);
/// A job that answers `again: true` is run again at once, this many times a round at most.
pub(crate) const MAX_AGAIN: usize = 20;
/// Each run holds the database for up to half a second.
pub(crate) const MAX_TIMERS: usize = 20;
const DAY: i64 = 24 * 60;

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct Timer {
    pub name: String,
    /// What it calls: a function's address, or a file that has none (`/_fn/_jobs/sweep`).
    pub path: String,
    pub every_minutes: i64,
    /// The time of day (`HH:MM`) a daily job runs at, in the zone `tz_offset_minutes` east of UTC.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    #[serde(default)]
    pub tz_offset_minutes: i64,
}

/// `HH:MM` as minutes into the day.
pub(crate) fn minutes(at: &str) -> Option<i64> {
    let (h, m) = at.split_once(':')?;
    let ok = at.len() == 5 && at.bytes().all(|b| b.is_ascii_digit() || b == b':');
    let (h, m): (i64, i64) = (h.parse().ok()?, m.parse().ok()?);
    (ok && h < 24 && m < 60).then_some(h * 60 + m)
}

/// When times are counted from: seconds after a midnight in UTC, for a time of day `at` in the zone
/// `tz_offset_minutes` east of UTC, on a `weekday` (1 Monday … 7 Sunday) for times a week apart.
pub fn anchor(at: Option<&str>, tz_offset_minutes: i64, weekday: Option<u8>) -> i64 {
    let day = at.and_then(minutes).map_or(0, |m| (m - tz_offset_minutes) * 60);
    // 1970-01-01, the day Unix time counts from, was a Thursday (4).
    let days = weekday.map_or(0, |w| (i64::from(w) - 4).rem_euclid(7));
    day + days * 86_400
}

/// The latest moment at or before `now` (Unix seconds) a time `every_minutes` apart from `anchor` falls on.
pub fn slot(every_minutes: i64, anchor: i64, now: i64) -> i64 {
    let every = every_minutes.max(1) * 60;
    (now - anchor).div_euclid(every) * every + anchor
}

impl Timer {
    /// Its times are counted from this many seconds after a midnight in UTC.
    fn anchor(&self) -> i64 {
        anchor(self.at.as_deref(), self.tz_offset_minutes, None)
    }

    /// The latest moment at or before `now` (Unix seconds) it is due.
    fn slot(&self, now: i64) -> i64 {
        slot(self.every_minutes, self.anchor(), now)
    }

    /// The times it runs by, as one word: a timer whose times change starts counting again.
    fn plan(&self) -> String {
        format!("{}@{}", self.every_minutes, self.anchor())
    }
}

/// The timers of the live environment, or of the drafts (`preview`).
pub fn load(conn: &Connection, preview: bool) -> Vec<Timer> {
    serde_json::from_value(changes::setting(conn, KEY, preview)).unwrap_or_default()
}

fn save(conn: &Connection, actor: &Actor, timers: &[Timer], note: &str) -> Result<(), String> {
    let target = Target::Setting(KEY.into());
    if !timers.is_empty() {
        changes::save_draft(conn, actor, &target, &json!(timers), note)
    } else if changes::target_status(conn, &target)? != "deleted" {
        changes::mark_deleted(conn, actor, &target, note)
    } else {
        Ok(())
    }
}

/// Every timer with how far along it is and how its last run went.
pub fn list(conn: &Connection) -> Result<Value, String> {
    let (live, now) = (load(conn, false), load(conn, true));
    let row = |t: &Timer, status: &str| {
        // How long its last round took, how many times its job was called in it, and whether it still had work
        // when the round ran out (`unfinished`: a job that is so round after round is falling behind).
        let last: Option<Value> = conn
            .query_row("SELECT ran_at, failed, ms, slices, more FROM timer_runs WHERE name = ?1 AND ran_at IS NOT NULL", [&t.name], |r| {
                Ok(json!({ "at": r.get::<_, String>(0)?, "failed": r.get::<_, bool>(1)?, "ms": r.get::<_, Option<i64>>(2)?,
                    "slices": r.get::<_, Option<i64>>(3)?, "unfinished": r.get::<_, bool>(4)? }))
            })
            .optional()
            .map_err(|e| format!("读取定时任务失败：{e}"))?;
        let mut out = json!(t);
        out["status"] = json!(status);
        out["last_run"] = last.unwrap_or(Value::Null);
        Ok::<_, String>(out)
    };
    let mut out = vec![];
    for t in &now {
        out.push(row(t, match live.iter().find(|l| l.name == t.name) {
            None => "draft",
            Some(l) if l != t => "changed",
            Some(_) => "published",
        })?);
    }
    for t in live.iter().filter(|l| !now.iter().any(|t| t.name == l.name)) {
        out.push(row(t, "deleting")?);
    }
    Ok(Value::Array(out))
}

/// Makes a timer or changes one: a draft.
pub fn set(conn: &Connection, actor: &Actor, mut timer: Timer, note: &str) -> Result<Value, String> {
    if !crate::schema::valid_name(&timer.name) {
        return Err(format!("定时任务的名字（name）“{}”不合法：只能用小写字母开头，后接小写字母、数字或下划线，最长 40 个字符。", timer.name));
    }
    if !(1..=366 * DAY).contains(&timer.every_minutes) {
        return Err("every_minutes 是每隔多少分钟跑一次：最少 1，最多一年。".into());
    }
    match &timer.at {
        Some(at) if minutes(at).is_none() => return Err(format!("at“{at}”看不懂：写成 HH:MM，比如 03:00。")),
        Some(_) if timer.every_minutes % DAY != 0 => return Err("at 是给每天定点跑的任务用的：给了 at，every_minutes 要是 1440（每天），或者它的整数倍（每几天）。".into()),
        Some(_) if !(-12 * 60..=14 * 60).contains(&timer.tz_offset_minutes) => return Err("tz_offset_minutes 是 at 所在时区比 UTC 快多少分钟：北京时间 480，范围 -720 到 840。".into()),
        Some(_) => {}
        None => timer.tz_offset_minutes = 0,
    }
    if !timer.path.starts_with('/') || func::find(conn, Mode::Preview, &timer.path, true).is_none() {
        return Err(format!("path“{}”在草稿里对不上一个函数：它是函数的网址，以 / 开头（_fn/sweep.js 是 /_fn/sweep；不想让外面调到，就把文件放在名字以 _ 开头的文件夹里，比如 _fn/_jobs/sweep.js，写 /_fn/_jobs/sweep）。先用 write_site_file 写出它。", timer.path));
    }
    let mut timers = load(conn, true);
    let name = timer.name.clone();
    match timers.iter().position(|t| t.name == name) {
        Some(i) => timers[i] = timer,
        None if timers.len() >= MAX_TIMERS => return Err(format!("定时任务最多 {MAX_TIMERS} 个：把能合在一起的合成一个函数。")),
        None => timers.push(timer),
    }
    save(conn, actor, &timers, note)?;
    let mut out = list(conn)?.as_array().into_iter().flatten().find(|t| t["name"] == name.as_str()).cloned().unwrap_or(Value::Null);
    // Where it goes to be published: all timers are one setting.
    out["publish_target"] = serde_json::json!(format!("setting:{KEY}"));
    Ok(out)
}

/// Removes a timer: a draft, and it keeps running until that is published.
pub fn delete(conn: &Connection, actor: &Actor, name: &str, note: &str) -> Result<Value, String> {
    let mut timers = load(conn, true);
    let Some(at) = timers.iter().position(|t| t.name == name) else {
        let known: Vec<&str> = timers.iter().map(|t| t.name.as_str()).collect();
        return Err(format!("没有叫“{name}”的定时任务。现有的：{}。", if known.is_empty() { "一个也没有".to_string() } else { known.join("、") }));
    };
    timers.remove(at);
    save(conn, actor, &timers, note)?;
    Ok(json!({ "name": name, "status": "deleting" }))
}

/// After a release: every live timer calls a function that is live.
pub fn check_live(conn: &Connection, problems: &mut Vec<String>) {
    for t in load(conn, false) {
        if func::find(conn, Mode::Live, &t.path, true).is_none() {
            problems.push(format!("setting:{KEY} 上线后会出错：定时任务“{}”要调用的 {} 没有发布，把它的函数文件一起发布，或者先删掉这个定时任务", t.name, t.path));
        }
    }
}

/// `req.timer` of a run due at `due` (Unix seconds).
pub fn stamp(conn: &Connection, name: &str, due: Option<i64>) -> Value {
    let at: String = conn.query_row("SELECT strftime('%Y-%m-%dT%H:%M:%SZ', coalesce(?1, unixepoch()), 'unixepoch')", [due], |r| r.get(0)).unwrap_or_default();
    json!({ "name": name, "due": at })
}

/// One timer's turn: its function, again while it asks for more. Returns (why it failed, if it did; whether it
/// still wants more). The database is held for one slice at a time, as for one visitor's call, so others get in between.
/// One round of a timer's job: (why it failed, whether it asked to go on when the round ran out, how many times
/// it was called).
/// Runs a published function as the environment, not a visitor (a timer, a wait's answer, an assistant's turn):
/// no door in the way, at the writer, or on a reader while it waits for a service; written in the function log.
/// `missing` is what the log says when no function is published at `call.path`.
pub fn run_env(site: &crate::System, call: &Call, missing: &str) -> Outcome {
    run_env_then(site, call, missing, None)
}

/// `run_env`, with `then` written in the run's own commit when it ends well at the writer (`func::Then`).
fn run_env_then(site: &crate::System, call: &Call, missing: &str, then: func::Then) -> Outcome {
    let (found, mut out) = {
        let conn = site.conn();
        let found = func::find(&conn, Mode::Live, &call.path, true);
        let out = match &found {
            Some((name, source)) => func::run_then(&conn, site, name, source, call, None, then),
            None => Outcome { status: 404, error: Some(missing.to_string()), ..Default::default() },
        };
        (found, out)
    };
    // It calls a service (Outside services) first: on a reader while it waits, at the writer once it writes.
    if let (func::Again::OnReader, Some((name, source))) = (out.again, &found) {
        let reader = site.read();
        let upgrade = |until| if reader.is_writer() { Some(None) } else { site.conn_until(until).map(Some) };
        out = func::run_then(&reader, site, name, source, call, Some(&site.on_reader(&upgrade, true)), then);
    }
    // The writer is taken again only for a line not written yet.
    if out.unrecorded() {
        func::record(&site.conn(), call, &out);
    }
    out
}

/// `now`: the time it is run for, as written down in `ran_at`. Whether what the round came to is written already:
/// a slice that ends well writes it in its own commit (the next one writes over it). One that asks for more is
/// written down as unfinished: a round stopped between two slices (the server stopped) is not taken for done, and
/// goes on at the next look, as one the round ran out on.
fn run_one(site: &crate::System, t: &Timer, due: i64, now: i64) -> (Option<String>, bool, i64, bool) {
    let (started, written) = (std::time::Instant::now(), std::cell::Cell::new(false));
    for slice in 1..=MAX_AGAIN {
        let call = Call { method: "TIMER".into(), path: t.path.clone(), timer: Some(stamp(&site.read(), &t.name, Some(due))), ..Default::default() };
        let came_to = |conn: &crate::db::Connection, out: &Outcome| {
            let more = out.body["again"] == json!(true);
            ran(conn, &t.name, now, None, more, started.elapsed().as_millis() as i64, slice as i64)?;
            written.set(true);
            Ok(())
        };
        written.set(false);
        let out = run_env_then(site, &call, &format!("定时任务“{}”要调用的函数 {} 没有发布。", t.name, t.path), Some(&came_to));
        if out.error.is_some() || out.status >= 400 {
            return (Some(out.error.unwrap_or_else(|| format!("函数回答了 {}：{}", out.status, out.body))), false, slice as i64, false);
        }
        if out.body["again"] != json!(true) {
            return (None, false, slice as i64, written.get());
        }
    }
    (None, true, MAX_AGAIN as i64, written.get())
}

/// What a timer's round came to: when it ran (`now`), whether it failed, whether it asked to go on, how long it took
/// and in how many slices.
fn ran(conn: &crate::db::Connection, name: &str, now: i64, failed: Option<&str>, more: bool, ms: i64, slices: i64) -> crate::db::Result<usize> {
    conn.execute(
        "UPDATE timer_runs SET ran_at = datetime(?2, 'unixepoch'), failed = ?3, more = ?4, ms = ?5, slices = ?6 WHERE name = ?1",
        params![name, now, failed.is_some(), more, ms, slices],
    )
}

/// Runs every live timer of every system that is due at `now` (Unix seconds), one after another, and returns how
/// many ran.
pub fn run_due(app: &App, now: i64) -> usize {
    app.systems().iter().map(|sys| run_due_in(sys, now)).sum()
}

/// Runs every live timer of system `sys` that is due at `now`. A timer that was due several times while the server
/// was down runs once: what was missed is not replayed.
fn run_due_in(sys: &crate::System, now: i64) -> usize {
    let timers = load(&sys.conn(), false);
    // A timer that is gone is forgotten: one made later under its name starts afresh. (The names one by one, and
    // after them a name no timer has: the engines read a JSON list each in their own way, and only SQLite takes
    // an empty one.)
    let names = format!("{}''", "?, ".repeat(timers.len()));
    let _ = sys.conn().execute(&format!("DELETE FROM timer_runs WHERE name NOT IN ({names})"), params_from_iter(timers.iter().map(|t| t.name.as_str())));
    let mut done = 0;
    for t in &timers {
        let (slot, plan) = (t.slot(now), t.plan());
        let (due, failed_before) = {
            let conn = sys.conn();
            let seen: Option<(String, i64, bool, bool)> = conn.query_row("SELECT plan, due, more, failed FROM timer_runs WHERE name = ?1", [&t.name], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).optional().ok().flatten();
            match seen {
                Some((p, due, more, failed)) if p == plan && (slot > due || more) => {
                    // Written down before it runs: whatever happens to the run, this time is not run twice. Only
                    // over what was just read: whoever finds it already changed leaves the turn to the other.
                    if let Ok(0) = conn.execute("UPDATE timer_runs SET due = ?2, more = 0 WHERE name = ?1 AND due = ?3 AND more = ?4", params![t.name, slot, due, more]) {
                        continue;
                    }
                    (slot, failed)
                }
                Some((p, ..)) if p == plan => continue,
                // New, or its times were changed: it counts from here, and first runs at its next time.
                _ => {
                    let _ = conn.execute(
                        "INSERT INTO timer_runs(name, plan, due) VALUES (?1, ?2, ?3) ON CONFLICT(name) DO UPDATE SET plan = excluded.plan, due = excluded.due, more = 0",
                        params![t.name, plan, slot],
                    );
                    continue;
                }
            }
        };
        let started = std::time::Instant::now();
        let (failed, more, slices, written) = run_one(sys, t, due, now);
        done += 1;
        if written {
            continue;
        }
        let ms = started.elapsed().as_millis() as i64;
        let conn = sys.conn();
        // One commit: what it came to, and a failure told.
        let Ok(whole) = conn.savepoint("hc_timer_ran") else { continue };
        // Said once, when it starts to fail, and not again every time it is due. Here and not in the run: what a
        // run that failed wrote is undone, its own `notify()` included.
        if let Some(why) = failed.as_ref().filter(|_| !failed_before) {
            crate::hooks::fire(&conn, "timer", &format!("定时任务“{}”出错了：{why}", t.name), json!({ "timer": t.name, "path": t.path, "error": why }));
        }
        if ran(&conn, &t.name, now, failed.as_deref(), more, ms, slices).is_ok() {
            let _ = whole.release();
        }
    }
    done
}

/// The loop behind the timers.
pub async fn run(app: Shared) {
    let mut tick = tokio::time::interval(ROUND);
    loop {
        tick.tick().await;
        let a = app.clone();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        if let Err(e) = tokio::task::spawn_blocking(move || run_due(&a, now)).await {
            eprintln!("定时任务出错：{e}");
        }
    }
}
