//! The live site of one system as static files, for any static host or CDN: every public page (page files and record pages),
//! every other published site file (scripts transpiled, as the site serves them), the uploads, `sitemap.xml`,
//! `robots.txt` and a `404.html`. Pages are fetched through the server's own router, so what is written is exactly
//! what a visitor gets. Forms, sign-in and the API still need the server; pages that use them are listed.
//!
//! And a system taken out of the harness whole (`take_out`): every 端's files, whatever its door, its data, its
//! people, the shape of the system and what its front end asks of a back end, for someone to run it with no harness.

use crate::Shared;
use serde_json::{json, Value};
use axum::http::{Request, StatusCode};
use std::path::{Path, PathBuf};
use tower::ServiceExt;

pub struct Summary {
    pub pages: usize,
    pub files: usize,
    pub uploads: usize,
    /// Pages with a form or sign-in link: on a static host they need the server for that part. The first `SHOWN`;
    /// how many in all.
    pub need_server: Vec<String>,
    pub need_server_all: usize,
    /// Addresses that were to be written and did not answer with a page or a file, each with what they answered:
    /// not written, and said. The first `SHOWN`; how many in all.
    pub skipped: Vec<String>,
    pub skipped_all: usize,
    /// Languages on a domain of their own, each a site of its own under `<dir>/<domain>/`.
    pub domains: Vec<String>,
}

/// How many of the pages a list of them names (`Summary`): a record's pages are many, and most often one template
/// says the same of each. The others are counted.
pub const SHOWN: usize = 50;

/// `item` onto a list of `Summary`, counted in `all`.
fn note(list: &mut Vec<String>, all: &mut usize, item: String) {
    *all += 1;
    if list.len() < SHOWN {
        list.push(item);
    }
}

/// A list of `Summary` as it is said: its names, and how many there were where there were more.
pub fn said(list: &[String], all: usize) -> String {
    match all > list.len() {
        true => format!("{} 等，共 {all} 个", list.join("、")),
        false => list.join("、"),
    }
}

/// Where a page's file goes: `/` and `/dir/` as `index.html`, `/about` as `about.html` (static hosts serve both
/// without the extension).
fn page_file(dir: &Path, path: &str) -> PathBuf {
    let rel = path.trim_start_matches('/');
    if rel.is_empty() || rel.ends_with('/') {
        dir.join(rel).join("index.html")
    } else {
        dir.join(format!("{rel}.html"))
    }
}

/// A page without the shield's trap link (`shield::TRAP`): on a host of its own nothing answers it.
fn untrapped(page: &str) -> std::borrow::Cow<'_, str> {
    let open = format!("<a href=\"{}", crate::shield::TRAP);
    match page.find(&open).and_then(|i| page[i..].find("</a>").map(|j| (i, i + j + "</a>".len()))) {
        Some((from, to)) => format!("{}{}", &page[..from], &page[to..]).into(),
        None => page.into(),
    }
}

/// What an address answered with: bytes made in memory, or a file beside the database (where, and its length), which
/// is copied to its place a piece at a time and never read, whatever its size (`put`). Only bytes are read as text
/// (a page, a script, the sitemap): a file beside the database holds a binary's bytes (`site::Stored::parse`), and
/// goes out as it is.
enum Got {
    Bytes(Vec<u8>),
    File(PathBuf, u64),
}

async fn get_on(app: &Shared, path: &str, host: Option<&str>) -> Result<(StatusCode, Got), String> {
    let uri = crate::routes::encode(path);
    let mut req = Request::get(uri.as_str());
    if let Some(h) = host {
        req = req.header(axum::http::header::HOST, h);
    }
    let req = req.body(axum::body::Body::empty()).map_err(|e| e.to_string())?;
    // The router never fails: its error type is Infallible.
    let resp = match crate::api::router(app.clone()).oneshot(req).await {
        Ok(r) => r,
        Err(never) => match never {},
    };
    let status = resp.status();
    // A file beside the database may be of any size: it is copied from there.
    if let Some((at, len)) = crate::pages::on_disk(&resp) {
        return Ok((status, Got::File(at.to_path_buf(), len)));
    }
    let body = axum::body::to_bytes(resp.into_body(), 64 << 20).await.map_err(|e| format!("读取 {path} 失败：{e}"))?;
    Ok((status, Got::Bytes(body.to_vec())))
}

/// Where the pages and files of a site are drawn from: the server's own router, which is exactly what a visitor
/// gets; or, for a take-out, a copy of the system (`live_copy`) drawn as the live site draws a page for someone
/// not signed in.
enum Source<'a> {
    Router,
    Copy(&'a crate::System),
}

impl Source<'_> {
    async fn get(&self, app: &Shared, path: &str, host: Option<&str>) -> Result<(StatusCode, Got), String> {
        let Source::Copy(sys) = self else { return get_on(app, path, host).await };
        let resp = {
            // On a reader, as the live site draws a page.
            let conn = sys.read();
            conn.one_view();
            // Asked for as the router asks the site, the address as a browser sends it.
            let path = crate::routes::encode(path);
            let v = crate::pages::Visit { app, sys, conn: &conn, writes: conn.writes(), mode: crate::site::Mode::Live, base: "", path: &path, query: &[], if_none_match: None,
                framers: "'self'".into(), member: None, lang: crate::i18n::Lang::Zh, admin_url: "/admin".into(), host: host.unwrap_or_default().to_string(),
                accept_language: String::new(), site: Default::default() };
            v.respond()
        };
        let status = resp.status();
        // A file beside the database is copied from there, whatever its size; the rest is built in memory.
        if let Some((at, len)) = crate::pages::on_disk(&resp) {
            return Ok((status, Got::File(at.to_path_buf(), len)));
        }
        let body = axum::body::to_bytes(resp.into_body(), 64 << 20).await.map(|b| b.to_vec()).unwrap_or_default();
        Ok((status, Got::Bytes(body)))
    }
}

/// `rel`, a path as the site stores it, inside `dir`: never above it, never at a path of its own (`/etc/…`).
fn under(dir: &Path, rel: &str) -> Result<PathBuf, String> {
    match Path::new(rel).components().all(|c| matches!(c, std::path::Component::Normal(_))) {
        true => Ok(dir.join(rel)),
        false => Err(format!("不写到输出文件夹外面：站点文件“{rel}”的路径不在网站里。")),
    }
}

/// The paths of the live site files, in order.
fn published(conn: &crate::db::Connection) -> Result<Vec<String>, String> {
    conn.prepare("SELECT path FROM site_files WHERE published IS NOT NULL ORDER BY path")
        .and_then(|mut s| s.query_map([], |r| r.get(0))?.collect::<crate::db::Result<Vec<String>>>())
        .map_err(|e| format!("读取站点文件失败：{e}"))
}

fn write(to: &Path, bytes: &[u8]) -> Result<(), String> {
    ready(to)?;
    std::fs::write(to, bytes).map_err(|e| format!("写入 {} 失败：{e}", to.display()))
}

/// Every file goes inside the folder asked for: an address with a `..` in it never climbs out. Its folder is made.
fn ready(to: &Path) -> Result<(), String> {
    if to.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return Err(format!("不写到输出文件夹外面：{}", to.display()));
    }
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建目录 {} 失败：{e}", parent.display()))?;
    }
    Ok(())
}

/// `got` at `to`: its bytes written, or a file beside the database copied there a piece at a time (a copy, never a
/// link to the stored file), and refused if it is not as long as its row says.
fn put(to: &Path, got: &Got) -> Result<(), String> {
    let (at, len) = match got {
        Got::Bytes(bytes) => return write(to, bytes),
        Got::File(at, len) => (at, *len),
    };
    ready(to)?;
    let failed = |e: std::io::Error| format!("复制 {} 到 {} 失败：{e}", at.display(), to.display());
    let from = std::fs::File::open(at).map_err(failed)?;
    // A copy that breaks off (a full disk) leaves no part of it behind, as one of the wrong length does not.
    let copied = std::fs::File::create(to).and_then(|mut out| std::io::copy(&mut std::io::Read::take(from, len + 1), &mut out)).map_err(|e| {
        let _ = std::fs::remove_file(to);
        failed(e)
    })?;
    if copied != len {
        let _ = std::fs::remove_file(to);
        return Err(format!("{} 的内容不完整：应有 {len} 字节，有 {copied} 字节。", at.display()));
    }
    Ok(())
}

/// Writes system `sys`'s live site into `dir`. A system other than `site` is answered at its 端 alone: what of it
/// is in no 端 has no address, and the site's own files (`sitemap.xml`, `robots.txt`, the not-found page) are
/// `site`'s.
pub async fn export(app: &Shared, sys: &crate::System, dir: &Path) -> Result<Summary, String> {
    site(app, &Source::Router, sys, dir).await
}

/// `export`, its pages and files drawn from `src`, and listed as `sys` has them. A take-out (`Source::Copy`) writes
/// the files as they are stored instead of as they are served: a front end wrapped as it came goes out as it came,
/// and a script the site transpiles keeps its source with the built script beside it (`built`).
async fn site(app: &Shared, src: &Source<'_>, sys: &crate::System, dir: &Path) -> Result<Summary, String> {
    let site = sys.name == crate::systems::SITE;
    let take_out = matches!(src, Source::Copy(_));
    let live = crate::site::Mode::Live;
    let ends = crate::ends::load(&sys.conn(), false);
    let answered = |path: &str| site || ends.iter().any(|e| path.trim_start_matches('/').split('/').next() == Some(e.name.as_str()));
    let wrapped = |conn: &crate::db::Connection, path: &str| take_out && crate::site::as_is(conn, live, path.trim_start_matches('/')).is_some();
    let (mut pages, home, files, surfaces) = {
        let conn = sys.conn();
        // The pages, a piece at a time below: never all of them at once.
        let pages = crate::site::Pages::new(&conn, true)?;
        // Where a site has no home page of its own the harness draws its welcome, which leads to its back office:
        // not a page of the site. What a wrapped front end has goes out as its files, below.
        let home = crate::site::exists(&conn, live, "index.html");
        // Not a file of the site: the back end's folder, a function's source, a file held back (a take-out puts
        // those in a folder of their own), or one only members may open. A page's source is drawn, not served.
        let held = crate::site::held_list(&conn, crate::site::Mode::Live).ok_or("读不出哪些站点文件不给访客（held_back）：没有导出。")?;
        let files: Vec<String> = published(&conn)?
            .into_iter()
            .filter(|p| !p.ends_with(".html") || wrapped(&conn, p))
            .filter(|p| answered(p) && !crate::site::is_server_path(p) && !crate::func::is_fn_path(p) && !crate::ends::closed(&ends, p))
            .filter(|p| !held.contains(p))
            .collect();
        // Each place a `200.html` answers what has no file of its own: the site, then each 端.
        let surfaces: Vec<String> = site.then(String::new).into_iter().chain(ends.iter().map(|e| format!("{}/", e.name))).collect();
        (pages, home, files, surfaces)
    };
    // A take-out's scripts the site transpiles go out as they came, with what the site served beside them as
    // `<name>.js`; what names them is pointed there, so the site loads on a host that knows nothing of TypeScript.
    let transpiled: Vec<&String> = if take_out { files.iter().filter(|p| is_transpiled(p)).collect() } else { vec![] };
    let names: Vec<String> = transpiled.iter().filter_map(|p| p.rsplit('/').next().map(String::from)).collect();
    let mut summary = Summary { pages: 0, files: 0, uploads: 0, need_server: vec![], need_server_all: 0, skipped: vec![], skipped_all: 0, domains: vec![] };
    loop {
        // (path to fetch, host to send, path to write under `dir`)
        let piece: Vec<(String, Option<String>, String)> = {
            let conn = sys.conn();
            let Some(groups) = pages.next(&conn)? else { break };
            let mut piece = vec![];
            for (code, path, _) in groups.into_iter().flatten().filter(|(_, p, _)| answered(p)) {
                match pages.langs.as_ref().and_then(|l| l.get(&code)).and_then(|l| l.domain.clone()) {
                    Some(d) => {
                        if !summary.domains.contains(&d) {
                            summary.domains.push(d.clone());
                        }
                        piece.push((path.clone(), Some(d.clone()), format!("/{d}{path}")))
                    }
                    None => piece.push((path.clone(), None, path)),
                }
            }
            piece.retain(|(path, _, _)| (home || path != "/") && !wrapped(&conn, path));
            piece
        };
        for (path, host, to) in &piece {
            let (status, body) = src.get(app, path, host.as_deref()).await?;
            if status != StatusCode::OK {
                note(&mut summary.skipped, &mut summary.skipped_all, format!("{to}（{}）", status.as_u16()));
                continue;
            }
            let Got::Bytes(body) = body else {
                put(&page_file(dir, to), &body)?;
                summary.pages += 1;
                continue;
            };
            let text = String::from_utf8_lossy(&body);
            if text.contains("<form") || text.contains("/account/") {
                note(&mut summary.need_server, &mut summary.need_server_all, to.clone());
            }
            write(&page_file(dir, to), built(&untrapped(&text), &names).as_bytes())?;
            summary.pages += 1;
        }
    }
    let domains = summary.domains.clone();
    // A language on its own domain is a site of its own (`<dir>/<domain>/`): it gets the shared files too.
    let roots: Vec<PathBuf> = std::iter::once(dir.to_path_buf()).chain(domains.iter().map(|d| dir.join(d))).collect();
    let robots = site && !files.iter().any(|p| p == "robots.txt");
    for path in files.iter().map(|p| format!("/{p}")).chain(robots.then(|| "/robots.txt".to_string())) {
        let rel = path.trim_start_matches('/');
        let stored = if take_out && rel != "robots.txt" { stored(&sys.conn(), &sys.site_files(), rel)? } else { None };
        let body = match stored {
            Some(bytes) => bytes,
            None => {
                let (status, body) = src.get(app, &path, None).await?;
                if status != StatusCode::OK {
                    note(&mut summary.skipped, &mut summary.skipped_all, format!("{path}（{}）", status.as_u16()));
                    continue;
                }
                body
            }
        };
        let body = match body {
            Got::Bytes(b) if take_out && !names.is_empty() && !is_transpiled(rel) && (crate::site::is_script(rel) || rel.ends_with(".html")) => {
                Got::Bytes(built(&String::from_utf8_lossy(&b), &names).into_owned().into_bytes())
            }
            body => body,
        };
        // Hand edits made on a wrapped front end's page in the preview are the site's: the one stylesheet the
        // live site adds to the page, at the same place (`pages::Visit::page`).
        let body = match body {
            Got::Bytes(b) if take_out && rel.ends_with(".html") => Got::Bytes(with_hand_edits(&sys.conn(), rel, b)),
            body => body,
        };
        for root in &roots {
            put(&under(root, rel)?, &body)?;
        }
        summary.files += 1;
    }
    for path in transpiled {
        let Some(Got::Bytes(source)) = stored(&sys.conn(), &sys.site_files(), path)? else { continue };
        let body = crate::pages::transpiled(path, &String::from_utf8_lossy(&source))?;
        let body = built(&body, &names).into_owned();
        for root in &roots {
            write(&under(root, &format!("{path}.js"))?, body.as_bytes())?;
        }
        summary.files += 1;
    }
    for surface in &surfaces {
        let fallback = format!("{surface}{}", crate::site::FALLBACK);
        let wrapped = { take_out.then(|| crate::site::as_is(&sys.conn(), live, surface)).flatten() };
        let page = match wrapped {
            // As it came: its own `200.html` (copied with its files), or the home page of one that routes itself.
            Some((_, said)) => match files.contains(&fallback) || said["routes_itself"] != true {
                true => None,
                false => stored(&sys.conn(), &sys.site_files(), &format!("{surface}index.html"))?,
            },
            // What the live site answers at an address with no file there: its `200.html`, when it has one.
            None => match src.get(app, &format!("/{surface}__export_missing__"), None).await? {
                (StatusCode::OK, Got::Bytes(body)) => Some(Got::Bytes(built(&untrapped(&String::from_utf8_lossy(&body)), &names).into_owned().into_bytes())),
                (StatusCode::OK, file) => Some(file),
                _ => None,
            },
        };
        if let Some(page) = page {
            for root in &roots {
                put(&root.join(&fallback), &page)?;
            }
            summary.pages += 1;
        }
    }
    if site {
        // The site's own 404 page, for hosts that serve 404.html.
        let page = match src.get(app, "/__export_missing__", None).await?.1 {
            Got::Bytes(body) => Got::Bytes(built(&untrapped(&String::from_utf8_lossy(&body)), &names).into_owned().into_bytes()),
            file => file,
        };
        for root in &roots {
            put(&root.join("404.html"), &page)?;
        }
        // The sitemap as search engines read it, of the public pages alone, whatever `src` draws; past
        // `site::SITEMAP_MOST` addresses an index, with its files beside it.
        let (status, body) = get_on(app, "/sitemap.xml", None).await?;
        if status == StatusCode::OK {
            let parts = match &body {
                Got::Bytes(b) if b.windows(14).any(|w| w == b"<sitemapindex ") => String::from_utf8_lossy(b).matches("<sitemap>").count(),
                _ => 0,
            };
            for root in &roots {
                put(&root.join("sitemap.xml"), &body)?;
            }
            summary.files += 1;
            for k in 1..=parts {
                let name = format!("sitemap-{k}.xml");
                let (status, body) = get_on(app, &format!("/{name}"), None).await?;
                if status != StatusCode::OK {
                    note(&mut summary.skipped, &mut summary.skipped_all, format!("/{name}（{}）", status.as_u16()));
                    continue;
                }
                for root in &roots {
                    put(&root.join(&name), &body)?;
                }
                summary.files += 1;
            }
        }
    }
    // At the address its pages and its records name them by (`System::upload_url`): on any host they are found where
    // they were. Members' own (`m/`) are theirs, not the site's.
    let under = sys.upload_url().trim_start_matches('/').to_string();
    // A take-out puts them there once: a plain host would serve a copy under a language's domain as whatever its
    // name says (a visitor's SVG as a page), and its README gives that domain's server the site's lines instead.
    let upload_roots = if take_out { &roots[..1] } else { &roots[..] };
    if let Ok(entries) = std::fs::read_dir(sys.uploads()) {
        for e in entries.flatten() {
            if e.path().is_file() {
                for root in upload_roots {
                    std::fs::create_dir_all(root.join(&under)).map_err(|err| format!("复制上传文件失败：{err}"))?;
                    std::fs::copy(e.path(), root.join(&under).join(e.file_name())).map_err(|err| format!("复制上传文件失败：{err}"))?;
                }
                summary.uploads += 1;
            }
        }
    }
    Ok(summary)
}

/// Whether the site transpiles the script at `path` before it serves it.
fn is_transpiled(path: &str) -> bool {
    [".jsx", ".ts", ".tsx"].iter().any(|e| path.ends_with(e))
}

/// The live site file at `path` as it is stored: a binary decoded, or the file in `files` (the system's
/// `site-files`) that holds it, to be copied from there. `None` when there is none.
fn stored(conn: &crate::db::Connection, files: &Path, path: &str) -> Result<Option<Got>, String> {
    match crate::site::stored(conn, crate::site::Mode::Live, path)? {
        Some(crate::site::Stored::Blob(b)) => Ok(Some(Got::File(crate::site::blob_path(files, &b.blob), b.size))),
        Some(text) => text.bytes(path, files).map(|bytes| Some(Got::Bytes(bytes))),
        None => Ok(None),
    }
}

/// `text` with every quoted address whose file name is one of `names` (scripts a take-out writes built beside
/// their source as `<name>.js`) pointed at the built script.
// ponytail: matched by file name, not by the address resolved: two scripts of one name in different folders are
// both built, so either reading lands on a built script.
fn built<'a>(text: &'a str, names: &[String]) -> std::borrow::Cow<'a, str> {
    let mut out = std::borrow::Cow::Borrowed(text);
    for name in names {
        let mut next = String::with_capacity(out.len());
        let mut rest: &str = &out;
        while let Some(at) = rest.find(name.as_str()) {
            let end = at + name.len();
            let before = rest[..at].chars().next_back();
            let after = rest[end..].chars().next();
            next.push_str(&rest[..end]);
            if matches!(before, Some('/' | '"' | '\'' | '`')) && matches!(after, Some('"' | '\'' | '`' | '?' | '#')) {
                next.push_str(".js");
            }
            rest = &rest[end..];
        }
        next.push_str(rest);
        if next != *out {
            out = std::borrow::Cow::Owned(next);
        }
    }
    out
}

/// A wrapped front end's page `rel` as stored, with the hand edits the live site adds to it.
fn with_hand_edits(conn: &crate::db::Connection, rel: &str, body: Vec<u8>) -> Vec<u8> {
    let address = match rel.strip_suffix("index.html") {
        Some(dir) => format!("/{dir}"),
        None => format!("/{}", rel.trim_end_matches(".html")),
    };
    let Some(css) = crate::canvas::css(&crate::changes::setting(conn, crate::canvas::KEY, false), &address) else { return body };
    let mut html = String::from_utf8_lossy(&body).into_owned();
    html.insert_str(crate::canvas::sheet_at(&html), &format!("<style data-hc-canvas>{css}</style>"));
    html.into_bytes()
}

/// System `sys` as it is live, on a copy of its database at `at`, made for a take-out to read: every 端's door
/// open, so its pages are drawn as for anyone (the doors are said in `INTERFACE.md` instead); no `hosts` in
/// `appdata::SETTINGS`, so its front end names the servers it was written for, as it came; and no draft, so what
/// reads the drafts (`wrap::read_front_end`) reads what is live. Pages drawn on it are kept in its own cache,
/// never the live system's: a page drawn behind an open door never reaches a visitor.
///
/// The system's own database is copied to `own` at the same moment, when it is a SQLite file (one on a server stays
/// there), without the harness's objects in it (`appdata::without_record`). Whether the system's content is in it
/// (`owncoll::moved`), as the copy of data.db says, is returned with the copy.
// ponytail: the copy is made on the system's writer, which waits while it is made; make it on a connection of its own
// (as `backup` does) if a system ever grows large enough for that wait to be felt.
fn live_copy(sys: &crate::System, at: &Path, own: &Path) -> Result<(crate::System, bool), String> {
    let open = |at: &Path| crate::store::open(&at.to_string_lossy()).map_err(|e| format!("打不开数据库的副本：{e}"));
    let (conn, moved) = {
        let live = sys.conn();
        // What another program wrote there and data.db has not copied yet is in the pages drawn from the copy too.
        if crate::owncoll::moved::is_moved(&live)? {
            crate::owncoll::moved::catch_up_on(&live)?;
        }
        crate::backup::save_db(&live, at)?;
        let conn = open(at)?;
        let moved = crate::owncoll::moved::is_moved(&conn)?;
        // Under data.db's write lock, which a move into the system's database or out of it holds throughout
        // (`owncoll::moved::fill`): one that ended since the copy of data.db was taken is said, and nothing goes out.
        let lock = live.savepoint("hc_take_out").map_err(|e| e.to_string())?;
        if crate::owncoll::moved::is_moved(&live)? != moved {
            return Err(format!("没有拿出去：系统“{}”的内容刚好搬进或搬出了它自己的数据库，再拿一次。", sys.name));
        }
        if crate::appdata::file(&sys.home, &sys.name).is_some() {
            sys.app(&live)?.as_ref().ok_or("系统自己的数据现在开不了。")?;
            crate::appdata::copy(&sys.home, &sys.name, own)?;
        }
        drop(lock);
        (conn, moved)
    };
    if crate::appdata::file(&sys.home, &sys.name).is_some() {
        crate::appdata::without_record(own)?;
    }
    let fail = |e: crate::db::Error| format!("准备数据库的副本失败：{e}");
    conn.execute_batch("UPDATE site_files SET draft = NULL, draft_deleted = 0; UPDATE options SET draft = NULL, draft_deleted = 0;").map_err(fail)?;
    if let Value::Array(mut ends) = crate::changes::setting(&conn, crate::ends::KEY, false) {
        for e in ends.iter_mut().filter_map(Value::as_object_mut) {
            e.insert("enter".into(), json!("public"));
        }
        conn.execute("UPDATE options SET published = ?1 WHERE key = ?2", [json!(ends).to_string(), crate::ends::KEY.to_string()]).map_err(fail)?;
    }
    if let Some(mut said) = crate::site::file(&conn, crate::site::Mode::Live, crate::appdata::SETTINGS)?.and_then(|t| serde_json::from_str::<Value>(&t).ok()) {
        if let Some(o) = said.as_object_mut() {
            o.remove("hosts");
        }
        let stored = json!(said.to_string()).to_string();
        conn.execute("UPDATE site_files SET published = ?1 WHERE path = ?2", [stored, crate::appdata::SETTINGS.to_string()]).map_err(fail)?;
    }
    Ok((crate::System::new(&sys.name, sys.home.clone(), sys.dir.clone(), conn), moved))
}

/// What `take_out` wrote.
pub struct TakenOut {
    pub site: Summary,
    /// Tables of its own data (`data/app.db`).
    pub tables: usize,
    /// Collections, each a file in `data/collections/`.
    pub collections: usize,
    /// Accounts in `data/people.json`.
    pub people: usize,
    /// Addresses of its own back end that `INTERFACE.md` lists.
    pub calls: usize,
    /// Addresses its front end calls that the harness answered: each needs a replacement.
    pub harness: usize,
    /// Changes waiting to be published, which were not taken out.
    pub pending: usize,
}

/// One address the front end calls, for `INTERFACE.md`.
struct Call {
    /// Empty when only the address is known (found in the front end as it went out).
    method: String,
    address: String,
    /// The first `SHOWN` files it is in; how many more of the front end as it went out are (`harness_calls`).
    files: Vec<String>,
    more: usize,
    /// The code around the first place it is called: what it sends, what it reads of the answer.
    near: String,
    /// What answered it in the harness.
    answer: String,
}

/// System `sys` taken out of the harness into `dir`, to live on its own: what `README.md` (written by `readme`)
/// lists, its functions' code with it. Nothing of the harness goes with it: no ledger, no accounts of the back office,
/// no keys. Whoever takes it runs `standalone/server.mjs` or a back end of their own that answers what `INTERFACE.md`
/// lists. Written in a
/// folder beside `dir` and put in its place when all of it is there: a take-out that fails half-way leaves nothing
/// that looks done.
pub async fn take_out(app: &Shared, sys: &crate::System, dir: &Path) -> Result<TakenOut, String> {
    if dir.exists() && std::fs::read_dir(dir).map(|mut d| d.next().is_some()).unwrap_or(false) {
        return Err(format!("{} 不是空的：拿出去的东西要放进一个空文件夹。", dir.display()));
    }
    let name = dir.file_name().ok_or_else(|| format!("{} 不是一个文件夹的名字。", dir.display()))?.to_string_lossy().into_owned();
    let part = dir.with_file_name(format!(".{name}-{:016x}.part", rand::random::<u64>()));
    // A bare name (the command line's own target) has "" for its folder: the one it runs in.
    sweep(part.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new(".")), &name, &app.data_dir);
    // Account names and password hashes go in it: the owner's alone, as every copy of a database the harness makes
    // (`store::private_file`). What is made inside it is reached through it, and the rename keeps it.
    if let Some(parent) = part.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("建不了 {}：{e}", parent.display()))?;
    }
    let mut made = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut made, 0o700);
    made.create(&part).map_err(|e| format!("建不了 {}：{e}", part.display()))?;
    let copy = app.data_dir.join(format!(".take-out-{:016x}.db", rand::random::<u64>()));
    let done = whole(app, sys, &part, &copy).await;
    crate::backup::remove_db(&copy);
    let done = done.and_then(|t| {
        if dir.exists() {
            std::fs::remove_dir(dir).map_err(|e| format!("放不进 {}：{e}", dir.display()))?;
        }
        std::fs::rename(&part, dir).map_err(|e| format!("放不进 {}：{e}", dir.display()))?;
        Ok(t)
    });
    if done.is_err() {
        let _ = std::fs::remove_dir_all(&part);
    }
    done
}

/// What a take-out stopped half-way (Ctrl-C, a kill, a panic) left: its folder beside the one it was going into
/// (`.<name>-<16 hex>.part`) and its copy of the system's database (`.take-out-<16 hex>.db`), by those exact names,
/// once nothing has touched them for `STALE`. One still running, in this process or in another on the same data
/// folder (`cms-harness take-out` beside the server), is younger than that.
// ponytail: a take-out running longer than STALE would be swept from under itself; none comes near a day.
const STALE: std::time::Duration = std::time::Duration::from_secs(24 * 3600);

fn sweep(parent: &Path, name: &str, data: &Path) {
    let ours = |e: &std::fs::DirEntry, head: &str, tail: &str| {
        let file = e.file_name().to_string_lossy().into_owned();
        let named = file.strip_prefix(head).and_then(|r| r.strip_suffix(tail)).is_some_and(|hex| hex.len() == 16 && hex.bytes().all(|b| b.is_ascii_hexdigit()));
        named && e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|age| age > STALE))
    };
    let head = format!(".{name}-");
    for e in std::fs::read_dir(parent).into_iter().flatten().flatten() {
        if ours(&e, &head, ".part") {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
    for e in std::fs::read_dir(data).into_iter().flatten().flatten() {
        if ours(&e, ".take-out-", ".db") {
            crate::backup::remove_db(&e.path());
        }
    }
}

/// What holds accounts, records, code and the files no visitor was given stays the owner's alone, even moved out of
/// the take-out's folder: each file 0600, each folder 0700.
fn private(at: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let Ok(meta) = std::fs::symlink_metadata(at) else { return Ok(()) };
        let mode = if meta.is_dir() { 0o700 } else { 0o600 };
        std::fs::set_permissions(at, std::fs::Permissions::from_mode(mode)).map_err(|e| format!("改不了 {} 的权限：{e}", at.display()))?;
        if meta.is_dir() {
            for e in std::fs::read_dir(at).map_err(|e| format!("读不了 {}：{e}", at.display()))?.flatten() {
                private(&e.path())?;
            }
        }
    }
    Ok(())
}

/// `take_out`, into `dir`, reading the pages off a copy of the system kept at `copy` (`live_copy`).
async fn whole(app: &Shared, sys: &crate::System, dir: &Path, copy: &Path) -> Result<TakenOut, String> {
    // Read off the system itself, as it is: the copy has its doors open and its drafts dropped.
    let (ends, hosts, held_back, pending) = {
        let conn = sys.conn();
        let live = published(&conn)?;
        // Of the files held back, those it has: a hold outlives the file it was on.
        let held: Vec<String> = crate::site::held_list(&conn, crate::site::Mode::Live).ok_or("读不出哪些站点文件不给访客（held_back）：没有拿出去。")?.into_iter().filter(|p| live.binary_search(p).is_ok()).collect();
        // A collection whose definition cannot be read cannot go out as its definition says: said, not dropped.
        if let Some((name, why)) = crate::changes::unread_defs(&conn)?.into_iter().next() {
            return Err(format!("集合“{name}”的定义读不出来（{why}），它的记录没法照定义拿出去：先在后台把它修好再拿。"));
        }
        // Two names that differ only in case are one file on a disk that ignores case (a Mac's, a Windows PC's):
        // wherever the take-out is unpacked, one would overwrite the other.
        let mut seen = std::collections::HashMap::new();
        for p in live {
            if let Some(first) = seen.insert(p.to_lowercase(), p.clone()) {
                return Err(format!("站点文件“{first}”和“{p}”的名字只差大小写：在不分大小写的磁盘上它们是同一个文件，拿出去会互相覆盖。先把其中一个改个名字。"));
            }
        }
        (crate::ends::load(&conn, false), crate::appdata::hosts(&conn, true), held, crate::changes::pending_count(&conn)?)
    };
    let data = dir.join("data");
    std::fs::create_dir_all(&data).map_err(|e| format!("建不了 {}：{e}", data.display()))?;
    let app_db = data.join("app.db");
    let (live, moved) = live_copy(sys, copy, &app_db)?;
    // Rows of its database the harness holds back were never live: refused, as the move back refuses them, rather
    // than sent out as records no visitor saw.
    if moved {
        let (held, all) = crate::owncoll::moved::held(&live.conn())?;
        if all > 0 {
            let some: Vec<String> = held.iter().take(3).map(|h| format!("集合 {} 的记录 {}：{}", h["collection"].as_str().unwrap_or_default(), h["id"], h["why"].as_str().unwrap_or_default())).collect();
            return Err(format!("没有拿出去：系统自己的数据库里有 {all} 条记录没有放到网站上（{}），先在那边改好或者删掉再拿。", some.join("；")));
        }
    }
    let site = site(app, &Source::Copy(&live), &live, &dir.join("site")).await?;
    // Files no page reaches, which the site never handed to anyone (they often hold a password): beside `site/`,
    // never in it, so putting `site/` on a host cannot publish them.
    // Bound first: the writer the list was read with must be let go before the loop asks for it again.
    let held_files = crate::site::held_back_files(&live.conn(), crate::site::Mode::Live)?;
    for (path, stored) in held_files {
        // One kept beside the database is copied a piece at a time, as `site/` is (`put`), never read whole.
        let got = match stored {
            crate::site::Stored::Blob(b) => Got::File(crate::site::blob_path(&live.site_files(), &b.blob), b.size),
            text => Got::Bytes(text.bytes(&path, &live.site_files())?),
        };
        put(&under(&dir.join("held-back"), &path)?, &got)?;
        // Nothing of it goes into a document either: what reads the front end below reads the copy without it.
        live.conn().execute("DELETE FROM site_files WHERE path = ?1", [&path]).map_err(|e| format!("准备数据库的副本失败：{e}"))?;
    }
    let templates = templates(&live.conn(), &live.site_files(), &dir.join("templates"))?;
    // Content in its own database on a server: that database stays its place of record, and what goes out is read
    // from data.db's copy of it, caught up just before (`live_copy`), as a system's not moved is: a snapshot.
    let snapshot = moved && crate::appdata::file(&sys.home, &sys.name).is_none();
    let moved = moved && !snapshot;
    let conn = sys.conn();
    // A system whose content is in its own database (`owncoll::moved`) has its collections there, in the copy taken
    // with data.db's: read from it, and made again in it as the others' are in `data/collections.db`. Content goes
    // out once.
    let own_db = match moved {
        true => Some(crate::db::Connection::open(&app_db).map_err(|e| format!("打不开拿出去的数据：{e}"))?),
        false => None,
    };
    let defs = match &own_db {
        // Its `_collections` keeps a deleted collection's line too (docs/own-content.md): which are live is data.db's
        // to say, the copy's, taken with that database.
        Some(c) => {
            let live: Vec<String> = crate::changes::live_defs(&live.conn())?.into_iter().map(|(name, _)| name).collect();
            own_defs(c)?.into_iter().filter(|(name, _)| live.contains(name)).collect()
        }
        None => crate::changes::live_defs(&conn)?,
    };
    // SQLite keeps every name that begins with `sqlite_` for itself: such a collection has no table there.
    let (apart, tables): (Vec<_>, Vec<_>) = defs.iter().cloned().partition(|(name, _)| name.starts_with("sqlite_"));
    let apart: Vec<String> = apart.into_iter().map(|(name, _)| name).collect();
    // Each collection's records as they are read (`each_record`), into its file and into a database of rows in the
    // take-out's folder, which `collections_db` takes them from: never a collection whole, never every collection at
    // once.
    let rows_at = dir.join(".rows.db");
    let rows = rows_db(&rows_at, &tables)?;
    old_slugs(&conn, &rows, &defs.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>())?;
    let mut top = 0;
    for (name, def) in &defs {
        let table = tables.iter().any(|(n, _)| n == name);
        let mut listed = Listed::begin(&data.join("collections").join(format!("{name}.json")), &json!({ "about": record_keys(), "definition": def }), "records")?;
        each_record(&conn, name, def, own_db.as_ref(), &rows, &mut |r| {
            if table {
                top = top.max(r["id"].as_i64().unwrap_or(0));
                put_row(&rows, name, def, &r)?;
            }
            listed.record(&r)
        })?;
        listed.end()?;
    }
    rows.execute_batch("COMMIT").map_err(|e| format!("准备拿出去的记录失败：{e}"))?;
    drop(rows);
    let made_again = match own_db {
        Some(c) => unmade(&c)?,
        None => vec![],
    };
    let file = if moved { "app.db" } else { "collections.db" };
    let repeats = collections_db(&data.join(file), &rows_at, &tables);
    crate::backup::remove_db(&rows_at);
    let repeats = repeats?;
    // The harness numbers the records of every collection as one, never giving a number twice (`records`): the
    // next one, past every record that goes out (a row another program wrote in the system's database has one).
    let next: i64 = conn
        .query_row("SELECT coalesce((SELECT seq FROM sqlite_sequence WHERE name = 'records'), (SELECT max(id) FROM records), 0) + 1", [], |r| r.get::<_, i64>(0))
        .map_err(|e| format!("读取记录的编号失败：{e}"))?
        .max(top + 1);
    // Each table's own numbering (AUTOINCREMENT, kept in `sqlite_sequence` once there is a table) goes on from there
    // too, so a row another program adds there has a number no record has.
    let sequences = match tables.is_empty() {
        true => String::new(),
        false => format!("DELETE FROM sqlite_sequence WHERE name IN (SELECT name FROM _collections); INSERT INTO sqlite_sequence(name, seq) SELECT name, {} FROM _collections;\n", next - 1),
    };
    let ids = format!(
        "CREATE TABLE _ids(next INTEGER NOT NULL); INSERT INTO _ids(next) VALUES ({next});\n{sequences}{}",
        made_again.iter().map(|sql| format!("{sql};\n")).collect::<String>()
    );
    crate::db::Connection::open(data.join(file)).and_then(|db| db.execute_batch(&ids)).map_err(|e| format!("写 data/{file} 失败：{e}"))?;
    // Its own tables in a database on a server are not a file to copy: they stay there, and the README says where.
    let tables = match crate::appdata::file(&sys.home, &sys.name) {
        None => None,
        Some(_) => Some(own_tables(&app_db, moved)?),
    };
    write(&data.join("schema.json"), &pretty(&definitions_schema()))?;
    write(&data.join("views.json"), &pretty(&views(&conn)?))?;
    let n_people = people(&conn, &data.join("people.json"))?;
    let count = member_files(sys, &conn, &data)?;
    let title = crate::systems::titles(&app.ledger().read()).into_iter().find(|(n, _)| *n == sys.name).map(|(_, t)| t);
    write(&dir.join("system.json"), &pretty(&shape(&conn, &sys.name, title, &ends)?))?;
    let back_end = back_end(&conn, &sys.site_files(), &dir.join("back-end"))?;

    let names: Vec<String> = defs.iter().map(|(n, _)| n.clone()).collect();
    let routes = crate::inbox::open(&conn, crate::appdata::routes(&conn, true)?.unwrap_or_default());
    let written = crate::site::file(&conn, crate::site::Mode::Live, crate::appdata::INTERFACE)?.unwrap_or_default();
    let wrapped: Vec<String> = crate::changes::setting(&conn, crate::site::AS_IS, false).as_object().into_iter().flat_map(|o| o.keys()).filter(|k| !k.is_empty()).cloned().collect();
    drop(conn);
    let mut harness = harness_calls(&dir.join("site"), &names)?;
    let mut own: Vec<Call> = vec![];
    let asks = { crate::wrap::read_front_end(&live, &live.conn(), "")? };
    for a in asks["asks"].as_array().into_iter().flatten() {
        let method = a["method"].as_str().unwrap_or("GET");
        // The whole address where the front end puts a base before it (`wrap::read_front_end`).
        let asked = a["full"].as_str().or(a["address"].as_str()).unwrap_or_default().split('#').next().unwrap_or_default();
        let (path, query) = asked.split_once('?').map_or((asked, None), |(p, q)| (p, Some(q)));
        let address = if path.starts_with('/') { path.to_string() } else { format!("/{}", path.trim_start_matches("./")) };
        let files: Vec<String> = a["files"].as_array().into_iter().flatten().filter_map(Value::as_str).map(|f| format!("site/{f}")).collect();
        let near = a["near"].as_str().unwrap_or_default().to_string();
        if let Some(what) = harness_service(&address, &names) {
            for f in &files {
                add(&mut harness, method, &address, &what, f, &near, false);
            }
            continue;
        }
        let answer = match crate::appdata::find_asked(&routes, method, &address, query) {
            Some((r, _)) => format!("原来由 `back-end/_server/routes.json` 的 `{} {}` 接住：{}", r.method, r.path, route_does(r, &back_end)),
            None => "原来就没有东西接它：`back-end/_server/routes.json` 里没有这个地址。".into(),
        };
        let at = a["host"].as_str().map(|h| format!("前端是向 `{h}` 请求它的。")).unwrap_or_default();
        let guess = if a["method_is"] == "guess" { "方法是猜的，打开文件确认一下。" } else { "" };
        own.push(Call { method: method.into(), address, files, more: 0, near, answer: format!("{answer}{at}{guess}") });
    }
    // A 端's function answers at its own address (`/<端>/_fn/<name>`): the system's own back end, its code in
    // `back-end/`, not a service of the harness.
    let (fns, harness): (Vec<Call>, Vec<Call>) = harness.into_iter().partition(|c| crate::func::is_fn_path(c.address.trim_matches('/')));
    for mut c in fns {
        let rel = c.address.trim_matches('/');
        let code = back_end.iter().filter(|f| !crate::func::is_module(f) && f.rsplit_once('.').is_some_and(|(stem, _)| rel == stem || rel.starts_with(&format!("{stem}/")))).max_by_key(|f| f.len());
        c.answer = match code {
            Some(f) => format!("这个端的函数回答它，代码在 `back-end/{f}`：原来在 harness 里跑，你的后端要在这个地址上照 `HOST-API.md` 跑它。"),
            None => "原来就没有函数接它：`back-end/` 里没有这个地址的函数。".into(),
        };
        own.push(c);
    }
    // A Socket.IO server is said apart (`socketio` below): what its client asks is no address of the usual kind.
    let unasked: Vec<&crate::appdata::Route> =
        routes.iter().filter(|r| r.socketio.is_none() && !own.iter().any(|c| crate::appdata::find(std::slice::from_ref(*r), &c.method, &c.address).is_some())).collect();
    let socketio: Vec<&crate::appdata::Route> = routes.iter().filter(|r| r.socketio.is_some()).collect();

    let entry = |c: &Call, tail: &str| {
        let head = if c.method.is_empty() { c.address.clone() } else { format!("{} {}", c.method, c.address) };
        let files: Vec<String> = c.files.iter().map(|f| format!("`{f}`")).collect();
        format!("### `{head}`{tail}\n\n{}\n\n用到它的文件：{}\n\n前端里调用它的地方：\n\n~~~~\n{}\n~~~~\n\n", c.answer, said(&files, files.len() + c.more), c.near.trim())
    };
    let mut doc = format!("# 接口：{}\n\n前端（`site/` 里的页面和脚本）会请求下面这些地址。给它配一个后端，就是让这些地址照样回答。\n\n", sys.name);
    doc += &doors(&ends);
    doc += &format!("## 要换掉的 harness 服务（{} 个）\n\n这些地址原来由 harness 自己回答，拿出去以后没有了：每一个都要你的后端接住，或者把前端里的调用改掉。\n\n", harness.len());
    doc.extend(harness.iter().map(|c| entry(c, " — harness 服务，需要替换")));
    if count > 0 {
        doc += &format!(
            "## 会员上传的文件（{count} 个）\n\n记录里写着 `{}m/<文件名>` 的，是会员自己上传的文件，在 `data/member-files/` 里，谁传的写在 `data/member-files.json`。原来 harness 在这个地址上回答它，只给这几种人：上传它的会员本人、后台的管理员、带密钥的程序，以及能读到引用它的线上记录的人（照那条记录所在集合的读规则）；别人问，回答 404，和没有这个文件一样。你的后端要在这个地址上照这个规矩回答。\n\n",
            sys.upload_url()
        );
    }
    doc += &format!("## 这个系统自己的后端地址（{} 个）\n\n前端文件里写着要请求的地址。回答的样子看调用处读了哪些字段。\n\n", own.len());
    doc.extend(own.iter().map(|c| entry(c, "")));
    if !socketio.is_empty() {
        doc += "## Socket.IO\n\n前端用 Socket.IO 连这个系统（socket.io-client 3 或 4 版，Engine.IO 4 协议）。拿出去以后用任何一个 Socket.IO 4 的服务器（比如 Node 的 `socket.io`）在同一个 `path` 上接住它，照 `HOST-API.md` 第 4.4 节把每个事件交给函数、把 `signal` 发到房间。\n\n";
        doc.extend(socketio.iter().map(|r| format!("- `path: \"{}\"`：{}\n", r.path, route_does(r, &back_end))));
        doc += "\n";
    }
    if !unasked.is_empty() {
        doc += "## 后端有、前端里没找到调用的地址\n\n可能是脚本拼出来的地址，也可能已经没人用了。\n\n";
        doc.extend(unasked.iter().map(|r| format!("- `{} {}`：{}\n", r.method, r.path, route_does(r, &back_end))));
        doc += "\n";
    }
    for section in SECTIONS {
        doc += &fill(section);
        doc += "\n";
    }
    if !written.trim().is_empty() {
        doc += &format!("## 原来写的接口说明\n\n{}\n", written.trim());
    }
    write(&dir.join("INTERFACE.md"), doc.as_bytes())?;
    for (file, text) in DOCS {
        write(&dir.join(file), fill(text).as_bytes())?;
    }
    let uploads: serde_json::Map<String, Value> = UPLOADS.iter().map(|(ext, kind)| (ext.to_string(), json!(kind))).collect();
    write(&dir.join("standalone").join("server.mjs"), SERVER.replace("const UPLOADS = {};", &format!("const UPLOADS = {};", Value::Object(uploads))).as_bytes())?;
    let mut fallbacks: Vec<String> = vec![];
    each_file(&dir.join("site"), &mut |f| {
        let at = f.strip_prefix(dir.join("site")).ok().and_then(|f| f.to_str()?.strip_suffix(crate::site::FALLBACK).map(String::from));
        fallbacks.extend(at.filter(|f| f.is_empty() || f.ends_with('/')));
        Ok(())
    })?;
    let said = Said {
        name: &sys.name, tables, collections: defs.len(), people: n_people, member_files: count, harness: harness.len(), own: own.len(), templates, back_end: &back_end,
        hosts: &hosts, held_back: &held_back, fallbacks: &fallbacks, repeats: &repeats, apart: &apart, wrapped: &wrapped, pending, site: &site, moved, snapshot,
    };
    write(&dir.join("README.md"), readme(&said).as_bytes())?;
    for part in ["data", "held-back", "back-end"] {
        private(&dir.join(part))?;
    }
    Ok(TakenOut { tables: tables.unwrap_or(0), collections: defs.len(), people: n_people, calls: own.len() + unasked.len(), harness: harness.len(), pending, site })
}

/// What route `r` of `back-end/_server/routes.json` does, for `INTERFACE.md`: the function it runs and where that function's
/// code is (`back`: the files under `back-end/`), or the signal it streams.
fn route_does(r: &crate::appdata::Route, back: &[String]) -> String {
    let code = |f: &str| match back.iter().find(|p| p.strip_prefix("_server/_fn/").and_then(|p| p.rsplit_once('.')).is_some_and(|(stem, _)| stem == f)) {
        Some(p) => format!("函数 `{f}`（代码在 `back-end/{p}`）"),
        None => format!("函数 `{f}`（`back-end/_server/_fn/` 里没有它）"),
    };
    if let Some(s) = &r.socketio {
        let events = match r.func.is_empty() {
            true => "没有函数，前端发来的事件不处理".to_string(),
            false => format!("前端 `socket.emit` 的每个事件（还有连上 `connect`、断开 `disconnect`）交给{}，回调（ack）回答函数的返回值", code(&r.func)),
        };
        return format!("Socket.IO 服务，客户端的 `path` 是 `{}`（只有带 `EIO=` 的请求归它）；{events}；函数里的 `socket.join(房间)` 就是 `socket.join`，`signal('{s}', 数据, {{event}})` 就是 `io.emit(event, 数据)`，`signal(房间, 数据, {{event}})` 就是 `io.to(房间).emit(event, 数据)`，`rooms.size(房间)` 是房间里的连接数。细节见 `HOST-API.md` 第 4.4 节。", r.path);
    }
    match (&r.stream, &r.socket) {
        (Some(s), _) => format!("事件流（SSE），推送函数里 `signal('{s}', …)` 发出的每条消息，格式见 `HOST-API.md`。"),
        (_, Some(s)) if r.func.is_empty() => format!("WebSocket，把函数里 `signal('{s}', …)` 发出的消息发给每个连着的人，格式见 `HOST-API.md`。"),
        (_, Some(s)) => format!("WebSocket，把函数里 `signal('{s}', …)` 发出的消息发给每个连着的人，进来的每条消息交给{}，格式见 `HOST-API.md`。", code(&r.func)),
        _ => format!("交给{}，照 `HOST-API.md` 跑。", code(&r.func)),
    }
}

/// Who may enter each 端, for `INTERFACE.md`: the harness kept the doors, and outside it the new back end must.
fn doors(ends: &[crate::ends::End]) -> String {
    if ends.is_empty() {
        return String::new();
    }
    let mut out = String::from("## 谁能进哪个端\n\n原来 harness 在每个端的门口替它的页面、文件和函数把关，页面自己不查。拿出去以后，这件事要你的后端（或者放页面的服务器）来做。`site/` 里每个端的文件都在，包括只有会员能进的：它们是按门开着、没有人登录的样子拿出来的。\n\n- 网站本身（`site/` 里不在下面这些文件夹里的）：谁都能进。\n");
    for e in ends {
        let accounts = match e.accounts.as_deref() {
            None => "用它自己的账号".to_string(),
            Some("") => "用 `end` 为空的那份账号（网站本身的，或者整个系统共用的）".to_string(),
            Some(other) => format!("用端 `{other}` 的账号"),
        };
        let signup = if e.signup { "，访客能自己注册" } else { "" };
        out += &format!("- `{}`（{}，`site/{}/`）：进门条件 `{}`；{accounts}{signup}。\n", e.name, e.title, e.name, e.enter);
    }
    out + "\n进门条件：`public` 谁都能进；`members` 登录了的会员都能进；别的是对登录的会员的一个条件（`member.<名字>` 是这个人在 `data/people.json` 里的 `attributes`，`member.id`、`member.email`、`member.name`、`member.end`、`member.tags` 是他的编号、账号、名字、端和标签）。没登录（或者登录的是别的端的账号）的人来到不是 `public` 的端，页面和文件原来回答 303 跳到 `/account/login?next=<原来的地址>` 去登录（这个登录页也是 harness 的，要换掉），函数回答 401；登录了但条件不满足的，回答 403。账号属于哪个端，见 `data/people.json` 里每个人的 `end`。\n\n"
}

/// What `README.md` says, besides what every take-out has.
struct Said<'a> {
    name: &'a str,
    /// Tables in `data/app.db`; `None` when they are in a database on a server and stayed there.
    tables: Option<usize>,
    collections: usize,
    people: usize,
    member_files: usize,
    harness: usize,
    own: usize,
    /// Page sources under `templates/`.
    templates: usize,
    /// The files written under `back-end/`, as paths under it.
    back_end: &'a [String],
    /// The servers the front end was written for that the system answered in their place (`appdata::hosts`).
    hosts: &'a [String],
    /// Files kept but never served (`site::held_list`), as site paths.
    held_back: &'a [String],
    /// The folders under `site/` with a `200.html` ("" for `site/` itself).
    fallbacks: &'a [String],
    /// The unique fields whose live values repeat, which `data/collections.db` indexes without `UNIQUE`.
    repeats: &'a [String],
    /// Collections whose name SQLite keeps for itself (`sqlite_…`): in `data/collections/` alone.
    apart: &'a [String],
    /// The 端 that hold a front end wrapped as it came, each answered at the root of an address of its own.
    wrapped: &'a [String],
    pending: usize,
    site: &'a Summary,
    /// Its content was in its own database (`owncoll::moved`): the collections are tables of `data/app.db`, and there
    /// is no `data/collections.db`.
    moved: bool,
    /// Its content was in its own database on a server, which stays the place of record: `data/collections/` and
    /// `data/collections.db` are a snapshot of it.
    snapshot: bool,
}

/// `README.md`: every file the take-out wrote, and what stayed behind.
fn readme(s: &Said) -> String {
    let Said { name, collections, people, member_files, harness, own, templates, .. } = *s;
    // Where the collections are as tables: in a file of their own, or in the system's own database, where its content
    // already was.
    let db = if s.moved { "`data/app.db`" } else { "`data/collections.db`" };
    let tables = match s.tables {
        Some(n) if s.moved => format!(
            "- `data/app.db`：这个系统自己的数据库，一个 SQLite 文件：它自己的数据表（{n} 张），和它的集合（这个系统的内容原来就放在这里，见下面）。harness 记在里面的东西（名字以 `_hc_` 开头的表和触发器：哪些行改过、发布的记录、迁移的记录、手动改动的记录）没有带出来。\n"
        ),
        Some(n) => format!("- `data/app.db`：这个系统自己的数据表（{n} 张），一个 SQLite 文件。\n"),
        None => format!(
            "- 这个系统自己的数据表不在这里：它们在服务器环境变量 `{}` 指定的 {} 数据库里，留在那个服务器上，没有拿出来。要连数据一起搬走，用那个数据库自己的工具。\n{}",
            crate::appdata::env_key(name),
            crate::appdata::kind(name),
            match s.snapshot {
                true => "- 这个系统的集合原来也在那个数据库里，一个集合一张表：那里才是它们的正本。下面的 `data/collections/` 和 `data/collections.db` 是拿出来那一刻的快照，之后那边的改动不在里面；要最新的，从那个数据库里取。\n",
                false => "",
            }
        ),
    };
    let repeats = match s.repeats.is_empty() {
        true => String::new(),
        false => format!("  - 这些字段设了 unique，线上却有重复的值，所以 {db} 里给它们建的是普通索引，不是 UNIQUE：{}。把重复的值改掉以后，可以自己建 UNIQUE 索引。\n", s.repeats.join("、")),
    };
    let apart = match s.apart.is_empty() {
        true => String::new(),
        false => format!("  - {} 的名字以 `sqlite_` 开头，SQLite 不让用这样的表名：它们只在 `data/collections/` 里，{db} 里没有它们的表。\n", s.apart.iter().map(|n| format!("`{n}`")).collect::<Vec<_>>().join("、")),
    };
    let (collections_head, collections_tail, standalone_data, sql_differs) = match s.moved {
        true => (
            "- `data/app.db` 里的集合：同样这些集合，就在这个系统的内容原来放着的那些表里，",
            "harness 原来在这些表上加的触发器（给别的程序新加的行补上 `_updated_at`、改了内容就把 `_version` 加一、所有集合一起编号）和不让人改 `_collections` 的触发器，都是 harness 的，没有带出来：`_collections` 拿出来以后是一张普通的表；直接写这些表的程序要自己照 `about` 填 `_version`、`_updated_at`，新记录的编号照 `_ids` 来。",
            "`data/app.db`（集合的表也在里面）",
            "函数用 `sql` 直接写集合的表时，harness 会给没写 `_updated_at` 的新行补上时间、改了内容就把 `_version` 加一，还让所有集合一起编号，这里都不会：每张表自己往下编（`db.create`、`db.update` 照样做这些）；用 `sql` 给集合的表加了行以后，harness 追上这些行之前，那里的 `db` 看不到它们（`db.get` 是 `null`），`db.create` 会撞上它们的编号、那次运行失败，这里的 `db` 马上看得到，编号也接在它们后面；",
        ),
        false => ("- `data/collections.db`：同样这些集合，一个普通的 SQLite 文件，", "", "`data/app.db` 和 `data/collections.db`", ""),
    };
    let held = match s.held_back.is_empty() {
        true => String::new(),
        false => "- `held-back/`：放在网站里、但 harness 不给访客的文件，见下面的“没有对外提供过的文件”。\n".into(),
    };
    let mut out = format!(
        "# {name}\n\n从 harness 里拿出来的系统，不用 harness 也能运行：它要的后端见 `INTERFACE.md`。拿出来的是它线上的样子。\n\n\
- `site/`：前端，就是访客看到的样子。放到能放网站的地方就能打开，服务器要做的见下面的“放到别的服务器上”。\n\
  - 页面是拿出来的那一刻画好的样子，按一个没有登录的访客、不带查询参数画的：之后新加的记录没有页面，列表停在那一刻；靠查询参数的（翻页、搜索结果）只有不带参数的那一页；会员看到的样子没有画。要让它们跟着数据变，用 `templates/` 里的源文件重新画（`TEMPLATES.md`）。\n\
  - 其他文件（脚本、样式、图片）和放进来时一样。网站原来要先转译再发出去的脚本（`.ts`、`.tsx`、`.jsx`）原样在那里，转译好的放在旁边，名字后面加 `.js`（`app.tsx` 旁边是 `app.tsx.js`）；页面和脚本里用引号写着、以这个文件名结尾的地址（`\"./app.tsx\"`、`'/app.tsx?v=2'`）已经改成指向转译好的，拼出来的地址没有改。\n\
  - 每个端在 `site/<端>/` 里，只有会员能进的端也在：它们是按门开着的样子拿出来的，要放在能把门的服务器后面，见 `INTERFACE.md` 的“谁能进哪个端”。\n\
  - 原样包进来的前端（`system.json` 的 `as_is`）的文件就是放进来时的样子，在预览里手动调过样式的页面多一个 `<style data-hc-canvas>`。它里面以 `/` 开头、指向它自己文件的地址没有改：放在端里的，原来是 harness 发它的时候替它把这些地址改到 `/<端>/` 下面；拿出来的要放在它自己的地址的根上，见下面的“原样包进来的端”。\n\
  - 上传的图片和文件在记录和页面里写着的地址上（`{}`）。页面里带 `?w=` 的图片地址原来由 harness 给一份不超过那个宽度的小图（`TEMPLATES.md`）；拿出来的只有原图，只看文件的服务器（`standalone/server.mjs` 也是）不管问号后面，给的是原图。\n\
- `templates/`：页面的源文件（{templates} 个），和放进来时一样：页面、记录页（`_item.html`）、`200.html`、页面引进来的部分。写法和每个函数见 `TEMPLATES.md`。\n\
{held}\
{tables}\
- `data/collections/`：这个系统的集合（{collections} 个），每个一个 JSON 文件：`definition` 是集合的定义（字段、谁能看谁能改、记录页的地址），`records` 是线上的每一条记录（`id` 是它原来的编号），`about` 说明记录里每个键的意思。\n\
{collections_head}`sqlite3` 和任何驱动都能读写：每个集合一张表，每个字段一列（多选的字段是 JSON 数组；设了 unique 的字段有 UNIQUE 索引，重复的值写不进去），`id` 和以 `_` 开头的列是记录本身的信息（同上面的 `about`）；`_collections` 表是每个集合的定义，`_old_slugs` 表是记录以前用过的 `_slug`，`_ids` 表的 `next` 是下一条新记录的编号（harness 给所有集合的记录一起编号，一个编号只用一次：新加一条记录用它，再把它加一）；每张表自己的编号（AUTOINCREMENT）也从那里接着编，别的程序直接加的行不会和拿出来的记录同号。{collections_tail}\n\
{repeats}{apart}\
- `data/schema.json`：集合定义的 JSON Schema。谁能看、谁能加、谁能改的规则的写法见 `RULES.md`；集合原来怎么查、怎么校验、怎么生成地址，见 `CONTENT-API.md`。\n\
- `data/views.json`：后台的界面，按名字：每个界面看哪个集合（`collection`，`_members` 是人员）、显示哪些列（`columns`）、能怎么筛选和排序（`filters`、`sort`）、能做哪些操作（`actions`）。\n\
- `data/people.json`：这个系统的人员（{people} 个账号），说明见下面。\n\
- `data/member-files.json`、`data/member-files/`：会员自己上传的文件（{member_files} 个）。`data/member-files.json` 的 `files` 里每个文件有：`name`（在 `data/member-files/` 里的文件名）、`address`（记录里指向它的地址）、`owner`（上传它的会员的 `id`）、`bytes`、`created`、`records`（线上引用它的记录的 `id`）。它们不在 `site/` 里：原来只有几种人打得开（见 `INTERFACE.md`），放到公开的网站上就谁都能看了。\n\
- `system.json`：这个系统的样子：端和它们的门、会员登录、语言、import map、定时任务、Webhook、外部服务、函数用的密钥的名字等等，`about` 逐项说明。\n\
- `back-end/`：后端，原来在后端文件夹里的文件和每个函数的代码：\n",
        s.site_upload_url()
    );
    for f in s.back_end {
        let what = match f.as_str() {
            "_server/routes.json" => "哪个地址、哪个方法交给哪个函数（`fn`，在 `back-end/_server/_fn/` 里），哪些是事件流（`stream`）、WebSocket（`socket`）和 Socket.IO（`socketio`）。",
            "_server/forms.json" => "后台怎么显示这个系统自己的数据表：每张表的标题、每一列的名字和种类。",
            crate::recognize::LENS => "harness 在这个网站里认出来的东西（哪些页面是一类、它们的字段、图片和表单）。harness 以外没有程序读它；留着它，以后搬回 harness 时还找得到。",
            "_server/server.json" => "后端的设置：`hosts` 是前端写着的、原来由这个系统替它回答的服务器，`max_body_mb` 是函数收的请求最大多少 MB，`run` 是函数一次能跑多久（`time_ms`）、能做几次数据调用（`calls`）。",
            _ if f.starts_with("_server/next/") => "Next.js 项目自己的服务器（构建里的 `.next/standalone`），原样：解开它，在 `server.js` 所在的文件夹（它和每次现做的页面写在里面的 `.hc-next.json`）运行 `PORT=3000 HOSTNAME=127.0.0.1 node server.js`，再把那些页面的地址和带 `Next-Action` 头的 POST 转给它；`standalone/server.mjs` 不运行它。",
            _ if f.starts_with("_server/migrations/") || crate::func::is_fn_path(f) => continue,
            _ => "这个系统放在后端文件夹里的文件，原样。",
        };
        out += &format!("  - `back-end/{f}`：{what}\n");
    }
    if s.back_end.iter().any(|f| f.starts_with("_server/migrations/")) {
        out += &format!("  - `back-end/_server/migrations/`：建这个系统自己的数据表的 SQL（{} 的写法），按文件名的顺序执行：数据表就是执行完的样子，换别的数据库重建表时照着它。\n", crate::appdata::kind(name));
    }
    let fns: Vec<String> = s.back_end.iter().filter(|f| crate::func::is_fn_path(f)).map(|f| format!("`back-end/{f}`")).collect();
    if !fns.is_empty() {
        out += &format!("  - 函数的代码（{} 个文件）：{}。路径和原来在网站里的一样，函数之间的 `import` 照原来的相对路径就能找到。`back-end/_server/_fn/` 里的只由 `routes.json` 里的地址调用，自己没有地址；`back-end/_fn/<名字>` 在 `/_fn/<名字>` 上回答，`back-end/<文件夹>/_fn/<名字>` 在 `/<文件夹>/_fn/<名字>` 上回答。名字（或者 `_fn` 下面的文件夹名）以 `_` 开头的是模块，没有地址：别的函数引进来用，定时任务、`waits` 和 `ai` 的 `then` 也可以调用它。它们用的 `db`、`sql`、`reply` 等等由运行它们的程序提供，见 `HOST-API.md`。\n", fns.len(), fns.join("、"));
    }
    out += &format!(
        "- `HOST-API.md`：函数的运行环境：每个函数能用的对象和调用、一次运行就是一个事务、各种上限，换一个程序跑这些函数要照着做到的。\n\
- `TEMPLATES.md`、`RULES.md`、`CONTENT-API.md`：页面的写法，规则的写法，集合的接口。\n\
- `INTERFACE.md`：前端要向后端请求的地址，谁能进哪个端，会员怎么登录，Webhook 发什么。标着“harness 服务，需要替换”的 {harness} 个原来由 harness 回答，拿出去以后要你的后端接住；另外 {own} 个是这个系统自己的后端地址。\n\
- `standalone/server.mjs`：一个参考的后端，只要 Node 22.13 或更新（在 Node 22、24、26 上试过），不用装任何包：`node standalone/server.mjs`，然后打开 http://localhost:8080 。它放出 `site/`，在 `back-end/_server/routes.json` 的地址和函数自己的地址（`/_fn/<名字>`、`/<端>/_fn/<名字>`）上，用 `HOST-API.md` 的环境跑 `back-end/` 里的函数，数据用 {standalone_data}；原样包进来、放在端里的前端各在自己的端口上。它只听这台机器（127.0.0.1），每个端的门都开着，没有人登录：要让别人连上，先在前面放一个把门的服务器，再设环境变量 `HOST`。一次运行最多跑多久、请求体最大多少，照 `back-end/_server/server.json`，没写的用 harness 的默认，写在文件的开头。运行一次一个、按来的顺序交给一个专门的进程（另外备好 4 个，每个大约占 34 MB），每次运行有自己的环境（`vm` 的 context），和 harness 一样：全局变量、内置对象、函数文件和它引入的文件都是新的，上一次留下的（模块里的变量、全局变量、改过的 `Array.prototype`、没跑完的定时器和 Promise）到不了下一次；这样隔开防的是失误和上一次留下的东西，不是专门写来跳出去的代码（`vm` 挡不住那样的代码，函数的代码是你自己的）：照常写的函数拿不到这个进程的任何东西，运行的进程发来不该有的消息时，服务器丢掉它、换一个进程，自己照常；函数能用的全局名字和 harness 的一个一个相同：有 `atob`、`btoa`、`performance`、`queueMicrotask`，没有 `Intl`、`WebAssembly`、`Atomics.waitAsync`，也没有 Node 的全局变量（`process`、`require`、`Buffer`、`fetch` 等）；只多了 `setTimeout`、`clearTimeout`（以前拿出去的版本里有，用过的要改），少了 harness 的引擎自己的 `InternalError` 和 harness 自己用的几个 `__` 开头的名字，在 Node 22 上还少 `Float16Array`、`DisposableStack`、`AsyncDisposableStack`、`SuppressedError` 和 `Atomics.pause`（新一些的 JavaScript，Node 24 起有）；时间到了，写的都撤销，回答 500；一直在算、停不下来的（循环、一条跑不完的 SQL）再过 1 秒连进程一起结束。脚本能用的内存至少和 harness 一样是 32 MB（再加请求体的 6 倍；进程里之前的运行留下的、最多 16 MB 和它算在一起，所以最多能比 harness 多用这么多，不会少），超了那个进程就结束，这次写的撤销，服务器和后面的运行照常；只有字节缓冲（`ArrayBuffer`）不算在里面，只靠时间停下（一个循环一秒能占好几 GB）。一个进程跑很多次，只在一次运行超时、超了内存、出了意外，或者跑完以后还占着超过 16 MB 时才换一个，等在它后面、还没开始的运行转到下一个进程，不算失败；运行的进程起不来时（比如数据库打不开）试 3 次，然后函数的地址回答 503，说一行为什么，下一个请求来时再试；接连不断地来，一秒大约能跑两三千次（同一台 Mac 上；在服务器自己的线程里跑大约快 3 倍，但那样一次运行就能让整个服务器停住或者退出）。它启动时先试一下要给运行进程的 Node 选项，以后的 Node 不接受哪个就不用哪个，并说一句函数文件是怎么载入的：没有 `--expose-internals` 时改用慢一些的办法，每跑大约 70 次就要换一个进程。服务器单独被结束（`kill -9`）时，运行的进程在十分之一秒内自己结束，不会一直占着数据库（Linux 和 macOS 上；Windows 上要把它们一起结束）。`db.create`、`db.update` 照 harness 的规矩检查写进去的值（类型、选项、日期、必填、默认值、关联、图片的路径和文件在不在），不合规矩这次运行就失败；富文本只收纯文字：里面有标记（`<`、`>`、`&`、回车、不换行空格，或者开头是 U+FEFF）的，harness 会清理，这里没有清理的办法，这次运行就失败，不会原样存下。交给 `sql`、`db.*` 的数照 harness 的办法存：写出来是整数、在 64 位以内的存成整数（超过 2^53 的整数在 JavaScript 里已经是离它最近的那个数，存的就是那个数），别的存成小数。一条语句（比如 `INSERT OR ROLLBACK`）把这次运行的改动整个撤回时，这次运行到此为止：后面的 `sql` 和写入都不做，回答 500，和 harness 一样。地址里有 `../`（编码一次、两次都算）的请求回答 403，和 harness 的防护一样；防护的其余部分留在 harness。`system.json` 里的定时任务和例行任务它不跑：定时任务的函数没有自己的地址，要你的后端自己按时调用它（见 `HOST-API.md`）。在站点的端口上，`/<端>/…` 会被转到那个端自己的端口（`http://<主机>:<端口>/`）：放在只开一个端口的代理后面时这个转向不通，要让代理把每个端的地址转到它的端口。它和 harness 不一样的地方：{sql_differs}内容接口（`/api/v1/…` 的列表、单条、变化、搜索、提交、上传）它不回答，这些地址在这里是找不到的页面（提交、上传是 405），前端要用的话，照 `CONTENT-API.md` 在你的后端接住；网站自己没有 `404.html` 时，拿出来的 `404.html` 是 harness 的找不到页面，直接打开 `/404.html`（或 `/404`）在这里是 200，在 harness 是 404；multipart 的请求体不拆开（`req.files` 总是空的，`req.body` 是原文）；`req.ip` 是连上来的地址（经过代理时是代理的）；cookie 的值有引号就带着引号；`import * as x` 得到的是一个冻住的对象，不是模块命名空间；文件最外层有一个自己的 `arguments`；TypeScript 文件里只当类型用的引入要写成 `import type`（harness 自己会去掉），类型以外的写法（比如 `constructor(public x: number)`）在 Node 22 到 25 上改写成 JavaScript，出错时说的行号可能对不上，Node 26 起不再改写，这样的文件跑不了；两个 `export *` 给出同名而且值相同的东西时，这里留着这个名字（harness 照模块的规矩，不是同一个东西就去掉）；小数被 SQLite 转成文字时（`'' || 1e300`）位数可能更多（Node 带的 SQLite 新一些）；有的数 harness 读回答时会差最后一位（它读 JSON 的取整：`123456789012345680000` 在那里是 `1.2345678901234567e+20`，`9.999999999999999e-6` 是 `0.00001`），这里不差；服务器自己忙了超过 1 秒（比如在拆一个很大的请求体）时开始的运行，可能被当成停不下来的结束掉；正在换进程时来的运行，可能排到等着那个进程的运行前面；等着的大请求体在服务器里大约占它的 7 倍，同时等着的太多会用完服务器的内存，前面把门的服务器要限住同时上传的数量；别的也写在文件的开头。\n\
- `README.md`：这个文件。\n\n\
## 人员\n\n`data/people.json` 里 `tags` 是这个系统可以给人的标签（角色），`people` 是每个账号，`about` 逐项说明：\n\n\
- `id`：原来的编号，记录的 `_owner` 和 `data/member-files.json` 的 `owner` 存的就是它。\n\
- `account`：登录用的账号（邮箱，或者一个名字）。登录时 harness 先去掉账号前后的空格、转成小写再找：照样做，不然输入了大写字母的人登录不了。`name`：显示的名字。\n\
- `tags`：这个人带的标签；`attributes`：给这个人记的其他属性。\n\
- `status`：`active` 能登录，`disabled` 停用了不能登录。`created`：建账号的时间，`last_login`：最近一次登录。\n\
- `end`：账号属于哪个端；空的是网站本身的，或者整个系统共用的那一份。\n\
- `password_hash`：{HASH}\n\n\
登录的其他规矩（尝试次数、cookie、跨站检查）见 `INTERFACE.md` 的“会员账号”。\n\n"
    );
    out += "## 放到别的服务器上\n\n`site/` 里的页面是 `<地址>.html` 或 `<地址>/index.html`：服务器要在 `/<地址>` 上给 `<地址>.html`，在 `/<地址>/` 上给 `<地址>/index.html`（`standalone/server.mjs` 就是这样做的）。harness 发这些文件时都带 `Cache-Control: no-cache`（浏览器每次先问一下变了没有），`standalone/server.mjs` 也一样。";
    if s.fallbacks.is_empty() {
        out += "找不到的地址回答 `404.html`（有这个文件的话），状态码 404。\n\n";
    } else {
        out += "有 `200.html` 的地方（单页应用，或者网站自己设了），那里面找不到文件、最后一段不带 `.` 的地址都要回答它的 `200.html`，状态码 200。nginx 这样写（找不到的文件也会拿到它）：\n\n```nginx\n";
        for f in s.fallbacks.iter().rev().filter(|f| !s.wrapped.iter().any(|w| f.trim_end_matches('/') == w)) {
            out += &format!("location /{f} {{ try_files $uri $uri.html $uri/index.html /{f}200.html; }}\n");
        }
        out += "```\n\n";
    }
    // What the harness's uploads need on any host, the site's address or a wrapped 端's own: one block for both.
    let uploads = (s.site.uploads > 0).then(|| {
        let inline: Vec<&str> = UPLOADS.iter().filter(|(_, kind)| *kind != crate::media::DOWNLOAD && *kind != "application/pdf").map(|(ext, _)| *ext).collect();
        let types: Vec<String> = UPLOADS.iter().filter(|(_, kind)| *kind != crate::media::DOWNLOAD).map(|(ext, kind)| format!("{kind} {ext};")).collect();
        format!(
            "location {url} {{\n    root /<拿出来的文件夹>/site;\n    types {{ {} }}\n    default_type application/octet-stream;\n    add_header X-Content-Type-Options nosniff;\n    add_header Content-Disposition attachment;\n    location ~* \\.({})$ {{ add_header X-Content-Type-Options nosniff; }}\n}}\n",
            types.join(" "),
            inline.join("|"),
            url = s.site_upload_url()
        )
    });
    if let Some(block) = &uploads {
        let domains: Vec<String> = s.site.domains.iter().map(|d| format!("`site/{d}/`")).collect();
        let domains = match domains.is_empty() {
            true => String::new(),
            false => format!("有自己域名的语言（{}）放在它们自己的地址上，那里的服务器也要加上这一段：上传的文件只放在 `site{}` 一处，域名的文件夹里没有。\n\n", domains.join("、"), s.site_upload_url()),
        };
        out += &format!(
            "上传的文件（`site{url}`）原来由 harness 这样发：图片、声音和视频照它们的类型；PDF 和别的文件（SVG、文字、表格、压缩包等等）只当下载发（`Content-Disposition: attachment`，PDF 以外的类型都是 `application/octet-stream`）；每个都带 `X-Content-Type-Options: nosniff`。所以访客传上来的文件不会被当成这个网站的页面打开、跑里面的脚本。放到别的服务器上要照样发（`standalone/server.mjs` 就是这样做的），nginx 这样写：\n\n```nginx\n{block}```\n\n{domains}",
            url = s.site_upload_url()
        );
    }
    if !s.wrapped.is_empty() {
        out += &format!(
            "## 原样包进来的端\n\n{} 里的前端是照放在一个域名的根上做的，它里面以 `/` 开头的地址指向它自己的文件。harness 把它放在 `/<端>/` 下面，是每次发它的时候替它改了这些地址；拿出来的文件一个字都没改。给每个这样的端一个自己的地址（一个域名，或者一个端口），把 `site/<端>/` 当作那里的根。`standalone/server.mjs` 就是这样做的：每个这样的端在它自己的端口上（启动时打出来），在网站的地址上打开 `/<端>/…` 会被带到那里；在它自己的地址上，`back-end/_server/routes.json` 的地址照它的前端写的样子回答，`/_fn/<名字>` 是这个端自己的函数（`back-end/<端>/_fn/<名字>`），上传的文件和网站的一样在 `{}` 下面。nginx 这样写：\n\n```nginx\n",
            s.wrapped.iter().map(|w| format!("`site/{w}/`")).collect::<Vec<_>>().join("、"),
            s.site_upload_url()
        );
        for (i, w) in s.wrapped.iter().enumerate() {
            let fallback = if s.fallbacks.iter().any(|f| f.trim_end_matches('/') == w) { "/200.html" } else { "=404" };
            let up: String = uploads.iter().flat_map(|b| b.lines()).map(|l| format!("\n    {l}")).collect();
            let close = if up.is_empty() { " }" } else { "\n}" };
            out += &format!("server {{ listen {}; root /<拿出来的文件夹>/site/{w}; location / {{ try_files $uri $uri.html $uri/index.html {fallback}; }}{up}{close}\n", 8081 + i);
        }
        out += "```\n\n";
    }
    if !s.hosts.is_empty() {
        let list: Vec<String> = s.hosts.iter().map(|h| format!("`{h}`")).collect();
        out += &format!(
            "## 前端原来写给的服务器\n\n前端的脚本里写着向 {} 请求。在 harness 里，这些地址由这个系统替那台服务器回答（`back-end/_server/server.json` 的 `hosts`），发给浏览器的脚本、页面里的脚本和 JSON 文件里，这个地址被拿掉了；拿出来的文件和当初放进来时一样，照样写着它。你的后端要在这个地址上回答 `INTERFACE.md` 里列的地址，或者把文件里的这个地址换成你的后端的地址。\n\n",
            list.join("、")
        );
    }
    if !s.held_back.is_empty() {
        let list: Vec<String> = s.held_back.iter().map(|p| format!("`held-back/{p}`")).collect();
        out += &format!(
            "## 没有对外提供过的文件\n\n{}：这些文件在网站里，但 harness 不把它们给访客（`system.json` 的 `held_back`）。包进前端时，没有页面用到的文件就这样留下，它们常常写着密码或密钥。为了把放进来的东西都还给你，它们在 `held-back/` 里，路径和原来在网站里的一样；它们不在 `site/` 里，把 `site/` 放到公开的网站上不会带上它们。\n\n",
            list.join("、")
        );
    }
    out += &format!(
        "## 没有拿出来的\n\n\
- 密钥：函数用的密钥的值、Webhook 的完整地址和签名用的字、外部服务的密钥都不在这里。`system.json` 里只有它们的名字、发到哪台服务器，你要换成自己的。\n\
- 函数交给服务器去做的事：`waits`（一遍遍去问外部服务）的内容是加密存的，没有拿出来，`system.json` 里只有它们的名字、谁设的和最近一次问的情况；`ai.*` 是 harness 给会员的 AI 助手，要 harness 的模型，拿出去以后没有了。见 `HOST-API.md`。\n\
- 还没发布的改动：{} 个改动还没发布，没有拿出来。\n\
- 版本历史（每次发布前后的样子）和后台改数据表的记录：这是 harness 自己的账。\n\
- 登录会话、登录失败的记录、函数和定时任务的运行记录、还没发出去的 Webhook 消息：harness 运行时的记录。\n\
- 缩小过的图片：harness 按 `?w=` 现做现存的，原图都在。\n\
- 去掉的字段原来的值：从集合里去掉一个字段时，记录里它的值没有删，还在 harness 存的记录和版本历史里；拿出来的记录只有定义里现在有的字段。\n\
- 后台账号，harness 的 AI 助手的设置和技能。\n\
- harness 的防护：每个访客每分钟能问几次、拦下扫描和像攻击的请求（比如地址里带 `..` 的）、不给批量抓页面的爬虫页面，这些都是 harness 在请求到达网站之前做的，拿出去以后没有了。要的话，在前面放一个会做这些的服务器。\n",
        s.pending
    );
    if !s.site.skipped.is_empty() {
        out += &format!("- 这些地址取的时候没有拿到页面或文件（括号里是回答的状态码）：{}。\n", said(&s.site.skipped, s.site.skipped_all));
    }
    out
}

impl Said<'_> {
    /// Where the system's uploads are, as its records and pages name them.
    fn site_upload_url(&self) -> String {
        match self.name {
            crate::systems::SITE => "/uploads/".into(),
            name => format!("/uploads/~{name}/"),
        }
    }
}

/// What the harness sends an upload as, by its extension (`media::content_type`): an upload's name is
/// `<32 hex>.<extension>`, and one whose extension is not here has no address. A PDF and a download
/// (`media::DOWNLOAD`) go with `Content-Disposition: attachment`, every one with `X-Content-Type-Options: nosniff`.
/// `standalone/server.mjs` gets it as its `UPLOADS`; a test holds it to `media.rs`.
pub const UPLOADS: [(&str, &str); 34] = [
    ("jpg", "image/jpeg"), ("png", "image/png"), ("gif", "image/gif"), ("webp", "image/webp"), ("pdf", "application/pdf"),
    ("mp3", "audio/mpeg"), ("wav", "audio/wav"), ("ogg", "audio/ogg"), ("m4a", "audio/mp4"), ("mp4", "video/mp4"), ("webm", "video/webm"), ("mov", "video/quicktime"),
    ("txt", D), ("csv", D), ("json", D), ("xml", D), ("md", D), ("zip", D), ("gz", D), ("tar", D), ("7z", D), ("rar", D), ("doc", D),
    ("docx", D), ("xls", D), ("xlsx", D), ("ppt", D), ("pptx", D), ("odt", D), ("ods", D), ("odp", D), ("rtf", D), ("svg", D), ("bin", D),
];
const D: &str = crate::media::DOWNLOAD;

/// The documents every take-out carries, as `(file, text)`: how its functions run, how its pages are drawn, its
/// rules, its collections' interface. Each names this program's limits by their constants (`limits`).
const DOCS: [(&str, &str); 4] = [
    ("HOST-API.md", include_str!("export/host-api.md")),
    ("TEMPLATES.md", include_str!("export/templates.md")),
    ("RULES.md", include_str!("export/rules.md")),
    ("CONTENT-API.md", include_str!("export/content-api.md")),
];

/// What `INTERFACE.md` says of members' sign-in and of the webhooks, after what is particular to the system.
const SECTIONS: [&str; 2] = [include_str!("export/accounts.md"), include_str!("export/webhooks.md")];

/// The reference back end a take-out carries (`standalone/server.mjs`).
const SERVER: &str = include_str!("export/server.mjs");

/// A limit of this program as a take-out's documents say it: a count as it is, a duration in milliseconds, or in
/// seconds where the document asks for them (`|s`).
trait Limit {
    fn said(&self, unit: &str) -> String;
}

macro_rules! counts {
    ($($t:ty),*) => { $(impl Limit for $t { fn said(&self, _: &str) -> String { self.to_string() } })* };
}
counts!(usize, u32, u64, i64);

impl Limit for std::time::Duration {
    fn said(&self, unit: &str) -> String {
        match unit {
            "s" => self.as_secs().to_string(),
            _ => self.as_millis().to_string(),
        }
    }
}

/// Every limit the documents name, by the path of its constant.
macro_rules! limits {
    ($($($seg:ident)::+),* $(,)?) => {
        vec![$((stringify!($($seg)::+).replace(' ', ""), &crate::$($seg)::+ as &dyn Limit)),*]
    };
}

fn limits() -> Vec<(String, &'static dyn Limit)> {
    limits![
        access::MAX_SUBMIT_BYTES, access::MEMBER_PER_HOUR, access::MEMBER_PER_MINUTE, access::PUBLIC_PER_HOUR,
        api::MAX_STREAMS_EACH, api::MAX_STREAMS, api::STREAM_HOLD, api::STREAM_LIFE, api::STREAM_POLL,
        auth::ADDRESS_FAILURES, auth::DEVICES, auth::DEVICE_DAYS, auth::EMAIL_CEILING, auth::MAX_FAILURES, auth::MAX_WAIT, auth::PAIR_MINUTES, auth::SLOW_STEP,
        feed::KEEP_DAYS, feed::MAX_PAGE,
        hooks::MAX_TEXT, hooks::MAX_WAITING, hooks::ROUND, hooks::TRIES,
        members::MAX_SIGNUPS_ALL_PER_HOUR, members::MAX_SIGNUPS_PER_HOUR, members::MIN_PASSWORD, members::MIN_SET_PASSWORD,
        rules::MAX_LEN, rules::MAX_LIST, rules::MAX_REACH,
        schema::MAX_ITEMS, schema::MAX_RICHTEXT, schema::MAX_TEXT,
        search::NEWEST, shield::RECORDS_PER_MINUTE,
        site::FUEL, site::MAX_ASKS, site::MAX_PATH,
        appdata::MAX_MANY, appdata::MAX_ROUTES, appdata::MAX_ROWS, appdata::MAX_TIME_MS, attach::MAX_FILES, calls::SHARE, owncoll::moved::CARRY,
        func::BODY, func::LOG_ROWS, func::MAX_BODY, func::MAX_CALLS, func::MAX_CHAIN, func::MAX_DEPTH, func::MAX_FILE_TEXT,
        func::MAX_LOG_LINES, func::MAX_MODULES, func::MAX_MODULE_BYTES, func::MAX_NOTIFY, func::MAX_REPLY,
        func::MAX_SERVICE_CALLS, func::MAX_SET_BODY, func::MAX_SIGNALS, func::MAX_SIGNAL_BYTES, func::MEMORY, func::STACK, func::TIME,
        media::MAX_BYTES, members::MAX_ATTRIBUTES, query::GROUPS, query::MAX_GROUPS,
        relay::AFTER_ANSWER, relay::AFTER_FAILED, relay::AFTER_FAULT, relay::MAX_ASKS, relay::MAX_SPEC, relay::MAX_WAITS,
        services::LONGEST, services::MAX_ANSWER, services::MAX_SENT, services::TIMEOUT,
        timers::MAX_AGAIN, timers::MAX_TIMERS, timers::ROUND, web::func::MAX_MESSAGE, web::func::MESSAGES_A_SECOND,
    ]
}

/// `doc` with each limit it names (`{{module::CONST}}`, or `{{module::CONST|s}}` for seconds) put as the number this
/// program has. What is not a limit (a template's own `{{ … }}`) is left as it is.
fn fill(doc: &str) -> String {
    let table = limits();
    let mut out = String::with_capacity(doc.len());
    let mut rest = doc;
    while let Some(at) = rest.find("{{") {
        out.push_str(&rest[..at]);
        let tail = &rest[at + 2..];
        let named = tail.find("}}").and_then(|end| {
            let (name, unit) = tail[..end].split_once('|').unwrap_or((&tail[..end], ""));
            table.iter().find(|(n, _)| n == name).map(|(_, v)| (v.said(unit), end))
        });
        match named {
            Some((said, end)) => {
                out.push_str(&said);
                rest = &tail[end + 2..];
            }
            None => {
                out.push_str("{{");
                rest = tail;
            }
        }
    }
    out.push_str(rest);
    out
}

/// What `password_hash` in `data/people.json` is, said there and in the README.
const HASH: &str = "密码的 Argon2id 哈希，标准的 PHC 写法（`$argon2id$v=19$m=…,t=…,p=…$盐$哈希`）。原来的密码照样能登录：登录时用支持 Argon2id 的库，拿用户输入的密码去验证它。";

/// What each key of a record in `data/collections/<name>.json` is.
fn record_keys() -> Value {
    json!({
        "definition": "集合的定义：字段（fields，每个有 name、title、type）、谁能看谁能改、记录页的地址。",
        "records": "线上的每一条记录：字段的值放在字段名下面；以 _ 开头的键是记录本身的信息（字段名不会以 _ 开头）。",
        "id": "记录原来的编号：别的记录的关联字段、data/member-files.json 的 records 里存的就是它。",
        "_owner": "它属于的会员（data/people.json 里的 id）：在网站上添加它的会员，或者后台交给的人；没有就是 null：“每个会员只看、只改自己的”这类规则看的就是它。",
        "_slug": "记录页地址里代表它的那一段，没有就是 null。",
        "_old_slugs": "它以前用过的 _slug：旧地址要跳到现在的地址。",
        "_version": "版本号，线上的内容每改一次加一：改它的人带着读到的版本号来，别人先改了就拒绝。",
        "_submitted_at": "从网站上提交它的时间（UTC，ISO 8601），不是从网站上提交的是 null。",
        "_updated_at": "最后一次改动的时间（UTC，ISO 8601）。",
        "_i18n": "有翻译的记录才有：按语言代码放着译文，例如 {\"en\": {\"title\": \"…\", \"_slug\": \"…\"}}。",
        "_page": "有的记录才有：在这条记录自己的页面上手动做的调整（按屏幕宽度分的样式），已经画进 site/ 里它的页面了；重画页面时照着它加样式。",
        "富文本": "富文本里指向别的记录的链接已经换成了那条记录的页面地址（原来存的是只有 harness 认得的 /_r/<编号>）；那条记录没有对外的页面时，链接照旧是 /_r/<编号>。",
    })
}

/// How many rows a statement reads at most: each row goes on as it is read, so this bounds a piece's list of ids.
const MOST: usize = 4096;

/// Each live record of collection `name`, with what the record itself carries (`record_keys`), to `each` as it is
/// read: one at a time, never the collection whole. Only the fields `def` declares: a field taken out of the
/// definition keeps its values in the stored records, and they stay behind. `own`: the copy of the system's own
/// database, whose table holds them when its content is there (`owncoll::moved`); what data.db keeps beside them
/// (where a link leads) is read on `conn` all the same, the old addresses in `rows` (`old_slugs`).
fn each_record(conn: &crate::db::Connection, name: &str, def: &crate::schema::CollectionDef, own: Option<&crate::db::Connection>, rows: &crate::db::Connection, each: &mut dyn FnMut(Value) -> Result<(), String>) -> Result<(), String> {
    let fail = |e: crate::db::Error| format!("读取集合 {name} 失败：{e}");
    let old = |id: i64| -> Result<Vec<String>, String> {
        let mut st = rows.prepare("SELECT slug FROM _hc_old WHERE collection = ?1 AND id = ?2 ORDER BY slug").map_err(fail)?;
        let slugs = st.query_map(crate::db::params![name.to_string(), id], |r| r.get(0)).map_err(fail)?;
        slugs.collect::<Result<_, _>>().map_err(fail)
    };
    // What `each` said, or a failure of the record's own: the rows after it are read past (the statement steps on).
    let failed: std::cell::RefCell<Option<String>> = Default::default();
    let mut done = |id: i64, mut doc: Value| {
        if failed.borrow().is_some() {
            return;
        }
        let said = old(id).and_then(|slugs| {
            doc["_old_slugs"] = json!(slugs);
            linked(conn, &mut doc);
            each(doc)
        });
        *failed.borrow_mut() = said.err();
    };
    let cols = crate::owncoll::columns(def);
    let q = |n: &str| crate::owncoll::Kind::Sqlite.quote(n);
    let mut last = i64::MIN;
    loop {
        let ids: Vec<crate::db::Result<i64>> = match own {
            Some(own) => {
                let sql = format!("SELECT {} FROM {} WHERE id > ?1 ORDER BY id LIMIT {MOST}", cols.iter().map(|c| q(c)).collect::<Vec<_>>().join(", "), q(name));
                let mut st = own.prepare(&sql).map_err(fail)?;
                let ids = st.query_map([last], |r| {
                    let row = (0..cols.len()).map(|i| r.get_ref(i).map(crate::appdata::json_of)).collect::<Result<Vec<_>, _>>()?;
                    let mut doc = crate::owncoll::record(def, &row);
                    // The times as data.db writes them (`2024-05-02 08:00:00`), as every other take-out has them.
                    for at in ["_submitted_at", "_updated_at"] {
                        if let Some(raw) = doc[at].as_str().filter(|t| t.len() == 19 && t.as_bytes()[10] == b' ') {
                            doc[at] = json!(crate::query::iso(raw));
                        }
                    }
                    let id: i64 = r.get(0)?;
                    done(id, doc);
                    Ok(id)
                });
                ids.map_err(fail)?.collect()
            }
            None => {
                let mut st = conn
                    .prepare(&format!("SELECT id, published, owner, slug, version, submitted_at, updated_at FROM records WHERE collection = ?1 AND published IS NOT NULL AND id > ?2 ORDER BY id LIMIT {MOST}"))
                    .map_err(fail)?;
                let ids = st.query_map(crate::db::params![name.to_string(), last], |r| {
                    let mut doc: Value = serde_json::from_str(&r.get::<_, String>(1)?).unwrap_or_else(|_| json!({}));
                    // A field's name never begins with `_`: what does is the record's own (`_i18n`, `_page`).
                    let declared = |k: &String| k.starts_with('_') || def.field(k).is_some();
                    if let Some(o) = doc.as_object_mut() {
                        o.retain(|k, _| declared(k));
                        for t in o.get_mut("_i18n").and_then(Value::as_object_mut).into_iter().flat_map(|l| l.values_mut()).filter_map(Value::as_object_mut) {
                            t.retain(|k, _| declared(k));
                        }
                    }
                    let id: i64 = r.get(0)?;
                    doc["id"] = json!(id);
                    doc["_owner"] = json!(r.get::<_, Option<i64>>(2)?);
                    doc["_slug"] = json!(r.get::<_, Option<String>>(3)?);
                    doc["_version"] = json!(r.get::<_, i64>(4)?);
                    doc["_submitted_at"] = json!(r.get::<_, Option<String>>(5)?.map(|at| crate::query::iso(&at)));
                    doc["_updated_at"] = json!(crate::query::iso(&r.get::<_, String>(6)?));
                    done(id, doc);
                    Ok(id)
                });
                ids.map_err(fail)?.collect()
            }
        };
        let ids: Vec<i64> = ids.into_iter().collect::<Result<_, _>>().map_err(fail)?;
        if let Some(e) = failed.borrow_mut().take() {
            return Err(e);
        }
        match ids.last() {
            Some(id) if ids.len() == MOST => last = *id,
            _ => return Ok(()),
        }
    }
}

/// A file written as its items come, never whole: what `pretty` writes of its `head` with the list `key` after it
/// (and `end_with`'s `tail` after that), byte for byte. A collection's (`data/collections/<name>.json`, its records
/// as `each_record` reads them), the people's, the member files'.
struct Listed {
    out: std::io::BufWriter<std::fs::File>,
    at: PathBuf,
    records: usize,
}

impl Listed {
    fn begin(at: &Path, head: &Value, key: &str) -> Result<Listed, String> {
        ready(at)?;
        let file = std::fs::File::create(at).map_err(|e| format!("写入 {} 失败：{e}", at.display()))?;
        let mut listed = Listed { out: std::io::BufWriter::new(file), at: at.to_path_buf(), records: 0 };
        // An object of its own, its `}` left open for `records`.
        let head = pretty(head);
        listed.put(&head[..head.len().saturating_sub(2)])?;
        listed.put(format!(",\n  \"{key}\": [").as_bytes())?;
        Ok(listed)
    }

    fn record(&mut self, r: &Value) -> Result<(), String> {
        let text = String::from_utf8_lossy(&pretty(r)).replace('\n', "\n    ");
        let before: &[u8] = if self.records == 0 { b"\n    " } else { b",\n    " };
        self.records += 1;
        self.put(before)?;
        self.put(text.as_bytes())
    }

    fn end(self) -> Result<(), String> {
        self.end_with(&json!({}))
    }

    /// The list closed, then what `tail` (an object) holds, each after the list: where it sorts after it.
    fn end_with(mut self, tail: &Value) -> Result<(), String> {
        let after: &[u8] = if self.records == 0 { b"]" } else { b"\n  ]" };
        self.put(after)?;
        match tail.as_object().is_some_and(|o| !o.is_empty()) {
            true => {
                let tail = pretty(tail);
                self.put(b",")?;
                self.put(&tail[1..])?;
            }
            false => self.put(b"\n}")?,
        }
        std::io::Write::flush(&mut self.out).map_err(|e| format!("写入 {} 失败：{e}", self.at.display()))
    }

    fn put(&mut self, bytes: &[u8]) -> Result<(), String> {
        std::io::Write::write_all(&mut self.out, bytes).map_err(|e| format!("写入 {} 失败：{e}", self.at.display()))
    }
}

/// `v` with every link a rich text makes to a record (`"/_r/<id>"`, which only this program turns into an address)
/// put as the address of that record's page, as the live site writes it for whoever may read every record.
fn linked(conn: &crate::db::Connection, v: &mut Value) {
    match v {
        Value::String(s) if s.contains("\"/_r/") => *s = crate::routes::expand_refs_in(conn, crate::site::Mode::Live, s, crate::access::Viewer::Key, None),
        Value::Array(a) => a.iter_mut().for_each(|x| linked(conn, x)),
        Value::Object(o) => o.values_mut().for_each(|x| linked(conn, x)),
        _ => {}
    }
}

/// The live sources of the pages (every `.html` the site draws: pages, record pages, `200.html`, the parts pages pull
/// in), written under `to` as they are. A front end wrapped as it came is not drawn: its pages are in `site/` as
/// they came. Returns how many.
fn templates(conn: &crate::db::Connection, files: &Path, to: &Path) -> Result<usize, String> {
    let mut n = 0;
    for path in published(conn)?.into_iter().filter(|p| p.ends_with(".html")) {
        let skip = crate::site::is_server_path(&path) || crate::site::held_back(conn, crate::site::Mode::Live, &path) || crate::site::as_is(conn, crate::site::Mode::Live, &path).is_some();
        if let (false, Some(got)) = (skip, stored(conn, files, &path)?) {
            put(&under(to, &path)?, &got)?;
            n += 1;
        }
    }
    Ok(n)
}

/// A file of rows at `at` for a take-out to put its collections' records in as they are read (`each_record`): each
/// collection's table of `defs` as `collections_db` makes it, `_old_slugs`, and `_hc_old`, for `old_slugs`. Its
/// transaction is left open; `collections_db` takes the rows from it once it is committed, and it is removed.
fn rows_db(at: &Path, defs: &[(String, crate::schema::CollectionDef)]) -> Result<crate::db::Connection, String> {
    use crate::owncoll::{self, Kind};
    let fail = |e: crate::db::Error| format!("准备拿出去的记录失败：{e}");
    let db = crate::db::Connection::open(at).map_err(fail)?;
    let mut ddl = "BEGIN;\nCREATE TABLE _old_slugs(collection TEXT NOT NULL, id INTEGER NOT NULL, slug TEXT NOT NULL);\nCREATE TABLE _hc_old(collection TEXT NOT NULL, id INTEGER NOT NULL, slug TEXT NOT NULL);\n".to_string();
    for (_, def) in defs {
        ddl += &owncoll::create(Kind::Sqlite, def)[0];
        ddl += ";\n";
    }
    db.execute_batch(&ddl).map_err(fail)?;
    Ok(db)
}

/// The addresses records of `names` had before (`url_history`, on `conn`), into `rows` (`rows_db`), where they are
/// looked up by record (`each_record`): `MOST` at a time in the order of its key, never all at once.
fn old_slugs(conn: &crate::db::Connection, rows: &crate::db::Connection, names: &[&str]) -> Result<(), String> {
    let fail = |e: crate::db::Error| format!("读取记录以前的地址失败：{e}");
    for name in names {
        let mut last: Option<String> = None;
        loop {
            let sql = format!("SELECT record_id, slug FROM url_history WHERE collection = ?1 AND slug {} ?2 ORDER BY slug LIMIT {MOST}", if last.is_some() { ">" } else { ">=" });
            let piece: Vec<(i64, String)> = conn
                .prepare(&sql)
                .and_then(|mut st| st.query_map(crate::db::params![name.to_string(), last.clone().unwrap_or_default()], |r| Ok((r.get(0)?, r.get(1)?)))?.collect())
                .map_err(fail)?;
            let mut put = rows.prepare("INSERT INTO _hc_old(collection, id, slug) VALUES (?1, ?2, ?3)").map_err(fail)?;
            for (id, slug) in &piece {
                put.execute(crate::db::params![name.to_string(), *id, slug.clone()]).map_err(fail)?;
            }
            let full = piece.len() == MOST;
            match piece.into_iter().last() {
                Some((_, slug)) if full => last = Some(slug),
                _ => break,
            }
        }
    }
    rows.execute_batch("CREATE INDEX _hc_old_of ON _hc_old(collection, id, slug)").map_err(fail)
}

/// Record `r` of collection `name` as a row of its table in `rows` (`rows_db`), with the addresses it had before.
fn put_row(rows: &crate::db::Connection, name: &str, def: &crate::schema::CollectionDef, r: &Value) -> Result<(), String> {
    use crate::owncoll::{self, Kind};
    let fail = |e: crate::db::Error| format!("准备拿出去的记录失败：{e}");
    let q = |n: &str| Kind::Sqlite.quote(n);
    let cols = owncoll::columns(def);
    let marks: Vec<String> = (1..=cols.len()).map(|i| format!("?{i}")).collect();
    let sql = format!("INSERT INTO {}({}) VALUES ({})", q(name), cols.iter().map(|c| q(c)).collect::<Vec<_>>().join(", "), marks.join(", "));
    rows.prepare(&sql).and_then(|mut st| st.execute(owncoll::cells(def, r).iter().map(crate::appdata::param).collect::<Result<Vec<_>, _>>().map_err(crate::db::Error::Other)?)).map_err(fail)?;
    for slug in r["_old_slugs"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        rows.execute("INSERT INTO _old_slugs(collection, id, slug) VALUES (?1, ?2, ?3)", crate::db::params![name.to_string(), r["id"].as_i64().unwrap_or_default(), slug.to_string()]).map_err(fail)?;
    }
    Ok(())
}

/// Every collection of `defs` in one plain SQLite file at `at`, for `sqlite3` and any driver: each collection's
/// table as a system keeps it in its own database (`owncoll`), its rows taken from the file at `rows` (`rows_db`) by
/// SQLite itself, the definitions in `_collections`; and, for this file alone, the addresses records had before in
/// `_old_slugs`. No trigger, and nothing that needs this program to read or write it. Returns the unique fields
/// whose live values repeat, as the README names them: their index is a plain one, so the take-out still goes out.
fn collections_db(at: &Path, rows: &Path, defs: &[(String, crate::schema::CollectionDef)]) -> Result<Vec<String>, String> {
    use crate::owncoll::{self, Kind};
    let fail = |e: crate::db::Error| format!("写 data/collections.db 失败：{e}");
    let q = |n: &str| Kind::Sqlite.quote(n);
    let db = crate::db::Connection::open(at).map_err(fail)?;
    db.execute("ATTACH DATABASE ?1 AS rows", [rows.to_string_lossy().into_owned()]).map_err(fail)?;
    let mut ddl = format!("BEGIN;\n{};\nCREATE TABLE _old_slugs(collection TEXT NOT NULL, id INTEGER NOT NULL, slug TEXT NOT NULL);\n", owncoll::definitions_table(Kind::Sqlite));
    for (_, def) in defs {
        ddl += &owncoll::create(Kind::Sqlite, def)[0];
        ddl += ";\n";
    }
    db.execute_batch(&ddl).map_err(fail)?;
    for (name, def) in defs {
        db.execute("INSERT INTO _collections(name, definition) VALUES (?1, ?2)", crate::db::params![name.clone(), json!(def).to_string()]).map_err(fail)?;
        db.execute_batch(&format!("INSERT INTO main.{t} SELECT * FROM rows.{t}", t = q(name))).map_err(fail)?;
    }
    db.execute_batch("INSERT INTO main._old_slugs SELECT * FROM rows._old_slugs").map_err(fail)?;
    // The indexes, after the rows. A unique field whose live values repeat gets a plain one: rare, as every write
    // is checked, but a field made unique later is checked on the values' JSON text (`changes::check_structure`),
    // where 5 and 5.0 differ.
    let mut repeats = vec![];
    let mut ddl = String::new();
    for (name, def) in defs {
        let mut def = def.clone();
        for f in def.fields.iter_mut().filter(|f| f.unique) {
            let twice = format!("SELECT 1 FROM {} WHERE {c} IS NOT NULL GROUP BY {c} HAVING count(*) > 1", q(name), c = q(&f.name));
            if db.prepare(&twice).and_then(|mut st| st.exists([])).map_err(fail)? {
                (f.unique, f.index) = (false, true);
                repeats.push(format!("`{name}` 的 `{}`", f.name));
            }
        }
        for sql in &owncoll::create(Kind::Sqlite, &def)[1..] {
            ddl += sql;
            ddl += ";\n";
        }
    }
    db.execute_batch(&ddl).map_err(fail)?;
    db.execute_batch("COMMIT; DETACH DATABASE rows").map_err(fail)?;
    Ok(repeats)
}

/// The collections a copy of a system's own database holds while its content is there (`owncoll::moved`), by
/// name, as `_collections` defines them.
fn own_defs(own: &crate::db::Connection) -> Result<Vec<(String, crate::schema::CollectionDef)>, String> {
    let rows: Vec<(String, String)> = own
        .prepare("SELECT name, definition FROM _collections ORDER BY name")
        .and_then(|mut st| st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect())
        .map_err(|e| format!("读取集合的定义失败：{e}"))?;
    rows.into_iter()
        .map(|(name, def)| match serde_json::from_str(&def) {
            Ok(def) => Ok((name, def)),
            Err(e) => Err(format!("集合“{name}”的定义读不出来（{e}），它的记录没法照定义拿出去：先在后台把它修好再拿。")),
        })
        .collect()
}

/// The collections' tables and `_collections` taken out of `own`, a copy of a system's own database that held its
/// content, for `collections_db` to make them again there as every take-out has them. The indexes and triggers the
/// system put on those tables itself (a migration's, another program's) are returned, to be made again after the rows.
fn unmade(own: &crate::db::Connection) -> Result<Vec<String>, String> {
    let fail = |e: crate::db::Error| format!("准备拿出去的数据失败：{e}");
    let names: Vec<String> = own.prepare("SELECT name FROM _collections").and_then(|mut st| st.query_map([], |r| r.get(0))?.collect()).map_err(fail)?;
    let kept: Vec<String> = own
        .prepare("SELECT sql FROM sqlite_master WHERE type IN ('index', 'trigger') AND sql IS NOT NULL AND name NOT LIKE 'hc:%' AND tbl_name IN (SELECT name FROM _collections) ORDER BY type, name")
        .and_then(|mut st| st.query_map([], |r| r.get(0))?.collect())
        .map_err(fail)?;
    let drop: String = names.iter().map(String::as_str).chain(["_collections"]).map(|n| format!("DROP TABLE {};\n", crate::owncoll::Kind::Sqlite.quote(n))).collect();
    own.execute_batch(&drop).map_err(fail)?;
    Ok(kept)
}

/// How many tables of the system's own are in the copy of its database at `at`: not the collections' (and what goes
/// with them) where its content was there (`moved`).
fn own_tables(at: &Path, moved: bool) -> Result<usize, String> {
    let c = crate::db::Connection::open(at).map_err(|e| format!("打不开拿出去的数据：{e}"))?;
    let fail = |e: crate::db::Error| format!("读取拿出去的数据失败：{e}");
    let collections: Vec<String> = match moved {
        true => c.prepare("SELECT name FROM _collections").and_then(|mut st| st.query_map([], |r| r.get(0))?.collect()).map_err(fail)?,
        false => vec![],
    };
    let with = ["_collections", "_old_slugs", "_ids"];
    Ok(c.tables().map_err(fail)?.iter().filter(|t| !moved || !(collections.contains(t) || with.contains(&t.as_str()))).count())
}

/// The JSON Schema of a collection's definition (`data/schema.json`): what `definition` in each
/// `data/collections/<name>.json` and each row of `_collections` holds. Who may read or add records is a keyword or
/// a rule (`RULES.md`), as the definitions are written.
fn definitions_schema() -> Value {
    let mut schema = serde_json::to_value(schemars::schema_for!(crate::schema::CollectionDef)).unwrap_or_default();
    for key in ["read", "create"] {
        if let Some(said) = schema.pointer_mut(&format!("/$defs/Access/properties/{key}")) {
            *said = json!({ "anyOf": [said.take(), { "type": "string", "description": "一条规则，写法见 RULES.md" }] });
        }
    }
    schema
}

/// The live views (the back office's screens over a collection), by name.
fn views(conn: &crate::db::Connection) -> Result<Value, String> {
    let fail = |e: crate::db::Error| format!("读取界面失败：{e}");
    let mut st = conn.prepare("SELECT name, published FROM views WHERE published IS NOT NULL ORDER BY name").map_err(fail)?;
    let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).map_err(fail)?;
    let mut out = serde_json::Map::new();
    for row in rows {
        let (name, def) = row.map_err(fail)?;
        out.insert(name, serde_json::from_str(&def).unwrap_or(Value::Null));
    }
    Ok(Value::Object(out))
}

/// Members' own uploads (`media::MEMBER_DIR`) copied into `data/member-files/`, and who each is whose, in
/// `data/member-files.json`, written as they come (`Listed`): never all at once. How many.
fn member_files(sys: &crate::System, conn: &crate::db::Connection, data: &Path) -> Result<usize, String> {
    let fail = |e: crate::db::Error| format!("读取会员的文件失败：{e}");
    let from = sys.uploads().join(crate::media::MEMBER_DIR);
    let about = json!({
        "files": "会员自己上传的每个文件。",
        "name": "在 data/member-files/ 里的文件名。",
        "address": "记录里指向它的地址：原来只有上传它的会员、后台的管理员、带密钥的程序和能读到引用它的线上记录的人打得开。",
        "owner": "上传它的会员（data/people.json 里的 id）；不知道是谁的，是 null。",
        "bytes": "大小（字节）。", "created": "上传的时间（UTC）。",
        "records": "线上引用它的记录的 id。",
    });
    let mut listed = Listed::begin(&data.join("member-files.json"), &json!({ "about": about }), "files")?;
    crate::db::each_name_in(&from, &|name| from.join(name).is_file(), &mut |name| {
        let owner: Option<(i64, i64, String)> =
            conn.query_row("SELECT member_id, bytes, created_at FROM member_files WHERE name = ?1", [&name], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).ok();
        let mut st = conn.prepare("SELECT u.record FROM file_uses u JOIN records r ON r.id = u.record WHERE u.name = ?1 AND r.published IS NOT NULL ORDER BY u.record").map_err(fail)?;
        let records: Vec<i64> = st.query_map([&name], |r| r.get(0)).map_err(fail)?.collect::<Result<_, _>>().map_err(fail)?;
        let to = data.join("member-files").join(&name);
        std::fs::create_dir_all(data.join("member-files")).map_err(|e| format!("复制会员的文件失败：{e}"))?;
        std::fs::copy(from.join(&name), &to).map_err(|e| format!("复制会员的文件 {name} 失败：{e}"))?;
        listed.record(&json!({
            "name": name, "address": format!("{}{}/{name}", sys.upload_url(), crate::media::MEMBER_DIR),
            "owner": owner.as_ref().map(|o| o.0), "bytes": owner.as_ref().map(|o| o.1), "created": owner.map(|o| o.2), "records": records,
        }))
    })?;
    let n = listed.records;
    listed.end()?;
    Ok(n)
}

/// The shape of the system, for `system.json`: its 端 and their doors as `ends` has them, what its live settings
/// say, the hooks, services and secrets it uses with nothing of their secrets.
fn shape(conn: &crate::db::Connection, name: &str, title: Option<String>, ends: &[crate::ends::End]) -> Result<Value, String> {
    let fail = |e: crate::db::Error| format!("读取系统的设置失败：{e}");
    let mut out = json!({
        "about": {
            "name": "系统的名字。", "title": "系统的标题。",
            "ends": "它的端（网站本身之外的，每个是 site/ 里的一个文件夹）：name 是文件夹和网址，title 是标题，enter 是谁能进（public 谁都能，members 登录的会员，别的是对会员的条件），accounts 是用哪个端的账号（没有就是自己的，空的是网站本身的，或者整个系统共用的那一份），signup 是访客能不能自己注册，tags 是这个端的人能带的标签，people_title、tags_title 是后台人员页和标签的叫法。",
            "member_login": "会员能不能登录。", "member_signup": "访客能不能自己注册网站本身的账号（端的看 ends 里的 signup）。",
            "site_name": "网站的名字。", "languages": "网站的语言：list 里第一个是默认的，网址前不加东西；别的语言在网址前加 /<语言代码>；有 domain 的语言在自己的域名上不用加（site/<域名>/）。",
            "strings": "页面上的文字的翻译。", "import_map": "页面加载脚本模块用的 import map（已经写进 site/ 里画出来的页面了；原样包进来的前端的页面里没有）。",
            "script_origins": "页面允许从哪些别的网站加载脚本。", "held_back": "放在网站里、但不给访客的文件（多是包进前端时没有页面用到的，常常写着密码或密钥）：在 held-back/ 里，不在 site/ 里。",
            "timers": "定时任务：每隔 every_minutes 分钟调用一次 path 这个函数（代码在 back-end/ 里）；有 at 的，在 at 这个钟点跑，every_minutes 是 1440 的整数倍（每几天一次），时区是 UTC 往东 tz_offset_minutes 分钟。要你的后端照样定时去调用它，见 HOST-API.md。",
            "routines": "例行任务：harness 的 AI 助手定时照着 instruction 去做的事（替哪个后台账号做、管理员让它直接发布时说的原话，都没有拿出来）。拿出去以后没有人做了。",
            "notes": "给 harness 的 AI 助手看的站点说明。",
            "hooks": format!("Webhook：有 events 里的事时，harness 发消息到 host 这台服务器（kind 是哪一种去处，custom 是自定义的地址）。完整的地址和签名用的字是密钥，没有拿出来。事件：{}。发什么、怎么发见 INTERFACE.md 的“Webhook”一节。", crate::hooks::EVENTS.map(|(k, name)| format!("{k} {name}")).join("，")),
            "services": "函数调用的外部服务：name 是函数里用的名字，base 是它的地址，auth 是怎么带密钥（param 是带密钥的参数或头的名字），note 是备注，has_key 是原来有没有密钥。密钥没有拿出来：用你自己的。",
            "secrets": "函数用 secrets.set 存的机密的名字。值没有拿出来：用你自己的。",
            "as_is": "原样包进来的前端，按端（空的名字是网站本身）：site/ 里它的文件就是放进来时的样子，里面以 / 开头、指向它自己文件的地址没有改。routes_itself 是 true 的，自己管网址（单页应用）：它里面找不到文件、最后一段不带 . 的地址都要回答它的 200.html（它自己没有 200.html 的，拿出来时用它的首页做了一个）。两件事都见 README.md。",
            "waits": "函数用 waits.set 交给服务器、一遍遍去问外部服务的事（HOST-API.md）：key 是名字，set_by 是哪个函数设的，last_at 是最近一次问的时间（问出的错是函数和外部服务自己的话，没有拿出来）。要问什么（spec）是加密存的，没有拿出来：拿出去以后没有人去问了，要你的后端照样做。",
        },
        "name": name, "title": title, "ends": ends,
        "member_login": crate::members::login_enabled(conn, false), "member_signup": crate::members::signup_enabled(conn, false),
    });
    for key in ["site_name", "languages", "strings", "import_map", "script_origins", "timers", "routines", crate::site::AS_IS] {
        let v = crate::changes::setting(conn, key, false);
        if !v.is_null() {
            out[key] = v;
        }
    }
    let held = crate::site::held_list(conn, crate::site::Mode::Live).ok_or("读不出哪些站点文件不给访客（held_back）：没有拿出去。")?;
    let held: Vec<String> = held.into_iter().filter(|p| crate::site::exists(conn, crate::site::Mode::Live, p)).collect();
    if !held.is_empty() {
        out["held_back"] = json!(held);
    }
    // A routine names the admin it works for (`by`, an email) and keeps their words it publishes on (`approval`):
    // nothing of the back office's accounts or talk goes out.
    for r in out.get_mut("routines").and_then(Value::as_array_mut).into_iter().flatten().filter_map(Value::as_object_mut) {
        r.remove("by");
        r.remove("approval");
    }
    let notes: Option<String> = conn.query_row("SELECT published FROM notes WHERE id = 1", [], |r| r.get(0)).ok().flatten();
    if let Some(v) = notes.and_then(|n| serde_json::from_str::<Value>(&n).ok()).filter(|v| !v.is_null()) {
        out["notes"] = v;
    }
    let mut hooks = vec![];
    for h in crate::hooks::list(conn) {
        let events: String = conn.query_row("SELECT events FROM hooks WHERE id = ?1", [h["id"].as_i64().unwrap_or_default()], |r| r.get(0)).map_err(fail)?;
        hooks.push(json!({ "kind": h["kind"], "host": h["host"], "events": serde_json::from_str::<Value>(&events).unwrap_or(Value::Null) }));
    }
    out["hooks"] = json!(hooks);
    let services: Vec<Value> = crate::services::list(conn)
        .into_iter()
        .map(|s| json!({ "name": s["name"], "base": s["base"], "auth": s["auth"], "param": s["param"], "note": s["note"], "has_key": s["has_key"] }))
        .collect();
    out["services"] = json!(services);
    let mut st = conn.prepare("SELECT name FROM fn_secrets ORDER BY name").map_err(fail)?;
    out["secrets"] = json!(st.query_map([], |r| r.get::<_, String>(0)).map_err(fail)?.collect::<Result<Vec<_>, _>>().map_err(fail)?);
    let mut st = conn.prepare("SELECT key, set_by, last_at FROM fn_waits ORDER BY key").map_err(fail)?;
    let waits = st.query_map([], |r| Ok(json!({ "key": r.get::<_, String>(0)?, "set_by": r.get::<_, String>(1)?, "last_at": r.get::<_, Option<String>>(2)? })));
    out["waits"] = json!(waits.map_err(fail)?.collect::<Result<Vec<_>, _>>().map_err(fail)?);
    Ok(out)
}

/// The live files of the back end's folder (`site::SERVER_DIR`) and every function's code (`func::DIR`, in the back
/// end's folder, the site's or a 端's) written under `to` at the paths they had in the site, so every `import` between
/// them finds what it found there. Not `INTERFACE.md`, which holds what was written there. Returns their paths.
fn back_end(conn: &crate::db::Connection, files: &Path, to: &Path) -> Result<Vec<String>, String> {
    let mut out = vec![];
    for path in published(conn)?.into_iter().filter(|p| (crate::site::is_server_path(p) || crate::func::is_fn_path(p)) && p != crate::appdata::INTERFACE) {
        let Some(got) = stored(conn, files, &path)? else { continue };
        put(&under(to, &path)?, &got)?;
        out.push(path);
    }
    Ok(out)
}

fn pretty(v: &Value) -> Vec<u8> {
    serde_json::to_vec_pretty(v).unwrap_or_default()
}

/// The accounts of the system on `conn`, each with its password hash as stored (a standard Argon2id PHC string), and
/// the tags it can give them.
/// Written to `at` (`data/people.json`) as they come (`Listed`), never all at once; how many.
fn people(conn: &crate::db::Connection, at: &Path) -> Result<usize, String> {
    let fail = |e: crate::db::Error| format!("读取人员失败：{e}");
    let mut tags: Vec<String> = vec![];
    // A system with one list of people keeps its tags once, not as a draft (`ends::People`); never set there, they
    // are what its live 端 carry, as they are for a system whose 端 each keep their own (`ends::load`).
    let set: Option<crate::ends::People> = crate::ends::shared_people(conn)
        .then(|| conn.query_row("SELECT value FROM site_settings WHERE key = 'people'", [], |r| r.get::<_, String>(0)).ok())
        .flatten()
        .and_then(|t| serde_json::from_str(&t).ok());
    let all = match set {
        Some(p) => p.tags,
        None => crate::ends::load(conn, false).into_iter().flat_map(|e| e.tags).collect(),
    };
    for t in all {
        if !tags.contains(&t) {
            tags.push(t);
        }
    }
    let about = json!({
        "tags": "最外面的 tags 是这个系统可以给人的标签（角色）；每个人的 tags 是他带的标签。",
        "people": "每个账号。",
        "id": "原来的编号：记录的 _owner 和 data/member-files.json 的 owner 存的就是它。",
        "account": "登录用的账号：邮箱，或者一个名字。", "name": "显示的名字。",
        "attributes": "给这个人记的其他属性：端的进门条件里的 member.<名字> 读的就是它们。",
        "status": "active 能登录，disabled 停用了，不能登录。", "created": "建账号的时间（UTC）。", "last_login": "最近一次登录的时间（UTC）。",
        "end": "账号属于哪个端；空的是网站本身的，或者整个系统共用的那一份。",
        "password_hash": HASH,
    });
    // `about`, `people`, `tags`: as `pretty` writes the three, in the order of their names.
    let mut listed = Listed::begin(at, &json!({ "about": about }), "people")?;
    let person = |r: &crate::db::Row| -> crate::db::Result<Value> {
            let mut data: Value = serde_json::from_str(&r.get::<_, String>(6)?).unwrap_or_else(|_| json!({}));
            let tags = crate::members::tags_of(&data);
            if let Some(o) = data.as_object_mut() {
                o.remove(crate::members::TAGS);
            }
            Ok(json!({
                "id": r.get::<_, i64>(0)?, "account": r.get::<_, String>(1)?, "name": r.get::<_, String>(2)?, "tags": tags, "attributes": data,
                "status": r.get::<_, String>(3)?, "created": r.get::<_, String>(4)?, "last_login": r.get::<_, Option<String>>(5)?,
                "end": r.get::<_, String>(7)?, "password_hash": r.get::<_, String>(8)?,
            }))
    };
    let mut st = conn.prepare("SELECT id, email, name, status, created_at, last_login, data, surface, password_hash FROM members ORDER BY id").map_err(fail)?;
    st.each([], fail, |r| listed.record(&person(r).map_err(fail)?).map(|()| true))?;
    let n = listed.records;
    listed.end_with(&json!({ "tags": tags }))?;
    Ok(n)
}

/// What the harness did at `address` (a path), when only the harness answers it: what someone taking the system out
/// must replace. `collections`: the system's, whose forms post to `/<collection>/new`.
fn harness_service(address: &str, collections: &[String]) -> Option<String> {
    let seg: Vec<&str> = address.split('/').filter(|s| !s.is_empty()).collect();
    let data = |c: &str| format!("数据在 `data/collections/{c}.json`。");
    Some(match seg.as_slice() {
        ["api", "v1", "members", "login" | "signup"] => "会员登录 / 注册。`POST` JSON `{email, password}`（注册多一个 `name`）→ `{ok: true, member: {id, email, name, end, tags, …属性}}`，同时种下会话 cookie `hc_member`；不对时是 `{ok: false, error}`，各种状态码见下面“会员账号”一节。账号和密码哈希在 `data/people.json`。".into(),
        ["api", "v1", "members", "logout"] => "会员退出。`POST`（`{everywhere: true}` 退出所有设备）→ `{ok: true}`，清掉 cookie `hc_member`。".into(),
        ["api", "v1", "members", "password"] => "会员改密码。`POST` JSON `{password: 原密码, new_password}` → `{ok: true}`；原密码不对是 401。".into(),
        ["api", "v1", "members", "me"] => "现在登录的是谁。`GET` → `{ok: true, member: {id, email, name, end, tags, …属性} 或 null}`，凭 cookie `hc_member`（或者 `Authorization: Bearer` 带的会话）。".into(),
        ["api", "v1", "members", "upload"] => "登录的会员上传一个文件。`POST` multipart，字段名 `file` → `{ok: true, result: {path, …}}`，`path` 是文件的地址。".into(),
        ["api", "v1", "members", ..] => "harness 的会员接口。账号在 `data/people.json`。".into(),
        ["api", "v1", "content", c, rest @ ..] => {
            let how = match rest {
                [] => format!("集合 `{c}` 的记录。`GET` → `{{items: [...], more, cursor}}`（参数 `limit`、`offset`、`sort`、字段过滤；`cursor` 是接着取变化用的）；`POST` JSON 一条新记录 → 201 `{{ok: true, id}}`。"),
                ["changes", ..] => format!("集合 `{c}` 有什么变了（`GET ?after=<cursor>`，或者 `changes/stream` 一直推送）。"),
                _ => format!("集合 `{c}` 的一条记录。`GET` 读、`PATCH` JSON 改、`DELETE` 删。"),
            };
            format!("{how}{}", data(c))
        }
        ["api", "v1", "search", ..] => "搜索线上的记录。`GET ?q=…&collection=…&limit=…` → `{items: [...]}`。数据在 `data/collections/`。".into(),
        ["api", "v1", "media", ..] => "上传图片或文件，要带有写权限的密钥（`Authorization: Bearer`）。`POST` multipart，字段名 `file` → `{ok: true, result: {path, …}}`，`path` 是文件的地址。".into(),
        ["api", "v1", "assistant", ..] => "harness 给会员的 AI 助手。".into(),
        ["api", "v1", ..] => "harness 自己的接口。".into(),
        ["account", which, ..] => format!("harness 的会员页面 `/account/{which}`（登录、注册、退出）：`GET` 是页面，`POST` 表单字段 `email`、`password`（注册多一个 `name`），成功后跳到表单里的 `next`（没有就回首页），种下 cookie `hc_member`；退出清掉它，回首页。账号在 `data/people.json`。"),
        ["_hc", ..] => "harness 内部用的地址。".into(),
        [c, "new"] if collections.iter().any(|x| x == c) => format!("harness 接收的表单：`POST` 表单字段，在集合 `{c}` 里加一条记录，然后跳回 `next`（没有就回首页）并带上 `?sent=1`。{}", data(c)),
        // Answered below, as the system's own (`whole`).
        _ if crate::func::is_fn_path(address.trim_matches('/')) => String::new(),
        _ => return None,
    })
}

/// Adds a place `file` calls harness `address` at, once per address: the file named among its first `SHOWN`, and
/// counted past them (`more`) when `counted`, a file of the front end as it went out met once (`harness_calls`).
fn add(found: &mut Vec<Call>, method: &str, address: &str, what: &str, file: &str, near: &str, counted: bool) {
    match found.iter_mut().find(|c| c.address == address) {
        Some(c) => {
            if !c.files.iter().any(|f| f == file) {
                match c.files.len() < SHOWN {
                    true => c.files.push(file.to_string()),
                    false => c.more += usize::from(counted),
                }
            }
            if c.method.is_empty() {
                c.method = method.to_string();
            }
        }
        None => found.push(Call { method: method.into(), address: address.into(), files: vec![file.into()], more: 0, near: near.into(), answer: what.into() }),
    }
}

/// Every address in the front end as it went out (`site`: rendered pages and served scripts) that only the harness
/// answers. Read as text: an address a script puts together from pieces is found by its first piece.
fn harness_calls(site: &Path, collections: &[String]) -> Result<Vec<Call>, String> {
    let mut found: Vec<Call> = vec![];
    each_file(site, &mut |file| {
        let rel = file.strip_prefix(site).unwrap_or(file).to_string_lossy().replace('\\', "/");
        if !matches!(rel.rsplit('.').next(), Some("html" | "js" | "mjs")) {
            return Ok(());
        }
        let Ok(text) = std::fs::read_to_string(file) else { return Ok(()) };
        // Each address once a file.
        let mut here = std::collections::HashSet::new();
        let folder = rel.rsplit_once('/').map_or("", |(d, _)| d);
        let edge = |c: char| c.is_whitespace() || "\"'`()<>,;=${}[]|\\^*".contains(c);
        let mut start = 0;
        for (i, c) in text.char_indices().chain([(text.len(), ' ')]) {
            if !edge(c) {
                continue;
            }
            let token = text[start..i].split(['?', '#']).next().unwrap_or_default();
            let at = start;
            start = i + c.len_utf8();
            let token = token.strip_prefix("./").unwrap_or(token);
            let path = if token.starts_with('/') {
                token.to_string()
            } else if token.starts_with("_fn/") {
                if folder.is_empty() { format!("/{token}") } else { format!("/{folder}/{token}") }
            } else {
                continue;
            };
            let path = if path.len() > 1 { path.trim_end_matches('/').to_string() } else { path };
            if let Some(what) = harness_service(&path, collections).filter(|_| here.insert(path.clone())) {
                add(&mut found, "", &path, &what, &format!("site/{rel}"), around(&text, at), true);
            }
        }
        Ok(())
    })?;
    Ok(found)
}

/// The text around offset `at`, cut at character boundaries.
fn around(text: &str, at: usize) -> &str {
    let (mut from, mut to) = (at.saturating_sub(160), (at + 240).min(text.len()));
    while !text.is_char_boundary(from) {
        from -= 1;
    }
    while !text.is_char_boundary(to) {
        to += 1;
    }
    &text[from..to]
}

/// Each file under `dir`, in the order of their paths: each folder's names a piece at a time (`db::each_name_in`),
/// never every path at once.
fn each_file(dir: &Path, each: &mut dyn FnMut(&Path) -> Result<(), String>) -> Result<(), String> {
    crate::db::each_name_in(dir, &|_| true, &mut |name| {
        let p = dir.join(name);
        match p.is_dir() {
            true => each_file(&p, each),
            false => each(&p),
        }
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    /// Live values that repeat in a unique field do not stop the take-out: that field's index is a plain one, and
    /// it is named; the others stay unique.
    #[test]
    fn a_unique_field_whose_values_repeat_still_goes_out_with_a_plain_index() {
        let def: crate::schema::CollectionDef = serde_json::from_value(json!({
            "name": "drums", "title": "鼓",
            "fields": [{"name": "title", "title": "名称", "type": "text", "unique": true}, {"name": "code", "title": "编号", "type": "text", "unique": true}]
        }))
        .unwrap();
        let at = crate::scratch::root().join(format!("hc-collections-{:016x}.db", rand::random::<u64>()));
        let rows_at = at.with_extension("rows.db");
        let defs = [("drums".to_string(), def.clone())];
        let rows = super::rows_db(&rows_at, &defs).unwrap();
        for r in [json!({"id": 1, "title": "雪", "code": "a", "_version": 0}), json!({"id": 2, "title": "雪", "code": "b", "_version": 0})] {
            super::put_row(&rows, "drums", &def, &r).unwrap();
        }
        rows.execute_batch("COMMIT").unwrap();
        drop(rows);
        let repeats = super::collections_db(&at, &rows_at, &defs);
        let _ = std::fs::remove_file(&rows_at);
        let db = crate::db::Connection::open(&at).unwrap();
        let unique: Vec<(String, i64)> = db
            .prepare("SELECT name, \"unique\" FROM pragma_index_list('drums') WHERE origin = 'c' ORDER BY name")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let _ = std::fs::remove_file(&at);
        assert_eq!(repeats.unwrap(), ["`drums` 的 `title`"]);
        assert_eq!(unique, [("hc:drums:code".to_string(), 1), ("hc:drums:title".to_string(), 0)]);
    }
}
