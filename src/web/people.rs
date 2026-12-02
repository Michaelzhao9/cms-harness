//! A surface's People page: its accounts, in that surface's Setup folder. Each surface's accounts are its own
//! (`members::Member::surface`): its pages and functions know nobody else, and this page lists, makes and changes
//! only them. The site is a surface like the others; its page is `/admin/people`. A surface that takes another's
//! accounts (`ends::End::accounts`) has none: its people are that surface's.
//!
//! Nobody asks for the page: it is there for a surface that has people to look after (`admin::has_people`: it
//! names tags, keeps a door, or its files deal with who is signed in; the site while member login is on). An
//! account is made with a password, the surface's tags (if it names any) are picked by a click, a forgotten
//! password is replaced, someone who left is turned off, an attribute a rule reads is set. Every step is a tool
//! call, as everywhere in the admin; what a tag lets its bearer do is the surface's own functions' to decide.
//!
//! An admin with surfaces of their own has the page of each of theirs, and there every account of it. An editor
//! has no such page: a surface's people are an admin's to look after.

use super::Office;
use super::content::{blocking, internal, shell, tool, Out};
use super::session::AdminUser;
use axum::extract::{Path, Query};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Extension;
use serde_json::{json, Map, Value};
use std::collections::HashMap;

/// How many accounts the page lists.
// ponytail: one page of 200, the most `list_members` gives at once, with a search for the rest; page it when a
// surface has more people than a search finds comfortably.
const SHOWN: i64 = 200;

const NO_TAG: &str = "这个端没有这个标签。";
const NO_PAGE: &str = "这个端没有人员页：它用不到账号。";

/// Where the page is: the site's at `/admin/people`, a surface's under its name.
fn here(end: &str) -> String {
    if end.is_empty() { "/admin/people".to_string() } else { format!("/admin/e/{end}/people") }
}

/// The surface's name as the members tools take it: "site" for the site.
fn as_tool(end: &str) -> &str {
    if end.is_empty() { "site" } else { end }
}

/// Who the page works for at one surface.
struct Desk {
    /// The surface (`""`: the site).
    name: String,
    /// The surface as the admin lists it.
    end: Value,
    tags: Vec<String>,
    /// The admin as the tools see them here: with the whole environment, since the members tools are the whole
    /// environment's. Which accounts the page may touch is decided here: this surface's own.
    as_whole: AdminUser,
    /// Where an account here can be moved to: the other surfaces with accounts of their own that this admin looks
    /// after, the site among them (`""`), each with its title.
    targets: Vec<(String, String)>,
}

impl Desk {
    /// The desk, or `None` when there is no such page for this admin: no such surface, one with no people to look
    /// after, one that takes another's accounts, one that is not theirs, or an editor asking.
    fn at(app: &Office, user: &AdminUser, end: &str) -> Option<Desk> {
        if user.role != "builder" {
            return None;
        }
        // A system with one list of people: one page, the system's, for whoever works on the system.
        if let Some(people) = crate::ends::people(&app.sys.read()) {
            if !end.is_empty() {
                return None;
            }
            let title = crate::systems::list(&app.app).ok().and_then(|l| l.as_array().into_iter().flatten().find(|s| s["name"] == app.sys.name.as_str()).and_then(|s| s["title"].as_str().map(String::from))).unwrap_or_else(|| app.sys.name.clone());
            let found = json!({ "name": "", "title": title, "people_title": people.title.as_deref().unwrap_or("人员"), "tags_title": people.tags_title, "tags": people.tags });
            return Some(Desk { name: String::new(), end: found, tags: people.tags, as_whole: AdminUser { ends: None, ..user.clone() }, targets: vec![] });
        }
        if user.ends.as_ref().is_some_and(|mine| !mine.iter().any(|m| m == end)) {
            return None;
        }
        let found = {
            let conn = app.sys.conn();
            // Only system `site` has a site of its own, with accounts of its own.
            if end.is_empty() {
                (app.sys.name == crate::systems::SITE && crate::members::login_enabled(&conn, true)).then(|| json!({ "name": "", "title": "网站", "people_title": "会员" }))
            } else {
                super::admin::people_of(&app.sys, &conn, &app.name(&conn, true), end).filter(|e| e["accounts"].is_null())
            }
        }?;
        let tags: Vec<String> = found["tags"].as_array().into_iter().flatten().filter_map(|t| t.as_str().map(String::from)).collect();
        let targets = {
            let conn = app.sys.conn();
            let mine = |name: &str| user.ends.as_ref().is_none_or(|m| m.iter().any(|x| x == name));
            let site = (app.sys.name == crate::systems::SITE && crate::members::login_enabled(&conn, true)).then(|| (String::new(), "网站".to_string()));
            site.into_iter()
                .chain(crate::ends::load(&conn, true).into_iter().filter(|e| e.accounts.is_none()).map(|e| (e.name, e.title)))
                .filter(|(name, _)| name != end && mine(name))
                .collect()
        };
        Some(Desk { name: end.to_string(), end: found, tags, as_whole: AdminUser { ends: None, ..user.clone() }, targets })
    }

    /// The surface's accounts, matching `q` when there is one: (those shown, how many there are).
    fn members(&self, app: &Office, q: &str) -> Result<(Vec<Value>, i64), String> {
        let list = tool(app, &self.as_whole, "list_members", json!({ "limit": SHOWN, "end": as_tool(&self.name), "query": q }))?;
        Ok((list["items"].as_array().cloned().unwrap_or_default(), list["total"].as_i64().unwrap_or(0)))
    }

    /// Account `id` when it is this surface's; any other is answered as nobody.
    fn member(&self, app: &Office, id: i64) -> Result<Value, String> {
        let nobody = || format!("没有编号为 {id} 的用户。");
        let found = crate::members::any_by_id(&app.sys.conn(), id).ok_or_else(nobody)?;
        if found["end"] != self.name.as_str() {
            return Err(nobody());
        }
        Ok(found)
    }
}

/// The surface's page, or 404 when there is none for this admin. `q`: what the search box holds; `tag`: the one
/// tag whose people alone are shown ("" for all).
fn page(app: &Office, user: &AdminUser, end: &str, q: &str, tag: &str, error: Option<String>, typed: Value) -> Result<Out, Out> {
    let Some(desk) = Desk::at(app, user, end) else { return Err(Out::Fail(StatusCode::NOT_FOUND, NO_PAGE.into())) };
    let (members, total) = desk.members(app, q).map_err(internal)?;
    let tags = &desk.tags;
    let mut rows: Vec<Value> = members
        .iter()
        .map(|m| {
            let has = crate::members::tags_of(&m["data"]);
            // The face of a row: the first character of what they are called.
            let face: String = [&m["name"], &m["email"]].iter().filter_map(|v| v.as_str()).find_map(|t| t.trim().chars().next()).map(|c| c.to_uppercase().to_string()).unwrap_or_default();
            // Attributes besides the tags (those are the pills): what a rule or a door reads, like kind=teacher.
            let attrs: Vec<Value> = m["data"].as_object().into_iter().flatten().filter(|(k, _)| k.as_str() != crate::members::TAGS)
                .map(|(k, v)| json!({ "key": k, "value": v.as_str().map_or_else(|| v.to_string(), String::from) })).collect();
            json!({ "id": m["id"], "name": m["name"], "account": m["email"], "face": face, "disabled": m["status"] == "disabled", "attrs": attrs,
                "tags": tags.iter().map(|t| json!({ "name": t, "on": has.contains(t) })).collect::<Vec<_>>() })
        })
        .collect();
    // The first made comes first: a list people are added to reads top to bottom.
    rows.reverse();
    // How many carry each tag (those turned off are not counted): the page's first line.
    let carries = |r: &Value, t: &str| r["tags"].as_array().is_some_and(|a| a.iter().any(|x| x["name"] == t && x["on"] == true));
    let carrying = |t: &str| rows.iter().filter(|r| r["disabled"] == false && carries(r, t)).count();
    let tally: Vec<Value> = tags.iter().map(|t| json!({ "name": t, "n": carrying(t), "on": t == tag })).collect();
    let tag = if tags.iter().any(|t| t == tag) { tag } else { "" };
    if !tag.is_empty() {
        rows.retain(|r| carries(r, tag));
    }
    let ctx = json!({
        "end": end,
        "here": here(end),
        "heading": desk.end["people_title"].as_str().unwrap_or("人员"),
        "of": desk.end["title"].as_str().unwrap_or(end),
        "tags_title": desk.end["tags_title"].as_str().unwrap_or("标签"),
        "tally": tally,
        "tag": tag,
        "summary": match (tag.is_empty(), total > SHOWN) {
            (false, _) => format!("{} 人", rows.len()),
            (true, true) => format!("{total} 人，这里是最近的 {SHOWN} 人"),
            (true, false) => format!("{total} 人"),
        },
        "q": q,
        "tags": tags,
        "rows": rows,
        "targets": desk.targets.iter().map(|(name, title)| json!({ "name": name, "title": title })).collect::<Vec<_>>(),
        "error": error,
        "typed": typed,
        "min": crate::members::MIN_SET_PASSWORD,
    });
    let current = if end.is_empty() { "members".to_string() } else { format!("p:{end}") };
    Ok(Out::Page(StatusCode::OK, "people.html", shell(app, user, &current, ctx)))
}

type Asked = Query<HashMap<String, String>>;

/// `GET /admin/e/<end>/people`.
pub async fn list(app: Office, Extension(user): Extension<AdminUser>, Path(end): Path<String>, Query(q): Asked) -> Response {
    let (tag, q) = (q.get("tag").cloned().unwrap_or_default(), q.get("q").cloned().unwrap_or_default());
    blocking(move || page(&app, &user, &end, q.trim(), &tag, None, Value::Null)).await
}

/// `GET /admin/people`: the site's.
pub async fn site_list(app: Office, Extension(user): Extension<AdminUser>, Query(q): Asked) -> Response {
    let (tag, q) = (q.get("tag").cloned().unwrap_or_default(), q.get("q").cloned().unwrap_or_default());
    blocking(move || page(&app, &user, "", q.trim(), &tag, None, Value::Null)).await
}

/// A form's fields as posted: a name may come more than once (the tags ticked, an attribute's name and value).
type Posted = Vec<(String, String)>;

fn one<'a>(f: &'a Posted, key: &str) -> &'a str {
    f.iter().find(|(k, _)| k == key).map_or("", |(_, v)| v.as_str())
}

/// Runs `act` at the surface's desk for a form post that carries the admin's token, then shows the page again:
/// with what went wrong and what was typed (never a password), or afresh.
async fn posted(app: Office, user: AdminUser, end: String, f: Posted, act: impl FnOnce(&Office, &Desk, &Posted) -> Result<Value, String> + Send + 'static) -> Response {
    if let Err(s) = super::session::check_csrf(&user, one(&f, "csrf")) {
        return s.into_response();
    }
    blocking(move || {
        let Some(desk) = Desk::at(&app, &user, &end) else { return Err(Out::Fail(StatusCode::NOT_FOUND, NO_PAGE.into())) };
        match act(&app, &desk, &f) {
            Ok(_) => Ok(Out::Go(here(&end))),
            Err(e) => {
                let typed = json!({ "account": one(&f, "account"), "name": one(&f, "name"), "tags": f.iter().filter(|(k, _)| k == "tag").map(|(_, v)| v.clone()).collect::<Vec<_>>() });
                page(&app, &user, &end, "", "", Some(e), typed).map(|out| match out {
                    Out::Page(_, name, ctx) => Out::Page(StatusCode::BAD_REQUEST, name, ctx),
                    other => other,
                })
            }
        }
    })
    .await
}

fn new_account(app: &Office, desk: &Desk, f: &Posted) -> Result<Value, String> {
    let tags: Vec<&str> = f.iter().filter(|(k, _)| k == "tag").map(|(_, v)| v.as_str()).collect();
    // Checked before the account is made: an account is not left behind by tags that will not do.
    if tags.iter().any(|t| !desk.tags.iter().any(|a| a == *t)) {
        return Err(NO_TAG.into());
    }
    let made = tool(app, &desk.as_whole, "create_member", json!({ "email": one(f, "account"), "password": one(f, "password"), "name": one(f, "name"), "end": as_tool(&desk.name), "note": "后台新建账号" }))?;
    if tags.is_empty() {
        return Ok(made);
    }
    tool(app, &desk.as_whole, "set_member_tags", json!({ "id": made["id"], "end": desk.name, "tags": tags, "note": "后台设标签" }))
}

fn tag(app: &Office, desk: &Desk, id: i64, f: &Posted) -> Result<Value, String> {
    let member = desk.member(app, id)?;
    let (tag, on) = (one(f, "tag"), one(f, "on") == "1");
    if !desk.tags.iter().any(|t| t == tag) {
        return Err(NO_TAG.into());
    }
    let mut now: Vec<String> = crate::members::tags_of(&member).into_iter().filter(|t| desk.tags.contains(t) && t != tag).collect();
    if on {
        now.push(tag.to_string());
    }
    tool(app, &desk.as_whole, "set_member_tags", json!({ "id": id, "end": desk.name, "tags": now, "note": "后台设标签" }))
}

fn password(app: &Office, desk: &Desk, id: i64, f: &Posted) -> Result<Value, String> {
    desk.member(app, id)?;
    tool(app, &desk.as_whole, "set_member_password", json!({ "id": id, "password": one(f, "password"), "note": "后台换密码" }))
}

/// To another surface of this admin's (`to`; `""` is the site).
fn move_to(app: &Office, desk: &Desk, id: i64, f: &Posted) -> Result<Value, String> {
    desk.member(app, id)?;
    let to = one(f, "to");
    if !desk.targets.iter().any(|(name, _)| name == to) {
        return Err("不能挪到那里：那个端没有自己的账号，或者不归你管。".into());
    }
    tool(app, &desk.as_whole, "move_member", json!({ "id": id, "end": as_tool(to), "note": "后台把账号挪到别的端" }))
}

fn status(app: &Office, desk: &Desk, id: i64, f: &Posted) -> Result<Value, String> {
    desk.member(app, id)?;
    let to = if one(f, "status") == "active" { "active" } else { "disabled" };
    tool(app, &desk.as_whole, "set_member_status", json!({ "id": id, "status": to, "note": if to == "active" { "后台恢复会员" } else { "后台停用会员" } }))
}

/// For good: the page asks first (`people.html`), and the tool checks the account is the one meant.
fn delete(app: &Office, desk: &Desk, id: i64, _: &Posted) -> Result<Value, String> {
    let member = desk.member(app, id)?;
    tool(app, &desk.as_whole, "delete_member", json!({ "id": id, "confirm": member["email"], "note": "后台删除账号" }))
}

/// The account's attributes as the page sends them, one by one: a name (`k`) and a value (`v`) each. What is sent
/// is the whole set besides the tags: an attribute left out, or with its value cleared, goes.
fn data(app: &Office, desk: &Desk, id: i64, f: &Posted) -> Result<Value, String> {
    let member = desk.member(app, id)?;
    let field = |name: &str| f.iter().filter(|(k, _)| k == name).map(|(_, v)| v.trim().to_string()).collect::<Vec<_>>();
    let mut patch = Map::new();
    for (k, v) in field("k").into_iter().zip(field("v")).filter(|(k, v)| !k.is_empty() && !v.is_empty()) {
        let typed = crate::members::typed_attribute(&v, member.get(&k));
        patch.insert(k, typed);
    }
    let had: Vec<String> = member.as_object().into_iter().flatten().map(|(k, _)| k.clone()).filter(|k| !["id", "email", "name", "status", "end", "tags", crate::members::TAGS].contains(&k.as_str())).collect();
    for k in had {
        patch.entry(k).or_insert(Value::Null);
    }
    tool(app, &desk.as_whole, "set_member_data", json!({ "id": id, "data": patch, "note": "后台修改会员属性" }))
}

/// `POST /admin/e/<end>/people`: a new account with the tags ticked.
pub async fn create(app: Office, Extension(user): Extension<AdminUser>, Path(end): Path<String>, axum::Form(f): axum::Form<Posted>) -> Response {
    posted(app, user, end, f, new_account).await
}

/// `POST /admin/people`: a new account of the site.
pub async fn site_create(app: Office, Extension(user): Extension<AdminUser>, axum::Form(f): axum::Form<Posted>) -> Response {
    posted(app, user, String::new(), f, new_account).await
}

/// `POST /admin/e/<end>/people/<id>/<what>` and `/admin/people/<id>/<what>`: one tag put on (`on=1`) or taken off,
/// a new password, turned off or on again, its attributes.
pub async fn act(app: Office, Extension(user): Extension<AdminUser>, Path((end, id, what)): Path<(String, i64, String)>, axum::Form(f): axum::Form<Posted>) -> Response {
    doing(app, user, end, id, what, f).await
}

pub async fn site_act(app: Office, Extension(user): Extension<AdminUser>, Path((id, what)): Path<(i64, String)>, axum::Form(f): axum::Form<Posted>) -> Response {
    doing(app, user, String::new(), id, what, f).await
}

async fn doing(app: Office, user: AdminUser, end: String, id: i64, what: String, f: Posted) -> Response {
    let step: fn(&Office, &Desk, i64, &Posted) -> Result<Value, String> = match what.as_str() {
        "tags" => tag,
        "password" => password,
        "status" => status,
        "delete" => delete,
        "data" => data,
        "move" => move_to,
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    posted(app, user, end, f, move |app, desk, f| step(app, desk, id, f)).await
}
