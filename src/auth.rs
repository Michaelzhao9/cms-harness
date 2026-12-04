use argon2::password_hash::{rand_core::OsRng as SaltRng, Output, PasswordHash, SaltString};
use argon2::{Algorithm, Argon2, Block, Params, Version};
use rand::{rngs::OsRng, Rng, RngCore};
use crate::db::{params, Connection};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    Read,
    Write,
    Structure,
    Publish,
}

impl Scope {
    pub fn parse(s: &str) -> Option<Scope> {
        serde_json::from_value(serde_json::Value::String(s.to_string())).ok()
    }
}

#[derive(Debug, Clone)]
pub struct Actor {
    pub name: String,
    pub scopes: Vec<Scope>,
    pub admin: bool,
    /// The surfaces this actor manages (`reach`): `None` for the whole environment, as a key has and an admin
    /// who was given no surfaces.
    pub ends: Option<Vec<String>>,
}

impl Actor {
    pub fn can(&self, scope: Scope) -> bool {
        scope == Scope::Read || self.scopes.contains(&scope)
    }
}

/// The role as it is kept: an admin is `builder` (its name from before the roles were called 管理员 and 编辑), an
/// editor `editor`. `admin` is taken for an admin wherever a role is typed. `None` for anything else.
pub fn stored_role(typed: &str) -> Option<&'static str> {
    match typed {
        "admin" | "builder" => Some("builder"),
        "editor" => Some("editor"),
        _ => None,
    }
}

/// What a role may do: an admin everything, an editor everything but structure (templates, functions, collections,
/// screens, a surface's settings).
pub fn role_scopes(role: &str) -> Vec<Scope> {
    match role {
        "builder" => vec![Scope::Read, Scope::Write, Scope::Structure, Scope::Publish],
        "editor" => vec![Scope::Read, Scope::Write, Scope::Publish],
        _ => vec![],
    }
}

/// Argon2 runs (about 19 MiB each) allowed at once on request paths. Request handlers take a permit before hashing
/// or verifying, so a burst of logins or sign-ups queues instead of exhausting memory.
pub static HASHING: std::sync::LazyLock<std::sync::Arc<tokio::sync::Semaphore>> = std::sync::LazyLock::new(|| {
    let n = std::thread::available_parallelism().map_or(2, |n| n.get()).clamp(2, 8);
    std::sync::Arc::new(tokio::sync::Semaphore::new(n))
});

/// Argon2's working memory (about 19 MiB a run), made once and used again: memory a run frees is not always given
/// back to the system (glibc keeps it in the arena of whichever thread ran it), so a stream of logins on many
/// threads grew a server's memory without bound. Never more are kept than may run at once (`HASHING` and
/// `HASHING_KNOWN`).
static MEMORY: std::sync::Mutex<Vec<Vec<Block>>> = std::sync::Mutex::new(Vec::new());
const KEPT: usize = 10;

fn with_memory<T>(blocks: usize, run: impl FnOnce(&mut [Block]) -> T) -> T {
    let found = MEMORY.lock().unwrap_or_else(|e| e.into_inner()).pop().filter(|m| m.len() >= blocks);
    let mut memory = found.unwrap_or_else(|| vec![Block::default(); blocks]);
    let out = run(&mut memory[..blocks]);
    let mut kept = MEMORY.lock().unwrap_or_else(|e| e.into_inner());
    if kept.len() < KEPT {
        kept.push(memory);
    }
    out
}

pub fn hash_password(password: &str) -> String {
    let (params, salt) = (Params::default(), SaltString::generate(&mut SaltRng));
    let mut raw = [0u8; 64];
    let salt_bytes = salt.decode_b64(&mut raw).expect("a salt just made decodes");
    let mut out = vec![0u8; Params::DEFAULT_OUTPUT_LEN];
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params.clone());
    with_memory(params.block_count(), |m| argon.hash_password_into_with_memory(password.as_bytes(), salt_bytes, &mut out, m)).expect("argon2 with default params cannot fail");
    let output = Output::new(&out).expect("the default output length is valid");
    format!("$argon2id$v=19$m={},t={},p={}${}${output}", params.m_cost(), params.t_cost(), params.p_cost(), salt.as_str())
}

pub fn verify_password(hash: &str, password: &str) -> bool {
    let Ok(h) = PasswordHash::new(hash) else { return false };
    let (Ok(algorithm), Ok(params)) = (Algorithm::try_from(h.algorithm), Params::try_from(&h)) else { return false };
    let version = match h.version.map(Version::try_from) {
        None => Version::V0x13,
        Some(Ok(v)) => v,
        Some(Err(_)) => return false,
    };
    let (Some(salt), Some(expected)) = (h.salt, h.hash) else { return false };
    let mut raw = [0u8; 64];
    let Ok(salt) = salt.decode_b64(&mut raw) else { return false };
    let mut out = vec![0u8; expected.len()];
    let argon = Argon2::new(algorithm, version, params.clone());
    let done = with_memory(params.block_count(), |m| argon.hash_password_into_with_memory(password.as_bytes(), salt, &mut out, m));
    // `Output` compares in constant time.
    done.is_ok() && Output::new(&out).is_ok_and(|o| o == expected)
}

/// Failed logins for one account from one client address in `PAIR_MINUTES`: after that this account is locked
/// for this address alone. A whole office shares one address, so one person getting their password wrong a few
/// times must not keep everyone else out (it used to: five wrong passwords from anyone locked the address).
pub const MAX_FAILURES: i64 = 5;
pub(crate) const PAIR_MINUTES: i64 = 5;
/// Failed logins one client address may make in 15 minutes over all accounts together: past this it is locked
/// out whatever it tries (someone working through a list of accounts).
pub const ADDRESS_FAILURES: i64 = 30;
/// Failed logins for one email in 15 minutes, from all addresses together, before attempts on it are slowed. It
/// is never locked: that would let anyone who knows an email keep its owner out.
pub const EMAIL_CEILING: i64 = 50;
/// Past the ceiling one attempt on the email is checked every `SLOW_STEP` seconds, each waiting its turn; one
/// that would wait longer than `MAX_WAIT` is turned away with `BUSY`, uncounted.
pub(crate) const SLOW_STEP: i64 = 2;
pub(crate) const MAX_WAIT: i64 = 30;
/// Said to an attempt that would wait too long for its turn.
pub const BUSY: &str = "这个邮箱正被很多地址尝试登录，请过半分钟再试。";

/// What a login attempt meets before its password is looked at.
pub enum Turn {
    /// Counted as a failure up front (the two rows, removed again when the password matches); the caller holds
    /// it for `wait` before checking.
    Go { rows: [i64; 2], wait: std::time::Duration },
    /// This account from this address, or this address as a whole, has failed too often.
    Locked,
    /// Too many are already waiting to try this email.
    Busy,
    /// This address has attempts still being checked that, were they all wrong, would lock it: ask again in a
    /// moment (`begin`), when they are decided.
    Crowded,
}

/// What `Turn::Crowded` becomes for the caller of a login's first step. `begin` asks again while it gets this.
pub const CROWDED: &str = "这个地址正同时登录好几次，请稍后再试。";
/// An address's attempt is counted under this prefix while its password is being checked (`attempt`), and under
/// its own key once it is decided wrong (`failed`). One that is never decided (a server stopped in between) counts
/// as wrong once it is older than a password takes.
const DECIDING: &str = "try:";
const DECIDED_AFTER: &str = "-30 seconds";

/// The limits on logging in, for admins (`login_attempts`) and members (`member_attempts`) alike. A stranger can
/// use up their own address's tries, not the account owner's: only many addresses together reach an email's
/// ceiling, and then guessing is held to one try every two seconds while the owner's try waits in the same line.
///
/// A wrong password is kept under `<address>|<email>`: five for one account from one address in five minutes lock
/// that account for that address only; thirty from one address over every account in fifteen minutes lock the
/// address. (Rows kept under the address alone, from before, count for the address.)
///
/// Each attempt is counted before its password is checked, so a burst of guesses sent at once is held to the same
/// limits. Only attempts decided wrong lock: while those, with the ones still being checked, would reach a limit,
/// a new one is asked to come back in a moment (`Turn::Crowded`) rather than refused, so that many right passwords
/// at once from one address (an office behind one router) all get in.
pub fn attempt(conn: &Connection, table: &str, email_key: &str, client_key: &str) -> crate::db::Result<Turn> {
    let recent = format!("FROM {table} WHERE key = ?1 AND at > datetime('now', '-15 minutes')");
    let pair = format!("{client_key}|{email_key}");
    let deciding = format!("{DECIDING}{pair}");
    // `of(x)`: this key, or a key that is x followed by `|` (the address's pairs).
    let of = |p: &str| format!("(key = {p} OR substr(key, 1, length({p}) + 1) = {p} || '|')");
    let (address, client_deciding) = (of("?1"), of("?2"));
    let (addr_failed, addr_checking, pair_failed, pair_checking): (i64, i64, i64, i64) = conn.query_row(
        &format!(
            "SELECT (SELECT count(*) FROM {table} WHERE {address} AND at > datetime('now', '-15 minutes'))                   + (SELECT count(*) FROM {table} WHERE {client_deciding} AND at <= datetime('now', '{DECIDED_AFTER}') AND at > datetime('now', '-15 minutes')),                     (SELECT count(*) FROM {table} WHERE {client_deciding} AND at > datetime('now', '{DECIDED_AFTER}')),                     (SELECT count(*) FROM {table} WHERE key = ?3 AND at > datetime('now', '-{PAIR_MINUTES} minutes'))                   + (SELECT count(*) FROM {table} WHERE key = ?4 AND at <= datetime('now', '{DECIDED_AFTER}') AND at > datetime('now', '-{PAIR_MINUTES} minutes')),                     (SELECT count(*) FROM {table} WHERE key = ?4 AND at > datetime('now', '{DECIDED_AFTER}'))"
        ),
        params![client_key, format!("{DECIDING}{client_key}"), pair, deciding],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    if pair_failed >= MAX_FAILURES || addr_failed >= ADDRESS_FAILURES {
        return Ok(Turn::Locked);
    }
    if pair_failed + pair_checking >= MAX_FAILURES || addr_failed + addr_checking >= ADDRESS_FAILURES {
        return Ok(Turn::Crowded);
    }
    // The email's failures, and how far ahead of now the last turn given out for it is.
    let (failures, ahead): (i64, i64) =
        conn.query_row(&format!("SELECT count(*), coalesce(max(unixepoch(at)) - unixepoch('now'), 0) {recent}"), [email_key], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let wait = if failures < EMAIL_CEILING { 0 } else { ahead.max(0) + SLOW_STEP };
    if wait > MAX_WAIT {
        return Ok(Turn::Busy);
    }
    // The rows' own numbers come back with them: the tables have no key (`Connection::number_rows`).
    let rows = [
        conn.query_row(&format!("INSERT INTO {table}(key, at) VALUES (?1, datetime('now', ?2)) RETURNING rowid"), params![email_key, format!("+{wait} seconds")], |r| r.get(0))?,
        conn.query_row(&format!("INSERT INTO {table}(key) VALUES (?1) RETURNING rowid"), [&deciding], |r| r.get(0))?,
    ];
    Ok(Turn::Go { rows, wait: std::time::Duration::from_secs(wait as u64) })
}

/// The attempt counted as `rows` (`Turn::Go`) was decided wrong: its address's row counts against the address now.
pub fn failed(conn: &Connection, table: &str, rows: [i64; 2]) -> crate::db::Result<()> {
    let start = DECIDING.len() + 1;
    conn.execute(&format!("UPDATE {table} SET key = substr(key, {start}) WHERE rowid = ?1 AND key LIKE '{DECIDING}%'"), [rows[1]]).map(drop)
}

/// A login's first step (`first`, run on a blocking thread), asked again while the address is `CROWDED`: the
/// attempts ahead of it are decided within a password check or two.
pub async fn begin<T: Send + 'static>(first: impl Fn() -> Result<T, String> + Send + Sync + 'static) -> Result<T, String> {
    let first = std::sync::Arc::new(first);
    for _ in 0..50 {
        let f = first.clone();
        match tokio::task::spawn_blocking(move || f()).await.unwrap_or_else(|e| Err(format!("服务器内部错误：{e}"))) {
            Err(e) if e == CROWDED => tokio::time::sleep(std::time::Duration::from_millis(100)).await,
            done => return done,
        }
    }
    Err(BUSY.into())
}

/// The same for a browser its account is known by (`device_turn`): a flood of guesses fills the line above with
/// passwords to check, and the one that was here before does not stand behind them.
pub static HASHING_KNOWN: std::sync::LazyLock<std::sync::Arc<tokio::sync::Semaphore>> = std::sync::LazyLock::new(|| std::sync::Arc::new(tokio::sync::Semaphore::new(2)));

/// How many browsers an account is known by: the newest.
pub(crate) const DEVICES: i64 = 10;
/// How long a browser stays known after it was left its token.
pub const DEVICE_DAYS: i64 = 180;

/// A browser that logged in to this account before, taking its turn: the hash of its token when `token` is one the
/// account `who` (`admin:<id>`, `member:<id>`) was left by `remember_device` and it has not been spent.
///
/// Such a browser does not stand in the email's line and is not held to its address's count (`attempt`): a flood
/// of guesses at an email, from however many addresses, is made by browsers that never logged in, and must not
/// keep out the one that did. The token is no key. The password is still asked, and this try is counted against
/// the token here, before the password is looked at (so tries made at once are all counted); `device_ok` clears
/// the count when the password was right. `MAX_FAILURES` wrong ones in all, however far apart, and the token is
/// gone: whoever holds a stolen one gets that many guesses, fewer than a stranger with a few addresses.
pub fn device_turn(conn: &Connection, who: &str, token: Option<&str>) -> crate::db::Result<Option<String>> {
    let Some(token) = token.filter(|t| t.len() == 64 && t.bytes().all(|b| b.is_ascii_hexdigit())) else { return Ok(None) };
    let hash = key_hash(token);
    let fresh = format!("token_hash = ?1 AND who = ?2 AND at > datetime('now', '-{DEVICE_DAYS} days')");
    if conn.execute(&format!("UPDATE known_devices SET failures = failures + 1 WHERE {fresh} AND failures < {MAX_FAILURES}"), params![hash, who])? > 0 {
        return Ok(Some(hash));
    }
    conn.execute("DELETE FROM known_devices WHERE token_hash = ?1 AND who = ?2", params![hash, who])?;
    Ok(None)
}

/// The password was right: the tries counted against this browser's token (`device_turn`) are forgotten.
pub fn device_ok(conn: &Connection, hash: &str) -> crate::db::Result<()> {
    conn.execute("UPDATE known_devices SET failures = 0 WHERE token_hash = ?1", [hash]).map(drop)
}

/// A browser has just logged in to `who`: the token to leave it, to be known by next time. None when the one it
/// presented is still good. Only the token's hash is kept, and an account keeps its newest few.
pub fn remember_device(conn: &Connection, who: &str, presented: Option<&str>) -> crate::db::Result<Option<String>> {
    conn.execute(&format!("DELETE FROM known_devices WHERE at <= datetime('now', '-{DEVICE_DAYS} days')"), [])?;
    if let Some(hash) = presented.map(key_hash) {
        if conn.prepare("SELECT 1 FROM known_devices WHERE token_hash = ?1 AND who = ?2")?.exists(params![hash, who])? {
            return Ok(None);
        }
    }
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    let token = hex::encode(bytes);
    conn.execute("INSERT INTO known_devices(token_hash, who) VALUES (?1, ?2)", params![key_hash(&token), who])?;
    conn.execute(
        &format!("DELETE FROM known_devices WHERE who = ?1 AND id NOT IN (SELECT id FROM known_devices WHERE who = ?1 ORDER BY id DESC LIMIT {DEVICES})"),
        [who],
    )?;
    Ok(Some(token))
}

/// The account `who` is no longer known by any browser: its password was set anew, or it is gone.
pub fn forget_devices(conn: &Connection, who: &str) -> crate::db::Result<()> {
    conn.execute("DELETE FROM known_devices WHERE who = ?1", [who]).map(drop)
}

/// Emails are compared trimmed and lowercased.
pub fn normalize_email(email: &str) -> String {
    email.trim().to_lowercase()
}

pub fn create_admin(ledger: &Connection, email: &str, role: &str, password: Option<&str>) -> Result<String, String> {
    let email = normalize_email(email);
    if email.is_empty() {
        return Err("邮箱不能为空，请提供管理员邮箱。".into());
    }
    let Some(role) = stored_role(role) else {
        return Err(format!("未知角色「{role}」，角色只能是 admin（管理员）或 editor（编辑）。"));
    };
    let password = match password {
        Some(p) => p.to_string(),
        None => {
            const CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
            (0..20).map(|_| CHARS[OsRng.gen_range(0..CHARS.len())] as char).collect()
        }
    };
    let hash = hash_password(&password);
    // A reset ends the admin's sessions, and no browser is known for the account any more (whoever had the old
    // password may have had one). Older databases may hold mixed-case emails: reset that row
    // rather than adding a second admin. It also forgets failed logins, the address's own among them (they do
    // not say whose they were), so whoever was just given the password gets in at once.
    let saved = ledger
        .execute("DELETE FROM login_attempts", [])
        .and_then(|_| ledger.execute("DELETE FROM admin_sessions WHERE admin_id IN (SELECT id FROM admins WHERE lower(email) = ?1)", [&email]))
        .and_then(|_| ledger.execute("DELETE FROM known_devices WHERE who IN (SELECT 'admin:' || id FROM admins WHERE lower(email) = ?1)", [&email]))
        // A chat app paired with the account speaks as it, like a session: it goes too (`channels::link::end`).
        .and_then(|_| ledger.execute("DELETE FROM connections WHERE admin_id IN (SELECT id FROM admins WHERE lower(email) = ?1)", [&email]))
        // And one whose admin is gone, before the next admin can be given that admin's number: a database made
        // before the row was tied to its admin has no `ON DELETE CASCADE` to do it.
        .and_then(|_| ledger.execute("DELETE FROM connections WHERE admin_id NOT IN (SELECT id FROM admins)", []))
        // The top account is an admin whatever is asked: it may do anything, always.
        .and_then(|_| ledger.execute("UPDATE admins SET password_hash = ?2, role = CASE WHEN top = 1 THEN 'builder' ELSE ?3 END WHERE lower(email) = ?1", params![email, hash, role]))
        // The first admin there ever is made the environment: the top account. A reset changes neither that nor the
        // surfaces an admin was given.
        .and_then(|n| {
            if n > 0 {
                Ok(n)
            } else {
                ledger.execute(
                    "INSERT INTO admins(email, password_hash, role, top) VALUES(?1, ?2, CASE WHEN (SELECT count(*) FROM admins) = 0 THEN 'builder' ELSE ?3 END, (SELECT CASE WHEN count(*) = 0 THEN 1 ELSE 0 END FROM admins))",
                    params![email, hash, role],
                )
            }
        });
    saved.map_err(|e| format!("保存管理员「{email}」失败：{e}"))?;
    Ok(password)
}

/// What is kept of a secret a client holds (an API key, a session token): its SHA-256, in hex. The secret itself
/// is random and long, so nothing slower is needed, and a leaked database gives nobody a way in.
pub fn sha256_hex(secret: &str) -> String {
    hex::encode(Sha256::digest(secret.as_bytes()))
}

/// A new secret for a client to hold: 32 random bytes, in hex.
pub fn random_hex() -> String {
    let mut bytes = [0u8; 32];
    rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut bytes);
    hex::encode(bytes)
}

fn key_hash(key: &str) -> String {
    sha256_hex(key)
}

pub fn create_key(ledger: &Connection, name: &str, scopes: &[Scope]) -> Result<String, String> {
    let mut bytes = [0u8; 20];
    OsRng.fill_bytes(&mut bytes);
    let key = format!("hc_{}", hex::encode(bytes));
    let scopes = serde_json::to_string(scopes).map_err(|e| e.to_string())?;
    ledger.execute(
        "INSERT INTO api_keys(name, key_hash, scopes) VALUES(?1, ?2, ?3)",
        params![name, key_hash(&key), scopes],
    )
    .map_err(|e| format!("创建密钥「{name}」失败：{e}"))?;
    Ok(key)
}

pub fn actor_from_key(ledger: &Connection, bearer: &str) -> Option<Actor> {
    let (name, scopes): (String, String) = ledger
        .query_row(
            "SELECT name, scopes FROM api_keys WHERE key_hash = ?1 AND revoked = 0",
            [key_hash(bearer)],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok()?;
    Some(Actor { name: format!("key:{name}"), scopes: serde_json::from_str(&scopes).ok()?, admin: false, ends: None })
}

pub fn revoke_key(ledger: &Connection, site: &Connection, id: i64) -> Result<(), String> {
    use crate::db::OptionalExtension;
    let fail = |e: crate::db::Error| format!("吊销密钥 {id} 失败：{e}");
    let name: Option<String> = ledger.query_row("SELECT name FROM api_keys WHERE id = ?1", [id], |r| r.get(0)).optional().map_err(fail)?;
    let Some(name) = name else { return Err(format!("密钥 {id} 不存在，请检查密钥编号。")) };
    ledger.execute("UPDATE api_keys SET revoked = 1 WHERE id = ?1", [id]).map_err(fail)?;
    // What it left waiting goes with it. A schedule knows its key by name (`schedule::actor_now`), and a new
    // key may take the name: it would run with that key's permissions.
    // ponytail: two live keys of one name still share their schedules; give schedules the key's id if
    // builders ever keep such pairs with different permissions.
    site.execute("UPDATE schedules SET status = 'cancelled' WHERE status = 'waiting' AND actor = ?1", [format!("key:{name}")]).map(drop).map_err(fail)
}

#[cfg(test)]
mod hashing {
    use super::*;
    use argon2::password_hash::{PasswordHasher, PasswordVerifier};

    #[test]
    fn hashes_made_with_kept_memory_are_the_standard_ones_both_ways() {
        let ours = hash_password("correct horse");
        assert!(ours.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"), "{ours}");
        assert!(verify_password(&ours, "correct horse") && !verify_password(&ours, "wrong"));
        let parsed = PasswordHash::new(&ours).unwrap();
        assert!(Argon2::default().verify_password(b"correct horse", &parsed).is_ok(), "the library reads ours");
        // A hash stored before, made the library's own way, still lets its owner in.
        let theirs = Argon2::default().hash_password(b"battery staple", &SaltString::generate(&mut SaltRng)).unwrap().to_string();
        assert!(verify_password(&theirs, "battery staple") && !verify_password(&theirs, "battery"));
        assert!(!verify_password("not a hash", "x"));
        // The memory is kept for the next run, never more than may run at once.
        for _ in 0..12 {
            verify_password(&ours, "x");
        }
        assert!(MEMORY.lock().unwrap().len() <= KEPT);
    }
}

/// An admin signed in to the back office, as a request or a conversation carries them.
#[derive(Debug, Clone)]
pub struct AdminUser {
    pub id: i64,
    pub email: String,
    pub role: String,
    pub csrf: String,
    pub token_hash: String,
    /// The admin's own preferences (`mark`, `chat`) with this session's (`nav`) laid over them.
    pub prefs: serde_json::Value,
    /// The surfaces they manage; `None` for the whole environment (`reach`).
    pub ends: Option<Vec<String>>,
    /// The account that made the environment: the one that appoints the others.
    pub top: bool,
}

impl AdminUser {
    pub fn actor(&self) -> Actor {
        admin_actor(&self.email, &self.role, self.ends.clone())
    }

    /// Whether the whole environment is theirs to manage: nobody gave them surfaces.
    pub fn whole(&self) -> bool {
        self.ends.is_none()
    }
}

/// An account of the back office as an actor: its role's rights, over the surfaces it was given. An admin keeps
/// every right inside their surfaces, structure and code among them: making someone an admin is trusting them,
/// and the surfaces say what the back office shows and offers them, not what data their code can read. The
/// account that changes no template, no function and no structure is the editor, by its role (`role_scopes`).
pub fn admin_actor(email: &str, role: &str, ends: Option<Vec<String>>) -> Actor {
    Actor { name: email.to_string(), scopes: role_scopes(role), admin: true, ends }
}

/// The surfaces an admin manages, by the account's number, as the row has them now: `None` when the whole
/// environment is theirs, or when there is no such admin.
pub fn ends_of(ledger: &Connection, admin_id: i64) -> Option<Vec<String>> {
    use crate::db::OptionalExtension;
    crate::reach::parse(ledger.query_row("SELECT ends FROM admins WHERE id = ?1", [admin_id], |r| r.get::<_, Option<String>>(0)).optional().ok().flatten().flatten())
}

/// Gives an admin the surfaces they manage, or with `None` the whole environment again. Never the top account:
/// it has everything, always. The names are kept as given: one that is no surface (yet) opens nothing.
pub fn set_ends(ledger: &Connection, admin_id: i64, ends: Option<&[String]>) -> Result<(), String> {
    let fail = |e: crate::db::Error| format!("保存管理范围失败：{e}");
    let json = ends.map(|list| serde_json::json!(list).to_string());
    match ledger.execute("UPDATE admins SET ends = ?2 WHERE id = ?1 AND top = 0", params![admin_id, json]).map_err(fail)? {
        0 => Err("没有这位管理员，或者他是最高管理员：最高管理员管理整个环境，不能划范围。".into()),
        _ => Ok(()),
    }
}

/// Makes an account an admin or an editor (`role` as `stored_role` reads it). Never the top account's: it is an
/// admin, always.
pub fn set_role(ledger: &Connection, admin_id: i64, role: &str) -> Result<(), String> {
    let role = stored_role(role).ok_or_else(|| format!("未知角色「{role}」，角色只能是 admin（管理员）或 editor（编辑）。"))?;
    match ledger.execute("UPDATE admins SET role = ?2 WHERE id = ?1 AND top = 0", params![admin_id, role]).map_err(|e| format!("保存角色失败：{e}"))? {
        0 => Err("没有这个账号，或者它是最高管理员：最高管理员的角色不能改。".into()),
        _ => Ok(()),
    }
}

/// Every value sent for the cookie `name`, in order. A site on a parent domain can plant a same-named cookie with a
/// longer path that the browser sends first, so callers that authenticate try them all.
pub fn cookie_values(headers: &axum::http::HeaderMap, name: &str) -> Vec<String> {
    headers
        .get_all(axum::http::header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().strip_prefix(name)?.strip_prefix('=').map(str::to_string))
        .filter(|t| !t.is_empty())
        .collect()
}

/// The value of the cookie `name`, from any `Cookie` header: the first one sent.
pub fn cookie_value(headers: &axum::http::HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(axum::http::header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|pair| pair.trim().strip_prefix(name)?.strip_prefix('=').map(str::to_string))
        .filter(|t| !t.is_empty())
}
