//! Publish requests: the assistant asks, a person decides. A request is made only after every check of a real
//! publish has passed for exactly its targets (`changes::dry_run_publish`), and keeps a fingerprint of their drafts
//! (`changes::fingerprint`): a person who says yes publishes the drafts they were shown, or nothing. Saying yes is
//! publishing as that person, with their rights. A request nobody decides on in `EXPIRES_DAYS` lapses; the drafts
//! stay.

use crate::auth::Actor;
use crate::changes::{self, Release, Target};
use crate::db::{params, Connection, OptionalExtension};
use serde_json::json;

pub const EXPIRES_DAYS: i64 = 7;

#[derive(Debug, Clone, serde::Serialize)]
pub struct Request {
    pub id: i64,
    pub targets: Vec<String>,
    pub note: String,
    /// Who asked: `chat:<session>` or `routine:<name>`.
    pub origin: String,
    /// Whose authority the assistant worked under.
    pub actor: String,
    /// pending, approved, declined, void (its drafts changed), expired
    pub status: String,
    pub created_at: String,
    pub release_id: Option<i64>,
    pub decided_by: Option<String>,
}

fn db(e: crate::db::Error) -> String {
    format!("读取发布申请失败：{e}")
}

fn parse(list: &[String]) -> Result<Vec<Target>, String> {
    if list.is_empty() {
        return Err("targets 是空的：列出这次改过、要上线的对象（写法和 list_pending 里一样）。".into());
    }
    list.iter().map(|t| Target::parse(t)).collect()
}

/// Whether a request has waited past its time, as SQL.
fn late() -> String {
    format!("created_at <= datetime('now', '-{EXPIRES_DAYS} days')")
}

/// A request's columns as `row` takes them. One still marked as waiting past its time reads as lapsed: `expire`
/// writes that down, but a connection that only reads cannot, and is not to answer otherwise for it.
fn columns() -> String {
    format!("id, targets, note, origin, actor, CASE WHEN status = 'pending' AND {} THEN 'expired' ELSE status END, created_at, release_id, decided_by", late())
}

fn row(r: &crate::db::Row) -> crate::db::Result<Request> {
    let targets: String = r.get(1)?;
    Ok(Request {
        id: r.get(0)?,
        targets: serde_json::from_str(&targets).unwrap_or_default(),
        note: r.get(2)?,
        origin: r.get(3)?,
        actor: r.get(4)?,
        status: r.get(5)?,
        created_at: r.get(6)?,
        release_id: r.get(7)?,
        decided_by: r.get(8)?,
    })
}

/// Asks to publish `targets` as `actor`. The problems a real publish would stop at are the error, and no request is
/// made then. Destinations that take `publish_request` are told.
pub fn create(conn: &Connection, ledger: &Connection, actor: &Actor, targets: &[String], note: &str, origin: &str) -> Result<i64, String> {
    let list = parse(targets)?;
    changes::dry_run_publish(conn, ledger, actor, Some(&list))?;
    let fingerprint = changes::fingerprint(conn, &list)?;
    let id: i64 = conn
        .query_row(
            "INSERT INTO publish_requests(targets, fingerprint, note, origin, actor) VALUES (?1, ?2, ?3, ?4, ?5) RETURNING id",
            params![json!(targets).to_string(), fingerprint, note, origin, actor.name],
            |r| r.get(0),
        )
        .map_err(db)?;
    crate::hooks::fire(conn, "publish_request", &format!("助手申请发布 {} 处修改：{note}", list.len()), json!({ "request_id": id, "targets": targets, "note": note, "by": actor.name }));
    Ok(id)
}

/// Requests nobody decided on in time lapse. Asked before every read, so none is ever shown or approved late.
/// A connection that only reads (a reader) is refused any write, so it leaves this to the writer's next read and
/// reads the same answer meanwhile (`columns`).
fn expire(conn: &Connection) -> Result<(), String> {
    if conn.read_only() {
        return Ok(());
    }
    conn.execute(&format!("UPDATE publish_requests SET status = 'expired', decided_at = datetime('now') WHERE status = 'pending' AND {}", late()), [])
        .map(drop)
        .map_err(db)
}

pub fn get(conn: &Connection, id: i64) -> Result<Option<Request>, String> {
    expire(conn)?;
    conn.query_row(&format!("SELECT {} FROM publish_requests WHERE id = ?1", columns()), [id], row).optional().map_err(db)
}

/// The requests waiting for a person, oldest first.
pub fn open(conn: &Connection) -> Result<Vec<Request>, String> {
    expire(conn)?;
    let mut stmt = conn.prepare(&format!("SELECT {} FROM publish_requests WHERE status = 'pending' AND NOT ({}) ORDER BY id", columns(), late())).map_err(db)?;
    let rows = stmt.query_map([], row).map_err(db)?;
    rows.collect::<crate::db::Result<_>>().map_err(db)
}

fn pending(conn: &Connection, id: i64) -> Result<Request, String> {
    match get(conn, id)? {
        Some(r) if r.status == "pending" => Ok(r),
        Some(r) => Err(format!(
            "这张申请已经{}了。",
            match r.status.as_str() {
                "approved" => "同意并发布",
                "declined" => "被拒绝",
                "void" => "因为草稿又改过而作废",
                _ => "过期作废",
            }
        )),
        None => Err(format!("没有编号为 {id} 的发布申请。")),
    }
}

fn decide(conn: &Connection, id: i64, status: &str, who: &Actor, release: Option<i64>) -> Result<(), String> {
    conn.execute(
        "UPDATE publish_requests SET status = ?2, decided_by = ?3, release_id = ?4, decided_at = datetime('now') WHERE id = ?1 AND status = 'pending'",
        params![id, status, who.name, release],
    )
    .map(drop)
    .map_err(db)
}

/// `approver` says yes: the request is published as them, with their rights, if its drafts are still the ones it
/// was made of. Otherwise it is void and nothing goes live.
/// A request that asks for anything outside an approver's surfaces is not theirs to decide: to them it is not
/// there (`reach`).
fn theirs(conn: &Connection, approver: &Actor, r: &Request) -> Result<(), String> {
    match crate::reach::Reach::of(conn, approver) {
        Some(reach) if !reach.request(conn, &r.targets) => Err(format!("没有编号为 {} 的发布申请。", r.id)),
        _ => Ok(()),
    }
}

/// The request, when it is the approver's to decide and still waits. Whose it is comes first: one outside their
/// surfaces is not there for them, decided or not, so its number tells them nothing of what became of it.
fn waiting_for(conn: &Connection, approver: &Actor, id: i64) -> Result<Request, String> {
    if let Some(r) = get(conn, id)? {
        theirs(conn, approver, &r)?;
    }
    pending(conn, id)
}

pub fn approve(conn: &Connection, ledger: &Connection, approver: &Actor, id: i64) -> Result<Release, String> {
    let r = waiting_for(conn, approver, id)?;
    let list = parse(&r.targets)?;
    let asked: String = conn.query_row("SELECT fingerprint FROM publish_requests WHERE id = ?1", [id], |x| x.get(0)).map_err(db)?;
    if changes::fingerprint(conn, &list)? != asked {
        decide(conn, id, "void", approver, None)?;
        return Err("这些草稿在申请以后又改过，这张申请作废了：请让助手重新申请。".into());
    }
    let release = changes::publish(conn, ledger, approver, Some(&list), &format!("助手申请：{}", r.note))?;
    decide(conn, id, "approved", approver, Some(release.id))?;
    Ok(release)
}

pub fn decline(conn: &Connection, approver: &Actor, id: i64) -> Result<(), String> {
    waiting_for(conn, approver, id)?;
    decide(conn, id, "declined", approver, None)
}
