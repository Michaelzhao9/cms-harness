//! A surface's People page: the accounts of whoever uses it, handed out by hand. Nobody asks for the page: it is
//! there for a surface that has people to look after (`admin::has_people`: it names tags, keeps a door, or its
//! files deal with who is signed in), in that surface's Configuration folder. An account is made with a password,
//! the surface's tags (if it names any) are picked by a click, a forgotten password is replaced, someone who left
//! is turned off. Every step is a tool call, as everywhere in the admin; what a tag lets its bearer do is the
//! surface's own functions' to decide.
//!
//! Members are the site's, not one surface's, so for an admin with surfaces of their own (`reach`) the page keeps
//! the line itself (`Desk`): the surface must be theirs and name tags, its people are the members who carry one
//! of them, and everyone else reads as nobody.

use super::content::{blocking, internal, shell, tool, Out};
use super::session::AdminUser;
use crate::{App, Shared};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Extension;
use serde_json::{json, Value};

/// How many members the page lists.
// ponytail: one page of 200, the most `list_members` gives at once; page it like Members when a surface has more.
// An admin with surfaces of their own sees their people among those 200: ask the members table for them directly
// when a site has more members than that.
const SHOWN: i64 = 200;

const NO_TAG: &str = "这个端没有这个标签。";
const NO_PAGE: &str = "这个端没有人员页：它用不到账号。";

fn here(end: &str) -> String {
    format!("/admin/e/{end}/people")
}

/// Who the page works for at one surface.
struct Desk {
    /// The surface as the admin lists it.
    end: Value,
    /// The tags the page works with: the surface's, less (for an admin with surfaces of their own) any that
    /// another surface names too.
    tags: Vec<String>,
    /// Every tag the surface names.
    named: Vec<String>,
    /// The admin as the tools see them here: with the whole environment, since the members tools are the whole
    /// environment's. What an admin with surfaces of their own may do with them is decided below, not there.
    as_whole: AdminUser,
    /// The admin has surfaces of their own: only this surface's people are theirs.
    scoped: bool,
}

impl Desk {
    /// The desk, or `None` when there is no such page for this admin: no such surface, one with no people to look
    /// after, one that is not theirs, or (for an admin with surfaces of their own) one that names no tags, since
    /// nothing would say which members are its people.
    fn at(app: &App, user: &AdminUser, end: &str) -> Option<Desk> {
        let found = {
            let conn = app.conn();
            super::admin::people_of(&conn, &app.name(&conn, true), end)
        }?;
        let mut tags: Vec<String> = found["tags"].as_array().into_iter().flatten().filter_map(|t| t.as_str().map(String::from)).collect();
        let named = tags.clone();
        let scoped = user.ends.is_some();
        if scoped {
            // A tag is one surface's (`ends::set` refuses a second surface the same word). Should two name one
            // all the same (settings from before that rule), it is neither's here: its bearers are not handed to
            // either surface's admin, and neither puts it on anyone.
            let conn = app.conn();
            let others: Vec<String> = [true, false].iter().flat_map(|draft| crate::ends::load(&conn, *draft)).filter(|e| e.name != end).flat_map(|e| e.tags).collect();
            tags.retain(|t| !others.contains(t));
        }
        if scoped && (tags.is_empty() || !user.ends.as_ref().is_some_and(|mine| mine.iter().any(|m| m == end))) {
            return None;
        }
        Some(Desk { end: found, tags, named, as_whole: AdminUser { ends: None, ..user.clone() }, scoped })
    }

    /// Whether a member is one of this surface's people: they carry one of its tags.
    fn has(&self, member: &Value) -> bool {
        crate::members::tags_of(&member["data"]).iter().any(|t| self.tags.contains(t))
    }

    /// The members the page shows: everyone for the whole environment's admin, this surface's people otherwise.
    fn members(&self, app: &App) -> Result<(Vec<Value>, i64), String> {
        let list = tool(app, &self.as_whole, "list_members", json!({ "limit": SHOWN }))?;
        let all: Vec<Value> = list["items"].as_array().cloned().unwrap_or_default();
        if !self.scoped {
            return Ok((all, list["total"].as_i64().unwrap_or(0)));
        }
        let theirs: Vec<Value> = all.into_iter().filter(|m| self.has(m)).collect();
        let n = theirs.len() as i64;
        Ok((theirs, n))
    }

    /// The member `id` when the page may work on them; anyone else is answered as nobody. `alone`: for what takes
    /// the whole account (its password, turning it off), an admin with surfaces of their own is also refused a
    /// person who carries tags from somewhere else: that account is not this surface's alone.
    fn member(&self, app: &App, id: i64, alone: bool) -> Result<Value, String> {
        let (members, _) = self.members(app)?;
        let member = members.into_iter().find(|m| m["id"] == id).ok_or_else(|| format!("没有编号为 {id} 的用户。"))?;
        if self.scoped && alone && crate::members::tags_of(&member["data"]).iter().any(|t| !self.tags.contains(t)) {
            return Err("这个人不只归这个端：换密码和停用请找最高管理员。".into());
        }
        Ok(member)
    }
}

/// The surface's page, or 404 when there is none for this admin.
fn page(app: &App, user: &AdminUser, end: &str, error: Option<String>, typed: Value) -> Result<Out, Out> {
    let Some(desk) = Desk::at(app, user, end) else { return Err(Out::Fail(StatusCode::NOT_FOUND, NO_PAGE.into())) };
    let (members, total) = desk.members(app).map_err(internal)?;
    let tags = &desk.tags;
    let mut rows: Vec<Value> = members
        .iter()
        .map(|m| {
            let has = crate::members::tags_of(&m["data"]);
            // The face of a row: the first character of what they are called.
            let face: String = [&m["name"], &m["email"]].iter().filter_map(|v| v.as_str()).find_map(|t| t.trim().chars().next()).map(|c| c.to_uppercase().to_string()).unwrap_or_default();
            json!({ "id": m["id"], "name": m["name"], "account": m["email"], "face": face, "disabled": m["status"] == "disabled",
                "tags": tags.iter().map(|t| json!({ "name": t, "on": has.contains(t) })).collect::<Vec<_>>() })
        })
        .collect();
    // The first made comes first: a list people are added to reads top to bottom.
    rows.reverse();
    // How many carry each tag (those turned off are not counted): the page's first line.
    let carrying = |t: &str| rows.iter().filter(|r| r["disabled"] == false && r["tags"].as_array().is_some_and(|a| a.iter().any(|x| x["name"] == t && x["on"] == true))).count();
    let ctx = json!({
        "end": end,
        "heading": desk.end["people_title"].as_str().unwrap_or("人员"),
        "of": desk.end["title"].as_str().unwrap_or(end),
        "tags_title": desk.end["tags_title"].as_str().unwrap_or("标签"),
        "tally": tags.iter().map(|t| json!({ "name": t, "n": carrying(t) })).collect::<Vec<_>>(),
        "summary": if total > SHOWN { format!("{total} 人，这里是最近的 {SHOWN} 人") } else { format!("{total} 人") },
        "tags": tags,
        "rows": rows,
        "error": error,
        "typed": typed,
        "min": crate::members::MIN_SET_PASSWORD,
    });
    Ok(Out::Page(StatusCode::OK, "people.html", shell(app, user, &format!("p:{end}"), ctx)))
}

/// `GET /admin/e/<end>/people`.
pub async fn list(State(app): State<Shared>, Extension(user): Extension<AdminUser>, Path(end): Path<String>) -> Response {
    blocking(move || page(&app, &user, &end, None, Value::Null)).await
}

/// A form's fields as posted: a name may come more than once (the tags ticked).
type Posted = Vec<(String, String)>;

fn one<'a>(f: &'a Posted, key: &str) -> &'a str {
    f.iter().find(|(k, _)| k == key).map_or("", |(_, v)| v.as_str())
}

/// Runs `act` at the surface's desk for a form post that carries the admin's token, then shows the page again:
/// with what went wrong and what was typed (never a password), or afresh.
async fn posted(app: Shared, user: AdminUser, end: String, f: Posted, act: impl FnOnce(&App, &Desk, &Posted) -> Result<Value, String> + Send + 'static) -> Response {
    if let Err(s) = super::session::check_csrf(&user, one(&f, "csrf")) {
        return s.into_response();
    }
    blocking(move || {
        let Some(desk) = Desk::at(&app, &user, &end) else { return Err(Out::Fail(StatusCode::NOT_FOUND, NO_PAGE.into())) };
        match act(&app, &desk, &f) {
            Ok(_) => Ok(Out::Go(here(&end))),
            Err(e) => {
                let typed = json!({ "account": one(&f, "account"), "name": one(&f, "name"), "tags": f.iter().filter(|(k, _)| k == "tag").map(|(_, v)| v.clone()).collect::<Vec<_>>() });
                page(&app, &user, &end, Some(e), typed).map(|out| match out {
                    Out::Page(_, name, ctx) => Out::Page(StatusCode::BAD_REQUEST, name, ctx),
                    other => other,
                })
            }
        }
    })
    .await
}

/// `POST /admin/e/<end>/people`: a new account with the tags ticked.
pub async fn create(State(app): State<Shared>, Extension(user): Extension<AdminUser>, Path(end): Path<String>, axum::Form(f): axum::Form<Posted>) -> Response {
    let at = end.clone();
    posted(app, user, end, f, move |app, desk, f| {
        let tags: Vec<&str> = f.iter().filter(|(k, _)| k == "tag").map(|(_, v)| v.as_str()).collect();
        // Checked before the account is made: an account is not left behind by tags that will not do.
        if tags.iter().any(|t| !desk.tags.iter().any(|a| a == *t)) {
            return Err(NO_TAG.into());
        }
        // An account with none of the surface's tags would not be one of its people: its maker could not see it.
        if desk.scoped && tags.is_empty() {
            return Err("先点选至少一个标签：不带这个端标签的账号不在这一页上。".into());
        }
        let made = tool(app, &desk.as_whole, "create_member", json!({ "email": one(f, "account"), "password": one(f, "password"), "name": one(f, "name"), "note": "后台新建账号" }))?;
        tool(app, &desk.as_whole, "set_member_tags", json!({ "id": made["id"], "end": at, "tags": tags, "note": "后台设标签" }))
    })
    .await
}

/// `POST /admin/e/<end>/people/<id>/tags`: one tag put on (`on=1`) or taken off, the others as they were.
pub async fn tags(State(app): State<Shared>, Extension(user): Extension<AdminUser>, Path((end, id)): Path<(String, i64)>, axum::Form(f): axum::Form<Posted>) -> Response {
    let at = end.clone();
    posted(app, user, end, f, move |app, desk, f| {
        let member = desk.member(app, id, false)?;
        let (tag, on) = (one(f, "tag"), one(f, "on") == "1");
        if !desk.tags.iter().any(|t| t == tag) {
            return Err(NO_TAG.into());
        }
        // The rest of what they carry from this surface stays as it is, a tag the page does not work with too.
        let mut now: Vec<String> = crate::members::tags_of(&member["data"]).into_iter().filter(|t| desk.named.contains(t) && t != tag).collect();
        if on {
            now.push(tag.to_string());
        }
        tool(app, &desk.as_whole, "set_member_tags", json!({ "id": id, "end": at, "tags": now, "note": "后台设标签" }))
    })
    .await
}

/// `POST /admin/e/<end>/people/<id>/password`: a new password for someone who forgot theirs.
pub async fn password(State(app): State<Shared>, Extension(user): Extension<AdminUser>, Path((end, id)): Path<(String, i64)>, axum::Form(f): axum::Form<Posted>) -> Response {
    posted(app, user, end, f, move |app, desk, f| {
        if desk.scoped {
            desk.member(app, id, true)?;
        }
        tool(app, &desk.as_whole, "set_member_password", json!({ "id": id, "password": one(f, "password"), "note": "后台换密码" }))
    })
    .await
}

/// `POST /admin/e/<end>/people/<id>/status`: turned off, or on again.
pub async fn status(State(app): State<Shared>, Extension(user): Extension<AdminUser>, Path((end, id)): Path<(String, i64)>, axum::Form(f): axum::Form<Posted>) -> Response {
    posted(app, user, end, f, move |app, desk, f| {
        if desk.scoped {
            desk.member(app, id, true)?;
        }
        let to = if one(f, "status") == "active" { "active" } else { "disabled" };
        tool(app, &desk.as_whole, "set_member_status", json!({ "id": id, "status": to, "note": if to == "active" { "后台恢复会员" } else { "后台停用会员" } }))
    })
    .await
}
