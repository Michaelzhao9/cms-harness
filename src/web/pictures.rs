//! 网站图片: the picture files of a site that came in as it was, grouped by where they show: on every page, in a
//! field of a list, on other pages, only in a stylesheet, nowhere. Each can be replaced where it is (换一张: new
//! bytes at the same path; no page changes) or in one place only (只换这一处: a new file beside it, and that one
//! `<img>` drafted to show it). What is shown is what recognizing sees (`recognize::seen_on`); bytes are read
//! through `site::stored` and written through `changes::stage_bytes`, so how a binary is kept never matters here.
//! A replacement is a draft like any other: taken back by discarding it before publishing.

use super::content::{blocking, checked, internal, param, query_string, shell, Out, Params, Posted};
use super::session::AdminUser;
use super::simple::failed;
use super::Office;
use crate::recognize::{Picture, Seen};
use crate::site::Mode;
use axum::extract::{Query, Request};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Extension;
use serde_json::{json, Value};

/// Pictures shown on one page of the screen.
const PAGE: usize = 48;
/// The places offered for 只换这一处, at most, read from this many pages that name the picture at most.
const PLACES: usize = 30;
/// The screen's own address.
const HERE: &str = "/admin/pictures";

/// Changing a page's pictures is changing the page: as the canvas asks, and within the person's surfaces.
pub(super) fn may(app: &Office, user: &AdminUser, paths: &[&str]) -> Result<(), Out> {
    if !user.actor().can(crate::auth::Scope::Structure) {
        return Err(Out::Fail(StatusCode::FORBIDDEN, "你的角色不能改网页里的图片。".into()));
    }
    if let Some(reach) = crate::reach::Reach::of(&app.sys.read(), &user.actor()) {
        if paths.iter().any(|p| !reach.file(p)) {
            return Err(Out::Fail(StatusCode::FORBIDDEN, "这张图片不在你管的端里。".into()));
        }
    }
    Ok(())
}

/// Where a picture shows, as the screen groups it: its key and what a person reads. A list's name and a field's
/// name are the site's own words, shown as written; the screen's own words (`word`) are translated.
fn group_of(p: &Picture, seen: &Seen) -> (String, Value) {
    // A field a person hid is not offered; a picture both languages' rows show goes with the root's language.
    let fields = p.used_by.iter().filter_map(|(l, page, f)| {
        let (summary, family, _) = &seen.lists[*l as usize];
        let id = &family["fields"][*f as usize]["id"];
        let field = summary["fields"].as_array()?.iter().find(|x| x["id"] == *id)?;
        Some((seen.pages[*page as usize].matches('/').count(), summary, family, field))
    });
    if let Some((_, summary, family, field)) = fields.min_by_key(|x| x.0) {
        let name = field["name"].as_str().unwrap_or_default();
        let label = match field["named"] != false {
            true => json!({ "list": summary["name"], "field": name }),
            false => json!({ "list": summary["name"], "word": name }),
        };
        return (format!("f:{}:{}", family["id"].as_str().unwrap_or_default(), field["id"].as_str().unwrap_or_default()), label);
    }
    let pages = seen.pages.len();
    let (key, word) = if pages >= 2 && p.pages.len() * 5 >= pages * 4 {
        ("every", "每页都有")
    } else if !p.pages.is_empty() {
        ("pages", "页面上的")
    } else if !p.stylesheets.is_empty() {
        ("css", "样式表")
    } else {
        ("unused", "没用到的")
    };
    (key.into(), json!({ "word": word }))
}

/// Where picture `p` shows in an `<img>`: (page, element number as the canvas counts them), on the first
/// `PLACES` pages that name it, the root's first.
fn places_of(conn: &crate::db::Connection, end: &str, seen: &Seen, p: &Picture) -> Vec<(String, usize)> {
    let mut pages: Vec<&str> = p.pages.iter().map(|n| seen.pages[*n as usize].as_str()).collect();
    pages.sort_by_key(|page| page.matches('/').count());
    let mut out = vec![];
    for page in pages.into_iter().take(PLACES) {
        let Ok(Some(html)) = crate::site::file(conn, Mode::Preview, page) else { continue };
        out.extend(crate::recognize::shown_at(end, page, &html, &p.path).into_iter().map(|(n, _)| (page.to_string(), n)));
    }
    out.truncate(PLACES);
    out
}

/// `GET /admin/pictures`: the pictures of a surface (`end`), one group (`group`) at a time.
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
    let grouped: Vec<(String, Value)> = seen.pictures.iter().map(|p| group_of(p, &seen)).collect();
    // The groups in the order a person looks for them: on every page, then each field, then the rest.
    let rank = |k: &str| match k {
        "every" => 0,
        "pages" => 2,
        "css" => 3,
        "unused" => 4,
        _ => 1,
    };
    let mut groups: Vec<(String, Value, usize)> = vec![];
    for (k, words) in &grouped {
        match groups.iter_mut().find(|(g, _, _)| g == k) {
            Some(g) => g.2 += 1,
            None => groups.push((k.clone(), words.clone(), 1)),
        }
    }
    groups.sort_by(|a, b| rank(&a.0).cmp(&rank(&b.0)).then(a.1.to_string().cmp(&b.1.to_string())));
    let asked = param(params, "group");
    let group = groups.iter().find(|g| g.0 == asked).or(groups.first()).map(|g| g.0.clone()).unwrap_or_default();
    let chosen: Vec<&Picture> = seen.pictures.iter().zip(&grouped).filter(|(_, g)| g.0 == group).map(|(p, _)| p).collect();
    let pages_of = chosen.len().div_ceil(PAGE).max(1);
    let at = param(params, "page").parse::<usize>().unwrap_or(1).clamp(1, pages_of);
    let token = super::session::issue_preview(&app.ledger().conn(), &user.token_hash, &app.sys.name).map_err(internal)?;
    let here = |g: &str, page: usize| format!("{HERE}{}", query_string(&[("end", &end), ("group", g), ("page", &if page > 1 { page.to_string() } else { String::new() })]));
    let tabs: Vec<Value> = groups.iter().map(|(k, words, n)| json!({ "href": here(k, 1), "label": words, "count": n, "on": *k == group })).collect();
    let items: Vec<Value> = chosen
        .iter()
        .skip((at - 1) * PAGE)
        .take(PAGE)
        .map(|p| {
            let size = crate::site::stored(&conn, Mode::Preview, &p.path).ok().flatten().map(|s| s.size(&p.path));
            let places = places_of(&conn, &end, &seen, p);
            // A page with the picture in more than one place tells them apart by their order on it.
            let mut nth: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
            let options: Vec<Value> = places
                .iter()
                .map(|(page, n)| {
                    let k = nth.entry(page.as_str()).or_default();
                    *k += 1;
                    json!({ "value": format!("{page} {n}"), "page": page, "nth": *k })
                })
                .collect();
            let options: Vec<Value> = options
                .into_iter()
                .map(|mut o| {
                    if nth.get(o["page"].as_str().unwrap_or_default()) == Some(&1) {
                        o["nth"] = Value::Null;
                    }
                    o
                })
                .collect();
            json!({
                "path": p.path,
                "name": p.path.rsplit('/').next().unwrap_or_default(),
                "src": format!("/_hc/preview/{token}/{}", p.path),
                "kb": size.map(|n| n.div_ceil(1024)),
                "pages": p.pages.len(),
                "css": p.stylesheets.len(),
                "places": options,
                // A picture shown in one place only: 换一张 is that already.
                "one": !places.is_empty() && (places.len() >= 2 || p.pages.len() >= 2 || !p.stylesheets.is_empty()),
                "swap": format_of(&p.path).is_ok() && !crate::canvas::server_file(&p.path),
            })
        })
        .collect();
    drop(conn);
    let pager = (pages_of > 1).then(|| json!({ "page": at, "pages": pages_of, "prev": (at > 1).then(|| here(&group, at - 1)), "next": (at < pages_of).then(|| here(&group, at + 1)) }));
    let ctx = json!({
        "end": end,
        "back": here(&group, at),
        "tabs": tabs,
        "items": items,
        "total": seen.pictures.len(),
        "pager": pager,
        "can_edit": user.actor().can(crate::auth::Scope::Structure),
        "done": param(params, "done") == "1",
        "error": super::content::said_error(user, params),
    });
    let current = if end.is_empty() { "pictures".to_string() } else { format!("pictures:{end}") };
    Ok(Out::Page(StatusCode::OK, "pictures.html", shell(app, user, &current, ctx)))
}

/// The address of the screen a form was sent from, to go back to: one of its own, or a page's form of 网页内容
/// (`lists`), nothing else.
fn back_of(posted: &Posted) -> String {
    let back = posted.one("back");
    match [HERE, "/admin/lists/item"].iter().any(|at| back.strip_prefix(at).is_some_and(|rest| rest.is_empty() || rest.starts_with('?'))) {
        true => back.to_string(),
        false => HERE.to_string(),
    }
}

/// The format a picture at `path` is replaced with, when this screen can replace it: a binary file whose extension
/// names an image format. An SVG is text, written as text: not here.
pub(super) fn format_of(path: &str) -> Result<image::ImageFormat, String> {
    let ext = path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    image::ImageFormat::from_extension(&ext).filter(|_| crate::site::is_binary(path)).ok_or_else(|| format!("“{path}”这种图片（.{ext}）现在不能在这里换。"))
}

/// The picture sent with the form, if it is of the format `path`'s extension says (its bytes say what they are).
fn sent_for<'a>(posted: &'a Posted, path: &str) -> Result<&'a [u8], String> {
    let want = format_of(path)?;
    let (_, _, bytes) = posted.files.iter().find(|(input, _, _)| input == "file").ok_or("没有收到图片：请先选一张。")?;
    match image::guess_format(bytes) {
        Ok(got) if got == want => Ok(bytes),
        _ => Err(format!("要换成同一种格式的图片：这张是 .{}。", path.rsplit_once('.').map_or("", |(_, e)| e))),
    }
}

/// A file of the site that this screen may write: there now, and not the server's own (`canvas::server_file`).
fn known(conn: &crate::db::Connection, path: &str) -> Result<(), String> {
    match crate::site::stored(conn, Mode::Preview, path)?.is_some() && !crate::canvas::server_file(path) {
        true => Ok(()),
        false => Err(format!("网站里没有“{path}”这张图片：请刷新再换。")),
    }
}

fn failed_write(e: crate::db::Error) -> Result<String, Out> {
    Err(internal(format!("写入失败：{e}")))
}

/// A replacement: done, or what went wrong to show on the screen (`Ok`), or an answer of its own (`Err`).
type Act = fn(&Office, &AdminUser, &Posted) -> Result<(), Result<String, Out>>;

/// Runs a replacement posted from the screen, and goes back to it: with `done=1`, or with what went wrong.
async fn posted(app: Office, user: AdminUser, req: Request, act: Act) -> Response {
    let posted = match checked(&user, req).await {
        Ok(p) => p,
        Err(o) => return o.into_response(),
    };
    blocking(move || {
        let back = back_of(&posted);
        match act(&app, &user, &posted) {
            Ok(()) => Ok(Out::Go(format!("{back}{}done=1", if back.contains('?') { '&' } else { '?' }))),
            Err(Ok(why)) => Ok(failed(&user, &back, &why)),
            Err(Err(out)) => Err(out),
        }
    })
    .await
}

/// `POST /admin/pictures/replace`: new bytes for a picture file at its own path, drafted.
pub async fn replace(app: Office, Extension(user): Extension<AdminUser>, req: Request) -> Response {
    posted(app, user, req, |app, user, posted| {
        let path = posted.one("path");
        may(app, user, &[path]).map_err(Err)?;
        let conn = app.sys.conn();
        known(&conn, path).map_err(Ok)?;
        let bytes = sent_for(posted, path).map_err(Ok)?;
        let note = format!("在「网站图片」里换了 {path}");
        let tx = conn.unchecked_transaction().map_err(failed_write)?;
        crate::changes::stage_bytes(&tx, &user.actor(), path, bytes, &note).map_err(Ok)?;
        tx.commit().map_err(failed_write)
    })
    .await
}

/// A file name for the new picture beside `path` that nothing has yet: its name with `-2`, `-3`, … before the
/// extension, kept to letters, digits, `-` and `_`, so that it is written into a page as it is.
fn free_name(conn: &crate::db::Connection, path: &str) -> Result<(String, String), String> {
    let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
    let (stem, ext) = name.rsplit_once('.').unwrap_or((name, ""));
    let stem: String = stem.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
    let stem = if stem.is_empty() { "picture".to_string() } else { stem };
    let ext = ext.to_ascii_lowercase();
    let within = |file: &str| if folder.is_empty() { file.to_string() } else { format!("{folder}/{file}") };
    for k in 2..1000 {
        let free = format!("{stem}-{k}.{ext}");
        if crate::site::stored(conn, Mode::Preview, &within(&free))?.is_none() {
            return Ok((within(&free), free));
        }
    }
    Err("这个文件夹里同名的图片太多了。".into())
}

/// `POST /admin/pictures/one`: a picture for one `<img>` only: a new file beside the old one, and that element
/// drafted to show it; every other place keeps the old picture.
pub async fn one(app: Office, Extension(user): Extension<AdminUser>, req: Request) -> Response {
    posted(app, user, req, |app, user, posted| {
        let path = posted.one("path");
        let end = posted.one("end").trim();
        let (page, n) = posted.one("at").rsplit_once(' ').and_then(|(p, n)| Some((p, n.parse::<usize>().ok()?))).ok_or(Ok("先选要换的是哪一处。".to_string()))?;
        may(app, user, &[path, page]).map_err(Err)?;
        let conn = app.sys.conn();
        known(&conn, path).map_err(Ok)?;
        let bytes = sent_for(posted, path).map_err(Ok)?;
        let gone = || Ok("这张图片已经不在这个页面的这个地方了：请刷新再换。".to_string());
        let html = crate::site::file(&conn, Mode::Preview, page).map_err(Ok)?.filter(|_| crate::canvas::page_template(page));
        let html = html.ok_or_else(|| Ok(format!("网站里没有“{page}”这个页面了：请刷新再换。")))?;
        // As the page wrote the old one, with the file's name changed: the new file is in the same folder.
        let written = crate::recognize::shown_at(end, page, &html, path).into_iter().find(|(k, _)| *k == n).map(|(_, w)| w).ok_or_else(gone)?;
        let (new_path, free) = free_name(&conn, path).map_err(Ok)?;
        let written = written.split(['?', '#']).next().unwrap_or_default();
        let address = match written.rsplit_once('/') {
            Some((dir, _)) => format!("{dir}/{free}"),
            None => free,
        };
        let edited = crate::canvas::point_image(&html, n, &address).map_err(Ok)?;
        // The page names the new file where it named the old one, or nothing is written.
        if !crate::recognize::shown_at(end, page, &edited, &new_path).iter().any(|(k, _)| *k == n) {
            return Err(gone());
        }
        crate::site::check_written(&conn, page, &edited).map_err(Ok)?;
        let note = format!("在「网站图片」里只换了 {page} 的这一处");
        let tx = conn.unchecked_transaction().map_err(failed_write)?;
        crate::changes::stage_bytes(&tx, &user.actor(), &new_path, bytes, &note).map_err(Ok)?;
        crate::changes::stage_file(&tx, &user.actor(), page, &edited, &note).map_err(Ok)?;
        tx.commit().map_err(failed_write)
    })
    .await
}
