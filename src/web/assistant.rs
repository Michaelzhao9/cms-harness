//! A surface's assistant over HTTP, in two places that share nothing but the surface's name.
//!
//! For a member, from the surface's own page: `/api/v1/assistant…` (the conversation, saying something with
//! files, the event stream, approving or declining what waits, stopping, starting over, and their own WeChat).
//! Whose assistant it is follows from where the request was sent and whose session it carries, as with the
//! members API (`members::sent_from`): 404 when that surface has no assistant, 401 without a member of it. The
//! kernel draws nothing there: the surface's page makes its own chat bar from these answers.
//!
//! For an admin, in the back office: the surface's AI 助理 page in its 配置 folder (`/admin/e/<surface>/assistant`,
//! the site's at `/admin/assistant`): the model's address, key and name, and nothing else. The key is typed there
//! and nowhere else, and is never shown again.

use super::content::{self, blocking, shell, Out};
use super::members::{sent_from, session_token};
use super::session::AdminUser;
use crate::assistant::{self, Who};
use crate::chat::Attachment;
use super::Sys;
use crate::Shared;
use std::sync::Arc;
use axum::extract::{Path, Query, Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use serde_json::{json, Value};
use std::time::Duration;

/// How long one answer of the event stream waits for news.
const LONGEST_WAIT: u64 = 25;
/// What a browser waits before asking the event stream again, in milliseconds.
const RETRY_MS: u64 = 300;

fn refuse(status: StatusCode, why: &str) -> Response {
    (status, [(header::CACHE_CONTROL, "no-store")], Json(json!({ "ok": false, "error": why }))).into_response()
}

fn fine(v: Value) -> Response {
    ([(header::CACHE_CONTROL, "no-store")], Json(v)).into_response()
}

/// Who is asking and of which surface's assistant; or the refusal. The surface is the one the page that sent the
/// request is in (a client that names no page: the one its account belongs to); the member is the session's
/// account as that surface takes accounts.
fn asking(sys: &Arc<crate::System>, headers: &HeaderMap, ip: &str) -> Result<Who, (StatusCode, &'static str)> {
    const NONE: (StatusCode, &str) = (StatusCode::NOT_FOUND, "这里没有打开 AI 助理。");
    let conn = sys.read();
    if !crate::members::login_enabled(&conn, false) {
        return Err(NONE);
    }
    let at = sent_from(headers);
    let member = session_token(headers).and_then(|t| crate::members::at(&conn, &t, &at));
    let surface = match (at.is_empty(), &member) {
        (true, Some(m)) => m.surface.clone(),
        _ => crate::ends::of(&crate::ends::load(&conn, false), at.trim_start_matches('/')).map(|e| e.name.clone()).unwrap_or_default(),
    };
    if !assistant::on(&conn, &surface) {
        return Err(NONE);
    }
    let member = member.ok_or((StatusCode::UNAUTHORIZED, crate::members::NOT_LOGGED_IN))?;
    Ok(Who::in_browser(sys.clone(), &surface, member.id, ip))
}

type Seen = Option<Extension<super::Visitor>>;

/// The member asking about their own WeChat: only system `site`'s for now.
// ponytail: members' WeChat connections are kept in system `site`; each system's with task 6 of the systems plan.
async fn weixin_who(sys: &Arc<crate::System>, headers: &HeaderMap, visitor: Seen) -> Result<Who, Box<Response>> {
    if sys.name != crate::systems::SITE {
        return Err(Box::new(refuse(StatusCode::NOT_FOUND, "这里还不能连微信。")));
    }
    who(sys, headers, visitor).await
}

async fn who(sys: &Arc<crate::System>, headers: &HeaderMap, visitor: Seen) -> Result<Who, Box<Response>> {
    let (a, h, ip) = (sys.clone(), headers.clone(), visitor.map(|Extension(v)| v.0).unwrap_or_default());
    match tokio::task::spawn_blocking(move || asking(&a, &h, &ip)).await {
        Ok(Ok(who)) => Ok(who),
        Ok(Err((status, why))) => Err(Box::new(refuse(status, why))),
        Err(e) => Err(Box::new(refuse(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()))),
    }
}

/// Everything the member's page shows: the conversation, and where their WeChat stands.
fn seen(app: &Shared, who: &Who) -> Value {
    let mut v = assistant::view(app, &who.key);
    v["weixin"] = assistant::weixin::state(app, who.member);
    v
}

/// `GET /api/v1/assistant`: `{ on, id, busy, messages, streaming, error, pending, weixin }`.
pub async fn state(State(app): State<Shared>, Extension(Sys(sys)): Extension<Sys>, visitor: Seen, headers: HeaderMap) -> Response {
    match who(&sys, &headers, visitor).await {
        Ok(who) => fine(tokio::task::spawn_blocking(move || seen(&app, &who)).await.unwrap_or(Value::Null)),
        Err(refused) => *refused,
    }
}

/// `POST /api/v1/assistant/say`: what the member says, as a form with `text` and any files (multipart), or as
/// JSON `{ "text": "…" }`. Starts a turn; its progress is read from the state or the event stream.
pub async fn say(State(app): State<Shared>, Extension(Sys(sys)): Extension<Sys>, visitor: Seen, headers: HeaderMap, req: Request) -> Response {
    let who = match who(&sys, &headers, visitor).await {
        Ok(who) => who,
        Err(refused) => return *refused,
    };
    let json = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).is_some_and(|v| v.starts_with("application/json"));
    let (text, files) = if json {
        let Ok(bytes) = axum::body::to_bytes(req.into_body(), 1 << 20).await else { return refuse(StatusCode::PAYLOAD_TOO_LARGE, "这条消息太长了。") };
        (serde_json::from_slice::<Value>(&bytes).ok().and_then(|v| v["text"].as_str().map(String::from)).unwrap_or_default(), vec![])
    } else {
        match content::read_posted(req).await {
            Ok(posted) => (posted.one("text").to_string(), posted.files.into_iter().map(|(_, filename, bytes)| Attachment { filename, bytes }).collect()),
            Err(o) => return o.into_response(),
        }
    };
    // Reading what was attached takes a moment: not on the threads that answer requests.
    match tokio::task::spawn_blocking(move || assistant::say(&app, &who, &text, files)).await.unwrap_or_else(|e| Err(e.to_string())) {
        Ok(()) => fine(json!({ "ok": true })),
        Err(e) if e.contains("歇一会儿") => refuse(StatusCode::TOO_MANY_REQUESTS, &e),
        Err(e) => refuse(StatusCode::BAD_REQUEST, &e),
    }
}

/// `POST /api/v1/assistant/approve/<id>` and `…/decline/<id>`: the member's own word about the change that waits.
/// Their session is the approval: nothing else is.
pub async fn decide(State(app): State<Shared>, Extension(Sys(sys)): Extension<Sys>, visitor: Seen, headers: HeaderMap, Path((what, id)): Path<(String, String)>) -> Response {
    let who = match who(&sys, &headers, visitor).await {
        Ok(who) => who,
        Err(refused) => return *refused,
    };
    let done = match what.as_str() {
        "approve" => assistant::approve(&app, &who, &id),
        "decline" => assistant::decline(&app, &who, &id),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    match done {
        Ok(()) => fine(json!({ "ok": true })),
        Err(e) => refuse(StatusCode::CONFLICT, &e),
    }
}

/// `POST /api/v1/assistant/stop` and `…/new`: stop the turn under way; start the conversation over.
pub async fn act(State(app): State<Shared>, Extension(Sys(sys)): Extension<Sys>, visitor: Seen, headers: HeaderMap, Path(what): Path<String>) -> Response {
    let who = match who(&sys, &headers, visitor).await {
        Ok(who) => who,
        Err(refused) => return *refused,
    };
    match what.as_str() {
        "stop" => fine(json!({ "ok": true, "stopped": assistant::stop(&app, &who.key) })),
        "new" => {
            app.assistant.reset(&who.key);
            fine(json!({ "ok": true }))
        }
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

/// `GET /api/v1/assistant/events`: the state again whenever it changes, as server-sent events (each event's data
/// is what `GET /api/v1/assistant` answers): words as they come (`streaming`), each read (`messages`), a change
/// that waits (`pending`), the end (`busy` false). It ends when the member is no longer that surface's.
pub async fn events(State(app): State<Shared>, Extension(Sys(sys)): Extension<Sys>, visitor: Seen, headers: HeaderMap, Query(q): Query<Vec<(String, String)>>) -> Response {
    use axum::response::sse::{Event, KeepAlive, Sse};
    let who = match who(&sys, &headers, visitor).await {
        Ok(who) => who,
        Err(refused) => return *refused,
    };
    let parse = |s: &str| s.split_once('-').and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?)));
    let since = q.iter().find(|(k, _)| k == "since").map(|(_, v)| v.as_str());
    let had: Option<(u64, u64)> = headers.get("last-event-id").and_then(|v| v.to_str().ok()).or(since).and_then(parse);
    let stream = futures_util::stream::unfold((app, who, had), |(app, who, had)| async move {
        loop {
            if let Some(had) = had {
                app.assistant.wait_change(&who.key, had, Duration::from_secs(LONGEST_WAIT)).await;
            }
            let (id, rev, _) = app.assistant.version(&who.key);
            if had == Some((id, rev)) {
                continue;
            }
            let (a, w) = (app.clone(), who.clone());
            // Whoever was turned off or moved since reads nothing more.
            let view = tokio::task::spawn_blocking(move || crate::members::by_id(&w.sys.read(), w.member).map(|_| seen(&a, &w))).await.ok().flatten()?;
            // Their own surface, checked where the conversation is named: the key holds it.
            let event = Event::default().id(format!("{id}-{rev}")).retry(Duration::from_millis(RETRY_MS)).data(view.to_string());
            // A model streams a few characters at a time and each event carries the state whole: what arrives
            // within a tenth of a second goes out with the next one.
            // ponytail: the whole state each time; send only what changed if conversations get long enough to matter.
            tokio::time::sleep(Duration::from_millis(100)).await;
            return Some((Ok::<_, std::convert::Infallible>(event), (app, who, Some((id, rev)))));
        }
    });
    let mut resp = Sse::new(stream).keep_alive(KeepAlive::default()).into_response();
    resp.headers_mut().insert(header::CACHE_CONTROL, axum::http::HeaderValue::from_static("no-store"));
    resp.headers_mut().insert("x-accel-buffering", axum::http::HeaderValue::from_static("no"));
    resp
}

/// `GET /api/v1/assistant/weixin`: where the member's own WeChat stands.
pub async fn weixin_state(State(app): State<Shared>, Extension(Sys(sys)): Extension<Sys>, visitor: Seen, headers: HeaderMap) -> Response {
    match weixin_who(&sys, &headers, visitor).await {
        Ok(who) => fine(tokio::task::spawn_blocking(move || assistant::weixin::state(&app, who.member)).await.unwrap_or(Value::Null)),
        Err(refused) => *refused,
    }
}

/// `POST /api/v1/assistant/weixin`: starts connecting the member's WeChat and answers what to draw as a QR code
/// (`qr`, and the same drawn plainly as `svg`). With `{ "digits": "…" }` it passes on the digits their phone shows
/// to the sign-in under way.
pub async fn weixin_start(State(app): State<Shared>, Extension(Sys(sys)): Extension<Sys>, visitor: Seen, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let who = match weixin_who(&sys, &headers, visitor).await {
        Ok(who) => who,
        Err(refused) => return *refused,
    };
    let digits = serde_json::from_slice::<Value>(&body).ok().and_then(|v| v["digits"].as_str().map(|d| d.trim().to_string())).filter(|d| !d.is_empty());
    match digits {
        Some(d) => {
            if !assistant::weixin::digits(&app, who.member, d) {
                return refuse(StatusCode::CONFLICT, "现在没有在连接微信，请重新开始。");
            }
        }
        None => {
            if let Err(e) = assistant::weixin::begin(&app, who.member).await {
                return refuse(StatusCode::BAD_GATEWAY, &e);
            }
        }
    }
    fine(tokio::task::spawn_blocking(move || assistant::weixin::state(&app, who.member)).await.unwrap_or(Value::Null))
}

/// `DELETE /api/v1/assistant/weixin`: disconnects it, and puts away a sign-in under way.
pub async fn weixin_end(State(app): State<Shared>, Extension(Sys(sys)): Extension<Sys>, visitor: Seen, headers: HeaderMap) -> Response {
    match weixin_who(&sys, &headers, visitor).await {
        Ok(who) => fine(json!({ "ok": true, "disconnected": tokio::task::spawn_blocking(move || assistant::weixin::disconnect(&app, who.member)).await.unwrap_or(false) })),
        Err(refused) => *refused,
    }
}

// ---------- the back office's page ----------

const NOT_PUBLIC: &str = "接口地址要是 https:// 开头、在公网上的地址。";

/// Whether an address is a public one: https, and every address its name has is on the internet (not this machine,
/// not a private, shared or link-local network).
// ponytail: checked when saved, not at every model call: a name that later answers with a private address is not
// caught (the turns' requests go to it, and only the model's reply comes back, to a member). Pin the checked address
// in the model's client (`reqwest::ClientBuilder::resolve`) if that is ever a concern.
async fn public_only(base_url: &str) -> Result<(), String> {
    use std::net::IpAddr;
    fn public(ip: IpAddr) -> bool {
        match ip {
            IpAddr::V4(v) => {
                let o = v.octets();
                !(v.is_loopback() || v.is_private() || v.is_link_local() || v.is_unspecified() || v.is_broadcast() || v.is_documentation() || o[0] == 0 || (o[0] == 100 && (o[1] & 0xc0) == 64))
            }
            IpAddr::V6(v) => {
                let seg = v.segments();
                let s = seg[0];
                // NAT64 and 6to4 carry an IPv4 address inside: refused rather than unpacked.
                let wrapped = (s == 0x64 && seg[1] == 0xff9b) || s == 0x2002 || (seg[..6].iter().all(|x| *x == 0) && !v.is_loopback() && !v.is_unspecified());
                !(v.is_loopback() || v.is_unspecified() || wrapped || (s & 0xfe00) == 0xfc00 || (s & 0xffc0) == 0xfe80) && v.to_ipv4_mapped().is_none_or(|m| public(IpAddr::V4(m)))
            }
        }
    }
    let url = reqwest::Url::parse(base_url).map_err(|_| NOT_PUBLIC.to_string())?;
    let host = url.host_str().filter(|_| url.scheme() == "https").ok_or(NOT_PUBLIC)?.trim_start_matches('[').trim_end_matches(']').trim_end_matches('.').to_lowercase();
    let found: Vec<std::net::SocketAddr> = tokio::net::lookup_host((host.as_str(), url.port_or_known_default().unwrap_or(443))).await.map_err(|_| format!("找不到 {host} 这个地址：请检查接口地址。"))?.collect();
    if found.is_empty() || found.iter().any(|a| !public(a.ip())) {
        return Err(NOT_PUBLIC.into());
    }
    Ok(())
}

const NO_PAGE: &str = "没有这个页面。";

/// Where the page is: the site's at `/admin/assistant`, a surface's under its name.
fn here(end: &str) -> String {
    if end.is_empty() { "/admin/assistant".to_string() } else { format!("/admin/e/{end}/assistant") }
}

/// The surface as the admin lists it, when this admin may set its assistant: an admin (not an editor) whose
/// surfaces include it. Any other asking, and a surface that is not there, get the same answer: no such page.
fn desk(app: &super::Office, user: &AdminUser, end: &str) -> Option<Value> {
    if user.role != "builder" || user.ends.as_ref().is_some_and(|mine| !mine.iter().any(|m| m == end)) {
        return None;
    }
    let conn = app.sys.conn();
    super::admin::ends_of(&conn, &app.name(&conn, true), &|n| format!("/{n}/")).into_iter().find(|e| e["name"] == end && e["status"] != "deleting")
}

/// What was typed into the form, to show it again when it is refused: never the key.
#[derive(Default)]
struct Typed {
    base_url: String,
    model: String,
}

fn page(app: &super::Office, user: &AdminUser, end: &str, error: Option<String>, typed: Option<Typed>, saved: &str) -> Result<Out, Out> {
    let Some(found) = desk(app, user, end) else { return Err(Out::Fail(StatusCode::NOT_FOUND, NO_PAGE.into())) };
    let (now, ready) = {
        let conn = app.sys.conn();
        (assistant::saved(&conn, end), assistant::tools::ready(&conn, end, crate::site::Mode::Live))
    };
    let (usable, out) = (ready["usable"].as_u64().unwrap_or(0), ready["opted_out"].as_u64().unwrap_or(0));
    let presets: Vec<Value> = crate::llm::PRESETS
        .iter()
        .filter(|p| !p.base_url.is_empty() && matches!(p.provider, crate::llm::Provider::Anthropic | crate::llm::Provider::OpenAi))
        .map(|p| json!({ "name": p.name, "base_url": p.base_url }))
        .collect();
    let typed = typed.unwrap_or_else(|| now.as_ref().map_or_else(Typed::default, |s| Typed { base_url: s.base_url.clone(), model: s.model.clone() }));
    let ctx = json!({
        "end": end,
        "here": here(end),
        "of": if end.is_empty() { json!("网站") } else { found["title"].clone() },
        "on": now.is_some(),
        "key_set": now.as_ref().is_some_and(|s| s.api_key.is_some()),
        "base_url": typed.base_url,
        "model": typed.model,
        "presets": presets,
        "functions": match (usable, out) {
            (0, 0) => "这个端还没有函数".to_string(),
            (n, 0) => format!("助理能用 {n} 个函数"),
            (n, o) => format!("助理能用 {n} 个函数，{o} 个不让它用"),
        },
        "functions_ready": usable > 0,
        "pages": if ready["calls_api"] == true { "页面里接上了对话框" } else { "页面里还没有接对话框" },
        "pages_ready": ready["calls_api"] == true,
        "error": error,
        "saved": saved,
    });
    let status = if ctx["error"].is_null() { StatusCode::OK } else { StatusCode::BAD_REQUEST };
    Ok(Out::Page(status, "assistant.html", shell(app, user, &format!("ai:{end}"), ctx)))
}

type Asked = Query<std::collections::HashMap<String, String>>;

/// `GET /admin/e/<surface>/assistant`.
pub async fn show(app: super::Office, Extension(user): Extension<AdminUser>, Path(end): Path<String>, Query(q): Asked) -> Response {
    blocking(move || page(&app, &user, &end, None, None, q.get("saved").map_or("", String::as_str))).await
}

/// `GET /admin/assistant`: the site's.
pub async fn site_show(app: super::Office, Extension(user): Extension<AdminUser>, Query(q): Asked) -> Response {
    blocking(move || page(&app, &user, "", None, None, q.get("saved").map_or("", String::as_str))).await
}

/// `POST /admin/e/<surface>/assistant`: the three, checked with one small request before they are kept; all
/// three empty, or the button that says so, turns the assistant off.
pub async fn save(app: super::Office, Extension(user): Extension<AdminUser>, Path(end): Path<String>, req: Request) -> Response {
    saving(app, user, end, req).await
}

pub async fn site_save(app: super::Office, Extension(user): Extension<AdminUser>, req: Request) -> Response {
    saving(app, user, String::new(), req).await
}

async fn saving(app: super::Office, user: AdminUser, end: String, req: Request) -> Response {
    let posted = match content::checked(&user, req).await {
        Ok(p) => p,
        Err(o) => return o.into_response(),
    };
    let (base_url, model, key) = (posted.one("base_url").trim().to_string(), posted.one("model").trim().to_string(), posted.one("key").trim().to_string());
    let off = !posted.one("off").is_empty() || (base_url.is_empty() && model.is_empty() && key.is_empty());
    let typed = || Some(Typed { base_url: base_url.clone(), model: model.clone() });
    let (a, u, e, t) = (app.clone(), user.clone(), end.clone(), typed());
    let (b, m, k) = (base_url.clone(), model.clone(), key.clone());
    // What needs no request first: whether this admin has the page at all, and whether the three can be read.
    let drafted = tokio::task::spawn_blocking(move || {
        if desk(&a, &u, &e).is_none() {
            return Err(Out::Fail(StatusCode::NOT_FOUND, NO_PAGE.into()));
        }
        let conn = a.sys.conn();
        if off {
            return match assistant::turn_off(&conn, &e) {
                Ok(()) => Err(Out::Go(format!("{}?saved=off", here(&e)))),
                Err(why) => Err(content::internal(why)),
            };
        }
        let made = assistant::drafted(&conn, &e, &b, &m, Some(&k));
        drop(conn);
        made.map_err(|why| page(&a, &u, &e, Some(why), t, "").unwrap_or_else(|o| o))
    })
    .await;
    let settings = match drafted {
        Ok(Ok(settings)) => settings,
        Ok(Err(out)) => return out.into_response(),
        Err(e) => return content::internal(e.to_string()).into_response(),
    };
    // An admin who has only some surfaces is not one who sets the environment's own model: the address they give
    // is a public https one, so that this page is no way to ask the server's own network something and read the
    // answer. Whoever has the whole environment may point it anywhere, a model on this machine included.
    if user.ends.is_some() {
        if let Err(why) = public_only(&settings.base_url).await {
            let t = typed();
            return blocking(move || page(&app, &user, &end, Some(why), t, "")).await;
        }
    }
    // One small request with the three: what is wrong is said, and nothing is kept.
    let checked = assistant::check(&settings, &app.data_dir).await;
    let t = typed();
    blocking(move || match checked.and_then(|()| assistant::keep(&app.sys.conn(), &end, &settings)) {
        Ok(()) => Ok(Out::Go(format!("{}?saved=on", here(&end)))),
        Err(why) => page(&app, &user, &end, Some(why), t, ""),
    })
    .await
}
