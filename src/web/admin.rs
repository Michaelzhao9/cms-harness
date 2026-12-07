//! Admin pages: the shared nav, the shell's home page, the nav preference, the publish review and the release history.

use super::Office;
use super::content::{self, Out};
use super::session::{self, AdminUser};
use crate::auth::Scope;
use crate::changes::{self, Target};
use axum::extract::{Query, Request};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::{Extension, Form};
use crate::db::Connection;
use serde::Deserialize;
use serde_json::{json, Value};

/// Collections (with record count and pending flag) and their views, newest data, one query each.
fn nav_collections(conn: &Connection) -> crate::db::Result<Vec<Value>> {
    // Pending: the definition has a draft or a pending deletion, or any of its records does.
    // Every page of the admin asks this: the counts come from indexes (`changes::count_sql`), not from the records.
    let mut stmt = conn.prepare(&format!(
        "SELECT c.name, json_extract(coalesce(c.draft, c.published), '$.title'), {count},
                c.draft IS NOT NULL OR c.draft_deleted = 1 OR {waiting},
                json_extract(coalesce(c.draft, c.published), '$.group'), json_extract(coalesce(c.draft, c.published), '$.position'),
                json_extract(coalesce(c.draft, c.published), '$.single'), json_extract(coalesce(c.draft, c.published), '$.config')
         FROM collections c WHERE c.deleted = 0 OR c.draft IS NOT NULL ORDER BY c.name",
        count = crate::changes::count_sql("c.name"),
        waiting = crate::changes::waiting_sql("c.name"),
    ))?;
    let mut out: Vec<Value> = stmt
        .query_map([], |r| {
            let name: String = r.get(0)?;
            let title: Option<String> = r.get(1)?;
            Ok(json!({ "name": name, "title": title.unwrap_or_else(|| name.clone()), "count": r.get::<_, i64>(2)?,
                "pending": r.get::<_, bool>(3)?, "views": [], "group": r.get::<_, Option<String>>(4)?,
                "position": r.get::<_, Option<i64>>(5)?, "single": r.get::<_, Option<bool>>(6)?.unwrap_or(false), "config": r.get::<_, Option<bool>>(7)?.unwrap_or(false), "href": format!("/admin/c/{name}") }))
        })?
        .collect::<crate::db::Result<_>>()?;
    // A collection of one record (an About page) opens that record; a list opens the list.
    for c in out.iter_mut().filter(|c| c["single"] == true) {
        let only: Option<i64> =
            conn.query_row("SELECT min(id) FROM records WHERE collection = ?1 AND (published IS NOT NULL OR draft IS NOT NULL)", [c["name"].as_str()], |r| r.get(0))?;
        if let Some(id) = only {
            c["href"] = json!(format!("/admin/r/{id}"));
        }
    }
    let mut stmt = conn.prepare(
        "SELECT name, json_extract(coalesce(draft, published), '$.title'), json_extract(coalesce(draft, published), '$.collection')
         FROM views WHERE published IS NOT NULL OR draft IS NOT NULL ORDER BY name",
    )?;
    let views = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<String>>(2)?)))?;
    for view in views {
        let (name, title, collection) = view?;
        // A view over a collection that is not listed (gone, or the members pseudo-collection) has no place here.
        if let Some(c) = out.iter_mut().find(|c| collection.as_deref() == c["name"].as_str()) {
            c["views"].as_array_mut().expect("views is an array").push(json!({ "title": title.unwrap_or_else(|| name.clone()), "name": name }));
        }
    }
    Ok(out)
}

/// The change-mark colours an admin can pick: (key, name). `admin.css` maps each `mark-<key>` body class to a colour.
pub const MARKS: [(&str, &str); 5] = [("yellow", "黄"), ("blue", "蓝"), ("green", "绿"), ("coral", "珊瑚"), ("purple", "紫")];

/// Whether the page `current` shows collection `c` or one of its views.
fn shown(c: &Value, current: &str) -> bool {
    current == format!("c:{}", c["name"].as_str().unwrap_or_default())
        || c["views"].as_array().into_iter().flatten().any(|v| current == format!("v:{}", v["name"].as_str().unwrap_or_default()))
}

/// The nav's entries in order: a collection on its own, or a group of them (the site's sections). Each is placed by
/// its `position` (unset: after the rest), then its name; a group sits where its first collection does. The group
/// holding `current` comes open; the others are folded, so a group adds up its unread submissions (`fresh`).
fn nav_entries(collections: &[Value], current: &str) -> Vec<Value> {
    let mut sorted = collections.to_vec();
    sorted.sort_by_key(|c| (c["position"].as_i64().unwrap_or(i64::MAX), c["name"].as_str().unwrap_or_default().to_string()));
    let mut entries: Vec<Value> = vec![];
    for c in sorted {
        let Some(g) = c["group"].as_str().map(str::to_string) else {
            entries.push(c);
            continue;
        };
        let here = shown(&c, current);
        let pending = c["pending"].as_bool().unwrap_or(false);
        let fresh = c["fresh"].as_i64().unwrap_or(0);
        match entries.iter_mut().find(|e| e["group"] == g.as_str()) {
            Some(e) => {
                e["open"] = json!(e["open"].as_bool().unwrap_or(false) || here);
                e["pending"] = json!(e["pending"].as_bool().unwrap_or(false) || pending);
                e["fresh"] = json!(e["fresh"].as_i64().unwrap_or(0) + fresh);
                e["items"].as_array_mut().expect("a group has items").push(c);
            }
            None => entries.push(json!({ "group": g, "open": here, "pending": pending, "fresh": fresh, "items": [c] })),
        }
    }
    entries
}

pub use crate::reach::site_uses;
use crate::reach::site_texts;

/// What in a surface's files says it deals with who is signed in: a function reading the member or handing accounts
/// out, a page signing someone in or showing who they are.
const MEMBER_MARKS: [&str; 8] = ["req.member", "members.get(", "members.set(", "members.create(", "/api/v1/members/", "/account/login", "{{ member", "if member"];

/// Whether a surface has people of its own to look after, so that the admin brings its People page up by itself:
/// it names tags, not everyone may enter it, or its files deal with who is signed in. Nobody has to ask for the
/// page; a surface that is only pages for anyone has none.
pub fn has_people(end: &Value, texts: &[(String, String)]) -> bool {
    end["tags"].as_array().is_some_and(|t| !t.is_empty())
        || end["enter"].as_str().is_some_and(|e| e != "public")
        || texts.iter().any(|(_, text)| MEMBER_MARKS.iter().any(|m| text.contains(m)))
}

/// The surface `name` as the admin lists it, when it has a People page (`has_people`): never the site itself,
/// whose members are on the Members page.
pub fn people_of(sys: &crate::System, conn: &Connection, site_name: &str, name: &str) -> Option<Value> {
    let end = ends_of(sys, conn, site_name, &|n| format!("/{n}/")).into_iter().find(|e| !name.is_empty() && e["name"] == name && e["status"] != "deleting")?;
    let folder = format!("{name}/");
    let texts: Vec<(String, String)> = site_texts(conn).into_iter().filter(|(p, _)| p.starts_with(&folder)).collect();
    has_people(&end, &texts).then_some(end)
}

/// The nav. It keeps itself tight: an item is there while it is useful and gone when it is not.
/// `has_media`: there are uploaded files.
/// The nav context every admin page passes to `base.html`. `current` names the page: `web`, `c:<name>`,
/// `v:<view>`, `a:<surface>` (its basics), `p:<surface>` (its people), `ai:<surface>` (its assistant), `timers`, `media`, `publish`, `releases`,
/// `tools` or `settings`. It also carries the admin's look: `mark` (a
/// `MARKS` key) and `chat` (`docked`, `floating` or `mini`).
pub fn nav(sys: &crate::System, conn: &Connection, user: &AdminUser, current: &str, has_media: bool) -> Value {
    let mark = user.prefs["mark"].as_str().filter(|m| MARKS.iter().any(|(k, _)| k == m)).unwrap_or("yellow");
    // An admin builds and runs what they are given; an editor changes its content.
    let builds = user.role == "builder";
    // Listed with the site's own place first, whatever the system, so that the files outside every 端 are told
    // apart below; a system other than `site` has no site of its own, and it is taken out again there.
    let root = sys.name == crate::systems::SITE;
    let mut ends = listed(conn, "", &|n| format!("/{n}/"), true);
    // The system's people page, at the foot with the rest of what the system runs on: a system with one list of
    // people has it always; system `site` while member login is on (live or drafted), for the site's own accounts.
    let shared = crate::ends::people(conn);
    let members = shared.is_some() || (root && crate::members::login_enabled(conn, true));
    let members_title = match &shared {
        Some(p) => p.title.clone().unwrap_or_else(|| "人员".into()),
        None => "会员".into(),
    };
    // The site's files split by surface (the site itself first: what is outside every surface's folder), each path
    // taken relative to its surface's folder, so `site_uses` reads a surface as it reads the site.
    let mut texts: Vec<Vec<(String, String)>> = vec![vec![]; ends.len().max(1)];
    for (path, text) in site_texts(conn) {
        let first = path.split('/').next().unwrap_or_default();
        match ends.iter().position(|e| e["name"].as_str().is_some_and(|n| !n.is_empty() && n == first) && path.len() > first.len()) {
            Some(i) => texts[i].push((path[first.len() + 1..].to_string(), text)),
            None => texts[0].push((path, text)),
        }
    }
    let aside = matches!(current, "timers" | "ops" | "settings");
    let mut out = json!({
        "current": current,
        "collapsed": user.prefs["nav"] == "collapsed",
        "mark": mark,
        // On the pages that run the environment (timers, operations, settings) the conversation steps aside to
        // its small button: nothing there is changed by talking. For that page only; the admin's choice is kept.
        "chat": if aside { "mini" } else { user.prefs["chat"].as_str().filter(|c| CHAT_MODES.contains(c)).unwrap_or("docked") },
        "chat_aside": aside,
        // The site's accounts are on its own People page, in its Setup folder; this says only that there are some.
        "members": members,
        "members_title": members_title,
        // Media once something was uploaded; Releases lives in Publish and Settings, shown here only while open.
        "media": has_media || current == "media",
        // Pictures once a site that came in as it was has been recognized.
        "pictures": current == "pictures" || crate::site::exists(conn, crate::site::Mode::Preview, crate::recognize::LENS),
        "lists": current == "lists" || crate::site::exists(conn, crate::site::Mode::Preview, crate::recognize::LENS),
        "releases": current == "releases",
        // The operations page is an admin's: all of it, or their surfaces' part of it (`ops::may`).
        "ops": builds,
    });
    // Which surfaces use each collection (in `texts` order). A database error leaves the nav without collections
    // rather than failing the page.
    let (collections, used): (Vec<Value>, Vec<Vec<bool>>) = nav_collections(conn)
        .unwrap_or_default()
        .into_iter()
        .map(|mut c| {
            let name = c["name"].as_str().unwrap_or_default().to_string();
            // Visitor and member submissions this admin has not looked at yet.
            c["fresh"] = json!(crate::access::new_submissions(conn, &name, user.prefs[format!("seen_{name}")].as_str()));
            let used: Vec<bool> = texts.iter().map(|t| site_uses(t, &name)).collect();
            // Content the site does not show yet is marked, so it is not mistaken for something visitors see.
            c["unused"] = json!(!used.contains(&true));
            (c, used)
        })
        .unzip();
    // A system other than `site`: what is outside its 端 is served to nobody, so it uses nothing.
    let (collections, used) = if root {
        (collections, used)
    } else {
        ends.remove(0);
        texts.remove(0);
        let used: Vec<Vec<bool>> = used.into_iter().map(|u| u[1..].to_vec()).collect();
        let collections = collections.into_iter().zip(&used).map(|(mut c, u)| {
            c["unused"] = json!(!u.contains(&true));
            c
        });
        (collections.collect(), used)
    };
    // Each surface folds open to the content its files use (content two use is under both); what none uses is
    // left for the last section. The site alone is a surface like any other: one folder, with its content in it.
    // A surface comes open while it holds the page shown, else as this admin left it; the only surface there is
    // starts open, since there is nothing else its content could be hidden behind.
    // An account with surfaces of its own is shown those, as if there were no others: not the rest of the surfaces,
    // not the content only the rest use. What nothing uses yet is shown to an admin who has a surface (it is any
    // admin's until a page uses it, `reach::Reach::of`), never to an editor.
    let theirs = |e: &Value| user.ends.as_ref().is_none_or(|mine| mine.iter().any(|m| e["name"] == m.as_str()));
    let alone = ends.iter().filter(|e| theirs(e)).count() == 1;
    let tree = !ends.is_empty();
    let reached: Vec<bool> = used.iter().map(|u| u.iter().zip(&ends).any(|(used, e)| *used && theirs(e))).collect();
    let unused_too = user.ends.as_ref().is_none_or(|mine| builds && !mine.is_empty());
    let reached: Vec<bool> = reached.into_iter().zip(&used).map(|(r, u)| r || (unused_too && !u.contains(&true))).collect();
    let collections: Vec<Value> = collections.into_iter().zip(&reached).filter(|(_, r)| user.ends.is_none() || **r).map(|(c, _)| c).collect();
    let used: Vec<Vec<bool>> = used.into_iter().zip(&reached).filter(|(_, r)| user.ends.is_none() || **r).map(|(u, _)| u).collect();
    let recognized = if tree { crate::recognize::recognized_ends(conn) } else { Default::default() };
    if tree {
        for (i, e) in ends.iter_mut().enumerate() {
            // What the surface uses is its content, or its configuration: what it is set up with (`config` on a
            // collection, as whoever built it said) and the people it has to look after. Those are one folder,
            // listed last, so that nobody takes a setting for content.
            let set_up: Vec<Value> = collections.iter().zip(&used).filter(|(c, u)| u[i] && c["config"] == true).map(|(c, _)| c.clone()).collect();
            let name = e["name"].as_str().unwrap_or_default().to_string();
            let key = format!("end_{name}");
            // Its accounts are its own (`people`): the site's while member login is on, another surface's when it
            // has people to look after, unless it takes another surface's accounts.
            let site = name.is_empty();
            // (The site's, and a system's one list, are at the foot of the nav instead.)
            let people = builds && !site && shared.is_none() && e["status"] != "deleting" && e["accounts"].is_null() && has_people(e, &texts[i]);
            let at_people = current == if site { "members".to_string() } else { format!("p:{name}") };
            // Its name, who may enter and its removal are a page of the same folder, for an admin: so every
            // surface has the folder for them.
            let at_basics = current == format!("a:{name}");
            // Its assistant's settings (the model's address, key and name) are a page of the folder too, right
            // below its people: an admin's, like the rest of what the surface runs on.
            let at_assistant = current == format!("ai:{name}");
            // It talks only to someone signed in at this 端 (`web::assistant`): an 端 nobody signs in to has no
            // use for one. Signing in is the system's one list, the site's member login, or the 端's own accounts.
            let signs_in = shared.is_some() || if site { members } else { people || !e["accounts"].is_null() };
            let in_config = at_people || at_basics || at_assistant || set_up.iter().any(|c| shown(c, current));
            if people || !set_up.is_empty() || builds {
                let mut items = set_up.clone();
                items.sort_by_key(|c| (c["position"].as_i64().unwrap_or(i64::MAX), c["name"].as_str().unwrap_or_default().to_string()));
                let (href, title) = if site { ("/admin/people".to_string(), json!("会员")) } else { (format!("/admin/e/{name}/people"), e["people_title"].clone()) };
                e["config"] = json!({
                    "basics": builds.then(|| json!({ "href": if site { "/admin/basics".to_string() } else { format!("/admin/e/{name}/basics") }, "here": at_basics })),
                    "items": items,
                    "people": people.then(|| json!({ "href": href, "here": at_people, "title": title })),
                    "assistant": (builds && e["status"] != "deleting" && (signs_in || at_assistant)).then(|| json!({ "href": if site { "/admin/assistant".to_string() } else { format!("/admin/e/{name}/assistant") }, "here": at_assistant })),
                    "open": in_config || user.prefs[format!("cfg_{name}")] == "open",
                    "pending": set_up.iter().any(|c| c["pending"] == true),
                });
            }
            // Another surface that came in as it was has its pictures here (the site's are at the foot, 网站图片).
            let at_pictures = current == format!("pictures:{name}");
            if !site && (recognized.contains(&name) || at_pictures) {
                e["pictures"] = json!(format!("/admin/pictures{}", content::query_string(&[("end", &name)])));
            }
            // Its content is the system's data, listed once under 数据 (below): an 端 is a door, and keeps here
            // only what it is set up with.
            e["open"] = json!(user.prefs[&key] == "open" || (alone && user.prefs[&key] != "closed") || in_config || at_pictures);
            e["fresh"] = json!(set_up.iter().map(|c| c["fresh"].as_i64().unwrap_or(0)).sum::<i64>());
            e["entries"] = json!([]);
        }
    }
    out["tree"] = json!(tree);
    // The system's data: every collection but what an 端 is set up with (its 配置), whichever 端 shows it, with
    // the tables of its own back end after them (`data`).
    let content: Vec<Value> = collections.iter().zip(&used).filter(|(c, u)| !(c["config"] == true && u.contains(&true))).map(|(c, _)| c.clone()).collect();
    out["entries"] = json!(nav_entries(&content, current));
    out["collections"] = json!(collections);
    // The list's heading, once there is more than one surface to choose between, or for whoever may make one:
    // the plus beside it opens the page that does (and the one beside the content's heading, a kind of content).
    let whole = user.ends.is_none();
    out["make"] = json!(whole && user.actor().can(crate::auth::Scope::Structure));
    out["many"] = json!(!alone && tree);
    out["data"] = json!(data_nav(sys, conn, user, current));
    // What the environment does by the clock is an admin's to see: all of it, or their surfaces' (`timers`).
    out["timers"] = json!(builds);
    ends.retain(|e| theirs(e));
    out["ends"] = json!(ends);
    if user.ends.is_some() {
        out["media"] = json!(false);
    }
    // The site's people are an admin's, and one with surfaces has them when the site is among those.
    if !builds || (shared.is_none() && user.ends.as_ref().is_some_and(|mine| !mine.iter().any(String::is_empty))) {
        out["members"] = json!(false);
    }
    out
}

/// The system's own tables its forms show (`appforms`), each with how many rows it has; a table its migrations have
/// not made yet is left out. `current` is `d:<table>` on a table's own page.
// ponytail: counts every shown table on every page of the back office; drop the counts if a table grows large.
fn data_nav(sys: &crate::System, conn: &Connection, user: &AdminUser, current: &str) -> Vec<Value> {
    // As `systems::reaches`, on the connection the page already holds: asking for another one could wait on it.
    let theirs = user.ends.as_ref().is_none_or(|mine| (sys.name == crate::systems::SITE && mine.iter().any(String::is_empty)) || {
        let all = crate::reach::surfaces(conn);
        mine.iter().any(|m| all.contains(m))
    });
    if !theirs {
        return vec![];
    }
    let forms = crate::appforms::forms(conn).unwrap_or_default();
    if forms.is_empty() {
        return vec![];
    }
    // Counted on the system's own database, whatever its kind: a server that does not answer holds up no page
    // for long, and its tables are listed without their counts.
    let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
    let mut app = sys.own_pool(conn, until).and_then(|pool| Ok((pool.take(Some(until))?, pool))).ok();
    let out = forms
        .iter()
        .map(|f| {
            let count = app.as_mut().and_then(|(a, _)| {
                a.stop_at(Some(until));
                crate::appforms::count(&mut **a, &f.table).ok()
            });
            let count = count.map(|(n, more)| if more { json!(format!("{n}+")) } else { json!(n) });
            json!({ "title": f.title, "href": format!("/admin/d/{}", f.table), "count": count, "here": current == format!("d:{}", f.table) })
        })
        .collect();
    if let Some((a, pool)) = app {
        pool.give(a);
    }
    out
}

/// Every surface as the admin shows it: `ends::list` plus where it opens in the workbench.
/// Only system `site` has the site itself among them.
pub(super) fn ends_of(sys: &crate::System, conn: &Connection, site_name: &str, at: &dyn Fn(&str) -> String) -> Vec<Value> {
    listed(conn, site_name, at, sys.name == crate::systems::SITE)
}

fn listed(conn: &Connection, site_name: &str, at: &dyn Fn(&str) -> String, root: bool) -> Vec<Value> {
    let Ok(Value::Array(list)) = crate::ends::list(conn, site_name, at, root) else { return vec![] };
    list.into_iter()
        .map(|mut e| {
            e["href"] = json!(match e["name"].as_str().unwrap_or_default() {
                "" => "/admin".to_string(),
                name => format!("/admin?p=/{name}/"),
            });
            e
        })
        .collect()
}

/// How often a timer or a routine runs, as the Timers page says it.
fn often(timer: &Value) -> String {
    let every = timer["every_minutes"].as_i64().unwrap_or_default();
    let Some(at) = timer["at"].as_str() else { return format!("每 {every} 分钟一次") };
    let tz = timer["tz_offset_minutes"].as_i64().unwrap_or_default();
    let zone = format!("UTC{}{}{}", if tz < 0 { '-' } else { '+' }, tz.abs() / 60, if tz % 60 == 0 { String::new() } else { format!(":{:02}", tz.abs() % 60) });
    if let Some(day) = timer["weekday"].as_u64().and_then(|w| ["一", "二", "三", "四", "五", "六", "日"].get(w as usize - 1)) {
        return format!("每周{day} {at}（{zone}）");
    }
    match every / 1440 {
        1 => format!("每天 {at}（{zone}）"),
        days => format!("每 {days} 天 {at}（{zone}）"),
    }
}

/// How a routine's run went, in words.
fn run_status(status: &str) -> &'static str {
    match status {
        "ok" => "做完了",
        "failed" => "出错了",
        "unfinished" => "没做完",
        "no_model" => "没有模型",
        "no_admin" => "设它的管理员不在了",
        _ => "正在跑",
    }
}

/// `GET /admin/env`: the page that listed everything at once is gone. Each surface's name and door are in its
/// own Setup folder, making one is the plus beside the list, and the timers have a page: the old address opens
/// the back office's first page.
pub async fn env() -> Redirect {
    Redirect::to("/admin")
}

/// An admin's page, or 404: what the environment does by the clock is not an editor's.
fn admins_only(user: &AdminUser) -> Result<(), Out> {
    match user.role == "builder" {
        true => Ok(()),
        false => Err(Out::Fail(StatusCode::NOT_FOUND, "没有这个页面。".into())),
    }
}

/// `GET /admin/timers`: what the environment does by the clock: the functions it calls, the routines the
/// assistant carries out, and how the last runs went. An admin with surfaces of their own is shown the timers
/// whose function is in one of their surfaces' folders, and the routines that run as them.
pub async fn timers(app: Office, Extension(user): Extension<AdminUser>) -> Response {
    content::blocking(move || {
        admins_only(&user)?;
        let (timers, routines, runs) = {
            let conn = app.sys.conn();
            let reach = crate::reach::Reach::of(&conn, &user.actor());
            let mut timers = crate::timers::list(&conn).map_err(content::internal)?;
            let mut routines = crate::routines::list(&conn).map_err(content::internal)?;
            let mut runs = crate::routines::runs(&conn, None, 20).map_err(content::internal)?;
            if let Some(reach) = &reach {
                if let Some(list) = timers.as_array_mut() {
                    list.retain(|t| t["path"].as_str().is_some_and(|p| reach.file(p)));
                }
                if let Some(list) = routines.as_array_mut() {
                    list.retain(|r| r["by"] == user.email.as_str());
                }
                runs.retain(|run| routines.as_array().is_some_and(|mine| mine.iter().any(|r| r["name"] == run["name"])));
            }
            for t in timers.as_array_mut().into_iter().flatten() {
                t["often"] = json!(often(t));
            }
            for r in routines.as_array_mut().into_iter().flatten() {
                r["often"] = json!(often(r));
            }
            for r in &mut runs {
                r["status_label"] = json!(run_status(r["status"].as_str().unwrap_or_default()));
            }
            (timers, routines, runs)
        };
        Ok(Out::Page(StatusCode::OK, "timers.html", content::shell(&app, &user, "timers", json!({ "timers": timers, "routines": routines, "routine_runs": runs }))))
    })
    .await
}

#[derive(Deserialize)]
pub struct FitQuery {
    #[serde(default)]
    end: String,
}

/// `GET /admin/env/fit?end=<name>`: whether a surface works as it stands in the drafts (empty name: the site itself).
/// `GET /admin/env/routine/<id>`: what one run of a routine did, step by step.
pub async fn routine_run(app: Office, Extension(user): Extension<AdminUser>, axum::extract::Path(id): axum::extract::Path<i64>) -> Response {
    content::blocking(move || {
        admins_only(&user)?;
        let found = crate::routines::runs(&app.sys.conn(), None, 200).map_err(content::internal)?.into_iter().find(|r| r["id"] == id);
        // A run of a routine that is not theirs is answered as one that is not there.
        let found = found.filter(|run| {
            let conn = app.sys.conn();
            user.whole() || crate::routines::load(&conn, true).iter().chain(&crate::routines::load(&conn, false)).any(|r| r.by == user.email && run["name"] == r.name.as_str())
        });
        let mut run = found.ok_or_else(|| Out::Fail(StatusCode::NOT_FOUND, format!("没有编号为 {id} 的例行任务运行记录（每个例行任务只留最近 20 次）。")))?;
        run["status_label"] = json!(run_status(run["status"].as_str().unwrap_or_default()));
        Ok(Out::Page(StatusCode::OK, "routine_run.html", content::shell(&app, &user, "timers", json!({ "run": run }))))
    })
    .await
}

pub async fn fit(app: Office, Extension(user): Extension<AdminUser>, Query(q): Query<FitQuery>) -> Response {
    content::blocking(move || {
        let check = content::tool(&app, &user, "check_end", json!({ "end": q.end })).map_err(|e| Out::Fail(StatusCode::NOT_FOUND, e))?;
        Ok(fit_page(&app, &user, q.end.trim(), Value::Null, check))
    })
    .await
}

/// `POST /admin/env/wrap` (multipart: `csrf`, `file`, `end`, `title`, `replace`): a project the builder already
/// has is brought into a surface; the answer is how it fits. The same tool and scope check as `wrap_project`.
pub async fn wrap(app: Office, Extension(user): Extension<AdminUser>, req: Request) -> Response {
    let posted = match content::checked(&user, req).await {
        Ok(p) => p,
        Err(o) => return o.into_response(),
    };
    content::blocking(move || {
        use base64::Engine;
        // Sent in parts by the page before (`upload_start`), or, without its script, in this form.
        let upload = posted.one("upload").trim().to_string();
        let zip = match posted.files.iter().find(|(input, _, bytes)| input == "file" && !bytes.is_empty()) {
            _ if !upload.is_empty() => String::new(),
            Some((_, _, bytes)) => base64::engine::general_purpose::STANDARD.encode(bytes),
            None => return Err(Out::Fail(StatusCode::BAD_REQUEST, "请选择项目的 zip 压缩包。".into())),
        };
        let (end, title) = (posted.one("end").trim().to_string(), posted.one("title").trim());
        let args = json!({
            "end": end, "title": if title.is_empty() { Value::Null } else { json!(title) }, "replace": posted.one("replace") == "1",
            "zip_base64": zip, "upload": upload, "note": "在后台把现成的项目包进来",
        });
        let report = content::tool(&app, &user, "wrap_project", args).map_err(|e| Out::Fail(StatusCode::BAD_REQUEST, e))?;
        let check = report["check"].clone();
        Ok(fit_page(&app, &user, &end, report, check))
    })
    .await
}

#[derive(Deserialize)]
pub struct StartForm {
    #[serde(default)]
    csrf: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    name: String,
}

/// The CSRF token a piece of an upload carries: in a header, its body being the bytes.
fn csrf_header(user: &AdminUser, headers: &HeaderMap) -> Option<Response> {
    let token = headers.get("x-csrf-token").and_then(|v| v.to_str().ok()).unwrap_or_default();
    session::check_csrf(user, token).err().map(|s| crate::api::error_response(s, content::CSRF_FAIL.into()))
}

/// A project's zip comes in only from who may wrap it (`wrap_project` asks for `structure`): before a byte of it.
fn may_wrap(user: &AdminUser) -> Option<Response> {
    let no = format!("“{}”没有权限包进项目：需要 structure 权限（管理员才有）。", user.email);
    (!user.actor().can(crate::auth::Scope::Structure)).then(|| crate::api::error_response(StatusCode::FORBIDDEN, no))
}

/// `POST /admin/env/uploads` (`csrf`, `size`, `name`): the page starts sending a project's zip in parts
/// (`blobs::start`), as the API does (`/api/v1/uploads`); it then wraps it with `upload` in place of `file`.
pub async fn upload_start(app: Office, Extension(user): Extension<AdminUser>, Form(f): Form<StartForm>) -> Response {
    if let Err(s) = session::check_csrf(&user, &f.csrf) {
        return crate::api::error_response(s, content::CSRF_FAIL.into());
    }
    if let Some(r) = may_wrap(&user) {
        return r;
    }
    let sys = app.sys.clone();
    match tokio::task::spawn_blocking(move || crate::blobs::start(&sys, &user.actor().name, f.size, &f.name)).await.unwrap_or_else(|e| Err(e.to_string())) {
        Ok(id) => axum::Json(json!({ "ok": true, "id": id, "part": crate::blobs::PART })).into_response(),
        Err(e) => crate::api::error_response(StatusCode::BAD_REQUEST, e),
    }
}

#[derive(Deserialize)]
pub struct At {
    #[serde(default)]
    at: u64,
}

/// `PUT /admin/env/uploads/{id}?at=<offset>`: the next part, as the raw body.
pub async fn upload_part(app: Office, Extension(user): Extension<AdminUser>, axum::extract::Path(id): axum::extract::Path<String>, Query(q): Query<At>, headers: HeaderMap, body: axum::body::Body) -> Response {
    if let Some(r) = csrf_header(&user, &headers).or_else(|| may_wrap(&user)) {
        return r;
    }
    crate::api::appended(crate::blobs::append(app.sys.clone(), user.actor().name, id, q.at, body).await)
}

/// `GET /admin/env/uploads/{id}`: how many bytes of it are here, of how many.
pub async fn upload_length(app: Office, Extension(user): Extension<AdminUser>, axum::extract::Path(id): axum::extract::Path<String>) -> Response {
    if let Some(r) = may_wrap(&user) {
        return r;
    }
    match crate::blobs::status(&app.sys, &user.actor().name, &id) {
        Ok((up, len, _)) => axum::Json(json!({ "ok": true, "length": len, "size": up.size, "name": up.name })).into_response(),
        Err(e) => crate::api::error_response(StatusCode::NOT_FOUND, e),
    }
}

/// The page that says how a surface fits: what a hand-over did (`report`, when it just happened) and what is still
/// missing (`check`). Without a hand-over it says what recognizing behind the last one is doing, or how it ended.
fn fit_page(app: &Office, user: &AdminUser, end: &str, report: Value, check: Value) -> Out {
    let this = {
        let conn = app.sys.conn();
        ends_of(&app.sys, &conn, &app.name(&conn, true), &|n| crate::ends::url(app, n)).into_iter().find(|e| e["name"] == end).unwrap_or(Value::Null)
    };
    let mut seen = {
        let conn = app.sys.read();
        match (&report, crate::recognize::state(&app.sys, &conn, end).0) {
            (Value::Null, Value::Null) => crate::recognize::last_run(&app.sys, &conn, end),
            (Value::Null, going) => json!({ "finished": false, "pages": going["pages"] }),
            _ => report["recognized"].clone(),
        }
    };
    // A form whose address is answered now keeps what is sent: said so, with the way to its rows. Answered is what
    // a visitor gets: a published route at its address runs its table's function (`inbox::open`, a page of the
    // published site still has the form). Which table each form has is read from the lens as it is now (a run
    // recorded before may not say).
    if let Some(forms) = seen.get_mut("forms") {
        let conn = app.sys.read();
        let lens = crate::site::file(&conn, crate::site::Mode::Preview, crate::recognize::LENS).ok().flatten().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
        let routes = app.sys.routes(&conn);
        crate::inbox::told(forms, &lens);
        for f in forms.as_array_mut().into_iter().flatten() {
            if let (Some(t), Some(to)) = (f["table"].as_str().map(str::to_string), f["to"].as_str().map(str::to_string)) {
                f["live"] = json!(crate::appdata::find(&routes, "POST", &to).is_some_and(|(r, _)| r.func == t));
            }
        }
    }
    let ctx = json!({ "end": this, "report": report, "check": check, "seen": seen });
    Out::Page(StatusCode::OK, "fit.html", content::shell(app, user, &format!("a:{end}"), ctx))
}

#[derive(Deserialize)]
pub struct PrefsForm {
    #[serde(default)]
    csrf: String,
    #[serde(default)]
    nav: String,
    #[serde(default)]
    chat: String,
    /// A surface in the nav (empty: the site itself) and whether it is left `open` or `closed`.
    #[serde(default)]
    end: String,
    #[serde(default)]
    fold: String,
    /// `cfg`: the fold is that surface's Configuration folder, not the surface.
    #[serde(default)]
    part: String,
    /// Whom the preview of this system is seen as: `all` for the stand-in with every role, `tag:<role>` for one
    /// role, a member's id, or `out` for nobody signed in (the sign-in itself).
    #[serde(default, rename = "as")]
    seen_as: String,
}

/// The chat's sizes: the left panel, the bar at the bottom of the work area, the round button.
pub const CHAT_MODES: [&str; 3] = ["docked", "floating", "mini"];

/// The path to go back to: the `Referer` when it is one of our own `/admin` pages, else `/admin`.
pub(super) fn back_to(origin: &str, headers: &HeaderMap) -> String {
    headers
        .get(header::REFERER)
        .and_then(|v| v.to_str().ok())
        .and_then(|r| r.strip_prefix(origin))
        .filter(|p| *p == "/admin" || p.starts_with("/admin/") || p.starts_with("/admin?"))
        .unwrap_or("/admin")
        .to_string()
}

pub async fn prefs(app: Office, Extension(user): Extension<AdminUser>, Extension(addr): Extension<super::address::Address>, headers: HeaderMap, Form(f): Form<PrefsForm>) -> Response {
    if let Err(s) = session::check_csrf(&user, &f.csrf) {
        return (s, "表单已失效，请刷新页面后再试。").into_response();
    }
    let folds = !f.fold.is_empty();
    let (key, value) = match (f.nav.as_str(), f.chat.as_str(), f.fold.as_str()) {
        ("collapsed" | "open", "", "") => ("nav".to_string(), f.nav),
        ("", c, "") if CHAT_MODES.contains(&c) => ("chat".to_string(), f.chat),
        ("", "", "open" | "closed") => (format!("{}_{}", if f.part == "cfg" { "cfg" } else { "end" }, f.end), f.fold),
        ("", "", "") if f.seen_as == "all" || f.seen_as == super::site::OUT || f.seen_as.starts_with("tag:") || f.seen_as.parse::<i64>().is_ok() => (format!("as_{}", app.sys.name), f.seen_as.clone()),
        _ => return (StatusCode::BAD_REQUEST, "导航只能收起（collapsed）或展开（open）；对话只能是 docked、floating 或 mini。").into_response(),
    };
    let a = app.clone();
    let saved = tokio::task::spawn_blocking(move || {
        let conn = a.sys.conn();
        // Only a surface there is (drafted or live) is remembered, so the preferences hold no names made up.
        if folds && !f.end.is_empty() && ![true, false].iter().any(|draft| crate::ends::load(&conn, *draft).iter().any(|e| e.name == f.end)) {
            return Err((StatusCode::BAD_REQUEST, "没有这个端。".to_string()));
        }
        // Nor one that is not theirs: the same answer, so that asking tells nothing.
        if folds && crate::reach::Reach::of(&conn, &user.actor()).is_some_and(|reach| !reach.end(&f.end)) {
            return Err((StatusCode::BAD_REQUEST, "没有这个端。".to_string()));
        }
        // A role to preview as is one this system's 端 name.
        if let Some(tag) = f.seen_as.strip_prefix("tag:") {
            if !super::site::roles(&conn).iter().any(|t| t == tag) {
                return Err((StatusCode::BAD_REQUEST, "这个系统里没有这个角色。".to_string()));
            }
        }
        // A person to preview as is one of this system's, and of a surface of theirs.
        if let Ok(id) = f.seen_as.parse::<i64>() {
            let reach = crate::reach::Reach::of(&conn, &user.actor());
            if crate::members::by_id(&conn, id).is_none_or(|m| reach.is_some_and(|r| !r.end(&m.surface))) {
                return Err((StatusCode::BAD_REQUEST, "这个系统里没有这个人。".to_string()));
            }
        }
        drop(conn);
        session::set_pref(&a.ledger().conn(), &user.token_hash, &key, &value).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))
    })
    .await
    .unwrap_or_else(|e| Err((StatusCode::INTERNAL_SERVER_ERROR, format!("服务器内部错误：{e}"))));
    match saved {
        // A post from the script gets no page back: it only saved a choice.
        Ok(()) if headers.get("x-hc-fetch").is_some_and(|v| v == "1") => StatusCode::NO_CONTENT.into_response(),
        Ok(()) => Redirect::to(&back_to(&addr.here, &headers)).into_response(),
        Err(e) => e.into_response(),
    }
}

// ---- publish review ----

const PUBLISH_NOTE: &str = "后台发布";
const RESTORE_NOTE: &str = "后台恢复历史版本";
const UNSET: &str = "未填";

fn kind_label(kind: &str) -> &'static str {
    match kind {
        "created" => "新建",
        "deleted" => "删除",
        _ => "修改",
    }
}

/// A definition key as people say it.
fn key_label(key: &str) -> &str {
    match key {
        "title" => "标题",
        "fields" => "字段",
        "public_read" | "read" => "谁能看",
        "create" => "谁能提交",
        "single" => "单条",
        "columns" => "列",
        "filters" => "筛选",
        "sort" => "排序",
        "actions" => "操作",
        "collection" => "集合",
        k => k,
    }
}

/// One line, at most 60 characters; "not filled in" (in Chinese) when empty.
fn line(s: &str) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    match s.chars().count() {
        0 => UNSET.into(),
        n if n > 60 => format!("{}…", s.chars().take(60).collect::<String>()),
        _ => s,
    }
}

/// Where a pending change sits, and old against new for each field it changes. Anything that cannot be read
/// any more (a collection gone meanwhile) falls back to the pending entry's own title.
fn describe(app: &Office, p: &Value, target: &Target) -> (Vec<String>, Vec<Value>, Option<String>) {
    let title = p["title"].as_str().unwrap_or_default().to_string();
    let changed = p["kind"] == "changed";
    match target {
        Target::Record(id) => {
            let found = content::load(app, *id).ok().and_then(|row| {
                let def = content::collection(app, &row.collection).ok()?;
                let (current, live) = content::docs(app, &def, &row).ok()?;
                Some((row.draft.is_some(), def, current, live))
            });
            let Some((has_draft, def, current, live)) = found else { return (vec![title], vec![], None) };
            let mut pairs = vec![];
            if let (true, true, Some(live)) = (changed, has_draft, &live) {
                for f in def.fields.iter().filter(|f| live[&f.name] != current[&f.name]) {
                    let (old, new) = (content::show(f, &live[&f.name]), content::show(f, &current[&f.name]));
                    pairs.push(json!({ "field": f.title, "old": if old.is_empty() { UNSET.into() } else { old }, "new": if new.is_empty() { UNSET.into() } else { new } }));
                }
            }
            (vec![def.title.clone(), content::record_title(&def, &current, *id)], pairs, None)
        }
        Target::Notes => {
            let texts: Option<(Option<String>, Option<String>)> = app.sys.conn().query_row("SELECT published, draft FROM notes WHERE id = 1", [], |r| Ok((r.get(0)?, r.get(1)?))).ok();
            let text = |j: Option<String>| j.and_then(|j| serde_json::from_str::<String>(&j).ok()).unwrap_or_default();
            let (old, new) = texts.map(|(o, n)| (text(o), text(n))).unwrap_or_default();
            // A first version has nothing to strike through.
            let old = changed.then(|| line(&old));
            (vec![title], vec![json!({ "field": "内容", "old": old, "new": line(&new) })], None)
        }
        Target::Collection(_) | Target::View(_) => {
            let what = if matches!(target, Target::Collection(_)) { "集合" } else { "界面" };
            let keys: Vec<&str> = p["fields"].as_array().into_iter().flatten().filter_map(Value::as_str).map(key_label).collect();
            let summary = (changed && !keys.is_empty()).then(|| format!("改了{}", keys.join("、")));
            (vec![what.to_string(), title], vec![], summary)
        }
        Target::Setting(key) if key == "member_login" || key == "member_signup" => {
            let on = |v: Value| if v == json!(true) { "开" } else { "关" };
            let conn = app.sys.conn();
            let (old, new) = (on(crate::changes::setting(&conn, key, false)), on(crate::changes::setting(&conn, key, true)));
            (vec!["设置".into(), title], vec![json!({ "field": "状态", "old": changed.then_some(old), "new": new })], None)
        }
        // The import map and script origins decide what code the live site runs: the reviewer sees every entry that
        // changes, each in full, never a cut-off dump that padding could push the dangerous line out of.
        Target::Setting(key) => {
            let conn = app.sys.conn();
            let (old, new) = (crate::changes::setting(&conn, key, false), crate::changes::setting(&conn, key, true));
            (vec!["设置".into(), title], setting_pairs(key, &old, &new), None)
        }
        // Path and line counts only: a file can be a megabyte long.
        Target::File(path) => {
            let n = |i: usize| p["lines"][i].as_i64().unwrap_or_default();
            let (old, new) = (n(0), n(1));
            let summary = match p["kind"].as_str() {
                _ if p["lines"].is_null() => "二进制文件".to_string(),
                Some("created") => format!("共 {new} 行"),
                Some("deleted") => format!("原有 {old} 行"),
                _ if new == old => format!("{old} 行，行数不变"),
                _ => format!("{old} 行 → {new} 行（{:+}）", new - old),
            };
            (vec!["站点文件".into(), path.clone()], vec![], Some(summary))
        }
    }
}

/// The scopes the actor lacks to publish this target, for the "needs" line.
fn missing_scopes(actor: &crate::auth::Actor, target: &Target) -> String {
    let need = [changes::own_scope(target), Scope::Publish];
    need.iter()
        .filter(|s| !actor.can(**s))
        .filter_map(|s| serde_json::to_value(s).ok()?.as_str().map(String::from))
        .collect::<Vec<_>>()
        .join(" 和 ")
}

/// The review: every pending change, a box for each one the admin may publish, and the dry run of the default
/// release (everything they may publish). `checked` is what a refused form had ticked; `None` ticks all.
fn publish_page(app: &Office, user: &AdminUser, checked: Option<&[String]>, note: &str, error: Option<String>) -> Result<Out, Out> {
    let actor = user.actor();
    let pending = content::tool(app, user, "list_pending", json!({ "limit": PENDING_SHOWN })).map_err(content::internal)?;
    let checked: Option<std::collections::HashSet<&str>> = checked.map(|c| c.iter().map(String::as_str).collect());
    // The newest change to each draft, which its row offers to take back (the server checks it when asked).
    let newest = {
        let conn = app.sys.conn();
        crate::hand::count(&conn).and_then(|_| crate::hand::newest(&conn)).map_err(content::internal)?
    };
    // What each migration that waits would do to the system's own data as it is now, in words: a reviewer reads
    // that, not SQL.
    // ponytail: the migrations are tried here and again by the dry run below; try them once if they get slow.
    // The reader goes back before the try: a server that holds the table keeps the try waiting ten seconds and
    // more, and where there is one reader (one core) every page and read of the system would wait behind it; where
    // there is none it is the writer.
    let drafted = crate::appdata::drafted(&app.sys.read(), crate::site::Mode::Preview);
    let foreseen = drafted.and_then(|d| crate::appdata::foreseen_of(d, &app.sys.home, &app.sys.name)).unwrap_or_default();
    let mut items = vec![];
    let mut publishable = vec![];
    for p in pending["items"].as_array().into_iter().flatten() {
        let name = p["target"].as_str().unwrap_or_default();
        let Ok(target) = Target::parse(name) else { continue };
        let can = changes::may_publish(&actor, &target);
        let (crumb, pairs, summary) = describe(app, p, &target);
        let entry = newest.get(name).filter(|_| actor.can(changes::own_scope(&target)));
        let migration = match &target {
            Target::File(path) => path.strip_prefix(crate::appdata::MIGRATIONS).and_then(|file| foreseen.iter().find(|c| c.name == file)),
            _ => None,
        };
        // A picture is seen, as it is live beside as it will be.
        let picture = match &target {
            Target::File(path) if picture_file(path) => {
                let at = |live: &str| format!("/admin/publish/picture{}", content::query_string(&[("path", path), ("live", live)]));
                // A held-back picture is not sent (`publish_picture`), so not asked for: as it is live, or as it will be.
                let shown = |mode| !crate::site::held_back(&app.sys.read(), mode, path);
                let (old, new) = (p["kind"] != "created" && shown(crate::site::Mode::Live), p["kind"] != "deleted" && shown(crate::site::Mode::Preview));
                json!({ "old": old.then(|| at("1")), "new": new.then(|| at("")) })
            }
            _ => Value::Null,
        };
        // A file's change is discarded from here, one at a time; one the canvas made is taken back with its step.
        let discard = matches!(target, Target::File(_)) && entry.is_none() && actor.can(changes::own_scope(&target));
        items.push(json!({
            "target": name, "kind": p["kind"], "kind_label": kind_label(p["kind"].as_str().unwrap_or_default()),
            "did": migration.map(|c| &c.did), "loses": migration.is_some_and(|c| !c.lost.is_empty()), "untried": migration.is_some_and(|c| c.untried),
            "aside": migration.map(|_| crate::appdata::aside(&app.sys.home, &app.sys.name)),
            "crumb": crumb, "pairs": pairs, "summary": summary, "actor": p["actor"], "note": p["note"], "can": can,
            "checked": can && checked.as_ref().is_none_or(|c| c.contains(name)), "need": missing_scopes(&actor, &target),
            "entry": entry, "href": super::chat::place(&target), "picture": picture, "discard": discard, "held_back": p["held_back"] == true,
        }));
        if can {
            publishable.push(target);
        }
    }
    // Past what is listed, the rest goes live with what is ticked (`posted_targets`), and is checked with it.
    let rest = pending["total"].as_u64().unwrap_or(0).saturating_sub(pending["items"].as_array().map_or(0, Vec::len) as u64);
    // What is not listed is bound to what this page counted: the form sends its fingerprint back (`posted_targets`).
    let (mut rest_print, mut rest_kinds) = (String::new(), String::new());
    if rest > 0 {
        publishable = may_publish_all(app, &actor).map_err(content::internal)?;
        let listed: std::collections::HashSet<&str> = pending["items"].as_array().into_iter().flatten().filter_map(|p| p["target"].as_str()).collect();
        let unlisted: Vec<Target> = publishable.iter().filter(|t| !listed.contains(t.to_string().as_str())).cloned().collect();
        rest_print = changes::fingerprint(&app.sys.conn(), &unlisted).map_err(content::internal)?;
        let count = |kind: fn(&Target) -> bool| unlisted.iter().filter(|t| kind(t)).count();
        let (files, settings, records) = (count(|t| matches!(t, Target::File(_))), count(|t| matches!(t, Target::Setting(_))), count(|t| matches!(t, Target::Record(_))));
        rest_kinds = format!("它们在这里看不了；你能发布、会一起上线的有：文件 {files} 处，设置 {settings} 处，记录 {records} 处，其他 {} 处。", unlisted.len() - files - settings - records);
    }
    let check = if items.is_empty() {
        Value::Null
    } else if publishable.is_empty() {
        json!({ "ok": false, "problems": ["这些改动你都没有权限发布。"] })
    } else {
        match changes::dry_run_publish(&app.sys.conn(), &app.ledger().read(), &actor, Some(&publishable)) {
            Ok(_) => json!({ "ok": true }),
            Err(e) => {
                let rest = e.strip_prefix("发布被拦下，什么都没有上线。").unwrap_or(&e);
                json!({ "ok": false, "problems": rest.split('；').collect::<Vec<_>>() })
            }
        }
    };
    let status = if error.is_some() { StatusCode::BAD_REQUEST } else { StatusCode::OK };
    let can_publish = actor.can(crate::auth::Scope::Publish);
    let conn = app.sys.conn();
    // An admin with surfaces of their own sees the schedules they set and the requests wholly within reach.
    let reach = crate::reach::Reach::of(&conn, &actor);
    let schedules: Vec<Value> =
        crate::schedule::list(&conn).map_err(content::internal)?.into_iter().filter(|s| reach.is_none() || s["actor"] == actor.name.as_str()).collect();
    let requests: Vec<Value> = crate::requests::open(&conn)
        .map_err(content::internal)?
        .into_iter()
        .filter(|r| reach.as_ref().is_none_or(|reach| reach.request(&conn, &r.targets)))
        .map(|r| {
            let shown = crate::changes::describe(&conn, &r.targets);
            let mut v = json!(r);
            v["targets"] = json!(shown);
            v
        })
        .collect();
    // Rows another program wrote in the system's own database that are not on the site, and why (`owncoll::moved`).
    let (held, held_all) = crate::owncoll::moved::held(&conn).map_err(content::internal)?;
    // And why the last catch-up failed, while none has copied since: tried again as the page is looked at.
    let stuck = crate::owncoll::moved::stuck(&conn).map_err(content::internal)?;
    drop(conn);
    // What the page lists is looked at again (a held row whose reason went away here, with no change there since).
    if held_all > 0 || stuck.is_some() {
        app.sys.catch_up_soon();
    }
    let ctx = json!({ "items": items, "check": check, "publishable": publishable.len(), "note": note, "error": error,
        "schedules": schedules, "can_publish": can_publish, "requests": requests, "rest": rest, "rest_print": rest_print, "rest_kinds": rest_kinds,
        "held_more": held_all - held.len() as i64, "held": held, "stuck": stuck });
    Ok(Out::Page(status, "publish.html", content::shell(app, user, "publish", ctx)))
}

/// Changes listed on the review at once; the rest are counted, and go live with what is ticked.
const PENDING_SHOWN: usize = 500;

/// Every change waiting that `actor` may publish, within their reach.
fn may_publish_all(app: &Office, actor: &crate::auth::Actor) -> Result<Vec<Target>, String> {
    let conn = app.sys.conn();
    let mut all = changes::pending_targets(&conn)?;
    if let Some(reach) = crate::reach::Reach::of(&conn, actor) {
        all.retain(|t| reach.target(&conn, t));
    }
    Ok(all.into_iter().filter(|t| changes::may_publish(actor, t)).collect())
}

/// What a review form asks to publish: the ticked changes, and, when it listed only some (`rest`), every change
/// the admin may publish that it did not list (`shown`).
fn posted_targets(app: &Office, user: &AdminUser, posted: &content::Posted) -> Result<Vec<String>, Out> {
    let mut targets = posted.fields.get("target").cloned().unwrap_or_default();
    if posted.one("rest") == "1" {
        let shown: std::collections::HashSet<&String> = posted.fields.get("shown").into_iter().flatten().collect();
        let mut rest = may_publish_all(app, &user.actor()).map_err(content::internal)?;
        rest.retain(|t| !shown.contains(&t.to_string()));
        // The page counted and checked what it did not list; anything drafted, drafted again or discarded since
        // was not, so nothing goes live.
        if changes::fingerprint(&app.sys.conn(), &rest).map_err(content::internal)? != posted.one("rest_print") {
            let changed = "没有列在这里的改动在这一页打开以后变了：什么都没有发布，请再看一遍。";
            return Err(publish_page(app, user, Some(&targets), &posted.note(PUBLISH_NOTE), Some(changed.into())).unwrap_or_else(|o| o));
        }
        targets.extend(rest.iter().map(Target::to_string));
    }
    Ok(targets)
}

/// A human name for a version: its document's title, else what it is.
fn version_title(target: &Target, doc: &Value) -> String {
    let named = || ["title", "name"].iter().find_map(|k| doc.get(*k).and_then(Value::as_str)).filter(|s| !s.is_empty()).map(String::from);
    match target {
        Target::Notes => "站点说明".into(),
        Target::Record(id) => named().unwrap_or_else(|| format!("记录 {id}")),
        Target::Collection(n) | Target::View(n) => named().unwrap_or_else(|| n.clone()),
        Target::File(p) => p.clone(),
        Target::Setting(k) => crate::changes::setting_title(k).into(),
    }
}

/// Versions shown per release; a definition change can rewrite thousands of records in one.
const VERSIONS_SHOWN: i64 = 20;
const RELEASES_SHOWN: i64 = 50;

/// Releases newest first (the latest 50, or just `only`), each with its versions.
// ponytail: the latest 50 releases, no paging; add `?before=<id>` when history grows long.
fn releases(conn: &Connection, actor: &crate::auth::Actor, only: Option<i64>) -> crate::db::Result<Vec<Value>> {
    // Visitor and member submissions are history too (versions keep them) but not releases a person made.
    let mut stmt = conn.prepare(
        "SELECT id, actor, note, created_at FROM releases WHERE (?1 IS NULL OR id = ?1) AND actor != '访客' AND actor NOT LIKE 'member:%' AND actor NOT LIKE 'public:%' AND actor NOT LIKE 'fn:%' ORDER BY id DESC LIMIT ?2",
    )?;
    // An admin with surfaces of their own sees the releases that changed nothing else: theirs are picked out of
    // all of them first, and the newest fifty of those shown, so that none of theirs goes missing behind others'.
    let reach = crate::reach::Reach::of(conn, actor);
    let read = if reach.is_some() { i64::MAX } else { RELEASES_SHOWN };
    let heads: Vec<(i64, String, String, String)> =
        stmt.query_map(crate::db::params![only, read], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<crate::db::Result<_>>()?;
    let heads: Vec<_> = heads.into_iter().filter(|(id, ..)| reach.as_ref().is_none_or(|r| r.release(conn, *id))).take(RELEASES_SHOWN as usize).collect();
    let mut versions = conn.prepare("SELECT id, target, doc, prev, actor, note FROM versions WHERE release_id = ?1 ORDER BY id LIMIT ?2")?;
    let mut out = vec![];
    for (id, who, note, at) in heads {
        let total: i64 = conn.query_row("SELECT count(*) FROM versions WHERE release_id = ?1", [id], |r| r.get(0))?;
        let parse = |j: &Option<String>| j.as_deref().and_then(|j| serde_json::from_str::<Value>(j).ok());
        let items: Vec<Value> = versions
            .query_map(crate::db::params![id, VERSIONS_SHOWN], |r| {
                let (target, doc, prev): (String, Option<String>, Option<String>) = (r.get(1)?, r.get(2)?, r.get(3)?);
                let Ok(t) = Target::parse(&target) else { return Ok(None) };
                let shown = parse(&doc).or_else(|| parse(&prev)).unwrap_or(Value::Null);
                let kind = if doc.is_none() { "deleted" } else if prev.is_none() { "created" } else { "changed" };
                let can_restore = doc.is_some() && actor.can(Scope::Write) && actor.can(changes::own_scope(&t));
                Ok(Some(json!({ "id": r.get::<_, i64>(0)?, "target": target, "title": version_title(&t, &shown), "kind_label": kind_label(kind),
                    "actor": r.get::<_, String>(4)?, "note": r.get::<_, String>(5)?, "can_restore": can_restore })))
            })?
            .filter_map(Result::transpose)
            .collect::<crate::db::Result<_>>()?;
        out.push(json!({ "id": id, "actor": who, "note": note, "at": at, "versions": items, "more": (total - VERSIONS_SHOWN).max(0) }));
    }
    Ok(out)
}

fn releases_page(app: &Office, user: &AdminUser, restored: bool, error: Option<String>) -> Result<Out, Out> {
    let list = releases(&app.sys.conn(), &user.actor(), None).map_err(|e| content::internal(format!("读取发布记录失败：{e}")))?;
    let status = if error.is_some() { StatusCode::BAD_REQUEST } else { StatusCode::OK };
    let ctx = json!({ "releases": list, "restored": restored, "error": error, "restore_note": RESTORE_NOTE });
    Ok(Out::Page(status, "releases.html", content::shell(app, user, "releases", ctx)))
}

/// A picture file of the site that the review shows: a binary whose extension names an image format, not the
/// server's own.
fn picture_file(path: &str) -> bool {
    let ext = path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    crate::site::is_binary(path) && image::ImageFormat::from_extension(&ext).is_some() && !crate::canvas::server_file(path)
}

/// `GET /admin/publish/picture?path=…&live=1`: a picture as it is live (`live`) or as its draft has it, for the
/// review to show the two side by side. Pictures only, within the person's surfaces.
pub async fn publish_picture(app: Office, Extension(user): Extension<AdminUser>, Query(q): Query<Vec<(String, String)>>) -> Response {
    let got = tokio::task::spawn_blocking(move || {
        let path = content::param(&q, "path").to_string();
        let mode = if content::param(&q, "live") == "1" { crate::site::Mode::Live } else { crate::site::Mode::Preview };
        let conn = app.sys.read();
        // A file held back from visitors (`site::held_list`) is not shown here either, live or as it will be.
        if !picture_file(&path) || crate::reach::Reach::of(&conn, &user.actor()).is_some_and(|r| !r.file(&path)) || crate::site::held_back(&conn, mode, &path) {
            return Ok(None);
        }
        crate::site::bytes(&conn, &app.sys.site_files(), mode, &path).map(|b| b.map(|b| (crate::site::content_type(&path), b)))
    })
    .await;
    match got {
        Ok(Ok(Some((kind, bytes)))) => ([(header::CONTENT_TYPE, kind), (header::CACHE_CONTROL, "no-store"), (header::X_CONTENT_TYPE_OPTIONS, "nosniff")], bytes).into_response(),
        Ok(Ok(None)) => (StatusCode::NOT_FOUND, "没有这张图片。").into_response(),
        Ok(Err(e)) => content::internal(e).into_response(),
        Err(e) => content::internal(format!("服务器内部错误：{e}")).into_response(),
    }
}

/// `POST /admin/publish/discard`: one file's change (`discard`, a target) discarded, from the review. A new
/// picture stays while a page's draft still shows it: that page's change goes first.
pub async fn publish_discard(app: Office, Extension(user): Extension<AdminUser>, req: Request) -> Response {
    let posted = match content::checked(&user, req).await {
        Ok(p) => p,
        Err(o) => return o.into_response(),
    };
    content::blocking(move || {
        let target = posted.one("discard").to_string();
        let Ok(Target::File(path)) = Target::parse(&target) else {
            return publish_page(&app, &user, None, PUBLISH_NOTE, Some("这里只能丢弃站点文件的改动。".into()));
        };
        // The writer is let go before the review below takes it again.
        let shown = shown_by_draft(&app.sys.conn(), &path).map_err(content::internal)?;
        if let Some(page) = shown {
            return publish_page(&app, &user, None, PUBLISH_NOTE, Some(format!("“{page}”的改动还用着“{path}”：先丢弃那个页面的改动。")));
        }
        match content::tool(&app, &user, "discard_draft", json!({ "target": target })) {
            Ok(_) => Ok(Out::Go("/admin/publish".into())),
            Err(e) => publish_page(&app, &user, None, PUBLISH_NOTE, Some(e)),
        }
    })
    .await
}

/// A page whose draft names the picture at `path` when that picture is new (never published): discarding the
/// picture first would leave the page showing nothing.
fn shown_by_draft(conn: &Connection, path: &str) -> Result<Option<String>, String> {
    if !picture_file(path) || crate::site::stored(conn, crate::site::Mode::Live, path)?.is_some() {
        return Ok(None);
    }
    let name = path.rsplit('/').next().unwrap_or(path);
    let mut q = conn.prepare("SELECT path FROM site_files WHERE draft IS NOT NULL AND NOT draft_deleted").map_err(|e| e.to_string())?;
    let pages: Vec<String> = q.query_map([], |r| r.get(0)).map_err(|e| e.to_string())?.filter_map(Result::ok).filter(|p: &String| crate::canvas::page_template(p)).collect();
    for page in pages {
        if crate::site::file(conn, crate::site::Mode::Preview, &page)?.is_some_and(|html| html.contains(name)) {
            return Ok(Some(page));
        }
    }
    Ok(None)
}

pub async fn publish_review(app: Office, Extension(user): Extension<AdminUser>, Query(q): Query<Vec<(String, String)>>) -> Response {
    let done = q.iter().find(|(k, _)| k == "done").and_then(|(_, v)| v.parse::<i64>().ok());
    content::blocking(move || match done {
        None => publish_page(&app, &user, None, PUBLISH_NOTE, None),
        Some(id) => {
            let list = releases(&app.sys.conn(), &user.actor(), Some(id)).map_err(|e| content::internal(format!("读取发布记录失败：{e}")))?;
            let release = list.into_iter().next().ok_or_else(|| Out::Fail(StatusCode::NOT_FOUND, format!("没有编号为 {id} 的发布记录。")))?;
            Ok(Out::Page(StatusCode::OK, "publish.html", content::shell(&app, &user, "publish", json!({ "done": release }))))
        }
    })
    .await
}

pub async fn publish(app: Office, Extension(user): Extension<AdminUser>, req: Request) -> Response {
    let posted = match content::checked(&user, req).await {
        Ok(p) => p,
        Err(o) => return o.into_response(),
    };
    content::blocking(move || {
        // A time typed into the form means "then", whichever button sent it: Enter in the time field takes the
        // form's first button, which is this one.
        if !posted.one("at").trim().is_empty() {
            return schedule_blocking(&app, &user, &posted);
        }
        let targets = posted_targets(&app, &user, &posted)?;
        let note = posted.note(PUBLISH_NOTE);
        // Always a list: an absent `targets` would mean "everything".
        match content::tool(&app, &user, "publish", json!({ "targets": targets, "note": note })) {
            Ok(r) => Ok(Out::Go(format!("/admin/publish?done={}", r["release_id"]))),
            Err(e) => publish_page(&app, &user, Some(&targets), &note, Some(e)),
        }
    })
    .await
}

/// `POST /admin/publish/schedule`: the checked changes go live at the time given (in the browser's zone, `tz` minutes
/// ahead of UTC; admin.js fills it in, UTC without it).
pub async fn schedule(app: Office, Extension(user): Extension<AdminUser>, req: Request) -> Response {
    let posted = match content::checked(&user, req).await {
        Ok(p) => p,
        Err(o) => return o.into_response(),
    };
    content::blocking(move || schedule_blocking(&app, &user, &posted)).await
}

fn schedule_blocking(app: &Office, user: &AdminUser, posted: &content::Posted) -> Result<Out, Out> {
    let targets = posted_targets(app, user, posted)?;
    let note = posted.note(PUBLISH_NOTE);
    let tz = posted.one("tz").trim().parse::<i64>().unwrap_or(0).clamp(-14 * 60, 14 * 60);
    let made = {
        let conn = app.sys.conn();
        crate::schedule::normalize(&conn, posted.one("at"), tz).and_then(|at| crate::schedule::create(&conn, &user.actor(), &at, Some(targets.clone()), &note))
    };
    match made {
        Ok(_) => Ok(Out::Go("/admin/publish?scheduled=1".into())),
        Err(e) => publish_page(app, user, Some(&targets), &note, Some(e)),
    }
}

/// `POST /admin/publish/schedule/<id>/cancel`.
pub async fn cancel_schedule(app: Office, Extension(user): Extension<AdminUser>, axum::extract::Path(id): axum::extract::Path<i64>, req: Request) -> Response {
    if let Err(o) = content::checked(&user, req).await {
        return o.into_response();
    }
    content::blocking(move || {
        if !user.actor().can(crate::auth::Scope::Publish) {
            return publish_page(&app, &user, None, PUBLISH_NOTE, Some("你没有发布权限，不能取消定时发布。".into()));
        }
        // The lock is released before the page below takes it again.
        let cancelled = crate::schedule::cancel(&app.sys.conn(), &user.actor(), id);
        match cancelled {
            Ok(()) => Ok(Out::Go("/admin/publish".into())),
            Err(e) => publish_page(&app, &user, None, PUBLISH_NOTE, Some(e)),
        }
    })
    .await
}

pub async fn release_history(app: Office, Extension(user): Extension<AdminUser>, Query(q): Query<Vec<(String, String)>>) -> Response {
    let restored = q.iter().any(|(k, v)| k == "restored" && v == "1");
    content::blocking(move || releases_page(&app, &user, restored, None)).await
}

pub async fn restore(app: Office, Extension(user): Extension<AdminUser>, req: Request) -> Response {
    let posted = match content::checked(&user, req).await {
        Ok(p) => p,
        Err(o) => return o.into_response(),
    };
    content::blocking(move || {
        let Ok(version_id) = posted.one("version_id").parse::<i64>() else {
            return releases_page(&app, &user, false, Some(format!("版本编号“{}”不对：请从发布记录里选一个版本。", posted.one("version_id"))));
        };
        let args = json!({ "target": posted.one("target"), "version_id": version_id, "note": posted.note(RESTORE_NOTE) });
        match content::tool(&app, &user, "restore_version", args) {
            Ok(_) => Ok(Out::Go("/admin/releases?restored=1".into())),
            Err(e) => releases_page(&app, &user, false, Some(e)),
        }
    })
    .await
}

/// Old against new for each entry of an import map (`imports.<specifier>`, `scopes.<scope>.<specifier>`) or each
/// script origin that is added or removed. Unchanged entries are left out; changed ones are shown in full.
fn setting_pairs(key: &str, old: &Value, new: &Value) -> Vec<Value> {
    let gone = || Some("（去掉）".to_string());
    if key == "languages" {
        let names = |v: &Value| v["list"].as_array().into_iter().flatten().filter_map(|l| l["name"].as_str()).collect::<Vec<_>>().join("、");
        let sync = |v: &Value| if v["sync"].as_bool() == Some(true) { "开" } else { "关" };
        let mut out = vec![json!({ "field": "网站语言", "old": Some(names(old)).filter(|s| !s.is_empty()), "new": Some(names(new)).filter(|s| !s.is_empty()).or_else(gone) })];
        if old["sync"] != new["sync"] {
            out.push(json!({ "field": "翻译自动同步", "old": sync(old), "new": sync(new) }));
        }
        return out;
    }
    if key == "strings" {
        let count = |v: &Value| v.as_object().map_or(0, |o| o.values().map(|t| t.as_object().map_or(0, |t| t.len())).sum::<usize>());
        return vec![json!({ "field": "站点文字翻译", "old": format!("{} 条", count(old)), "new": format!("{} 条", count(new)) })];
    }
    if key == "site_name" {
        return vec![json!({ "field": "站点名称", "old": old.as_str(), "new": new.as_str().map(String::from).or_else(gone) })];
    }
    if key == crate::canvas::KEY {
        // One row per changed property: element (its file and position), width, and what the property is called.
        let flat = |v: &Value| {
            let mut m = std::collections::BTreeMap::new();
            for (el, e) in v["els"].as_object().into_iter().flatten() {
                let scopes = std::iter::once((el.clone(), &e["style"]))
                    .chain(e["pages"].as_object().into_iter().flatten().map(|(page, s)| (format!("{el} · {page}"), s)));
                for (name, style) in scopes {
                    for (tier, props) in style.as_object().into_iter().flatten() {
                        for (p, val) in props.as_object().into_iter().flatten() {
                            m.insert((name.clone(), tier.clone(), p.clone()), val.as_str().unwrap_or_default().to_string());
                        }
                    }
                }
            }
            m
        };
        let (o, n) = (flat(old), flat(new));
        let label = |(el, tier, p): &(String, String, String)| {
            let tier = match tier.as_str() { "desktop" => "电脑", "tablet" => "平板", "mobile" => "手机", _ => "所有宽度" };
            format!("{el} · {tier} · {}", crate::canvas::prop_name(p))
        };
        let said = |k: &(String, String, String), v: &String| crate::canvas::value_name(&k.2, v).to_string();
        let mut out: Vec<Value> = n.iter().filter(|(k, v)| o.get(*k) != Some(*v)).map(|(k, v)| json!({ "field": label(k), "old": o.get(k).map(|old| said(k, old)), "new": said(k, v) })).collect();
        out.extend(o.iter().filter(|(k, _)| !n.contains_key(*k)).map(|(k, v)| json!({ "field": label(k), "old": said(k, v), "new": gone() })));
        return out;
    }
    if key == "script_origins" {
        let list = |v: &Value| v.as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect::<Vec<_>>();
        let (o, n) = (list(old), list(new));
        let mut out: Vec<Value> = n.iter().filter(|x| !o.contains(x)).map(|x| json!({ "field": "允许加载脚本", "old": null, "new": x })).collect();
        out.extend(o.iter().filter(|x| !n.contains(x)).map(|x| json!({ "field": "不再允许", "old": x, "new": gone() })));
        if new.is_null() {
            out.push(json!({ "field": "脚本来源", "old": null, "new": "恢复默认（https://esm.sh）" }));
        }
        return out;
    }
    let flat = |v: &Value| {
        let mut m = std::collections::BTreeMap::new();
        for (k, url) in v["imports"].as_object().into_iter().flatten() {
            m.insert(k.clone(), url.as_str().map(String::from).unwrap_or_else(|| url.to_string()));
        }
        for (scope, entries) in v["scopes"].as_object().into_iter().flatten() {
            for (k, url) in entries.as_object().into_iter().flatten() {
                m.insert(format!("{k}（只在 {scope} 下）"), url.as_str().map(String::from).unwrap_or_else(|| url.to_string()));
            }
        }
        m
    };
    let (o, n) = (flat(old), flat(new));
    let mut out = vec![];
    for (k, url) in &n {
        if o.get(k) != Some(url) {
            out.push(json!({ "field": k, "old": o.get(k), "new": url }));
        }
    }
    for (k, url) in &o {
        if !n.contains_key(k) {
            out.push(json!({ "field": k, "old": url, "new": gone() }));
        }
    }
    out
}
