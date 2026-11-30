//! The tools as an admin with surfaces of their own may call them (`reach`). A short list, and nothing outside it:
//! what they can read and change is the content their surfaces use, and each tool is checked against that before
//! it runs and has what it lists cut down to it after. Anything else is the whole environment's and is refused.
//!
//! What is outside their surfaces is answered exactly as what does not exist, so that asking tells them nothing.

use super::*;
use crate::reach::{Reach, NOT_THEIRS};

/// The word a tool was given for which thing it is about, when it is one.
fn text<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args[key].as_str().ok_or_else(|| format!("缺少参数 {key}，或者它不是一段文字。"))
}

fn number(args: &Value, key: &str) -> Result<i64, String> {
    args[key].as_i64().ok_or_else(|| format!("缺少参数 {key}，或者它不是一个编号。"))
}

/// The same words as when there is no such thing.
fn no_collection(name: &str) -> String {
    format!("集合“{name}”不存在，请检查名字。")
}

fn no_record(id: i64) -> String {
    format!("记录 {id} 不存在或已被删除：请检查编号。")
}

fn no_release(id: i64) -> String {
    format!("第 {id} 次发布没有可以撤回的改动：编号不对，或者它改的内容不留历史。用 list_releases 看最近的发布。")
}

/// Whether the call is about something within reach. `Err` is what the caller is told.
fn within(conn: &Connection, actor: &Actor, reach: &Reach, name: &str, args: &Value) -> Result<(), String> {
    let collection = |c: &str| if reach.collection(c) { Ok(()) } else { Err(no_collection(c)) };
    let record = |id: i64| if reach.record(conn, id) { Ok(()) } else { Err(no_record(id)) };
    let target = |t: &str| if reach.named(conn, t) { Ok(()) } else { Err(format!("“{t}”没有待发布的改动：请先用 list_pending 查看有哪些。")) };
    match name {
        // What they list is cut down afterwards (`trimmed`).
        "list_collections" | "list_views" | "list_ends" | "list_site_files" | "list_pending" | "list_releases" | "list_schedules" | "upload_media" => Ok(()),
        "get_collection" => collection(text(args, "name")?),
        "create_record" | "query_records" | "change_records" | "aggregate_records" | "translation_status" => collection(text(args, "collection")?),
        "update_record" | "delete_record" | "get_record" | "set_translation" => record(number(args, "id")?),
        // One collection when it names one; every result is checked afterwards either way.
        "search" => args["collection"].as_str().map_or(Ok(()), collection),
        "get_site_file" | "check_page" => {
            let path = text(args, "path")?;
            if reach.file(path) { Ok(()) } else { Err(files::no_file(path)) }
        }
        "list_versions" | "restore_version" => target(text(args, "target")?).map_err(|_| NOT_THEIRS.to_string()),
        "discard_draft" => {
            let listed = args["targets"].as_array().into_iter().flatten().filter_map(Value::as_str).chain(args["target"].as_str());
            listed.map(target).collect::<Result<Vec<()>, String>>().map(drop)
        }
        // Checked where publishing itself is (`changes::publish`), which a request and a schedule go through too.
        "publish" => Ok(()),
        "schedule_publish" => args["targets"].as_array().into_iter().flatten().filter_map(Value::as_str).map(target).collect::<Result<Vec<()>, String>>().map(drop),
        "cancel_schedule" => {
            let id = number(args, "id")?;
            let theirs = conn.query_row("SELECT 1 FROM schedules WHERE id = ?1 AND actor = ?2", crate::db::params![id, actor.name], |_| Ok(())).optional().ok().flatten().is_some();
            if theirs { Ok(()) } else { Err(format!("没有等待中的定时发布 {id}：它可能已经发布或取消了。")) }
        }
        "undo_release" => {
            let id = number(args, "release_id")?;
            if reach.release(conn, id) { Ok(()) } else { Err(no_release(id)) }
        }
        _ => Err(NOT_THEIRS.into()),
    }
}

/// What a tool answered, with everything outside reach taken out of it.
fn trimmed(conn: &Connection, actor: &Actor, reach: &Reach, name: &str, answer: Value) -> Value {
    let keep = |f: &dyn Fn(&Value) -> bool| match &answer {
        Value::Array(items) => Value::Array(items.iter().filter(|v| f(v)).cloned().collect()),
        other => other.clone(),
    };
    match name {
        "list_collections" => keep(&|c| c["name"].as_str().is_some_and(|n| reach.collection(n))),
        "list_views" => keep(&|v| v["definition"]["collection"].as_str().is_some_and(|c| reach.collection(c))),
        "list_ends" => keep(&|e| e["name"].as_str().is_some_and(|n| reach.end(n))),
        "list_site_files" => keep(&|f| f["path"].as_str().is_some_and(|p| reach.file(p))),
        "list_pending" => keep(&|p| p["target"].as_str().is_some_and(|t| reach.named(conn, t))),
        "list_releases" => keep(&|r| r["id"].as_i64().is_some_and(|id| reach.release(conn, id))),
        // Their own: a schedule set by someone else may hold anything.
        "list_schedules" => keep(&|s| s["actor"] == actor.name.as_str()),
        "search" => keep(&|h| h["collection"].as_str().is_some_and(|c| reach.collection(c))),
        _ => answer,
    }
}

/// Runs a tool for an actor who has surfaces of their own.
pub(super) fn call(app: &App, conn: &Connection, actor: &Actor, reach: &Reach, name: &str, args: Value) -> Result<Value, String> {
    within(conn, actor, reach, name, &args)?;
    let answer = dispatch(app, conn, actor, name, args)?;
    Ok(trimmed(conn, actor, reach, name, answer))
}

/// Whether an actor with surfaces of their own has this tool at all: what the assistant is offered.
pub fn has(name: &str) -> bool {
    [
        "list_collections", "get_collection", "create_record", "update_record", "delete_record", "get_record", "query_records", "change_records", "aggregate_records", "search",
        "set_translation", "translation_status", "list_pending", "publish", "list_versions", "restore_version", "discard_draft", "list_views", "list_ends", "list_site_files",
        "get_site_file", "check_page", "upload_media", "schedule_publish", "list_schedules", "cancel_schedule", "list_releases", "undo_release",
    ]
    .contains(&name)
}
