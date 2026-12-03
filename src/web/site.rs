//! The built-in website as requests reach it: the live site, and the draft preview under its token. What a page
//! is made of is `crate::pages`.

use super::address::Address;
use super::session;
use crate::pages::{cache_key, kept, Visit};
use crate::site::{self, Mode};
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
    let path = req.uri().path().to_string();
    // A system's back end is reached through its routes only: its files are never sent, its functions never called
    // by their own address.
    if path.trim_start_matches('/').split('/').next() == Some(crate::appdata::SERVER) {
        return (StatusCode::NOT_FOUND, "没有这个页面。").into_response();
    }
    // One of the system's routes: the address its front end calls, answered by the function the route names.
    // On an 端's own address the route is matched as its front end asked it (`/orders`), not as the folder it was put
    // under (`/bend/orders`).
    let asked = req.extensions().get::<super::address::Moved>().map_or_else(|| path.clone(), |m| m.0.split(['?', '#']).next().unwrap_or("/").to_string());
    let sys = super::Sys::of(&app, req.extensions());
    let method = req.method().as_str().to_string();
    let found = tokio::task::spawn_blocking(move || {
        let routes = sys.routes(&sys.read());
        crate::appdata::find(&routes, &method, &asked).map(|(r, p)| (crate::appdata::func_path(r), p))
    })
    .await
    .ok()
    .flatten();
    if let Some((func, params)) = found {
        return super::func::routed(app, req, func, params).await;
    }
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
    // The system the page is of, as the front door decided (`super::Sys`).
    let sys = super::Sys::of(&app, req.extensions());
    let hit = member_token.is_none().then(|| sys.cache.peek(&cache_key(lang, &host, &path, &query, &crate::pages::vary(&sys, &framers, &accept_language)))).flatten();
    let resp = match hit {
        Some(hit) => kept(hit, if_none_match.as_deref()),
        None => {
            let a = app.clone();
            let read = tokio::task::spawn_blocking(move || {
                // A live page only reads: what it renders is kept in memory (`cache`), and nothing is written down
                // about the visit. So it is answered on a reader, whatever the writer is busy with.
                let conn = sys.read();
                // The member cookie only personalises the live site when member login is live.
                let member = member_token
                    .filter(|_| crate::members::login_enabled(&conn, false))
                    // An account of another surface is a visitor on this page.
                    .and_then(|t| crate::members::at(&conn, &t, &path))
                    .map(|m| crate::members::member_json(&m));
                let v = Visit { app: &a, sys: &sys, conn: &conn, mode: Mode::Live, base: "", path: &path, query: &query, if_none_match, framers, member, lang, admin_url,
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

/// Where the preview's script reports the calls a page made, under the preview's own address: no site file can
/// be there (`site::check_path` keeps `_hc/` for the environment).
const SEEN: &str = "/_hc/asked";

/// `GET /_hc/preview/<token>/<path>`: the draft site for the admin's preview frame. The frame is sandboxed (an
/// opaque origin that sends no cookie), so the token in the path is the permission; see `session::issue_preview`.
/// The page's absolute paths are rewritten to stay under this prefix, so its stylesheets, scripts, module imports,
/// images and links load the drafts too.
pub async fn preview(State(app): State<Shared>, req: Request) -> Response {
    let here = req.extensions().get::<Address>().map_or_else(|| app.origin.clone(), |a| a.here.clone());
    reaches_itself(drafts(app, req).await, &here)
}

/// A page of the preview may ask its own server: the frame is sandboxed, so its origin is opaque, and Safari then
/// matches no address to `'self'` for what a script asks (`fetch`, `XMLHttpRequest`, `EventSource`, a socket),
/// while Chrome and Firefox go by the page's address. Every request of the page was refused there before it left
/// the browser. The server the preview is on is therefore named in the policy as well, by its address.
fn reaches_itself(mut resp: Response, here: &str) -> Response {
    let policy = resp.headers().get(header::CONTENT_SECURITY_POLICY).and_then(|v| v.to_str().ok()).filter(|p| p.starts_with("sandbox ")).map(str::to_string);
    if let Some(policy) = policy {
        // A socket is at the same host under `ws`: `http` → `ws`, `https` → `wss`.
        let named = format!("{policy}; connect-src 'self' {here} ws{}", here.strip_prefix("http").unwrap_or_default());
        if let Ok(v) = axum::http::HeaderValue::from_str(&named) {
            resp.headers_mut().insert(header::CONTENT_SECURITY_POLICY, v);
        }
    }
    resp
}

async fn drafts(app: Shared, req: Request) -> Response {
    let rest = req.uri().path().strip_prefix("/_hc/preview/").unwrap_or_default().to_string();
    let Some((token, path)) = rest.split_once('/').map(|(t, p)| (t.to_string(), format!("/{p}"))) else {
        // Without the slash the frame's relative links would resolve one level up.
        return if rest.is_empty() { gone() } else { Redirect::to(&format!("/_hc/preview/{rest}/")).into_response() };
    };
    // A stream or a socket the page in the frame opens (`new EventSource`, `new WebSocket`), at a drafted route.
    let live_wanted = req.method() == Method::GET
        && (req.headers().contains_key(header::UPGRADE) || req.headers().get(header::ACCEPT).and_then(|v| v.to_str().ok()).is_some_and(|a| a.contains("text/event-stream")));
    let req = if live_wanted {
        let (mut parts, body) = req.into_parts();
        if let Some(resp) = preview_open(&app, &mut parts, &token, &path).await {
            return resp;
        }
        Request::from_parts(parts, body)
    } else {
        req
    };
    let (_, query, _) = parts(&req);
    let lang = crate::i18n::for_visitor(req.headers(), req.uri().query());
    let picked = crate::i18n::from_query(req.uri().query());
    // A drafted route may be called with any method (a trial: nothing it writes is kept); the rest is read only.
    let method = req.method().as_str().to_string();
    let (body, raw): (serde_json::Value, String) = if method == "GET" || method == "HEAD" {
        (serde_json::Value::Null, String::new())
    } else {
        let bytes = axum::body::to_bytes(req.into_body(), crate::access::MAX_SUBMIT_BYTES).await.unwrap_or_default();
        (serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null), String::from_utf8_lossy(&bytes).into_owned())
    };
    let a = app.clone();
    tokio::task::spawn_blocking(move || {
        // The token is checked on a connection that only reads: whatever is sent here as a token makes no writer
        // wait. A good one that is about to run out is kept alive, which is the one write.
        let ending = { session::preview_live(&a.ledger().read(), &token) };
        let Some(ending) = ending else { return gone() };
        if ending && !session::use_preview(&a.ledger().conn(), &token) {
            return gone();
        }
        // Whom the token was made for, as the ledger has them now, and the system whose pages it shows.
        let (actor, admin_lang, system) = {
            let ledger = a.ledger().read();
            (session::preview_actor(&ledger, &token), session::preview_lang(&ledger, &token), session::preview_system(&ledger, &token))
        };
        // A system gone, or one the admin no longer reaches, is nothing to them.
        let Some(site) = a.system(&system).filter(|s| actor.as_ref().is_some_and(|actor| crate::systems::may(&a, actor, s))) else { return gone() };
        // What the page in the frame says it asked a back end for, as it ran (`preview.js`): kept for the system's
        // checks (`wrap::saw`). Nothing is done with it here.
        if method == "POST" && path == SEEN {
            crate::wrap::saw(&site, &body);
            return (StatusCode::NO_CONTENT, [(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")]).into_response();
        }
        // On the writer from here: a function called from the frame runs on it.
        let conn = site.conn();
        // The preview of an admin with surfaces of their own shows those surfaces' drafts: a page or a function of
        // another surface is not there for them. What pages load from the site's own folders (a stylesheet, a
        // script, a picture) is let through, since their pages may use it; another surface's files are not.
        // Not there, as the site itself says of an address nothing answers at: what is not theirs is answered
        // the same way as what does not exist.
        let mut path = path;
        // The frame is sandboxed (an opaque origin): a JSON call is asked about first (CORS), and answered yes.
        if method == "OPTIONS" {
            return (StatusCode::NO_CONTENT, [(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"), (header::ACCESS_CONTROL_ALLOW_METHODS, "GET, POST, PUT, PATCH, DELETE"), (header::ACCESS_CONTROL_ALLOW_HEADERS, "content-type")]).into_response();
        }
        // A page's own sign-in, in the preview: the admin is let in as whom they picked, whatever is typed.
        let as_who = seen_as(&conn, session::preview_as(&a.ledger().read(), &token, &system));
        if let Some(which) = path.strip_prefix("/api/v1/members/") {
            return preview_members(&token, which, &method, as_who);
        }
        let member = (!SIGNED_OUT.lock().unwrap_or_else(|e| e.into_inner()).contains(&token)).then_some(as_who);
        // The address asked for, when another stands in for it.
        let mut asked = None;
        if let Some(reach) = actor.and_then(|actor| crate::reach::Reach::of(&conn, &actor)) {
            let rel = reach.plain(&path);
            // A file of the site's own, at exactly this address: not a page, not a function.
            let asset = !rel.ends_with(".html") && !crate::func::is_fn_path(rel) && site::exists(&conn, Mode::Preview, rel);
            if !(reach.address(&conn, &path) || (asset && reach.in_no_surface(&path))) {
                asked = Some(std::mem::replace(&mut path, format!("/{NOWHERE}")));
            }
        }
        // A ?lang= link wins, then the admin's own language, then the browser's.
        let lang = picked.or(admin_lang).unwrap_or(lang);
        // One of the system's drafted routes, called from the preview frame: its function as a trial that keeps
        // nothing.
        // It reads a throwaway copy of the system's own data with the drafted migrations applied (`appdata::draft`).
        if let Some((func, params)) = crate::appdata::routes(&conn, false).ok().flatten().and_then(|rs| crate::appdata::find(&rs, &method, &path).map(|(r, p)| (crate::appdata::func_path(r), p))) {
            let (func, time) = crate::appdata::timed(&func);
            let call = crate::func::Call { method: method.clone(), path: func.to_string(), query: query.clone(), params, body: body.clone(), member: member.clone(), time, frame: true, ..Default::default() };
            let mut resp = super::func::respond(&site, &conn, Mode::Preview, call);
            resp.headers_mut().insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
            // What the answer says in its headers (a count, where the new thing is) is the page's to read, as live.
            resp.headers_mut().insert(header::ACCESS_CONTROL_EXPOSE_HEADERS, HeaderValue::from_static("*"));
            return resp;
        }
        // A function called from the preview frame, with any method: the draft script, as a trial that keeps
        // nothing, for the stand-in once they have signed in.
        if crate::func::is_fn_path(path.trim_start_matches('/')) {
            let call = crate::func::Call { method: method.clone(), path: path.clone(), query: query.clone(), body: body.clone(), member: member.clone(), frame: true, ..Default::default() };
            let mut resp = super::func::respond(&site, &conn, Mode::Preview, call);
            // The frame is sandboxed (an opaque origin): its fetch() is a cross-origin request.
            resp.headers_mut().insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
            resp.headers_mut().insert(header::ACCESS_CONTROL_EXPOSE_HEADERS, HeaderValue::from_static("*"));
            return resp;
        }
        // The site's own sign-in forms (`/account/login`, `/signup`, `/logout`), sent from the preview: nothing is
        // checked, the admin goes in as whom they picked (or out), and comes back to the page the form sends them to.
        if method == "POST" {
            if let Some(which @ ("login" | "signup" | "logout")) = path.strip_prefix("/account/") {
                let fields = format!("/?{raw}").parse::<axum::http::Uri>().ok()
                    .and_then(|u| axum::extract::Query::<Vec<(String, String)>>::try_from_uri(&u).ok()).map(|q| q.0).unwrap_or_default();
                let next = fields.iter().find(|(k, _)| k == "next").map(|(_, v)| crate::pages::safe_next(v)).filter(|n| !n.is_empty()).unwrap_or_else(|| "/".into());
                let mut out = SIGNED_OUT.lock().unwrap_or_else(|e| e.into_inner());
                if which == "logout" { out.insert(token.clone()); } else { out.remove(&token); }
                return Redirect::to(&format!("/_hc/preview/{token}{next}")).into_response();
            }
        }
        if method != "GET" && method != "HEAD" {
            return (StatusCode::METHOD_NOT_ALLOWED, "预览里只能打开页面。").into_response();
        }
        let base = format!("/_hc/preview/{token}");
        let v = Visit { app: &a, sys: &site, conn: &conn, mode: Mode::Preview, base: &base, path: &path, query: &query, if_none_match: None, framers: "'self'".into(), member, lang, admin_url: "/admin".into(),
            host: String::new(), accept_language: String::new(), site: Default::default() };
        let resp = v.respond();
        // The site's "not found" page may say which address was asked for (a multilingual site names it in each
        // language): it says the one that was asked, as it would of any address where nothing is.
        match asked {
            Some(asked) => {
                use futures_util::FutureExt;
                let (mut parts, body) = resp.into_parts();
                let bytes = axum::body::to_bytes(body, usize::MAX).now_or_never().and_then(Result::ok).unwrap_or_default();
                let shown: String = asked.trim_start_matches('/').chars().flat_map(|c| match c {
                    '&' => "&amp;".chars().collect::<Vec<_>>(),
                    '<' => "&lt;".chars().collect(),
                    '>' => "&gt;".chars().collect(),
                    '"' => "&quot;".chars().collect(),
                    '\'' => "&#x27;".chars().collect(),
                    c => vec![c],
                }).collect();
                let text = String::from_utf8_lossy(&bytes).replace(NOWHERE, &shown);
                parts.headers.remove(header::CONTENT_LENGTH);
                parts.headers.remove(header::ETAG);
                Response::from_parts(parts, axum::body::Body::from(text))
            }
            None => resp,
        }
    })
    .await
    .unwrap_or_else(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("服务器内部错误：{e}")).into_response())
}

/// A stream or a socket route of the drafts, opened from the preview's frame: what the page's `EventSource` or
/// `WebSocket` connects to there, so its live updates are tried with the rest of it. The events are those the
/// preview's own trial runs signal (`func::listen_preview`); a message on the socket is a trial run. `None` when
/// the token is no preview's, or the address is no such route: the request is then answered as any other.
async fn preview_open(app: &Shared, parts: &mut axum::http::request::Parts, token: &str, path: &str) -> Option<Response> {
    enum Open {
        Stream(String),
        Socket(String, Option<String>, serde_json::Map<String, serde_json::Value>),
    }
    let (a, token, path) = (app.clone(), token.to_string(), path.to_string());
    let (site, open, member) = tokio::task::spawn_blocking(move || {
        session::preview_live(&a.ledger().read(), &token)?;
        let (actor, system) = {
            let ledger = a.ledger().read();
            (session::preview_actor(&ledger, &token)?, session::preview_system(&ledger, &token))
        };
        let site = a.system(&system).filter(|s| crate::systems::may(&a, &actor, s))?;
        let (open, member) = {
            let conn = site.read();
            // An admin with surfaces of their own opens what is at their surfaces' addresses, as with pages.
            if crate::reach::Reach::of(&conn, &actor).is_some_and(|reach| !reach.address(&conn, &path)) {
                return None;
            }
            let routes = crate::appdata::routes(&conn, false).ok().flatten()?;
            let (route, params) = crate::appdata::find(&routes, "GET", &path)?;
            let to = crate::appdata::func_path(route);
            let open = match (crate::appdata::stream_of(&to), crate::appdata::socket_of(&to)) {
                (Some(name), _) => Open::Stream(name.to_string()),
                (None, Some((name, func))) => Open::Socket(name.to_string(), func, params),
                (None, None) => return None,
            };
            // Whom the preview stands in as, unless its frame signed out.
            let signed_out = SIGNED_OUT.lock().unwrap_or_else(|e| e.into_inner()).contains(&token);
            let member = (!signed_out).then(|| seen_as(&conn, session::preview_as(&a.ledger().read(), &token, &system)));
            (open, member)
        };
        Some((site, open, member))
    })
    .await
    .ok()
    .flatten()?;
    let peer = parts.extensions.get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|c| c.0);
    let client = super::client_key(&parts.headers, peer, super::trust_proxy());
    Some(match open {
        Open::Stream(name) => super::func::preview_stream(&site, client, name, member.as_ref().and_then(|m| m["id"].as_i64())),
        Open::Socket(name, func, params) => super::func::preview_socket(site, parts, client, name, func, params, member).await,
    })
}

/// The preview tokens whose frame has signed out (`preview_members`). The preview is signed in from the start, so
/// the admin sees a page as its people do, not its sign-in; signing out on the page shows the sign-in until the
/// page is loaded again with a new token.
// ponytail: in memory, so a restart signs every preview back in; keep it with the token in the ledger if that matters.
static SIGNED_OUT: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<String>>> = std::sync::LazyLock::new(Default::default);

/// Who the preview is signed in as, by the admin's pick in the workbench (`session::preview_as`): one of the
/// system's people, a stand-in with one role only (to see what that role sees), else the stand-in with every role.
fn seen_as(conn: &crate::db::Connection, picked: Option<String>) -> serde_json::Value {
    match picked.as_deref() {
        Some(p) if p.starts_with("tag:") => {
            let tag = &p["tag:".len()..];
            serde_json::json!({ "id": 0, "email": "preview", "name": format!("预览 · {tag}"), "end": "", "tag": tag })
        }
        Some(p) => p.parse::<i64>().ok().and_then(|id| crate::members::by_id(conn, id)).map_or_else(|| stand_in(conn), |m| crate::members::member_json(&m)),
        None => stand_in(conn),
    }
}

/// A stand-in carrying every role an 端 of the system names (its people's tags), so every part of a page shows.
/// Not an account: no id, nothing it writes is kept (`Mode::Preview`).
pub(super) fn stand_in(conn: &crate::db::Connection) -> serde_json::Value {
    serde_json::json!({ "id": 0, "email": "preview", "name": "预览", "end": "", "tag": roles(conn).join("、") })
}

/// Every role an 端 of the system names (its people's tags), in order, once each.
pub(super) fn roles(conn: &crate::db::Connection) -> Vec<String> {
    let mut tags: Vec<String> = vec![];
    for t in crate::ends::load(conn, true).into_iter().flat_map(|e| e.tags) {
        if !tags.contains(&t) {
            tags.push(t);
        }
    }
    tags
}

/// `/api/v1/members/…` asked from the preview frame: signing in (or up) always lets the admin in as whom they
/// picked, signing out lets them go, and `me` says which. The rest of the members API is not in the preview.
fn preview_members(token: &str, which: &str, method: &str, member: serde_json::Value) -> Response {
    let which = which.split(['?', '#']).next().unwrap_or_default();
    let mut out = SIGNED_OUT.lock().unwrap_or_else(|e| e.into_inner());
    let answer = match (method, which) {
        ("POST", "login" | "signup") => {
            out.remove(token);
            serde_json::json!({ "ok": true, "member": member, "preview": true })
        }
        ("POST", "logout") => {
            out.insert(token.to_string());
            serde_json::json!({ "ok": true })
        }
        ("GET", "me") => serde_json::json!({ "ok": true, "member": (!out.contains(token)).then_some(member) }),
        _ => {
            let body = serde_json::json!({ "ok": false, "error": "预览里只能登录和退出：别的账号操作请在线上的页面上试。" });
            return (StatusCode::NOT_FOUND, [(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")], axum::Json(body)).into_response();
        }
    };
    ([(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"), (header::CACHE_CONTROL, "no-store")], axum::Json(answer)).into_response()
}

/// An address nothing answers at, which stands in for one that is outside an admin's surfaces. A file's name:
/// a site that draws one page for every address without one (`200.html`) does not draw it for this.
const NOWHERE: &str = "zz-none-0.html";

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
