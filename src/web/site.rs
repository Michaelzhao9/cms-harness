//! The built-in website as requests reach it: the live site, and the draft preview under its token. What a page
//! is made of is `crate::pages`.

use super::address::Address;
use super::session;
use crate::pages::{cache_key, kept, kept_for, Visit};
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
    let (asked, query) = super::asked(&req);
    let sys = super::Sys::of(&app, req.extensions());
    match super::route_of(sys, req.method().as_str().to_string(), asked, query).await {
        Ok(Some((func, params))) => return super::func::routed(app, req, func, params).await,
        Err(busy) => return busy.into_response(),
        Ok(None) => {}
    }
    // A server function's address: the script is run, never sent.
    if crate::func::is_fn_path(req.uri().path().trim_start_matches('/')) {
        return super::func::live(app, req).await;
    }
    // A page the wrapped Next.js project's own server makes on each request, where it runs here (`node`), and that
    // project's server actions; a file at the address is sent instead.
    let req = match super::node::page(&app, req).await {
        Ok(resp) => return resp,
        Err(req) => *req,
    };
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
    let keys = member_token.is_none().then(|| {
        let vary = crate::pages::vary(&sys, &framers, &accept_language);
        (cache_key(lang, &host, &path, &query, &vary), cache_key(lang, &host, &path, &[], &vary))
    });
    let look = || keys.as_ref().and_then(|(key, bare)| kept_for(key, || bare.clone(), !query.is_empty(), |k| sys.cache.peek(k)));
    let mut hit = look();
    // Not kept: drawn by this request, or, when another is drawing it just now, looked for again once that is done.
    let held = sys.clone();
    let mut drawing = None;
    if let (None, Some((key, _))) = (&hit, &keys) {
        match held.cache.flight(key).await {
            Some(flight) => drawing = Some(flight),
            None => hit = look(),
        }
    }
    let resp = match hit {
        Some(hit) => kept(hit, if_none_match.as_deref()),
        None => {
            let a = app.clone();
            let read = tokio::task::spawn_blocking(move || {
                // A live page only reads: what it renders is kept in memory (`cache`), and nothing is written down
                // about the visit. So it is answered on a reader, whatever the writer is busy with.
                let conn = sys.read();
                conn.one_view();
                // The member cookie only personalises the live site when member login is live.
                let member = member_token
                    .filter(|_| crate::members::login_enabled(&conn, false))
                    // An account of another surface is a visitor on this page.
                    .and_then(|t| crate::members::at(&conn, &t, &path))
                    .map(|m| crate::members::member_json(&m));
                let v = Visit { app: &a, sys: &sys, conn: &conn, writes: conn.writes(), mode: Mode::Live, base: "", path: &path, query: &query, if_none_match, framers, member, lang, admin_url,
                    host, accept_language, site: Default::default() };
                v.respond()
            });
            let resp = read.await.unwrap_or_else(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("服务器内部错误：{e}")).into_response());
            drop(drawing);
            crate::pages::sent(resp, req.method(), req.headers())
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
    sandboxed(drafts(app, req).await, &here)
}

/// The preview's sandbox (as the admin's frame has it): no answer under the preview's address shares the admin's
/// origin, also when it is opened in a tab of its own.
pub const SANDBOX: &str = "sandbox allow-scripts allow-forms allow-popups";

/// Every answer under the preview's address, whatever made it (a page, a site file, a function's or a drafted
/// route's answer, a redirect, an error), in the preview's sandbox: a policy of its own without one starts with it;
/// one that has a sandbox of its own keeps it, and the preview's comes as a policy besides (each applies).
/// A page of the preview may ask its own server: the frame is sandboxed, so its origin is opaque, and Safari then
/// matches no address to `'self'` for what a script asks (`fetch`, `XMLHttpRequest`, `EventSource`, a socket),
/// while Chrome and Firefox go by the page's address. Every request of the page was refused there before it left
/// the browser. A policy that limits what scripts ask (by `default-src`) therefore names the server the preview is
/// on as well, by its address.
fn sandboxed(mut resp: Response, here: &str) -> Response {
    // A socket is at the same host under `ws`: `http` → `ws`, `https` → `wss`.
    let reach = format!("connect-src 'self' {here} ws{}", here.strip_prefix("http").unwrap_or_default());
    let named = |policy: &str, name: &str| policy.split(';').any(|d| d.split_whitespace().next().is_some_and(|n| n.eq_ignore_ascii_case(name)));
    let own: Vec<HeaderValue> = resp.headers().get_all(header::CONTENT_SECURITY_POLICY).iter().cloned().collect();
    let h = resp.headers_mut();
    h.remove(header::CONTENT_SECURITY_POLICY);
    let mut besides = own.is_empty();
    for value in own {
        let Ok(policy) = value.to_str() else {
            besides = true;
            h.append(header::CONTENT_SECURITY_POLICY, value);
            continue;
        };
        let mut policy = policy.trim().trim_end_matches(';').to_string();
        if named(&policy, "sandbox") {
            besides = true;
        } else {
            policy = format!("{SANDBOX}; {policy}");
        }
        if named(&policy, "default-src") && !named(&policy, "connect-src") {
            policy = format!("{policy}; {reach}");
        }
        match HeaderValue::from_str(&policy) {
            Ok(v) => h.append(header::CONTENT_SECURITY_POLICY, v),
            Err(_) => {
                besides = true;
                h.append(header::CONTENT_SECURITY_POLICY, value)
            }
        };
    }
    if besides {
        h.append(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(SANDBOX));
    }
    resp
}

async fn drafts(app: Shared, req: Request) -> Response {
    let rest = req.uri().path().strip_prefix("/_hc/preview/").unwrap_or_default().to_string();
    let Some((token, path)) = rest.split_once('/').map(|(t, p)| (t.to_string(), format!("/{p}"))) else {
        // Without the slash the frame's relative links would resolve one level up.
        return if rest.is_empty() { gone() } else { Redirect::to(&format!("/_hc/preview/{rest}/")).into_response() };
    };
    // A stream or a socket the page in the frame opens (`new EventSource`, `new WebSocket`), at a drafted route; or
    // a request of its Socket.IO client's (`EIO=` in the query), which polls as well.
    let live_wanted = req.method() == Method::GET
        && (req.headers().contains_key(header::UPGRADE) || req.headers().get(header::ACCEPT).and_then(|v| v.to_str().ok()).is_some_and(|a| a.contains("text/event-stream")));
    let engine_io = super::address::param(req.uri().query(), "EIO").is_some();
    let req = if live_wanted || engine_io {
        let (mut parts, body) = req.into_parts();
        match preview_open(&app, &mut parts, body, &token, &path).await {
            Ok(resp) => return resp,
            Err(body) => Request::from_parts(parts, body),
        }
    } else {
        req
    };
    // What Next's image optimizer is asked for is the picture it names, as live (`parts`).
    let query: Vec<(String, String)> = axum::extract::Query::try_from_uri(req.uri()).map(|q| q.0).unwrap_or_default();
    let (path, query) = match next_image(&path, &query) {
        Some(picture) => (picture, vec![]),
        None => (path, query),
    };
    // Loaded into a frame (the admin's): the page's preview script is told a value good once (`with_once`).
    let framed = req.method() == Method::GET && req.headers().get("sec-fetch-dest").is_some_and(|d| d == "iframe");
    // Loaded by the admin itself (its own page sets the frame's address), not by a page in the sandbox (whose origin
    // is none, so a frame it opens or a link it follows is `cross-site`).
    let by_admin = req.headers().get("sec-fetch-site").is_some_and(|s| s == "same-origin");
    let shown = req.uri().query().map_or_else(|| path.clone(), |q| format!("{path}?{q}"));
    let lang = crate::i18n::for_visitor(req.headers(), req.uri().query());
    let picked = crate::i18n::from_query(req.uri().query());
    // A drafted route may be called with any method (a trial: nothing it writes is kept); the rest is read only.
    let method = req.method().as_str().to_string();
    let (verb, headers) = (req.method().clone(), req.headers().clone());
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
        // A page, a file, the site's own API and what decides which: they only read, on a reader as the live site
        // reads, so a page slow to draw holds up no write. A function called from the frame runs on the writer
        // (below), taken once the reader is let go.
        let conn = site.read();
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
        let pick = session::preview_as(&a.ledger().read(), &token, &system);
        let out_first = pick.as_deref() == Some(OUT);
        let as_who = seen_as(&conn, pick);
        if let Some(which) = path.strip_prefix("/api/v1/members/") {
            return preview_members(&token, which, &method, as_who, out_first);
        }
        let member = (!signed_out(&token, out_first)).then_some(as_who);
        // What an admin with surfaces of their own reaches: their surfaces' pages and the collections those show.
        let reach = actor.as_ref().and_then(|actor| crate::reach::Reach::of(&conn, actor));
        if let Some(resp) = preview_api(&conn, &path, &method, &query, member.as_ref(), reach.as_ref()) {
            return resp;
        }
        // The address asked for, when another stands in for it.
        let mut asked = None;
        if let Some(reach) = reach {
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
        let route = crate::appdata::routes(&conn, false).ok().flatten().and_then(|rs| crate::appdata::find(&rs, &method, &path).map(|(r, p)| (crate::appdata::func_path(r), p)));
        if let Some((func, params)) = route {
            let (func, time) = crate::appdata::timed(&func);
            let call = crate::func::Call { method: method.clone(), path: func.to_string(), query: query.clone(), params, body: body.clone(), member: member.clone(), time, frame: true, ..Default::default() };
            drop(conn);
            let mut resp = super::func::respond(&site, &site.conn(), Mode::Preview, call);
            resp.headers_mut().insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
            // What the answer says in its headers (a count, where the new thing is) is the page's to read, as live.
            resp.headers_mut().insert(header::ACCESS_CONTROL_EXPOSE_HEADERS, HeaderValue::from_static("*"));
            return resp;
        }
        // A function called from the preview frame, with any method: the draft script, as a trial that keeps
        // nothing, for the stand-in once they have signed in.
        if crate::func::is_fn_path(path.trim_start_matches('/')) {
            let call = crate::func::Call { method: method.clone(), path: path.clone(), query: query.clone(), body: body.clone(), member: member.clone(), frame: true, ..Default::default() };
            drop(conn);
            let mut resp = super::func::respond(&site, &site.conn(), Mode::Preview, call);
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
                SIGNED.lock().unwrap_or_else(|e| e.into_inner()).insert(token.clone(), which == "logout");
                return Redirect::to(&format!("/_hc/preview/{token}{next}")).into_response();
            }
        }
        if method != "GET" && method != "HEAD" {
            return (StatusCode::METHOD_NOT_ALLOWED, "预览里只能打开页面。").into_response();
        }
        // A page the project's own server makes on each request: only on the live site, from what is published.
        if let Some(resp) = super::node::in_preview(&site, &conn, &path) {
            return resp;
        }
        let base = format!("/_hc/preview/{token}");
        let v = Visit { app: &a, sys: &site, conn: &conn, writes: conn.writes(), mode: Mode::Preview, base: &base, path: &path, query: &query, if_none_match: None, framers: "'self'".into(), member, lang, admin_url: "/admin".into(),
            host: String::new(), accept_language: String::new(), site: Default::default() };
        let resp = v.respond();
        let resp = if framed { with_once(resp, &token, &shown, by_admin) } else { resp };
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
    .map(|resp| crate::pages::sent(resp, &verb, &headers))
    .unwrap_or_else(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("服务器内部错误：{e}")).into_response())
}

/// A stream or a socket route of the drafts, opened from the preview's frame: what the page's `EventSource` or
/// `WebSocket` (or its Socket.IO client) connects to there, so its live updates are tried with the rest of it. The
/// events are those the preview's own trial runs signal (`func::listen_preview`); a message on the socket is a trial
/// run. The body back when the token is no preview's, or the address is no such route: the request is then
/// answered as any other.
async fn preview_open(app: &Shared, parts: &mut axum::http::request::Parts, body: axum::body::Body, token: &str, path: &str) -> Result<Response, axum::body::Body> {
    enum Open {
        Stream(String),
        Socket(String, Option<String>, serde_json::Map<String, serde_json::Value>),
        SocketIo(String, Option<String>),
    }
    let (a, token, path, query) = (app.clone(), token.to_string(), path.to_string(), parts.uri.query().map(String::from));
    let found = tokio::task::spawn_blocking(move || {
        session::preview_live(&a.ledger().read(), &token)?;
        let (actor, system) = {
            let ledger = a.ledger().read();
            (session::preview_actor(&ledger, &token)?, session::preview_system(&ledger, &token))
        };
        let site = a.system(&system).filter(|s| crate::systems::may(&a, &actor, s))?;
        let (open, member) = {
            let conn = site.read();
            let open = if quiet_stream(&path) {
                Open::Stream(QUIET.to_string())
            } else {
                // An admin with surfaces of their own opens what is at their surfaces' addresses, as with pages.
                if crate::reach::Reach::of(&conn, &actor).is_some_and(|reach| !reach.address(&conn, &path)) {
                    return None;
                }
                let routes = crate::appdata::routes(&conn, false).ok().flatten()?;
                let (route, params) = crate::appdata::find_asked(&routes, "GET", &path, query.as_deref())?;
                let to = crate::appdata::func_path(route);
                match (crate::appdata::stream_of(&to), crate::appdata::socket_of(&to), crate::appdata::socketio_of(&to)) {
                    (Some(name), _, _) => Open::Stream(name.to_string()),
                    (None, Some((name, func)), _) => Open::Socket(name.to_string(), func, params),
                    (None, None, Some((name, func))) => Open::SocketIo(name.to_string(), func),
                    _ => return None,
                }
            };
            // Whom the preview stands in as, unless its frame signed out.
            let picked = session::preview_as(&a.ledger().read(), &token, &system);
            let member = (!signed_out(&token, picked.as_deref() == Some(OUT))).then(|| seen_as(&conn, picked));
            (open, member)
        };
        Some((site, open, member))
    })
    .await
    .ok()
    .flatten();
    let Some((site, open, member)) = found else { return Err(body) };
    let peer = parts.extensions.get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|c| c.0);
    let client = super::client_key(&parts.headers, peer, super::trust_proxy());
    Ok(match open {
        Open::Stream(name) => super::func::preview_stream(&site, client, name, member.as_ref().and_then(|m| m["id"].as_i64())),
        Open::Socket(name, func, params) => super::func::preview_socket(site, parts, client, name, func, params, member).await,
        Open::SocketIo(name, func) => super::socketio::preview(site, parts, body, client, name, func, member).await,
    })
}

/// The streams of the site's own API a page opens from the frame: its content's changes and its assistant's
/// events. In a preview they open and stay quiet (it keeps nothing, so nothing changes): the page's live updates
/// wait, where they would fail and be tried again for as long as the page is open.
fn quiet_stream(path: &str) -> bool {
    path == "/api/v1/assistant/events" || path.strip_prefix("/api/v1/content/").is_some_and(|rest| rest.split_once('/').is_some_and(|(_, tail)| tail == "changes/stream"))
}

/// The name of the stream nothing signals: no route's stream has a name like it.
const QUIET: &str = "\0quiet";

/// The site's own API asked from the preview frame (`preview.js` sends it here): its content and its search as
/// whom the preview is seen as may read them, the content of the drafts; and its assistant, which shows and does
/// nothing (no model is asked from a preview). What a page writes this way is answered as done and is not kept.
/// An admin with surfaces of their own (`reach`) is answered of the collections their surfaces show; another is
/// not there for them, as with pages. `None`: the address is none of these.
// ponytail: a write here is not held against the collection's rules (a function's trial run is). Run it in a
// transaction that is rolled back when a page's own handling of a refusal has to be tried in the preview.
fn preview_api(conn: &crate::db::Connection, path: &str, method: &str, query: &[(String, String)], member: Option<&serde_json::Value>, reach: Option<&crate::reach::Reach>) -> Option<Response> {
    use serde_json::json;
    let viewer = crate::access::Viewer::of(member);
    let no = |status: StatusCode, why: &str| (status, json!({ "ok": false, "error": why }));
    let (status, answer) = if let Some(rest) = path.strip_prefix("/api/v1/content/") {
        let mut at = rest.split('/');
        let (collection, second, third) = (at.next().unwrap_or_default(), at.next(), at.next());
        let read = |id| match crate::api::read_blocking(conn, collection, id, query, viewer, member, false).1 {
            Ok(v) => (StatusCode::OK, v),
            Err((status, why)) => no(status, &why),
        };
        match (method, second.map(|s| (s, s.parse::<i64>())), third) {
            // The accounts are no collection of the content API (the drafts' definitions know one by that name),
            // and a collection outside an admin's reach is answered as one there is none of.
            _ if collection == crate::members::MEMBERS || reach.is_some_and(|r| !r.collection(collection)) => no(StatusCode::NOT_FOUND, &format!("集合“{collection}”不存在，请检查名字。")),
            ("GET", None, None) => read(None),
            // Nothing changes in a preview: none since, and where the page goes on from.
            ("GET", Some(("changes", _)), None) => (StatusCode::OK, json!({ "items": [], "removed": [], "cursor": crate::feed::cursor(conn).unwrap_or_default(), "more": false })),
            ("GET", Some((_, Ok(id))), None) => read(Some(id)),
            ("POST", None, None) => (StatusCode::CREATED, json!({ "ok": true, "id": 0, "preview": true })),
            ("PATCH" | "DELETE", Some((_, Ok(id))), None) => (StatusCode::OK, json!({ "ok": true, "id": id, "preview": true })),
            _ => no(StatusCode::NOT_FOUND, "内容接口里没有这个地址。"),
        }
    } else if path == "/api/v1/search" {
        let get = |k: &str| query.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        let limit = get("limit").and_then(|l| l.parse::<usize>().ok()).unwrap_or(20).clamp(1, 50);
        match crate::api::search_blocking(conn, get("q").unwrap_or_default(), get("collection"), viewer, limit) {
            Ok(mut found) => {
                if let (Some(reach), Some(items)) = (reach, found["items"].as_array_mut()) {
                    items.retain(|hit| hit["collection"].as_str().is_some_and(|c| reach.collection(c)));
                }
                (StatusCode::OK, found)
            }
            Err(e) => no(StatusCode::INTERNAL_SERVER_ERROR, &e),
        }
    } else if path == crate::assistant::API || path.starts_with("/api/v1/assistant/") {
        // ponytail: shown wherever a surface of the system has an assistant. The frame's request does not say
        // which page asked; have `preview.js` tell the page with the request if a system gives only some of its
        // surfaces one and the bar on the others' previews misleads.
        match (method, path == crate::assistant::API) {
            _ if !crate::assistant::any_on(conn) => no(StatusCode::NOT_FOUND, "这里没有打开 AI 助理。"),
            _ if member.is_none() => no(StatusCode::UNAUTHORIZED, crate::members::NOT_LOGGED_IN),
            ("GET", true) => (StatusCode::OK, json!({ "on": true, "id": "preview", "busy": false, "messages": [], "steps": [], "streaming": null, "error": null, "pending": null, "preview": true })),
            _ => no(StatusCode::BAD_REQUEST, "预览里不会真的去问 AI 助理：发布以后，在线上的页面里用。"),
        }
    } else {
        return None;
    };
    Some((status, [(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"), (header::CACHE_CONTROL, "no-store")], axum::Json(answer)).into_response())
}

/// What the frame of a preview token last did on its page: signed out (`true`) or in (`preview_members`, the
/// site's own forms). A preview is signed in from the start, so the admin sees a page as its people do, not its
/// sign-in; signing out on the page shows the sign-in until the page is loaded again with a new token. Picked
/// [`OUT`] in the workbench, it is the other way round: signed out from the start, to see and change the sign-in
/// itself, and signing in on the page (whatever is typed) lets the admin in.
// ponytail: in memory, so a restart forgets what every frame did; keep it with the token in the ledger if that matters.
static SIGNED: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, bool>>> = std::sync::LazyLock::new(Default::default);

/// What a page loaded into a frame is told, for the admin to ask the server about (`take_once`): a value good once,
/// written into the preview script's tag of that one render, which the script takes out of it before any script of
/// the page runs. The admin takes the frame's channel only with one, so only the preview's script speaks for a page;
/// the answer says which page it is (as asked, and the template it was drawn from).
pub struct Once {
    pub token: String,
    pub path: String,
    pub file: String,
    /// What that page's render put out (`site::PreviewScript`).
    pub drawn: site::PreviewScript,
    /// Asked for by a load the admin made itself (`Sec-Fetch-Site: same-origin`): such values wait apart from those of
    /// loads a page made, so a page that opens many frames cannot push out the value of the page the admin loaded.
    by_admin: bool,
    at: std::time::Instant,
}

// ponytail: in memory, so a restart forgets the values waiting (their frames load again with new ones).
static ONCE: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, Once>>> = std::sync::LazyLock::new(Default::default);

/// How long a value waits to be asked about; how many wait for one preview at most (the newest are kept), of those
/// the admin's loads asked for and of the others, each.
const ONCE_FOR: std::time::Duration = std::time::Duration::from_secs(60);
const ONCE_EACH: usize = 20;

/// The preview's script in a page loaded into a frame (`Sec-Fetch-Dest: iframe`, which a page's own `fetch` never
/// sends) is told a value good once (`Once`), at the place the server put the script (`site::preview_at`). Asked in
/// any other way, the page carries none: no script can read one out of a page it asks for.
fn with_once(resp: Response, token: &str, shown: &str, by_admin: bool) -> Response {
    use futures_util::FutureExt;
    const OPEN: &str = "<script src=\"/_hc/preview.js\" data-hc-once=\"";
    let Some(drawn) = resp.extensions().get::<site::PreviewScript>().cloned() else { return resp };
    let (mut parts, body) = resp.into_parts();
    let bytes = axum::body::to_bytes(body, usize::MAX).now_or_never().and_then(Result::ok).unwrap_or_default();
    let Ok(mut html) = String::from_utf8(bytes.to_vec()) else { return Response::from_parts(parts, axum::body::Body::from(bytes)) };
    let at = site::preview_at(&html);
    let Some(tag) = html[at..].starts_with(OPEN).then(|| html[at..].find('>').map(|e| &html[at..at + e])).flatten() else {
        return Response::from_parts(parts, axum::body::Body::from(html));
    };
    let file = tag.split_once(" data-hc-file=\"").and_then(|(_, v)| v.split_once('"')).map_or("", |(v, _)| v);
    let file = file.replace("&quot;", "\"").replace("&lt;", "<").replace("&amp;", "&");
    let once = issue_once(token, shown, &file, drawn, by_admin);
    html.insert_str(at + OPEN.len(), &once);
    parts.headers.remove(header::CONTENT_LENGTH);
    Response::from_parts(parts, axum::body::Body::from(html))
}

fn issue_once(token: &str, path: &str, file: &str, drawn: site::PreviewScript, by_admin: bool) -> String {
    use rand::{rngs::OsRng, RngCore};
    let mut bytes = [0u8; 16];
    OsRng.fill_bytes(&mut bytes);
    let once = hex::encode(bytes);
    let mut all = ONCE.lock().unwrap_or_else(|e| e.into_inner());
    all.retain(|_, o| o.at.elapsed() < ONCE_FOR);
    let mut mine: Vec<(std::time::Instant, String)> = all.iter().filter(|(_, o)| o.token == token && o.by_admin == by_admin).map(|(k, o)| (o.at, k.clone())).collect();
    mine.sort();
    for (_, k) in mine.iter().take((mine.len() + 1).saturating_sub(ONCE_EACH)) {
        all.remove(k);
    }
    all.insert(once.clone(), Once { token: token.to_string(), path: path.to_string(), file: file.to_string(), drawn, by_admin, at: std::time::Instant::now() });
    once
}

/// The page a value was told to (`Once`), when it is good: once, and soon after.
pub fn take_once(once: &str) -> Option<Once> {
    let o = ONCE.lock().unwrap_or_else(|e| e.into_inner()).remove(once)?;
    (o.at.elapsed() < ONCE_FOR).then_some(o)
}

/// The pick that shows a preview as nobody signed in (`as_<system>`), beside `all`, `tag:<role>` and a member's id.
pub(super) const OUT: &str = "out";

/// Whether the frame of this preview is signed out: by what it last did on its page, else by the admin's pick.
fn signed_out(token: &str, out_first: bool) -> bool {
    SIGNED.lock().unwrap_or_else(|e| e.into_inner()).get(token).copied().unwrap_or(out_first)
}

/// Who the preview is signed in as, by the admin's pick in the workbench (`session::preview_as`): one of the
/// system's people, a stand-in with one role only (to see what that role sees), else the stand-in with every role
/// (who is also whom signing in on the page lets in, where the pick is [`OUT`]).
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
fn preview_members(token: &str, which: &str, method: &str, member: serde_json::Value, out_first: bool) -> Response {
    let which = which.split(['?', '#']).next().unwrap_or_default();
    let mut signed = SIGNED.lock().unwrap_or_else(|e| e.into_inner());
    let answer = match (method, which) {
        ("POST", "login" | "signup") => {
            signed.insert(token.to_string(), false);
            serde_json::json!({ "ok": true, "member": member, "preview": true })
        }
        ("POST", "logout") => {
            signed.insert(token.to_string(), true);
            serde_json::json!({ "ok": true })
        }
        ("GET", "me") => serde_json::json!({ "ok": true, "member": (!signed.get(token).copied().unwrap_or(out_first)).then_some(member) }),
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
    let query: Vec<(String, String)> = axum::extract::Query::try_from_uri(req.uri()).map(|q| q.0).unwrap_or_default();
    let inm = req.headers().get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok()).map(String::from);
    let path = req.uri().path().to_string();
    match next_image(&path, &query) {
        Some(picture) => (picture, vec![], inm),
        None => (path, query, inm),
    }
}

/// What a Next.js page asks its server's image optimizer for (`/_next/image?url=%2Fhero.jpg&w=640&q=75`): the
/// picture of the site it names, sent as it is (no smaller copy is made). Only a path of this site: never another
/// host (`//…`, `/\…`).
// ponytail: the picture as it is, whatever width is asked; make the sizes (`media`) if a page's pictures are too heavy.
fn next_image(path: &str, query: &[(String, String)]) -> Option<String> {
    let base = path.strip_suffix("/_next/image")?;
    let url = &query.iter().find(|(k, _)| k == "url")?.1;
    let local = url.starts_with('/') && !url.starts_with("//") && !url.contains(['\\', '?', '#']) && !url.chars().any(char::is_control);
    local.then(|| format!("{base}{url}"))
}
