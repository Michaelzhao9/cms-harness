//! Settings → chat apps: connecting a WeChat or Telegram account to the admin who is signed in, and taking a
//! connection away. Builders only. A token typed here goes to the server and into the connection's sealed row;
//! it is never put back into a page.

use super::content;
use super::session::AdminUser;
use crate::channels::link::{self, Kind};
use crate::channels::hooked::{self, Asked};
use crate::channels::{self, signin, telegram};
use crate::{App, Shared};
use axum::extract::{Path, Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::{Extension, Json};
use serde_json::{json, Value};
use std::collections::HashMap;

const SECTION: &str = "/admin/settings#s-channels";
/// What the Settings page shows of chat apps for `user`: every connection (whose it is, how it stands), the
/// pairing link of a Telegram bot of their own that nobody has paired with yet, and their sign-in under way.
pub fn section(app: &App, user: &AdminUser) -> Value {
    let ledger = app.ledger().read();
    let emails: HashMap<i64, String> = ledger
        .prepare("SELECT id, email FROM admins")
        .and_then(|mut q| q.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map(|rows| rows.flatten().collect()))
        .unwrap_or_default();
    let list: Vec<Value> = link::list(&ledger)
        .unwrap_or_default()
        .into_iter()
        // Their own, and for the top account everyone's: which chat apps another admin has connected, and how
        // they stand, is not a builder's to see.
        .filter(|c| c.admin_id == user.id || user.top)
        .map(|c| {
            let mine = c.admin_id == user.id;
            // Whose it is, by name, is for its own admin and the top account: who the other admins are is not a
            // builder's to learn here.
            // The link pairs whoever opens it with this admin's assistant: it is shown to that admin alone.
            let pairing = (mine && c.kind == Kind::Telegram && c.peer.is_empty() && c.state == "on")
                .then(|| c.secret())
                .flatten()
                .and_then(|s| Some(format!("https://t.me/{}?start={}", s["username"].as_str()?, s["pair"].as_str()?)))
                .map(|url| json!({ "svg": channels::qr_svg(&url).unwrap_or_default(), "url": url }));
            // Its address holds its key, and its code pairs: for the admin whose connection it is.
            let waiting = (mine && c.peer.is_empty() && c.state == "on").then(|| setup(app, &c)).flatten();
            json!({ "id": c.id, "kind": c.kind.as_str(), "title": c.kind.title(), "who": emails.get(&c.admin_id).filter(|_| mine || user.top), "mine": mine,
                "on": c.state == "on", "note": c.note, "last_at": c.last_at, "paired": !c.peer.is_empty(), "pairing": pairing, "setup": waiting })
        })
        .collect();
    let kinds: Vec<Value> = hooked::ALL.into_iter().filter_map(offered).collect();
    json!({ "list": list, "signing": signin::shown(app, &link::Owner::Admin(user.id)), "kinds": kinds })
}

/// A platform's steps, one a line, with the connection's address where it goes.
fn steps(kind: Kind, url: &str) -> Vec<String> {
    hooked::steps(kind).lines().map(|l| l.replace("{url}", url)).collect()
}

/// What the form that connects a platform shows: its name, what to do on its side and what to fill in. `None`
/// for a platform that asks for nothing (not written yet).
fn offered(kind: Kind) -> Option<Value> {
    let fields: Vec<Value> = hooked::fields(kind).iter().map(|f| json!({ "name": f.name, "label": f.label, "secret": f.secret, "optional": f.optional })).collect();
    // The address exists once the connection does.
    (!fields.is_empty()).then(|| json!({ "id": kind.as_str(), "title": kind.title(), "fields": fields, "steps": steps(kind, "（填好保存以后，这里会给出这个地址）") }))
}

/// What a connection that calls in still needs: its address given to the platform, and its code sent to the bot.
fn setup(app: &App, c: &link::Connection) -> Option<Value> {
    let secret = c.secret().filter(|_| hooked::is(c.kind))?;
    let url = hooked::address(&app.origin, c.id, &secret);
    Some(json!({ "url": url, "code": secret["pair"], "steps": steps(c.kind, &url) }))
}

/// What a chat's "connect" card shows now for the admin it was made for: the sign-in under way, the token field,
/// the pairing code, or that it is connected. `watch`: something is still expected to move by itself.
pub fn card(app: &App, admin: i64, kind: &str) -> Value {
    let mine = |k: Kind| link::list(&app.ledger().read()).unwrap_or_default().into_iter().rev().find(|c| c.admin_id == admin && c.kind == k);
    if kind == "weixin" {
        return match (signin::shown(app, &link::Owner::Admin(admin)), mine(Kind::Weixin)) {
            (Some(s), _) => json!({ "watch": s["waiting"], "signing": s }),
            (None, Some(c)) => json!({ "connected": c.state == "on", "note": c.note }),
            (None, None) => json!({ "over": true }),
        };
    }
    if let Some(k) = Kind::parse(kind).filter(|k| hooked::is(*k)) {
        return match mine(k) {
            None => json!({ "title": k.title(), "add": offered(k) }),
            Some(c) if c.state != "on" => json!({ "title": k.title(), "note": c.note }),
            Some(c) if !c.peer.is_empty() => json!({ "title": k.title(), "connected": true }),
            Some(c) => json!({ "title": k.title(), "watch": true, "setup": setup(app, &c) }),
        };
    }
    match mine(Kind::Telegram) {
        None => json!({ "form": true }),
        Some(c) if c.state != "on" => json!({ "note": c.note }),
        Some(c) if !c.peer.is_empty() => json!({ "connected": true }),
        Some(c) => {
            let url = c.secret().and_then(|s| Some(format!("https://t.me/{}?start={}", s["username"].as_str()?, s["pair"].as_str()?))).unwrap_or_default();
            json!({ "watch": true, "pairing": { "svg": channels::qr_svg(&url).unwrap_or_default(), "url": url } })
        }
    }
}

/// The answer for an admin who may not change this, if `user` is one.
fn not_builder(user: &AdminUser) -> Option<Response> {
    (user.role != "builder").then(|| (StatusCode::FORBIDDEN, format!("“{}”是编辑：只有管理员可以改这项设置。", user.email)).into_response())
}

/// Whether the page's script sent this (a card in the chat), which wants words back and not a page.
fn scripted(req: &Request) -> bool {
    req.headers().contains_key("x-hc-fetch")
}

/// Back to the section, or the Settings page with what went wrong; for the page's script, just the words.
async fn answer(app: super::Office, user: AdminUser, plain: bool, done: Result<(), String>) -> Response {
    let mut resp = match done {
        Ok(()) if plain => StatusCode::NO_CONTENT.into_response(),
        Ok(()) => Redirect::to(SECTION).into_response(),
        Err(e) if plain => (StatusCode::BAD_REQUEST, crate::i18n::tr(crate::i18n::Lang::of_prefs(&user.prefs), &e).into_owned()).into_response(),
        Err(e) => content::blocking(move || super::settings::channels_refused(&app, &user, e)).await,
    };
    resp.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

/// `POST /admin/settings/channels/weixin`: asks WeChat for a QR code and starts following the sign-in.
pub async fn weixin_start(State(app): State<Shared>, office: super::Office, Extension(user): Extension<AdminUser>, req: Request) -> Response {
    let plain = scripted(&req);
    if let Err(o) = content::checked(&user, req).await {
        return o.into_response();
    }
    if let Some(no) = not_builder(&user) {
        return no;
    }
    let started = signin::begin(&app, link::Owner::Admin(user.id)).await;
    answer(office, user, plain, started).await
}

/// `POST /admin/settings/channels/pin`: the digits the phone shows.
pub async fn pin(State(app): State<Shared>, office: super::Office, Extension(user): Extension<AdminUser>, req: Request) -> Response {
    let plain = scripted(&req);
    let posted = match content::checked(&user, req).await {
        Ok(p) => p,
        Err(o) => return o.into_response(),
    };
    let digits: String = posted.one("digits").chars().filter(char::is_ascii_digit).collect();
    let done = if digits.is_empty() {
        Err("请填手机微信上显示的那几位数字。".to_string())
    } else if signin::pin(&app, &link::Owner::Admin(user.id), digits) {
        Ok(())
    } else {
        Err("现在没有正在进行的微信连接：请重新点一次「连接微信」。".to_string())
    };
    answer(office, user, plain, done).await
}

/// `POST /admin/settings/channels/dismiss`: puts a finished or failed sign-in's card away.
pub async fn dismiss(State(app): State<Shared>, office: super::Office, Extension(user): Extension<AdminUser>, req: Request) -> Response {
    let plain = scripted(&req);
    if let Err(o) = content::checked(&user, req).await {
        return o.into_response();
    }
    signin::dismiss(&app, &link::Owner::Admin(user.id));
    answer(office, user, plain, Ok(())).await
}

/// `GET /admin/settings/channels/state`: a word that changes whenever what the section shows for this admin
/// would: the page asks every few seconds while a sign-in or a pairing is under way, and draws itself again
/// when it moved.
pub async fn state(State(app): State<Shared>, Extension(user): Extension<AdminUser>) -> Response {
    // Connections are a builder's to see.
    if user.role != "builder" {
        return Json(json!({ "rev": "" })).into_response();
    }
    let rev = signin::rev(&app, &link::Owner::Admin(user.id));
    let a = app.clone();
    let (who, top) = (user.id, user.top);
    let rows = tokio::task::spawn_blocking(move || {
        link::list(&a.ledger().read()).unwrap_or_default().iter().filter(|c| c.admin_id == who || top).map(|c| format!("{}{}{}", c.id, c.peer.is_empty(), c.state)).collect::<String>()
    })
    .await
    .unwrap_or_default();
    let mut resp = Json(json!({ "rev": format!("{rev}:{rows}") })).into_response();
    resp.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

/// `POST /admin/settings/channels/telegram`: a bot's token, checked with Telegram and kept sealed; the bot then
/// waits for the admin to open its pairing link.
pub async fn telegram_add(State(app): State<Shared>, office: super::Office, Extension(user): Extension<AdminUser>, req: Request) -> Response {
    let plain = scripted(&req);
    let posted = match content::checked(&user, req).await {
        Ok(p) => p,
        Err(o) => return o.into_response(),
    };
    if let Some(no) = not_builder(&user) {
        return no;
    }
    let token = posted.one("token").trim().to_string();
    let added = async {
        if token.is_empty() {
            return Err("请把 @BotFather 给的口令贴进来。".to_string());
        }
        let bot = telegram::me(&token).await.map_err(|fault| match fault {
            channels::Fault::SignedOut => "Telegram 不认这个口令：请检查是不是从 @BotFather 完整复制的。".to_string(),
            channels::Fault::Slow(_) => "Telegram 说问得太频繁了，请过一会儿再试。".to_string(),
            channels::Fault::Other(e) => e,
        })?;
        let secret = json!({ "token": token, "username": bot.username, "pair": crate::auth::random_hex(), "offset": 0 });
        let (a, admin) = (app.clone(), user.id);
        let id = tokio::task::spawn_blocking(move || link::create(&a.ledger().conn(), Kind::Telegram, admin, "", &secret)).await.map_err(|e| e.to_string())??;
        // The menu is a nicety: a bot without one works the same.
        let _ = telegram::commands(&token, &[("new", "开始一段新对话"), ("stop", "让正在做的事停下")]).await;
        link::start(&app, id);
        Ok(())
    }
    .await;
    answer(office, user, plain, added).await
}

/// `POST /admin/settings/channels/add`: a platform that calls in, by what its console gave. The platform is asked
/// whether the credentials are good before anything is kept.
pub async fn add(State(app): State<Shared>, office: super::Office, Extension(user): Extension<AdminUser>, req: Request) -> Response {
    let plain = scripted(&req);
    let posted = match content::checked(&user, req).await {
        Ok(p) => p,
        Err(o) => return o.into_response(),
    };
    if let Some(no) = not_builder(&user) {
        return no;
    }
    let added = match Kind::parse(posted.one("kind")).filter(|k| hooked::is(*k)) {
        Some(kind) => {
            let given: HashMap<String, String> = hooked::fields(kind).iter().map(|f| (f.name.to_string(), posted.one(f.name).to_string())).collect();
            hooked::connect(&app, kind, user.id, &given).await.map(drop)
        }
        None => Err("没有这种聊天软件。".to_string()),
    };
    answer(office, user, plain, added).await
}

/// Any request to `/_hc/chat/<id>/<key>`: a platform calling in to its connection. Nobody is signed in here:
/// the key in the address and the platform's own signature are what is checked (`hooked::arrived`).
pub async fn hook(State(app): State<Shared>, Path((id, key)): Path<(i64, String)>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let Ok(body) = axum::body::to_bytes(body, hooked::MAX_BODY).await else { return StatusCode::PAYLOAD_TOO_LARGE.into_response() };
    let asked = Asked { method: parts.method.as_str(), query: parts.uri.query().unwrap_or_default(), headers: &parts.headers, body: &body };
    let a = hooked::arrived(&app, id, &key, asked).await;
    (StatusCode::from_u16(a.status).unwrap_or(StatusCode::OK), [(header::CONTENT_TYPE, a.content_type), (header::CACHE_CONTROL, "no-store")], a.body).into_response()
}

/// `POST /admin/settings/channels/<id>/delete`: the connection is forgotten and its worker stops.
pub async fn remove(State(app): State<Shared>, office: super::Office, Extension(user): Extension<AdminUser>, Path(id): Path<i64>, req: Request) -> Response {
    let plain = scripted(&req);
    if let Err(o) = content::checked(&user, req).await {
        return o.into_response();
    }
    if let Some(no) = not_builder(&user) {
        return no;
    }
    let (a, who, top) = (app.clone(), user.id, user.top);
    // Its own admin's to take away, and the top account's: to another builder it is not there.
    let done = tokio::task::spawn_blocking(move || {
        let theirs = link::get(&a.ledger().read(), id).is_some_and(|c| c.admin_id == who || top);
        if theirs { link::disconnect(&a, id).map(drop) } else { Err("没有这个连接。".to_string()) }
    })
    .await
    .unwrap_or_else(|e| Err(e.to_string()));
    answer(office, user, plain, done).await
}
