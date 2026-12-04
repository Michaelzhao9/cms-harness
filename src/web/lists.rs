//! 网页内容: what recognizing found written in the pages of a site that came in as it was, edited as content. Each
//! list (a family of pages) shows its rows; a row's page, and a page in no list, has a form of what it shows.
//! Saving writes each value changed into the page where the list reads it, through the canvas's functions
//! (`recognize::write_field`), as a draft of that page and nothing else: the review publishes it, or discards it.
//! A picture is replaced on 网站图片's terms (its 换一张, sent from here); a rich text is written on the page itself,
//! on the canvas. The form reads that page and the lens, never the whole surface.

use super::content::{blocking, checked, internal, param, query_string, shell, Out, Params};
use super::session::AdminUser;
use super::simple::failed;
use super::Office;
use crate::recognize::Editable;
use crate::site::Mode;
use axum::extract::{Query, Request};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Extension;
use serde_json::{json, Value};

/// Rows shown on one page of a list.
const PAGE: usize = 50;
/// The list screen's own address, and a page's form's.
const HERE: &str = "/admin/lists";
const ITEM: &str = "/admin/lists/item";
/// The note a draft written from a form is saved with.
const NOTE: &str = "在「网页内容」里改了";

/// Rich text `html` of page `page` with each picture it shows at the address the drafts are shown by
/// (`/_hc/preview/<token>/`): its frame is a page of its own, where an address of the site leads nowhere.
fn pictures_shown(end: &str, page: &str, token: &str, html: &str) -> String {
    let mut out = html.to_string();
    for tag in crate::canvas::tags(html).iter().rev().filter(|t| t.name == "img") {
        let src = crate::canvas::attrs(html, tag).into_iter().find(|a| a.name == "src");
        if let Some((a, p)) = src.and_then(|a| crate::recognize::site_path(end, page, &a.value).map(|p| (a, p))) {
            out.replace_range(a.range.0..a.range.1, &format!(" src=\"/_hc/preview/{token}/{}\"", crate::canvas::attr(&p)));
        }
    }
    out
}

/// The form of page `page` of surface `end`.
fn item_href(end: &str, page: &str) -> String {
    format!("{ITEM}{}", query_string(&[("end", end), ("page", page)]))
}

/// The lens as the drafts have it (`Value::Null` for none).
fn lens(conn: &crate::db::Connection) -> Value {
    crate::site::file(conn, Mode::Preview, crate::recognize::LENS).ok().flatten().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null)
}

/// `GET /admin/lists`: the lists of a surface (`end`), one (`list`) at a time, its rows a page (`page`) at a time;
/// `list=pages` is the pages in no list.
pub async fn page(app: Office, Extension(user): Extension<AdminUser>, Query(params): Query<Params>) -> Response {
    blocking(move || show(&app, &user, &params)).await
}

fn show(app: &Office, user: &AdminUser, params: &Params) -> Result<Out, Out> {
    let end = param(params, "end").trim().to_string();
    let conn = app.sys.read();
    if crate::reach::Reach::of(&conn, &user.actor()).is_some_and(|r| !r.end(&end)) {
        return Err(Out::Fail(StatusCode::FORBIDDEN, "这个端不在你管的范围里。".into()));
    }
    let seen = crate::recognize::seen_on(&app.sys, &conn, &end).map_err(internal)?;
    let asked = param(params, "list");
    let chosen = seen.lists.iter().find(|(s, _, _)| s["id"] == asked).or(seen.lists.first().filter(|_| asked != "pages"));
    let id = chosen.map(|(s, _, _)| s["id"].as_str().unwrap_or_default().to_string()).unwrap_or_else(|| "pages".into());
    let here = |list: &str, page: usize| format!("{HERE}{}", query_string(&[("end", &end), ("list", list), ("page", &if page > 1 { page.to_string() } else { String::new() })]));
    let mut tabs: Vec<Value> = seen.lists.iter().map(|(s, _, pages)| json!({ "href": here(s["id"].as_str().unwrap_or_default(), 1), "name": s["name"], "count": pages.len(), "on": s["id"] == id.as_str() })).collect();
    if !seen.other_pages.is_empty() {
        tabs.push(json!({ "href": here("pages", 1), "word": "其它页面", "count": seen.other_pages.len(), "on": id == "pages" }));
    }
    let total = chosen.map_or(seen.other_pages.len(), |(_, _, pages)| pages.len());
    let pages_of = total.div_ceil(PAGE).max(1);
    let at = param(params, "page").parse::<usize>().unwrap_or(1).clamp(1, pages_of);
    let (columns, rows) = match chosen {
        Some(_) => {
            let read = crate::recognize::read(&app.sys, &conn, &end, PAGE, (at - 1) * PAGE, Some(&id)).map_err(internal)?;
            let token = super::session::issue_preview(&app.ledger().conn(), &user.token_hash, &app.sys.name).map_err(internal)?;
            table(&read["lists"][0], &end, &token)
        }
        None => {
            let rows = seen.other_pages.iter().skip((at - 1) * PAGE).take(PAGE).map(|n| {
                let page = &seen.pages[*n as usize];
                json!({ "page": page, "href": item_href(&end, page), "title": page })
            });
            (vec![], rows.collect())
        }
    };
    drop(conn);
    let pager = (pages_of > 1).then(|| json!({ "page": at, "pages": pages_of, "prev": (at > 1).then(|| here(&id, at - 1)), "next": (at < pages_of).then(|| here(&id, at + 1)) }));
    let ctx = json!({ "tabs": tabs, "columns": columns, "rows": rows, "total": total, "pager": pager, "pages_tab": id == "pages" });
    Ok(Out::Page(StatusCode::OK, "lists.html", shell(app, user, "lists", ctx)))
}

/// A list's rows as the screen shows them: its title, its first picture, and two more of its fields.
fn table(list: &Value, end: &str, token: &str) -> (Vec<Value>, Vec<Value>) {
    let fields = list["fields"].as_array().cloned().unwrap_or_default();
    let title = fields.iter().find(|f| f["role"] == "title").or(fields.iter().find(|f| f["kind"] == "text"));
    let picture = fields.iter().find(|f| matches!(f["kind"].as_str(), Some("picture" | "pictures")));
    let more: Vec<&Value> = fields.iter().filter(|f| Some(*f) != title && matches!(f["kind"].as_str(), Some("text" | "number" | "date" | "choice" | "email"))).take(2).collect();
    let columns = more.iter().map(|f| f["name"].clone()).collect();
    let id = |f: Option<&Value>| f.and_then(|f| f["id"].as_str()).unwrap_or_default().to_string();
    let rows = list["rows"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|r| {
            let page = r["page"].as_str().unwrap_or_default();
            let shown = &r["values"][id(picture)];
            let first = shown.as_array().and_then(|a| a.first()).unwrap_or(shown);
            json!({
                "page": page,
                "href": item_href(end, page),
                "title": r["values"][id(title)].as_str().filter(|t| !t.is_empty()).unwrap_or(page),
                "src": first.as_str().map(|p| format!("/_hc/preview/{token}/{p}")),
                "cells": more.iter().map(|f| &r["values"][id(Some(*f))]).collect::<Vec<_>>(),
            })
        })
        .collect();
    (columns, rows)
}

/// What a place of a page is called where a form says it writes it too.
fn place_word(place: &str) -> &'static str {
    let el = place.rsplit('/').find(|s| !s.starts_with('#')).unwrap_or_default();
    match () {
        _ if place.starts_with("/html[1]/head[1]/title[") => "页面标题",
        _ if place.ends_with("@alt") => "图片说明",
        _ if place.ends_with("@href") => "链接",
        _ if ["h1", "h2", "h3", "h4", "h5", "h6"].iter().any(|h| el.starts_with(h) && el[h.len()..].starts_with(['.', '['])) => "标题",
        _ => "文字",
    }
}

/// The page whose places a page in no list is told apart from: a page of one of the surface's lists.
fn other_page(conn: &crate::db::Connection, lens: &Value, end: &str, page: &str) -> Option<String> {
    let mut samples = lens["families"].as_array()?.iter().filter(|f| f["end"] == end).flat_map(|f| f["sample_pages"].as_array().into_iter().flatten()).filter_map(Value::as_str);
    let other = samples.find(|p| *p != page)?;
    crate::site::file(conn, Mode::Preview, other).ok().flatten()
}

/// What a page's form edits: the fields of its list, else its own places under its headings (`page_fields`).
fn fields_of(conn: &crate::db::Connection, lens: &Value, end: &str, page: &str, html: &str) -> (Option<Value>, Vec<(String, Vec<Editable>)>) {
    match crate::recognize::family_of(lens, end, page, html) {
        Some(family) => (Some(family.clone()), vec![(String::new(), crate::recognize::editable(family, html))]),
        None => {
            let other = other_page(conn, lens, end, page);
            (None, crate::recognize::page_fields(html, other.as_deref(), crate::recognize::title_suffix_of(lens, end, html).as_deref()))
        }
    }
}

/// `GET /admin/lists/item?end=…&page=…`: the form of one page.
pub async fn item(app: Office, Extension(user): Extension<AdminUser>, Query(params): Query<Params>) -> Response {
    blocking(move || form(&app, &user, &params)).await
}

fn form(app: &Office, user: &AdminUser, params: &Params) -> Result<Out, Out> {
    let (end, page) = (param(params, "end").trim().to_string(), param(params, "page").to_string());
    let conn = app.sys.read();
    if crate::reach::Reach::of(&conn, &user.actor()).is_some_and(|r| !r.end(&end) || !r.file(&page)) {
        return Err(Out::Fail(StatusCode::FORBIDDEN, "这个页面不在你管的范围里。".into()));
    }
    let gone = || Out::Fail(StatusCode::NOT_FOUND, "网站里没有这个页面了。".into());
    let html = crate::site::file(&conn, Mode::Preview, &page).ok().flatten().filter(|_| crate::canvas::page_template(&page)).ok_or_else(gone)?;
    let lens = lens(&conn);
    let (family, groups) = fields_of(&conn, &lens, &end, &page, &html);
    let token = super::session::issue_preview(&app.ledger().conn(), &user.token_hash, &app.sys.name).map_err(internal)?;
    drop(conn);
    let field = |e: &Editable| {
        let kind = e.field["kind"].as_str().unwrap_or("text");
        let name = e.field["name"].as_str().unwrap_or(crate::recognize::role_word(e.field["role"].as_str().unwrap_or_default()));
        let mut copies: Vec<&str> = e.copies.iter().map(|p| place_word(p)).collect();
        copies.dedup();
        let pictures: Vec<Value> = match kind {
            "picture" | "pictures" => e
                .values
                .iter()
                .filter_map(|v| crate::recognize::site_path(&end, &page, v))
                .map(|p| json!({ "path": p, "src": format!("/_hc/preview/{token}/{p}"), "swap": super::pictures::format_of(&p).is_ok() && !crate::canvas::server_file(&p) }))
                .collect(),
            _ => vec![],
        };
        let value = if kind == "rich_text" { pictures_shown(&end, &page, &token, &e.value) } else { e.value.clone() };
        json!({ "id": e.field["id"], "name": name, "kind": kind, "value": value, "lost": e.lost, "copies": copies, "more": e.copies.len(), "pictures": pictures, "values": e.field["values"] })
    };
    let sections: Vec<Value> = groups.iter().map(|(heading, fields)| json!({ "heading": heading, "fields": fields.iter().map(field).collect::<Vec<_>>() })).collect();
    let back = match &family {
        Some(f) => format!("{HERE}{}", query_string(&[("end", &end), ("list", f["id"].as_str().unwrap_or_default())])),
        None => format!("{HERE}{}", query_string(&[("end", &end), ("list", "pages")])),
    };
    let ctx = json!({
        "end": end,
        "page": page,
        "here": item_href(&end, &page),
        "list": family.as_ref().map(|f| &f["name"]),
        "back": back,
        "sections": sections,
        "canvas": super::chat::place(&crate::changes::Target::File(page.clone())),
        "can_edit": user.actor().can(crate::auth::Scope::Structure),
        "saved": param(params, "saved") == "1",
        "done": param(params, "done") == "1",
        "error": super::content::said_error(user, params),
    });
    Ok(Out::Page(StatusCode::OK, "lists_item.html", shell(app, user, "lists", ctx)))
}

/// `POST /admin/lists/item`: each value of the form changed (`v:<field>`, against `was:<field>`, what the form
/// showed) written into the page, in one draft of it; nothing when any one cannot be. Back to the form, saved or
/// with what went wrong.
pub async fn save(app: Office, Extension(user): Extension<AdminUser>, req: Request) -> Response {
    let posted = match checked(&user, req).await {
        Ok(p) => p,
        Err(o) => return o.into_response(),
    };
    blocking(move || {
        let (end, page) = (posted.one("end").trim().to_string(), posted.one("page").to_string());
        let back = item_href(&end, &page);
        super::pictures::may(&app, &user, &[&page])?;
        let conn = app.sys.conn();
        let Some(html) = crate::site::file(&conn, Mode::Preview, &page).ok().flatten().filter(|_| crate::canvas::page_template(&page)) else {
            return Ok(failed(&user, &back, "网站里没有这个页面了。"));
        };
        let lens = lens(&conn);
        let family = match fields_of(&conn, &lens, &end, &page, &html) {
            (Some(family), _) => family,
            (None, groups) => json!({ "fields": groups.into_iter().flat_map(|(_, fs)| fs.into_iter().map(|e| e.field)).collect::<Vec<_>>() }),
        };
        // A page wrapped as it came is its own file: its `{` is text.
        let template = crate::site::as_is(&conn, Mode::Preview, &page).is_none();
        let mut keys: Vec<&String> = posted.fields.keys().filter(|k| k.starts_with("v:")).collect();
        keys.sort();
        let mut out = html.clone();
        for key in keys {
            let id = &key[2..];
            let (new, was) = (posted.one(key), posted.one(&format!("was:{id}")));
            if new.split_whitespace().eq(was.split_whitespace()) {
                continue;
            }
            match crate::recognize::write_field(&family, &page, &out, id, was, new, template) {
                Ok((written, _)) => out = written,
                Err(why) => return Ok(failed(&user, &back, &why)),
            }
        }
        if out != html {
            if let Err(why) = crate::site::check_written(&conn, &page, &out) {
                return Ok(failed(&user, &back, &why));
            }
            let tx = conn.unchecked_transaction().map_err(|e| internal(format!("写入失败：{e}")))?;
            crate::changes::stage_file(&tx, &user.actor(), &page, &out, &format!("{NOTE} {page}")).map_err(internal)?;
            tx.commit().map_err(|e| internal(format!("写入失败：{e}")))?;
        }
        Ok(Out::Go(format!("{back}&saved=1")))
    })
    .await
}
