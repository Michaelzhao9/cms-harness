//! The operations page (`/admin/ops`): the server and every surface as they are now, and what the shield caught.
//! For whoever runs the whole environment as a builder: it shows visitors' addresses and can refuse one. It
//! changes nothing else, and the page reads its numbers again every few seconds (`ops.js`).

use super::content::{self, Out};
use crate::auth::AdminUser;
use crate::{shield, App, Shared};
use axum::extract::{Query, Request, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Extension;
use serde_json::{json, Value};
use std::time::Instant;

pub const CSS: &str = include_str!("ops.css");
pub const JS: &str = include_str!("ops.js");

/// Those who may open it: builders with the whole environment.
fn may(user: &AdminUser) -> Result<(), Out> {
    match user.role == "builder" && user.whole() {
        true => Ok(()),
        false => Err(Out::Fail(StatusCode::NOT_FOUND, "没有这个页面。".into())),
    }
}

pub async fn page(State(app): State<Shared>, Extension(user): Extension<AdminUser>, Query(q): Query<Vec<(String, String)>>) -> Response {
    content::blocking(move || {
        may(&user)?;
        let ctx = json!({ "error": content::said_error(&user, &q), "ops_v": *VERSION, "origin": app.origin });
        Ok(Out::Page(StatusCode::OK, "ops.html", content::shell(&app, &user, "ops", ctx)))
    })
    .await
}

/// Everything the page draws, as it is now.
pub async fn data(State(app): State<Shared>, Extension(user): Extension<AdminUser>) -> Response {
    let mut resp = content::blocking(move || {
        may(&user)?;
        Ok(Out::Json(snapshot(&app).map_err(content::internal)?))
    })
    .await;
    resp.headers_mut().insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-store"));
    resp
}

fn snapshot(app: &App) -> Result<Value, String> {
    let now = Instant::now();
    let mut out = app.ops.snapshot(now);
    let conn = app.read();
    // Each surface as the builder named it, where it answers, and how many accounts it holds.
    let listed = crate::ends::list(&conn, &app.name(&conn, false), &|n| crate::ends::url(app, &conn, n))?;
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
        if let Some(l) = listed.as_array().into_iter().flatten().find(|l| l["name"] == name.as_str()) {
            e["title"] = l["title"].clone();
            e["url"] = if name.is_empty() { json!(app.origin) } else { l["url"].clone() };
            e["enter"] = l["enter"].clone();
            e["files"] = l["files"].clone();
            e["pending"] = l["pending"].clone();
            e["people"] = json!(people.get(&name).copied().unwrap_or(0));
        }
    }
    let (made, idle, most) = app.readers();
    let file = conn.path().filter(|p| !p.is_empty());
    out["server"] = json!({
        "connections": crate::serve::CONNECTIONS.load(std::sync::atomic::Ordering::Relaxed),
        "database": if conn.server().is_some() { "Postgres" } else { "SQLite" },
        "database_bytes": file.and_then(|p| std::fs::metadata(p).ok()).map(|m| m.len()),
        "readers": { "open": made, "busy": made.saturating_sub(idle), "most": most },
        "cache_bytes": app.cache.bytes(),
        "waiting": app.service_waits.load(std::sync::atomic::Ordering::Relaxed),
        "channels": app.channels.lock().unwrap_or_else(|e| e.into_inner()).len(),
        "https": app.secure_cookies,
        "origin": app.origin,
    });
    let mut status = app.shield.status(now);
    status["listed"] = json!(shield::blocked(&conn)?);
    status["events"] = json!(shield::events(&conn, 40)?);
    status["offenders"] = json!(shield::offenders(&conn, 12)?);
    out["shield"] = status;
    Ok(out)
}

/// Puts an address on the block list or takes it off (`on`: `1` or `0`).
pub async fn block(State(app): State<Shared>, Extension(user): Extension<AdminUser>, req: Request) -> Response {
    let posted = match content::checked(&user, req).await {
        Ok(p) => p,
        Err(o) => return o.into_response(),
    };
    content::blocking(move || {
        may(&user)?;
        let (client, on) = (posted.one("client").to_string(), posted.one("on") != "0");
        let conn = app.conn();
        match shield::block(&conn, &client, on, &format!("{} · {}", user.email, posted.one("note").trim())) {
            Ok(_) => {
                app.shield.load(&conn);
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
