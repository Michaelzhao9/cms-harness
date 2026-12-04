//! By hand, in plain words: the short forms that make what people most often want without the chat. A surface, a
//! kind of content, a field, a link in the site's navigation. Each asks for a few everyday things; the names
//! programs need (`teacher`, `f2`) are made here, not asked for. Everything goes through the tools the chat uses,
//! so the same checks apply and the same drafts result.

use super::Office;
use super::content::{self, blocking, internal, Out};
use super::session::AdminUser;
use crate::site::{self, Mode};
use crate::canvas;
use axum::extract::{Path, Query, Request};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Extension;
use serde_json::{json, Value};

const NOTE: &str = "后台手动操作";

/// What a person typed as the name of something, when it can be one: something to read, of a sane length, with
/// none of the characters that cannot be seen (a NUL, or the marks that turn the text around it backwards).
pub(super) fn named<'a>(typed: &'a str, asking: &str) -> Result<&'a str, String> {
    let t = typed.trim();
    if t.is_empty() {
        Err(asking.to_string())
    } else if t.chars().count() > 80 {
        Err("名字太长了：最多 80 个字。".into())
    } else if crate::schema::unseen(t) {
        Err("名字里有看不见的字符（可能是从别处粘贴来的）：请重新打一遍。".into())
    } else {
        Ok(t)
    }
}

/// A name programs can use, read out of what a person typed (`Teacher desk` → `teacher_desk`), when it holds one.
fn slug(typed: &str) -> Option<String> {
    let s: String = typed.trim().trim_matches('/').to_ascii_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    let s = s.trim_matches('_').to_string();
    (s.len() <= 40 && s.starts_with(|c: char| c.is_ascii_lowercase()) && !s.contains("__")).then_some(s)
}

/// The name read out of `typed`, else the first of `<letter>1`, `<letter>2`, … that nothing has yet.
fn name_for(typed: &str, letter: char, taken: &dyn Fn(&str) -> bool) -> String {
    match slug(typed).filter(|s| !taken(s)) {
        Some(s) => s,
        None => (1..).map(|n| format!("{letter}{n}")).find(|n| !taken(n)).unwrap_or_default(),
    }
}

/// Back to `to` with what went wrong, shown at the top of that page.
pub(super) fn failed(user: &AdminUser, to: &str, why: &str) -> Out {
    let sep = if to.contains('?') { '&' } else { '?' };
    Out::Go(format!("{to}{sep}error={}&said={}", percent_encoding::utf8_percent_encode(why, percent_encoding::NON_ALPHANUMERIC), content::said_to(user, why)))
}

/// The kinds of field a person picks from, by what they hold; and the options of a list of choices.
fn field(name: &str, title: &str, kind: &str, options: &str) -> Result<Value, String> {
    let mut f = json!({ "name": name, "title": title, "type": kind });
    match kind {
        "text" | "richtext" | "number" | "boolean" | "date" | "media" => {}
        "select" => {
            let list: Vec<&str> = options.split([',', '，', '、', '\n']).map(str::trim).filter(|o| !o.is_empty()).collect();
            if list.is_empty() {
                return Err(format!("「{title}」是选项，要写上有哪几个可选（用逗号分开）。"));
            }
            f["options"] = json!(list);
        }
        _ => return Err(format!("不认识「{title}」的类型。")),
    }
    Ok(f)
}

/// Where a surface's basics are: the site's at `/admin/basics`, another's under its name.
fn basics_of(end: &str) -> String {
    if end.is_empty() { "/admin/basics".to_string() } else { format!("/admin/e/{end}/basics") }
}

/// The pages a plus in the sidebar opens.
const NEW_END: &str = "/admin/new/end";
const NEW_CONTENT: &str = "/admin/new/content";

/// `POST /admin/env/end`: makes a surface, or changes one (`name` given). A title, an address and who may enter
/// (`keep`, for one that exists: as it is, which is how a surface with a condition at its door is renamed).
pub async fn end_save(app: Office, Extension(user): Extension<AdminUser>, req: Request) -> Response {
    let posted = match content::checked(&user, req).await {
        Ok(p) => p,
        Err(o) => return o.into_response(),
    };
    blocking(move || {
        let enter = posted.one("enter");
        let existing = posted.one("name").trim();
        // What went wrong is said on the page the form was on: the surface's own, or the one that makes one.
        let named_well = !existing.is_empty() && existing.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        let back = if named_well { basics_of(existing) } else { NEW_END.to_string() };
        let title = match named(posted.one("title"), "给这个端起个名字，比如 老师端。") {
            Ok(t) => t,
            Err(e) => return Ok(failed(&user, &back, &e)),
        };
        if !matches!(enter, "public" | "members") && !(enter == "keep" && named_well) {
            return Ok(failed(&user, &back, "选一下谁能进：所有人，或者登录的会员。"));
        }
        let name = if existing.is_empty() {
            let address = posted.one("address").trim();
            let plain = address.trim_matches('/').chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
            if !address.is_empty() && (!plain || slug(address).is_none()) {
                return Ok(failed(&user, &back, "网址只能用英文字母、数字和下划线，以字母开头，比如 teacher。也可以留空，由系统来定。"));
            }
            let ends = crate::ends::load(&app.sys.conn(), true);
            name_for(if address.is_empty() { title } else { address }, 'e', &|n| ends.iter().any(|e| e.name == n))
        } else {
            existing.to_string()
        };
        // A surface only members may enter needs member accounts: turned on with it, said in the same breath.
        if enter == "members" && !crate::members::login_enabled(&app.sys.conn(), true) {
            if let Err(e) = content::tool(&app, &user, "set_member_login", json!({ "enabled": true, "note": NOTE })) {
                return Ok(failed(&user, &back, &e));
            }
        }
        let mut args = json!({ "name": name, "title": title, "note": NOTE });
        if enter != "keep" {
            args["enter"] = json!(enter);
        }
        match content::tool(&app, &user, "set_end", args) {
            Ok(_) => Ok(Out::Go(format!("{}?done=1", basics_of(&name)))),
            Err(e) => Ok(failed(&user, &back, &e)),
        }
    })
    .await
}

/// `POST /admin/env/end/<name>/delete`: removes a surface (a draft, like making one).
pub async fn end_delete(app: Office, Extension(user): Extension<AdminUser>, Path(name): Path<String>, req: Request) -> Response {
    let posted = match content::checked(&user, req).await {
        Ok(p) => p,
        Err(o) => return o.into_response(),
    };
    blocking(move || {
        let _ = posted;
        match content::tool(&app, &user, "delete_end", json!({ "name": name, "note": NOTE })) {
            // One that is live waits for a publish, and its page says so; one that was only drafted is gone.
            Ok(_) if crate::ends::load(&app.sys.conn(), false).iter().any(|e| e.name == name) => Ok(Out::Go(format!("{}?done=1", basics_of(&name)))),
            Ok(_) => Ok(Out::Go("/admin".into())),
            Err(e) => Ok(failed(&user, &basics_of(&name), &e)),
        }
    })
    .await
}

/// `GET /admin/new/end` and `/admin/new/content`: the forms that make a surface (three things, or a project
/// handed over as a zip) and a kind of content, for whoever may build.
pub async fn new_page(app: Office, Extension(user): Extension<AdminUser>, Path(what): Path<String>, Query(q): Query<Vec<(String, String)>>) -> Response {
    blocking(move || {
        // A kind of content is any admin's to make; a surface, theirs who has the whole environment.
        if !matches!(what.as_str(), "end" | "content") || user.role != "builder" || (what == "end" && !user.whole()) {
            return Err(Out::Fail(StatusCode::NOT_FOUND, "没有这个页面。".into()));
        }
        // Only system `site` has a site of its own to put a project into.
        let ctx = json!({ "what": what, "root": app.sys.name == crate::systems::SITE, "error": content::said_error(&user, &q), "kept": crate::blobs::kept_line(&app.sys.home) });
        Ok(Out::Page(StatusCode::OK, "new.html", content::shell(&app, &user, &format!("new:{what}"), ctx)))
    })
    .await
}

/// A surface's basics: what it is called, who may enter, where it is, and its removal. An admin's page: an editor
/// changes nothing of a surface, and is not shown the page.
fn basics_page(app: &Office, user: &AdminUser, end: &str, q: &[(String, String)]) -> Result<Out, Out> {
    if user.role != "builder" {
        return Err(Out::Fail(StatusCode::NOT_FOUND, "没有这个页面。".into()));
    }
    let found = {
        let conn = app.sys.conn();
        super::admin::ends_of(&app.sys, &conn, &app.name(&conn, true), &|n| crate::ends::url(app, n)).into_iter().find(|e| e["name"] == end)
    };
    let this = found.ok_or_else(|| Out::Fail(StatusCode::NOT_FOUND, "没有这个端。".into()))?;
    let ctx = json!({ "end": this, "can_build": true, "can_remove": user.whole(), "error": content::said_error(user, q), "done": q.iter().any(|(k, _)| k == "done") });
    Ok(Out::Page(StatusCode::OK, "basics.html", content::shell(app, user, &format!("a:{end}"), ctx)))
}

/// `GET /admin/e/<end>/basics`.
pub async fn basics(app: Office, Extension(user): Extension<AdminUser>, Path(end): Path<String>, Query(q): Query<Vec<(String, String)>>) -> Response {
    blocking(move || basics_page(&app, &user, &end, &q)).await
}

/// `GET /admin/basics`: the site's.
pub async fn basics_site(app: Office, Extension(user): Extension<AdminUser>, Query(q): Query<Vec<(String, String)>>) -> Response {
    blocking(move || basics_page(&app, &user, "", &q)).await
}

/// `POST /admin/env/collection`: makes a kind of content from its name and its fields (`ft` title, `fk` kind,
/// `fo` options, one of each per field; rows left empty are skipped).
pub async fn collection_new(app: Office, Extension(user): Extension<AdminUser>, req: Request) -> Response {
    let posted = match content::checked(&user, req).await {
        Ok(p) => p,
        Err(o) => return o.into_response(),
    };
    blocking(move || {
        let title = match named(posted.one("title"), "给这种内容起个名字，比如 报名表。") {
            Ok(t) => t,
            Err(e) => return Ok(failed(&user, NEW_CONTENT, &e)),
        };
        let many = |k: &str| posted.fields.get(k).cloned().unwrap_or_default();
        let (titles, kinds, options) = (many("ft"), many("fk"), many("fo"));
        let mut fields: Vec<Value> = vec![];
        for (i, ft) in titles.iter().enumerate() {
            if ft.trim().is_empty() {
                continue;
            }
            let ft = match named(ft, "") {
                Ok(t) => t,
                Err(e) => return Ok(failed(&user, NEW_CONTENT, &e)),
            };
            let taken = |n: &str| fields.iter().any(|f| f["name"] == n);
            let name = name_for(ft, 'f', &taken);
            match field(&name, ft, kinds.get(i).map_or("text", String::as_str), options.get(i).map_or("", String::as_str)) {
                Ok(f) => fields.push(f),
                Err(e) => return Ok(failed(&user, NEW_CONTENT, &e)),
            }
        }
        if fields.is_empty() {
            fields.push(json!({ "name": "title", "title": "标题", "type": "text", "required": true }));
        }
        let name = {
            let conn = app.sys.conn();
            name_for(title, 'c', &|n| crate::changes::collection_view(&conn, n).ok().flatten().is_some())
        };
        match content::tool(&app, &user, "create_collection", json!({ "name": name, "title": title, "fields": fields, "note": NOTE })) {
            Ok(_) => Ok(Out::Go(format!("/admin/c/{name}"))),
            Err(e) => Ok(failed(&user, NEW_CONTENT, &e)),
        }
    })
    .await
}

/// `POST /admin/c/<name>/field`: adds one field to a kind of content.
pub async fn field_add(app: Office, Extension(user): Extension<AdminUser>, Path(name): Path<String>, req: Request) -> Response {
    let posted = match content::checked(&user, req).await {
        Ok(p) => p,
        Err(o) => return o.into_response(),
    };
    blocking(move || {
        let back = format!("/admin/c/{name}");
        let title = match named(posted.one("title"), "给新字段起个名字，比如 电话。") {
            Ok(t) => t,
            Err(e) => return Ok(failed(&user, &back, &e)),
        };
        let def = match crate::changes::effective_def(&app.sys.conn(), &name) {
            Ok(d) => d,
            Err(e) => return Ok(failed(&user, &back, &e)),
        };
        // Everything a field can be, as the form that changes one reads it (`shape::typed`).
        let f = match super::shape::typed(&app, &posted, &name_for(title, 'f', &|n| def.field(n).is_some()), title, None) {
            Ok(f) => f,
            Err(e) => return Ok(failed(&user, &back, &e)),
        };
        match content::tool(&app, &user, "update_collection", json!({ "name": name, "add_fields": [f], "note": NOTE })) {
            Ok(_) => Ok(Out::Go(back)),
            Err(e) => Ok(failed(&user, &back, &super::shape::plain(&def, &f, &e))),
        }
    })
    .await
}

/// `POST /admin/c/<name>/about`: what a kind of content is called, and the group it sits under in the admin's
/// own navigation (empty: on its own).
pub async fn collection_about(app: Office, Extension(user): Extension<AdminUser>, Path(name): Path<String>, req: Request) -> Response {
    let posted = match content::checked(&user, req).await {
        Ok(p) => p,
        Err(o) => return o.into_response(),
    };
    blocking(move || {
        let back = format!("/admin/c/{name}");
        let title = match named(posted.one("title"), "名字不能空着。") {
            Ok(t) => t,
            Err(e) => return Ok(failed(&user, &back, &e)),
        };
        if let Err(e) = named(posted.one("group"), "").or_else(|e| if posted.one("group").trim().is_empty() { Ok("") } else { Err(e) }) {
            return Ok(failed(&user, &back, &e));
        }
        match content::tool(&app, &user, "update_collection", json!({ "name": name, "title": title, "group": posted.one("group").trim(), "note": NOTE })) {
            Ok(_) => Ok(Out::Go(back)),
            Err(e) => Ok(failed(&user, &back, &e)),
        }
    })
    .await
}

// ---- the site's navigation ----

/// The file that holds the navigation of the page at `address`: the page's own file when the links are written
/// there, else the layout (or fragment) it pulls in that has them; failing that, the home page's.
pub(super) fn nav_file(conn: &crate::db::Connection, address: &str) -> Result<Option<(String, String)>, String> {
    let rel = address.split(['?', '#']).next().unwrap_or_default().trim_start_matches('/');
    let mut files = crate::pages::candidates(rel);
    files.push("index.html".into());
    for file in files {
        if site::check_path(&file).is_err() || site::is_binary(&file) {
            continue;
        }
        let Some(source) = site::file(conn, Mode::Preview, &file)? else { continue };
        if !canvas::nav_links(&source).is_empty() {
            return Ok(Some((file, source)));
        }
        for pulled in site::referenced(&source) {
            if let Some(inner) = site::file(conn, Mode::Preview, &pulled)?.filter(|s| !canvas::nav_links(s).is_empty()) {
                return Ok(Some((pulled, inner)));
            }
        }
    }
    Ok(None)
}

/// `GET /admin/navlinks?p=<page address>`: the links of the site's navigation as the workbench lists them, a
/// fragment of HTML.
pub async fn nav_list(app: Office, Extension(user): Extension<AdminUser>, Query(q): Query<Vec<(String, String)>>) -> Response {
    blocking(move || {
        let address = q.iter().find(|(k, _)| k == "p").map_or("/", |(_, v)| v.as_str());
        let found = nav_file(&app.sys.conn(), address).map_err(internal)?;
        let links: Vec<Value> = found
            .iter()
            .flat_map(|(file, source)| canvas::nav_links(source).into_iter().map(move |(n, text, href)| json!({ "src": format!("{file}#{n}"), "text": text, "href": href })))
            .collect();
        let lang = crate::i18n::Lang::of_prefs(&user.prefs);
        Ok(Out::Page(StatusCode::OK, "navlinks.html", json!({ "links": links, "found": found.is_some(), "lang": lang.code() })))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_read_out_of_what_was_typed_or_made_up() {
        assert_eq!(slug("/Teacher desk/").as_deref(), Some("teacher_desk"));
        assert_eq!(slug("老师端"), None);
        assert_eq!(slug("9lives"), None);
        let taken = |n: &str| n == "teacher" || n == "e1";
        assert_eq!(name_for("teacher", 'e', &taken), "e2");
        assert_eq!(name_for("老师端", 'e', &taken), "e2");
        assert_eq!(name_for("shop", 'e', &taken), "shop");
    }

    #[test]
    fn a_name_is_something_a_person_can_read() {
        assert_eq!(named("  老师端 ", "ask"), Ok("老师端"));
        assert_eq!(named("   ", "ask"), Err("ask".to_string()));
        for bad in ["\u{0}", "a\u{0}b", "\u{202e}反向文字", "x\ny", &"长".repeat(81)] {
            assert!(named(bad, "ask").is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_list_of_choices_needs_its_choices() {
        assert_eq!(field("f1", "年级", "select", "一年级，二年级、三年级").unwrap()["options"], json!(["一年级", "二年级", "三年级"]));
        assert!(field("f1", "年级", "select", " ").is_err());
        assert!(field("f1", "x", "relation", "").is_err());
    }
}
