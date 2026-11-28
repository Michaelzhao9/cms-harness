use argon2::password_hash::{rand_core::OsRng as SaltRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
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
}

impl Actor {
    pub fn can(&self, scope: Scope) -> bool {
        scope == Scope::Read || self.scopes.contains(&scope)
    }
}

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

pub fn hash_password(password: &str) -> String {
    Argon2::default()
        .hash_password(password.as_bytes(), &SaltString::generate(&mut SaltRng))
        .expect("argon2 hashing with default params cannot fail")
        .to_string()
}

pub fn verify_password(hash: &str, password: &str) -> bool {
    PasswordHash::new(hash)
        .map(|h| Argon2::default().verify_password(password.as_bytes(), &h).is_ok())
        .unwrap_or(false)
}

/// Failed logins one client address may make in 15 minutes, whatever emails it tries: after that it is locked out.
pub const MAX_FAILURES: i64 = 5;
/// Failed logins for one email in 15 minutes, from all addresses together, before attempts on it are slowed. It
/// is never locked: that would let anyone who knows an email keep its owner out.
pub const EMAIL_CEILING: i64 = 50;
/// Past the ceiling one attempt on the email is checked every `SLOW_STEP` seconds, each waiting its turn; one
/// that would wait longer than `MAX_WAIT` is turned away with `BUSY`, uncounted.
const SLOW_STEP: i64 = 2;
const MAX_WAIT: i64 = 30;
/// Said to an attempt that would wait too long for its turn.
pub const BUSY: &str = "这个邮箱正被很多地址尝试登录，请过半分钟再试。";

/// What a login attempt meets before its password is looked at.
pub enum Turn {
    /// Counted as a failure up front (the two rows, removed again when the password matches); the caller holds
    /// it for `wait` before checking.
    Go { rows: [i64; 2], wait: std::time::Duration },
    /// This address has failed too often.
    Locked,
    /// Too many are already waiting to try this email.
    Busy,
}

/// The limits on logging in, for admins (`login_attempts`) and members (`member_attempts`) alike. A stranger can
/// use up their own address's tries, not the account owner's: only many addresses together reach an email's
/// ceiling, and then guessing is held to one try every two seconds while the owner's try waits in the same line.
pub fn attempt(conn: &Connection, table: &str, email_key: &str, client_key: &str) -> crate::db::Result<Turn> {
    let recent = format!("FROM {table} WHERE key = ?1 AND at > datetime('now', '-15 minutes')");
    if conn.query_row(&format!("SELECT count(*) {recent}"), [client_key], |r| r.get::<_, i64>(0))? >= MAX_FAILURES {
        return Ok(Turn::Locked);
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
        conn.query_row(&format!("INSERT INTO {table}(key) VALUES (?1) RETURNING rowid"), [client_key], |r| r.get(0))?,
    ];
    Ok(Turn::Go { rows, wait: std::time::Duration::from_secs(wait as u64) })
}

/// Emails are compared trimmed and lowercased.
pub fn normalize_email(email: &str) -> String {
    email.trim().to_lowercase()
}

pub fn create_admin(conn: &Connection, email: &str, role: &str, password: Option<&str>) -> Result<String, String> {
    let email = normalize_email(email);
    if email.is_empty() {
        return Err("邮箱不能为空，请提供管理员邮箱。".into());
    }
    if role_scopes(role).is_empty() {
        return Err(format!("未知角色「{role}」，角色只能是 builder 或 editor。"));
    }
    let password = match password {
        Some(p) => p.to_string(),
        None => {
            const CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
            (0..20).map(|_| CHARS[OsRng.gen_range(0..CHARS.len())] as char).collect()
        }
    };
    let hash = hash_password(&password);
    // A reset ends the admin's sessions. Older databases may hold mixed-case emails: reset that row
    // rather than adding a second admin. It also forgets failed logins, the address's own among them (they do
    // not say whose they were), so whoever was just given the password gets in at once.
    let saved = conn
        .execute("DELETE FROM login_attempts", [])
        .and_then(|_| conn.execute("DELETE FROM admin_sessions WHERE admin_id IN (SELECT id FROM admins WHERE lower(email) = ?1)", [&email]))
        .and_then(|_| conn.execute("UPDATE admins SET password_hash = ?2, role = ?3 WHERE lower(email) = ?1", params![email, hash, role]))
        .and_then(|n| if n > 0 { Ok(n) } else { conn.execute("INSERT INTO admins(email, password_hash, role) VALUES(?1, ?2, ?3)", params![email, hash, role]) });
    saved.map_err(|e| format!("保存管理员「{email}」失败：{e}"))?;
    Ok(password)
}

fn key_hash(key: &str) -> String {
    hex::encode(Sha256::digest(key.as_bytes()))
}

pub fn create_key(conn: &Connection, name: &str, scopes: &[Scope]) -> Result<String, String> {
    let mut bytes = [0u8; 20];
    OsRng.fill_bytes(&mut bytes);
    let key = format!("hc_{}", hex::encode(bytes));
    let scopes = serde_json::to_string(scopes).map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO api_keys(name, key_hash, scopes) VALUES(?1, ?2, ?3)",
        params![name, key_hash(&key), scopes],
    )
    .map_err(|e| format!("创建密钥「{name}」失败：{e}"))?;
    Ok(key)
}

pub fn actor_from_key(conn: &Connection, bearer: &str) -> Option<Actor> {
    let (name, scopes): (String, String) = conn
        .query_row(
            "SELECT name, scopes FROM api_keys WHERE key_hash = ?1 AND revoked = 0",
            [key_hash(bearer)],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok()?;
    Some(Actor { name: format!("key:{name}"), scopes: serde_json::from_str(&scopes).ok()?, admin: false })
}

pub fn revoke_key(conn: &Connection, id: i64) -> Result<(), String> {
    match conn.execute("UPDATE api_keys SET revoked = 1 WHERE id = ?1", [id]) {
        Ok(0) => Err(format!("密钥 {id} 不存在，请检查密钥编号。")),
        Ok(_) => Ok(()),
        Err(e) => Err(format!("吊销密钥 {id} 失败：{e}")),
    }
}
