//! A surface's People page: the accounts of whoever uses it, handed out by hand. Nobody asks for the page: it is
//! there for a surface that has people to look after (`admin::has_people`: it names tags, keeps a door, or its
//! files deal with who is signed in). An account is made with a password, the surface's tags (if it names any)
//! are picked by a click, a forgotten password is replaced, someone who left is turned off. Every step is a tool call, as everywhere in
//! the admin; what a tag lets its bearer do is the surface's own functions' to decide.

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
const SHOWN: i64 = 200;

fn here(end: &str) -> String {
    format!("/admin/e/{end}/people")
}

/// The surface's page, or 404 when there is no such surface or it has no people to look after.
fn page(app: &App, user: &AdminUser, end: &str, error: Option<String>, typed: Value) -> Result<Out, Out> {
    let found = {
        let conn = app.conn();
        super::admin::people_of(&conn, &app.name(&conn, true), end)
    };
    let Some(found) = found else { return Err(Out::Fail(StatusCode::NOT_FOUND, "这个端没有人员页：它用不到账号。".into())) };
    let tags: Vec<String> = found["tags"].as_array().into_iter().flatten().filter_map(|t| t.as_str().map(String::from)).collect();
    let list = tool(app, user, "list_members", json!({ "limit": SHOWN })).map_err(internal)?;
    let total = list["total"].as_i64().unwrap_or(0);
    let mut rows: Vec<Value> = list["items"]
        .as_array()
        .into_iter()
        .flatten()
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
    let ctx = json!({
        "end": end,
        "heading": format!("{} · 人员", found["title"].as_str().unwrap_or(end)),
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

/// Runs `act` for a form post that carries the admin's token, then shows the page again: with what went wrong and
/// what was typed (never a password), or afresh.
async fn posted(app: Shared, user: AdminUser, end: String, f: Posted, act: impl FnOnce(&App, &AdminUser, &Posted) -> Result<Value, String> + Send + 'static) -> Response {
    if let Err(s) = super::session::check_csrf(&user, one(&f, "csrf")) {
        return s.into_response();
    }
    blocking(move || match act(&app, &user, &f) {
        Ok(_) => Ok(Out::Go(here(&end))),
        Err(e) => {
            let typed = json!({ "account": one(&f, "account"), "name": one(&f, "name"), "tags": f.iter().filter(|(k, _)| k == "tag").map(|(_, v)| v.clone()).collect::<Vec<_>>() });
            page(&app, &user, &end, Some(e), typed).map(|out| match out {
                Out::Page(_, name, ctx) => Out::Page(StatusCode::BAD_REQUEST, name, ctx),
                other => other,
            })
        }
    })
    .await
}

/// `POST /admin/e/<end>/people`: a new account with the tags ticked.
pub async fn create(State(app): State<Shared>, Extension(user): Extension<AdminUser>, Path(end): Path<String>, axum::Form(f): axum::Form<Posted>) -> Response {
    let at = end.clone();
    posted(app, user, end, f, move |app, user, f| {
        let tags: Vec<&str> = f.iter().filter(|(k, _)| k == "tag").map(|(_, v)| v.as_str()).collect();
        // Checked before the account is made: an account is not left behind by tags that will not do.
        let known = tool(app, user, "list_ends", json!({}))?;
        let of_end = known.as_array().into_iter().flatten().find(|e| e["name"] == at.as_str()).map(|e| e["tags"].clone()).unwrap_or_default();
        if let Some(stray) = tags.iter().find(|t| !of_end.as_array().is_some_and(|all| all.iter().any(|a| a == **t))) {
            return Err(format!("这个端没有“{stray}”这个标签。"));
        }
        let made = tool(app, user, "create_member", json!({ "email": one(f, "account"), "password": one(f, "password"), "name": one(f, "name"), "note": "后台新建账号" }))?;
        tool(app, user, "set_member_tags", json!({ "id": made["id"], "end": at, "tags": tags, "note": "后台设标签" }))
    })
    .await
}

/// `POST /admin/e/<end>/people/<id>/tags`: one tag put on (`on=1`) or taken off, the others as they were.
pub async fn tags(State(app): State<Shared>, Extension(user): Extension<AdminUser>, Path((end, id)): Path<(String, i64)>, axum::Form(f): axum::Form<Posted>) -> Response {
    let at = end.clone();
    posted(app, user, end, f, move |app, user, f| {
        let list = tool(app, user, "list_members", json!({ "limit": SHOWN }))?;
        let member = list["items"].as_array().into_iter().flatten().find(|m| m["id"] == id).cloned().ok_or_else(|| format!("没有编号为 {id} 的用户。"))?;
        let known = tool(app, user, "list_ends", json!({}))?;
        let of_end: Vec<String> = known.as_array().into_iter().flatten().find(|e| e["name"] == at.as_str()).and_then(|e| e["tags"].as_array().cloned()).unwrap_or_default().iter().filter_map(|t| t.as_str().map(String::from)).collect();
        let (tag, on) = (one(f, "tag"), one(f, "on") == "1");
        let mut now: Vec<String> = crate::members::tags_of(&member["data"]).into_iter().filter(|t| of_end.contains(t) && t != tag).collect();
        if on {
            now.push(tag.to_string());
        }
        tool(app, user, "set_member_tags", json!({ "id": id, "end": at, "tags": now, "note": "后台设标签" }))
    })
    .await
}

/// `POST /admin/e/<end>/people/<id>/password`: a new password for someone who forgot theirs.
pub async fn password(State(app): State<Shared>, Extension(user): Extension<AdminUser>, Path((end, id)): Path<(String, i64)>, axum::Form(f): axum::Form<Posted>) -> Response {
    posted(app, user, end, f, move |app, user, f| tool(app, user, "set_member_password", json!({ "id": id, "password": one(f, "password"), "note": "后台换密码" }))).await
}

/// `POST /admin/e/<end>/people/<id>/status`: turned off, or on again.
pub async fn status(State(app): State<Shared>, Extension(user): Extension<AdminUser>, Path((end, id)): Path<(String, i64)>, axum::Form(f): axum::Form<Posted>) -> Response {
    posted(app, user, end, f, move |app, user, f| {
        let to = if one(f, "status") == "active" { "active" } else { "disabled" };
        tool(app, user, "set_member_status", json!({ "id": id, "status": to, "note": if to == "active" { "后台恢复会员" } else { "后台停用会员" } }))
    })
    .await
}
