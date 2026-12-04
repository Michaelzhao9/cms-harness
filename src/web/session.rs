//! Admin sessions, login rate limiting and CSRF tokens.

use crate::auth::{self, random_hex, sha256_hex};
pub use crate::auth::{cookie_value, cookie_values, AdminUser};
use axum::http::{HeaderMap, StatusCode};
use rand::{rngs::OsRng, RngCore};
use crate::db::{params, Connection, OptionalExtension};
use serde_json::Value;
use std::sync::LazyLock;

pub const COOKIE: &str = "hc_admin";
/// The token a browser is left when it logs in, to be known by the next time (`auth::device_turn`).
pub const DEVICE_COOKIE: &str = "hc_device";
const MAX_AGE: i64 = 30 * 24 * 3600;

pub const BAD_LOGIN: &str = "邮箱或密码不正确，请检查后重试。";
pub const LOCKED: &str = "这个账号密码错了好几次，请过 5 分钟再试。";

/// Compares in time that depends only on the lengths.
fn constant_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

// Preferences are a JSON object in a text column, read and changed here: the engines' own JSON functions differ.

fn parse_prefs(prefs: &str) -> Value {
    serde_json::from_str(prefs).ok().filter(Value::is_object).unwrap_or_else(|| Value::Object(Default::default()))
}

/// `prefs` with one string preference set.
fn with_pref(prefs: &str, key: &str, value: &str) -> String {
    let mut all = parse_prefs(prefs);
    all[key] = Value::String(value.into());
    all.to_string()
}

/// The admin's preferences with the session's laid over them, as SQLite's `json_patch` does it (RFC 7396): a null
/// takes a key away, an object is laid over an object.
fn merged_prefs(admin: &str, session: &str) -> Value {
    fn lay(under: &mut Value, over: Value) {
        let Value::Object(over) = over else { return *under = over };
        if !under.is_object() {
            *under = Value::Object(Default::default());
        }
        for (key, value) in over {
            match value {
                Value::Null => drop(under.as_object_mut().and_then(|u| u.remove(&key))),
                value => lay(&mut under[key.as_str()], value),
            }
        }
    }
    let mut all = parse_prefs(admin);
    lay(&mut all, parse_prefs(session));
    all
}

/// A login in progress: the admin to check against (id, hash) when the email is known, and the attempt rows
/// counted for it before the password is verified.
pub struct Attempt {
    pub found: Option<(i64, String)>,
    rows: [i64; 2],
    /// How long the caller holds this attempt before it checks the password (see `auth::attempt`).
    pub wait: std::time::Duration,
    /// The browser logged in to this account before (`auth::device_turn`): it did not wait in the email's line.
    pub known: bool,
    device: Option<String>,
}

impl Attempt {
    /// The account this attempt is on, as `auth::remember_device` names it.
    pub fn who(&self) -> Option<String> {
        self.found.as_ref().map(|(id, _)| format!("admin:{id}"))
    }
}

/// Checks the limits and counts this attempt as a failure up front, so concurrent attempts are all counted
/// (`login_finish` removes the count when the password matches). Fails with `LOCKED` when the client address has
/// failed too often, with `auth::BUSY` when too many wait to try this email (see `auth::attempt`). The caller
/// waits `Attempt::wait`, verifies outside the database lock, then calls `login_finish`.
pub fn login_begin(ledger: &Connection, email: &str, client_key: &str) -> Result<Attempt, String> {
    login_begin_known(ledger, email, client_key, None)
}

/// `login_begin`, from a browser that presents the token it was left the last time it logged in (`device`): when
/// the token is this account's, the limits on strangers are not in its way (`auth::device_turn`).
/// One commit: the old attempts cleared and this one counted. A refusal keeps nothing.
pub fn login_begin_known(ledger: &Connection, email: &str, client_key: &str, device: Option<&str>) -> Result<Attempt, String> {
    let whole = ledger.savepoint("hc_login_begin").map_err(|e| format!("读取数据库失败：{e}"))?;
    let begun = login_counted(ledger, email, client_key, device)?;
    whole.release().map_err(|e| format!("读取数据库失败：{e}"))?;
    Ok(begun)
}

fn login_counted(ledger: &Connection, email: &str, client_key: &str, device: Option<&str>) -> Result<Attempt, String> {
    let db = |e: crate::db::Error| format!("读取数据库失败：{e}");
    let email = auth::normalize_email(email);
    let (email_key, client_key) = (format!("email:{email}"), format!("ip:{client_key}"));
    ledger.execute("DELETE FROM login_attempts WHERE at <= datetime('now', '-15 minutes')", []).map_err(db)?;
    let found: Option<(i64, String)> = ledger
        .query_row("SELECT id, password_hash FROM admins WHERE lower(email) = ?1 ORDER BY id LIMIT 1", [&email], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()
        .map_err(db)?;
    let device = match &found {
        Some((id, _)) => auth::device_turn(ledger, &format!("admin:{id}"), device).map_err(db)?,
        None => None,
    };
    let (rows, wait) = match &device {
        Some(_) => ([0, 0], std::time::Duration::ZERO),
        None => match auth::attempt(ledger, "login_attempts", &email_key, &client_key).map_err(db)? {
            auth::Turn::Go { rows, wait } => (rows, wait),
            auth::Turn::Locked => return Err(LOCKED.into()),
            auth::Turn::Busy => return Err(auth::BUSY.into()),
            auth::Turn::Crowded => return Err(auth::CROWDED.into()),
        },
    };
    Ok(Attempt { found, rows, wait, known: device.is_some(), device })
}

/// Verified when the email is unknown, so both failures take the same time.
pub fn dummy_hash() -> &'static str {
    static DUMMY: LazyLock<String> = LazyLock::new(|| auth::hash_password("cms-harness dummy password"));
    DUMMY.as_str()
}

/// Records the outcome and opens a session when the password matched. Returns the cookie token; only its hash is
/// stored. The error is `BAD_LOGIN` for both unknown emails and wrong passwords.
/// `lang` becomes the admin's language when they have not chosen one (the browser's language at first login).
pub fn login_finish(ledger: &Connection, _email: &str, attempt: Attempt, ok: bool, lang: &str) -> Result<String, String> {
    let db = |e: crate::db::Error| format!("读取数据库失败：{e}");
    // A failure was already counted by `login_begin`: it now counts against the address.
    let Some((admin_id, _)) = attempt.found.as_ref().filter(|_| ok).cloned() else {
        auth::failed(ledger, "login_attempts", attempt.rows).map_err(db)?;
        return Err(BAD_LOGIN.into());
    };
    // Only this attempt's own rows go: the email's line stays as full as the guessers made it, or each login of the
    // owner's would hand them a fresh run of fast guesses. It empties by itself in a quarter of an hour.
    ledger.execute("DELETE FROM login_attempts WHERE rowid IN (?1, ?2)", params![attempt.rows[0], attempt.rows[1]]).map_err(db)?;
    if let Some(device) = &attempt.device {
        auth::device_ok(ledger, device).map_err(db)?;
    }
    ledger.execute("DELETE FROM admin_sessions WHERE expires_at <= datetime('now')", []).map_err(db)?;
    let prefs: String = ledger.query_row("SELECT prefs FROM admins WHERE id = ?1", [admin_id], |r| r.get(0)).map_err(db)?;
    if parse_prefs(&prefs)["lang"].is_null() {
        ledger.execute("UPDATE admins SET prefs = ?2 WHERE id = ?1", params![admin_id, with_pref(&prefs, "lang", lang)]).map_err(db)?;
    }
    let token = random_hex();
    ledger.execute(
        "INSERT INTO admin_sessions(token_hash, admin_id, csrf, expires_at) VALUES(?1, ?2, ?3, datetime('now', '+30 days'))",
        params![sha256_hex(&token), admin_id, random_hex()],
    )
    .map_err(db)?;
    Ok(token)
}

/// `login_finish` for a request, with what the browser is left to be known by next time (`auth::remember_device`;
/// `presented`: what it was left before): the session's token and that token (None when the one it has is still
/// good). One commit: the session, the token and the attempt's rows taken away; or the wrong password counted.
/// Nothing is kept when the database fails: the try stays counted from the first commit, as being checked for 30
/// seconds, then as a wrong password.
pub fn signed_in(ledger: &Connection, email: &str, attempt: Attempt, ok: bool, lang: &str, presented: Option<&str>) -> Result<(String, Option<String>), String> {
    let whole = ledger.savepoint("hc_login").map_err(|e| format!("读取数据库失败：{e}"))?;
    let who = attempt.who();
    let done = login_finish(ledger, email, attempt, ok, lang).map(|token| {
        // Not having one costs the browser nothing today: a failure here does not fail the login.
        let left = who.and_then(|who| auth::remember_device(ledger, &who, presented).ok().flatten());
        (token, left)
    });
    if done.is_ok() || done.as_ref().is_err_and(|e| e == BAD_LOGIN) {
        whole.release().map_err(|e| format!("读取数据库失败：{e}"))?;
    }
    done
}

/// `login_begin`, verify, `login_finish` in one go, without the wait (tests and the CLI; request handlers split it).
pub fn login(ledger: &Connection, email: &str, password: &str, client_key: &str) -> Result<String, String> {
    let attempt = login_begin(ledger, email, client_key)?;
    let ok = auth::verify_password(attempt.found.as_ref().map_or(dummy_hash(), |f| f.1.as_str()), password);
    login_finish(ledger, email, attempt, ok, "zh")
}

pub fn logout(ledger: &Connection, token_hash: &str) {
    let _ = ledger.execute("DELETE FROM admin_sessions WHERE token_hash = ?1", [token_hash]);
}

/// The logged-in admin, or `None`. An expired session is deleted when seen.
pub fn from_cookie(ledger: &Connection, headers: &HeaderMap) -> Option<AdminUser> {
    cookie_values(headers, COOKIE).iter().find_map(|t| from_token(ledger, t))
}

/// Whether the request comes from a phone, by what the browser says of itself.
fn phone(headers: &HeaderMap) -> bool {
    headers.get("sec-ch-ua-mobile").is_some_and(|v| v == "?1") || headers.get(axum::http::header::USER_AGENT).and_then(|v| v.to_str().ok()).is_some_and(|ua| ua.contains("Mobi"))
}

/// The admin as this device shows them the back office. On a phone the conversation is the bar at the bottom of
/// the screen, never a column: there is no side to dock it to, and a column would be a screen of its own between
/// the admin and the page they opened. Folded to its round button, it stays as they left it.
fn on_this_device(mut user: AdminUser, headers: &HeaderMap) -> AdminUser {
    if phone(headers) && user.prefs["chat"] != "mini" {
        user.prefs["chat"] = serde_json::json!("floating");
    }
    user
}

/// `from_cookie` for a request: asked on a connection that only reads, so anyone sending cookies at `/admin`
/// makes no writer wait; a request with no session cookie asks the database nothing. Only an expired session
/// (to delete it) takes the writer.
pub fn current(app: &crate::App, headers: &HeaderMap) -> Option<AdminUser> {
    let tokens = cookie_values(headers, COOKIE);
    if tokens.is_empty() {
        return None;
    }
    let ledger = app.ledger().read();
    if ledger.is_writer() {
        return tokens.iter().find_map(|t| from_token(&ledger, t)).map(|u| on_this_device(u, headers));
    }
    let found = tokens.iter().find_map(|t| lookup(&ledger, t));
    drop(ledger);
    match found {
        Some((user, true)) => Some(on_this_device(user, headers)),
        Some((user, false)) => {
            logout(&app.ledger().conn(), &user.token_hash);
            None
        }
        None => None,
    }
}

fn from_token(ledger: &Connection, token: &str) -> Option<AdminUser> {
    let (user, live) = lookup(ledger, token)?;
    if !live {
        logout(ledger, &user.token_hash);
        return None;
    }
    Some(user)
}

/// The admin a session token belongs to, and whether the session is still good.
fn lookup(ledger: &Connection, token: &str) -> Option<(AdminUser, bool)> {
    let token_hash = sha256_hex(token);
    ledger.query_row(
            "SELECT a.id, a.email, a.role, s.csrf, a.prefs, s.prefs, s.expires_at > datetime('now'), a.ends, a.top
             FROM admin_sessions s JOIN admins a ON a.id = s.admin_id WHERE s.token_hash = ?1",
            [&token_hash],
            |r| {
                let user = AdminUser {
                    id: r.get(0)?,
                    email: r.get(1)?,
                    role: r.get(2)?,
                    csrf: r.get(3)?,
                    token_hash: token_hash.clone(),
                    prefs: merged_prefs(&r.get::<_, String>(4)?, &r.get::<_, String>(5)?),
                    // Read with every request: surfaces taken away are gone from the next page on.
                    ends: crate::reach::parse(r.get(7)?),
                    top: r.get(8)?,
                };
                Ok((user, r.get::<_, bool>(6)?))
            },
        )
        .ok()
}

// ---- the site preview's tokens ----
//
// The admin frames the preview in a sandbox without `allow-same-origin`: everything the frame asks for comes from
// an opaque origin and carries no cookie. So the preview lives under `/_hc/preview/<token>/…` on the admin's
// address, and the token in the path is the whole permission: reading drafts, nothing else. Each workbench page
// gets a fresh one. It dies with its session (logout, password change) and after an hour without use.

/// A new preview token for the session with this token hash, of the pages of system `system`.
pub fn issue_preview(ledger: &Connection, token_hash: &str, system: &str) -> Result<String, String> {
    let db = |e: crate::db::Error| format!("保存预览链接失败：{e}");
    ledger.execute("DELETE FROM preview_tokens WHERE expires_at <= datetime('now')", []).map_err(db)?;
    let mut bytes = [0u8; 16];
    OsRng.fill_bytes(&mut bytes);
    let token = hex::encode(bytes);
    ledger.execute(
        "INSERT INTO preview_tokens(token_hash, session, expires_at, created_at, system) VALUES(?1, ?2, datetime('now', '+1 hour'), datetime('now'), ?3)",
        params![sha256_hex(&token), token_hash, system],
    )
        .map_err(db)?;
    Ok(token)
}

/// Whether a preview token is live (and its session too), asked without writing anything: `Some(true)` when it
/// runs out within half an hour and `use_preview` should keep it alive, `Some(false)` when it is good as it is.
/// What is not shaped like a token asks the database nothing.
pub fn preview_live(ledger: &Connection, token: &str) -> Option<bool> {
    if !(token.len() == 32 && token.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))) {
        return None;
    }
    ledger.query_row(
        "SELECT expires_at < datetime('now', '+30 minutes') FROM preview_tokens
         WHERE token_hash = ?1 AND expires_at > datetime('now') AND coalesce(created_at, expires_at) > datetime('now', '-8 hours')
         AND session IN (SELECT token_hash FROM admin_sessions WHERE expires_at > datetime('now'))",
        [sha256_hex(token)],
        |r| r.get(0),
    )
    .ok()
}

/// True when the token is live (and its session too); each use keeps it alive for another hour, at most 8 hours
/// after it was issued: a draft script that reads the token out of its URL cannot keep it alive for weeks.
pub fn use_preview(ledger: &Connection, token: &str) -> bool {
    let ok = token.len() == 32 && token.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    ok && ledger
        .execute(
            "UPDATE preview_tokens SET expires_at = CASE WHEN datetime('now', '+1 hour') < datetime(coalesce(created_at, expires_at), '+8 hours')
               THEN datetime('now', '+1 hour') ELSE datetime(coalesce(created_at, expires_at), '+8 hours') END
             WHERE token_hash = ?1 AND expires_at > datetime('now') AND coalesce(created_at, expires_at) > datetime('now', '-8 hours')
             AND session IN (SELECT token_hash FROM admin_sessions WHERE expires_at > datetime('now'))",
            [sha256_hex(token)],
        )
        .is_ok_and(|n| n == 1)
}

/// The language of the admin a preview token belongs to: the preview shows built-in pages the way the admin reads.
pub fn preview_lang(ledger: &Connection, token: &str) -> Option<crate::i18n::Lang> {
    let prefs = ledger
        .query_row(
            "SELECT a.prefs, s.prefs FROM preview_tokens p JOIN admin_sessions s ON s.token_hash = p.session
             JOIN admins a ON a.id = s.admin_id WHERE p.token_hash = ?1",
            [sha256_hex(token)],
            |r| Ok(merged_prefs(&r.get::<_, String>(0)?, &r.get::<_, String>(1)?)),
        )
        .ok()?;
    prefs["lang"].as_str().and_then(crate::i18n::Lang::parse)
}

/// Whom the admin picked to see the preview of `system` as (their session's `as_<system>`): a member's id,
/// `tag:<role>` for a stand-in with that one role, `out` for nobody signed in, or nothing (or `all`) for the
/// stand-in with every role.
pub fn preview_as(ledger: &Connection, token: &str, system: &str) -> Option<String> {
    let prefs = ledger
        .query_row(
            "SELECT a.prefs, s.prefs FROM preview_tokens p JOIN admin_sessions s ON s.token_hash = p.session
             JOIN admins a ON a.id = s.admin_id WHERE p.token_hash = ?1",
            [sha256_hex(token)],
            |r| Ok(merged_prefs(&r.get::<_, String>(0)?, &r.get::<_, String>(1)?)),
        )
        .ok()?;
    prefs[format!("as_{system}")].as_str().filter(|v| *v != "all").map(String::from)
}

/// The system whose pages a preview token shows.
pub fn preview_system(ledger: &Connection, token: &str) -> String {
    ledger
        .query_row("SELECT system FROM preview_tokens WHERE token_hash = ?1", [sha256_hex(token)], |r| r.get::<_, Option<String>>(0))
        .ok()
        .flatten()
        .unwrap_or_else(|| crate::systems::SITE.to_string())
}

/// The admin a preview token was made for, as an actor with the surfaces they have now.
pub fn preview_actor(ledger: &Connection, token: &str) -> Option<auth::Actor> {
    ledger.query_row(
        "SELECT a.email, a.role, a.ends FROM preview_tokens p JOIN admin_sessions s ON s.token_hash = p.session
         JOIN admins a ON a.id = s.admin_id WHERE p.token_hash = ?1",
        [sha256_hex(token)],
        |r| Ok(auth::admin_actor(&r.get::<_, String>(0)?, &r.get::<_, String>(1)?, crate::reach::parse(r.get(2)?))),
    )
    .ok()
}

/// Whether a preview token was made for the admin session `session` (its token's hash).
pub fn preview_of(ledger: &Connection, token: &str, session: &str) -> bool {
    ledger.query_row("SELECT 1 FROM preview_tokens WHERE token_hash = ?1 AND session = ?2", [sha256_hex(token), session.to_string()], |_| Ok(())).is_ok()
}

/// Stores one string preference on the admin account, kept across sessions.
pub fn set_admin_pref(ledger: &Connection, admin_id: i64, key: &str, value: &str) -> Result<(), String> {
    set_pref_in(ledger, "admins", "id", crate::db::Value::Integer(admin_id), key, value)
}

/// Stores one string preference in the session's `prefs`.
pub fn set_pref(ledger: &Connection, token_hash: &str, key: &str, value: &str) -> Result<(), String> {
    set_pref_in(ledger, "admin_sessions", "token_hash", crate::db::Value::Text(token_hash.into()), key, value)
}

/// Sets one preference in the `prefs` of the row of `table` whose `column` is `id`, if there is such a row.
fn set_pref_in(ledger: &Connection, table: &str, column: &str, id: crate::db::Value, key: &str, value: &str) -> Result<(), String> {
    let db = |e: crate::db::Error| format!("保存偏好失败：{e}");
    let prefs: Option<String> = ledger.query_row(&format!("SELECT prefs FROM {table} WHERE {column} = ?1"), [&id], |r| r.get(0)).optional().map_err(db)?;
    let Some(prefs) = prefs else { return Ok(()) };
    ledger.execute(&format!("UPDATE {table} SET prefs = ?1 WHERE {column} = ?2"), params![with_pref(&prefs, key, value), id]).map(drop).map_err(db)
}

pub fn check_csrf(user: &AdminUser, form_token: &str) -> Result<(), StatusCode> {
    if constant_eq(user.csrf.as_bytes(), form_token.as_bytes()) {
        Ok(())
    } else {
        Err(StatusCode::FORBIDDEN)
    }
}

/// The sessions admin `id` has now, by the name their conversations go by (`chat::reset`): asked before the
/// sessions are ended, so a turn their assistant is on ends too.
// ponytail: `cms-harness admin <email>` on the command line is another process and cannot end a running turn;
// it stops at the turn's own cap. Check the session in `chat::halted` if that ever matters.
pub fn tokens_of(ledger: &Connection, id: i64) -> Vec<String> {
    let Ok(mut q) = ledger.prepare("SELECT token_hash FROM admin_sessions WHERE admin_id = ?1") else { return vec![] };
    q.query_map([id], |r| r.get(0)).map(|rows| rows.flatten().collect()).unwrap_or_default()
}

/// Sets a new password and ends every other session of this admin.
pub fn change_password(ledger: &Connection, admin_id: i64, old: &str, new: &str, keep_token_hash: &str) -> Result<(), String> {
    let db = |e: crate::db::Error| format!("读取数据库失败：{e}");
    let hash: String = ledger
        .query_row("SELECT password_hash FROM admins WHERE id = ?1", [admin_id], |r| r.get(0))
        .optional()
        .map_err(db)?
        .ok_or("这个管理员账号已不存在，请重新登录。")?;
    // Five wrong tries in 15 minutes, then none: a session someone else holds is not a way to guess the password
    // (and each try is a hash, made while the caller holds the database).
    let key = format!("old-password:{admin_id}");
    let tried: i64 = ledger.query_row("SELECT count(*) FROM login_attempts WHERE key = ?1 AND at > datetime('now', '-15 minutes')", [&key], |r| r.get(0)).map_err(db)?;
    if tried >= 5 {
        return Err("原密码输错太多次了：请 15 分钟后再试。".into());
    }
    if !auth::verify_password(&hash, old) {
        ledger.execute("INSERT INTO login_attempts(key) VALUES (?1)", [&key]).map_err(db)?;
        return Err("原密码不正确，请重新输入。".into());
    }
    if new.chars().count() < 8 {
        return Err("新密码至少要 8 个字符，请换一个更长的密码。".into());
    }
    ledger.execute("UPDATE admins SET password_hash = ?1 WHERE id = ?2", params![auth::hash_password(new), admin_id]).map_err(db)?;
    ledger.execute("DELETE FROM admin_sessions WHERE admin_id = ?1 AND token_hash != ?2", params![admin_id, keep_token_hash]).map_err(db)?;
    // Whoever had the old password may have had a browser the account was known by.
    auth::forget_devices(ledger, &format!("admin:{admin_id}")).map_err(db)?;
    // Or a chat app paired with the account: its worker stops when it finds the connection gone.
    ledger.execute("DELETE FROM connections WHERE admin_id = ?1", [admin_id]).map_err(db)?;
    Ok(())
}

/// The cookie that leaves a browser its token. Scripts cannot read it, another site cannot make the browser send
/// it, and it goes back to one address only: the login it is for.
pub fn device_cookie(token: &str, secure: bool) -> String {
    format!("{DEVICE_COOKIE}={token}; HttpOnly; SameSite=Strict; Path=/admin/login; Max-Age={}{}", auth::DEVICE_DAYS * 24 * 3600, if secure { "; Secure" } else { "" })
}

/// The `Set-Cookie` value for a new session.
pub fn session_cookie(token: &str, secure: bool) -> String {
    format!("{COOKIE}={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age={MAX_AGE}{}", if secure { "; Secure" } else { "" })
}

/// The `Set-Cookie` value that removes the session cookie.
pub fn clear_cookie(secure: bool) -> String {
    format!("{COOKIE}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0{}", if secure { "; Secure" } else { "" })
}
