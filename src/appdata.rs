//! A system's own data: the tables its back end makes, kept apart from what the harness keeps for the system.
//!
//! Each system has a second database, `app.db` in its folder (`systems/<name>/app.db`): nothing of the harness is in
//! it, only the tables its migrations make and the rows its back end writes. It is what leaves with a system taken
//! out (with its front end and its interface description), and what a system's functions reach with `sql(…)`.
//!
//! The back end lives in the system's site files, under `_server/`, drafted, published and versioned like any other
//! file:
//! - `_server/routes.json`: the addresses the front end calls, each to a function (`_server/_fn/<name>.js`, a server
//!   function like any other). `[{ "method": "GET", "path": "/api/products/:id", "fn": "products" }]`: a segment
//!   `:name` is a parameter (`req.params.name`), a last segment `*` takes the rest (`req.params["*"]`).
//!   `{ "path": "/api/live", "stream": "orders" }` is a stream instead: server-sent events, one each time a run of
//!   the system's functions sends `signal("orders", …)` and is kept.
//!   A route may take any address but the harness's own (`reserved`): `/api/v1/…`, `/account/…` and `/uploads/…`
//!   too, when the front end was written for those; the harness's own answer there stays at `/_hc/api/v1/…` etc.
//! - `_server/migrations/<NNN>-<what>.sql`: the shape of `app.db`, in the order of their names. A migration is
//!   applied once, in the publish that puts it live (`stage`): on the data as it is, in a transaction kept only
//!   with the release, so one the data cannot take stops the release and changes nothing. It is remembered in
//!   `_hc_migrations` inside `app.db`, with a mark of its text: one changed after it was applied is not applied
//!   again, and a publish says so.
//!
//! What it is not: a place for the harness's own data, or for another system's. A script reaches only its own
//! system's `app.db`, and only through one statement at a time of the kinds `STATEMENTS` lists: no attaching
//! another file, no changing the shape of a table (that is a migration's to do), no pragmas.

use crate::db::{Connection, Value as Sql};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

/// The folder of a system's back end, among its site files.
pub const SERVER: &str = "_server";
/// The routes file.
pub const ROUTES: &str = "_server/routes.json";
/// Where the migrations are.
pub const MIGRATIONS: &str = "_server/migrations/";
/// Most routes one system may have.
const MAX_ROUTES: usize = 500;
/// Most rows `sql(…)` hands back at once.
pub const MAX_ROWS: usize = 1000;
/// What a script may run on `app.db`: reading and changing rows.
const STATEMENTS: [&str; 6] = ["select", "with", "insert", "update", "delete", "replace"];

/// Where system `name`'s own data is, in the environment whose data folder is `home`.
pub fn path(home: &Path, name: &str) -> PathBuf {
    home.join("systems").join(name).join("app.db")
}

/// Opens (making it when it is not there yet) system `name`'s `app.db`, with the table that remembers migrations.
pub fn open(home: &Path, name: &str) -> Result<Connection, String> {
    let file = path(home, name);
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("建不了系统 {name} 的数据文件夹：{e}"))?;
    }
    let conn = Connection::open(&file).map_err(|e| format!("打不开系统 {name} 自己的数据（app.db）：{e}"))?;
    conn.use_wal();
    record_table(&conn).map_err(|e| format!("系统 {name} 的数据没法准备好：{e}"))?;
    // Whatever runs here (migrations, scripts) reaches this file and nothing else.
    conn.confine().map_err(|e| format!("系统 {name} 的数据没法准备好：{e}"))?;
    Ok(conn)
}

/// The table that remembers which migrations a system's own data has had, each with a mark of its text (`mark`;
/// none for one applied before marks were kept).
fn record_table(conn: &Connection) -> Result<(), crate::db::Error> {
    conn.execute_batch("CREATE TABLE IF NOT EXISTS _hc_migrations(name TEXT PRIMARY KEY, applied_at TEXT NOT NULL DEFAULT (datetime('now')), sha TEXT);")?;
    if !conn.has_column("_hc_migrations", "sha")? {
        conn.execute_batch("ALTER TABLE _hc_migrations ADD COLUMN sha TEXT")?;
    }
    Ok(())
}

/// What a migration's text is remembered by: the same for the same statements, however the file ends its lines.
fn mark(text: &str) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(text.replace("\r\n", "\n").trim().as_bytes()))
}

/// A consistent copy of system `name`'s own data into `to` (a backup, a system taken out), made through a
/// connection of the harness's own: the system's connection is confined to its file and may not write another.
/// Nothing when the system has none yet.
pub fn copy(home: &Path, name: &str, to: &Path) -> Result<bool, String> {
    let from = path(home, name);
    if !from.exists() {
        return Ok(false);
    }
    let c = Connection::open(&from).map_err(|e| format!("打不开系统 {name} 自己的数据：{e}"))?;
    let _ = std::fs::remove_file(to);
    // The owner's alone, as every copy of a database the harness makes.
    crate::store::private_file(to).map_err(|e| format!("复制系统 {name} 自己的数据失败：{e}"))?;
    c.execute("VACUUM INTO ?1", [to.to_string_lossy().as_ref()]).map_err(|e| format!("复制系统 {name} 自己的数据失败：{e}"))?;
    Ok(true)
}

/// A copy of a system's own data (`copy`) without the harness's record of its migrations: the system's tables and
/// rows and nothing else, as it leaves when the system is taken out.
pub fn without_record(file: &Path) -> Result<(), String> {
    let c = Connection::open(file).map_err(|e| format!("打不开拿出去的数据：{e}"))?;
    c.execute_batch("DROP TABLE IF EXISTS _hc_migrations; VACUUM;").map_err(|e| format!("整理拿出去的数据失败：{e}"))
}

/// A throwaway copy of system `name`'s own data with the migrations still in the drafts applied: what a preview's
/// trial run reads and writes, so a back end built in the drafts can be tried before its tables are published.
/// The file goes when the returned guard is dropped.
// ponytail: copied whole for each trial run that asks; keep one draft copy per system when its data grows large.
pub fn draft(home: &Path, name: &str, conn: &Connection) -> Result<Draft, String> {
    let dir = path(home, name).parent().map(Path::to_path_buf).unwrap_or_else(|| home.to_path_buf());
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let file = dir.join(format!("app.preview-{:016x}.db", rand::random::<u64>()));
    copy(home, name, &file)?;
    let c = Connection::open(&file).map_err(|e| format!("草稿的数据准备不好：{e}"))?;
    let guard = Draft { conn: Some(c), file };
    let c = guard.conn.as_ref().expect("just made");
    record_table(c).map_err(|e| e.to_string())?;
    c.confine().map_err(|e| e.to_string())?;
    let pending = pending(c, migrations(conn, crate::site::Mode::Preview)?, false, &mut vec![])?;
    for (name, text) in &pending {
        c.execute_batch(text).map_err(|e| format!("草稿里的迁移 {name} 做不成：{e}"))?;
        c.execute("INSERT INTO _hc_migrations(name, sha) VALUES (?1, ?2)", [name.as_str(), mark(text).as_str()]).map_err(|e| e.to_string())?;
    }
    Ok(guard)
}

/// The migrations in the drafts that the system's own data (`app`) has not had done on it yet, by name: what a
/// publish will do, and what `draft` does on its copy.
pub fn waiting(app: &Connection, conn: &Connection) -> Result<Vec<String>, String> {
    Ok(pending(app, migrations(conn, crate::site::Mode::Preview)?, false, &mut vec![])?.into_iter().map(|(name, _)| name).collect())
}

/// A preview's copy of a system's own data (`draft`): removed when dropped.
pub struct Draft {
    conn: Option<Connection>,
    file: PathBuf,
}

impl Draft {
    pub fn conn(&self) -> &Connection {
        self.conn.as_ref().expect("held until dropped")
    }
}

impl Drop for Draft {
    fn drop(&mut self) {
        drop(self.conn.take());
        for f in [self.file.clone(), self.file.with_extension("db-wal"), self.file.with_extension("db-shm")] {
            let _ = std::fs::remove_file(f);
        }
    }
}

/// Whether system `name`'s own data has tables of its own (beyond the migrations' record).
pub fn has_tables(home: &Path, name: &str) -> Result<bool, String> {
    let from = path(home, name);
    if !from.exists() {
        return Ok(false);
    }
    let tables = Connection::open(&from).and_then(|c| c.tables()).map_err(|e| format!("打不开系统 {name} 自己的数据：{e}"))?;
    Ok(tables.iter().any(|t| !t.starts_with("_hc_") && !t.starts_with("sqlite_")))
}

/// Moves an `app.db` that no connection has open from `from` to `to`, with its log if one was left; whatever log was
/// at `to` goes first, so it is never read into the file moved in.
pub fn relocate(from: &Path, to: &Path) -> Result<(), String> {
    let side = |p: &Path, s: &str| PathBuf::from(format!("{}{s}", p.display()));
    for s in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(side(to, s));
    }
    if let Some(dir) = to.parent() {
        crate::store::private_dir(dir).map_err(|e| format!("建不了 {}：{e}", dir.display()))?;
    }
    std::fs::rename(from, to).map_err(|e| format!("挪不动 {}：{e}", from.display()))?;
    if side(from, "-wal").exists() {
        std::fs::rename(side(from, "-wal"), side(to, "-wal")).map_err(|e| format!("挪不动 {}-wal：{e}", from.display()))?;
    }
    let _ = std::fs::remove_file(side(from, "-shm"));
    Ok(())
}

/// How a script wants the answer of `sql(…)`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Want {
    /// Every row, as objects by column name.
    All,
    /// The first row, or null.
    One,
    /// How many rows changed, and the last id made.
    Run,
}

impl Want {
    pub fn parse(s: &str) -> Want {
        match s {
            "one" => Want::One,
            "run" => Want::Run,
            _ => Want::All,
        }
    }
}

pub(crate) fn param(v: &Value) -> Result<Sql, String> {
    Ok(match v {
        Value::Null => Sql::Null,
        Value::Bool(b) => Sql::Integer(i64::from(*b)),
        Value::Number(n) => match n.as_i64() {
            Some(i) => Sql::Integer(i),
            None => Sql::Real(n.as_f64().unwrap_or_default()),
        },
        Value::String(s) => Sql::Text(s.clone()),
        // A list or an object is stored as its JSON: what `json_extract` reads.
        other => Sql::Text(other.to_string()),
    })
}

pub(crate) fn json_of(v: &Sql) -> Value {
    match v {
        Sql::Null => Value::Null,
        Sql::Integer(i) => json!(i),
        Sql::Real(f) => json!(f),
        Sql::Text(t) => json!(t),
        Sql::Blob(b) => json!(format!("<{} 字节>", b.len())),
    }
}

/// Whether `text` is one statement of the kinds a script may run.
fn allowed(text: &str) -> Result<(), String> {
    let t = text.trim().trim_end_matches(';').trim();
    let first = t.split(|c: char| !c.is_ascii_alphabetic()).next().unwrap_or_default().to_ascii_lowercase();
    if !STATEMENTS.contains(&first.as_str()) {
        return Err(format!("sql 只能读和改数据（{}）：建表、改表结构要写成迁移，放在 {MIGRATIONS} 下面，发布时生效。", STATEMENTS.join("、")));
    }
    // One statement: a `;` with something after it, outside quotes, is a second.
    let (mut quote, mut ended) = (None::<char>, false);
    for c in t.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '\'' || c == '"' || c == '`' => quote = Some(c),
            None if c == ';' => ended = true,
            None if ended && !c.is_whitespace() => return Err("sql 一次只能有一条语句。".into()),
            None => {}
        }
    }
    let lower = t.to_ascii_lowercase();
    if ["attach ", "detach ", "pragma ", "_hc_migrations", "load_extension"].iter().any(|w| lower.contains(w)) {
        return Err("sql 不能连别的数据库、改设置，也不能碰迁移记录。".into());
    }
    Ok(())
}

/// Runs one statement a script sent: `params` fill its `?` in order.
pub fn sql(conn: &Connection, text: &str, params: &Value, want: Want) -> Result<Value, String> {
    allowed(text)?;
    let values: Vec<Sql> = match params {
        Value::Null => vec![],
        Value::Array(a) => a.iter().map(param).collect::<Result<_, _>>()?,
        _ => return Err("sql 的第二个参数要是一个列表：按顺序填进语句里的 ?。".into()),
    };
    let fail = |e: crate::db::Error| format!("sql 没有运行成功：{e}");
    if want == Want::Run {
        let changed = conn.execute(text, values).map_err(fail)?;
        let last: i64 = conn.query_row("SELECT last_insert_rowid()", [], |r| r.get(0)).map_err(fail)?;
        return Ok(json!({ "changes": changed, "last_id": last }));
    }
    let mut st = conn.prepare(text).map_err(fail)?;
    let rows: Vec<Value> = st
        .query_map(values, |r| {
            let mut o = Map::new();
            for (i, name) in r.names().iter().enumerate() {
                o.insert(name.clone(), json_of(r.get_ref(i)?));
            }
            Ok(Value::Object(o))
        })
        .map_err(fail)?
        .take(MAX_ROWS + 1)
        .collect::<Result<_, _>>()
        .map_err(fail)?;
    if want == Want::One {
        return Ok(rows.into_iter().next().unwrap_or(Value::Null));
    }
    if rows.len() > MAX_ROWS {
        return Err(format!("sql 一次最多返回 {MAX_ROWS} 行：加上 LIMIT，分几次取。"));
    }
    Ok(Value::Array(rows))
}

/// One query that can only read: the database itself refuses any write while it runs (`query_only`), whatever the
/// statement says (`WITH … DELETE` included).
pub fn read(conn: &Connection, text: &str, params: &Value) -> Result<Value, String> {
    conn.execute_batch("PRAGMA query_only = ON").map_err(|e| e.to_string())?;
    let out = sql(conn, text, params, Want::All);
    let reset = conn.execute_batch("PRAGMA query_only = OFF").map_err(|e| e.to_string());
    let out = out.map_err(|e| if e.contains("readonly") || e.contains("read-only") || e.contains("query_only") { "这里只能查询，不能改数据。".to_string() } else { e })?;
    reset.map(|()| out)
}

/// One address of a system's back end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Route {
    pub method: String,
    pub path: String,
    /// The function it runs: `_server/_fn/<fn>`. Empty for a stream.
    pub func: String,
    /// The signal it streams (`signal(name)`), as server-sent events, in place of a function.
    pub stream: Option<String>,
    /// The signal it carries over a WebSocket (`signal(name)` goes to everyone connected), with `func`, when it
    /// names one, run for each message that comes in.
    pub socket: Option<String>,
    /// How long its function may run, when the route gives it more than a function's usual half second (`time_ms`,
    /// at most `MAX_TIME_MS`): a report, an import.
    pub time: Option<std::time::Duration>,
}

/// The longest a route may let its function run.
pub const MAX_TIME_MS: u64 = 30_000;

/// Where a stream route points in place of a function (`func_path`): no function is ever there.
const STREAMS: &str = "/_server/_stream/";
/// Where a socket route points (`func_path`): the signal's name, then `?` and its function when it has one.
const SOCKETS: &str = "/_server/_socket/";

/// Whether `name` may name a signal: what a script passes to `signal(…)` and a route streams.
pub fn signal_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 64 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.:".contains(&b))
}

/// The signal a route's address (`func_path`) streams, when it is a stream.
pub fn stream_of(func_path: &str) -> Option<&str> {
    func_path.strip_prefix(STREAMS)
}

/// The signal a route's address (`func_path`) carries over a socket, when it is one, and the address of the
/// function run for each message that comes in, when the route names one.
pub fn socket_of(func_path: &str) -> Option<(&str, Option<String>)> {
    let rest = func_path.strip_prefix(SOCKETS)?;
    Some(match rest.split_once('?') {
        Some((name, func)) => (name, Some(format!("/{SERVER}/{}/{func}", crate::func::DIR))),
        None => (rest, None),
    })
}

/// Reads `routes.json` as written. An unreadable file is said so, never taken for no routes at all.
pub fn parse_routes(text: &str) -> Result<Vec<Route>, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("{ROUTES} 读不懂（要是一个 JSON 列表）：{e}"))?;
    let list = v.as_array().ok_or_else(|| format!("{ROUTES} 要是一个列表：[{{\"method\": \"GET\", \"path\": \"/api/x\", \"fn\": \"x\"}}]。"))?;
    if list.len() > MAX_ROUTES {
        return Err(format!("{ROUTES} 最多 {MAX_ROUTES} 条。"));
    }
    let mut out = vec![];
    for (i, r) in list.iter().enumerate() {
        let method = r["method"].as_str().unwrap_or("GET").trim().to_ascii_uppercase();
        let path = r["path"].as_str().unwrap_or_default().trim().to_string();
        let func = r["fn"].as_str().unwrap_or_default().trim().trim_end_matches(".js").to_string();
        let stream = r["stream"].as_str().map(|s| s.trim().to_string());
        let socket = r["socket"].as_str().map(|s| s.trim().to_string());
        if let Some(name) = &stream {
            if !func.is_empty() || method != "GET" || socket.is_some() {
                return Err(format!("{ROUTES} 第 {} 条：stream 的路由只接 GET，也不写 fn：{{\"path\": \"/api/live\", \"stream\": \"名字\"}}。", i + 1));
            }
            if !signal_name(name) {
                return Err(format!("{ROUTES} 第 {} 条：stream 的名字只用字母、数字和 - _ . :，最长 64 个字符。", i + 1));
            }
        }
        if let Some(name) = &socket {
            if method != "GET" {
                return Err(format!("{ROUTES} 第 {} 条：socket 的路由不写 method（浏览器连它用的是 GET）：{{\"path\": \"/ws\", \"socket\": \"名字\", \"fn\": \"收到消息时运行的函数\"}}，fn 可以不写。", i + 1));
            }
            if !signal_name(name) {
                return Err(format!("{ROUTES} 第 {} 条：socket 的名字只用字母、数字和 - _ . :，最长 64 个字符。", i + 1));
            }
            if func.contains("..") || func.starts_with('/') || func.contains('?') {
                return Err(format!("{ROUTES} 第 {} 条：fn 写函数的名字，就是 {SERVER}/{}/ 下面的文件名（不带 .js）。", i + 1, crate::func::DIR));
            }
        }
        if !["GET", "POST", "PUT", "PATCH", "DELETE", "OPTIONS", "HEAD", "*"].contains(&method.as_str()) {
            return Err(format!("{ROUTES} 第 {} 条：method 只能是 GET、POST、PUT、PATCH、DELETE、OPTIONS、HEAD 或 *。", i + 1));
        }
        if !path.starts_with('/') {
            return Err(format!("{ROUTES} 第 {} 条：path 要以 / 开头。", i + 1));
        }
        if reserved(&path) {
            return Err(format!("{ROUTES} 第 {} 条：{path} 是 harness 自己的地址，不能拿来用。", i + 1));
        }
        if stream.is_none() && socket.is_none() && (func.is_empty() || func.contains("..") || func.starts_with('/')) {
            return Err(format!("{ROUTES} 第 {} 条：fn 写函数的名字，就是 {SERVER}/{}/ 下面的文件名（不带 .js）。", i + 1, crate::func::DIR));
        }
        let time = match &r["time_ms"] {
            Value::Null => None,
            ms => match ms.as_u64().filter(|ms| (1..=MAX_TIME_MS).contains(ms) && stream.is_none()) {
                Some(ms) => Some(std::time::Duration::from_millis(ms)),
                None => return Err(format!("{ROUTES} 第 {} 条：time_ms 是这条路由的函数最多能运行多少毫秒，1 到 {MAX_TIME_MS} 之间的整数；不写是 {}。", i + 1, crate::func::TIME.as_millis())),
            },
        };
        out.push(Route { method, path, func, stream, socket, time });
    }
    Ok(out)
}

/// The harness's own addresses: no system's route may take them. Everything else may be a system's, the
/// harness's public addresses (`/api/v1/…`, `/account/…`, `/uploads/…`) included: those stay the harness's where
/// no route takes them, and are always at `/_hc/…` besides (`web::harness_alias`).
pub fn reserved(path: &str) -> bool {
    let first = path.trim_start_matches('/').split('/').next().unwrap_or_default();
    ["admin", "_hc", "mcp", SERVER].contains(&first)
}

/// The route that answers `method` on `path`, with the parameters its pattern took.
pub fn find<'a>(routes: &'a [Route], method: &str, path: &str) -> Option<(&'a Route, Map<String, Value>)> {
    // The harness's own addresses are never a system's, whatever a pattern (`/*`, `/:a/:b`) would take.
    if reserved(path) {
        return None;
    }
    let asked: Vec<&str> = path.trim_matches('/').split('/').filter(|s| !s.is_empty()).collect();
    routes.iter().filter(|r| r.method == "*" || r.method == method || (method == "HEAD" && r.method == "GET")).find_map(|r| {
        let pattern: Vec<&str> = r.path.trim_matches('/').split('/').filter(|s| !s.is_empty()).collect();
        let mut params = Map::new();
        for (i, seg) in pattern.iter().enumerate() {
            if *seg == "*" && i + 1 == pattern.len() {
                params.insert("*".into(), json!(asked.get(i..).map(|rest| rest.join("/")).unwrap_or_default()));
                return Some((r, params));
            }
            let got = asked.get(i)?;
            match seg.strip_prefix(':') {
                Some(name) => drop(params.insert(name.to_string(), json!(percent_decode(got)))),
                None if seg == got => {}
                None => return None,
            }
        }
        (pattern.len() == asked.len()).then_some((r, params))
    })
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(b) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The system's own settings for its back end, beside its routes: `{ "max_body_mb": 50 }`.
pub const SETTINGS: &str = "_server/server.json";

/// The largest request body the system's functions take: `max_body_mb` in `SETTINGS` as published, within what the
/// server allows (`func::MAX_SET_BODY`); `func::BODY` when it says nothing.
pub fn max_body(conn: &Connection) -> usize {
    let said = crate::site::file(conn, crate::site::Mode::Live, SETTINGS).ok().flatten().and_then(|t| serde_json::from_str::<Value>(&t).ok());
    said.and_then(|v| v["max_body_mb"].as_f64()).filter(|mb| *mb > 0.0).map_or(crate::func::BODY, |mb| ((mb * 1048576.0) as usize).min(crate::func::MAX_SET_BODY))
}

/// How long one run of the system's functions may take and how many data calls it may make: `run` in `SETTINGS`
/// (`{"run": {"time_ms": 60000, "calls": 100000}}`), as published or as drafted. The system's own to decide, with no
/// most: a run holds only this system's writer, so a long one keeps no other system waiting. Either left out is
/// the server's own (`func::TIME`, `func::MAX_CALLS`). A route's `time_ms` is still that route's.
pub fn run_limits(conn: &Connection, live: bool) -> (Option<std::time::Duration>, Option<u32>) {
    let mode = if live { crate::site::Mode::Live } else { crate::site::Mode::Preview };
    let said = crate::site::file(conn, mode, SETTINGS).ok().flatten().and_then(|t| serde_json::from_str::<Value>(&t).ok());
    let n = |key: &str| said.as_ref().and_then(|v| v["run"][key].as_u64()).filter(|n| *n > 0);
    (n("time_ms").map(std::time::Duration::from_millis), n("calls").map(|c| c.min(u32::MAX as u64) as u32))
}

/// A route's function address (`func_path`) as the function's own address, and how long the route lets it run.
pub fn timed(func_path: &str) -> (&str, Option<std::time::Duration>) {
    match func_path.split_once('#') {
        Some((path, ms)) => (path, ms.parse().ok().map(std::time::Duration::from_millis)),
        None => (func_path, None),
    }
}

/// The function a route with a function runs: `_server/_fn/<fn>`, whatever else the route is.
pub fn function_of(route: &Route) -> Option<String> {
    (!route.func.is_empty()).then(|| format!("/{SERVER}/{}/{}", crate::func::DIR, route.func))
}

/// The other servers a system's front end was written for that the system answers itself: `hosts` in `SETTINGS`
/// (`{"hosts": ["https://api.example.com"]}`), each an origin. As published (`live`) or as drafted. Where its
/// scripts name one of them, they are sent out naming this system instead (`pages`), and its routes answer.
pub fn hosts(conn: &Connection, live: bool) -> Vec<String> {
    let mode = if live { crate::site::Mode::Live } else { crate::site::Mode::Preview };
    let said = crate::site::file(conn, mode, SETTINGS).ok().flatten().and_then(|t| serde_json::from_str::<Value>(&t).ok());
    said.and_then(|v| v["hosts"].as_array().cloned()).unwrap_or_default().iter().filter_map(|h| h.as_str().map(|h| h.trim().trim_end_matches('/').to_string())).filter(|h| host_origin(h)).collect()
}

/// Whether `text` is an origin a system may answer for: `http(s)://host[:port]`, nothing after it.
pub fn host_origin(text: &str) -> bool {
    let rest = text.strip_prefix("https://").or_else(|| text.strip_prefix("http://")).unwrap_or_default();
    !rest.is_empty() && rest.len() <= 200 && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b".-:".contains(&b)) && rest.contains(|c: char| c.is_ascii_alphabetic())
}

/// The function address a route runs; for a stream, where its signal is (`stream_of`).
pub fn func_path(route: &Route) -> String {
    match (&route.stream, &route.socket) {
        (Some(name), _) => format!("{STREAMS}{name}"),
        (None, Some(name)) if route.func.is_empty() => format!("{SOCKETS}{name}"),
        (None, Some(name)) => format!("{SOCKETS}{name}?{}", route.func),
        (None, None) => match route.time {
            Some(time) => format!("/{SERVER}/{}/{}#{}", crate::func::DIR, route.func, time.as_millis()),
            None => format!("/{SERVER}/{}/{}", crate::func::DIR, route.func),
        },
    }
}

/// The routes of system `conn` as published (`live`) or as drafted. None when it has no routes file.
pub fn routes(conn: &Connection, live: bool) -> Result<Option<Vec<Route>>, String> {
    let mode = if live { crate::site::Mode::Live } else { crate::site::Mode::Preview };
    match crate::site::file(conn, mode, ROUTES)? {
        Some(text) => parse_routes(&text).map(Some),
        None => Ok(None),
    }
}

/// The migrations among the system's files, as published (`Mode::Live`) or as drafted, in order of name: each
/// with its name (the file's, under `MIGRATIONS`) and its text.
fn migrations(conn: &Connection, mode: crate::site::Mode) -> Result<Vec<(String, String)>, String> {
    let there = match mode {
        crate::site::Mode::Live => "published IS NOT NULL",
        crate::site::Mode::Preview => "draft_deleted = 0 AND coalesce(draft, published) IS NOT NULL",
    };
    let paths: Vec<String> = conn
        .prepare(&format!("SELECT path FROM site_files WHERE {there} AND path LIKE '_server/migrations/%' ORDER BY path"))
        .and_then(|mut s| s.query_map([], |r| r.get::<_, String>(0)).map(|rows| rows.flatten().collect()))
        .map_err(|e| format!("读不出迁移：{e}"))?;
    let mut out = vec![];
    for p in paths.into_iter().filter(|p| p.starts_with(MIGRATIONS) && p.ends_with(".sql")) {
        if let Some(text) = crate::site::file(conn, mode, &p)? {
            out.push((p.trim_start_matches(MIGRATIONS).to_string(), text));
        }
    }
    Ok(out)
}

/// Of the migrations `all`, the ones `app` has not had, in order. One it has had whose text is no longer what was
/// applied is named in `changed`: it is not applied again. With `mark_old`, one applied before marks were kept is
/// given the mark of its text as it is now.
fn pending(app: &Connection, all: Vec<(String, String)>, mark_old: bool, changed: &mut Vec<String>) -> Result<Vec<(String, String)>, String> {
    let had: std::collections::HashMap<String, Option<String>> = app
        .prepare("SELECT name, sha FROM _hc_migrations")
        .and_then(|mut s| s.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))).map(|rows| rows.flatten().collect()))
        .map_err(|e| e.to_string())?;
    let mut out = vec![];
    for (name, text) in all {
        match had.get(&name) {
            Some(Some(was)) if *was != mark(&text) => changed.push(name),
            Some(Some(_)) => {}
            Some(None) if mark_old => drop(app.execute("UPDATE _hc_migrations SET sha = ?2 WHERE name = ?1 AND sha IS NULL", [name.as_str(), mark(&text).as_str()]).map_err(|e| e.to_string())?),
            Some(None) => {}
            // The connection itself refuses another file or a pragma (`Connection::confine`); the migrations'
            // record is the harness's.
            None if text.to_ascii_lowercase().contains("_hc_migrations") => return Err(format!("迁移 {name} 不能碰迁移记录（_hc_migrations），没有做。")),
            None => out.push((name, text)),
        }
    }
    Ok(out)
}

/// What a migration did to a system's tables, in plain words: what a person reads before saying yes to it.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Change {
    /// The migration: its file's name under `MIGRATIONS`.
    pub name: String,
    /// A sentence for each thing it did.
    pub did: Vec<String>,
    /// Those of the sentences that say data went: a table or a column that held rows, rows of a table that stays.
    pub lost: Vec<String>,
}

/// A system's own tables as they are: each with its columns, in order, and how many rows it holds.
// ponytail: counts every row of every table around each migration; ask only the tables a migration names if a
// system's tables grow past what a count walks in a moment.
fn shape(app: &Connection) -> Result<Vec<(String, Vec<String>, i64)>, String> {
    let mut out = vec![];
    for t in app.tables().map_err(|e| e.to_string())?.into_iter().filter(|t| !t.starts_with("_hc_") && !t.starts_with("sqlite_")) {
        let columns = app.columns(&t).map_err(|e| e.to_string())?;
        let rows: i64 = app.query_row(&format!("SELECT count(*) FROM \"{}\"", t.replace('"', "\"\"")), [], |r| r.get(0)).unwrap_or(0);
        out.push((t, columns, rows));
    }
    Ok(out)
}

/// Whether the migration `words` (its text in lowercase, cut at whatever cannot be in a name) renames `old` to
/// `new`: a column (`RENAME [COLUMN] old TO new`) or a table (`old RENAME TO new`).
fn renames(words: &[&str], old: &str, new: &str, column: bool) -> bool {
    let (old, new) = (old.to_lowercase(), new.to_lowercase());
    let is = |i: usize, w: &str| words.get(i).is_some_and(|x| *x == w);
    (0..words.len()).filter(|i| words[*i] == "rename").any(|i| match column {
        true => {
            let at = if is(i + 1, "column") { i + 2 } else { i + 1 };
            is(at, &old) && is(at + 1, "to") && is(at + 2, &new)
        }
        false => i > 0 && is(i - 1, &old) && is(i + 1, "to") && is(i + 2, &new),
    })
}

/// What the migration `text` changed between two `shape`s, a sentence each, and which of them took data away. A table
/// or a column gone while another stands in its place is renamed only where the migration says `RENAME`: taken
/// away and made again, what it held is lost, and is said to be.
fn told(text: &str, before: &[(String, Vec<String>, i64)], after: &[(String, Vec<String>, i64)]) -> (Vec<String>, Vec<String>) {
    let lower = text.to_lowercase();
    let words: Vec<&str> = lower.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|w| !w.is_empty()).collect();
    let (mut did, mut lost) = (vec![], vec![]);
    // What takes data away is said like the rest, and kept apart as well.
    let mut gone_with = |did: &mut Vec<String>, sentence: String| {
        lost.push(sentence.clone());
        did.push(sentence);
    };
    let list = |names: &[&String]| names.iter().map(|n| n.as_str()).collect::<Vec<_>>().join("、");
    let mut made: Vec<&(String, Vec<String>, i64)> = after.iter().filter(|a| !before.iter().any(|b| b.0 == a.0)).collect();
    for (table, columns, rows) in before {
        let Some((_, now, rows_now)) = after.iter().find(|a| a.0 == *table) else {
            if let Some(i) = made.iter().position(|m| m.1 == *columns && m.2 == *rows && renames(&words, table, &m.0, false)) {
                did.push(format!("表 {table} 改名叫 {}", made.remove(i).0));
            } else if *rows > 0 {
                gone_with(&mut did, format!("删掉表 {table}，里面的 {rows} 行数据一起没了"));
            } else {
                did.push(format!("删掉空表 {table}"));
            }
            continue;
        };
        let mut added: Vec<&String> = now.iter().filter(|c| !columns.contains(c)).collect();
        let mut gone: Vec<&String> = columns.iter().filter(|c| !now.contains(c)).collect();
        for old in gone.clone() {
            if let Some(new) = added.iter().copied().find(|new| renames(&words, old, new, true)) {
                did.push(format!("表 {table} 的列 {old} 改名叫 {new}"));
                added.retain(|c| *c != new);
                gone.retain(|c| *c != old);
            }
        }
        if !added.is_empty() {
            did.push(format!("表 {table} 加了列 {}", list(&added)));
        }
        if !gone.is_empty() && *rows > 0 {
            gone_with(&mut did, format!("表 {table} 去掉了列 {}，{rows} 行里这些列的值没了", list(&gone)));
        } else if !gone.is_empty() {
            did.push(format!("表 {table} 去掉了列 {}", list(&gone)));
        }
        if rows_now < rows {
            gone_with(&mut did, format!("表 {table} 少了 {} 行", rows - rows_now));
        } else if rows_now > rows {
            did.push(format!("表 {table} 多了 {} 行", rows_now - rows));
        }
    }
    for (table, columns, rows) in made {
        let shown: Vec<&String> = columns.iter().take(8).collect();
        let more = if columns.len() > shown.len() { format!(" 等 {} 列", columns.len()) } else { String::new() };
        let filled = if *rows > 0 { format!("，放进 {rows} 行") } else { String::new() };
        did.push(format!("新建表 {table}（{}{more}）{filled}", list(&shown)));
    }
    if did.is_empty() {
        did.push("表和行数都没变（比如加了索引，或者改了一些值）".into());
    }
    (did, lost)
}

/// Runs the migrations `pending` on `app`, in order, inside the transaction `app` has open, noting each in the
/// record: what each did. One that fails stops the rest and is named (a sentence with no full stop: one of a
/// publish's problems); the caller undoes the transaction. None of them can end it: the database refuses a
/// `COMMIT` of theirs (`Connection::confine_inside_transaction`).
fn apply(app: &Connection, pending: &[(String, String)]) -> Result<Vec<Change>, String> {
    let mut out = vec![];
    let mut before = shape(app)?;
    for (name, text) in pending {
        app.confine_inside_transaction().map_err(|e| e.to_string())?;
        let ran = app.execute_batch(text);
        app.confine().map_err(|e| e.to_string())?;
        ran.map_err(|e| match e.to_string() {
            e if e.contains("not authorized") => format!("迁移 {name} 做不成：里面有不许写的语句（连别的数据库、改设置，或者自己开始、结束事务，比如 COMMIT、ROLLBACK、BEGIN、SAVEPOINT）"),
            e => format!("迁移 {name} 在现在的数据上做不成：{}", e.trim_end_matches('。')),
        })?;
        // The database refused whatever would end it; if it ended all the same, what ran before is kept.
        if !app.in_transaction() {
            return Err(format!("迁移 {name} 自己结束了事务（迁移里不能写 COMMIT、ROLLBACK、BEGIN），数据可能只改了一半"));
        }
        app.execute("INSERT INTO _hc_migrations(name, sha) VALUES (?1, ?2)", [name.as_str(), mark(text).as_str()]).map_err(|e| e.to_string())?;
        let after = shape(app)?;
        let (did, lost) = told(text, &before, &after);
        out.push(Change { name: name.clone(), did, lost });
        before = after;
    }
    Ok(out)
}

/// A copy of system `name`'s own data as it is (`app`: a connection to it), in the backups folder: taken before
/// its tables change. Nothing when it holds no table yet.
pub fn backup(home: &Path, name: &str, app: &Connection) -> Result<(), String> {
    if !has_tables(home, name)? {
        return Ok(());
    }
    let stamp: String = app.query_row("SELECT strftime('%Y%m%d-%H%M%S', 'now')", [], |r| r.get(0)).map_err(|e| e.to_string())?;
    let dir = home.join("backups");
    std::fs::create_dir_all(&dir).map_err(|e| format!("建不了备份文件夹：{e}"))?;
    let to = dir.join(format!("before-migration-{name}-app-{stamp}.db"));
    copy(home, name, &to).map(drop).map_err(|e| format!("改表之前没能备份系统 {name} 自己的数据，迁移没有做：{e}"))
}

/// Applies, in order, the published migrations `app` has not had yet, all in one transaction: one that fails undoes
/// them all and says which. `before` runs first, only when there is something to apply (the caller's backup). What
/// was applied, by name. A publish does this itself (`stage`); this is for the data found behind its files: a
/// backup put back, a version switched, a system from before migrations were applied at the publish.
pub fn migrate(conn: &Connection, app: &Connection, before: impl FnOnce() -> Result<(), String>) -> Result<Vec<String>, String> {
    let pending = pending(app, migrations(conn, crate::site::Mode::Live)?, true, &mut vec![])?;
    if pending.is_empty() {
        return Ok(vec![]);
    }
    before()?;
    let tx = app.unchecked_transaction().map_err(|e| e.to_string())?;
    let done = apply(app, &pending).map_err(|e| format!("{e}。这一批迁移全部撤回了。"))?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(done.into_iter().map(|c| c.name).collect())
}

/// The migrations a release puts live, applied to the system's own data in a transaction that is still open:
/// `keep` keeps them, dropping this undoes them. What a publish holds while the rest of the release is decided.
pub struct Staged {
    app: Connection,
    /// Each migration applied here, and what it did.
    pub did: Vec<Change>,
}

impl Staged {
    /// Keeps what was applied: the tables are changed for good.
    pub fn keep(mut self) -> Result<Vec<Change>, String> {
        self.app.execute_batch("COMMIT").map_err(|e| format!("系统自己的数据没能按迁移改好，什么都没有上线：{e}"))?;
        Ok(std::mem::take(&mut self.did))
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        if self.app.in_transaction() {
            let _ = self.app.execute_batch("ROLLBACK");
        }
    }
}

/// Applies to system `name`'s own data the migrations among its files (`conn`: its database; `mode`: as published,
/// or as drafted) that it has not had, and holds them in an open transaction (`Staged`): nothing is changed until
/// that is kept. `None` when there is nothing to apply. What stands in the way is added to `problems`, and then
/// nothing is held: a migration the data as it is cannot take, one already applied whose text was changed since.
/// With `keep` the caller means to keep them: the data as it was is copied aside (`backup`), and made when the
/// system had none; without, a system that has no data yet is tried in memory and nothing is left behind.
pub fn stage(conn: &Connection, home: &Path, name: &str, mode: crate::site::Mode, keep: bool, problems: &mut Vec<String>) -> Result<Option<Staged>, String> {
    let all = migrations(conn, mode)?;
    if all.is_empty() {
        return Ok(None);
    }
    let app = if keep || path(home, name).exists() {
        open(home, name)?
    } else {
        let c = Connection::open_in_memory().map_err(|e| e.to_string())?;
        record_table(&c).and_then(|()| c.confine()).map_err(|e| e.to_string())?;
        c
    };
    let mut changed = vec![];
    let pending = match pending(&app, all, false, &mut changed) {
        Ok(p) => p,
        Err(e) => {
            problems.push(e);
            return Ok(None);
        }
    };
    for name in &changed {
        problems.push(format!(
            "迁移 {name} 已经在这个系统的数据上做过了，现在的内容和当时不一样，再发布也不会重做一遍：把它改回原样（file:{MIGRATIONS}{name} 用 discard_draft 放弃改动），新的改动写成下一个迁移，用一个新的文件名"
        ));
    }
    if pending.is_empty() {
        return Ok(None);
    }
    // The write lock from the start: whoever else writes this data waits, or is waited for, here and not half-way.
    app.execute_batch("BEGIN IMMEDIATE").map_err(|e| format!("系统 {name} 自己的数据正在被别的运行改着，这次没有发布：稍后再试。（{e}）"))?;
    let mut staged = Staged { app, did: vec![] };
    match apply(&staged.app, &pending) {
        Ok(did) => staged.did = did,
        Err(e) => {
            problems.push(e);
            return Ok(None);
        }
    }
    // The data as it was is copied aside, now that the migrations are known to apply: what is copied is what is
    // kept so far, which the open transaction has not changed. A release stopped anyway changes no table, and
    // gets no copy.
    if keep && problems.is_empty() {
        backup(home, name, &staged.app)?;
    }
    Ok(Some(staged))
}

/// What the migrations still in the drafts would do to system `name`'s own data as it is now, each in plain words
/// (`Change`): they are applied and undone again. Empty when there is none waiting, or when one of them cannot be
/// applied (a publish says why).
pub fn foresee(conn: &Connection, home: &Path, name: &str) -> Vec<Change> {
    stage(conn, home, name, crate::site::Mode::Preview, false, &mut vec![]).ok().flatten().map(|s| s.did.clone()).unwrap_or_default()
}

/// The back end as a release would leave it live (`conn`: inside the release): every route reaches a function that
/// is live too (an address with no function behind it would fail for whoever calls it), and every address the
/// release adds is in the interface description (`INTERFACE`): what goes with the system when it is taken out, for
/// whoever gives it a back end of their own to answer by. `before`: the routes file as it was live before the
/// release, when the release changes it; `None` when it does not, and nothing is asked of the description then.
pub fn check_live(conn: &Connection, before: Option<&str>, problems: &mut Vec<String>) {
    let routes = match routes(conn, true) {
        Ok(r) => r.unwrap_or_default(),
        Err(e) => {
            problems.push(format!("file:{ROUTES} 上线后会出错：{}", e.trim_end_matches('。')));
            return;
        }
    };
    for r in &routes {
        if function_of(r).is_some_and(|f| crate::func::file_of(conn, crate::site::Mode::Live, &f).is_none()) {
            problems.push(format!(
                "{} {} 要运行的函数 file:{SERVER}/{}/{}.js 不在线上，也不在这次发布里：把它一起发布，或者从 {ROUTES} 里去掉这个地址",
                r.method,
                r.path,
                crate::func::DIR,
                r.func
            ));
        }
    }
    let Some(before) = before else { return };
    let had = parse_routes(before).unwrap_or_default();
    let described = crate::site::file(conn, crate::site::Mode::Live, INTERFACE).ok().flatten().unwrap_or_default();
    let unsaid: Vec<String> = routes.iter().filter(|r| !had.iter().any(|h| h.method == r.method && h.path == r.path) && !mentions(&described, &r.path)).map(|r| format!("{} {}", r.method, r.path)).collect();
    if !unsaid.is_empty() {
        problems.push(format!(
            "这次发布新加的地址还没有写进接口说明 file:{INTERFACE}：{}。把每个地址写清楚（要带什么、回答什么、谁能用），和这次一起发布：系统拿出去以后，别人照着这份说明给它配后端",
            unsaid.join("、")
        ));
    }
}

/// The tables of `app` (its own, not the migrations' record) and their columns, for the AI and the back office.
pub fn describe(app: &Connection) -> Result<Value, String> {
    let tables = app.tables().map_err(|e| e.to_string())?;
    let mut out = vec![];
    for t in tables.into_iter().filter(|t| !t.starts_with("_hc_") && !t.starts_with("sqlite_")) {
        let columns = app.columns(&t).map_err(|e| e.to_string())?;
        let rows: i64 = app.query_row(&format!("SELECT count(*) FROM \"{}\"", t.replace('"', "\"\"")), [], |r| r.get(0)).unwrap_or(0);
        out.push(json!({ "table": t, "columns": columns, "rows": rows }));
    }
    let applied: Vec<String> = app
        .prepare("SELECT name FROM _hc_migrations ORDER BY name")
        .and_then(|mut s| s.query_map([], |r| r.get::<_, String>(0)).map(|rows| rows.flatten().collect()))
        .map_err(|e| e.to_string())?;
    Ok(json!({ "tables": out, "migrations": applied }))
}

/// The interface description: what the front end may call. Leaves with a system taken out.
pub const INTERFACE: &str = "_server/interface.md";

/// Whether a description names the address `path` itself: written out whole, not as the beginning of a longer one
/// (`/api/products` is not said by a line about `/api/products/:id`).
fn mentions(described: &str, path: &str) -> bool {
    described.match_indices(path).any(|(at, _)| !described[at + path.len()..].starts_with(|c: char| c.is_ascii_alphanumeric() || "/:_-.*".contains(c)))
}

/// The drafted back end of a system checked as a whole, writing nothing: each route reaches a function, each route
/// is described in `interface.md`, the migrations apply in order to an empty database, and each table `forms.json`
/// names is made by them. What is wrong, in plain sentences; empty when all is well.
pub fn check(conn: &Connection) -> Result<Value, String> {
    use crate::site::Mode;
    let mut problems: Vec<String> = vec![];
    let routes = match crate::site::file(conn, Mode::Preview, ROUTES)? {
        None => vec![],
        Some(text) => match parse_routes(&text) {
            Ok(r) => r,
            Err(e) => {
                problems.push(e);
                vec![]
            }
        },
    };
    for r in &routes {
        if function_of(r).is_some_and(|f| crate::func::file_of(conn, Mode::Preview, &f).is_none()) {
            problems.push(format!("{} {} 要运行的函数 {SERVER}/{}/{}.js 不存在。", r.method, r.path, crate::func::DIR, r.func));
        }
    }
    let described = crate::site::file(conn, Mode::Preview, INTERFACE)?.unwrap_or_default();
    if !routes.is_empty() && described.trim().is_empty() {
        problems.push(format!("还没有接口说明：在 {INTERFACE} 里把每个地址写清楚（地址、方法、要带什么、回答什么、谁能用），系统被拿出去时它跟着走。"));
    } else {
        for r in &routes {
            if !mentions(&described, &r.path) {
                problems.push(format!("接口说明 {INTERFACE} 里没有写 {} {}。", r.method, r.path));
            }
        }
    }
    if let Some(text) = crate::site::file(conn, Mode::Preview, SETTINGS)? {
        match serde_json::from_str::<Value>(&text) {
            Ok(v) if v.is_object() => {
                for key in ["time_ms", "calls"] {
                    if !v["run"][key].is_null() && v["run"][key].as_u64().is_none_or(|n| n == 0) {
                        problems.push(format!("{SETTINGS} 的 run.{key} 要是一个大于 0 的整数（没有上限）；不写就用服务器默认的。"));
                    }
                }
                for h in v["hosts"].as_array().into_iter().flatten() {
                    if !h.as_str().is_some_and(|h| host_origin(h.trim().trim_end_matches('/'))) {
                        problems.push(format!("{SETTINGS} 的 hosts 里的 {h} 不是一个服务器的地址：要形如 https://api.example.com，不带路径。"));
                    }
                }
            }
            _ => problems.push(format!("{SETTINGS} 读不懂：要是一个 JSON 对象，比如 {{\"max_body_mb\": 100}}。")),
        }
    }
    // The migrations, drafted, in order, on an empty database: what a new copy of the system would make.
    let empty = Connection::open_in_memory().map_err(|e| e.to_string())?;
    empty.confine().map_err(|e| e.to_string())?;
    for (name, text) in migrations(conn, Mode::Preview)? {
        if let Err(e) = empty.execute_batch(&text) {
            problems.push(format!("迁移 {name} 在一个空的数据库上做不成：{e}"));
            break;
        }
    }
    let tables = empty.tables().map_err(|e| e.to_string())?;
    if let Some(text) = crate::site::file(conn, Mode::Preview, FORMS)? {
        if let Ok(Value::Array(forms)) = serde_json::from_str::<Value>(&text) {
            for f in forms {
                let t = f["table"].as_str().unwrap_or_default();
                if !tables.iter().any(|x| x == t) {
                    problems.push(format!("{FORMS} 里的表“{t}”没有哪个迁移建过。"));
                }
            }
        }
    }
    Ok(json!({ "ok": problems.is_empty(), "problems": problems, "routes": routes.len(), "tables": tables }))
}

/// How the back office shows the system's own tables.
pub const FORMS: &str = "_server/forms.json";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_rows_are_read_and_changed_one_statement_at_a_time() {
        assert!(allowed("SELECT * FROM t WHERE a = ?").is_ok());
        assert!(allowed("insert into t(a) values ('x;y');").is_ok());
        assert!(allowed("WITH x AS (SELECT 1) SELECT * FROM x").is_ok());
        assert!(allowed("DROP TABLE t").is_err());
        assert!(allowed("CREATE TABLE t(a)").is_err());
        assert!(allowed("SELECT 1; DELETE FROM t").is_err());
        assert!(allowed("ATTACH 'x.db' AS x").is_err());
        assert!(allowed("select * from _hc_migrations").is_err());
    }

    #[test]
    fn routes_take_parameters_and_the_rest() {
        let r = parse_routes(r#"[{"method":"GET","path":"/api/products/:id","fn":"product"},{"path":"/files/*","fn":"files"},{"method":"POST","path":"/api/orders","fn":"orders.js"}]"#).unwrap();
        let (hit, p) = find(&r, "GET", "/api/products/12").unwrap();
        assert_eq!((hit.func.as_str(), p["id"].as_str()), ("product", Some("12")));
        let (hit, p) = find(&r, "GET", "/files/a/b%20c.txt").unwrap();
        assert_eq!((hit.func.as_str(), p["*"].as_str()), ("files", Some("a/b%20c.txt")));
        assert_eq!(find(&r, "POST", "/api/orders").unwrap().0.func, "orders");
        assert!(find(&r, "GET", "/api/orders").is_none());
        assert!(find(&r, "GET", "/api/products").is_none());
        assert!(parse_routes(r#"[{"path":"/admin/x","fn":"x"}]"#).is_err());
        assert!(parse_routes(r#"[{"path":"/_hc/api/v1/x","fn":"x"}]"#).is_err());
        assert!(parse_routes(r#"[{"path":"/mcp","fn":"x"}]"#).is_err());
        assert!(parse_routes(r#"[{"path":"/_server/x","fn":"x"}]"#).is_err());
        // The harness's public addresses are a front end's to claim, when it was written for them.
        let mine = parse_routes(r#"[{"method":"POST","path":"/api/v1/members/login","fn":"login"},{"path":"/account/:which","fn":"acc"},{"path":"/uploads/*","fn":"up"}]"#).unwrap();
        assert_eq!(find(&mine, "POST", "/api/v1/members/login").unwrap().0.func, "login");
        assert_eq!(find(&mine, "GET", "/account/me").unwrap().1["which"], "me");
        assert_eq!(find(&mine, "GET", "/uploads/a.png").unwrap().0.func, "up");
        // A pattern that takes everything still never takes the harness's own.
        let all = parse_routes(r#"[{"method":"*","path":"/*","fn":"all"}]"#).unwrap();
        assert!(find(&all, "GET", "/admin/x").is_none() && find(&all, "GET", "/_hc/ping").is_none() && find(&all, "POST", "/mcp").is_none());
        assert!(find(&all, "GET", "/api/v1/content/x").is_some());
        assert!(parse_routes(r#"[{"path":"/x","fn":"../y"}]"#).is_err());
        assert!(parse_routes("not json").is_err());
    }

    #[test]
    fn what_a_migration_did_is_told_from_the_tables_before_and_after() {
        let t = |name: &str, columns: &[&str], rows: i64| (name.to_string(), columns.iter().map(|c| c.to_string()).collect::<Vec<_>>(), rows);
        let before = [t("orders", &["id", "name", "note"], 12), t("old", &["id"], 0)];
        // Renamed where the migration says so.
        let (did, lost) = told("ALTER TABLE orders RENAME COLUMN note TO memo; ALTER TABLE \"old\" RENAME TO archive;", &before, &[t("orders", &["id", "name", "memo"], 12), t("archive", &["id"], 0)]);
        assert_eq!((did, lost), (vec!["表 orders 的列 note 改名叫 memo".to_string(), "表 old 改名叫 archive".to_string()], vec![]));
        // Taken away and made again under another name, the tables look the same and the values are gone.
        let (did, lost) = told("ALTER TABLE orders DROP COLUMN note; ALTER TABLE orders ADD COLUMN memo TEXT; DROP TABLE old; CREATE TABLE archive(id INTEGER);", &before, &[t("orders", &["id", "name", "memo"], 12), t("archive", &["id"], 0)]);
        assert_eq!(did, ["表 orders 加了列 memo", "表 orders 去掉了列 note，12 行里这些列的值没了", "删掉空表 old", "新建表 archive（id）"]);
        assert_eq!(lost, ["表 orders 去掉了列 note，12 行里这些列的值没了"]);
        // A table made again in a new shape under its own name (the way SQLite changes a column's type) is the same table.
        let (did, lost) = told("CREATE TABLE o2(id, name, total); INSERT INTO o2 SELECT id, name, 0 FROM orders; DROP TABLE orders; ALTER TABLE o2 RENAME TO orders;", &before[..1], &[t("orders", &["id", "name", "total"], 12)]);
        assert_eq!((did, lost.len()), (vec!["表 orders 加了列 total".to_string(), "表 orders 去掉了列 note，12 行里这些列的值没了".to_string()], 1));
        // Rows that go, rows that come, a table too wide to list, and nothing to tell.
        let wide: Vec<String> = (1..=10).map(|i| format!("c{i}")).collect();
        let wide: Vec<&str> = wide.iter().map(String::as_str).collect();
        let (did, lost) = told("", &before[..1], &[t("orders", &["id", "name", "note"], 9), t("wide", &wide, 3)]);
        assert_eq!((did, lost), (vec!["表 orders 少了 3 行".to_string(), "新建表 wide（c1、c2、c3、c4、c5、c6、c7、c8 等 10 列），放进 3 行".to_string()], vec!["表 orders 少了 3 行".to_string()]));
        assert_eq!(told("", &before[..1], &[t("orders", &["id", "name", "note"], 14)]), (vec!["表 orders 多了 2 行".to_string()], vec![]));
        assert_eq!(told("CREATE INDEX i ON orders(name);", &before, &before).0, ["表和行数都没变（比如加了索引，或者改了一些值）"]);
    }

    #[test]
    fn a_stream_route_names_a_signal_and_no_function() {
        let r = parse_routes(r#"[{"path":"/api/live","stream":"orders"}]"#).unwrap();
        let (hit, _) = find(&r, "GET", "/api/live").unwrap();
        assert_eq!(stream_of(&func_path(hit)), Some("orders"));
        assert!(find(&r, "POST", "/api/live").is_none());
        assert!(parse_routes(r#"[{"method":"POST","path":"/x","stream":"a"}]"#).is_err());
        assert!(parse_routes(r#"[{"path":"/x","stream":"a","fn":"b"}]"#).is_err());
        assert!(parse_routes(r#"[{"path":"/x","stream":"a b"}]"#).is_err());
        assert_eq!(stream_of("/_server/_fn/x"), None);
    }

    #[test]
    fn sql_reads_and_writes_its_own_tables() {
        let dir = std::env::temp_dir().join(format!("hc-appdata-{}", std::process::id()));
        let app = open(&dir, "s").unwrap();
        app.execute_batch("CREATE TABLE p(id INTEGER PRIMARY KEY, name TEXT, price REAL)").unwrap();
        let made = sql(&app, "INSERT INTO p(name, price) VALUES (?, ?)", &json!(["鼓", 12.5]), Want::Run).unwrap();
        assert_eq!(made["changes"], 1);
        let all = sql(&app, "SELECT * FROM p", &Value::Null, Want::All).unwrap();
        assert_eq!(all[0]["name"], "鼓");
        let one = sql(&app, "SELECT name FROM p WHERE id = ?", &json!([made["last_id"]]), Want::One).unwrap();
        assert_eq!(one["name"], "鼓");
        assert_eq!(sql(&app, "SELECT * FROM p WHERE id = 99", &Value::Null, Want::One).unwrap(), Value::Null);
        // A read is a read, whatever the statement looks like.
        assert!(read(&app, "WITH x AS (SELECT 1) DELETE FROM p", &Value::Null).is_err());
        assert_eq!(read(&app, "SELECT count(*) AS n FROM p", &Value::Null).unwrap()[0]["n"], 1);
        assert!(sql(&app, "INSERT INTO p(name) VALUES ('ok')", &Value::Null, Want::Run).is_ok(), "the connection writes again after a read");
        // Nothing reaches another file, whatever path the SQL takes: not even through a batch, as a migration runs.
        let other = dir.join("other.db");
        assert!(app.execute_batch(&format!("ATTACH '{}' AS o", other.display())).is_err());
        assert!(app.execute_batch("PRAGMA writable_schema = 1").is_err());
        assert!(!other.exists());
        let _ = std::fs::remove_dir_all(dir);
    }
}
