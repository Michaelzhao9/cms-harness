//! The built-in website: site files by path, the built-in templates for public collections, and the draft
//! preview. Every path no other route claims ends up here.

use super::address::Address;
use super::session;
use crate::site::{self, Mode};
use crate::{App, Shared};
use axum::extract::{Request, State};
use axum::http::{header, HeaderValue, Method, StatusCode};
use axum::response::{Html, IntoResponse, Redirect, Response};
use base64::Engine;
use crate::db::Connection;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

pub const PREVIEW_JS: &str = include_str!("preview.js");
pub const PREVIEW_CSS: &str = include_str!("preview.css");

/// The preview's own script and style, served for preview pages only to load (the live site never links them).
pub async fn preview_js() -> Response {
    ([(header::CONTENT_TYPE, "text/javascript; charset=utf-8"), (header::CACHE_CONTROL, "no-cache")], PREVIEW_JS).into_response()
}

pub async fn preview_css() -> Response {
    ([(header::CONTENT_TYPE, "text/css; charset=utf-8"), (header::CACHE_CONTROL, "no-cache")], PREVIEW_CSS).into_response()
}

/// The site: always the published version, whoever asks and whatever cookies or headers come along. Drafts are
/// only ever rendered under the admin's preview entry (`preview`).
pub async fn serve(State(app): State<Shared>, req: Request) -> Response {
    // A server function's address: the script is run, never sent.
    if crate::func::is_fn_path(req.uri().path().trim_start_matches('/')) {
        return super::func::live(app, req).await;
    }
    // On a surface's own address, a page the surface does not have is the site's: links in its pages written for the site
    // (`/about`) still lead there.
    if let Some(super::address::Moved(from)) = req.extensions().get::<super::address::Moved>().cloned() {
        let to = format!("{}{from}", app.origin);
        let resp = shown(app, req).await;
        return match resp.status() {
            StatusCode::NOT_FOUND => (StatusCode::TEMPORARY_REDIRECT, [(header::LOCATION, to)]).into_response(),
            _ => resp,
        };
    }
    shown(app, req).await
}

async fn shown(app: Shared, req: Request) -> Response {
    if !matches!(*req.method(), Method::GET | Method::HEAD) {
        return (StatusCode::METHOD_NOT_ALLOWED, "网站页面只接受 GET 请求。").into_response();
    }
    // In separate mode the admin (on its own origin) frames the live site for live.
    let framers = match req.extensions().get::<Address>().and_then(|a| a.admin.clone()) {
        Some(admin) => format!("'self' {admin}"),
        None => "'self'".into(),
    };
    let admin_url = req.extensions().get::<Address>().and_then(|a| a.admin.clone()).map_or_else(|| "/admin".to_string(), |a| format!("{a}/admin"));
    let (path, query, if_none_match) = parts(&req);
    let lang = crate::i18n::for_visitor(req.headers(), req.uri().query());
    let picked = crate::i18n::from_query(req.uri().query());
    let host = req.headers().get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or_default().to_ascii_lowercase();
    let accept_language = req.headers().get(header::ACCEPT_LANGUAGE).and_then(|h| h.to_str().ok()).unwrap_or_default().to_string();
    let member_token = session::cookie_value(req.headers(), crate::members::COOKIE);
    // A page kept for visitors, while this server's reading of what was published since is fresh (`Cache::peek`):
    // answered here, with no database connection and no thread to wait on one. (With a member's cookie the member
    // is looked up first, which takes a reader.)
    let hit = member_token.is_none().then(|| app.cache.peek(&cache_key(lang, &host, &path, &query))).flatten();
    let resp = match hit {
        Some(hit) => kept(hit, if_none_match.as_deref()),
        None => {
            let a = app.clone();
            let read = tokio::task::spawn_blocking(move || {
                // A live page only reads: what it renders is kept in memory (`cache`), and nothing is written down
                // about the visit. So it is answered on a reader, whatever the writer is busy with.
                let conn = a.read();
                // The member cookie only personalises the live site when member login is live.
                let member = member_token
                    .filter(|_| crate::members::login_enabled(&conn, false))
                    .and_then(|t| crate::members::from_token(&conn, &t))
                    .map(|m| crate::members::member_json(&m));
                let v = Visit { app: &a, conn: &conn, mode: Mode::Live, base: "", path: &path, query: &query, if_none_match, framers, member, lang, admin_url,
                    host, accept_language, site: Default::default() };
                v.respond()
            });
            read.await.unwrap_or_else(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("服务器内部错误：{e}")).into_response())
        }
    };
    // The Chinese / EN switch: remember the pick for the next pages.
    match picked {
        Some(l) => ([(header::SET_COOKIE, crate::i18n::remember(l))], resp).into_response(),
        None => resp,
    }
}

/// `GET /_hc/preview/<token>/<path>`: the draft site for the admin's preview frame. The frame is sandboxed (an
/// opaque origin that sends no cookie), so the token in the path is the permission; see `session::issue_preview`.
/// The page's absolute paths are rewritten to stay under this prefix, so its stylesheets, scripts, module imports,
/// images and links load the drafts too.
pub async fn preview(State(app): State<Shared>, req: Request) -> Response {
    let rest = req.uri().path().strip_prefix("/_hc/preview/").unwrap_or_default().to_string();
    let Some((token, path)) = rest.split_once('/').map(|(t, p)| (t.to_string(), format!("/{p}"))) else {
        // Without the slash the frame's relative links would resolve one level up.
        return if rest.is_empty() { gone() } else { Redirect::to(&format!("/_hc/preview/{rest}/")).into_response() };
    };
    let (_, query, _) = parts(&req);
    let lang = crate::i18n::for_visitor(req.headers(), req.uri().query());
    let picked = crate::i18n::from_query(req.uri().query());
    let a = app.clone();
    tokio::task::spawn_blocking(move || {
        // The token is checked on a connection that only reads: whatever is sent here as a token makes no writer
        // wait. A good one that is about to run out is kept alive, which is the one write.
        let ending = { session::preview_live(&a.read(), &token) };
        let Some(ending) = ending else { return gone() };
        // On the writer from here: a function called from the frame runs on it.
        let conn = a.conn();
        if ending && !session::use_preview(&conn, &token) {
            return gone();
        }
        // A ?lang= link wins, then the admin's own language, then the browser's.
        let lang = picked.or_else(|| session::preview_lang(&conn, &token)).unwrap_or(lang);
        // A function called from the preview frame: the draft script, as a trial that keeps nothing.
        if crate::func::is_fn_path(path.trim_start_matches('/')) {
            let call = crate::func::Call { method: "GET".into(), path: path.clone(), query: query.clone(), ..Default::default() };
            let mut resp = super::func::respond(&a, &conn, Mode::Preview, call);
            // The frame is sandboxed (an opaque origin): its fetch() is a cross-origin request.
            resp.headers_mut().insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
            return resp;
        }
        let base = format!("/_hc/preview/{token}");
        let v = Visit { app: &a, conn: &conn, mode: Mode::Preview, base: &base, path: &path, query: &query, if_none_match: None, framers: "'self'".into(), member: None, lang, admin_url: "/admin".into(),
            host: String::new(), accept_language: String::new(), site: Default::default() };
        v.respond()
    })
    .await
    .unwrap_or_else(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("服务器内部错误：{e}")).into_response())
}

/// The draft of the page (or file) at `path`, as the preview renders it: (status, body). For `check_page`, which
/// looks at what was just written without a browser.
pub fn draft(app: &App, conn: &Connection, path: &str) -> (u16, Vec<u8>) {
    draft_as(app, conn, path, &[], None)
}

/// `draft`, asked for with a query and as a member would see the page (`member` as templates get it): a member
/// who need not exist, so a page behind a login can be looked at before anything is published and anyone has
/// signed up.
pub fn draft_as(app: &App, conn: &Connection, path: &str, query: &[(String, String)], member: Option<Value>) -> (u16, Vec<u8>) {
    use futures_util::FutureExt;
    let v = Visit { app, conn, mode: Mode::Preview, base: "", path, query, if_none_match: None, framers: "'self'".into(), member, lang: crate::i18n::Lang::Zh,
        admin_url: "/admin".into(), host: String::new(), accept_language: String::new(), site: Default::default() };
    let resp = v.respond();
    let status = resp.status().as_u16();
    // Every site response is built in memory, so its body is ready at once.
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX).now_or_never().and_then(Result::ok).map(|b| b.to_vec()).unwrap_or_default();
    (status, body)
}

/// An unknown, expired or ended preview token: nothing.
fn gone() -> Response {
    let headers = [(header::CONTENT_TYPE, "text/plain; charset=utf-8"), (header::CACHE_CONTROL, "no-store"), (header::CONTENT_SECURITY_POLICY, "sandbox; default-src 'none'")];
    (StatusCode::NOT_FOUND, headers, "预览链接已失效：刷新后台页面就会拿到新的。").into_response()
}

fn parts(req: &Request) -> (String, Vec<(String, String)>, Option<String>) {
    let query = axum::extract::Query::try_from_uri(req.uri()).map(|q| q.0).unwrap_or_default();
    let inm = req.headers().get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok()).map(String::from);
    (req.uri().path().to_string(), query, inm)
}

/// Server routes the site never answers for.
fn reserved(rel: &str) -> bool {
    rel == "mcp" || ["admin", "api", "uploads", "_hc"].iter().any(|p| rel == *p || rel.starts_with(&format!("{p}/")))
}

/// One request: which mode, which file or built-in template.
struct Visit<'a> {
    app: &'a App,
    conn: &'a Connection,
    mode: Mode,
    /// The preview's prefix (`/_hc/preview/<token>`); empty on the live site.
    base: &'a str,
    /// The page's path as a visitor sees it.
    path: &'a str,
    query: &'a [(String, String)],
    if_none_match: Option<String>,
    /// Who may frame the page (`frame-ancestors`).
    framers: String,
    /// The logged-in member (live site only), as templates see it.
    member: Option<Value>,
    /// The visitor's language, for the built-in pages.
    lang: crate::i18n::Lang,
    /// Where the admin opens (its own origin in separate mode), for the empty site's welcome.
    admin_url: String,
    /// The host the request came to (a language may have its own domain), and the browser's languages.
    host: String,
    accept_language: String,
    /// The site language this request is in, and the path without its prefix; set by `respond`.
    site: std::cell::RefCell<Option<SiteNow>>,
}

/// A multilingual site's languages, the one this request is in, and the path inside it.
struct SiteNow {
    langs: crate::langs::Languages,
    cur: crate::langs::Current,
    rest: String,
}

/// The built-in sign-up or login page after a form post (`which` is "login" or "signup"), with an error.
pub fn account_page(app: &App, conn: &Connection, which: &str, form: Value, status: StatusCode, lang: crate::i18n::Lang) -> Response {
    let path = format!("/account/{which}");
    let v = Visit { app, conn, mode: Mode::Live, base: "", path: &path, query: &[], if_none_match: None, framers: "'self'".into(), member: None, lang, admin_url: "/admin".into(),
        host: String::new(), accept_language: String::new(), site: Default::default() };
    let mut extra = json!({ "mode": which, "next": "", "email": "", "name": "", "error": null });
    if let (Some(e), Value::Object(f)) = (extra.as_object_mut(), form) {
        e.extend(f);
    }
    v.page(&v.account_template(which), extra, status)
}

/// The cache key of a live request from a visitor who is not signed in. The site's language is not in it: that
/// follows from the host and the path, which are, and the site's languages, a setting.
fn cache_key(lang: crate::i18n::Lang, host: &str, path: &str, query: &[(String, String)]) -> String {
    // Each name and value spelled so that it cannot be read as two: `a=1&b=2` in one value is not `a=1`, `b=2`.
    let enc = |s: &str| percent_encoding::utf8_percent_encode(s, percent_encoding::NON_ALPHANUMERIC).to_string();
    let mut q: Vec<String> = query.iter().map(|(k, v)| format!("{}={}", enc(k), enc(v))).collect();
    q.sort();
    format!("{}|{host}|{path}?{}", lang.code(), q.join("&"))
}

/// A page from the cache, as it was sent the first time; or, to a browser that already has this very copy (a
/// stylesheet, a script, an image; `theirs` is its `If-None-Match`), word that it has, under the headers the copy
/// went out with.
fn kept(hit: crate::cache::Entry, theirs: Option<&str>) -> Response {
    let etag = hit.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("etag")).map(|(_, v)| v.as_str());
    let has_it = etag.is_some() && theirs.map(|t| t.trim_start_matches("W/")) == etag;
    let mut resp = match has_it {
        true => StatusCode::NOT_MODIFIED.into_response(),
        false => (StatusCode::from_u16(hit.status).unwrap_or(StatusCode::OK), hit.body).into_response(),
    };
    for (k, v) in hit.headers.iter().filter(|(k, _)| !(has_it && k.eq_ignore_ascii_case("content-type"))) {
        if let (Ok(k), Ok(v)) = (header::HeaderName::try_from(k.as_str()), HeaderValue::from_str(v)) {
            resp.headers_mut().insert(k, v);
        }
    }
    resp.headers_mut().insert("x-cms-cache", HeaderValue::from_static("hit"));
    if let Some(gz) = hit.gz.filter(|_| !has_it) {
        resp.extensions_mut().insert(super::gzip::Gzipped(gz));
    }
    resp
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
    fn respond(&self) -> Response {
        // A page kept for visitors is answered before anything else is read: what decided it the first time (the
        // site's languages, the surface doors, which file answers the address) is among what it depends on.
        if let Some(hit) = self.cache_key().and_then(|k| self.app.cache.get(self.conn, &k)) {
            return kept(hit, self.if_none_match.as_deref());
        }
        let rel = self.path.strip_prefix('/').unwrap_or(self.path);
        if reserved(rel.trim_end_matches('/')) {
            return self.not_found();
        }
        // A multilingual site: the language comes from the host (a language's own domain) or the first path segment.
        let mut rel = rel.to_string();
        if let Some(langs) = crate::langs::load(self.conn, self.mode == Mode::Preview) {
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
            return self.not_found();
        }
        match self.route(&rel) {
            Ok(resp) => resp,
            Err(e) => self.failed(&e),
        }
    }

    /// The cache key of this request (`cache_key`): only live pages for visitors who are not signed in.
    fn cache_key(&self) -> Option<String> {
        (self.mode == Mode::Live && self.member.is_none()).then(|| cache_key(self.lang, &self.host, self.path, self.query))
    }

    /// Keeps an answer for the visitors after this one, under `key`, until something in `deps` is published again.
    fn keep(&self, key: String, mut resp: Response, deps: std::collections::BTreeSet<String>, body: Vec<u8>) -> Response {
        let headers = resp.headers().iter().filter_map(|(k, v)| Some((k.to_string(), v.to_str().ok()?.to_string()))).collect();
        if let Some(gz) = self.app.cache.put(self.conn, key, deps, resp.status().as_u16(), headers, body) {
            resp.extensions_mut().insert(super::gzip::Gzipped(gz));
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
        for name in candidates(rel) {
            // Detail templates are pages for records, not pages of their own; a function's source is never sent.
            if site::check_path(&name).is_err() || name == "_item.html" || name.ends_with("/_item.html") || crate::func::is_fn_path(&name) {
                continue;
            }
            if let Some(content) = site::file(self.conn, self.mode, &name)? {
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
                None => return Ok(self.not_found()),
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
        // No file: the sitemap and robots.txt, the one built-in page (the welcome on `/`) and, when member login is
        // on, the account pages. A site file of the same name always wins.
        match rel {
            "sitemap.xml" => {
                let xml = site::sitemap(self.conn, &self.app.origin)?;
                let resp = self.finish(([(header::CONTENT_TYPE, "application/xml; charset=utf-8")], xml.clone()).into_response(), None);
                // Kept like a page: until a page file or a record is published again.
                return Ok(match self.cache_key() {
                    Some(key) => self.keep(key, resp, site::sitemap_deps(self.conn)?, xml.into_bytes()),
                    None => resp,
                });
            }
            "robots.txt" => {
                return Ok(self.finish(([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], format!("{}{}", crate::shield::robots(&self.app.shield.config()), site::robots(&self.app.origin))).into_response(), None));
            }
            _ => {}
        }
        let parts: Vec<&str> = rel.trim_end_matches('/').split('/').collect();
        if let ["account", which @ ("login" | "signup")] = parts.as_slice() {
            if !crate::members::login_enabled(self.conn, self.mode == Mode::Preview) {
                return Ok(self.not_found());
            }
            let next = self.query.iter().find(|(k, _)| k == "next").map(|(_, v)| safe_next(v)).unwrap_or_default();
            return Ok(self.page(&self.account_template(which), json!({ "mode": which, "next": next, "email": "", "name": "", "error": null }), StatusCode::OK));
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

    /// The page that answers every address without a file in the surface `rel` is in (or in the site itself).
    fn fallback_of(&self, rel: &str) -> String {
        let ends = crate::ends::load(self.conn, self.mode == Mode::Preview);
        match crate::ends::of(&ends, rel) {
            Some(e) => format!("{}/{}", e.name, site::FALLBACK),
            None => site::FALLBACK.to_string(),
        }
    }

    /// The common headers of a site response.
    fn finish(&self, mut resp: Response, script_hash: Option<&str>) -> Response {
        let h = resp.headers_mut();
        let csp = site_csp(&script_origins(self.conn, self.mode == Mode::Preview), script_hash, self.mode == Mode::Preview, &self.framers);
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

    /// A site file as its type says: `.html` rendered, `.jsx/.ts/.tsx` transpiled, binaries decoded.
    fn file(&self, name: &str, content: String) -> Result<Response, String> {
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
        let body: Vec<u8> = if site::is_binary(name) {
            site::decode_binary(&content).ok_or_else(|| format!("站点文件“{name}”已损坏：不是有效的 base64。"))?
        } else if [".jsx", ".ts", ".tsx"].iter().any(|e| name.ends_with(e)) {
            transpiled(name, &content)?.as_bytes().to_vec()
        } else if self.mode == Mode::Preview && name.ends_with(".css") {
            rewrite_css(&content, self.base).into_bytes()
        } else {
            content.into_bytes()
        };
        // A validator, so the browser revalidates instead of downloading again.
        let etag = format!("\"{}\"", &hex::encode(Sha256::digest(&body))[..16]);
        // The gzip copy goes out with the same validator made weak (`W/`): either matches.
        if self.mode == Mode::Live && self.if_none_match.as_deref().map(|v| v.trim_start_matches("W/")) == Some(etag.as_str()) {
            return Ok(self.finish((StatusCode::NOT_MODIFIED, [(header::ETAG, etag)]).into_response(), None));
        }
        // The site's own stylesheets, scripts and pictures are kept like its pages, until the file is published
        // again: read from the database, decoded, transpiled and gzipped once, not for every visitor.
        // A picture is not kept twice over (it gains nothing from gzip, which the cache makes of what it keeps).
        let keep = self.cache_key().filter(|_| self.query.is_empty() && (!site::is_binary(name) || body.len() < crate::web::gzip::MIN || name.ends_with(".svg")));
        let Some(key) = keep else {
            return Ok(self.finish(([(header::CONTENT_TYPE, site::content_type(name)), (header::ETAG, etag.as_str())], body).into_response(), None));
        };
        let resp = self.finish(([(header::CONTENT_TYPE, site::content_type(name)), (header::ETAG, etag.as_str())], body.clone()).into_response(), None);
        let rel = self.path.strip_prefix('/').unwrap_or(self.path);
        let deps = candidates(rel).into_iter().chain([name.to_string()]).map(|c| format!("f:{c}")).collect();
        Ok(self.keep(key, resp, deps, body))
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
            let wants = self.accept_language.split(',').filter_map(|t| t.split(';').next()).map(|t| t.trim().to_ascii_lowercase());
            let suggested = wants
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
        let rendered = match site::render(self.conn, &self.app.data_dir.join("uploads"), self.mode, template, ctx) {
            Ok(r) => r,
            Err(e) => return self.failed(&format!("{template}：{e}")),
        };
        let mut html = rendered.html;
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
            inject.push_str(&format!(
                "<link rel=\"stylesheet\" href=\"/_hc/preview.css\"><script src=\"/_hc/preview.js\" data-hc-base=\"{}\" data-hc-page=\"{changes}\"{}></script>",
                self.base,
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
        if let Some(css) = crate::canvas::css(&crate::changes::setting(self.conn, crate::canvas::KEY, self.mode == Mode::Preview), self.path) {
            let at = crate::canvas::head_end(&html);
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
        html.insert_str(site::head_insert_at(&html), &inject);
        // The trap (`shield::TRAP`): a link with nothing in it, which no person sees or reaches and robots are told
        // to keep away from. What follows it is a crawler that reads every link on a page.
        if self.mode == Mode::Live {
            let trap = format!("<a href=\"{}{}\" rel=\"nofollow\" aria-hidden=\"true\" tabindex=\"-1\"></a>", crate::shield::TRAP, &hex::encode(Sha256::digest(self.path.as_bytes()))[..10]);
            match html.rfind("</body>") {
                Some(at) => html.insert_str(at, &trap),
                None => html.push_str(&trap),
            }
        }
        let hash = map.map(|m| base64::engine::general_purpose::STANDARD.encode(Sha256::digest(m.as_bytes())));
        let cache = self.cache_key().filter(|_| keep && !rendered.deps.contains(site::CLOCK)).map(|k| (k, html.clone()));
        let resp = self.finish((status, Html(html)).into_response(), hash.as_deref());
        let Some((key, body)) = cache else { return resp };
        // What decides this page: what it read, and every file that could have answered this address.
        let rel = self.path.strip_prefix('/').unwrap_or(self.path);
        let mut deps = rendered.deps;
        deps.extend(candidates(rel).into_iter().map(|c| format!("f:{c}")));
        // That nothing is here: also every record, any of which may come to live at this address.
        if status == StatusCode::NOT_FOUND {
            deps.insert("records".into());
        }
        self.keep(key, resp, deps, body.into_bytes())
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
fn transpiled(name: &str, source: &str) -> Result<Arc<str>, String> {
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
pub(crate) fn site_path(url: &str) -> bool {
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
pub(crate) fn rebase_html(html: &str, base: &str, moves: &dyn Fn(&str) -> bool) -> String {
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
pub(crate) fn rebase_css(css: &str, base: &str, moves: &dyn Fn(&str) -> bool) -> String {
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

/// The site's policy: scripts from the site, the allowed origins and the one inline import map; inline styles
/// allowed so templates can style themselves. A preview also runs sandboxed, so its scripts never share the
/// admin's origin, even when the preview is opened in its own tab.
pub fn site_csp(origins: &[String], script_hash: Option<&str>, preview: bool, framers: &str) -> String {
    let sandbox = if preview { "sandbox allow-scripts allow-forms allow-popups; " } else { "" };
    let mut scripts = String::from("'self'");
    for o in origins {
        scripts.push(' ');
        scripts.push_str(o);
    }
    if let Some(h) = script_hash {
        scripts.push_str(&format!(" 'sha256-{h}'"));
    }
    format!("{sandbox}default-src 'self'; img-src 'self' https: data:; style-src 'self' 'unsafe-inline'; script-src {scripts}; frame-ancestors {framers}; base-uri 'none'; form-action 'self'")
}

/// Where to go after logging in: a path on this site only, never another host.
pub fn safe_next(next: &str) -> String {
    let n = next.trim();
    if n.starts_with('/') && !n.starts_with("//") && !n.contains('\\') && !n.chars().any(char::is_control) { n.to_string() } else { String::new() }
}
