//! The tools as an account with surfaces of its own may call them (`reach`). A short list, and nothing outside it:
//! each tool is checked against what is theirs before it runs and has what it lists cut down to it after.
//! Anything else is the whole environment's and is refused.
//!
//! An editor with surfaces reads and changes the content their surfaces use. An admin with surfaces has, besides,
//! the files of their surfaces (pages, templates, server functions), the collections and screens those use, the
//! collections nothing uses yet, and their surfaces' own settings.
//!
//! What is outside their surfaces is answered exactly as what does not exist, so that asking tells them nothing.
//! Exactly, by how it is made: the tool is run about a stand-in that is known not to exist, and what it says of
//! the stand-in is what they are told of the thing they asked about. Only where a tool would make the thing asked
//! about (a file written outside their folders, a surface that is not theirs) is it refused outright, with the
//! same words whether or not anything is there.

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
    // An admin builds inside their surfaces; an editor has the tools that read and change content.
    let builds = reach.builds();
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
    // A file that is there to be read, changed or run: one outside their folders is answered as one that is not.
    let file = |key: &'static str| match args[key].as_str() {
        Some(path) if !reach.file(path) => one(key, None, path, absent(conn, "file", path)),
        _ => vec![],
    };
    let refuse_unless = |theirs: bool| if theirs { Ok(vec![]) } else { Err(()) };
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
        "get_site_file" => Ok(file("path")),
        "check_page" => Ok(match args["path"].as_str() {
            Some(path) if !reach.address(conn, path) => one("path", None, path, absent(conn, "file", path)),
            _ => vec![],
        }),
        // History is kept of things, never of a setting (`Reach::kept`).
        "list_versions" | "restore_version" if args["target"].as_str().is_some_and(|t| t.starts_with("setting:")) => Err(()),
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
        // The system's own data is the system's, not one 端's: whoever works on the system changes its rows, an
        // editor too (`tools::dispatch` checks they reach it).
        "app_rows" => Ok(vec![]),
        // From here on, what an admin has inside their surfaces.
        _ if !builds => Err(()),
        // A file made or replaced: only in their own folders, and said the same of any other place.
        "write_site_file" => refuse_unless(args["path"].as_str().is_none_or(|p| reach.file(p))),
        "new_page" => refuse_unless(args["address"].as_str().is_none_or(|a| reach.file(&format!("{}.html", a.trim().trim_matches('/'))))),
        "edit_site_file" | "delete_site_file" | "run_function" => Ok(file("path")),
        // One function's log when it names one; what it lists is cut down afterwards either way.
        "function_log" => Ok(file("path")),
        // A new collection is used by nothing yet, and so is theirs (`Reach::of`).
        // What the site loads scripts from and which services there are, is what a page or a function is written
        // against: read, not changed.
        "create_collection" | "list_services" | "get_site_settings" | "list_timers" | "list_routines" => Ok(vec![]),
        "update_collection" | "delete_collection" => Ok(collection("name")),
        // A screen of a collection of theirs, and never one that would replace somebody else's of that name.
        "set_view" => match args["name"].as_str() {
            Some(v) if count(conn, "SELECT count(*) FROM views WHERE name = ?1", v) > 0 && !reach.view(conn, v) => Err(()),
            _ => Ok(collection("collection")),
        },
        "delete_view" => Ok(match args["name"].as_str() {
            Some(v) if !reach.view(conn, v) => one("name", None, v, absent(conn, "view", v)),
            _ => vec![],
        }),
        "layout_record" => Ok(match (args["id"].as_i64(), args["page"].as_str()) {
            (Some(_), _) => record("id"),
            (None, Some(page)) if !reach.address(conn, page) => one("page", None, page, absent(conn, "file", page)),
            _ => vec![],
        }),
        // A surface of theirs that is already there: its name, its door, its tags. It takes no other surface's
        // accounts but one of theirs, the site's among them when the site is theirs (`ends::set` reads "",
        // "site" and "网站" as the site). Making a surface and removing one are the whole environment's.
        "set_end" => {
            let takes = |from: &str| match from.trim() {
                "" | "site" | "网站" => reach.owns(""),
                other => reach.owns(other),
            };
            refuse_unless(args["name"].as_str().is_none_or(|n| !n.is_empty() && reach.owns(n)) && args["accounts"].as_str().is_none_or(takes))
        }
        "check_end" => refuse_unless(reach.owns(args["end"].as_str().unwrap_or_default().trim())),
        // A whole project goes into a surface's own folder. The site itself has no folder of its own to keep a
        // project inside, so that stays with those who have every surface.
        "wrap_project" => refuse_unless(args["end"].as_str().map(str::trim).is_some_and(|e| !e.is_empty() && reach.owns(e))),
        // ponytail: timers and routines are each one list, published as one setting of the whole environment, so
        // setting and removing one (`set_timer`, `set_routine`, …) stay with admins of the whole environment, as
        // does `upload_site_bundle`, which writes anywhere in the site. Check each timer's function and each
        // file's folder against reach here when an admin of one surface needs them.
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
        // A timer is of the surface whose folder holds the function it calls; a routine is of the admin it runs as.
        "list_timers" | "function_log" => keep(&|t| t["path"].as_str().is_some_and(|p| reach.file(p))),
        "list_routines" => keep(&|r| r["by"] == actor.name.as_str()),
        _ => answer,
    }
}

/// Whether a call of an actor with surfaces of their own is within them as it is asked, before anything is done
/// for it (`tools::ready`).
pub(super) fn allowed(conn: &Connection, reach: &Reach, name: &str, args: &Value) -> Result<(), String> {
    within(conn, reach, name, args).map_err(|_| NOT_THEIRS.to_string())
}

/// Runs a tool for an actor who has surfaces of their own.
#[allow(clippy::too_many_arguments)]
pub(super) fn call(app: &App, sys: &crate::System, conn: &Connection, actor: &Actor, reach: &Reach, name: &str, mut args: Value, ready: Option<Ready>) -> Result<Value, String> {
    match within(conn, reach, name, &args) {
        Ok(()) => Ok(trimmed(conn, actor, reach, name, dispatch(app, sys, conn, actor, name, args, ready)?)),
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
            match dispatch(app, sys, conn, actor, name, args, ready) {
                Ok(v) => serde_json::from_str(&said(trimmed(conn, actor, reach, name, v).to_string())).map_err(|_| NOT_THEIRS.to_string()),
                Err(e) => Err(said(e)),
            }
        }
    }
}

/// Whether an actor with surfaces of their own has this tool at all: what the assistant is offered.
pub fn has(actor: &Actor, name: &str) -> bool {
    const CONTENT: [&str; 29] = [
        "list_collections", "get_collection", "create_record", "update_record", "delete_record", "get_record", "query_records", "change_records", "aggregate_records", "search",
        "set_translation", "translation_status", "list_pending", "publish", "list_versions", "restore_version", "discard_draft", "list_views", "list_ends", "list_site_files",
        "get_site_file", "check_page", "upload_media", "schedule_publish", "list_schedules", "cancel_schedule", "list_releases", "undo_release", "app_rows",
    ];
    const BUILDING: [&str; 19] = [
        "new_page", "write_site_file", "edit_site_file", "delete_site_file", "run_function", "function_log", "create_collection", "update_collection", "delete_collection", "set_view",
        "delete_view", "layout_record", "set_end", "check_end", "wrap_project", "list_services", "list_timers", "list_routines", "get_site_settings",
    ];
    CONTENT.contains(&name) || (actor.can(crate::auth::Scope::Structure) && BUILDING.contains(&name))
}
