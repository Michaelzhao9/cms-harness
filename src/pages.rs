//! What a page of the built-in website is made of: site files by path, the built-in templates for public
//! collections, and how a draft is rendered. Every path no other route claims is answered from here
//! (`web::site` hands the request over).

use crate::db::Connection;
use crate::site::{self, Mode};
use crate::App;
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use base64::Engine;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

/// A gzip copy of an answer's body made before (a cached page's), sent instead of compressing it again.
#[derive(Clone)]
pub struct Gzipped(pub axum::body::Bytes);

/// The draft of the page (or file) at `path`, as the preview renders it: (status, body). For `check_page`, which
/// looks at what was just written without a browser.
pub fn draft(app: &App, sys: &crate::System, conn: &Connection, path: &str) -> (u16, Vec<u8>) {
    draft_as(app, sys, conn, path, &[], None)
}

/// `draft`, asked for with a query and as a member would see the page (`member` as templates get it): a member
/// who need not exist, so a page behind a login can be looked at before anything is published and anyone has
/// signed up.
pub fn draft_as(app: &App, sys: &crate::System, conn: &Connection, path: &str, query: &[(String, String)], member: Option<Value>) -> (u16, Vec<u8>) {
    use futures_util::FutureExt;
    let resp = preview(app, sys, conn, path, query, member);
    let status = resp.status().as_u16();
    // A file beside the database is read from there; every other site response is built in memory, so its body is
    // ready at once.
    if let Some(bytes) = read_on_disk(&resp) {
        return (status, bytes.unwrap_or_default());
    }
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX).now_or_never().and_then(Result::ok).map(|b| b.to_vec()).unwrap_or_default();
    (status, body)
}

/// The status the preview answers `path` with. A file beside the database is not read for it, however large.
pub fn draft_status(app: &App, sys: &crate::System, conn: &Connection, path: &str) -> u16 {
    preview(app, sys, conn, path, &[], None).status().as_u16()
}

fn preview(app: &App, sys: &crate::System, conn: &Connection, path: &str, query: &[(String, String)], member: Option<Value>) -> Response {
    let v = Visit { app, sys, conn, writes: sys.cache.writes(), mode: Mode::Preview, base: "", path, query, if_none_match: None, framers: "'self'".into(), member, lang: crate::i18n::Lang::Zh,
        admin_url: "/admin".into(), host: String::new(), accept_language: String::new(), site: Default::default() };
    v.respond()
}

/// The answer for a server route that is not there (`/admin/static/x`, `/_hc/y`): a few bytes. Not the site's own
/// 404 page, which would be drawn and kept once for every address someone makes up.
fn unserved() -> Response {
    (StatusCode::NOT_FOUND, [(header::CONTENT_TYPE, "text/plain; charset=utf-8"), (header::CACHE_CONTROL, "no-cache")], "没有这个页面。").into_response()
}

/// The stored bytes found missing or short while serving, each said once in the log.
static LOST: std::sync::Mutex<std::collections::BTreeSet<site::BlobHash>> = std::sync::Mutex::new(std::collections::BTreeSet::new());

/// Server routes the site never answers for.
fn reserved(rel: &str) -> bool {
    rel == "mcp" || ["admin", "api", "uploads", "_hc"].iter().any(|p| rel == *p || rel.starts_with(&format!("{p}/")))
}

/// Whether serving never answers site file `name` itself, however it is asked for: one under a server route, a
/// record's detail template, a function's source, the back end's files, a file held back from visitors (`held`).
/// What recognizing a site reads as the site's files goes by this too.
pub(crate) fn never_served(name: &str, held: &dyn Fn(&str) -> bool) -> bool {
    reserved(name) || site::check_path(name).is_err() || name == "_item.html" || name.ends_with("/_item.html") || site::kept_by_server(name) || held(name)
}

/// One request: which mode, which file or built-in template.
pub(crate) struct Visit<'a> {
    pub(crate) app: &'a App,
    /// The system the page is of: its page cache, its uploads.
    pub(crate) sys: &'a crate::System,
    pub(crate) conn: &'a Connection,
    /// The count of the server's writes as `conn`'s view began (`Read::writes`): what a kept page is checked by.
    pub(crate) writes: u64,
    pub(crate) mode: Mode,
    /// The preview's prefix (`/_hc/preview/<token>`); empty on the live site.
    pub(crate) base: &'a str,
    /// The page's path as a visitor sees it.
    pub(crate) path: &'a str,
    pub(crate) query: &'a [(String, String)],
    pub(crate) if_none_match: Option<String>,
    /// Who may frame the page (`frame-ancestors`).
    pub(crate) framers: String,
    /// The logged-in member (live site only), as templates see it.
    pub(crate) member: Option<Value>,
    /// The visitor's language, for the built-in pages.
    pub(crate) lang: crate::i18n::Lang,
    /// Where the admin opens (its own origin in separate mode), for the empty site's welcome.
    pub(crate) admin_url: String,
    /// The host the request came to (a language may have its own domain), and the browser's languages.
    pub(crate) host: String,
    pub(crate) accept_language: String,
    /// The site language this request is in, and the path without its prefix; set by `respond`.
    pub(crate) site: std::cell::RefCell<Option<SiteNow>>,
}

/// A multilingual site's languages, the one this request is in, and the path inside it.
pub(crate) struct SiteNow {
    langs: crate::langs::Languages,
    cur: crate::langs::Current,
    rest: String,
}

/// The built-in sign-up or login page after a form post (`which` is "login" or "signup"), with an error.
pub fn account_page(app: &App, sys: &crate::System, conn: &Connection, which: &str, form: Value, status: StatusCode, lang: crate::i18n::Lang) -> Response {
    let path = format!("/account/{which}");
    let v = Visit { app, sys, conn, writes: sys.cache.writes(), mode: Mode::Live, base: "", path: &path, query: &[], if_none_match: None, framers: "'self'".into(), member: None, lang, admin_url: "/admin".into(),
        host: String::new(), accept_language: String::new(), site: Default::default() };
    let mut extra = json!({ "mode": which, "next": "", "email": "", "name": "", "error": null, "signup": crate::ends::signup_at(conn, form["next"].as_str().unwrap_or_default(), false) });
    if let (Some(e), Value::Object(f)) = (extra.as_object_mut(), form) {
        e.extend(f);
    }
    v.page(&v.account_template(which), extra, status)
}

/// The cache key of a live request from a visitor who is not signed in. The site's language is not in it: that
/// follows from the host and the path, which are, and the site's languages, a setting.
pub(crate) fn cache_key(lang: crate::i18n::Lang, host: &str, path: &str, query: &[(String, String)], vary: &str) -> String {
    // Each name and value spelled so that it cannot be read as two: `a=1&b=2` in one value is not `a=1`, `b=2`.
    let enc = |s: &str| percent_encoding::utf8_percent_encode(s, percent_encoding::NON_ALPHANUMERIC).to_string();
    let mut q: Vec<String> = query.iter().map(|(k, v)| format!("{}={}", enc(k), enc(v))).collect();
    q.sort();
    format!("{}|{vary}|{host}|{path}?{}", lang.code(), q.join("&"))
}

/// What a kept page depends on beside its address: who may frame it (the admin's own address, which a switch in
/// Settings changes without publishing anything), and, on a site in several languages, the languages the
/// visitor's browser asks for (`wanted`), since a page may offer one of them.
pub(crate) fn vary(sys: &crate::System, framers: &str, accept_language: &str) -> String {
    let wants = if sys.many_langs.load(std::sync::atomic::Ordering::Relaxed) { wanted(accept_language) } else { String::new() };
    format!("{framers}|{wants}")
}

/// The languages a browser asks for, as far as a page may depend on them: the first three, lowercase, each a
/// plain tag. Short, so that what a client makes up cannot fill the cache with copies of one page.
pub(crate) fn wanted(accept_language: &str) -> String {
    let tags = accept_language.split(',').filter_map(|t| t.split(';').next()).map(|t| t.trim().to_ascii_lowercase());
    tags.filter(|t| !t.is_empty() && t.len() <= 12 && t.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')).take(3).collect::<Vec<_>>().join(",")
}

/// A page from the cache, as it was sent the first time; or, to a browser that already has this very copy (a
/// stylesheet, a script, an image; `theirs` is its `If-None-Match`), word that it has, under the headers the copy
/// went out with.
pub(crate) fn kept(hit: std::sync::Arc<crate::cache::Entry>, theirs: Option<&str>) -> Response {
    let etag = hit.headers.iter().find(|(k, _)| *k == header::ETAG).and_then(|(_, v)| v.to_str().ok());
    let has_it = etag.is_some() && theirs.map(|t| t.trim_start_matches("W/")) == etag;
    let mut resp = match has_it {
        true => StatusCode::NOT_MODIFIED.into_response(),
        false => (StatusCode::from_u16(hit.status).unwrap_or(StatusCode::OK), hit.body.clone()).into_response(),
    };
    let h = resp.headers_mut();
    h.reserve(hit.headers.len() + 1);
    for (k, v) in hit.headers.iter().filter(|(k, _)| !(has_it && *k == header::CONTENT_TYPE)) {
        h.insert(k.clone(), v.clone());
    }
    h.insert("x-cms-cache", HeaderValue::from_static("hit"));
    if let Some(gz) = hit.gz.clone().filter(|_| !has_it) {
        resp.extensions_mut().insert(Gzipped(gz));
    }
    resp
}

/// What is kept for a visitor's request (`find` asks the cache, `cache::Cache::peek` or `get`): what was kept for
/// exactly this address, else, asked with a query, what was kept for the address without one that is the same
/// whatever the query (`Entry::any_query`).
pub(crate) fn kept_for(key: &str, bare: impl FnOnce() -> String, asked: bool, find: impl Fn(&str) -> Option<std::sync::Arc<crate::cache::Entry>>) -> Option<std::sync::Arc<crate::cache::Entry>> {
    find(key).or_else(|| asked.then(|| find(&bare()).filter(|e| e.any_query)).flatten())
}

/// `login` or `signup` at the account pages' addresses: pages that read the query themselves, for whether they are
/// there at all and where they lead after (`next`).
/// Whether the harness itself answers live address `rel` though no file is there: its own addresses, the account
/// pages, a record's link (`_r/`), the sitemap, robots.txt and llms.txt, a page in another of the site's languages,
/// a record's page. A wrapped project's own server is never asked for these (`web::node`).
pub(crate) fn harness_answers(conn: &Connection, rel: &str, member: Option<&Value>) -> bool {
    let rel = rel.trim_matches('/');
    let first = rel.split('/').next().unwrap_or_default();
    if reserved(rel) || matches!(first, "account" | "_r") || matches!(rel, "sitemap.xml" | "robots.txt" | "llms.txt") || site::sitemap_part_at(rel).is_some() {
        return true;
    }
    if crate::langs::load(conn, false).is_some_and(|l| l.list.iter().skip(1).any(|l| l.code == first)) {
        return true;
    }
    let segments: Vec<String> = rel.split('/').map(crate::routes::decode).collect();
    !rel.is_empty() && crate::routes::resolve_in(conn, Mode::Live, &segments, crate::access::Viewer::of(member), None).is_some()
}

fn account_address(rel: &str) -> Option<&str> {
    match rel.trim_end_matches('/').split('/').collect::<Vec<_>>().as_slice() {
        ["account", which @ ("login" | "signup")] => Some(which),
        _ => None,
    }
}

/// Which site files a path may name, in order.
pub(crate) fn candidates(rel: &str) -> Vec<String> {
    let last = rel.rsplit('/').next().unwrap_or_default();
    if rel.is_empty() {
        vec!["index.html".into()]
    } else if rel.ends_with('/') {
        vec![format!("{rel}index.html")]
    } else if last.contains('.') {
        vec![rel.to_string()]
    } else {
        vec![format!("{rel}.html"), format!("{rel}/index.html")]
    }
}

impl Visit<'_> {
    pub(crate) fn respond(&self) -> Response {
        // A page kept for visitors is answered before anything else is read: what decided it the first time (the
        // site's languages, the surface doors, which file answers the address) is among what it depends on.
        let found = self.cache_key().and_then(|k| kept_for(&k, || self.bare_key(), !self.query.is_empty(), |k| self.sys.cache.get(self.conn, self.writes, k)));
        if let Some(hit) = found {
            return kept(hit, self.if_none_match.as_deref());
        }
        let rel = self.path.strip_prefix('/').unwrap_or(self.path);
        if reserved(rel.trim_end_matches('/')) {
            return unserved();
        }
        // A multilingual site: the language comes from the host (a language's own domain) or the first path segment.
        let mut rel = rel.to_string();
        let langs = crate::langs::load(self.conn, self.mode == Mode::Preview);
        if self.mode == Mode::Live {
            self.sys.many_langs.store(langs.is_some(), std::sync::atomic::Ordering::Relaxed);
        }
        if let Some(langs) = langs {
            let host = self.host.split(':').next().unwrap_or_default();
            let by_domain = langs.list.iter().find(|l| l.domain.as_deref().is_some_and(|d| d.eq_ignore_ascii_case(host))).map(|l| l.code.clone());
            let first = rel.split('/').next().unwrap_or_default().to_string();
            let by_prefix = langs.list.iter().skip(1).find(|l| l.code == first).map(|l| l.code.clone());
            let code = by_prefix.clone().or(by_domain.clone()).or_else(|| langs.default_code().map(String::from)).unwrap_or_default();
            if by_prefix.is_some() {
                // `/en` alone is the English home page.
                rel = rel.strip_prefix(&first).unwrap_or_default().trim_start_matches('/').to_string();
            }
            let cur = crate::langs::Current::new(&langs, &code, by_domain.as_deref() == Some(code.as_str()) && by_prefix.is_none());
            *self.site.borrow_mut() = Some(SiteNow { langs, cur, rest: rel.clone() });
        }
        if reserved(rel.trim_end_matches('/')) {
            return unserved();
        }
        match self.route(&rel) {
            Ok(resp) => resp,
            Err(e) => self.failed(&e),
        }
    }

    /// The cache key of this request (`cache_key`): only live pages for visitors who are not signed in.
    fn cache_key(&self) -> Option<String> {
        (self.mode == Mode::Live && self.member.is_none()).then(|| cache_key(self.lang, &self.host, self.path, self.query, &vary(self.sys, &self.framers, &self.accept_language)))
    }

    /// The key of this request's address without its query, which an answer the same whatever the query is kept
    /// under (`kept_for`).
    fn bare_key(&self) -> String {
        cache_key(self.lang, &self.host, self.path, &[], &vary(self.sys, &self.framers, &self.accept_language))
    }

    /// Keeps an answer for the visitors after this one, under `key`, until something in `deps` is published again;
    /// for every query the address is asked with when `any_query` says it is the same for all of them.
    fn keep(&self, key: String, mut resp: Response, deps: std::collections::BTreeSet<String>, body: Vec<u8>, any_query: bool) -> Response {
        let headers = resp.headers().iter().filter_map(|(k, v)| Some((k.to_string(), v.to_str().ok()?.to_string()))).collect();
        let mut entry = crate::cache::Entry::new(resp.status().as_u16(), headers, body);
        entry.any_query = any_query;
        if let Some(gz) = self.sys.cache.keep(self.conn, key, deps, entry) {
            resp.extensions_mut().insert(Gzipped(gz));
        }
        resp.headers_mut().insert("x-cms-cache", HeaderValue::from_static("miss"));
        resp
    }

    fn route(&self, rel: &str) -> Result<Response, String> {
        // The door of a surface: a visitor goes to log in and comes back, a member it does not let in is told so. The
        // surfaces are a setting, which every cached page depends on: closing one also closes the pages visitors already
        // saw. The admin's preview has its own permission.
        if self.mode == Mode::Live {
            match crate::ends::door(self.conn, &crate::ends::load(self.conn, false), rel, self.member.as_ref()) {
                crate::ends::Door::Open => {}
                crate::ends::Door::Login => {
                    let next: String = self.path.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
                    return Ok(self.finish((StatusCode::SEE_OTHER, [(header::LOCATION, format!("/account/login?next={next}"))]).into_response(), None));
                }
                crate::ends::Door::Refused => {
                    let text = crate::i18n::tr(self.lang, "你的账号不能进入这里。").into_owned();
                    return Ok(self.finish((StatusCode::FORBIDDEN, [(header::CONTENT_TYPE, "text/plain; charset=utf-8")], text).into_response(), None));
                }
            }
        }
        // Detail templates are pages for records, not pages of their own; a function's source is never sent. Nor a
        // file kept but held back from visitors (`site::held_list`).
        let held = site::held_list(self.conn, self.mode);
        for name in candidates(rel) {
            if never_served(&name, &|n| held.as_ref().is_none_or(|h| h.contains(n))) {
                continue;
            }
            if let Some(content) = site::stored(self.conn, self.mode, &name)? {
                return self.file(&name, content);
            }
        }
        // A record's page, or a link that names a record (`/_r/<id>`): found by its collection's address pattern;
        // an old or non-canonical address redirects to where the record is now.
        let viewer = crate::access::Viewer::of(self.member.as_ref());
        let segments: Vec<String> = rel.trim_end_matches('/').split('/').map(crate::routes::decode).collect();
        let found = match segments.as_slice() {
            [r, id] if r == "_r" => match id.parse::<i64>().ok().and_then(|id| crate::routes::by_id_in(self.conn, self.mode, id, viewer, self.current().as_ref())) {
                Some(f) => return Ok(self.redirect(&f.canonical)),
                None => return Ok(id.parse::<i64>().ok().and_then(|id| self.record_alone(id)).unwrap_or_else(|| self.not_found())),
            },
            [one] if one.is_empty() => None,
            _ => crate::routes::resolve_in(self.conn, self.mode, &segments, viewer, self.current().as_ref()),
        };
        if let Some(f) = found {
            let prefix = self.current().map(|c| c.prefix).unwrap_or_default();
            if crate::routes::decode(&format!("{prefix}/{}", rel.trim_end_matches('/'))).trim_end_matches('/') != f.canonical.trim_end_matches('/') {
                return Ok(self.redirect(&f.canonical));
            }
            return Ok(self.page(&f.template, json!({ "route": { "collection": f.collection, "id": f.id } }), StatusCode::OK));
        }
        // No file: the sitemap (past `site::SITEMAP_MOST` addresses an index of its files `sitemap-<k>.xml`) and
        // robots.txt, the one built-in page (the welcome on `/`) and, when member login is on, the account pages. A
        // site file of the same name always wins.
        let sitemap = match rel {
            "sitemap.xml" => Some(site::sitemap(self.conn, &self.app.origin)?),
            _ => match site::sitemap_part_at(rel) {
                Some(k) => site::sitemap_part(self.conn, &self.app.origin, k)?,
                None => None,
            },
        };
        if let Some(xml) = sitemap {
            let resp = self.finish(([(header::CONTENT_TYPE, "application/xml; charset=utf-8")], xml.clone()).into_response(), None);
            // Kept like a page: until a page file or a record is published again. It reads no query.
            return Ok(match self.cache_key() {
                Some(_) => self.keep(self.bare_key(), resp, site::sitemap_deps(self.conn)?, xml.into_bytes(), true),
                None => resp,
            });
        }
        match rel {
            "llms.txt" => {
                let text = site::llms(self.conn, &self.app.origin, &self.app.name(self.conn, false))?;
                let resp = self.finish(([(header::CONTENT_TYPE, "text/markdown; charset=utf-8")], text.clone()).into_response(), None);
                let mut deps = site::sitemap_deps(self.conn)?;
                deps.insert("settings".into());
                return Ok(match self.cache_key() {
                    Some(_) => self.keep(self.bare_key(), resp, deps, text.into_bytes(), true),
                    None => resp,
                });
            }
            "robots.txt" => {
                return Ok(self.finish(([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], format!("{}{}", crate::shield::robots(&self.app.shield.config()), site::robots(&self.app.origin))).into_response(), None));
            }
            _ => {}
        }
        let parts: Vec<&str> = rel.trim_end_matches('/').split('/').collect();
        if let Some(which) = account_address(rel) {
            let preview = self.mode == Mode::Preview;
            let signup = crate::ends::signup_at(self.conn, self.query.iter().find(|(k, _)| k == "next").map_or("", |(_, v)| v.as_str()), preview);
            if !crate::members::login_enabled(self.conn, preview) || (which == "signup" && !signup) {
                return Ok(self.not_found());
            }
            let next = self.query.iter().find(|(k, _)| k == "next").map(|(_, v)| safe_next(v)).unwrap_or_default();
            return Ok(self.page(&self.account_template(which), json!({ "mode": which, "next": next, "email": "", "name": "", "error": null, "signup": signup }), StatusCode::OK));
        }
        if parts == [""] {
            return Ok(self.page("_hc/home.html", json!({}), StatusCode::OK));
        }
        // A project that routes itself: an address that names no file (no extension) is its home page's to draw.
        // The page is the `200.html` of the surface the address is in, or the site's.
        let names_file = parts.last().is_some_and(|last| last.contains('.'));
        if !names_file {
            let own = self.fallback_of(rel);
            if site::exists(self.conn, self.mode, &own) {
                return Ok(self.page(&own, json!({}), StatusCode::OK));
            }
        }
        // A file that is not there (a picture a page still names, a scanner's guess): what asks for it shows no
        // page, so it gets a few bytes, not the site's own 404 page drawn for nobody.
        if names_file && !rel.ends_with(".html") && !rel.ends_with(".htm") {
            let headers = [(header::CONTENT_TYPE, "text/plain; charset=utf-8"), (header::CACHE_CONTROL, "no-cache")];
            return Ok((StatusCode::NOT_FOUND, headers, "没有这个文件。").into_response());
        }
        Ok(self.not_found())
    }

    /// In a preview, a record whose kind of content has no page for each record, drawn by the system's own page
    /// (`_hc/record.html`) so that its texts can be written on a page all the same: as its own page is for a
    /// record that has one. Only what this preview may read of it anyway (`site::visible_scope`).
    // ponytail: a record of a kind of content visitors cannot read is not drawn here, and is written in its
    // form. Drawing it takes a preview that reads as the admin who is signed in, within that admin's reach.
    fn record_alone(&self, id: i64) -> Option<Response> {
        if self.mode != Mode::Preview {
            return None;
        }
        let sql = "SELECT collection FROM records WHERE id = ?1 AND draft_deleted = 0 AND coalesce(draft, published) IS NOT NULL";
        let collection: String = self.conn.query_row(sql, [id], |r| r.get(0)).ok()?;
        let viewer = crate::access::Viewer::of(self.member.as_ref());
        let (def, _) = site::visible_scope(self.conn, self.mode, &collection, viewer, self.member.as_ref()).ok()??;
        let fields: Vec<Value> = def
            .fields
            .iter()
            .filter(|f| !f.multiple && matches!(f.kind, crate::schema::FieldType::Text | crate::schema::FieldType::Richtext))
            .map(|f| json!({ "name": f.name, "title": f.title, "rich": f.kind == crate::schema::FieldType::Richtext }))
            .collect();
        Some(self.drawn("_hc/record.html", json!({ "route": { "collection": collection, "id": id }, "fields": fields, "kind": def.title }), StatusCode::OK, false))
    }

    /// The page that answers every address without a file in the surface `rel` is in (or in the site itself): its
    /// `200.html`, or the home page of a front end wrapped as it came that routes itself.
    fn fallback_of(&self, rel: &str) -> String {
        let ends = crate::ends::load(self.conn, self.mode == Mode::Preview);
        let dir = crate::ends::of(&ends, rel).map_or_else(String::new, |e| format!("{}/", e.name));
        let own = format!("{dir}{}", site::FALLBACK);
        let routes_itself = || site::as_is(self.conn, self.mode, rel).is_some_and(|(_, w)| w["routes_itself"] == true);
        if !site::exists(self.conn, self.mode, &own) && routes_itself() { format!("{dir}index.html") } else { own }
    }

    /// A front end wrapped as it came (`site::as_is`, as `wrapped` says), when this answer puts it under its 端's
    /// folder: always in the preview, and on the shared address. On its own domain it is at the root it was built for.
    fn under(&self, (end, said): &(String, Value)) -> Option<Under<'_>> {
        let shared = self.mode == Mode::Preview || !crate::ends::on_subdomains(self.app);
        (!end.is_empty() && shared).then(|| Under { conn: self.conn, mode: self.mode, base: format!("/{end}"), routes_itself: said["routes_itself"] == true, asked: Default::default() })
    }

    /// The common headers of a site response.
    fn finish(&self, mut resp: Response, inline: Option<&Inline>) -> Response {
        let h = resp.headers_mut();
        let csp = site_csp(&script_origins(self.conn, self.mode == Mode::Preview), inline.unwrap_or(&Inline::default()), &self.framers);
        if let Ok(v) = HeaderValue::from_str(&csp) {
            h.insert(header::CONTENT_SECURITY_POLICY, v);
        }
        let cache = if self.mode == Mode::Preview { "no-store" } else if self.member.is_some() { "private, no-cache" } else { "no-cache" };
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
        // Sandboxed frames (the preview, the live view) have an opaque origin: module scripts, fetch() and fonts
        // they load are CORS requests. Nothing here depends on cookies, so anyone may read it.
        h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
        resp
    }

    /// A site file as its type says: `.html` rendered, `.jsx/.ts/.tsx` transpiled, binaries decoded or read from the
    /// system's `site-files`.
    fn file(&self, name: &str, content: site::Stored) -> Result<Response, String> {
        // A validator, so the browser revalidates instead of downloading again. The gzip copy goes out with the same
        // validator made weak (`W/`): either matches.
        let unchanged = |etag: &str| self.mode == Mode::Live && self.if_none_match.as_deref().map(|v| v.trim_start_matches("W/")) == Some(etag);
        let not_modified = |etag: String| self.finish((StatusCode::NOT_MODIFIED, [(header::ETAG, etag)]).into_response(), None);
        let content = match content {
            site::Stored::Text(text) => text,
            // Its name is its hash, so its validator is known before a byte of it is read: the same one its base64
            // in a row would have. Read from the disk as it is sent, and never kept with the pages: a site's
            // pictures and videos push none of its pages out, and a part asked for (`sent`) reads only that part.
            site::Stored::Blob(b) => {
                let etag = format!("\"{}\"", &b.blob.as_str()[..16]);
                if unchanged(&etag) {
                    return Ok(not_modified(etag));
                }
                let at = site::blob_path(&self.sys.site_files(), &b.blob);
                let file = std::fs::File::open(&at).and_then(|f| f.metadata().map(|m| (f, m.len())));
                let (file, len) = match file {
                    Ok((f, len)) if len == b.size => (f, len),
                    // Usually an `<img>`: a few bytes for the visitor, and one line in the log for these bytes, not
                    // one for every request.
                    found => {
                        let why = found.map_or_else(|e| e.to_string(), |(_, len)| format!("应有 {} 字节，只有 {len} 字节", b.size));
                        if LOST.lock().unwrap_or_else(|e| e.into_inner()).insert(b.blob.clone()) {
                            eprintln!("站点文件“{name}”的内容读不出来（{}/{}）：{why}", site::FILES_DIR, b.blob);
                        }
                        return Ok(unserved());
                    }
                };
                let headers = [(header::CONTENT_TYPE, site::content_type(name).to_string()), (header::ETAG, etag), (header::ACCEPT_RANGES, "bytes".into()), (header::CONTENT_LENGTH, len.to_string())];
                let mut resp = self.finish((headers, streamed(file, 0, len)).into_response(), None);
                resp.extensions_mut().insert(OnDisk(at, len));
                return Ok(resp);
            }
        };
        if name.ends_with(".html") {
            let page = self.page(name, json!({}), StatusCode::OK);
            // A fragment asked for by its own address, which cannot stand without what its page gives it: it is
            // nobody's page. (Looked up only on this failure, so no page that works pays for it.)
            if page.status() == StatusCode::INTERNAL_SERVER_ERROR && site::pulled_in(self.conn, self.mode)?.contains(name) {
                // Not kept: what it failed on is not known, so nor is what would make it a page.
                return Ok(self.missing(false));
            }
            return Ok(page);
        }
        let under = site::as_is(self.conn, self.mode, name).and_then(|w| self.under(&w));
        let body: Vec<u8> = if site::is_binary(name) {
            site::decode_binary(&content).ok_or_else(|| format!("站点文件“{name}”已损坏：不是有效的 base64。"))?
        } else {
            let text = if [".jsx", ".ts", ".tsx"].iter().any(|e| name.ends_with(e)) { transpiled(name, &content)?.to_string() } else { content };
            // Under its 端's folder, a wrapped front end's own addresses: in this answer only.
            let text = match &under {
                Some(u) if name.ends_with(".css") => rebase_css(&text, &u.base, &|url| u.answers(url, false)),
                Some(u) if site::is_script(name) => crate::wrap::rebase_script(name, &text, &u.base, &|s| u.answers(s, true)),
                _ => text,
            };
            // Another server the front end names that this system answers in its place (`appdata::hosts`): its
            // scripts and the settings they load go out naming this system, in this answer only.
            let hosts = if site::is_script(name) || name.ends_with(".json") { crate::appdata::hosts(self.conn, self.mode == Mode::Live) } else { vec![] };
            let text = match hosts.is_empty() {
                true => text,
                false if name.ends_with(".json") => hosts.iter().fold(text, |text, h| text.replace(&format!("\"{h}"), "\"")),
                false => crate::wrap::point_home(name, &text, &hosts),
            };
            if self.mode == Mode::Preview && name.ends_with(".css") { rewrite_css(&text, self.base) } else { text }.into_bytes()
        };
        let asked = under.map(|u| u.asked.take()).unwrap_or_default();
        let etag = format!("\"{}\"", &hex::encode(Sha256::digest(&body))[..16]);
        if unchanged(&etag) {
            return Ok(not_modified(etag));
        }
        Ok(self.send_file(name, body, etag, asked))
    }

    /// A site file's bytes sent, and kept like a page (`keep`).
    fn send_file(&self, name: &str, body: Vec<u8>, etag: String, asked: std::collections::BTreeSet<String>) -> Response {
        // The site's own stylesheets, scripts and pictures are kept like its pages, until the file is published
        // again: read from the database, decoded, transpiled and gzipped once (a picture not gzipped at all), not
        // for every visitor. Under the address without its query, for every query: a file is the same whatever
        // the query (`?v=` that a page adds to bust a browser's copy).
        // ponytail: pictures share the pages' bytes (`cache::MAX_BYTES`, oldest out first); give files a budget of
        // their own if a site's pictures push its pages out.
        let Some(key) = self.cache_key().map(|_| self.bare_key()) else {
            return self.finish(([(header::CONTENT_TYPE, site::content_type(name)), (header::ETAG, etag.as_str())], body).into_response(), None);
        };
        let resp = self.finish(([(header::CONTENT_TYPE, site::content_type(name)), (header::ETAG, etag.as_str())], body.clone()).into_response(), None);
        let rel = self.path.strip_prefix('/').unwrap_or(self.path);
        let deps = candidates(rel).into_iter().chain([name.to_string(), crate::appdata::SETTINGS.to_string()]).map(|c| format!("f:{c}")).chain(asked).collect();
        self.keep(key, resp, deps, body, true)
    }

    /// The language this request is in, on a multilingual site.
    fn current(&self) -> Option<crate::langs::Current> {
        self.site.borrow().as_ref().map(|s| s.cur.clone())
    }

    /// Absolute addresses of this page in every language it exists in, the current one marked.
    fn alternates(&self, extra: &Value) -> Vec<Value> {
        let site = self.site.borrow();
        let Some(s) = site.as_ref() else { return vec![] };
        let scheme = if self.app.origin.starts_with("https://") { "https" } else { "http" };
        let record = match (extra["route"]["collection"].as_str(), extra["route"]["id"].as_i64()) {
            (Some(c), Some(id)) => site::any_def(self.conn, self.mode, c).ok().flatten().map(|def| (def, id)),
            _ => None,
        };
        let doc = record.as_ref().and_then(|(_, id)| {
            let sql = if self.mode == Mode::Live { "SELECT published FROM records WHERE id = ?1" } else { "SELECT coalesce(draft, published) FROM records WHERE id = ?1" };
            self.conn.query_row(sql, [id], |r| r.get::<_, Option<String>>(0)).ok().flatten().and_then(|d| serde_json::from_str::<Value>(&d).ok())
        });
        let mut out = vec![];
        for l in &s.langs.list {
            let cur = crate::langs::Current::new(&s.langs, &l.code, l.domain.is_some());
            let path = match (&record, &doc) {
                (Some((def, id)), Some(doc)) => match crate::routes::url_for_in(self.conn, self.mode, def, *id, doc, Some(&cur)) {
                    Some(p) => p,
                    None => continue,
                },
                _ => format!("{}/{}", cur.prefix, s.rest.trim_start_matches('/')),
            };
            let href = match (&l.domain, self.mode) {
                (Some(d), Mode::Live) => format!("{scheme}://{d}{}", crate::routes::encode(&path)),
                _ => format!("{}{}", if self.mode == Mode::Live { self.app.origin.as_str() } else { "" }, crate::routes::encode(&path)),
            };
            out.push(json!({ "code": l.code, "name": l.name, "url": href, "current": l.code == s.cur.code, "dir": crate::langs::dir(&l.code) }));
        }
        out
    }

    /// A permanent redirect to `path` on this site (under the preview's prefix in preview).
    fn redirect(&self, path: &str) -> Response {
        let to = format!("{}{}", self.base, crate::routes::encode(path));
        self.finish((StatusCode::MOVED_PERMANENTLY, [(header::LOCATION, to)]).into_response(), None)
    }

    /// Renders a template into a page: the import map and, in preview, the preview's assets go after `<head>`.
    /// A page that answers 200 is kept for the visitors after this one.
    fn page(&self, template: &str, extra: Value, status: StatusCode) -> Response {
        self.drawn(template, extra, status, status == StatusCode::OK)
    }

    /// `page`, kept for the next visitors when `keep` says it may be.
    fn drawn(&self, template: &str, extra: Value, status: StatusCode, keep: bool) -> Response {
        let query: serde_json::Map<String, Value> = self.query.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
        let extra_id = extra["route"]["id"].as_i64();
        let mut ctx = json!({
            "site": { "name": self.app.name(self.conn, self.mode == Mode::Preview), "origin": self.app.origin },
            "request": { "path": self.path, "query": query },
            "member": self.member,
            "lang": self.lang.code(),
            "html_lang": self.lang.html(),
        });
        // The built-in pages: where the admin opens, for the welcome.
        if template.starts_with("_hc/") {
            ctx["admin_url"] = json!(self.admin_url);
            // The visitor's Chinese / EN switch is for these pages only: a site's own pages that use the layout decide for themselves.
            ctx["builtin"] = json!(true);
        }
        // A multilingual site: the page's language, its other languages, and its template text.
        let alternates = self.alternates(&extra);
        if let Some(s) = self.site.borrow().as_ref() {
            let code = s.cur.code.clone();
            ctx["lang"] = json!(code);
            ctx["html_lang"] = json!(code);
            ctx["dir"] = json!(crate::langs::dir(&code));
            ctx["languages"] = json!(alternates);
            ctx["_site_lang"] = json!(s.cur);
            ctx["_strings"] = crate::changes::setting(self.conn, "strings", self.mode == Mode::Preview)[&code].clone();
            // The visitor's browser prefers another of the site's languages: templates may offer it.
            // From `wanted`, which the kept page's key holds: two browsers that get one copy were offered the same.
            let wants = wanted(&self.accept_language);
            let suggested = wants
                .split(',')
                .filter_map(|t| s.langs.list.iter().find(|l| l.code == t || t.starts_with(&format!("{}-", l.code))).map(|l| l.code.clone()))
                .next()
                .filter(|c| *c != code);
            ctx["suggested_lang"] = json!(suggested.and_then(|c| alternates.iter().find(|a| a["code"] == c).cloned()));
        } else {
            ctx["dir"] = json!("ltr");
        }
        if let (Some(c), Value::Object(extra)) = (ctx.as_object_mut(), extra) {
            c.extend(extra);
        }
        let rendered = match site::render(self.conn, &self.sys.uploads(), self.mode, template, ctx) {
            Ok(r) => r,
            Err(e) => return self.failed(&format!("{template}：{e}")),
        };
        let mut html = rendered.html;
        // A page of a front end wrapped as it came: under its 端's folder, the addresses it names of its own files
        // move under the folder in this answer, never in what is stored.
        let wrapped = (!template.starts_with("_hc/")).then(|| site::as_is(self.conn, self.mode, template)).flatten();
        let mut asked = std::collections::BTreeSet::new();
        if let Some(u) = wrapped.as_ref().and_then(|w| self.under(w)) {
            html = rebase_html(&html, &u.base, &|url| u.answers(url, false));
            asked = u.asked.take();
        }
        // The scripts a page writes into itself name another server the system answers for, as its script files may.
        let hosts = crate::appdata::hosts(self.conn, self.mode == Mode::Live);
        if !hosts.is_empty() {
            html = crate::wrap::point_home_page(&html, &hosts);
        }
        // Whether it has any is the settings file's to say: a page kept for later depends on it.
        asked.insert(format!("f:{}", crate::appdata::SETTINGS));
        // A page in a prefixed language keeps its visitors there: links the templates wrote as `/about` lead to `/en/about`.
        if let Some(s) = self.site.borrow().as_ref().filter(|s| !s.cur.prefix.is_empty()) {
            let codes: Vec<&str> = s.langs.list.iter().map(|l| l.code.as_str()).collect();
            html = localize_links(&html, &s.cur.prefix, &codes);
        }
        let mut inject = String::new();
        let map = if self.mode == Mode::Preview {
            // A project that routes itself reads its own address, so in the preview it must see the one it will
            // have when live: the preview's script moves the frame there before the page's scripts run. What the
            // page wrote relative to itself is made absolute first, so it still loads from under the preview.
            let live = !self.base.is_empty() && matches!(site::file(self.conn, self.mode, &self.fallback_of(self.path.trim_start_matches('/'))), Ok(Some(_)));
            if live {
                let dir = self.path.rsplit_once('/').map_or("", |(dir, _)| dir);
                html = rebase_html(&html, &format!("{}{dir}/", self.base), &relative);
            }
            html = rewrite_html(&html, self.base);
            let changes = rendered.page_changes.iter().map(|n| n.to_string()).collect::<Vec<_>>().join(",");
            // Not deferred: it wraps fetch() before the page's own scripts run; the rest waits for the DOM.
            // The template it was drawn from, for the canvas (`canvas::page_files`): read before the page's scripts run.
            // `data-hc-once` first: the value the admin's frame is told is written there (`web::site::with_once`).
            inject.push_str(&format!(
                "<script src=\"/_hc/preview.js\" data-hc-once=\"\" data-hc-base=\"{}\" data-hc-page=\"{changes}\" data-hc-file=\"{}\"{}></script><link rel=\"stylesheet\" href=\"/_hc/preview.css\">",
                self.base,
                crate::canvas::attr(template),
                if live { " data-hc-live" } else { "" }
            ));
            Some(preview_map(self.conn, self.base))
        } else {
            import_map(self.conn)
        };
        if let Some(map) = &map {
            inject.push_str(&format!("<script type=\"importmap\">{map}</script>"));
        }
        // Hand edits from the preview's canvas: one stylesheet, after the page's own head so it wins.
        let mut at = crate::canvas::sheet_at(&html);
        if let Some(css) = crate::canvas::css(&crate::changes::setting(self.conn, crate::canvas::KEY, self.mode == Mode::Preview), self.path) {
            let sheet = format!("<style data-hc-canvas>{css}</style>");
            html.insert_str(at, &sheet);
            at += sheet.len();
        }
        // A record's own page: the record's own layout, after the site's so it wins.
        if let Some(css) = extra_id.and_then(|id| crate::canvas::page_css(&site::record_layout(self.conn, self.mode, id))) {
            html.insert_str(at, &format!("<style data-hc-canvas>{css}</style>"));
        }
        // Search engines learn which pages are the same in other languages.
        if alternates.len() > 1 {
            for a in &alternates {
                inject.push_str(&format!("<link rel=\"alternate\" hreflang=\"{}\" href=\"{}\">", a["code"].as_str().unwrap_or_default(), a["url"].as_str().unwrap_or_default().replace('"', "%22")));
            }
            if let Some(d) = alternates.first() {
                inject.push_str(&format!("<link rel=\"alternate\" hreflang=\"x-default\" href=\"{}\">", d["url"].as_str().unwrap_or_default().replace('"', "%22")));
            }
        }
        // The preview's script first of all: no script of the page runs before it (`site::preview_at`).
        let at = if self.mode == Mode::Preview { site::preview_at(&html) } else { site::head_insert_at(&html) };
        html.insert_str(at, &inject);
        // The trap (`shield::TRAP`): a link with nothing in it, which no person sees or reaches and robots are told
        // to keep away from. What follows it is a crawler that reads every link on a page. Not on a page of a front
        // end wrapped as it came, which goes out as it came.
        if self.mode == Mode::Live && wrapped.is_none() {
            let trap = format!("<a href=\"{}{}\" rel=\"nofollow\" aria-hidden=\"true\" tabindex=\"-1\"></a>", crate::shield::TRAP, &hex::encode(Sha256::digest(self.path.as_bytes()))[..10]);
            match html.rfind("</body>") {
                Some(at) => html.insert_str(at, &trap),
                None => html.push_str(&trap),
            }
        }
        // The import map, and what a wrapped page writes into itself to run: let in by hash, the page left as it is.
        let mut inline = Inline { hashes: map.map(|m| format!("'sha256-{}'", base64::engine::general_purpose::STANDARD.encode(Sha256::digest(m.as_bytes())))).into_iter().collect(), own_base: wrapped.is_some() };
        if wrapped.is_some() {
            inline.hashes.extend(crate::wrap::inline_sources(&html));
            inline.hashes.sort();
            inline.hashes.dedup();
        }
        // A page that read no query (`site::QUERY`) is kept once, under its address without one, for every query;
        // not an account page, which reads it itself.
        let rest = self.site.borrow().as_ref().map_or_else(|| self.path.trim_start_matches('/').to_string(), |s| s.rest.clone());
        let any_query = account_address(&rest).is_none() && !rendered.deps.contains(site::QUERY);
        let cache = self.cache_key().filter(|_| keep && !rendered.deps.contains(site::CLOCK)).map(|k| (if any_query { self.bare_key() } else { k }, html.clone()));
        let mut resp = self.finish((status, Html(html)).into_response(), Some(&inline));
        // Said beside the page, where nothing of the site can say it: the preview's script went in first.
        if self.mode == Mode::Preview {
            let files = rendered.deps.iter().filter_map(|d| d.strip_prefix("f:")).map(str::to_string).collect();
            resp.extensions_mut().insert(site::PreviewScript { files, fields: rendered.fields });
        }
        let Some((key, body)) = cache else { return resp };
        // What decides this page: what it read, and every file that could have answered this address.
        let rel = self.path.strip_prefix('/').unwrap_or(self.path);
        let mut deps = rendered.deps;
        deps.extend(candidates(rel).into_iter().map(|c| format!("f:{c}")).chain(asked));
        // That nothing is here: also every record, any of which may come to live at this address.
        if status == StatusCode::NOT_FOUND {
            deps.insert("records".into());
        }
        self.keep(key, resp, deps, body.into_bytes(), any_query)
    }

    /// A site file `account/login.html` (or signup) replaces the built-in page when there is one.
    fn account_template(&self, which: &str) -> String {
        let own = format!("account/{which}.html");
        if site::exists(self.conn, self.mode, &own) { own } else { "_hc/account.html".into() }
    }

    /// The 404 page, kept like any page: a dead link asked for again and again is drawn once. Not while some
    /// collection's record pages are behind a read rule, which may open one with the passing of time alone.
    fn not_found(&self) -> Response {
        self.missing(self.mode == Mode::Live && !crate::routes::ruled(self.conn))
    }

    fn missing(&self, keep: bool) -> Response {
        let custom = site::exists(self.conn, self.mode, "404.html");
        self.drawn(if custom { "404.html" } else { "_hc/404.html" }, json!({}), StatusCode::NOT_FOUND, keep)
    }

    /// A page that could not be built: a plain 500 on the live site, the reason in preview.
    fn failed(&self, reason: &str) -> Response {
        let detail = if self.mode == Mode::Preview {
            let esc = reason.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
            format!("<pre style=\"white-space:pre-wrap\">{esc}</pre>")
        } else {
            eprintln!("网站页面 {} 出错：{reason}", self.path);
            String::new()
        };
        let html = format!("<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\"><title>页面出错了</title></head><body><h1>页面出错了</h1><p>请稍后再试。</p>{detail}</body></html>");
        self.finish((StatusCode::INTERNAL_SERVER_ERROR, Html(html)).into_response(), None)
    }
}

/// Transpiled scripts by content hash: a file is transpiled once per version, not per request.
// ponytail: an unbounded-ish map cleared at 256 entries; an LRU if sites churn through many script versions.
pub(crate) fn transpiled(name: &str, source: &str) -> Result<Arc<str>, String> {
    static CACHE: LazyLock<Mutex<HashMap<String, Arc<str>>>> = LazyLock::new(Default::default);
    let ext = name.rsplit_once('.').map_or("", |(_, e)| e);
    let key = hex::encode(Sha256::digest(format!("{ext}\0{source}")));
    if let Some(hit) = CACHE.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return Ok(hit.clone());
    }
    let out: Arc<str> = site::transpile(name, source)?.into();
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() >= 256 {
        cache.clear();
    }
    cache.insert(key, out.clone());
    Ok(out)
}

/// A drafted site option: the live value, or in preview the draft if there is one.
fn setting(conn: &Connection, key: &str, preview: bool) -> Option<Value> {
    Some(crate::changes::setting(conn, key, preview)).filter(|v| !v.is_null())
}

pub(crate) fn saved_map(conn: &Connection, preview: bool) -> Option<Value> {
    setting(conn, "import_map", preview).filter(Value::is_object)
}

/// The live `import_map` as the text of an inline script: a JSON object, `<` escaped so it cannot end the tag.
fn import_map(conn: &Connection) -> Option<String> {
    Some(saved_map(conn, false)?.to_string().replace('<', "\\u003c"))
}

/// The preview's import map: the saved one with its site paths moved under the preview, plus `"/"` mapped to the
/// preview so absolute module imports (`import "/assets/x.js"`, `import("/x.js")`) load drafts. `"/_hc/"` maps
/// to itself, so URLs already under the preview (relative imports resolve there) stay put: the longest key wins.
fn preview_map(conn: &Connection, base: &str) -> String {
    let mut map = saved_map(conn, true).unwrap_or_else(|| json!({}));
    let fix = |v: &mut Value| {
        if let Some(s) = v.as_str().filter(|s| site_path(s)) {
            *v = json!(format!("{base}{s}"));
        }
    };
    if let Some(scopes) = map.get_mut("scopes").and_then(Value::as_object_mut) {
        for (scope, mut list) in std::mem::take(scopes) {
            list.as_object_mut().into_iter().flat_map(|o| o.values_mut()).for_each(fix);
            scopes.insert(if site_path(&scope) { format!("{base}{scope}") } else { scope }, list);
        }
    }
    if !map.get("imports").is_some_and(Value::is_object) {
        map["imports"] = json!({});
    }
    if let Some(imports) = map["imports"].as_object_mut() {
        imports.values_mut().for_each(fix);
        imports.entry("/").or_insert_with(|| json!(format!("{base}/")));
        imports.entry("/_hc/").or_insert_with(|| json!("/_hc/"));
    }
    map.to_string().replace('<', "\\u003c")
}

// ---- keeping a language's visitors in that language ----

/// The page's links to other site pages moved under the language prefix (`/en`): `href` on `<a>` and `<area>`,
/// `action` on `<form>`. Left alone: links marked `hreflang` (a language switch), links already under a language,
/// files (a last segment with a dot, like `/style.css`) and the addresses the server itself answers on, which
/// have no language: its own paths, functions (`…/_fn/…`) and whatever a form posts to (`/<collection>/new`,
/// `/account/…`), since a page only ever answers GET.
fn localize_links(html: &str, prefix: &str, codes: &[&str]) -> String {
    let mut out = String::with_capacity(html.len() + 256);
    let mut rest = html;
    while let Some(lt) = rest.find('<') {
        out.push_str(&rest[..lt]);
        rest = &rest[lt..];
        let name: String = rest[1..].chars().take_while(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase();
        if name.is_empty() {
            out.push('<');
            rest = &rest[1..];
            continue;
        }
        // The whole tag, quotes respected.
        let mut quote = None;
        let mut end = rest.len();
        for (j, c) in rest.char_indices().skip(1) {
            match (quote, c) {
                (Some(q), c) if c == q => quote = None,
                (Some(_), _) => {}
                (None, '"' | '\'') => quote = Some(c),
                (None, '>') => {
                    end = j + 1;
                    break;
                }
                _ => {}
            }
        }
        let tag = &rest[..end];
        rest = &rest[end..];
        let attr = match name.as_str() {
            "a" | "area" => Some("href"),
            "form" => Some("action"),
            _ => None,
        };
        // Not moved: a language switch, and what a form posts to (`method=post`, quoted or not).
        let stays = |tag: &str| {
            let lower = tag.to_ascii_lowercase();
            lower.contains("hreflang") || (name == "form" && lower.replace(['"', '\'', ' '], "").contains("method=post"))
        };
        match attr.filter(|_| !stays(tag)) {
            Some(attr) => out.push_str(&localize_tag(tag, attr, prefix, codes)),
            None => out.push_str(tag),
        }
        // Scripts and styles are copied as they are.
        if name == "script" || name == "style" {
            let close = rest.to_ascii_lowercase().find(&format!("</{name}")).unwrap_or(rest.len());
            out.push_str(&rest[..close]);
            rest = &rest[close..];
        }
    }
    out.push_str(rest);
    out
}

fn localize_tag(tag: &str, attr: &str, prefix: &str, codes: &[&str]) -> String {
    let lower = tag.to_ascii_lowercase();
    let Some(at) = [format!(" {attr}=\""), format!(" {attr}='")].iter().find_map(|n| lower.find(n.as_str()).map(|i| i + n.len())) else {
        return tag.to_string();
    };
    let value = &tag[at..];
    // Template output escapes `/` as `&#x2f;`.
    let slash = if value.starts_with('/') { "/" } else if value.to_ascii_lowercase().starts_with("&#x2f;") { "&#x2f;" } else { return tag.to_string() };
    let path = value[..value.find(['"', '\'']).unwrap_or(value.len())].replace("&#x2f;", "/").replace("&#X2F;", "/");
    let bare = path.split(['?', '#']).next().unwrap_or_default();
    let first = bare.trim_start_matches('/').split('/').next().unwrap_or_default();
    let last = bare.rsplit('/').next().unwrap_or_default();
    if !site_path(&path) || codes.contains(&first) || last.contains('.') || crate::func::is_fn_path(bare.trim_matches('/')) {
        return tag.to_string();
    }
    let moved = if slash == "/" { prefix.to_string() } else { prefix.replace('/', "&#x2f;") };
    // `/` itself becomes `/en/`, the language's home.
    format!("{}{moved}{}", &tag[..at], &tag[at..])
}

// ---- keeping a preview's paths inside the preview ----

/// An absolute path to a site page or file: `/x`, but not `//host/x`, and not a path the server answers itself
/// (`/uploads/`, `/api/`, `/_hc/`, `/admin`, `/mcp`). Reads up to the end of the path in a longer text.
fn site_path(url: &str) -> bool {
    let Some(rel) = url.strip_prefix('/') else { return false };
    let first = rel.split(|c: char| "/?#)'\"".contains(c) || c.is_whitespace()).next().unwrap_or_default();
    !rel.starts_with(['/', '\\']) && !reserved(first)
}

/// An address written relative to the page (`app.css`, `./logo.png`, `../x`): no scheme, and it does not start
/// at the root, with a fragment or with a query. Reads up to the end of the address in a longer text.
fn relative(url: &str) -> bool {
    let first = url.split(|c: char| "/?#)'\"".contains(c) || c.is_whitespace()).next().unwrap_or_default();
    !url.is_empty() && !url.starts_with(['/', '#', '?', '\\', ')', '\'', '"']) && !url.starts_with(char::is_whitespace) && !first.contains(':')
}

/// Attributes that hold a URL.
const URL_ATTRS: [&str; 6] = ["src", "href", "action", "formaction", "poster", "srcset"];

/// A page with its site paths moved under the preview: URL attributes in tags, and `url()` / `@import` in inline
/// styles and `<style>`. Text and other attributes are left alone.
fn rewrite_html(html: &str, base: &str) -> String {
    rebase_html(html, base, &site_path)
}

/// `rewrite_html` with a say in which addresses move: `moves` is asked of the text starting at each address.
fn rebase_html(html: &str, base: &str, moves: &dyn Fn(&str) -> bool) -> String {
    let mut out = String::with_capacity(html.len() + 512);
    let mut rest = html;
    while let Some(lt) = rest.find('<') {
        out.push_str(&rest[..lt]);
        rest = &rest[lt..];
        if !rest[1..].starts_with(|c: char| c.is_ascii_alphabetic()) {
            out.push('<');
            rest = &rest[1..];
            continue;
        }
        // The whole tag, quotes respected.
        let mut quote = None;
        let mut end = rest.len();
        for (j, c) in rest.char_indices().skip(1) {
            match (quote, c) {
                (Some(q), c) if c == q => quote = None,
                (Some(_), _) => {}
                (None, '"' | '\'') => quote = Some(c),
                (None, '>') => {
                    end = j + 1;
                    break;
                }
                _ => {}
            }
        }
        out.push_str(&rewrite_tag(&rest[..end], base, moves));
        rest = &rest[end..];
    }
    out.push_str(rest);
    rebase_css(&out, base, moves)
}

/// One tag with the values of its URL attributes moved under the preview.
fn rewrite_tag(tag: &str, base: &str, moves: &dyn Fn(&str) -> bool) -> String {
    let b = tag.as_bytes();
    let (mut out, mut copied, mut i) = (String::with_capacity(tag.len() + 64), 0, 0);
    while i < b.len() {
        if b[i] != b'=' {
            i += 1;
            continue;
        }
        let name_end = tag[..i].trim_end().len();
        let name = &tag[tag[..name_end].rfind(|c: char| c.is_ascii_whitespace()).map_or(0, |s| s + 1)..name_end];
        let mut v = i + 1;
        while v < b.len() && b[v].is_ascii_whitespace() {
            v += 1;
        }
        let (start, end, next) = match b.get(v) {
            Some(&q @ (b'"' | b'\'')) => {
                let e = tag[v + 1..].find(q as char).map_or(b.len(), |e| v + 1 + e);
                (v + 1, e, e + 1)
            }
            _ => {
                let e = tag[v..].find(|c: char| c.is_ascii_whitespace() || c == '>').map_or(b.len(), |e| v + e);
                (v, e, e)
            }
        };
        if URL_ATTRS.iter().any(|a| a.eq_ignore_ascii_case(name)) {
            let value = &tag[start..end];
            let moved = if name.eq_ignore_ascii_case("srcset") {
                value.split(',').map(|c| {
                    let lead = c.len() - c.trim_start().len();
                    if moves(c.trim_start()) { format!("{}{base}{}", &c[..lead], &c[lead..]) } else { c.to_string() }
                }).collect::<Vec<_>>().join(",")
            } else if moves(value) {
                format!("{base}{value}")
            } else {
                value.to_string()
            };
            out.push_str(&tag[copied..start]);
            out.push_str(&moved);
            copied = end;
        }
        i = next.max(i + 1);
    }
    out.push_str(&tag[copied..]);
    out
}

/// A stylesheet with the site paths in `url(…)` and `@import "…"` moved under the preview.
fn rewrite_css(css: &str, base: &str) -> String {
    rebase_css(css, base, &site_path)
}

/// `rewrite_css` with a say in which addresses move.
fn rebase_css(css: &str, base: &str, moves: &dyn Fn(&str) -> bool) -> String {
    let lower = css.to_ascii_lowercase();
    let b = css.as_bytes();
    let mut at: Vec<usize> = vec![];
    for needle in ["url(", "@import"] {
        for (i, _) in lower.match_indices(needle) {
            let mut p = i + needle.len();
            while p < b.len() && (b[p].is_ascii_whitespace() || b[p] == b'"' || b[p] == b'\'') {
                p += 1;
            }
            if moves(&css[p..]) {
                at.push(p);
            }
        }
    }
    at.sort_unstable();
    let mut out = String::with_capacity(css.len() + at.len() * base.len());
    let mut copied = 0;
    for p in at {
        out.push_str(&css[copied..p]);
        out.push_str(base);
        copied = p;
    }
    out.push_str(&css[copied..]);
    out
}

/// `scheme://host[:port]` with http(s) and nothing else: safe to put in a header.
fn valid_origin(s: &str) -> bool {
    let rest = s.strip_prefix("https://").or_else(|| s.strip_prefix("http://"));
    rest.is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_alphanumeric() || b".-:".contains(&b)))
}

/// Where site scripts may come from besides the site: the `script_origins` setting, else `https://esm.sh`.
pub(crate) fn script_origins(conn: &Connection, preview: bool) -> Vec<String> {
    match setting(conn, "script_origins", preview) {
        None => vec!["https://esm.sh".into()],
        Some(v) => serde_json::from_value::<Vec<String>>(v).unwrap_or_default().into_iter().filter(|o| valid_origin(o)).collect(),
    }
}

/// What a page's policy lets it run besides files: inline scripts by hash (`'sha256-…'`, and `'unsafe-hashes'` for
/// handlers on tags); and, for a front end wrapped as it came, its own `<base>`.
#[derive(Default)]
pub struct Inline {
    pub hashes: Vec<String>,
    pub own_base: bool,
}

/// The site's policy: scripts from the site, the allowed origins and the inline scripts named by hash (the one
/// import map; on a wrapped front end's page, what it writes into itself); inline styles allowed so templates can
/// style themselves. A preview's answers are all sandboxed besides, in one place (`web::site::preview`).
pub fn site_csp(origins: &[String], inline: &Inline, framers: &str) -> String {
    let mut scripts = String::from("'self'");
    for o in origins.iter().chain(&inline.hashes) {
        scripts.push(' ');
        scripts.push_str(o);
    }
    let base = if inline.own_base { "'self'" } else { "'none'" };
    format!("default-src 'self'; img-src 'self' https: data:; style-src 'self' 'unsafe-inline'; script-src {scripts}; frame-ancestors {framers}; base-uri {base}; form-action 'self'")
}

/// A front end wrapped as it came (`site::as_is`), served under its 端's folder (`/<端>/`): the absolute addresses it
/// names of its own files are moved under the folder in each answer (`rebase_html`, `rebase_css`,
/// `wrap::rebase_script`), never in what is stored. Any other address (a back end's, the site's) is left alone.
struct Under<'a> {
    conn: &'a Connection,
    mode: Mode,
    /// `/<端>`.
    base: String,
    routes_itself: bool,
    /// The files looked for, as a kept answer depends on them (`f:<path>`).
    asked: std::cell::RefCell<std::collections::BTreeSet<String>>,
}

impl Under<'_> {
    fn has(&self, path: &str) -> bool {
        self.asked.borrow_mut().insert(format!("f:{path}"));
        site::exists(self.conn, self.mode, path)
    }

    /// Whether the text starting at an address names what the 端 answers: one of its files, or (unless
    /// `files_only`, for a string in a script, which may be a back end's address or a route of its own) a page of it.
    fn answers(&self, url: &str, files_only: bool) -> bool {
        let inside = url.strip_prefix(&self.base).is_some_and(|rest| rest.is_empty() || rest.starts_with(['/', '?', '#', '"', '\'', ')']));
        if !site_path(url) || inside {
            return false;
        }
        let rel = url[1..].split(|c: char| "?#)'\"".contains(c) || c.is_whitespace()).next().unwrap_or_default();
        let dir = &self.base[1..];
        match (rel.rsplit('/').next().is_some_and(|last| last.contains('.')), files_only) {
            (true, _) => self.has(&format!("{dir}/{rel}")),
            (false, true) => false,
            (false, false) => self.routes_itself || candidates(rel).iter().any(|c| self.has(&format!("{dir}/{c}"))) || self.has(&format!("{dir}/{}", site::FALLBACK)),
        }
    }
}

/// Where to go after logging in: a path on this site only, never another host.
pub fn safe_next(next: &str) -> String {
    let n = next.trim();
    if n.starts_with('/') && !n.starts_with("//") && !n.contains('\\') && !n.chars().any(char::is_control) { n.to_string() } else { String::new() }
}

/// A site file sent from the disk (`Visit::file`): where it is and how long. `sent` answers a part of it from there.
#[derive(Clone)]
pub struct OnDisk(std::path::PathBuf, u64);

/// Where a response that is a file beside the database reads from, and its length; `None` for any other response.
pub fn on_disk(resp: &Response) -> Option<(&std::path::Path, u64)> {
    resp.extensions().get::<OnDisk>().map(|OnDisk(at, len)| (at.as_path(), *len))
}

/// The whole of a response that is a file beside the database, read from there whatever its size; `None` for any
/// other response.
// ponytail: read into memory whole, for `check_page` on a file's own address; an export copies it instead (`on_disk`).
fn read_on_disk(resp: &Response) -> Option<std::io::Result<Vec<u8>>> {
    on_disk(resp).map(|(at, _)| std::fs::read(at))
}

/// `len` bytes of `file` from `from` on, read as they are sent, a quarter of a megabyte at a time.
fn streamed(mut file: std::fs::File, from: u64, len: u64) -> axum::body::Body {
    use std::io::Seek;
    use tokio::io::AsyncReadExt;
    // The file becomes a tokio one at the first read, so a body made outside a runtime (`draft_as`) is still fine.
    enum At {
        Start(std::io::Result<std::fs::File>),
        Reading(tokio::io::Take<tokio::fs::File>, u64),
    }
    let first = file.seek(std::io::SeekFrom::Start(from)).map(|_| file);
    let chunks = futures_util::stream::unfold(Some(At::Start(first)), move |state| async move {
        let (mut f, left) = match state? {
            At::Start(Ok(f)) => (tokio::fs::File::from_std(f).take(len), len),
            At::Start(Err(e)) => return Some((Err(e), None)),
            At::Reading(f, left) => (f, left),
        };
        if left == 0 {
            return None;
        }
        let mut buf = vec![0; left.min(256 << 10) as usize];
        match f.read(&mut buf).await {
            Ok(0) => Some((Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof)), None)),
            Ok(n) => {
                buf.truncate(n);
                Some((Ok(axum::body::Bytes::from(buf)), Some(At::Reading(f, left - n as u64))))
            }
            Err(e) => Some((Err(e), None)),
        }
    });
    axum::body::Body::from_stream(chunks)
}

/// The one range of bytes `headers` ask for of a file of `len` bytes whose validator is `etag`: `Some(Ok((first,
/// last)))`; `Some(Err(()))` when it starts past the end (416); `None` for the whole file: no `Range`, several
/// ranges, a form not read here, or an `If-Range` of another version.
fn range(headers: &axum::http::HeaderMap, etag: &str, len: u64) -> Option<Result<(u64, u64), ()>> {
    let spec = headers.get(header::RANGE)?.to_str().ok()?.trim().strip_prefix("bytes=")?;
    if headers.get(header::IF_RANGE).is_some_and(|v| v.to_str().ok().map(|v| v.trim().trim_start_matches("W/")) != Some(etag)) || spec.contains(',') {
        return None;
    }
    let (first, last) = spec.split_once('-')?;
    let (first, last) = (first.trim(), last.trim());
    if first.is_empty() {
        // The last n bytes.
        let n: u64 = last.parse().ok()?;
        return Some(if n == 0 || len == 0 { Err(()) } else { Ok((len.saturating_sub(n), len - 1)) });
    }
    let first: u64 = first.parse().ok()?;
    let last: u64 = if last.is_empty() { u64::MAX } else { last.parse().ok()? };
    if last < first {
        return None;
    }
    Some(if first >= len { Err(()) } else { Ok((first, last.min(len - 1))) })
}

/// A site file sent from the disk (`OnDisk`) as the request asks for it: a part of it (206, or 416 for a part that
/// is not there), only its headers for `HEAD`. Any other answer goes as it is.
pub fn sent(resp: Response, method: &axum::http::Method, headers: &axum::http::HeaderMap) -> Response {
    let Some(OnDisk(at, len)) = resp.extensions().get::<OnDisk>().cloned().filter(|_| resp.status() == StatusCode::OK) else { return resp };
    let etag = resp.headers().get(header::ETAG).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
    let head = method == axum::http::Method::HEAD;
    let (mut parts, body) = resp.into_parts();
    let (first, last) = match range(headers, &etag, len) {
        None => return Response::from_parts(parts, if head { axum::body::Body::empty() } else { body }),
        Some(Err(())) => {
            parts.status = StatusCode::RANGE_NOT_SATISFIABLE;
            parts.headers.insert(header::CONTENT_RANGE, HeaderValue::from_str(&format!("bytes */{len}")).expect("ascii"));
            parts.headers.insert(header::CONTENT_LENGTH, HeaderValue::from_static("0"));
            return Response::from_parts(parts, axum::body::Body::empty());
        }
        Some(Ok(r)) => r,
    };
    let n = last - first + 1;
    let body = match head {
        true => axum::body::Body::empty(),
        false => match std::fs::File::open(&at) {
            Ok(f) => streamed(f, first, n),
            Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, format!("读不出来：{e}")).into_response(),
        },
    };
    parts.status = StatusCode::PARTIAL_CONTENT;
    parts.headers.insert(header::CONTENT_RANGE, HeaderValue::from_str(&format!("bytes {first}-{last}/{len}")).expect("ascii"));
    parts.headers.insert(header::CONTENT_LENGTH, HeaderValue::from(n));
    Response::from_parts(parts, body)
}
