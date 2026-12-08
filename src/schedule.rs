//! Publishing at a set time. A schedule remembers who set it, which changes (or all), and the note; when its
//! time comes the server runs the ordinary publish as that person, so the same checks, history and release
//! record apply. Times are UTC, `YYYY-MM-DD HH:MM:SS`.

use crate::auth::{Actor, Scope};
use crate::changes::Target;
use crate::db::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS schedules(id INTEGER PRIMARY KEY AUTOINCREMENT, at TEXT NOT NULL, targets TEXT, note TEXT NOT NULL,
  actor TEXT NOT NULL, status TEXT NOT NULL DEFAULT 'waiting' CHECK(status IN ('waiting','done','failed','cancelled')),
  result TEXT, release_id INTEGER, created_at TEXT NOT NULL DEFAULT (datetime('now')));
CREATE INDEX IF NOT EXISTS schedules_due ON schedules(status, at);";

fn db(e: crate::db::Error) -> String {
    format!("读写定时发布失败：{e}")
}

/// `at` as UTC `YYYY-MM-DD HH:MM:SS`, given in a zone `offset_minutes` east of UTC (480 for China). It must be
/// in the future and within a year.
pub fn normalize(conn: &Connection, at: &str, offset_minutes: i64) -> Result<String, String> {
    let at = at.trim().replace('T', " ");
    // A time that says its own zone (`…Z`, `…+08:00`) would be moved by that and then by `offset_minutes` again,
    // and go live hours early: it is given one way.
    let zoned = at.ends_with(['Z', 'z']) || at.split_once(' ').is_some_and(|(_, time)| time.contains(['+', '-']));
    if zoned {
        return Err(format!("时间“{at}”里带了时区：at 只写当地的日期和时间，比如 2026-12-01 09:00，时区写在 tz_offset_minutes 里（北京时间 480）。"));
    }
    if !(-12 * 60..=14 * 60).contains(&offset_minutes) {
        return Err(format!("tz_offset_minutes 是这个时间所在时区比 UTC 快多少分钟：北京时间 480，范围 -720 到 840，收到 {offset_minutes}。"));
    }
    let (utc, future, near): (Option<String>, bool, bool) = conn
        .query_row(
            "SELECT datetime(?1, ?2), datetime(?1, ?2) > datetime('now'), datetime(?1, ?2) < datetime('now', '+366 days')",
            params![at, format!("{} minutes", -offset_minutes)],
            |r| Ok((r.get(0)?, r.get::<_, Option<bool>>(1)?.unwrap_or(false), r.get::<_, Option<bool>>(2)?.unwrap_or(false))),
        )
        .map_err(db)?;
    let utc = utc.ok_or_else(|| format!("时间“{at}”看不懂：请写成 2026-12-01 09:00 这样。"))?;
    if !future {
        return Err("定时发布的时间要在将来。".into());
    }
    if !near {
        return Err("定时发布最远排到一年以后。".into());
    }
    Ok(utc)
}

/// Schedules a publish of `targets` (None: everything pending at that time) at UTC `at`.
pub fn create(conn: &Connection, actor: &Actor, at: &str, targets: Option<Vec<String>>, note: &str) -> Result<i64, String> {
    if !actor.can(Scope::Publish) {
        return Err(format!("“{}”没有发布权限，不能定时发布。", actor.name));
    }
    if let Some(list) = &targets {
        if list.is_empty() {
            return Err("没有选要定时发布的改动。".into());
        }
        for t in list {
            Target::parse(t)?;
        }
    }
    let targets = targets.map(|t| json!(t).to_string());
    conn.query_row("INSERT INTO schedules(at, targets, note, actor) VALUES (?1, ?2, ?3, ?4) RETURNING id", params![at, targets, note, actor.name], |r| r.get(0)).map_err(db)
}

/// Waiting schedules, soonest first, then the 20 most recent that ran or were cancelled.
pub fn list(conn: &Connection) -> Result<Vec<Value>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT id, at, targets, note, actor, status, result, release_id FROM schedules
             WHERE status = 'waiting' OR id IN (SELECT id FROM schedules WHERE status != 'waiting' ORDER BY id DESC LIMIT 20)
             ORDER BY status != 'waiting', CASE WHEN status = 'waiting' THEN at END, id DESC",
        )
        .map_err(db)?;
    let rows = stmt
        .query_map([], |r| {
            let targets: Option<String> = r.get(2)?;
            Ok(json!({
                "id": r.get::<_, i64>(0)?, "at": r.get::<_, String>(1)?,
                "targets": targets.and_then(|t| serde_json::from_str::<Value>(&t).ok()),
                "note": r.get::<_, String>(3)?, "actor": r.get::<_, String>(4)?, "status": r.get::<_, String>(5)?,
                "result": r.get::<_, Option<String>>(6)?, "release_id": r.get::<_, Option<i64>>(7)?,
            }))
        })
        .map_err(db)?;
    rows.collect::<Result<_, _>>().map_err(db)
}

/// Cancels a schedule that has not run. An admin with surfaces of their own (`reach`) cancels the ones they set:
/// another's may hold anything, and to them it is not there. Checked here, where the page and the tool both come.
pub fn cancel(conn: &Connection, actor: &Actor, id: i64) -> Result<(), String> {
    let only_own = if actor.ends.is_some() { actor.name.as_str() } else { "" };
    match conn.execute("UPDATE schedules SET status = 'cancelled' WHERE id = ?1 AND status = 'waiting' AND (?2 = '' OR actor = ?2)", params![id, only_own]).map_err(db)? {
        0 => Err(format!("没有等待中的定时发布 {id}：它可能已经发布或取消了。")),
        _ => Ok(()),
    }
}

/// The person a schedule acts as, with the permissions they have now: an admin by email, or a key by name, as
/// the ledger has them.
pub(crate) fn actor_now(ledger: &Connection, name: &str) -> Option<Actor> {
    if let Some(key) = name.strip_prefix("key:") {
        let scopes: String = ledger.query_row("SELECT scopes FROM api_keys WHERE name = ?1 AND revoked = 0 ORDER BY id DESC LIMIT 1", [key], |r| r.get(0)).optional().ok()??;
        return Some(Actor { name: name.to_string(), scopes: serde_json::from_str(&scopes).ok()?, admin: false, ends: None });
    }
    // Their role and their surfaces as they are now, not as they were when this was set.
    let (role, ends): (String, Option<String>) = ledger.query_row("SELECT role, ends FROM admins WHERE email = ?1", [name], |r| Ok((r.get(0)?, r.get(1)?))).optional().ok()??;
    Some(crate::auth::admin_actor(name, &role, crate::reach::parse(ends)))
}

/// Runs every waiting schedule of the system on `conn` whose time has come, oldest first, as the person the
/// `ledger` says set it. Returns how many ran.
pub fn run_due(ledger: &Connection, conn: &Connection) -> Result<usize, String> {
    let due: Vec<(i64, Option<String>, String, String)> = {
        let mut stmt = conn
            .prepare("SELECT id, targets, note, actor FROM schedules WHERE status = 'waiting' AND at <= datetime('now') ORDER BY at, id")
            .map_err(db)?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).map_err(db)?;
        rows.collect::<Result<_, _>>().map_err(db)?
    };
    for (id, targets, note, actor) in &due {
        let outcome = (|| -> Result<i64, String> {
            let who = actor_now(ledger, actor).filter(|a| a.can(Scope::Publish)).ok_or_else(|| format!("“{actor}”已经不在了或没有发布权限了。"))?;
            let list = match targets {
                Some(t) => Some(
                    serde_json::from_str::<Vec<String>>(t)
                        .map_err(|e| e.to_string())?
                        .iter()
                        .map(|t| Target::parse(t))
                        .collect::<Result<Vec<_>, _>>()?,
                ),
                None => None,
            };
            Ok(crate::changes::publish(conn, ledger, &who, list.as_deref(), note)?.id)
        })();
        let (status, result, release) = match outcome {
            Ok(rid) => ("done", None, Some(rid)),
            // The site is catching up with another program's changes in the system's own database: it stays waiting
            // and is tried at the next tick, by when the catch-up a read asked for has run (`owncoll::moved::CARRY`).
            Err(e) if e.contains(crate::owncoll::moved::CATCHING_UP) => continue,
            Err(e) => ("failed", Some(e), None),
        };
        // Only over one still waiting: of two servers on one database that both found it due, the second finds
        // nothing left to publish, and that is not to be written over what the first one did.
        conn.execute("UPDATE schedules SET status = ?2, result = ?3, release_id = ?4 WHERE id = ?1 AND status = 'waiting'", params![id, status, result, release]).map_err(db)?;
    }
    Ok(due.len())
}

/// The systems whose chores (`tick`) have not ended yet.
#[derive(Default)]
pub struct Ticking(std::sync::Mutex<std::collections::HashSet<String>>);

/// A system's place in `Ticking`, given up when its chores end, however they end.
struct Turn(std::sync::Arc<Ticking>, String);

impl Drop for Turn {
    fn drop(&mut self) {
        self.0 .0.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.1);
    }
}

/// The harness's chores, every system one after another (every 20 s, `main`): members' files and site files no
/// longer named, old changes, catching up with the system's own database, scheduled publishes. A system whose chores
/// have not ended after `wait` (its own database on a server that does not answer, say) is not waited for: the
/// others go on, and it has no chores again until those end.
pub async fn tick(app: &crate::Shared, ticking: &std::sync::Arc<Ticking>, wait: std::time::Duration) {
    for sys in app.systems() {
        let name = sys.name.clone();
        if !ticking.0.lock().unwrap_or_else(|e| e.into_inner()).insert(name.clone()) {
            continue;
        }
        let (turn, a) = (Turn(ticking.clone(), name.clone()), app.clone());
        let done = tokio::task::spawn_blocking(move || {
            let _turn = turn;
            chores(&a, &sys);
        });
        if let Ok(Err(e)) = tokio::time::timeout(wait, done).await {
            eprintln!("系统“{name}”的定时任务出错：{e}");
        }
    }
}

fn chores(app: &crate::App, sys: &crate::systems::System) {
    // Members' files no live record has held for a day go too.
    if let Err(e) = crate::media::sweep(sys) {
        eprintln!("系统“{}”清理会员文件出错：{e}", sys.name);
    }
    // Site files' bytes no row has named for a month, and uploads left unfinished for a day.
    if let Err(e) = crate::blobs::sweep(sys) {
        eprintln!("系统“{}”清理站点文件出错：{e}", sys.name);
    }
    // A wrapped Next.js project's server of a release no longer live, or no longer turned on, stops.
    crate::node::tidy(sys, &sys.read());
    // Changes older than a week are forgotten.
    if let Err(e) = crate::feed::prune(&sys.conn()) {
        eprintln!("系统“{}”清理变化记录出错：{e}", sys.name);
    }
    sys.settle_when_due();
    // A look whether another program wrote in the system's own database (`System::read`), which has data.db catch
    // up in the background, for a site no one reads: its writes wait for that.
    drop(sys.read());
    // The system's writer first, then the ledger (`App::ledger`).
    let conn = sys.conn();
    if let Err(e) = run_due(&app.ledger().read(), &conn) {
        eprintln!("系统“{}”定时发布出错：{e}", sys.name);
    }
}
