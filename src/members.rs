//! Member accounts: the website's own visitors who sign up and log in. Separate from admins in every way:
//! their own table, sessions, cookie and rate limits. A member session never grants anything in the admin.

use crate::auth::{self, random_hex, sha256_hex, Actor};
use crate::changes::{self, Target};
use crate::schema::{CollectionDef, FieldDef, FieldType};
use crate::db::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::sync::LazyLock;

pub const COOKIE: &str = "hc_member";
pub const MIN_PASSWORD: usize = 10;
/// The shortest password that may be set for a member by someone else (a function's `members.create` and
/// `members.setPassword`: a staff screen handing out accounts). Shorter than what a stranger signing up must
/// pick: who gets such an account is decided by the function, and guesses at a login are still counted.
pub const MIN_SET_PASSWORD: usize = 6;
pub(crate) const MAX_SIGNUPS_PER_HOUR: i64 = 10;
pub(crate) const MAX_SIGNUPS_ALL_PER_HOUR: i64 = 600;
pub const BAD_LOGIN: &str = "邮箱或密码不正确。";
pub const LOCKED: &str = "这个账号密码错了好几次，请过 5 分钟再试。";
/// A right password for an account that is turned off.
pub const DISABLED: &str = "这个账号已被停用。";
/// Asked of something only a logged-in member may do, by a request that brings no live session.
pub const NOT_LOGGED_IN: &str = "请先登录。";
/// A password change whose old password was wrong.
pub const WRONG_PASSWORD: &str = "原密码不正确。";
/// A sign-up for an email that has an account on the surface already.
pub const TAKEN: &str = "这个邮箱已经注册过了，请直接登录。";
/// The name the built-in pseudo-collection of members goes by in `set_view`. It starts with `_`, which no real
/// collection name may, so it never collides with a collection called `members`.
pub const MEMBERS: &str = "_members";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    pub id: i64,
    pub email: String,
    pub name: String,
    /// Attributes a builder gave this member (`{"kind": "teacher"}`): the kernel gives them no meaning; rules,
    /// the door of a surface, pages and functions read them.
    pub data: Value,
    /// The surface the account belongs to (`""`: the site). An account is one surface's: on another surface's
    /// pages and functions it is nobody (`ends::accounts_of` says whose accounts a surface takes).
    pub surface: String,
}

impl Member {
    /// The member as a surface whose accounts are `owner`'s sees them: themselves, or nobody.
    pub fn on(self, owner: &str) -> Option<Member> {
        (self.surface == owner).then_some(self)
    }
}

/// Attribute names a member cannot carry: what the member already is, and what must never be readable.
const NOT_ATTRIBUTES: [&str; 8] = ["id", "email", "name", "password", "password_hash", "status", "end", "tags"];
pub(crate) const MAX_ATTRIBUTES: usize = 30;

/// Whether `key` may name an attribute.
pub fn attribute_name(key: &str) -> bool {
    crate::schema::valid_name(key) && !NOT_ATTRIBUTES.contains(&key)
}

fn db(e: crate::db::Error) -> String {
    format!("读取数据库失败：{e}")
}


/// Whether visitors can sign up and log in: live means published, `effective` also counts a pending draft (the
/// admin shows Members as soon as the chat turns login on).
pub fn login_enabled(conn: &Connection, effective: bool) -> bool {
    changes::setting(conn, "member_login", effective) == json!(true)
}

/// Whether a visitor can make their own account. On wherever login is, unless it was turned off: a site whose
/// accounts are all handed out (by a function's `members.create`) has no sign-up page.
pub fn signup_enabled(conn: &Connection, effective: bool) -> bool {
    login_enabled(conn, effective) && changes::setting(conn, "member_signup", effective) != json!(false)
}

/// Opens or closes sign-up by visitors as a draft; it goes live with the next release.
pub fn set_signup(conn: &Connection, actor: &Actor, enabled: bool, note: &str) -> Result<Value, String> {
    let target = Target::Setting("member_signup".into());
    changes::save_draft(conn, actor, &target, &json!(enabled), note)?;
    Ok(json!({ "signup": enabled, "status": changes::target_status(conn, &target)? }))
}

/// Turns member login on or off as a draft; it goes live with the next release.
pub fn set_login(conn: &Connection, actor: &Actor, enabled: bool, note: &str) -> Result<Value, String> {
    let target = Target::Setting("member_login".into());
    changes::save_draft(conn, actor, &target, &json!(enabled), note)?;
    Ok(json!({ "enabled": enabled, "status": changes::target_status(conn, &target)? }))
}

/// The shape the admin's Members screen and `set_view` see for members. Not a real collection: rows come from
/// the `members` table and the password hash is never part of it.
pub fn members_def() -> CollectionDef {
    let field = |name: &str, title: &str, kind: FieldType, options: &[&str]| FieldDef {
        name: name.into(),
        title: title.into(),
        kind,
        required: false,
        unique: false,
        index: true,
        multiple: false,
        default: None,
        options: options.iter().map(|s| s.to_string()).collect(),
        target: None,
        translate: None,
    };
    let mut def: CollectionDef = serde_json::from_value(json!({ "name": MEMBERS, "title": "用户", "fields": [] })).expect("valid empty def");
    def.fields = vec![
        field("email", "邮箱", FieldType::Text, &[]),
        field("name", "名字", FieldType::Text, &[]),
        field("status", "状态", FieldType::Select, &["active", "disabled"]),
        field("created_at", "注册时间", FieldType::Date, &[]),
        field("last_login", "最近登录", FieldType::Date, &[]),
    ];
    def
}

fn check_email(email: &str) -> Result<String, String> {
    let e = auth::normalize_email(email);
    let (local, domain) = e.split_once('@').ok_or("邮箱格式不对。")?;
    if local.is_empty() || !domain.contains('.') || domain.starts_with('.') || domain.ends_with('.') || e.len() > 254 || e.contains(char::is_whitespace) {
        return Err("邮箱格式不对。".into());
    }
    Ok(e)
}

/// What an account that is handed out may be called: an email, or a plain name for someone with no mailbox
/// (`laoli`, `小周`). Kept as emails are, in lower case; 2 to 40 characters with no space in them. A visitor
/// signing up is still asked for an email.
fn check_account(name: &str) -> Result<String, String> {
    let n = auth::normalize_email(name);
    if n.contains('@') {
        return check_email(&n);
    }
    if !(2..=40).contains(&n.chars().count()) || n.chars().any(char::is_whitespace) || crate::schema::unseen(&n) {
        return Err("账号要是一个邮箱，或者 2 到 40 个字、中间没有空格的名字。".into());
    }
    Ok(n)
}

/// The attribute a member's tags are kept in, as text joined by `、` (`销售、仓库`): what a surface's People page
/// writes and its functions read (`req.member.tag`). An attribute like any other: rules and pages see it too.
pub const TAGS: &str = "tag";
/// What separates tags in that text when it is read: whatever a hand may have typed between them.
pub const TAG_BREAKS: [char; 9] = ['、', ',', '，', ';', '；', '+', '/', '|', '\\'];

/// The tags in a member's attributes (`data`, or a member as `member_json` gives one).
pub fn tags_of(data: &Value) -> Vec<String> {
    let text = data[TAGS].as_str().unwrap_or_default();
    let mut out: Vec<String> = vec![];
    for t in text.split(|c: char| c.is_whitespace() || TAG_BREAKS.contains(&c)).filter(|t| !t.is_empty()) {
        if !out.iter().any(|o| o == t) {
            out.push(t.to_string());
        }
    }
    out
}

/// Sets which of a surface's tags (`of_end`) a member carries: `on`, in the surface's order. The tags they carry
/// from other surfaces stay as they are. Disabled members too: what they carry is waiting when they come back.
pub fn set_tags(conn: &Connection, id: i64, of_end: &[String], on: &[String]) -> Result<Value, String> {
    if let Some(stray) = on.iter().find(|t| !of_end.contains(t)) {
        return Err(format!("这个端没有“{stray}”这个标签：它的标签是 {}。", of_end.join("、")));
    }
    let stored: Option<String> = conn.query_row("SELECT data FROM members WHERE id = ?1", [id], |r| r.get(0)).optional().map_err(db)?;
    let data: Value = serde_json::from_str(&stored.ok_or_else(|| format!("没有编号为 {id} 的用户。"))?).unwrap_or_default();
    let mut tags: Vec<String> = tags_of(&data).into_iter().filter(|t| !of_end.contains(t)).collect();
    tags.extend(of_end.iter().filter(|t| on.contains(t)).cloned());
    let value = if tags.is_empty() { Value::Null } else { json!(tags.join("、")) };
    set_data(conn, id, &json!({ TAGS: value }))?;
    Ok(json!({ "id": id, "tags": tags }))
}

fn attempts(conn: &Connection, key: &str, window: &str) -> Result<i64, String> {
    conn.query_row(&format!("SELECT count(*) FROM member_attempts WHERE key = ?1 AND at > datetime('now', '{window}')"), [key], |r| r.get(0)).map_err(db)
}

fn note_attempt(conn: &Connection, keys: &[&str]) -> Result<(), String> {
    for k in keys {
        conn.execute("INSERT INTO member_attempts(key) VALUES (?1)", [k]).map_err(db)?;
    }
    Ok(())
}

fn open_session(conn: &Connection, member_id: i64) -> Result<String, String> {
    conn.execute("DELETE FROM member_sessions WHERE expires_at <= datetime('now')", []).map_err(db)?;
    let token = random_hex();
    conn.execute("INSERT INTO member_sessions(token_hash, member_id, expires_at) VALUES (?1, ?2, datetime('now', '+30 days'))", params![sha256_hex(&token), member_id])
        .map_err(db)?;
    conn.execute("UPDATE members SET last_login = datetime('now') WHERE id = ?1", [member_id]).map_err(db)?;
    Ok(token)
}

/// Creates a member and logs them in; returns the session token. `client` is the caller's address key.
pub fn signup(conn: &Connection, email: &str, password: &str, name: &str, client: &str) -> Result<String, String> {
    let email = signup_begin(conn, email, password, client, "")?;
    signup_finish(conn, &email, &auth::hash_password(password), name, "")
}

/// Everything a sign-up checks before the slow hashing: the rate limit (the attempt is counted now), the email's
/// shape, the password's length and that the email is free on `surface`. Returns the normalised email.
/// One commit: the old attempts cleared and this one counted. A sign-up refused before it is counted keeps nothing;
/// one for an email that is taken keeps its count, or asking would tell anyone which emails have accounts.
pub fn signup_begin(conn: &Connection, email: &str, password: &str, client: &str, surface: &str) -> Result<String, String> {
    let whole = conn.savepoint("hc_signup_begin").map_err(db)?;
    let begun = signup_counted(conn, email, password, client, surface);
    if begun.is_ok() || begun.as_ref().is_err_and(|e| e == TAKEN) {
        whole.release().map_err(db)?;
    }
    begun
}

fn signup_counted(conn: &Connection, email: &str, password: &str, client: &str, surface: &str) -> Result<String, String> {
    conn.execute("DELETE FROM member_attempts WHERE at <= datetime('now', '-1 hour')", []).map_err(db)?;
    let client_key = format!("signup:{client}");
    if attempts(conn, &client_key, "-1 hour")? >= MAX_SIGNUPS_PER_HOUR {
        return Err("注册太频繁，请过一会儿再试。".into());
    }
    // From every address together: a crowd of addresses making accounts is held to a pace a real rush still fits.
    let all: i64 = conn.query_row("SELECT count(*) FROM member_attempts WHERE key LIKE 'signup:%' AND at > datetime('now', '-1 hour')", [], |r| r.get(0)).map_err(db)?;
    if all >= MAX_SIGNUPS_ALL_PER_HOUR {
        return Err("现在注册的人太多了，请过一会儿再试。".into());
    }
    let email = check_email(email)?;
    if password.chars().count() < MIN_PASSWORD {
        return Err(format!("密码至少 {MIN_PASSWORD} 个字符。"));
    }
    note_attempt(conn, &[&client_key])?;
    // ponytail: says the email is taken; a CMS sign-up form usually does, at the cost of revealing who registered.
    let taken: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM members WHERE email = ?1 AND surface = ?2)", params![&email, surface], |r| r.get(0)).map_err(db)?;
    if taken {
        return Err(TAKEN.into());
    }
    Ok(email)
}

/// Makes an account's name unique on its surface, not in the whole environment: two surfaces may each have an
/// `admin`. A database from before had it unique everywhere, written into the table itself: SQLite's table is
/// made again without it (as SQLite says to change a table, its sessions kept).
pub fn one_name_per_surface(conn: &Connection) -> anyhow::Result<()> {
    let sql: String = conn.query_row("SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'members'", [], |r| r.get(0))?;
    if let (Some(open), true) = (sql.find('('), sql.contains("email TEXT NOT NULL UNIQUE")) {
        let made = format!("CREATE TABLE members_new{}", sql[open..].replacen("email TEXT NOT NULL UNIQUE", "email TEXT NOT NULL", 1));
        let seq = conn.last_id("members")?;
        // Foreign keys are off while the table is away, or dropping it would take every session with it.
        conn.execute_batch("PRAGMA foreign_keys = OFF;")?;
        // One transaction that is kept only if every account and every column is still there (`store::guarded`).
        let rebuilt = crate::store::guarded(conn, |conn| {
            Ok(conn.execute_batch(&format!("{made}; INSERT INTO members_new SELECT * FROM members; DROP TABLE members; ALTER TABLE members_new RENAME TO members;"))?)
        });
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        rebuilt?;
        if let Some(n) = seq {
            conn.set_last_id("members", n)?;
        }
    }
    Ok(conn.execute_batch("CREATE UNIQUE INDEX IF NOT EXISTS members_account ON members(surface, email);")?)
}

/// Stores the member, an account of `surface`, with its hash (made outside the database lock) and opens a session:
/// one commit, all of it or nothing.
pub fn signup_finish(conn: &Connection, email: &str, password_hash: &str, name: &str, surface: &str) -> Result<String, String> {
    let name: String = name.trim().chars().take(80).collect();
    let whole = conn.savepoint("hc_signup").map_err(db)?;
    let token = match conn.query_row("INSERT INTO members(email, password_hash, name, surface) VALUES (?1, ?2, ?3, ?4) RETURNING id", params![email, password_hash, name, surface], |r| r.get::<_, i64>(0)) {
        Ok(id) => {
            crate::hooks::fire(conn, "member", &format!("新会员注册：{email}"), json!({ "id": id, "email": email, "name": name, "end": surface }));
            open_session(conn, id)?
        }
        // Two sign-ups for one email raced past `signup_begin`.
        Err(e) if e.is_constraint() => return Err(TAKEN.into()),
        Err(e) => return Err(db(e)),
    };
    whole.release().map_err(db)?;
    Ok(token)
}

/// A member login in progress: the member to check against (id, hash, status) when the email is known, and the
/// attempt rows already counted for it.
pub struct Attempt {
    pub found: Option<(i64, String, String)>,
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
        self.found.as_ref().map(|(id, _, _)| format!("member:{id}"))
    }
}

/// Checks the limits and counts this attempt as a failure up front, so concurrent attempts are all counted;
/// `login_finish` removes the count when the password matches. The limits are the admins' (`auth::attempt`): an
/// address is locked out after its own failures, an email is only ever slowed. Wait `Attempt::wait` and verify
/// outside the database lock in between.
pub fn login_begin(conn: &Connection, email: &str, client: &str) -> Result<Attempt, String> {
    login_begin_known(conn, email, client, None, "")
}

/// `login_begin`, from a browser that presents the token it was left the last time it logged in (`device`): when
/// the token is this member's, the limits on strangers are not in its way (`auth::device_turn`). Only an account
/// of `surface` is found: another surface's reads as an email nobody has.
/// One commit: the old attempts cleared and this one counted. A refusal keeps nothing.
pub fn login_begin_known(conn: &Connection, email: &str, client: &str, device: Option<&str>, surface: &str) -> Result<Attempt, String> {
    let whole = conn.savepoint("hc_login_begin").map_err(db)?;
    let begun = login_counted(conn, email, client, device, surface)?;
    whole.release().map_err(db)?;
    Ok(begun)
}

fn login_counted(conn: &Connection, email: &str, client: &str, device: Option<&str>, surface: &str) -> Result<Attempt, String> {
    conn.execute("DELETE FROM member_attempts WHERE at <= datetime('now', '-1 hour')", []).map_err(db)?;
    let email = auth::normalize_email(email);
    let (email_key, client_key) = (format!("login:email:{email}"), format!("login:ip:{client}"));
    let found: Option<(i64, String, String)> = conn
        .query_row("SELECT id, password_hash, status FROM members WHERE email = ?1 AND surface = ?2", params![&email, surface], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()
        .map_err(db)?;
    let device = match &found {
        Some((id, _, _)) => auth::device_turn(conn, &format!("member:{id}"), device).map_err(db)?,
        None => None,
    };
    let (rows, wait) = match &device {
        Some(_) => ([0, 0], std::time::Duration::ZERO),
        None => match auth::attempt(conn, "member_attempts", &email_key, &client_key).map_err(db)? {
            auth::Turn::Go { rows, wait } => (rows, wait),
            auth::Turn::Locked => return Err(LOCKED.into()),
            auth::Turn::Busy => return Err(auth::BUSY.into()),
            auth::Turn::Crowded => return Err(auth::CROWDED.into()),
        },
    };
    Ok(Attempt { found, rows, wait, known: device.is_some(), device })
}

/// The hash to verify against when the email is unknown, so both failures take the same time.
pub fn dummy_hash() -> &'static str {
    static DUMMY: LazyLock<String> = LazyLock::new(|| auth::hash_password("cms-harness member dummy"));
    DUMMY.as_str()
}

/// Opens the session when the password matched. Unknown email and wrong password get the same message; the
/// failure was already counted by `login_begin`. `signed_in` does this and leaves the browser a token, as one commit.
pub fn login_finish(conn: &Connection, _email: &str, attempt: Attempt, ok: bool) -> Result<String, String> {
    match attempt.found {
        Some((id, _, status)) if ok && status == "active" => {
            // Only this attempt's own rows: the email's line stays as the guessers left it (`web::session::login_finish`).
            conn.execute("DELETE FROM member_attempts WHERE rowid IN (?1, ?2)", params![attempt.rows[0], attempt.rows[1]]).map_err(db)?;
            if let Some(device) = &attempt.device {
                auth::device_ok(conn, device).map_err(db)?;
            }
            open_session(conn, id)
        }
        Some((_, _, status)) if ok && status != "active" => {
            auth::failed(conn, "member_attempts", attempt.rows).map_err(db)?;
            Err(DISABLED.into())
        }
        _ => {
            auth::failed(conn, "member_attempts", attempt.rows).map_err(db)?;
            Err(BAD_LOGIN.into())
        }
    }
}

/// `login_finish` for a request, with what a browser is left to be known by next time (`auth::remember_device`,
/// presented: what it was left before): the session's token and that token (None when the one it has is still
/// good). One commit: the session, the token and the attempt's rows taken away; or the failure counted (a wrong
/// password, an account turned off). Nothing is kept when the database fails: the try stays counted from the first
/// commit, as being checked for 30 seconds, then as a wrong password.
pub fn signed_in(conn: &Connection, email: &str, attempt: Attempt, ok: bool, presented: Option<&str>) -> Result<(String, Option<String>), String> {
    let whole = conn.savepoint("hc_login").map_err(db)?;
    let member = attempt.who();
    let done = login_finish(conn, email, attempt, ok).map(|token| {
        // Not having one costs the browser nothing today: a failure here does not fail the login.
        let left = member.and_then(|member| auth::remember_device(conn, &member, presented).ok().flatten());
        (token, left)
    });
    if done.is_ok() || done.as_ref().is_err_and(|e| e == BAD_LOGIN || e == DISABLED) {
        whole.release().map_err(db)?;
    }
    done
}

/// `login_begin`, verify, `login_finish` in one go, without the wait, for callers that are not on a request path.
pub fn login(conn: &Connection, email: &str, password: &str, client: &str) -> Result<String, String> {
    let attempt = login_begin(conn, email, client)?;
    let ok = auth::verify_password(attempt.found.as_ref().map_or(dummy_hash(), |f| f.1.as_str()), password);
    login_finish(conn, email, attempt, ok)
}

/// A login a server function asks for (`members.login`), for an account of `surface`, from `client`: the limits of
/// `login_begin_known` (the same counts as the site's own login), the password checked, the session opened. The
/// token and the member; or the refusal. One that would have to wait its turn in the email's line is turned away
/// at once (`auth::BUSY`), uncounted: a function's run holds the writer, and must not hold it while it waits.
pub fn login_for_function(conn: &Connection, account: &str, password: &str, client: &str, surface: &str) -> Result<(String, Member), String> {
    let attempt = login_begin_known(conn, account, client, None, surface)?;
    if !attempt.wait.is_zero() {
        conn.execute("DELETE FROM member_attempts WHERE rowid IN (?1, ?2)", params![attempt.rows[0], attempt.rows[1]]).map_err(db)?;
        return Err(auth::BUSY.into());
    }
    let ok = auth::verify_password(attempt.found.as_ref().map_or(dummy_hash(), |f| f.1.as_str()), password);
    let token = login_finish(conn, account, attempt, ok)?;
    let member = from_token(conn, &token).ok_or(BAD_LOGIN)?;
    Ok((token, member))
}

/// Counts a wrong password again, as `login_begin_known` and `login_finish` count one: for a function's login whose
/// run was then undone (an answer of 400 and up undoes everything a run wrote), so that a refusal never undoes the
/// count that leads to a lockout.
pub fn count_failed_login(conn: &Connection, account: &str, client: &str, surface: &str) -> Result<(), String> {
    // One commit: counted and decided wrong at once.
    let whole = conn.savepoint("hc_login_failed").map_err(db)?;
    match login_begin_known(conn, account, client, None, surface) {
        Ok(attempt) => auth::failed(conn, "member_attempts", attempt.rows).map_err(db)?,
        // Locked already, or too many at once: nothing more to count.
        Err(_) => return Ok(()),
    }
    whole.release().map_err(db)
}

/// Ends every session of the member whose session `token` is, and forgets the browsers they are known by: a lost
/// phone, a computer left logged in. How many sessions ended; None when `token` is no live session.
pub fn logout_everywhere(conn: &Connection, token: &str) -> Result<Option<usize>, String> {
    let Some(m) = from_token(conn, token) else { return Ok(None) };
    // One commit: the sessions and the browsers it knows.
    let whole = conn.savepoint("hc_logout").map_err(db)?;
    let ended = conn.execute("DELETE FROM member_sessions WHERE member_id = ?1", [m.id]).map_err(db)?;
    auth::forget_devices(conn, &format!("member:{}", m.id)).map_err(db)?;
    whole.release().map_err(db)?;
    Ok(Some(ended))
}

/// A member changing their password, under way (`password_begin`): whose, the hash the old password is checked
/// against, and the attempt rows already counted for it.
pub struct PasswordChange {
    id: i64,
    pub hash: String,
    rows: [i64; 2],
    /// How long the caller holds this before it checks the old password (see `auth::attempt`).
    pub wait: std::time::Duration,
}

/// A member changes their password from one of their sessions (`token`). The old password is asked under a
/// login's limits and on the same counts, counted up front as a failure: a session in the wrong hands is no way
/// to guess the password. Check the old password outside the database lock, then `password_finish`.
/// One commit: the old attempts cleared and this one counted. A refusal keeps nothing.
pub fn password_begin(conn: &Connection, token: &str, client: &str) -> Result<PasswordChange, String> {
    let whole = conn.savepoint("hc_password_begin").map_err(db)?;
    let begun = password_counted(conn, token, client)?;
    whole.release().map_err(db)?;
    Ok(begun)
}

fn password_counted(conn: &Connection, token: &str, client: &str) -> Result<PasswordChange, String> {
    let Some(m) = from_token(conn, token) else { return Err(NOT_LOGGED_IN.into()) };
    conn.execute("DELETE FROM member_attempts WHERE at <= datetime('now', '-1 hour')", []).map_err(db)?;
    let (rows, wait) = match auth::attempt(conn, "member_attempts", &format!("login:email:{}", m.email), &format!("login:ip:{client}")).map_err(db)? {
        auth::Turn::Go { rows, wait } => (rows, wait),
        auth::Turn::Locked => return Err(LOCKED.into()),
        auth::Turn::Busy => return Err(auth::BUSY.into()),
        auth::Turn::Crowded => return Err(auth::CROWDED.into()),
    };
    let hash: String = conn.query_row("SELECT password_hash FROM members WHERE id = ?1", [m.id], |r| r.get(0)).map_err(db)?;
    Ok(PasswordChange { id: m.id, hash, rows, wait })
}

/// Finishes a password change: `ok` says whether the old password was right, `new_hash` is the new one's. The
/// session it was changed from goes on; every other one ends, and no browser is known for the member any more.
/// One commit: all of that, or the wrong old password counted. Nothing is kept when the database fails.
pub fn password_finish(conn: &Connection, token: &str, change: PasswordChange, ok: bool, new_hash: &str) -> Result<(), String> {
    let whole = conn.savepoint("hc_password").map_err(db)?;
    let done = password_decided(conn, token, change, ok, new_hash);
    if done.is_ok() || done.as_ref().is_err_and(|e| e == WRONG_PASSWORD) {
        whole.release().map_err(db)?;
    }
    done
}

fn password_decided(conn: &Connection, token: &str, change: PasswordChange, ok: bool, new_hash: &str) -> Result<(), String> {
    if !ok {
        auth::failed(conn, "member_attempts", change.rows).map_err(db)?;
        return Err(WRONG_PASSWORD.into());
    }
    let PasswordChange { id, rows, .. } = change;
    conn.execute("DELETE FROM member_attempts WHERE rowid IN (?1, ?2)", params![rows[0], rows[1]]).map_err(db)?;
    conn.execute("UPDATE members SET password_hash = ?2 WHERE id = ?1", params![id, new_hash]).map_err(db)?;
    conn.execute("DELETE FROM member_sessions WHERE member_id = ?1 AND token_hash != ?2", params![id, sha256_hex(token)]).map_err(db)?;
    auth::forget_devices(conn, &format!("member:{id}")).map_err(db)
}

pub fn logout(conn: &Connection, token: &str) {
    let _ = conn.execute("DELETE FROM member_sessions WHERE token_hash = ?1", [sha256_hex(token)]);
}

/// The member behind a session token, if the session is live and the member active.
pub fn from_token(conn: &Connection, token: &str) -> Option<Member> {
    conn.query_row(
        "SELECT m.id, m.email, m.name, m.data, m.surface FROM member_sessions s JOIN members m ON m.id = s.member_id
         WHERE s.token_hash = ?1 AND s.expires_at > datetime('now') AND m.status = 'active'",
        [sha256_hex(token)],
        row_member,
    )
    .optional()
    .ok()
    .flatten()
}

fn row_member(r: &crate::db::Row) -> crate::db::Result<Member> {
    let data: String = r.get(3)?;
    Ok(Member { id: r.get(0)?, email: r.get(1)?, name: r.get(2)?, data: serde_json::from_str(&data).unwrap_or_else(|_| json!({})), surface: r.get(4)? })
}

/// The member behind a session token as the page or function at site path `at` sees them: an account of the
/// surface whose accounts it takes, or nobody. No path at all (`""`) is a request that names no page, as an app
/// sends them (`web::members::sent_from`): it said whose accounts it meant when it signed in, and its session is
/// that account wherever it asks from.
pub fn at(conn: &Connection, token: &str, at: &str) -> Option<Member> {
    let member = from_token(conn, token)?;
    if at.is_empty() {
        return Some(member);
    }
    member.on(&crate::ends::accounts_at(conn, at.trim_start_matches('/'), false))
}

/// An active member by id.
pub fn by_id(conn: &Connection, id: i64) -> Option<Member> {
    conn.query_row("SELECT id, email, name, data, surface FROM members WHERE id = ?1 AND status = 'active'", [id], row_member).optional().ok().flatten()
}

/// A member as pages, functions and rules see them: their attributes, then who they are on top.
pub fn member_json(m: &Member) -> Value {
    let mut out = if m.data.is_object() { m.data.clone() } else { json!({}) };
    out["id"] = json!(m.id);
    out["email"] = json!(m.email);
    out["name"] = json!(m.name);
    // The surface the account is one of: a rule can keep something to one surface's accounts (`member.end == 'shop'`).
    out["end"] = json!(m.surface);
    // The tags as a list beside the text they are kept in (`tag`): `'teacher' in member.tags`.
    out["tags"] = json!(tags_of(&m.data));
    out
}

/// A member to try a page or a function as (`check_page`, `run_function`): exactly what was given, laid over
/// what is stored when `id` names a member, so a door, a rule and a template are all asked about one person.
pub fn tried(conn: &Connection, given: &Value) -> Value {
    match given["id"].as_i64().and_then(|id| by_id(conn, id)) {
        Some(m) => crate::access::merged(&member_json(&m), given),
        None => given.clone(),
    }
}

/// Sets attributes on a member: the given keys change, a null removes one, the rest stay. At once, like
/// disabling a member: accounts are not drafts.
pub fn set_data(conn: &Connection, id: i64, patch: &Value) -> Result<Value, String> {
    let patch = patch.as_object().ok_or("属性要是一个对象，比如 {\"kind\": \"teacher\"}；值写 null 是去掉这个属性。")?;
    let stored: Option<String> = conn.query_row("SELECT data FROM members WHERE id = ?1", [id], |r| r.get(0)).optional().map_err(db)?;
    let mut data: serde_json::Map<String, Value> = serde_json::from_str(&stored.ok_or_else(|| format!("没有编号为 {id} 的用户。"))?).unwrap_or_default();
    patched(&mut data, patch)?;
    let data = Value::Object(data);
    conn.execute("UPDATE members SET data = ?2 WHERE id = ?1", params![id, data.to_string()]).map_err(db)?;
    Ok(json!({ "id": id, "data": data }))
}

/// An attribute's value as an admin's form sends it, which is as text: true, false, a number, or the text. One
/// that was text (`had`) stays text whatever it reads like: a staff code `007` a function kept is not the number
/// 7 once the form it was shown in is saved, with every attribute in it sent back. `nan` and `inf` are words.
pub fn typed_attribute(text: &str, had: Option<&Value>) -> Value {
    match text {
        _ if had.is_some_and(Value::is_string) => json!(text),
        "true" => json!(true),
        "false" => json!(false),
        t => t.parse::<i64>().map(Value::from).ok().or_else(|| t.parse::<f64>().ok().filter(|n| n.is_finite()).map(Value::from)).unwrap_or_else(|| json!(t)),
    }
}

/// `data` with `patch` laid over it, or why an attribute in it will not do.
fn patched(data: &mut serde_json::Map<String, Value>, patch: &serde_json::Map<String, Value>) -> Result<(), String> {
    for (key, value) in patch {
        if !attribute_name(key) {
            return Err(format!("属性名“{key}”不能用：属性名用小写字母开头，后接小写字母、数字或下划线，并且不能是 {}。", NOT_ATTRIBUTES.join("、")));
        }
        match value {
            Value::Null => {
                data.remove(key);
            }
            Value::String(s) if s.chars().count() > 200 => return Err(format!("属性“{key}”的值太长：最多 200 个字符。")),
            Value::String(_) | Value::Number(_) | Value::Bool(_) => {
                data.insert(key.clone(), value.clone());
            }
            _ => return Err(format!("属性“{key}”的值要是文字、数字或是否，不能是列表或对象。")),
        }
    }
    if data.len() > MAX_ATTRIBUTES {
        return Err(format!("一个用户的属性最多 {MAX_ATTRIBUTES} 个。"));
    }
    Ok(())
}

/// Members for the admin and the `list_members` tool. Never includes password hashes.
/// `surface`: only that surface's accounts (`""`: the site's); none: every account there is.
pub fn list(conn: &Connection, status: Option<&str>, query: Option<&str>, limit: i64, offset: i64, surface: Option<&str>) -> Result<Value, String> {
    let status = status.filter(|s| !s.is_empty());
    if let Some(s) = status {
        if s != "active" && s != "disabled" {
            return Err("status 只能是 active 或 disabled。".into());
        }
    }
    // What was typed is matched as it is: `_` and `%` are LIKE's wildcards and a common part of an address. The
    // escape is named: Postgres escapes with a backslash unasked, SQLite with nothing.
    let like = query.map(str::trim).filter(|q| !q.is_empty()).map(|q| format!("%{}%", q.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")));
    let limit = limit.clamp(1, 200);
    let filter = "(?1 IS NULL OR status = ?1) AND (?2 IS NULL OR email LIKE ?2 ESCAPE '\\' OR name LIKE ?2 ESCAPE '\\') AND (?3 IS NULL OR surface = ?3)";
    let total: i64 = conn.query_row(&format!("SELECT count(*) FROM members WHERE {filter}"), params![status, like, surface], |r| r.get(0)).map_err(db)?;
    let mut st = conn
        .prepare(&format!("SELECT id, email, name, status, created_at, last_login, data, surface FROM members WHERE {filter} ORDER BY id DESC LIMIT ?4 OFFSET ?5"))
        .map_err(db)?;
    let rows = st
        .query_map(params![status, like, surface, limit, offset.max(0)], |r| {
            Ok(json!({ "id": r.get::<_, i64>(0)?, "email": r.get::<_, String>(1)?, "name": r.get::<_, String>(2)?, "status": r.get::<_, String>(3)?,
                "created_at": r.get::<_, String>(4)?, "last_login": r.get::<_, Option<String>>(5)?,
                "data": serde_json::from_str::<Value>(&r.get::<_, String>(6)?).unwrap_or_else(|_| json!({})), "end": r.get::<_, String>(7)? }))
        })
        .map_err(db)?;
    let items: Vec<Value> = rows.collect::<Result<_, _>>().map_err(db)?;
    Ok(json!({ "items": items, "total": total }))
}

/// The people of `surface` (`""`: the site's, or a system's one list) as a server function lists them
/// (`members.list`): what `member_json` gives, with `status`, `created_at` and `last_login`; never a password hash.
/// `tag`: only those who carry it.
// ponytail: with a tag, every account of the surface is read and the tag matched here (tags are text in `data`);
// a table of tags if a surface ever has many thousands of people.
pub fn list_people(conn: &Connection, surface: &str, tag: Option<&str>, status: Option<&str>, query: Option<&str>, limit: i64, offset: i64) -> Result<Value, String> {
    let status = status.filter(|s| !s.is_empty());
    if status.is_some_and(|s| s != "active" && s != "disabled") {
        return Err("status 只能是 active 或 disabled。".into());
    }
    let like = query.map(str::trim).filter(|q| !q.is_empty()).map(|q| format!("%{}%", q.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")));
    let (limit, offset) = (limit.clamp(1, 200) as usize, offset.max(0) as usize);
    let mut st = conn
        .prepare("SELECT id, email, name, data, surface, status, created_at, last_login FROM members WHERE surface = ?1 AND (?2 IS NULL OR status = ?2) AND (?3 IS NULL OR email LIKE ?3 ESCAPE '\\' OR name LIKE ?3 ESCAPE '\\') ORDER BY id")
        .map_err(db)?;
    let rows = st
        .query_map(params![surface, status, like], |r| Ok((row_member(r)?, r.get::<_, String>(5)?, r.get::<_, String>(6)?, r.get::<_, Option<String>>(7)?)))
        .map_err(db)?;
    let (mut items, mut total) = (vec![], 0usize);
    for row in rows {
        let (m, status, created, last) = row.map_err(db)?;
        if tag.is_some_and(|t| !tags_of(&m.data).iter().any(|x| x == t)) {
            continue;
        }
        total += 1;
        if total > offset && items.len() < limit {
            let mut v = member_json(&m);
            (v["status"], v["created_at"], v["last_login"]) = (json!(status), json!(created), json!(last));
            items.push(v);
        }
    }
    Ok(json!({ "items": items, "total": total, "more": offset + items.len() < total }))
}

/// The hash of a password someone else sets for a member, or why it will not do. Slow on purpose (Argon2): made
/// before the database is asked anything.
pub fn password_to_set(password: &str) -> Result<String, String> {
    if password.chars().count() < MIN_SET_PASSWORD {
        return Err(format!("密码至少 {MIN_SET_PASSWORD} 个字符。"));
    }
    Ok(auth::hash_password(password))
}

/// Makes a member on someone else's word (a function's `members.create`): no session is opened and sign-up's
/// pace does not apply, since no visitor is asking. `given`: `email` (an email, or a plain account name: see
/// `check_account`), optionally `name`; every other key is an
/// attribute, checked as `set_data` checks them (`password` is not one: it came as `password_hash`, from
/// `password_to_set`). The account is one of `surface`'s. Returns the new member's id.
pub fn create(conn: &Connection, given: &Value, password_hash: &str, surface: &str) -> Result<i64, String> {
    let given = given.as_object().ok_or("members.create 要一个对象：{email, password, name}，其余的键是这个会员的属性。")?;
    let text = |key: &str| given.get(key).and_then(Value::as_str).unwrap_or_default();
    let email = check_account(text("email"))?;
    let name: String = text("name").trim().chars().take(80).collect();
    // Checked before anything is stored: an account refused for an attribute is not left behind.
    let mut data = serde_json::Map::new();
    patched(&mut data, &given.iter().filter(|(k, _)| !["email", "password", "name"].contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect())?;
    // Asked first, so a name already taken uses up no number (Postgres gives one to a refused insert too).
    let taken: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM members WHERE email = ?1 AND surface = ?2)", params![&email, surface], |r| r.get(0)).map_err(db)?;
    if taken {
        return Err("这个账号已经有人用了。".into());
    }
    let made = conn.query_row("INSERT INTO members(email, password_hash, name, data, surface) VALUES (?1, ?2, ?3, ?4, ?5) RETURNING id", params![email, password_hash, name, Value::Object(data).to_string(), surface], |r| r.get::<_, i64>(0));
    match made {
        Ok(id) => Ok(id),
        Err(e) if e.is_constraint() => Err("这个账号已经有人用了。".into()),
        Err(e) => Err(db(e)),
    }
}

/// Gives a member a new password on someone else's word (a function's `members.setPassword`: the member forgot
/// theirs). Every session they had ends, as when they change it themselves.
pub fn set_password(conn: &Connection, id: i64, password_hash: &str) -> Result<(), String> {
    if conn.execute("UPDATE members SET password_hash = ?2 WHERE id = ?1", params![id, password_hash]).map_err(db)? == 0 {
        return Err(format!("没有编号为 {id} 的用户。"));
    }
    conn.execute("DELETE FROM member_sessions WHERE member_id = ?1", [id]).map_err(db)?;
    auth::forget_devices(conn, &format!("member:{id}")).map_err(db)?;
    Ok(())
}

/// A member whatever their status, as a function that manages accounts sees them: `status` says whether they
/// are disabled (`by_id` does not find those).
pub fn any_by_id(conn: &Connection, id: i64) -> Option<Value> {
    let found = conn.query_row("SELECT id, email, name, data, surface, status FROM members WHERE id = ?1", [id], |r| Ok((row_member(r)?, r.get::<_, String>(5)?))).optional().ok().flatten();
    found.map(|(m, status)| {
        let mut v = member_json(&m);
        v["status"] = json!(status);
        v
    })
}

/// Disables or re-enables a member; disabling ends their sessions at once.
/// Moves an account to `surface` (`""`: the site), as it is: its number, attributes and the records it owns go with
/// it. Where it was signed in it is signed out, since there it is nobody now. Refused when the surface already has
/// an account of that name.
pub fn move_to(conn: &Connection, id: i64, surface: &str) -> Result<Value, String> {
    let (email, was): (String, String) = conn
        .query_row("SELECT email, surface FROM members WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()
        .map_err(db)?
        .ok_or_else(|| format!("没有编号为 {id} 的用户。"))?;
    if was != surface {
        let taken: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM members WHERE email = ?1 AND surface = ?2)", params![&email, surface], |r| r.get(0)).map_err(db)?;
        if taken {
            return Err(format!("那里已经有叫 {email} 的账号了，换个名字再挪。"));
        }
        conn.execute("UPDATE members SET surface = ?2 WHERE id = ?1", params![id, surface]).map_err(db)?;
        conn.execute("DELETE FROM member_sessions WHERE member_id = ?1", [id]).map_err(db)?;
        auth::forget_devices(conn, &format!("member:{id}")).map_err(db)?;
    }
    any_by_id(conn, id).ok_or_else(|| format!("没有编号为 {id} 的用户。"))
}

/// Deletes an account for good: who it was can no longer sign in, and the account, its sessions and the devices
/// it was known on are gone. What they made stays: the records they own keep their number as owner (no account is
/// ever given it again), and the files they uploaded go when nothing live holds them, as any member's do
/// (`media::sweep`). Who it was: its number, account and name.
pub fn delete(conn: &Connection, id: i64) -> Result<Value, String> {
    let who = any_by_id(conn, id).ok_or_else(|| format!("没有编号为 {id} 的用户。"))?;
    // All of it or none: dropped before it is released, the savepoint undoes what was done.
    let whole = conn.savepoint("hc_member_gone").map_err(db)?;
    conn.execute("DELETE FROM member_sessions WHERE member_id = ?1", [id]).map_err(db)?;
    auth::forget_devices(conn, &format!("member:{id}")).map_err(db)?;
    // What the kernel once kept of a member's own chat app, where it is still there.
    conn.execute("DELETE FROM member_connections WHERE member_id = ?1", [id]).map_err(db)?;
    conn.execute("DELETE FROM members WHERE id = ?1", [id]).map_err(db)?;
    whole.release().map_err(db)?;
    Ok(json!({ "deleted": id, "email": who["email"], "name": who["name"] }))
}

pub fn set_status(conn: &Connection, id: i64, status: &str) -> Result<Value, String> {
    if status != "active" && status != "disabled" {
        return Err("status 只能是 active 或 disabled。".into());
    }
    match conn.execute("UPDATE members SET status = ?2 WHERE id = ?1", params![id, status]).map_err(db)? {
        0 => return Err(format!("没有编号为 {id} 的用户。")),
        _ if status == "disabled" => {
            conn.execute("DELETE FROM member_sessions WHERE member_id = ?1", [id]).map_err(db)?;
            auth::forget_devices(conn, &format!("member:{id}")).map_err(db)?;
        }
        _ => {}
    }
    Ok(json!({ "id": id, "status": status }))
}
