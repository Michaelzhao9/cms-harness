//! The steps of an upgrade as the admin starts them: rehearse a kept version, read how it went, switch to it,
//! go back to an earlier one. There is no page for them yet: each answers with JSON, or with a sentence and
//! a status when it refuses.
//!
//! They are for a builder who manages the whole environment, signed in in a browser: the session, the origin
//! check (`web::guard`) and the form's CSRF token, as for backup and restore. An API key reaches none of them
//! (every `/admin` path wants a session), and the assistant has `rehearse_upgrade` and nothing else.

use super::content::{self, Out, Posted};
use crate::auth::AdminUser;
use crate::{rehearse, Shared};
use axum::extract::{Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Extension;
use serde_json::{json, Value};

const WHOLE_ONLY: &str = "升级和退回是整个环境的事：只有管理整个环境的搭建者（builder）可以做。";

fn allowed(user: &AdminUser) -> bool {
    user.role == "builder" && user.whole()
}

/// Runs `f` for a builder of the whole environment whose form carries the session's token; what it refuses
/// is said with 409.
async fn act(app: Shared, user: AdminUser, req: Request, f: impl FnOnce(Shared, Posted) -> Result<Value, String> + Send + 'static) -> Response {
    // Before the body is read, as the settings' forms do.
    if !allowed(&user) {
        return (StatusCode::FORBIDDEN, WHOLE_ONLY).into_response();
    }
    let posted = match content::checked(&user, req).await {
        Ok(p) => p,
        Err(o) => return o.into_response(),
    };
    let mut resp = content::blocking(move || f(app, posted).map(Out::Json).map_err(|e| Out::Fail(StatusCode::CONFLICT, e))).await;
    resp.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

/// `GET /admin/upgrade/report`: where things stand. `current` is the version running, `installed` the
/// installed program's, `rehearsing` the version a rehearsal or a switch is under way of (null when none is),
/// `report` the last rehearsal's report (null before the first), `back` the versions that can be gone back
/// to, `floor` the oldest version the database allows, `bad` the versions that failed here and why.
pub async fn report(State(app): State<Shared>, Extension(user): Extension<AdminUser>) -> Response {
    if !allowed(&user) {
        return (StatusCode::FORBIDDEN, WHOLE_ONLY).into_response();
    }
    let mut resp = content::blocking(move || {
        let data = &app.data_dir;
        // A state nobody can read stops no site (`upgrade::at_start`); here it is said.
        let state = crate::upgrade::State::load(data).map_err(|e| Out::Fail(StatusCode::INTERNAL_SERVER_ERROR, e))?.unwrap_or_default();
        Ok(Out::Json(json!({
            "current": crate::upgrade::me(), "installed": crate::upgrade::installed().version, "rehearsing": rehearse::busy(),
            "report": rehearse::last(data), "back": rehearse::back_to(data), "floor": state.floor, "bad": state.bad,
            "now": progress().map(|(text, failed)| json!({ "text": text, "failed": failed })),
        })))
    })
    .await;
    resp.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

/// `POST /admin/upgrade/rehearse` (`version`): begins the rehearsal of a version kept here, newer or older
/// than the one running, and answers at once with `{"rehearsing": version}`. It takes up to ten minutes;
/// `GET /admin/upgrade/report` says when it is over (`rehearsing` is null again) and how it went.
pub async fn start(State(app): State<Shared>, Extension(user): Extension<AdminUser>, req: Request) -> Response {
    act(app, user, req, |app, posted| {
        let version = posted.one("version").trim().to_string();
        rehearse::start(app, &version).map(|()| json!({ "rehearsing": version }))
    })
    .await
}

/// What the two switches share: `version`, `confirm=yes`, and `incomplete=yes` to go on after a rehearsal
/// that time ran out on.
fn switch_to(app: Shared, posted: Posted, back: bool) -> Result<Value, String> {
    if posted.one("confirm") != "yes" {
        return Err("切换版本时网站会停一小会儿：请先确认。".into());
    }
    rehearse::switch(app, posted.one("version").trim(), back, posted.one("incomplete") == "yes")
}

/// `POST /admin/upgrade/switch` (`version`, `confirm=yes`): upgrades to a newer version the last rehearsal
/// was of and passed. Answers `{"switching", "from", "saved"}` once the database is saved and the copy
/// checked; half a second later this server stops and the other version takes its place. Ask
/// `GET /admin/upgrade/report` until it answers again: `current` is the new version, or still the old one with
/// the reason in `bad`.
pub async fn switch(State(app): State<Shared>, Extension(user): Extension<AdminUser>, req: Request) -> Response {
    act(app, user, req, |app, posted| switch_to(app, posted, false)).await
}

/// `POST /admin/upgrade/back` (`version`, `confirm=yes`): goes back to one of `back`, after a rehearsal of
/// it: the same as `switch`, the other way. The program changes and nothing else: what was written since
/// the upgrade stays.
pub async fn back(State(app): State<Shared>, Extension(user): Extension<AdminUser>, req: Request) -> Response {
    act(app, user, req, |app, posted| switch_to(app, posted, true)).await
}

/// Where a press of the nav's update button has got to: the step under way, or (`true`) why it stopped. Kept
/// in memory: an upgrade that went through replaced this process, and one that did not is said until the
/// next press.
static NOW: std::sync::Mutex<Option<(String, bool)>> = std::sync::Mutex::new(None);

pub fn progress() -> Option<(String, bool)> {
    NOW.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn say(text: &str, failed: bool) {
    *NOW.lock().unwrap_or_else(|e| e.into_inner()) = Some((text.to_string(), failed));
}

/// `POST /admin/upgrade/now`: the whole upgrade from one press. The newest release is downloaded and kept
/// (unless it is kept already), rehearsed on a copy of the data, and switched to only when the rehearsal
/// passed; a version that then does not come up is replaced by the one before it (`upgrade::give_up`). Answers
/// at once by going back to Settings: `GET /admin/upgrade/report` says where it has got to (`now`).
pub async fn now(State(app): State<Shared>, Extension(user): Extension<AdminUser>, req: Request) -> Response {
    if !allowed(&user) {
        return (StatusCode::FORBIDDEN, WHOLE_ONLY).into_response();
    }
    if let Err(o) = content::checked(&user, req).await {
        return o.into_response();
    }
    let under_way = matches!(progress(), Some((_, false))) || rehearse::busy().is_some();
    if !under_way {
        say("正在下载新版本", false);
        tokio::spawn(async move {
            if let Err(why) = whole(app).await {
                say(&why, true);
            }
        });
    }
    axum::response::Redirect::to("/admin/settings").into_response()
}

/// Download, rehearse, switch: each only after the one before it went well.
async fn whole(app: Shared) -> Result<(), String> {
    let data = app.data_dir.clone();
    let kept = tokio::task::spawn_blocking(move || crate::release::known(&data).filter(|k| k.newer && k.kept)).await.map_err(|e| e.to_string())?;
    let version = match kept {
        Some(known) => known.notes.version,
        None => crate::release::fetch(&app).await?.version,
    };
    say("正在数据的副本上演练新版本", false);
    let (a, v) = (app.clone(), version.clone());
    let report = tokio::task::spawn_blocking(move || rehearse::rehearse(&a, &v)).await.map_err(|e| e.to_string())??;
    if !report.passed {
        let first = report.problems.first().map(|p| format!("{}：{}", p.what, p.error)).or(report.error).unwrap_or_default();
        return Err(format!("演练没有通过，所以没有更新，网站照常运行。{first}"));
    }
    say("正在切换到新版本，网站会停一小会儿", false);
    tokio::task::spawn_blocking(move || rehearse::switch(app, &version, false, false)).await.map_err(|e| e.to_string())??;
    Ok(())
}
