//! The admin web UI: router, session gate, Origin check and security headers.

pub mod address;
pub mod members;
pub mod node;
pub mod ops;
pub mod people;
pub mod lists;
pub mod pictures;
pub mod assistant;
pub mod admin;
pub mod canvas;
pub mod chat;
pub mod content;
pub mod rows;
pub mod func;
pub mod gzip;
pub mod session;
pub mod channels;
pub mod settings;
pub mod shape;
pub mod sheet;
pub mod shield;
pub mod simple;
pub mod site;
pub mod socketio;
pub mod toolbox;
pub mod upgrade;

use crate::{render, App, Shared};
use address::Address;
use axum::extract::{ConnectInfo, DefaultBodyLimit, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Extension, Form, Router};
use serde::Deserialize;
use serde_json::json;
use session::AdminUser;
use std::net::SocketAddr;

pub const ADMIN_CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' https: data:; connect-src 'self'; frame-src 'self'; form-action 'self'; frame-ancestors 'self'; base-uri 'none'";

/// The admin's mark, also its favicon.
pub const LOGO_SVG: &str = include_str!("logo.svg");

pub fn router(app: Shared) -> Router {
    Router::new()
        .route("/admin", get(chat::home))
        .route("/admin/env", get(admin::env))
        .route("/admin/env/fit", get(admin::fit))
        .route("/admin/env/routine/{id}", get(admin::routine_run))
        .route("/admin/env/wrap", post(admin::wrap).layer(DefaultBodyLimit::max(crate::blobs::MAX_ONE_REQUEST + (1 << 20))))
        .route("/admin/env/uploads", post(admin::upload_start))
        .route("/admin/env/uploads/{id}", get(admin::upload_length).put(admin::upload_part))
        .route("/_hc/shield.js", get(shield::script))
        .route("/admin/prefs", post(admin::prefs))
        .route("/admin/canvas/style", post(canvas::style))
        .route("/admin/canvas/text", post(canvas::text))
        .route("/admin/canvas/element", post(canvas::element_action))
        .route("/admin/canvas/add", post(canvas::add))
        .route("/admin/canvas/info", get(canvas::info))
        .route("/admin/canvas/hello", post(canvas::hello))
        .route("/admin/canvas/image", post(canvas::image).layer(DefaultBodyLimit::max(crate::media::UPLOAD_BODY_LIMIT)))
        .route("/admin/canvas/reset", post(canvas::reset))
        .route("/admin/canvas/link", post(canvas::link))
        .route("/admin/canvas/alt", post(canvas::alt))
        .route("/admin/canvas/library", get(canvas::library))
        .route("/admin/pages/new", post(canvas::new_page))
        .route("/admin/canvas/record", post(canvas::new_record))
        .route("/admin/timers", get(admin::timers))
        .route("/admin/new/{what}", get(simple::new_page))
        .route("/admin/basics", get(simple::basics_site))
        .route("/admin/e/{end}/basics", get(simple::basics))
        .route("/admin/env/end", post(simple::end_save))
        .route("/admin/env/end/{name}/delete", post(simple::end_delete))
        .route("/admin/env/collection", post(simple::collection_new))
        .route("/admin/c/{name}/field", post(simple::field_add))
        .route("/admin/c/{name}/about", post(simple::collection_about))
        .route("/admin/c/{name}/field/{field}", post(shape::field_change))
        .route("/admin/c/{name}/field/{field}/delete", post(shape::field_delete))
        .route("/admin/c/{name}/fields/order", post(shape::fields_order))
        .route("/admin/c/{name}/access", post(shape::access))
        .route("/admin/c/{name}/delete", post(shape::collection_delete))
        .route("/admin/navlinks", get(simple::nav_list))
        .route("/admin/navlinks/add", post(canvas::nav_add))
        .route("/admin/tools", get(toolbox::show))
        .route("/admin/tools/{name}", post(toolbox::run).layer(DefaultBodyLimit::max(4 << 20)))
        .route("/admin/source", get(toolbox::source))
        .route("/admin/hand", get(canvas::hand_list))
        .route("/admin/hand/{id}/undo", post(canvas::hand_undo))
        .route("/admin/hand/{id}/redo", post(canvas::hand_redo))
        .route("/admin/chat", post(chat::post).layer(DefaultBodyLimit::max(crate::attach::BODY_LIMIT)))
        .route("/admin/chat/picture/{name}", get(chat::picture))
        .route("/admin/chat/new", post(chat::new))
        .route("/admin/chat/stop", post(chat::stop))
        .route("/admin/chat/approval/revoke", post(chat::revoke))
        .route("/admin/chat/undo/{release}", post(chat::undo))
        .route("/admin/chat/people/{id}/{answer}", post(chat::people))
        .route("/admin/requests/{id}/approve", post(chat::approve))
        .route("/admin/requests/{id}/decline", post(chat::decline))
        .route("/admin/chat/events", get(chat::events))
        .route("/admin/c/{name}", get(content::collection_list))
        .route("/admin/c/{name}/new", post(content::create).layer(DefaultBodyLimit::max(crate::media::UPLOAD_BODY_LIMIT)))
        .route("/admin/c/{name}/export.csv", get(sheet::export))
        .route("/admin/c/{name}/import", post(sheet::import).layer(DefaultBodyLimit::max(crate::media::UPLOAD_BODY_LIMIT)))
        .route("/admin/v/{name}", get(content::view_list))
        // The site's accounts are its People page now, in its Setup folder; the old address goes there.
        .route("/admin/members", get(|| async { axum::response::Redirect::permanent("/admin/people") }))
        .route("/admin/members/{id}/status", post(content::member_status))
        .route("/admin/members/{id}/data", post(content::member_data))
        .route("/admin/e/{end}/people", get(people::list).post(people::create))
        .route("/admin/e/{end}/people/{id}/{what}", post(people::act))
        .route("/admin/people", get(people::site_list).post(people::site_create))
        .route("/admin/people/{id}/{what}", post(people::site_act))
        .route("/admin/e/{end}/assistant", get(assistant::show).post(assistant::save))
        .route("/admin/assistant", get(assistant::site_show).post(assistant::site_save))
        .route("/admin/r/{id}", get(content::record).post(content::save).layer(DefaultBodyLimit::max(crate::media::UPLOAD_BODY_LIMIT)))
        .route("/admin/r/{id}/delete", post(content::delete))
        .route("/admin/d/{table}", get(rows::list).post(rows::add).layer(DefaultBodyLimit::max(crate::media::UPLOAD_BODY_LIMIT)))
        .route("/admin/d/{table}/{key}", get(rows::row).post(rows::save).layer(DefaultBodyLimit::max(crate::media::UPLOAD_BODY_LIMIT)))
        .route("/admin/d/{table}/{key}/delete", post(rows::delete))
        .route("/admin/d/{table}/{key}/undo/{id}", post(rows::undo))
        .route("/admin/r/{id}/discard", post(content::discard))
        .route("/admin/r/{id}/translation/{lang}", post(content::save_translation))
        .route("/admin/lists", get(lists::page))
        .route("/admin/lists/item", get(lists::item).post(lists::save))
        .route("/admin/pictures", get(pictures::page))
        .route("/admin/pictures/replace", post(pictures::replace).layer(DefaultBodyLimit::max(crate::media::UPLOAD_BODY_LIMIT)))
        .route("/admin/pictures/one", post(pictures::one).layer(DefaultBodyLimit::max(crate::media::UPLOAD_BODY_LIMIT)))
        .route("/admin/media", get(content::media_library).post(content::upload).layer(DefaultBodyLimit::max(crate::media::UPLOAD_BODY_LIMIT)))
        .route("/admin/publish", get(admin::publish_review).post(admin::publish))
        .route("/admin/publish/picture", get(admin::publish_picture))
        .route("/admin/publish/discard", post(admin::publish_discard))
        .route("/admin/publish/schedule", post(admin::schedule))
        .route("/admin/publish/schedule/{id}/cancel", post(admin::cancel_schedule))
        .route("/admin/releases", get(admin::release_history))
        .route("/admin/restore", post(admin::restore))
        .route("/admin/ops", get(ops::page))
        .route("/admin/ops/data", get(ops::data))
        .route("/admin/ops/block", post(ops::block))
        .route("/admin/ops/checked", post(ops::checked))
        .route("/admin/static/ops.css", get(ops::css))
        .route("/admin/static/ops.js", get(ops::js))
        .route("/admin/settings", get(settings::page))
        .route("/admin/settings/keys", post(settings::create_key))
        .route("/admin/settings/keys/{id}/revoke", post(settings::revoke_key))
        .route("/admin/settings/notes", post(settings::save_notes))
        .route("/admin/settings/name", post(settings::save_name))
        .route("/admin/settings/backup", post(settings::download_backup))
        .route("/admin/settings/web-search", post(settings::save_web_search))
        .route("/admin/settings/languages", post(settings::save_languages))
        .route("/admin/settings/restore", post(settings::restore_backup).layer(DefaultBodyLimit::disable()))
        .route("/admin/settings/password", post(settings::change_password))
        .route("/admin/settings/admins", post(settings::add_admin))
        .route("/admin/settings/admins/{id}/reset", post(settings::reset_admin))
        .route("/admin/settings/admins/{id}/delete", post(settings::remove_admin))
        .route("/admin/settings/admins/{id}/ends", post(settings::set_admin_ends))
        .route("/admin/settings/admins/{id}/role", post(settings::set_admin_role))
        .route("/admin/settings/appearance", post(settings::appearance))
        .route("/admin/settings/model", post(settings::save_model))
        .route("/admin/settings/model/detect", post(settings::detect_models))
        .route("/admin/settings/chatgpt/finish", post(settings::chatgpt_finish))
        .route("/admin/settings/chatgpt/signout", post(settings::chatgpt_sign_out))
        .route("/admin/settings/chatgpt/forget", post(settings::chatgpt_forget))
        .route(crate::chatgpt::CALLBACK, get(settings::chatgpt_callback))
        .route("/admin/settings/skills/install", post(settings::install_skill).layer(DefaultBodyLimit::max(settings::SKILL_BODY_LIMIT)))
        .route("/admin/settings/skills/{name}/{action}", post(settings::skill_action))
        .route("/admin/settings/address", post(address::switch))
        .route("/admin/settings/subdomains", post(address::subdomains_switch))
        .route("/admin/settings/channels/weixin", post(channels::weixin_start))
        .route("/admin/settings/channels/pin", post(channels::pin))
        .route("/admin/settings/channels/dismiss", post(channels::dismiss))
        .route("/admin/settings/channels/state", get(channels::state))
        .route("/admin/settings/channels/telegram", post(channels::telegram_add))
        .route("/admin/settings/channels/add", post(channels::add))
        .route("/admin/settings/channels/{id}/delete", post(channels::remove))
        .route("/admin/settings/hooks", post(settings::add_hook))
        .route("/admin/settings/hooks/{id}/test", post(settings::test_hook))
        .route("/admin/settings/hooks/{id}/delete", post(settings::remove_hook))
        .route("/admin/settings/services", post(settings::save_service))
        .route("/admin/settings/services/{name}/delete", post(settings::remove_service))
        .route("/admin/upgrade/report", get(upgrade::report))
        .route("/admin/upgrade/rehearse", post(upgrade::start))
        .route("/admin/upgrade/switch", post(upgrade::switch))
        .route("/admin/upgrade/back", post(upgrade::back))
        .route("/admin/upgrade/now", post(upgrade::now))
        .route("/admin/login", get(login_page).post(login))
        .route("/admin/logout", post(logout))
        .route("/admin/static/admin.css", get(css))
        .route("/admin/static/admin.js", get(js))
        .route("/admin/static/logo.svg", get(logo))
        .route("/_hc/preview.js", get(site::preview_js))
        .route("/_hc/preview.css", get(site::preview_css))
        .route("/_hc/preview/", axum::routing::any(site::preview))
        .route("/_hc/preview/{*rest}", axum::routing::any(site::preview))
        .route("/_hc/ping", get(address::ping))
        .route("/_hc/chat/{id}/{key}", axum::routing::any(channels::hook))
        .route("/account/{which}", get(site::serve).post(members::form))
        .route("/{collection}/new", get(site::serve).post(members::submit_form).layer(DefaultBodyLimit::max(crate::access::MAX_SUBMIT_BYTES)))
        .route("/api/v1/members/me", get(members::me))
        .route("/api/v1/members/upload", post(members::upload).layer(DefaultBodyLimit::max(crate::media::UPLOAD_BODY_LIMIT)))
        .route("/api/v1/members/{which}", post(members::api))
        .route(crate::assistant::API, get(assistant::state))
        .route("/api/v1/assistant/say", post(assistant::say).layer(DefaultBodyLimit::max(crate::attach::BODY_LIMIT)))
        .route("/api/v1/assistant/events", get(assistant::events))
        .route("/api/v1/assistant/{what}/{id}", post(assistant::decide))
        .route("/api/v1/assistant/{what}", post(assistant::act))
        .fallback(site::serve)
        .with_state(app)
}

/// The system a request is for, decided once at the front door (`security_headers`, `address::system_for`).
#[derive(Clone)]
pub struct Sys(pub std::sync::Arc<crate::System>);

impl Sys {
    /// The system a request's extensions carry; system `site` where the front door set none.
    pub fn of(app: &App, ext: &axum::http::Extensions) -> std::sync::Arc<crate::System> {
        ext.get::<Sys>().map_or_else(|| app.site(), |s| s.0.clone())
    }
}

/// The back office as a page of it works: the harness, and the system it shows (`guarded` picks it). Derefs to
/// the harness; what is a system's is `sys`'s.
#[derive(Clone)]
pub struct Office {
    pub app: Shared,
    pub sys: std::sync::Arc<crate::System>,
}

impl std::ops::Deref for Office {
    type Target = App;

    fn deref(&self) -> &App {
        &self.app
    }
}

impl axum::extract::FromRequestParts<Shared> for Office {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut axum::http::request::Parts, app: &Shared) -> Result<Office, Self::Rejection> {
        Ok(Office { app: app.clone(), sys: Sys::of(app, &parts.extensions) })
    }
}

/// Who is asking, as the shield counts them (`client_key`), for the handlers that count what they hand out.
#[derive(Clone, Debug)]
pub struct Visitor(pub String);

/// `HC_TRUST_PROXY=1`: a reverse proxy is in front, and the address it wrote is the visitor's. Read once.
pub fn trust_proxy() -> bool {
    static TRUST: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| std::env::var("HC_TRUST_PROXY").is_ok_and(|v| v == "1"));
    *TRUST
}

/// Around every route (mounted in `api::router`), behind the shield (`security_headers`): every browser request that writes
/// (anything but GET, HEAD, OPTIONS) must come from our own origin when it says where it comes from, and every
/// `/admin` path except the login page and static files needs a session, whose user lands in the request
/// extensions. A client that keeps asking for addresses that are not there is counted on the way out.
pub async fn guard(State(app): State<Shared>, req: Request, next: Next) -> Response {
    use axum::body::HttpBody;
    let (began, path) = (std::time::Instant::now(), req.uri().path().to_string());
    let resp = guard_in(app.clone(), req, next).await;
    // The page that shows these counts asks for them every few seconds: not counted, or it would draw itself.
    if path == "/admin/ops/data" {
        return resp;
    }
    let size = resp.body().size_hint().exact();
    app.ops.record(&path, resp.status().as_u16(), size.unwrap_or(0), began.elapsed(), std::time::Instant::now());
    if size.is_some() {
        return resp;
    }
    // A body that streams (a file beside the database) is counted as it is sent. Its size stays unknown, so
    // `gzip` still lets it through as it is.
    use futures_util::StreamExt;
    struct Tally(Shared, u64);
    impl Drop for Tally {
        fn drop(&mut self) {
            self.0.ops.sent(self.1, std::time::Instant::now());
        }
    }
    resp.map(|body| {
        let counted = body.into_data_stream().scan(Tally(app, 0), |t, chunk| {
            if let Ok(b) = &chunk {
                t.1 += b.len() as u64;
            }
            std::future::ready(Some(chunk))
        });
        axum::body::Body::from_stream(counted)
    })
}

/// Writes one stopped request down (`shield_events`).
async fn noted(app: Shared, client: String, kind: &'static str, path: String, ua: String) {
    let _ = tokio::task::spawn_blocking(move || crate::shield::log(&app.ledger().conn(), &client, kind, &path, &ua)).await;
}

async fn guard_in(app: Shared, mut req: Request, next: Next) -> Response {
    let peer = req.extensions().get::<axum::extract::ConnectInfo<SocketAddr>>().map(|c| c.0);
    let client = client_key(req.headers(), peer, trust_proxy());
    let record = noted;
    req.extensions_mut().insert(Visitor(client.clone()));
    let browser = crate::i18n::for_visitor(req.headers(), req.uri().query());
    let counts = crate::shield::Shield::counts_misses(req.method().as_str(), req.uri().path());
    let (path, ua) = (req.uri().path().to_string(), req.headers().get(header::USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string());
    // A member's call that got through tells the shield who the session is, so their next calls count as theirs
    // (`Shield::learn`), not the address's: an office behind one address is many people.
    if let Some(token) = members::session_token(req.headers()).filter(|t| crate::shield::Shield::per_person(req.method().as_str(), &path) && !app.shield.knows(t)) {
        let sys = Sys::of(&app, req.extensions());
        let t = token.clone();
        let person = tokio::task::spawn_blocking(move || crate::members::from_token(&sys.read(), &t).map(|m| format!("{}#{}", sys.name, m.id))).await.ok().flatten();
        app.shield.learn(&token, person, std::time::Instant::now());
    }
    let (lang, resp) = guarded(app.clone(), req, next, browser).await;
    if counts && resp.status() == StatusCode::NOT_FOUND && app.shield.missed(&client, std::time::Instant::now()) {
        app.ops.stopped("scan", std::time::Instant::now());
        record(app, client, "scan", path, ua).await;
    }
    plain_in(lang, resp).await
}

/// Whether a route of some system's back end answers `method` on `path`, going by the routes each system last read
/// (`System::routes_seen`): what the shield is told, so that an address a back end answers is a call and not a
/// page wherever it lies. No query for a system nothing wrote to since; one that was written to is read again
/// first, off this thread, unless every reader of it is out (`System::routes_now`). Which system the request is for is not known yet, and need not be: a route of any of
/// them makes the address a back end's. Second: whether a route of some system names this very address (`names`),
/// which only says whether to look further (`own`).
async fn routed(app: &Shared, method: &Method, path: &str, query: Option<&str>) -> (bool, bool) {
    if crate::appdata::reserved(path) {
        return (false, false);
    }
    let systems = app.systems();
    let stale: Vec<_> = systems.iter().filter(|s| s.routes_seen().1).cloned().collect();
    if !stale.is_empty() {
        let _ = tokio::task::spawn_blocking(move || stale.iter().for_each(|s| drop(s.routes_now()))).await;
    }
    let routed = systems.iter().any(|s| crate::appdata::find_asked(&s.routes_seen().0, method.as_str(), path, query).is_some());
    let named = routed && systems.iter().any(|s| names(&s.routes_seen().0, method.as_str(), path));
    (routed, named)
}

/// Whether one of `routes` names this very address for `method`: no `:name`, no `*`, the path as it is.
fn names(routes: &[crate::appdata::Route], method: &str, path: &str) -> bool {
    let pattern = |r: &crate::appdata::Route| r.path.split('/').any(|seg| seg == "*" || seg.starts_with(':'));
    routes.iter().filter(|r| !pattern(r)).any(|r| crate::appdata::find(std::slice::from_ref(r), method, path).is_some())
}

/// Whether an address that looks like a probe (`/send.php`, a handed-over site's form) is the system's own
/// (`Shield::check_routed`): only when the system this request is for, by its host and path as the front door
/// decides (`address::plan`, `address::system_for`), names it (`names`), and that host answers it here. A route of
/// one system does not open the address on another system's host, on the admin's, or on a host this server sends
/// elsewhere. Asked only of a probe-shaped address some route names, off the async threads.
async fn own(app: &Shared, method: &Method, path: &str, query: Option<&str>, host: &str, sent: String) -> bool {
    let (a, method, path, query, host) = (app.clone(), method.clone(), path.to_string(), query.map(str::to_string), host.to_string());
    let decide = move || {
        let plan = address::plan(&a, &host, &method, &path, query.as_deref());
        let answered = matches!(plan, address::Plan::Stay | address::Plan::End { .. }) && crate::serve::ours(&a, &host);
        let on_admin = a.admin_address().is_some_and(|ad| address::host_key(&ad) == address::host_key(&host));
        answered && !on_admin && names(&address::system_for(&a, &plan, &method, &path, query.as_deref(), &sent).routes_seen().0, method.as_str(), &path)
    };
    tokio::task::spawn_blocking(decide).await.unwrap_or(false)
}

/// The shield, before anything else looks at the request: `None` lets it through, else the answer it gets and,
/// when it is worth keeping in `shield_events`, the record: (client, kind, path, user agent).
#[allow(clippy::type_complexity)]
fn shielded(app: &Shared, req: &Request, client: &str, (routed, unkeyed, named): (bool, bool, bool)) -> Option<(Response, Option<(String, &'static str, String, String)>)> {
    use crate::shield::{self, Verdict};
    let client = client.to_string();
    let ua = req.headers().get(header::USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
    let path = req.uri().path().to_string();
    let unix = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let passed = session::cookie_value(req.headers(), shield::COOKIE).and_then(|p| app.shield.passes(&p, &client, &ua, unix));
    let now = std::time::Instant::now();
    // A browser says when a page made it ask: another site's page, or a tag or script of any page (anything but
    // the visitor going to an address themselves).
    let page_made = req.headers().get("sec-fetch-site").is_some_and(|v| v == "cross-site") || req.headers().get("sec-fetch-dest").is_some_and(|v| v != "document");
    let target = req.uri().path_and_query().map_or(path.as_str(), |t| t.as_str());
    let session = members::session_token(req.headers());
    let verdict = app.shield.check_routed(&client, session.as_deref(), req.method().as_str(), target, routed, unkeyed, named, &ua, passed, page_made, now);
    // A program calling the API, a function or a system's route reads its refusal as JSON, a page's visitor as words.
    let program = routed || path == "/mcp" || path.starts_with("/api/") || crate::func::is_fn_path(path.trim_start_matches('/'));
    let refuse = |status: StatusCode, said: &'static str| match program {
        true => crate::api::error_response(status, said.into()),
        false => (status, said).into_response(),
    };
    let (kind, resp) = match verdict {
        Verdict::Pass => return None,
        Verdict::Limited => {
            let mut resp = refuse(StatusCode::TOO_MANY_REQUESTS, "请求太频繁，请过一分钟再试。\nToo many requests. Try again in a minute.");
            resp.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from_static("60"));
            ("limited", resp)
        }
        // Shut out for a while: said once when it began, not on every request after.
        Verdict::Blocked("out") => {
            app.ops.stopped("out", now);
            return Some((refuse(StatusCode::FORBIDDEN, "已拒绝访问。\nAccess refused."), None));
        }
        Verdict::Blocked(why) => (why, refuse(StatusCode::FORBIDDEN, "已拒绝访问。\nAccess refused.")),
        Verdict::Challenge => {
            let headers = [
                (header::CONTENT_TYPE, "text/html; charset=utf-8"),
                (header::CACHE_CONTROL, "no-store"),
                (header::CONTENT_SECURITY_POLICY, "default-src 'none'; script-src 'self'; style-src 'unsafe-inline'"),
            ];
            let (seed, bits) = app.shield.issue(&client, &ua, unix);
            ("challenge", (StatusCode::FORBIDDEN, headers, shield::challenge_page(&seed, bits)).into_response())
        }
    };
    app.ops.stopped(kind, now);
    let record = app.shield.may_log(&client, kind, now).then_some((client, kind, path, ua));
    Some((resp, record))
}

/// A plain-text error a handler sent, in `lang`. HTML pages translate themselves; successful replies (a site's own
/// `.txt` files among them) pass through untouched.
async fn plain_in(lang: crate::i18n::Lang, resp: Response) -> Response {
    let plain = resp.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).is_some_and(|v| v.starts_with("text/plain"));
    if lang == crate::i18n::Lang::Zh || !plain || !(resp.status().is_client_error() || resp.status().is_server_error()) {
        return resp;
    }
    let (mut parts, body) = resp.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, 64 * 1024).await else { return Response::from_parts(parts, axum::body::Body::empty()) };
    let text = crate::i18n::tr(lang, &String::from_utf8_lossy(&bytes)).into_owned();
    parts.headers.remove(header::CONTENT_LENGTH);
    Response::from_parts(parts, axum::body::Body::from(text))
}

async fn guarded(app: Shared, mut req: Request, next: Next, browser: crate::i18n::Lang) -> (crate::i18n::Lang, Response) {
    let path = req.uri().path();
    // Every browser write (admin, member forms, site submissions, a member's change or removal) must come from the
    // address it was sent to when the
    // browser says where it comes from. Only the bearer-key API is exempt: keys, not cookies, authorise it.
    let keyed = ["/api/v1/tools", "/api/v1/site", "/api/v1/media"].iter().any(|p| path == *p || path.starts_with(&format!("{p}/"))) || path == "/mcp"
        // The preview frame's calls to drafted routes: trials that keep nothing, authorised by the token in the
        // address, never by a cookie.
        || path.starts_with("/_hc/preview/");
    if !matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS) && !keyed {
        let here = req.extensions().get::<Address>().map_or(app.origin.as_str(), |a| a.here.as_str());
        if let Some(origin) = req.headers().get(header::ORIGIN) {
            let same_site_fetch = req.headers().get("sec-fetch-site").is_some_and(|v| v == "same-origin");
            if origin.as_bytes() == b"null" && !same_site_fetch {
                return (browser, (StatusCode::FORBIDDEN, "这里是后台里隔离的预览框，不能提交表单：请在新标签页打开网站再提交。").into_response());
            }
            // `Origin: null` with Sec-Fetch-Site: same-origin is our own page with a no-referrer policy.
            if origin.as_bytes() != b"null" && origin.as_bytes() != here.as_bytes() {
                return (browser, (StatusCode::FORBIDDEN, format!("请求来源与这个网址（{here}）不一致，已拒绝。请在这个网址的页面上提交。")).into_response());
            }
        }
    }
    if !(path == "/admin" || path.starts_with("/admin/")) {
        // One of the harness's own public addresses (`/api/v1/…`, `/account/…`, `/uploads/…`), which a route of
        // the system claims: the front end was written for that address, and the system answers it. The harness's
        // own answer is at `/_hc/…` (`harness_alias`), which no route takes.
        match claimed(&app, &req).await {
            Ok(Some((func, params))) => return (browser, func::routed(app, req, func, params).await),
            Err(busy) => return (browser, busy.into_response()),
            Ok(None) => return (browser, next.run(req).await),
        }
    }
    if path == "/admin/login" || path.starts_with("/admin/static/") {
        return (browser, next.run(req).await);
    }
    let headers = req.headers().clone();
    let a = app.clone();
    match tokio::task::spawn_blocking(move || session::current(&a, &headers)).await.ok().flatten() {
        Some(user) => {
            let lang = crate::i18n::Lang::of_prefs(&user.prefs);
            // The system the back office shows: the one the address names (`?system=`), else the one last picked
            // (`SYSTEM_COOKIE`), else the admin's own (`systems::for_actor`).
            let named = system_named(req.uri().query());
            let picked = crate::auth::cookie_value(req.headers(), SYSTEM_COOKIE);
            let (a, u, n) = (app.clone(), user.actor(), named.clone());
            let shown = tokio::task::spawn_blocking(move || match n {
                Some(n) => crate::systems::for_actor(&a, &u, Some(&n)).ok(),
                None => crate::systems::for_actor(&a, &u, picked.as_deref()).or_else(|_| crate::systems::for_actor(&a, &u, None)).ok(),
            })
            .await
            .ok()
            .flatten();
            // A system they may not work on is answered as one that is not there.
            let Some(sys) = shown else { return (lang, (StatusCode::NOT_FOUND, "没有这个页面。").into_response()) };
            // An admin with surfaces of their own opens the pages that show what is theirs, and no other: a page
            // outside them, and a page that is not there, get the same answer.
            if user.ends.is_some() {
                let (s, u, method, path) = (sys.clone(), user.clone(), req.method().clone(), req.uri().path().to_string());
                let theirs = tokio::task::spawn_blocking(move || scoped_page(&s, &u, &method, &path)).await.unwrap_or(false);
                if !theirs {
                    return (lang, (StatusCode::NOT_FOUND, "没有这个页面。").into_response());
                }
            }
            // Picked by the address: kept for the pages after, and a conversation about another system ends (one the
            // chat itself moved here, `switch_system`, goes on).
            let switched = named.is_some() && crate::auth::cookie_value(req.headers(), SYSTEM_COOKIE).as_deref() != Some(sys.name.as_str());
            if switched && !app.chat.version(&user.token_hash).2 && app.chat.get(&user.token_hash).system != sys.name {
                crate::chat::reset(&app, &user.token_hash);
            }
            let secure = req.extensions().get::<Address>().is_some_and(Address::secure);
            let name = sys.name.clone();
            let user = crate::auth::AdminUser { ends: crate::systems::narrowed(&user.ends, &sys), ..user };
            req.extensions_mut().insert(Sys(sys));
            req.extensions_mut().insert(user);
            let mut resp = next.run(req).await;
            if switched {
                let cookie = format!("{SYSTEM_COOKIE}={name}; HttpOnly; SameSite=Lax; Path=/; Max-Age=31536000{}", if secure { "; Secure" } else { "" });
                if let Ok(v) = HeaderValue::from_str(&cookie) {
                    resp.headers_mut().append(header::SET_COOKIE, v);
                }
            }
            (lang, resp)
        }
        None if matches!(*req.method(), Method::GET | Method::HEAD) => (browser, Redirect::to("/admin/login").into_response()),
        None => (browser, (StatusCode::UNAUTHORIZED, "没有登录或登录已过期，请重新登录后再提交。").into_response()),
    }
}

/// The harness's own public addresses as a route of the system may claim them, kept at `/_hc/…` besides: the
/// address the request means there (`/_hc/api/v1/content/x` is `/api/v1/content/x`), when it is one of them.
pub fn harness_alias(uri: &axum::http::Uri) -> Option<axum::http::Uri> {
    let rest = uri.path().strip_prefix("/_hc")?;
    let ours = rest == "/api/v1" || ["/api/v1/", "/account/", "/uploads/"].iter().any(|p| rest.starts_with(p));
    let to = match uri.query() {
        Some(q) => format!("{rest}?{q}"),
        None => rest.to_string(),
    };
    ours.then(|| to.parse().ok()).flatten()
}

/// A request that came in at `/_hc/…` (`harness_alias`): the harness's own, whatever a route claims.
#[derive(Clone, Copy)]
struct Aliased;

/// The route of the request's system that claims an address the harness answers too (one its router matched),
/// with what its pattern took. Never one of the harness's own (`appdata::reserved`), nor an address asked at
/// `/_hc/…`, nor where a ChatGPT sign-in of the admin's comes back.
fn claimed(app: &Shared, req: &Request) -> impl std::future::Future<Output = Result<Option<Claim>, Busy>> + Send + 'static {
    let path = req.uri().path();
    let skip = req.extensions().get::<axum::extract::MatchedPath>().is_none() || req.extensions().get::<Aliased>().is_some() || crate::appdata::reserved(path) || path == crate::chatgpt::CALLBACK;
    // On an 端's own address the route is matched as its front end asked it, as `site::serve` does.
    let (asked, query) = asked(req);
    let (sys, method) = (Sys::of(app, req.extensions()), req.method().as_str().to_string());
    async move {
        if skip {
            return Ok(None);
        }
        route_of(sys, method, asked, query).await
    }
}

/// A function a route names, with what the route's pattern took.
type Claim = (String, serde_json::Map<String, serde_json::Value>);

/// The path and the query a request is matched to a route by: on an 端's own address, as its front end asked them
/// (`address::Moved`).
pub(crate) fn asked(req: &Request) -> (String, Option<String>) {
    match req.extensions().get::<address::Moved>() {
        Some(m) => {
            let sent = m.0.split('#').next().unwrap_or("/");
            let (path, query) = sent.split_once('?').map_or((sent, None), |(p, q)| (p, Some(q.to_string())));
            (path.to_string(), query)
        }
        None => (req.uri().path().to_string(), req.uri().query().map(String::from)),
    }
}

/// The function a route of `sys` names for `method` on `path` (with `query`, for Engine.IO's requests: `appdata::find_asked`):
/// from the routes held in memory while they are fresh, else read again (`reading`). The request is the system's
/// own, so it waits for them rather than go by routes a publish may have changed, unless the system is too busy.
pub(crate) async fn route_of(sys: std::sync::Arc<crate::System>, method: String, path: String, query: Option<String>) -> Result<Option<Claim>, Busy> {
    let find = move |routes: &[crate::appdata::Route]| crate::appdata::find_asked(routes, &method, &path, query.as_deref()).map(|(r, p)| (crate::appdata::func_path(r), p));
    if let Some(found) = crate::cache::at_once(|| find(&sys.routes_now())) {
        return Ok(found);
    }
    reading(sys, move |s, conn| find(&s.routes(conn))).await
}

/// A system holds its share of the server's threads already (`reading`): what its request is answered.
pub(crate) struct Busy;

impl IntoResponse for Busy {
    fn into_response(self) -> Response {
        crate::api::error_response(StatusCode::SERVICE_UNAVAILABLE, crate::calls::BUSY.into())
    }
}

/// `f` with a reader of `sys`, off the async threads: one free now, else one waited for while the system holds no
/// more than its share of the server's threads (`calls::Room`). Past that, `Busy`: a system whose readers are all
/// held for long would otherwise take every thread with requests waiting for them, and every other system's
/// requests would wait behind them.
pub(crate) async fn reading<T: Send + 'static>(sys: std::sync::Arc<crate::System>, f: impl FnOnce(&crate::System, &crate::Read) -> T + Send + 'static) -> Result<T, Busy> {
    let busy = |_| Busy;
    let s = sys.clone();
    let now = tokio::task::spawn_blocking(move || match s.read_now() {
        Some(conn) => Ok(f(&s, &conn)),
        None => Err(f),
    });
    let f = match now.await.map_err(busy)? {
        Ok(done) => return Ok(done),
        Err(f) => f,
    };
    let room = crate::calls::Room::take(&sys).ok_or(Busy)?;
    tokio::task::spawn_blocking(move || {
        let _room = room;
        f(&sys, &sys.read())
    })
    .await
    .map_err(busy)
}

/// The cookie that keeps which system the back office shows.
pub const SYSTEM_COOKIE: &str = "hc_system";

/// The system an address of the back office names: `?system=<name>`.
pub fn system_named(query: Option<&str>) -> Option<String> {
    // A system's name is letters, digits and `-`: nothing in it is encoded.
    query?.split('&').find_map(|kv| kv.strip_prefix("system=")).map(str::to_string).filter(|v| !v.is_empty())
}

/// Whether a page of the back office is one an account with surfaces of its own may open. A short list: their
/// surfaces in the workbench, the content those use, publishing, the chat, and their own account. An admin has
/// besides what their surfaces are built and run with: each surface's basics and people, new kinds of content,
/// the tools page, the timers and the operations of their surfaces, and the editors they manage. Everything else
/// in the back office is the whole environment's.
fn scoped_page(sys: &crate::System, user: &session::AdminUser, method: &Method, path: &str) -> bool {
    let conn = sys.read();
    let Some(reach) = crate::reach::Reach::of(&conn, &user.actor()) else { return true };
    let get = matches!(*method, Method::GET | Method::HEAD);
    let builds = reach.builds();
    let rest: Vec<&str> = path.strip_prefix("/admin").unwrap_or_default().trim_matches('/').split('/').collect();
    match rest.as_slice() {
        [""] => get,
        ["prefs" | "logout" | "restore"] => !get,
        ["publish"] | ["releases"] => true,
        ["publish", "schedule"] | ["publish", "schedule", _, "cancel"] => !get,
        ["chat", ..] => true,
        // Taking a change back, or doing it again: each is checked against their reach (`canvas::take_back`).
        ["hand", _, "undo" | "redo"] => !get,
        ["requests", _, "approve" | "decline"] => !get,
        ["settings"] => get,
        ["settings", "password" | "appearance"] => !get,
        ["c", name] | ["c", name, "new" | "export.csv" | "import"] => reach.collection(name),
        ["v", name] => reach.view(&conn, name),
        ["r", id, ..] => id.parse().is_ok_and(|id| reach.record(&conn, id)),
        // The system's own data is the system's, an editor's to change too (`app_rows` checks they reach it).
        ["d", ..] => true,
        // From here on, an admin's. A surface of theirs has its People page; whom it shows them is the page's to
        // keep (`people::Desk`).
        _ if !builds => false,
        ["e", end, "people", ..] => !end.is_empty() && reach.end(end),
        // The site's people, when the site is one of theirs.
        ["people", ..] => reach.end(""),
        // A surface's assistant is set by an admin who has that surface (`assistant::desk` says so again).
        ["e", end, "assistant"] => !end.is_empty() && reach.end(end),
        ["assistant"] => reach.end(""),
        ["e", end, "basics"] => get && !end.is_empty() && reach.owns(end),
        ["basics"] => get && reach.owns(""),
        ["c", name, "field" | "about"] => !get && reach.collection(name),
        ["new", "content"] | ["env", "fit"] | ["tools"] => get,
        // What these change is checked where it is changed, by the tool each of them calls (`tools::scoped`).
        ["env", "end" | "wrap" | "collection"] | ["tools", _] => !get,
        // A project's zip coming in in parts, before it is wrapped (`env/wrap`): only bytes, theirs alone.
        ["env", "uploads"] => !get,
        ["env", "uploads", _] => true,
        // The pages cut themselves down to their surfaces (`ops::may`, `admin::timers`).
        ["timers"] | ["ops"] | ["ops", "data"] | ["env", "routine", _] => get,
        // The editors within their reach (`settings::manages`).
        ["settings", "admins"] | ["settings", "admins", _, "reset" | "delete" | "ends"] => !get,
        _ => false,
    }
}

/// The front door, around everything. Reads where the admin lives, routes by Host in separate mode
/// (`address::route`), hands the `Address` to the handlers, and sets the headers every response gets: the admin
/// CSP on `/admin` pages, HSTS on https.
pub async fn security_headers(State(app): State<Shared>, mut req: Request, next: Next) -> Response {
    let a = app.clone();
    let path = req.uri().path().to_string();
    // The shield, before anything is read for the request: what it refuses costs no thread and no query, whatever
    // host or path it names. (It is told whether a system's route answers the address, from what the systems hold
    // in memory: `routed`.)
    let began = std::time::Instant::now();
    let peer = req.extensions().get::<axum::extract::ConnectInfo<SocketAddr>>().map(|c| c.0);
    let client = client_key(req.headers(), peer, trust_proxy());
    // Which surface's own address this is, for the handlers that hold only the headers (`members::sent_from`):
    // the door's word alone, so one a client sent is dropped here.
    members::at_surface(req.headers_mut(), None);
    let host = req.headers().get(header::HOST).and_then(|h| h.to_str().ok()).map(str::to_string).or_else(|| req.uri().authority().map(|a| a.to_string())).unwrap_or_default();
    let (routed, named) = routed(&app, req.method(), &path, req.uri().query()).await;
    let named = named && crate::shield::probing(&path) && own(&app, req.method(), &path, req.uri().query(), &host, members::sent_from(req.headers())).await;
    // A call to the key API is looked up first: one without a valid key is any other call to the shield.
    // ponytail: a valid key is looked up twice, here and by its handler; hand the actor on if that ever shows.
    let unkeyed = crate::shield::Shield::keyed(req.method().as_str(), &path) && crate::api::actor(&app, req.headers()).await.is_err();
    if let Some((stopped, record)) = shielded(&app, &req, &client, (routed, unkeyed, named)) {
        if let Some((client, kind, path, ua)) = record {
            noted(app.clone(), client, kind, path, ua).await;
        }
        app.ops.record(&path, stopped.status().as_u16(), 0, began.elapsed(), std::time::Instant::now());
        let bare = Address { admin: None, here: app.origin.clone(), shared: None };
        return headers(&app, &bare, &path, stopped);
    }
    if let Some(to) = harness_alias(req.uri()) {
        *req.uri_mut() = to;
        req.extensions_mut().insert(Aliased);
    }
    let path = req.uri().path().to_string();
    let (method, query) = (req.method().clone(), req.uri().query().map(str::to_string));
    let p = path.clone();
    let sent = members::sent_from(req.headers());
    // A request to the site's own host is decided here, from what is in memory, while that is fresh; anything else,
    // and anything that would have to be read, off the async threads.
    let own_host = host.is_empty() || address::host_key(&host) == address::host_key(&app.origin);
    let door = move || {
        let plan = address::plan(&a, &host, &method, &p, query.as_deref());
        let sys = address::system_for(&a, &plan, &method, &p, query.as_deref(), &sent);
        let admin = a.admin_address();
        // Asked only of a request that stays, and not on the admin's host: one on an 端's own host (another system's,
        // maybe) or the admin's reads the site nothing.
        let elsewhere = !matches!(plan, address::Plan::Stay) || admin.as_deref().is_some_and(|ad| address::host_key(ad) == address::host_key(&host));
        let language = (!elsewhere).then(|| address::language_origin(&a, &host)).flatten();
        (admin, crate::ends::on_subdomains(&a), plan, crate::serve::ours(&a, &host), language, sys)
    };
    let decided = match own_host.then(|| crate::cache::at_once(&door)).flatten() {
        Some(decided) => decided,
        None => tokio::task::spawn_blocking(door).await.unwrap_or_else(|_| (None, false, address::Plan::Stay, true, None, app.site())),
    };
    let (admin, on, plan, ours, language, sys) = decided;
    req.extensions_mut().insert(Sys(sys));
    let bare = || Address { admin: None, here: app.origin.clone(), shared: None };
    // A name that is not this environment's was pointed here by someone else: nothing is answered under it.
    if !ours {
        return headers(&app, &bare(), &path, (StatusCode::MISDIRECTED_REQUEST, "这个网址不是这个站点的。\nThis address is not served here.").into_response());
    }
    match plan {
        address::Plan::Stay => {}
        address::Plan::Redirect(to) => return headers(&app, &bare(), &path, (StatusCode::TEMPORARY_REDIRECT, [(header::LOCATION, to)]).into_response()),
        address::Plan::Missing => return headers(&app, &bare(), &path, (StatusCode::NOT_FOUND, "这个网址上没有端。").into_response()),
        address::Plan::End { origin, path: moved } => {
            members::at_surface(req.headers_mut(), Some(&origin));
            req.extensions_mut().insert(address::EndHost(origin));
            if let Some(to) = moved.and_then(|to| to.parse::<axum::http::Uri>().ok()) {
                let from = req.uri().path_and_query().map_or("/", |p| p.as_str()).to_string();
                *req.uri_mut() = to;
                req.extensions_mut().insert(address::Moved(from));
            }
        }
    }
    let mut addr = match address::route(&app, admin, on, &req) {
        Ok(addr) => addr,
        Err(resp) => return headers(&app, &bare(), &path, *resp),
    };
    // On a language's own domain a form is posted from that domain, and a member's cookie is that domain's:
    // the site's host means nothing to a browser there.
    if let (Some(origin), false) = (language, req.extensions().get::<address::EndHost>().is_some()) {
        (addr.here, addr.shared) = (origin, None);
    }
    req.extensions_mut().insert(addr.clone());
    let resp = next.run(req).await;
    headers(&app, &addr, &path, resp)
}

fn headers(app: &App, addr: &Address, path: &str, mut resp: Response) -> Response {
    let h = resp.headers_mut();
    // Outside the back office these are defaults: a system's back end may answer with its own (`reply`).
    let admin = path == "/admin" || path.starts_with("/admin/");
    let put = |h: &mut HeaderMap, name: header::HeaderName, value: HeaderValue| {
        if admin || !h.contains_key(&name) {
            h.insert(name, value);
        }
    };
    put(h, header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    put(h, header::REFERRER_POLICY, HeaderValue::from_static("strict-origin-when-cross-origin"));
    // In separate mode the admin frames the live site from its own origin: there the CSP's frame-ancestors decides
    // (it names the admin), and X-Frame-Options, which can only say "same origin", is left out.
    let csp_frames = h.get(header::CONTENT_SECURITY_POLICY).is_some_and(|v| v.to_str().unwrap_or_default().contains("frame-ancestors"));
    if addr.admin.is_none() || !csp_frames {
        put(h, header::X_FRAME_OPTIONS, HeaderValue::from_static("SAMEORIGIN"));
    }
    put(h, header::HeaderName::from_static("permissions-policy"), HeaderValue::from_static("camera=(), microphone=(), geolocation=()"));
    if app.secure_cookies || addr.secure() {
        h.insert(header::STRICT_TRANSPORT_SECURITY, HeaderValue::from_static("max-age=31536000"));
    }
    // An admin page holds drafts, members and the session's form token: not for the browser's history after logout.
    if (path == "/admin" || path.starts_with("/admin/")) && !path.starts_with("/admin/static/") && !h.contains_key(header::CACHE_CONTROL) {
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    if path == "/admin" || path.starts_with("/admin/") {
        // separate: the live view frames the site's origin.
        let csp = match &addr.admin {
            Some(_) => HeaderValue::from_str(&ADMIN_CSP.replace("frame-src 'self';", &format!("frame-src 'self' {};", app.origin))).ok(),
            None => None,
        };
        h.insert(header::CONTENT_SECURITY_POLICY, csp.unwrap_or(HeaderValue::from_static(ADMIN_CSP)));
    }
    resp
}

/// Who is calling, for rate limiting: the peer address, or with `trust_proxy` the address the proxy in front
/// appended last to `X-Forwarded-For`: the last entry of the last such line (earlier entries, and earlier lines,
/// are whatever the client sent). Addresses are counted as `shield::key_of` says; what is no address is not
/// believed.
pub fn client_key(headers: &HeaderMap, peer: Option<SocketAddr>, trust_proxy: bool) -> String {
    visitor_ip(headers, peer, trust_proxy).map_or_else(|| "unknown".into(), crate::shield::key_of)
}

/// The visitor's address: the peer's, or, behind a reverse proxy, the one that proxy appended last.
pub fn visitor_ip(headers: &HeaderMap, peer: Option<SocketAddr>, trust_proxy: bool) -> Option<std::net::IpAddr> {
    let forwarded = || headers.get_all("x-forwarded-for").iter().next_back()?.to_str().ok()?.rsplit(',').next()?.trim().parse::<std::net::IpAddr>().ok();
    // The server listens on loopback only, so a loopback peer is the reverse proxy in front: the address it appended
    // last is the visitor. Without this every visitor would share one rate-limit key.
    let via_local_proxy = peer.is_some_and(|p| p.ip().to_canonical().is_loopback());
    match (trust_proxy || via_local_proxy, forwarded()) {
        (true, Some(ip)) => Some(ip),
        _ => peer.map(|a| a.ip()),
    }
}

fn page(status: StatusCode, name: &str, ctx: serde_json::Value) -> Response {
    match render::admin_page(name, ctx) {
        Ok(html) => (status, Html(html)).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e).into_response(),
    }
}

async fn css() -> Response {
    // Pages link it with `?v=<content hash>`, so it can be cached for good.
    let headers = [(header::CONTENT_TYPE, "text/css; charset=utf-8"), (header::CACHE_CONTROL, "public, max-age=31536000, immutable")];
    (headers, render::ADMIN_CSS).into_response()
}

async fn js() -> Response {
    let headers = [(header::CONTENT_TYPE, "text/javascript; charset=utf-8"), (header::CACHE_CONTROL, "public, max-age=31536000, immutable")];
    (headers, render::ADMIN_JS).into_response()
}

async fn logo() -> Response {
    ([(header::CONTENT_TYPE, "image/svg+xml"), (header::CACHE_CONTROL, "public, max-age=86400")], LOGO_SVG).into_response()
}

async fn login_page(State(app): State<Shared>, uri: axum::http::Uri, headers: HeaderMap) -> Response {
    let picked = crate::i18n::from_query(uri.query());
    let lang = crate::i18n::for_visitor(&headers, uri.query());
    let name = app.name(&app.site().read(), false);
    let resp = page(StatusCode::OK, "login.html", json!({ "site_name": name, "lang": lang.code(), "html_lang": lang.html() }));
    match picked {
        Some(l) => ([(header::SET_COOKIE, crate::i18n::remember(l))], resp).into_response(),
        None => resp,
    }
}

#[derive(Deserialize)]
struct LoginForm {
    #[serde(default)]
    email: String,
    #[serde(default)]
    password: String,
}

async fn login(State(app): State<Shared>, Extension(addr): Extension<Address>, peer: Option<Extension<ConnectInfo<SocketAddr>>>, headers: HeaderMap, Form(f): Form<LoginForm>) -> Response {
    let client = client_key(&headers, peer.map(|Extension(ConnectInfo(a))| a), trust_proxy());
    let (who, ua) = (client.clone(), headers.get(header::USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string());
    let lang = crate::i18n::for_visitor(&headers, None);
    // The token this browser was left the last time it logged in, if it was here before.
    let device = session::cookie_value(&headers, session::DEVICE_COOKIE);
    // No admin has an address without an @: answered at once, no password checked.
    if !f.email.contains('@') {
        return page(StatusCode::UNAUTHORIZED, "login.html", json!({ "site_name": app.name(&app.site().read(), false), "error": session::BAD_LOGIN, "lang": lang.code(), "html_lang": lang.html() }));
    }
    let (a, email, shown) = (app.clone(), f.email.clone(), device.clone());
    let begun = crate::auth::begin(move || session::login_begin_known(&a.ledger().conn(), &email, &client, shown.as_deref())).await;
    let done = match begun {
        Err(e) => Err(e),
        Ok(attempt) => {
            // An email many addresses are guessing at: this attempt waits its turn, holding no lock and no thread.
            tokio::time::sleep(attempt.wait).await;
            // Argon2 runs between the two short database steps, never under the lock, and only a few at a time.
            // A browser the account is known by has a line of its own: not behind a flood's passwords.
            let line: &std::sync::Arc<tokio::sync::Semaphore> = if attempt.known { &crate::auth::HASHING_KNOWN } else { &crate::auth::HASHING };
            let permit = line.clone().acquire_owned().await;
            let a = app.clone();
            tokio::task::spawn_blocking(move || {
                let _permit = permit;
                let ok = crate::auth::verify_password(attempt.found.as_ref().map_or(session::dummy_hash(), |x| x.1.as_str()), &f.password);
                // Logged in: the browser is left a token to be known by, in the same commit.
                session::signed_in(&a.ledger().conn(), &f.email, attempt, ok, lang.code(), device.as_deref())
            })
            .await
            .unwrap_or_else(|e| Err(format!("服务器内部错误：{e}")))
        }
    };
    match done {
        Ok((token, left)) => {
            // Host-only (no Domain): in separate mode the cookie stays on the admin's host.
            let cookie = session::session_cookie(&token, addr.secure());
            let mut resp = ([(header::SET_COOKIE, cookie)], Redirect::to("/admin")).into_response();
            if let Some(Ok(cookie)) = left.map(|token| session::device_cookie(&token, addr.secure()).parse()) {
                resp.headers_mut().append(header::SET_COOKIE, cookie);
            }
            resp
        }
        Err(e) => {
            // A password that was wrong, or one try too many: on record with the address it came from, beside
            // what the shield stopped (once a minute for an address, like those).
            if matches!(e.as_str(), session::BAD_LOGIN | session::LOCKED) && app.shield.may_log(&who, "login", std::time::Instant::now()) {
                noted(app.clone(), who, "login", "/admin/login".into(), ua).await;
            }
            let status = match e.as_str() {
                session::LOCKED | crate::auth::BUSY | crate::auth::CROWDED => StatusCode::TOO_MANY_REQUESTS,
                session::BAD_LOGIN => StatusCode::UNAUTHORIZED,
                _ => StatusCode::INTERNAL_SERVER_ERROR,
            };
            page(status, "login.html", json!({ "site_name": app.name(&app.site().read(), false), "error": e, "lang": lang.code(), "html_lang": lang.html() }))
        }
    }
}

#[derive(Deserialize)]
struct CsrfForm {
    #[serde(default)]
    csrf: String,
}

async fn logout(State(app): State<Shared>, Extension(user): Extension<AdminUser>, Extension(addr): Extension<Address>, Form(f): Form<CsrfForm>) -> Response {
    if let Err(s) = session::check_csrf(&user, &f.csrf) {
        return (s, "表单已失效，请刷新页面后再试。").into_response();
    }
    crate::chat::reset(&app, &user.token_hash);
    let a = app.clone();
    let _ = tokio::task::spawn_blocking(move || session::logout(&a.ledger().conn(), &user.token_hash)).await;
    ([(header::SET_COOKIE, session::clear_cookie(addr.secure()))], Redirect::to("/admin/login")).into_response()
}
