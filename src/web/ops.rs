//! The operations page (`/admin/ops`): the server and every surface as they are now, and what the shield caught.
//! An admin's page. One who has the whole environment sees all of it: it shows visitors' addresses and can refuse
//! one. One with surfaces of their own sees how those surfaces are doing and nothing of the server they share with
//! the rest: not its readings, not its traffic, not the shield, not the block list. It changes nothing else, and
//! the page reads its numbers again every few seconds (`ops.js`).

use super::Office;
use super::content::{self, Out};
use crate::auth::AdminUser;
use crate::shield;
use axum::extract::{Query, Request};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Extension;
use serde_json::{json, Value};
use std::time::Instant;

pub const CSS: &str = include_str!("ops.css");
pub const JS: &str = include_str!("ops.js");

/// Those who may open it: admins. `Some(surfaces)` for one who is shown only their own surfaces' part.
fn may(user: &AdminUser) -> Result<Option<Vec<String>>, Out> {
    match user.role == "builder" {
        true => Ok(user.ends.clone()),
        false => Err(Out::Fail(StatusCode::NOT_FOUND, "没有这个页面。".into())),
    }
}

/// What belongs to the whole server, for those who have the whole environment: to anyone else it is not there.
fn whole(user: &AdminUser) -> Result<(), Out> {
    match may(user)? {
        None => Ok(()),
        Some(_) => Err(Out::Fail(StatusCode::NOT_FOUND, "没有这个页面。".into())),
    }
}

pub async fn page(app: Office, Extension(user): Extension<AdminUser>, Query(q): Query<Vec<(String, String)>>) -> Response {
    content::blocking(move || {
        let whole = may(&user)?.is_none();
        let to_check = if whole { to_check(&app).map_err(content::internal)? } else { vec![] };
        let ctx = json!({ "error": content::said_error(&user, &q), "ops_v": *VERSION, "origin": app.origin, "whole": whole, "to_check": to_check });
        Ok(Out::Page(StatusCode::OK, "ops.html", content::shell(&app, &user, "ops", ctx)))
    })
    .await
}

/// The runs a person is to check, of every system (`appdata::settle`): the newest first.
fn to_check(app: &Office) -> Result<Vec<Value>, String> {
    let mut out = vec![];
    for sys in app.systems() {
        let conn = sys.read();
        let fail = |e: crate::db::Error| e.to_string();
        // ponytail: the newest 200 of a system; a system with more has a database to look at, not a list.
        let mut st = conn.prepare("SELECT id, at, method, path, state FROM runs_to_check ORDER BY at DESC LIMIT 200").map_err(fail)?;
        let rows = st.query_map([], |r| Ok(json!({ "system": sys.name, "id": r.get::<_, String>(0)?, "at": r.get::<_, String>(1)?, "method": r.get::<_, String>(2)?, "path": r.get::<_, String>(3)?, "state": r.get::<_, String>(4)? })));
        out.extend(rows.map_err(fail)?.collect::<Result<Vec<_>, _>>().map_err(fail)?);
    }
    out.sort_by(|a, b| b["at"].as_str().cmp(&a["at"].as_str()));
    Ok(out)
}

/// Takes a run off that list: a person has seen it.
pub async fn checked(app: Office, Extension(user): Extension<AdminUser>, req: Request) -> Response {
    let posted = match content::checked(&user, req).await {
        Ok(p) => p,
        Err(o) => return o.into_response(),
    };
    content::blocking(move || {
        whole(&user)?;
        let sys = app.system(posted.one("system")).ok_or_else(|| Out::Fail(StatusCode::NOT_FOUND, "没有这个系统。".into()))?;
        // Not one still being asked after: taken off, nothing would ask after it again or ever say what became of it.
        sys.conn().execute("DELETE FROM runs_to_check WHERE id = ?1 AND state <> 'asking'", [posted.one("id")]).map_err(|e| content::internal(e.to_string()))?;
        Ok(Out::Go("/admin/ops#check".into()))
    })
    .await
}

/// Everything the page draws, as it is now.
pub async fn data(app: Office, Extension(user): Extension<AdminUser>) -> Response {
    let mut resp = content::blocking(move || {
        let all = snapshot(&app).map_err(content::internal)?;
        Ok(Out::Json(match may(&user)? {
            None => all,
            // Their surfaces' rows and how long each slot of a row's line is: nothing else leaves the server.
            Some(mine) => {
                let theirs = |e: &&Value| e["name"].as_str().is_some_and(|n| mine.iter().any(|m| m == n) && !e["title"].is_null());
                json!({ "step": all["step"], "ends": all["ends"].as_array().into_iter().flatten().filter(theirs).collect::<Vec<_>>() })
            }
        }))
    })
    .await;
    resp.headers_mut().insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-store"));
    resp
}

fn snapshot(app: &Office) -> Result<Value, String> {
    let now = Instant::now();
    let mut out = app.ops.snapshot(now);
    // Each surface of every system as the builder named it, where it answers, and how many accounts it holds.
    let (mut database_bytes, mut readers, mut cache_bytes, mut waiting) = (0u64, (0, 0, 0), 0, 0);
    for sys in app.systems() {
        let conn = sys.read();
        let listed = crate::ends::list(&conn, &app.name(&conn, false), &|n| crate::ends::url(app, n), sys.name == crate::systems::SITE)?;
        let mut people = std::collections::HashMap::new();
        {
            let fail = |e: crate::db::Error| format!("读取会员失败：{e}");
            let mut st = conn.prepare("SELECT surface, count(*) FROM members GROUP BY surface").map_err(fail)?;
            for row in st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))).map_err(fail)? {
                let (surface, n) = row.map_err(fail)?;
                people.insert(surface, n);
            }
        }
        for e in out["ends"].as_array_mut().into_iter().flatten() {
            let name = e["name"].as_str().unwrap_or_default().to_string();
            // The site itself (the empty name) is system `site`'s.
            if name.is_empty() && sys.name != crate::systems::SITE {
                continue;
            }
            if let Some(l) = listed.as_array().into_iter().flatten().find(|l| l["name"] == name.as_str()) {
                e["title"] = l["title"].clone();
                e["url"] = if name.is_empty() { json!(app.origin) } else { l["url"].clone() };
                e["enter"] = l["enter"].clone();
                e["files"] = l["files"].clone();
                e["pending"] = l["pending"].clone();
                // The accounts it takes: its own, or the list it shares (a system with one list of people).
                let owner = l["accounts"].as_str().map_or(name.clone(), String::from);
                e["people"] = json!(people.get(&owner).copied().unwrap_or(0));
                e["system"] = json!(sys.name);
            }
        }
        let (made, idle, most) = sys.readers();
        readers = (readers.0 + made, readers.1 + idle, readers.2 + most);
        database_bytes += conn.path().filter(|p| !p.is_empty()).and_then(|p| std::fs::metadata(p).ok()).map_or(0, |m| m.len());
        cache_bytes += sys.cache.bytes();
        waiting += sys.service_waits.load(std::sync::atomic::Ordering::Relaxed);
    }
    let (made, idle, most) = readers;
    out["server"] = json!({
        "connections": crate::serve::CONNECTIONS.load(std::sync::atomic::Ordering::Relaxed),
        "database": "SQLite",
        "database_bytes": (database_bytes > 0).then_some(database_bytes),
        "readers": { "open": made, "busy": made.saturating_sub(idle), "most": most },
        "cache_bytes": cache_bytes,
        "waiting": waiting,
        "channels": app.channels.lock().unwrap_or_else(|e| e.into_inner()).len(),
        "https": app.secure_cookies,
        "origin": app.origin,
    });
    let mut status = app.shield.status(now);
    let ledger = app.ledger().read();
    status["listed"] = json!(shield::blocked(&ledger)?);
    status["events"] = json!(shield::events(&ledger, 40)?);
    status["offenders"] = json!(shield::offenders(&ledger, 12)?);
    out["shield"] = status;
    Ok(out)
}

/// Puts an address on the block list or takes it off (`on`: `1` or `0`).
pub async fn block(app: Office, Extension(user): Extension<AdminUser>, req: Request) -> Response {
    let posted = match content::checked(&user, req).await {
        Ok(p) => p,
        Err(o) => return o.into_response(),
    };
    content::blocking(move || {
        whole(&user)?;
        let (client, on) = (posted.one("client").to_string(), posted.one("on") != "0");
        let ledger = app.ledger().conn();
        match shield::block(&ledger, &client, on, &format!("{} · {}", user.email, posted.one("note").trim())) {
            Ok(_) => {
                app.shield.load(&ledger);
                Ok(Out::Go("/admin/ops#shield".into()))
            }
            Err(why) => Ok(Out::Go(format!("/admin/ops?error={}&said={}#shield", percent_encoding::utf8_percent_encode(&why, percent_encoding::NON_ALPHANUMERIC), content::said_to(&user, &why)))),
        }
    })
    .await
}

/// The page's own stylesheet and script change with the program: their address carries what they hold.
static VERSION: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| crate::auth::sha256_hex(&format!("{CSS}{JS}"))[..12].to_string());

pub async fn css() -> Response {
    ([(header::CONTENT_TYPE, "text/css; charset=utf-8"), (header::CACHE_CONTROL, "public, max-age=31536000, immutable")], CSS).into_response()
}

pub async fn js() -> Response {
    ([(header::CONTENT_TYPE, "text/javascript; charset=utf-8"), (header::CACHE_CONTROL, "public, max-age=31536000, immutable")], JS).into_response()
}
