//! The tools as an admin with surfaces of their own may call them (`reach`). A short list, and nothing outside it:
//! what they can read and change is the content their surfaces use, and each tool is checked against that before
//! it runs and has what it lists cut down to it after. Anything else is the whole environment's and is refused.
//!
//! What is outside their surfaces is answered exactly as what does not exist, so that asking tells them nothing.
//! Exactly, by how it is made: the tool is run about a stand-in that is known not to exist, and what it says of
//! the stand-in is what they are told of the thing they asked about.

use super::*;
use crate::reach::{Reach, NOT_THEIRS};

/// Something a call is about that is outside reach: which argument names it, what was asked, and the stand-in
/// (nothing of that name or number exists) the tool is run about instead.
struct Outside {
    key: &'static str,
    /// Which of a list, when the argument is one.
    at: Option<usize>,
    asked: String,
    stand_in: String,
}

/// `Err(None)`: not a tool they have, or about the whole environment. `Err(Some(..))`: everything the call names
/// that is outside reach, every one of it: the tool is run only once none of those is left in its arguments.
type Checked = Result<(), Option<Vec<Outside>>>;

fn count(conn: &Connection, sql: &str, value: &str) -> i64 {
    conn.query_row(sql, [value], |r| r.get(0)).unwrap_or(1)
}

/// A name no collection has or had, a number no record has, a path no file is at, and so on.
fn absent(conn: &Connection, kind: &str, asked: &str) -> String {
    let free = |sql: &str, make: &dyn Fn(u32) -> String| (0..).map(make).find(|name| count(conn, sql, name) == 0).unwrap_or_default();
    match kind {
        "collection" => free("SELECT count(*) FROM collections WHERE name = ?1", &|n| format!("zz_none_{n}")),
        "view" => free("SELECT count(*) FROM views WHERE name = ?1", &|n| format!("zz_none_{n}")),
        // Beside the file asked about, so that what is said of its folder is the same.
        "file" => {
            let (lead, rest) = if let Some(rest) = asked.strip_prefix('/') { ("/", rest) } else { ("", asked) };
            let folder = rest.rsplit_once('/').map_or(String::new(), |(f, _)| format!("{f}/"));
            free("SELECT count(*) FROM site_files WHERE path = ?1", &|n| format!("{folder}zz-none-{n}.html")).pipe(|p| format!("{lead}{p}"))
        }
        // Past every number given out so far.
        table => {
            let sql = format!("SELECT coalesce(max(id), 0) + 1000003 FROM {table}");
            conn.query_row(&sql, [], |r| r.get::<_, i64>(0)).unwrap_or(i64::MAX / 2).to_string()
        }
    }
}

trait Pipe: Sized {
    fn pipe<T>(self, f: impl FnOnce(Self) -> T) -> T {
        f(self)
    }
}
impl Pipe for String {}

/// A target as publishing names it (`record:12`, `records:news`, `file:a.html`), with a stand-in of its kind.
/// `None` for one that belongs to the whole environment (a setting, the notes) or cannot be read.
fn other_target(conn: &Connection, asked: &str) -> Option<String> {
    let (kind, name) = asked.split_once(':')?;
    Some(match kind {
        "record" => format!("record:{}", absent(conn, "records", name)),
        "collection" | "records" => format!("{kind}:{}", absent(conn, "collection", name)),
        "view" => format!("view:{}", absent(conn, "view", name)),
        "file" => format!("file:{}", absent(conn, "file", name)),
        _ => return None,
    })
}

/// Whether the call is about something within reach.
fn within(conn: &Connection, reach: &Reach, name: &str, args: &Value) -> Checked {
    let one = |key: &'static str, at: Option<usize>, asked: &str, stand_in: String| vec![Outside { key, at, asked: asked.to_string(), stand_in }];
    // Each gives what it found outside reach: nothing, when the thing is theirs or was not said (the tool answers
    // for a missing argument as it does for anyone).
    let collection = |key: &'static str| match args[key].as_str() {
        Some(c) if !reach.collection(c) => one(key, None, c, absent(conn, "collection", c)),
        _ => vec![],
    };
    let record = |key: &'static str| match args[key].as_i64() {
        Some(id) if !reach.record(conn, id) => one(key, None, &id.to_string(), absent(conn, "records", "")),
        _ => vec![],
    };
    // A target that belongs to the whole environment (a setting, the notes) has no stand-in: the call is refused.
    let target = |key: &'static str, at: Option<usize>, asked: &str| -> Result<Vec<Outside>, ()> {
        match reach.named(conn, asked) {
            true => Ok(vec![]),
            false => other_target(conn, asked).map(|stand_in| one(key, at, asked, stand_in)).ok_or(()),
        }
    };
    // Every one of a list, not the first found: what is left in the list is what the tool will act on.
    let targets = |key: &'static str| -> Result<Vec<Outside>, ()> {
        let mut found = vec![];
        for (i, t) in args[key].as_array().into_iter().flatten().enumerate() {
            match t.as_str() {
                Some(t) => found.extend(target(key, Some(i), t)?),
                // Not a name at all: nothing the tool could act on is let through unread.
                None => return Err(()),
            }
        }
        Ok(found)
    };
    let single = |key: &'static str| -> Result<Vec<Outside>, ()> { args[key].as_str().map_or(Ok(vec![]), |t| target(key, None, t)) };
    let found: Result<Vec<Outside>, ()> = match name {
        // What they list is cut down afterwards (`trimmed`).
        "list_collections" | "list_views" | "list_ends" | "list_site_files" | "list_pending" | "list_releases" | "list_schedules" | "upload_media" => Ok(vec![]),
        "get_collection" => Ok(collection("name")),
        "create_record" | "query_records" | "change_records" | "aggregate_records" => Ok(collection("collection")),
        // One collection, named: across all of them it would count what is not theirs.
        "translation_status" if args["collection"].is_null() => Err(()),
        "translation_status" => Ok(collection("collection")),
        "update_record" | "delete_record" | "get_record" | "set_translation" => Ok(record("id")),
        // One collection when it names one; every result is checked afterwards either way.
        "search" => Ok(collection("collection")),
        "get_site_file" => Ok(match args["path"].as_str() {
            Some(path) if !reach.file(path) => one("path", None, path, absent(conn, "file", path)),
            _ => vec![],
        }),
        "check_page" => Ok(match args["path"].as_str() {
            Some(path) if !reach.address(conn, path) => one("path", None, path, absent(conn, "file", path)),
            _ => vec![],
        }),
        "list_versions" | "restore_version" => single("target"),
        // It takes one target, a list of them, or both: all of both.
        "discard_draft" => targets("targets").and_then(|mut found| single("target").map(|more| {
            found.extend(more);
            found
        })),
        // Checked where publishing itself is too (`changes::publish`), which a request and a schedule go through.
        "publish" | "schedule_publish" => targets("targets"),
        // Their own only: checked where cancelling itself is (`schedule::cancel`), which the page comes to as well.
        "cancel_schedule" => Ok(vec![]),
        "undo_release" => Ok(match args["release_id"].as_i64() {
            Some(id) if !reach.release(conn, id) => one("release_id", None, &id.to_string(), absent(conn, "releases", "")),
            _ => vec![],
        }),
        _ => Err(()),
    };
    match found {
        Ok(outside) if outside.is_empty() => Ok(()),
        Ok(outside) => Err(Some(outside)),
        Err(()) => Err(None),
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
        "list_schedules" => keep(&|s| s["actor"] == actor.name.as_str()),
        "search" => keep(&|h| h["collection"].as_str().is_some_and(|c| reach.collection(c))),
        _ => answer,
    }
}

/// Runs a tool for an actor who has surfaces of their own.
pub(super) fn call(app: &App, conn: &Connection, actor: &Actor, reach: &Reach, name: &str, mut args: Value) -> Result<Value, String> {
    match within(conn, reach, name, &args) {
        Ok(()) => Ok(trimmed(conn, actor, reach, name, dispatch(app, conn, actor, name, args)?)),
        Err(None) => Err(NOT_THEIRS.into()),
        // The tool, about things that are not there in place of every one that is outside; and what it says,
        // about what was asked. Nothing outside reach is left in what the tool is given.
        Err(Some(outside)) => {
            for o in &outside {
                let place = match o.at {
                    Some(i) => &mut args[o.key][i],
                    None => &mut args[o.key],
                };
                // A number stays a number, as it was given.
                *place = if place.is_number() { o.stand_in.parse::<i64>().map_or(Value::Null, Value::from) } else { Value::String(o.stand_in.clone()) };
            }
            // Checked once more, as changed: it goes to the tool only when the stand-ins are all that is still
            // outside reach in it.
            let left = match within(conn, reach, name, &args) {
                Ok(()) => vec![],
                Err(Some(left)) => left,
                Err(None) => return Err(NOT_THEIRS.into()),
            };
            if left.iter().any(|l| !outside.iter().any(|o| o.stand_in == l.asked)) {
                return Err(NOT_THEIRS.into());
            }
            // A target is said whole (`records:news`) and by its name alone (`news`): both are put back.
            let said = |text: String| {
                outside.iter().fold(text, |text, o| {
                    let text = text.replace(&o.stand_in, &o.asked);
                    match (o.stand_in.split_once(':'), o.asked.split_once(':')) {
                        (Some((_, stand_in)), Some((_, asked))) => text.replace(stand_in, asked),
                        _ => text,
                    }
                })
            };
            match dispatch(app, conn, actor, name, args) {
                Ok(v) => serde_json::from_str(&said(trimmed(conn, actor, reach, name, v).to_string())).map_err(|_| NOT_THEIRS.to_string()),
                Err(e) => Err(said(e)),
            }
        }
    }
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
