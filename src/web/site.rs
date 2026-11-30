//! The built-in website as requests reach it: the live site, and the draft preview under its token. What a page
//! is made of is `crate::pages`.

use super::address::Address;
use super::session;
use crate::pages::{cache_key, kept, Visit};
use crate::site::Mode;
use crate::Shared;
use axum::extract::{Request, State};
use axum::http::{header, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};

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
        // The preview of an admin with surfaces of their own shows those surfaces' drafts: a page or a function of
        // another surface is not there for them. What pages load from the site's own folders (a stylesheet, a
        // script, a picture) is let through, since their pages may use it; another surface's files are not.
        if let Some(reach) = session::preview_actor(&conn, &token).and_then(|actor| crate::reach::Reach::of(&conn, &actor)) {
            let rel = path.trim_start_matches('/');
            let last = rel.rsplit('/').next().unwrap_or_default();
            let asset = last.contains('.') && !last.ends_with(".html") && !crate::func::is_fn_path(rel);
            let theirs = reach.address(&conn, &path) || (asset && reach.in_no_surface(&path));
            if !theirs {
                return (StatusCode::NOT_FOUND, [(header::CACHE_CONTROL, "no-store")], "没有这个页面。").into_response();
            }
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
