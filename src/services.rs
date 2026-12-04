//! Outside services: other services' APIs a function may call — a payment, a text message, a map. Only a builder registers
//! one, in Settings → Outside services, with its address and its key; no tool does.
//!
//! A key is written once and never shown again, not to the builder, not to the assistant, not to a script. It is
//! kept encrypted with the server's own key (`HC_SECRET_KEY`, else `secret.key` in the data folder), so a copy of
//! the database alone does not give it away. A script names a service and a path; the server puts the key on the
//! request itself, sends it only to the address registered, and takes the key out of whatever comes back. A key a
//! request is signed with stays here too: `services.hmac` and `services.sign` sign with it, `services.verify`
//! checks what the service signed with its public key.
//!
//! The same key seals the environment's other secrets, which other modules keep: `seal_own`, `open_own`.

use crate::db::{params, Connection, OptionalExtension};
use base64::Engine as _;
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::path::Path;
use std::time::{Duration, Instant};

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS services(name TEXT PRIMARY KEY, base TEXT NOT NULL, auth TEXT NOT NULL, param TEXT, secret TEXT, sign_key TEXT,
  verify_key TEXT, note TEXT, created_at TEXT NOT NULL DEFAULT (datetime('now')));
";

const MAX_SERVICES: i64 = 20;
/// How long one call may take, and how much it may send and get back.
pub const TIMEOUT: Duration = Duration::from_secs(10);
pub(crate) const MAX_SENT: usize = 256 * 1024;
pub(crate) const MAX_ANSWER: usize = 1024 * 1024;

/// How the key goes on a request: (kind, what the settings page calls it).
pub const AUTH: [(&str, &str); 5] = [
    ("bearer", "请求头 Authorization: Bearer 密钥"),
    ("header", "放在一个请求头里（填请求头的名字）"),
    ("query", "放在网址参数里（填参数名）"),
    ("basic", "Basic 认证（密钥填 用户名:密码）"),
    ("none", "不自动加，函数用 services.hmac / services.sign 自己签"),
];

fn db(e: crate::db::Error) -> String {
    format!("读写外部服务失败：{e}")
}

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

// ---- the server's own key ----

/// The key the services' keys are encrypted with: `HC_SECRET_KEY` (32 bytes, base64), else `secret.key` in the
/// data folder, made the first time it is needed.
fn server_key(data_dir: &Path) -> Result<[u8; 32], String> {
    let read = |text: &str, from: &str| -> Result<[u8; 32], String> {
        b64().decode(text.trim()).ok().and_then(|b| <[u8; 32]>::try_from(b).ok()).ok_or_else(|| format!("{from} 不是 32 个字节的 base64：外部服务的密钥解不开。"))
    };
    if let Ok(text) = std::env::var("HC_SECRET_KEY") {
        return read(&text, "HC_SECRET_KEY");
    }
    let path = data_dir.join("secret.key");
    match std::fs::read_to_string(&path) {
        Ok(text) => read(&text, "secret.key"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            use rand::RngCore;
            use std::io::Write;
            let mut key = [0u8; 32];
            rand::rngs::OsRng.fill_bytes(&mut key);
            // Written whole beside it, then linked into place, which fails if one is there already: two first uses
            // at once end with one key, the one both then read.
            let fail = |e: std::io::Error| format!("写不了 secret.key：{e}");
            let tmp = data_dir.join(format!(".secret.key-{}", hex::encode(&key[..6])));
            let mut file = crate::store::private_file(&tmp).map_err(fail)?;
            file.write_all(b64().encode(key).as_bytes()).and_then(|()| file.sync_all()).map_err(fail)?;
            let linked = std::fs::hard_link(&tmp, &path);
            let _ = std::fs::remove_file(&tmp);
            match linked {
                Ok(()) => Ok(key),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => read(&std::fs::read_to_string(&path).map_err(fail)?, "secret.key"),
                Err(e) => Err(fail(e)),
            }
        }
        Err(e) => Err(format!("读不了 secret.key：{e}")),
    }
}

fn cipher(data_dir: &Path) -> Result<ring::aead::LessSafeKey, String> {
    let key = ring::aead::UnboundKey::new(&ring::aead::AES_256_GCM, &server_key(data_dir)?).map_err(|_| "密钥不对。".to_string())?;
    Ok(ring::aead::LessSafeKey::new(key))
}

/// `plain` encrypted, bound to the service and the field it belongs to: moved to another row it does not open.
fn seal(data_dir: &Path, owner: &str, plain: &str) -> Result<String, String> {
    use rand::RngCore;
    let mut nonce = [0u8; 12];
    rand::rngs::OsRng.fill_bytes(&mut nonce);
    let mut bytes = plain.as_bytes().to_vec();
    cipher(data_dir)?
        .seal_in_place_append_tag(ring::aead::Nonce::assume_unique_for_key(nonce), ring::aead::Aad::from(owner.as_bytes()), &mut bytes)
        .map_err(|_| "加密失败。".to_string())?;
    Ok(format!("v1:{}", b64().encode([&nonce[..], &bytes].concat())))
}

fn open(data_dir: &Path, owner: &str, sealed: &str) -> Result<String, String> {
    let lost = || format!("外部服务的密钥解不开（{owner}）：服务器的密钥换过了？请到 设置 → 外部服务 把它重新填一遍。");
    let bytes = sealed.strip_prefix("v1:").and_then(|t| b64().decode(t).ok()).filter(|b| b.len() > 12).ok_or_else(lost)?;
    let (nonce, rest) = bytes.split_at(12);
    let mut rest = rest.to_vec();
    let nonce = ring::aead::Nonce::try_assume_unique_for_key(nonce).map_err(|_| lost())?;
    let plain = cipher(data_dir)?.open_in_place(nonce, ring::aead::Aad::from(owner.as_bytes()), &mut rest).map_err(|_| lost())?;
    String::from_utf8(plain.to_vec()).map_err(|_| lost())
}

/// What a service's key is sealed to: the service, and the host it is sent to. The form asks for the key again
/// when the host changes (`save`); this makes the key itself refuse, so a row whose address was changed any other
/// way (a backup edited by hand, then restored) sends nothing to the new address.
fn secret_owner(name: &str, base: &str) -> String {
    format!("{name}:secret@{}", origin_of(base))
}

fn origin_of(base: &str) -> String {
    base_of(base).map(|u| u.origin().ascii_serialization()).unwrap_or_default()
}

/// Each service that has a key, and the host it goes to: what `bind_keys` is told was here before a restore.
pub fn hosts(conn: &Connection) -> Vec<(String, String)> {
    let Ok(mut q) = conn.prepare("SELECT name, base FROM services WHERE secret IS NOT NULL") else { return vec![] };
    q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).map(|rows| rows.flatten().map(|(n, b)| (n, origin_of(&b))).collect()).unwrap_or_default()
}

/// Keys sealed before a key was bound to its host (to `name:secret` alone) are sealed again for the host they go
/// to now: when the server starts (`before` is `None`: the rows are its own), and after a restore, when only a
/// service that was here before it, going where it went (`before`), keeps such a key; any other forgets it and
/// the builder types it again. A key that does not open at all (the server's key is not the one it was sealed
/// with) is left as it is.
pub fn bind_keys(conn: &Connection, data_dir: &Path, before: Option<&[(String, String)]>) -> Result<(), String> {
    let db = |e: crate::db::Error| format!("读取数据库失败：{e}");
    let mut q = conn.prepare("SELECT name, base, secret FROM services WHERE secret IS NOT NULL").map_err(db)?;
    let rows: Vec<(String, String, String)> = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(db)?.flatten().collect();
    drop(q);
    for (name, base, sealed) in rows {
        if open(data_dir, &secret_owner(&name, &base), &sealed).is_ok() {
            continue;
        }
        let Ok(plain) = open(data_dir, &format!("{name}:secret"), &sealed) else { continue };
        let stays = before.is_none_or(|b| b.contains(&(name.clone(), origin_of(&base))));
        let bound = if stays { Some(seal(data_dir, &secret_owner(&name, &base), &plain)?) } else { None };
        conn.execute("UPDATE services SET secret = ?2 WHERE name = ?1", params![name, bound]).map_err(db)?;
    }
    Ok(())
}

// ---- the environment's other secrets ----

/// Where this process keeps its data, and so its key, for the parts that hold only a database connection when they
/// save a secret. Said once, by whoever opens the environment (`App::new`).
static HOME: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

/// Says where the data folder is. A process has one: the first to say so is believed.
pub fn home(data_dir: &Path) {
    let _ = HOME.set(data_dir.to_path_buf());
}

/// What the builder is told of a secret that no longer opens.
pub const LOST: &str = "解不开了：它是用另一台服务器的 secret.key 加密保存的，数据库搬到这里时没有带上那个文件。";

/// A secret of the environment's own, kept in the database beside the services' keys (the chat model's key, the web
/// search's, where a notification goes): sealed with the server's key, bound to `what` it is, so a copy of the
/// database alone gives none of them away.
pub fn seal_own(what: &str, plain: &str) -> Result<String, String> {
    seal(HOME.get().ok_or("还不知道数据目录在哪里，密钥没法加密保存。")?, what, plain)
}

/// What `seal_own` sealed. `None` when it does not open: the database came from another server without that
/// server's key, and the secret has to be entered again (`LOST`).
pub fn open_own(what: &str, sealed: &str) -> Option<String> {
    open(HOME.get()?, what, sealed).ok()
}

// ---- keys in the forms services hand them out ----

/// The bytes of a PEM text (`-----BEGIN …-----`), with its label; or of bare base64, as Alipay hands keys out.
fn pem(text: &str) -> Option<(Option<String>, Vec<u8>)> {
    let text = text.trim();
    let (label, body) = match text.strip_prefix("-----BEGIN ") {
        Some(rest) => {
            let (label, rest) = rest.split_once("-----")?;
            let end = rest.find("-----END")?;
            (Some(label.trim().to_string()), &rest[..end])
        }
        None => (None, text),
    };
    let clean: String = body.chars().filter(|c| !c.is_whitespace()).collect();
    b64().decode(clean).ok().filter(|b| !b.is_empty()).map(|b| (label, b))
}

/// One DER element: (tag, its content, what follows it).
fn der(input: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = input.split_first()?;
    let (&first, rest) = rest.split_first()?;
    let (len, rest) = match first {
        n if n < 0x80 => (n as usize, rest),
        0x81 => (*rest.first()? as usize, &rest[1..]),
        0x82 => ((*rest.first()? as usize) << 8 | *rest.get(1)? as usize, rest.get(2..)?),
        0x83 => ((*rest.first()? as usize) << 16 | (*rest.get(1)? as usize) << 8 | *rest.get(2)? as usize, rest.get(3..)?),
        _ => return None,
    };
    (rest.len() >= len).then(|| (tag, &rest[..len], &rest[len..]))
}

const RSA_OID: [u8; 9] = [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];

/// The `RSAPublicKey` inside a `SubjectPublicKeyInfo`.
fn from_spki(spki: &[u8]) -> Option<&[u8]> {
    let (0x30, inner, _) = der(spki)? else { return None };
    let (0x30, alg, rest) = der(inner)? else { return None };
    let (0x06, oid, _) = der(alg)? else { return None };
    let (0x03, bits, _) = der(rest)? else { return None };
    (oid == RSA_OID && bits.first() == Some(&0)).then(|| &bits[1..])
}

/// The `SubjectPublicKeyInfo` of an X.509 certificate: the seventh element of what it signs, the version first.
fn spki_of_cert(cert: &[u8]) -> Option<&[u8]> {
    let (0x30, inner, _) = der(cert)? else { return None };
    let (0x30, mut tbs, _) = der(inner)? else { return None };
    if tbs.first() == Some(&0xa0) {
        tbs = der(tbs)?.2;
    }
    for _ in 0..5 {
        tbs = der(tbs)?.2;
    }
    let (0x30, _, after) = der(tbs)? else { return None };
    Some(&tbs[..tbs.len() - after.len()])
}

fn is_rsa_public(key: &[u8]) -> bool {
    matches!(der(key), Some((0x30, inner, _)) if matches!(der(inner), Some((0x02, _, rest)) if matches!(der(rest), Some((0x02, _, _)))))
}

/// An RSA public key as PKCS#1 `RSAPublicKey`, from a public key (`PUBLIC KEY` or `RSA PUBLIC KEY`, PEM or bare
/// base64) or a certificate (`CERTIFICATE`).
fn public_key(text: &str) -> Result<Vec<u8>, String> {
    let bad = || "公钥认不出来：要 RSA 公钥（-----BEGIN PUBLIC KEY----- 开头，或者服务给的一整段 base64），或者含公钥的证书。".to_string();
    let (label, bytes) = pem(text).ok_or_else(bad)?;
    let key = match label.as_deref() {
        Some("CERTIFICATE") => spki_of_cert(&bytes).and_then(from_spki),
        Some("RSA PUBLIC KEY") => Some(&bytes[..]),
        _ => from_spki(&bytes).or(Some(&bytes[..])),
    };
    key.filter(|k| is_rsa_public(k)).map(<[u8]>::to_vec).ok_or_else(bad)
}

/// An RSA private key, PKCS#8 (`PRIVATE KEY`) or PKCS#1 (`RSA PRIVATE KEY`), PEM or bare base64.
fn private_key(text: &str) -> Result<ring::signature::RsaKeyPair, String> {
    let bad = || "私钥认不出来：要没有密码的 RSA 私钥（-----BEGIN PRIVATE KEY----- 或 -----BEGIN RSA PRIVATE KEY----- 开头，或者一整段 base64），2048 位以上。".to_string();
    let (label, bytes) = pem(text).ok_or_else(bad)?;
    if label.as_deref() == Some("ENCRYPTED PRIVATE KEY") {
        return Err("这是有密码的私钥：请导出成没有密码的再填。".into());
    }
    ring::signature::RsaKeyPair::from_pkcs8(&bytes).or_else(|_| ring::signature::RsaKeyPair::from_der(&bytes)).map_err(|_| bad())
}

// ---- registering ----

pub fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase()) && name.len() <= 32 && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// Where requests may go: `https://host[:port]` and the path under it, if any, without a trailing `/`.
/// A service registered for a domain and every host under it (`https://*.example.com`): a call names its `host`.
const ANY: &str = "://*.";
/// What `*` stands for while such an address is checked and compared.
const STAND_IN: &str = "://any-host.";

fn base_of(text: &str) -> Result<reqwest::Url, String> {
    let bad = |why: &str| format!("服务的地址{why}：写成 https://api.example.com 这样，后面可以带上它的路径前缀（https://api.example.com/v1）；一个域名下的所有主机写成 https://*.example.com。");
    let url = reqwest::Url::parse(&text.trim().replacen(ANY, STAND_IN, 1)).map_err(|_| bad("不是一个网址"))?;
    if !(url.scheme() == "https" || url.scheme() == "http" && crate::websearch::private_allowed()) {
        return Err(bad("要以 https:// 开头"));
    }
    if url.host_str().is_none() || !url.username().is_empty() || url.password().is_some() || url.query().is_some() || url.fragment().is_some() {
        return Err(bad("只写主机和路径，不要带用户名、? 参数或 #"));
    }
    Ok(url)
}

/// What a builder fills in to register a service, or to change one: a key left empty stays as it was.
#[derive(Default)]
pub struct Form {
    pub name: String,
    pub base: String,
    pub auth: String,
    pub param: String,
    pub secret: String,
    pub sign_key: String,
    pub verify_key: String,
    pub note: String,
}

const FORBIDDEN_HEADERS: [&str; 10] = ["host", "content-length", "transfer-encoding", "connection", "upgrade", "te", "trailer", "keep-alive", "expect", "cookie"];

/// Registers a service, or changes the one of that name. The keys are checked, then encrypted; none is kept as
/// it was typed.
pub fn save(conn: &Connection, data_dir: &Path, f: &Form) -> Result<(), String> {
    let name = f.name.trim();
    if !valid_name(name) {
        return Err("服务的名字用小写字母开头，只用小写字母、数字和下划线，最多 32 个字：alipay、sms、maps。".into());
    }
    let base = base_of(&f.base)?;
    let base = base.as_str().trim_end_matches('/').replacen(STAND_IN, ANY, 1);
    let auth = f.auth.trim();
    if !AUTH.iter().any(|(k, _)| *k == auth) {
        return Err(format!("不认识的认证方式“{auth}”：可选 {}。", AUTH.map(|(k, _)| k).join("、")));
    }
    let param = f.param.trim();
    match auth {
        "header" if reqwest::header::HeaderName::from_bytes(param.as_bytes()).is_err() || FORBIDDEN_HEADERS.contains(&param.to_ascii_lowercase().as_str()) => {
            return Err("请填密钥放在哪个请求头里，比如 X-API-Key。".into())
        }
        "query" if param.is_empty() || param.len() > 64 || !param.chars().all(|c| c.is_ascii_alphanumeric() || "_-.".contains(c)) => return Err("请填密钥放在哪个网址参数里，比如 key。".into()),
        _ => {}
    }
    let (secret, sign_key, verify_key) = (f.secret.trim(), f.sign_key.trim(), f.verify_key.trim());
    if secret.chars().count() > 4096 || sign_key.len() > 16 * 1024 || verify_key.len() > 16 * 1024 || f.note.chars().count() > 200 {
        return Err("密钥或说明太长了。".into());
    }
    if auth == "basic" && !secret.is_empty() && !secret.contains(':') {
        return Err("Basic 认证的密钥写成 用户名:密码。".into());
    }
    if !sign_key.is_empty() {
        private_key(sign_key)?;
    }
    if !verify_key.is_empty() {
        public_key(verify_key)?;
    }
    // (secret, sign_key, verify_key, base) of the service as it is.
    type Kept = (Option<String>, Option<String>, Option<String>, String);
    let had: Option<Kept> = conn
        .query_row("SELECT secret, sign_key, verify_key, base FROM services WHERE name = ?1", [name], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .optional()
        .map_err(db)?;
    // The key goes where the address says: one kept from before goes only where it went before.
    let moved = had.as_ref().is_some_and(|h| h.0.is_some() && base_of(&h.3).map(|u| u.origin()) != base_of(&base).map(|u| u.origin()));
    if moved && secret.is_empty() {
        return Err("服务换了主机：请把密钥重新填一遍（密钥只发到填它时的那个地址）。".into());
    }
    let kept = |typed: &str, field: &str, old: Option<Option<String>>| -> Result<Option<String>, String> {
        match typed {
            "" => Ok(old.flatten()),
            text if field == "secret" => seal(data_dir, &secret_owner(name, &base), text).map(Some),
            text => seal(data_dir, &format!("{name}:{field}"), text).map(Some),
        }
    };
    let secret = kept(secret, "secret", had.as_ref().map(|h| h.0.clone()))?;
    if secret.is_none() && auth != "none" {
        return Err("请填密钥：服务给你的 API key、token 或 用户名:密码。".into());
    }
    let sign_key = kept(sign_key, "sign_key", had.as_ref().map(|h| h.1.clone()))?;
    let verify_key = match verify_key {
        "" => had.as_ref().and_then(|h| h.2.clone()),
        text => Some(text.to_string()),
    };
    let param = Some(param).filter(|p| !p.is_empty() && matches!(auth, "header" | "query"));
    let note = Some(f.note.trim()).filter(|n| !n.is_empty());
    if had.is_some() {
        conn.execute(
            "UPDATE services SET base = ?2, auth = ?3, param = ?4, secret = ?5, sign_key = ?6, verify_key = ?7, note = ?8 WHERE name = ?1",
            params![name, base, auth, param, secret, sign_key, verify_key, note],
        )
        .map_err(db)?;
    } else {
        if conn.query_row("SELECT COUNT(*) FROM services", [], |r| r.get::<_, i64>(0)).map_err(db)? >= MAX_SERVICES {
            return Err(format!("最多 {MAX_SERVICES} 个外部服务：先删掉不用的。"));
        }
        conn.execute(
            "INSERT INTO services(name, base, auth, param, secret, sign_key, verify_key, note) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![name, base, auth, param, secret, sign_key, verify_key, note],
        )
        .map_err(db)?;
    }
    Ok(())
}

pub fn remove(conn: &Connection, name: &str) -> Result<(), String> {
    conn.execute("DELETE FROM services WHERE name = ?1", [name]).map(drop).map_err(db)
}

/// Every service, for the settings page and for `list_services`: where it is and what it holds, never a key.
pub fn list(conn: &Connection) -> Vec<Value> {
    let Ok(mut st) = conn.prepare("SELECT name, base, auth, param, note, secret IS NOT NULL, sign_key IS NOT NULL, verify_key IS NOT NULL, created_at FROM services ORDER BY name") else {
        return vec![];
    };
    let rows = st.query_map([], |r| {
        let auth: String = r.get(2)?;
        Ok(json!({
            "name": r.get::<_, String>(0)?, "base": r.get::<_, String>(1)?, "auth": auth,
            "auth_label": AUTH.iter().find(|(k, _)| *k == auth).map_or("", |(_, l)| *l), "param": r.get::<_, Option<String>>(3)?,
            "note": r.get::<_, Option<String>>(4)?, "has_key": r.get::<_, bool>(5)?, "can_sign": r.get::<_, bool>(6)?, "can_verify": r.get::<_, bool>(7)?,
            "created_at": r.get::<_, String>(8)?,
        }))
    });
    rows.map(|rows| rows.filter_map(Result::ok).collect()).unwrap_or_default()
}

/// The settings page's part.
pub fn section(sys: &crate::System) -> Value {
    json!({ "list": list(&sys.conn()), "auth": AUTH.map(|(k, label)| json!({ "key": k, "label": label })) })
}

struct Service {
    base: String,
    auth: String,
    param: Option<String>,
    secret: Option<String>,
    sign_key: Option<String>,
    verify_key: Option<String>,
}

fn load(conn: &Connection, name: &str) -> Result<Service, String> {
    conn.query_row("SELECT base, auth, param, secret, sign_key, verify_key FROM services WHERE name = ?1", [name], |r| {
        Ok(Service { base: r.get(0)?, auth: r.get(1)?, param: r.get(2)?, secret: r.get(3)?, sign_key: r.get(4)?, verify_key: r.get(5)? })
    })
    .optional()
    .map_err(db)?
    .ok_or_else(|| format!("没有叫“{name}”的外部服务：外部服务由管理员在 设置 → 外部服务 里登记，用 list_services 看有哪些。"))
}

// ---- calling ----

fn text_of(v: &Value) -> String {
    v.as_str().map_or_else(|| v.to_string(), String::from)
}

/// `services.call(name, path, options)`: one request to a registered service. Returns `{status, ok, headers, text,
/// body}` (`body` is the answer read as JSON, when it is JSON). Blocks for as long as the service takes, up to
/// `TIMEOUT` (or the call's own `timeout`, at most `LONGEST`). Unless `send` is false (a trial run): then all is
/// checked, nothing is sent, and the answer says `trial: true`.
pub fn call(conn: &Connection, data_dir: &Path, args: &Value, send: bool) -> Result<Value, String> {
    let ready = prepare(conn, data_dir, args)?;
    if !send {
        return Ok(json!({ "status": 0, "ok": false, "trial": true, "headers": {}, "text": "", "body": null }));
    }
    let hidden = ready.hidden.clone();
    let (status, got, bytes) = block(ready.send(MAX_ANSWER))??;
    Ok(answer(&hidden, status, got, &bytes))
}

/// The longest a call may ask to wait (`timeout`), in seconds: a service that holds a request open until it has news.
pub const LONGEST: u64 = 60;

/// A request to a registered service, checked and ready to go: where, how, and what is never to be shown back.
pub struct Ready {
    url: reqwest::Url,
    method: String,
    headers: Vec<(String, String)>,
    body: Option<(&'static str, Vec<u8>)>,
    timeout: Duration,
    /// The key as it may be repeated in an answer, longest first.
    pub hidden: Vec<String>,
}

impl Ready {
    /// Sends it, outside any database connection: (status, headers, the answer's bytes, at most `max`).
    pub async fn send(self, max: usize) -> Sent {
        request(self.url, self.method, self.headers, self.body, self.timeout, max).await
    }
}

/// What a service answered, as `services.call` gives it: the key taken out of whatever repeats it.
pub fn answer(hidden: &[String], status: u16, got: Vec<(String, String)>, bytes: &[u8]) -> Value {
    // Whatever repeats the key back (an echo, an error that quotes the request) does not hand it to the script.
    let scrub = |text: String| hidden.iter().fold(text, |t, h| t.replace(h.as_str(), "***"));
    let text = scrub(String::from_utf8_lossy(bytes).into_owned());
    let mut heads = serde_json::Map::new();
    for (k, v) in got {
        let v = scrub(v);
        match heads.get_mut(&k) {
            Some(Value::String(had)) => *had = format!("{had}, {v}"),
            _ => drop(heads.insert(k, json!(v))),
        }
    }
    let is_json = heads.get("content-type").and_then(Value::as_str).is_some_and(|t| t.contains("json"));
    // Some services answer JSON as text/plain: what reads as JSON is given as JSON.
    let parsed = serde_json::from_str(&text).ok().filter(|_| is_json || text.trim_start().starts_with('{')).unwrap_or(Value::Null);
    json!({ "status": status, "ok": (200..300).contains(&status), "headers": heads, "text": text, "body": parsed })
}

/// Checks a call (`[name, path, options]`) and makes it ready to send.
pub fn prepare(conn: &Connection, data_dir: &Path, args: &Value) -> Result<Ready, String> {
    let name = args[0].as_str().ok_or("services.call 的第一个参数是服务的名字。")?;
    let path = args[1].as_str().ok_or("services.call 的第二个参数是路径，以 / 开头，比如 \"/v1/messages\"。")?;
    let opts = &args[2];
    let s = load(conn, name)?;
    let secret = s.secret.as_deref().map(|t| open(data_dir, &secret_owner(name, &s.base), t)).transpose()?;
    if !path.starts_with('/') || path.contains('#') || path.contains("://") {
        return Err(format!("路径要以 / 开头，接在服务的地址后面：{}/…", s.base));
    }
    // A service of a whole domain: the call says which host under it.
    let host = opts.get("host").and_then(Value::as_str);
    let base_text = match (s.base.split_once(ANY), host) {
        (Some((scheme, rest)), Some(h)) => {
            let domain = rest.split(['/', ':']).next().unwrap_or_default();
            let h = h.trim().to_ascii_lowercase();
            if !h.ends_with(&format!(".{domain}")) || !h.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-') || h.contains("..") {
                return Err(format!("host 要是 {domain} 下面的一台主机，比如 api.{domain}；收到的是 {h}。"));
            }
            format!("{scheme}://{h}{}", &rest[domain.len()..])
        }
        (Some((_, rest)), None) => {
            let domain = rest.split(['/', ':']).next().unwrap_or_default();
            return Err(format!("这个服务登记的是 *.{domain}：调用时用 host 说发到哪一台，比如 host: \"api.{domain}\"。"));
        }
        (None, Some(_)) => return Err("host 只用在登记成 https://*.域名 的服务上。".into()),
        (None, None) => s.base.clone(),
    };
    let mut url = reqwest::Url::parse(&format!("{base_text}{path}")).map_err(|_| format!("“{path}”接在 {base_text} 后面不是一个网址。"))?;
    let base = reqwest::Url::parse(&base_text).map_err(|e| e.to_string())?;
    let prefix = base.path().trim_end_matches('/');
    if url.origin() != base.origin() || !(url.path() == prefix || url.path().starts_with(&format!("{prefix}/"))) {
        return Err(format!("请求只能发到 {base_text} 下面。"));
    }
    if let Some(q) = opts.get("query") {
        let q = q.as_object().ok_or("query 是一个对象：{ 参数名: 值 }。")?;
        let mut pairs = url.query_pairs_mut();
        for (k, v) in q {
            pairs.append_pair(k, &text_of(v));
        }
    }
    if let ("query", Some(p), Some(key)) = (s.auth.as_str(), &s.param, &secret) {
        // What the script put under that name gives way to the key.
        let kept: Vec<(String, String)> = url.query_pairs().filter(|(k, _)| k != p).map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
        url.query_pairs_mut().clear().extend_pairs(kept).append_pair(p, key);
    }
    let given = |k: &str| opts.get(k).filter(|v| !v.is_null());
    let method = match opts.get("method").and_then(Value::as_str).map(str::to_ascii_uppercase) {
        Some(m) if ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD"].contains(&m.as_str()) => m,
        Some(m) => return Err(format!("不支持的 method“{m}”：GET、POST、PUT、PATCH、DELETE、HEAD。")),
        None if given("json").or(given("form")).or(given("body")).is_some() => "POST".into(),
        None => "GET".into(),
    };
    let mut headers: Vec<(String, String)> = vec![];
    if let Some(h) = given("headers") {
        for (k, v) in h.as_object().ok_or("headers 是一个对象：{ 请求头: 值 }。")? {
            if FORBIDDEN_HEADERS.contains(&k.to_ascii_lowercase().as_str()) || k.to_ascii_lowercase().starts_with("proxy-") {
                return Err(format!("请求头 {k} 由服务器自己定，不能写。"));
            }
            headers.push((k.clone(), text_of(v)));
        }
    }
    let body: Option<(&str, Vec<u8>)> = match (given("json"), given("form"), given("body")) {
        (Some(j), None, None) => Some(("application/json", j.to_string().into_bytes())),
        (None, Some(f), None) => {
            let f = f.as_object().ok_or("form 是一个对象：{ 字段: 值 }。")?;
            let mut text = reqwest::Url::parse("x:/").expect("a url");
            text.query_pairs_mut().extend_pairs(f.iter().map(|(k, v)| (k.clone(), text_of(v))));
            Some(("application/x-www-form-urlencoded", text.query().unwrap_or_default().as_bytes().to_vec()))
        }
        (None, None, Some(b)) => Some(("text/plain; charset=utf-8", b.as_str().ok_or("body 是文字；要发 JSON 用 json。")?.as_bytes().to_vec())),
        (None, None, None) => None,
        _ => return Err("json、form、body 只给一个。".into()),
    };
    if body.as_ref().is_some_and(|(_, b)| b.len() > MAX_SENT) {
        return Err(format!("发出去的内容太大：最多 {} KB。", MAX_SENT / 1024));
    }
    // The key goes on last: what the script set under that name gives way to it.
    let mut hidden: Vec<String> = vec![];
    match (s.auth.as_str(), &secret) {
        ("bearer", Some(key)) => {
            headers.retain(|(k, _)| !k.eq_ignore_ascii_case("authorization"));
            headers.push(("Authorization".into(), format!("Bearer {key}")));
        }
        ("basic", Some(key)) => {
            let token = b64().encode(key);
            headers.retain(|(k, _)| !k.eq_ignore_ascii_case("authorization"));
            headers.push(("Authorization".into(), format!("Basic {token}")));
            hidden.push(token);
            hidden.extend(key.split_once(':').map(|(_, password)| password.to_string()));
        }
        ("header", Some(key)) => {
            let p = s.param.clone().unwrap_or_default();
            headers.retain(|(k, _)| !k.eq_ignore_ascii_case(&p));
            headers.push((p, key.clone()));
        }
        _ => {}
    }
    hidden.extend(secret.clone());
    // As it went into the address, too: an answer that quotes the request quotes it so.
    if let ("query", Some(key)) = (s.auth.as_str(), &secret) {
        let mut q = reqwest::Url::parse("x:/").expect("a url");
        q.query_pairs_mut().append_pair("k", key);
        hidden.extend(q.query().and_then(|t| t.strip_prefix("k=")).map(String::from));
    }
    // And as JSON that escapes its slashes writes it.
    hidden.extend(hidden.iter().filter(|h| h.contains('/')).map(|h| h.replace('/', "\\/")).collect::<Vec<_>>());
    hidden.retain(|h| h.len() >= 4);
    hidden.sort_by_key(|h| std::cmp::Reverse(h.len()));
    if url.as_str().len() + headers.iter().map(|(k, v)| k.len() + v.len()).sum::<usize>() > 32 * 1024 {
        return Err("网址和请求头加起来太长了：最多 32 KB。".into());
    }
    let timeout = match opts.get("timeout").filter(|t| !t.is_null()) {
        None => TIMEOUT,
        Some(t) => match t.as_u64() {
            Some(n) if (1..=LONGEST).contains(&n) => Duration::from_secs(n),
            _ => return Err(format!("timeout 是秒数，1 到 {LONGEST}。")),
        },
    };
    Ok(Ready { url, method, headers, body, timeout, hidden })
}

pub type Sent = Result<(u16, Vec<(String, String)>, Vec<u8>), String>;

/// Runs a request to its end on a runtime of its own, on a thread of its own: the caller may be on a runtime's
/// thread, or on none.
fn block(request: impl std::future::Future<Output = Sent> + Send) -> Result<Sent, String> {
    std::thread::scope(|s| {
        s.spawn(|| {
            tokio::runtime::Builder::new_current_thread().enable_all().build().map(|rt| {
                let out = rt.block_on(request);
                // A name lookup that hung past the timeout is not waited for.
                rt.shutdown_background();
                out
            })
        })
            .join()
            .map_err(|_| "发请求的线程意外结束了。".to_string())?
            .map_err(|e| format!("发不了请求：{e}"))
    })
}

async fn request(url: reqwest::Url, method: String, headers: Vec<(String, String)>, body: Option<(&str, Vec<u8>)>, timeout: Duration, max: usize) -> Sent {
    let started = Instant::now();
    let host = url.host_str().ok_or("地址里没有主机名。")?.to_string();
    let port = url.port_or_known_default().unwrap_or(443);
    let bare = host.trim_matches(|c| c == '[' || c == ']').to_string();
    let addrs: Vec<SocketAddr> = tokio::time::timeout(TIMEOUT.min(timeout), tokio::net::lookup_host((bare.as_str(), port)))
        .await
        .map_err(|_| format!("找“{host}”超时了。"))?
        .map_err(|e| format!("找不到“{host}”：{e}"))?
        .collect();
    let Some(addr) = addrs.first().copied() else { return Err(format!("找不到“{host}”。")) };
    // The address that was checked is the one asked: a name cannot turn into a private address in between.
    if addrs.iter().any(|a| !crate::websearch::public(a.ip())) {
        return Err(format!("“{host}”是内网或本机地址：请求不会发到那里。"));
    }
    let http = reqwest::Client::builder()
        .timeout(timeout.saturating_sub(started.elapsed()))
        .redirect(reqwest::redirect::Policy::none())
        // A proxy would look the name up again, and go where the check above did not look.
        .no_proxy()
        .user_agent("cms-harness")
        .resolve(&bare, addr)
        .build()
        .map_err(|e| e.to_string())?;
    let method = reqwest::Method::from_bytes(method.as_bytes()).map_err(|e| e.to_string())?;
    let mut req = http.request(method, url);
    if let Some((kind, bytes)) = body {
        if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("content-type")) {
            req = req.header(reqwest::header::CONTENT_TYPE, kind);
        }
        req = req.body(bytes);
    }
    for (k, v) in headers {
        req = req.header(k, v);
    }
    // The address may carry a key (`query`): an error must not repeat it.
    let mut resp = req.send().await.map_err(|e| if e.is_timeout() { format!("“{host}”超过 {} 秒没有回答。", timeout.as_secs()) } else { format!("连不上“{host}”：{}", e.without_url()) })?;
    let status = resp.status().as_u16();
    let got = resp.headers().iter().map(|(k, v)| (k.as_str().to_string(), String::from_utf8_lossy(v.as_bytes()).into_owned())).collect();
    let mut bytes = Vec::new();
    loop {
        match resp.chunk().await {
            Ok(Some(chunk)) => {
                bytes.extend_from_slice(&chunk);
                if bytes.len() > max {
                    return Err(format!("“{host}”的回答超过了 {} MB。", max.div_ceil(1024 * 1024)));
                }
            }
            Ok(None) => break,
            Err(e) => return Err(if e.is_timeout() { format!("“{host}”超过 {} 秒没有回答完。", timeout.as_secs()) } else { format!("读“{host}”的回答失败：{}", e.without_url()) }),
        }
    }
    Ok((status, got, bytes))
}

// ---- signing with a service's keys ----

/// What `services.hmac` and `services.sign` give in a trial run.
pub const TRIAL: &str = "trial-run-not-signed";

fn encode(bytes: &[u8], opts: &Value, default: &str) -> Result<String, String> {
    match opts.get("encoding").and_then(Value::as_str).unwrap_or(default) {
        "hex" => Ok(hex::encode(bytes)),
        "base64" => Ok(b64().encode(bytes)),
        other => Err(format!("encoding 是 hex 或 base64，收到的是 {other}。")),
    }
}

fn texts(v: &Value, what: &str) -> Result<Vec<String>, String> {
    match v {
        Value::Null => Ok(vec![]),
        Value::Array(a) => a.iter().map(|p| p.as_str().map(String::from).ok_or_else(|| format!("{what} 里每一项都是文字。"))).collect(),
        _ => Err(format!("{what} 是一个文字的列表。")),
    }
}

/// `services.hmac(name, text, options)`: HMAC of `text` with the service's key. Options: `hash` (`sha256`, the
/// default, `sha1`, `sha512`), `encoding` (`hex`, the default, or `base64`), `prefix` and `suffix` put around the key
/// (Alibaba Cloud signs with key + "&"), and `chain`: texts the key is first signed through, in order, each result being
/// the next key (AWS SigV4 and Tencent Cloud TC3 derive their signing key so, from "AWS4" or "TC3" + key).
/// A trial (`real` false) checks everything and gives a signature that is not one.
pub fn hmac(conn: &Connection, data_dir: &Path, args: &Value, real: bool) -> Result<Value, String> {
    let name = args[1].as_str().ok_or("services.hmac 的第一个参数是服务的名字。")?;
    let text = args[2].as_str().ok_or("services.hmac 的第二个参数是要签的文字。")?;
    let opts = &args[3];
    let s = load(conn, name)?;
    let key = open(data_dir, &secret_owner(name, &s.base), s.secret.as_deref().ok_or_else(|| format!("外部服务“{name}”没有填密钥，签不了。"))?)?;
    let alg = match opts.get("hash").and_then(Value::as_str).unwrap_or("sha256") {
        "sha256" => ring::hmac::HMAC_SHA256,
        "sha1" => ring::hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY,
        "sha512" => ring::hmac::HMAC_SHA512,
        other => return Err(format!("hash 是 sha256、sha1 或 sha512，收到的是 {other}。")),
    };
    let word = |k: &str| opts.get(k).and_then(Value::as_str).unwrap_or_default();
    let mut k = [word("prefix"), &key, word("suffix")].concat().into_bytes();
    for part in texts(&opts["chain"], "chain")? {
        k = ring::hmac::sign(&ring::hmac::Key::new(alg, &k), part.as_bytes()).as_ref().to_vec();
    }
    let tag = ring::hmac::sign(&ring::hmac::Key::new(alg, &k), text.as_bytes());
    let signed = encode(tag.as_ref(), opts, "hex")?;
    Ok(json!(if real { signed } else { TRIAL.to_string() }))
}

/// `pkcs1` (the default: Alipay RSA2, WeChat Pay) or `pss`, with `sha256` (the default), `sha384` or `sha512`.
fn padding(opts: &Value) -> Result<(&'static str, &'static str), String> {
    let hash = match opts.get("hash").and_then(Value::as_str).unwrap_or("sha256") {
        "sha256" => "sha256",
        "sha384" => "sha384",
        "sha512" => "sha512",
        other => return Err(format!("RSA 的 hash 是 sha256、sha384 或 sha512，收到的是 {other}。")),
    };
    let pad = match opts.get("padding").and_then(Value::as_str).unwrap_or("pkcs1") {
        "pkcs1" => "pkcs1",
        "pss" => "pss",
        other => return Err(format!("padding 是 pkcs1 或 pss，收到的是 {other}。")),
    };
    Ok((pad, hash))
}

/// `services.sign(name, text, options)`: an RSA signature of `text` with the service's private key, base64 unless
/// `encoding: "hex"`.
pub fn sign(conn: &Connection, data_dir: &Path, args: &Value, real: bool) -> Result<Value, String> {
    use ring::signature::*;
    let name = args[1].as_str().ok_or("services.sign 的第一个参数是服务的名字。")?;
    let text = args[2].as_str().ok_or("services.sign 的第二个参数是要签的文字。")?;
    let opts = &args[3];
    let s = load(conn, name)?;
    let pem = open(data_dir, &format!("{name}:sign_key"), s.sign_key.as_deref().ok_or_else(|| format!("外部服务“{name}”没有填签名用的私钥。"))?)?;
    let pair = private_key(&pem)?;
    let alg: &'static dyn RsaEncoding = match padding(opts)? {
        ("pkcs1", "sha256") => &RSA_PKCS1_SHA256,
        ("pkcs1", "sha384") => &RSA_PKCS1_SHA384,
        ("pkcs1", _) => &RSA_PKCS1_SHA512,
        (_, "sha256") => &RSA_PSS_SHA256,
        (_, "sha384") => &RSA_PSS_SHA384,
        _ => &RSA_PSS_SHA512,
    };
    let mut out = vec![0u8; pair.public().modulus_len()];
    pair.sign(alg, &ring::rand::SystemRandom::new(), text.as_bytes(), &mut out).map_err(|_| "签名失败。".to_string())?;
    let signed = encode(&out, opts, "base64")?;
    Ok(json!(if real { signed } else { TRIAL.to_string() }))
}

/// `services.verify(name, text, signature, options)`: whether the service signed `text` (RSA, with the public key
/// registered for it). The signature is base64 (or URL-safe base64), or hex with `encoding: "hex"`.
pub fn verify(conn: &Connection, args: &Value) -> Result<Value, String> {
    use ring::signature::*;
    let name = args[1].as_str().ok_or("services.verify 的第一个参数是服务的名字。")?;
    let (text, signature) = (args[2].as_str().ok_or("services.verify 的第二个参数是签过的原文。")?, args[3].as_str().ok_or("services.verify 的第三个参数是签名。")?);
    let opts = &args[4];
    let s = load(conn, name)?;
    let key = public_key(s.verify_key.as_deref().ok_or_else(|| format!("外部服务“{name}”没有填验签用的公钥。"))?)?;
    let signature = match opts.get("encoding").and_then(Value::as_str) {
        Some("hex") => hex::decode(signature.trim()).ok(),
        _ => b64().decode(signature.trim()).ok().or_else(|| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(signature.trim().trim_end_matches('=')).ok()),
    };
    let Some(signature) = signature else { return Ok(json!(false)) };
    let alg: &'static dyn VerificationAlgorithm = match padding(opts)? {
        ("pkcs1", "sha256") => &RSA_PKCS1_2048_8192_SHA256,
        ("pkcs1", "sha384") => &RSA_PKCS1_2048_8192_SHA384,
        ("pkcs1", _) => &RSA_PKCS1_2048_8192_SHA512,
        (_, "sha256") => &RSA_PSS_2048_8192_SHA256,
        (_, "sha384") => &RSA_PSS_2048_8192_SHA384,
        _ => &RSA_PSS_2048_8192_SHA512,
    };
    Ok(json!(UnparsedPublicKey::new(alg, &key).verify(text.as_bytes(), &signature).is_ok()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_open_only_where_they_were_sealed() {
        let dir = crate::scratch::root().join(format!("hc-seal-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sealed = seal(&dir, "sms:secret", "sk-123456").unwrap();
        assert!(!sealed.contains("sk-123456"));
        assert_eq!(open(&dir, "sms:secret", &sealed).unwrap(), "sk-123456");
        assert!(open(&dir, "maps:secret", &sealed).is_err(), "moved to another service it does not open");
        let other = crate::scratch::root().join(format!("hc-seal-other-{}", std::process::id()));
        std::fs::create_dir_all(&other).unwrap();
        assert!(open(&other, "sms:secret", &sealed).unwrap_err().contains("重新填"), "another server's key does not open it");
        let _ = (std::fs::remove_dir_all(&dir), std::fs::remove_dir_all(&other));
    }

    #[test]
    fn a_key_sealed_before_keys_were_bound_to_hosts_is_bound_to_the_host_it_has() {
        let dir = crate::scratch::root().join(format!("hc-bind-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let conn = crate::store::setup(Connection::open_in_memory().unwrap()).unwrap();
        let old = |name: &str| {
            let sealed = seal(&dir, &format!("{name}:secret"), "sk-123456").unwrap();
            conn.execute("INSERT INTO services(name, base, auth, secret) VALUES (?1, 'https://sms.example.com', 'bearer', ?2)", params![name, sealed]).unwrap();
        };
        let opens = |name: &str| call(&conn, &dir, &json!([name, "/send", {}]), false);
        old("sms");
        assert!(opens("sms").unwrap_err().contains("重新填"), "not until it is bound");
        bind_keys(&conn, &dir, None).unwrap();
        opens("sms").unwrap();
        // After a restore: only a service that was here before it, going where it went, keeps such a key.
        old("pay");
        old("maps");
        conn.execute("UPDATE services SET base = 'https://elsewhere.example.com' WHERE name = 'maps'", []).unwrap();
        let before = vec![("pay".to_string(), "https://sms.example.com".to_string()), ("maps".to_string(), "https://sms.example.com".to_string())];
        bind_keys(&conn, &dir, Some(&before)).unwrap();
        opens("pay").unwrap();
        let gone: Option<String> = conn.query_row("SELECT secret FROM services WHERE name = 'maps'", [], |r| r.get(0)).unwrap();
        assert_eq!(gone, None, "an old key is not sent to a new address");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
