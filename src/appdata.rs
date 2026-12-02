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
//!   applied once, when it is published, and remembered in `_hc_migrations` inside `app.db`.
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
    conn.execute_batch("CREATE TABLE IF NOT EXISTS _hc_migrations(name TEXT PRIMARY KEY, applied_at TEXT NOT NULL DEFAULT (datetime('now')));")
        .map_err(|e| format!("系统 {name} 的数据没法准备好：{e}"))?;
    // Whatever runs here (migrations, scripts) reaches this file and nothing else.
    conn.confine().map_err(|e| format!("系统 {name} 的数据没法准备好：{e}"))?;
    Ok(conn)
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
    c.execute_batch("CREATE TABLE IF NOT EXISTS _hc_migrations(name TEXT PRIMARY KEY, applied_at TEXT NOT NULL DEFAULT (datetime('now')));").map_err(|e| e.to_string())?;
    c.confine().map_err(|e| e.to_string())?;
    let paths: Vec<String> = conn
        .prepare("SELECT path FROM site_files WHERE draft_deleted = 0 AND coalesce(draft, published) IS NOT NULL AND path LIKE '_server/migrations/%' ORDER BY path")
        .and_then(|mut st| st.query_map([], |r| r.get::<_, String>(0)).map(|rows| rows.flatten().collect()))
        .map_err(|e| e.to_string())?;
    for p in paths.iter().filter(|p| p.ends_with(".sql")) {
        let name = p.trim_start_matches(MIGRATIONS);
        let had: i64 = c.query_row("SELECT count(*) FROM _hc_migrations WHERE name = ?1", [name], |r| r.get(0)).map_err(|e| e.to_string())?;
        if had > 0 {
            continue;
        }
        let text = crate::site::file(conn, crate::site::Mode::Preview, p)?.unwrap_or_default();
        c.execute_batch(&text).map_err(|e| format!("草稿里的迁移 {name} 做不成：{e}"))?;
        c.execute("INSERT INTO _hc_migrations(name) VALUES (?1)", [name]).map_err(|e| e.to_string())?;
    }
    Ok(guard)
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
}

/// Where a stream route points in place of a function (`func_path`): no function is ever there.
const STREAMS: &str = "/_server/_stream/";

/// Whether `name` may name a signal: what a script passes to `signal(…)` and a route streams.
pub fn signal_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 64 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.:".contains(&b))
}

/// The signal a route's address (`func_path`) streams, when it is a stream.
pub fn stream_of(func_path: &str) -> Option<&str> {
    func_path.strip_prefix(STREAMS)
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
        if let Some(name) = &stream {
            if !func.is_empty() || method != "GET" {
                return Err(format!("{ROUTES} 第 {} 条：stream 的路由只接 GET，也不写 fn：{{\"path\": \"/api/live\", \"stream\": \"名字\"}}。", i + 1));
            }
            if !signal_name(name) {
                return Err(format!("{ROUTES} 第 {} 条：stream 的名字只用字母、数字和 - _ . :，最长 64 个字符。", i + 1));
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
        if stream.is_none() && (func.is_empty() || func.contains("..") || func.starts_with('/')) {
            return Err(format!("{ROUTES} 第 {} 条：fn 写函数的名字，就是 {SERVER}/{}/ 下面的文件名（不带 .js）。", i + 1, crate::func::DIR));
        }
        out.push(Route { method, path, func, stream });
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

/// The function address a route runs; for a stream, where its signal is (`stream_of`).
pub fn func_path(route: &Route) -> String {
    match &route.stream {
        Some(name) => format!("{STREAMS}{name}"),
        None => format!("/{SERVER}/{}/{}", crate::func::DIR, route.func),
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

/// The migrations among the published files, in order of name, with their text.
fn published_migrations(conn: &Connection) -> Result<Vec<(String, String)>, String> {
    let paths: Vec<String> = conn
        .prepare("SELECT path FROM site_files WHERE published IS NOT NULL AND path LIKE '_server/migrations/%' ORDER BY path")
        .and_then(|mut s| s.query_map([], |r| r.get::<_, String>(0)).map(|rows| rows.flatten().collect()))
        .map_err(|e| format!("读不出迁移：{e}"))?;
    let mut out = vec![];
    for p in paths.into_iter().filter(|p| p.starts_with(MIGRATIONS) && p.ends_with(".sql")) {
        if let Some(text) = crate::site::file(conn, crate::site::Mode::Live, &p)? {
            out.push((p, text));
        }
    }
    Ok(out)
}

/// Applies, in order, the published migrations `app` has not had yet, all in one transaction: one that fails undoes
/// them all and says which. `before` runs first, only when there is something to apply (the caller's backup). What
/// was applied, by name.
pub fn migrate(conn: &Connection, app: &Connection, before: impl FnOnce() -> Result<(), String>) -> Result<Vec<String>, String> {
    let mut pending = vec![];
    for (path, text) in published_migrations(conn)? {
        let name = path.trim_start_matches(MIGRATIONS).to_string();
        let had: bool = app.query_row("SELECT count(*) FROM _hc_migrations WHERE name = ?1", [name.as_str()], |r| r.get::<_, i64>(0)).map(|n| n > 0).map_err(|e| e.to_string())?;
        if had {
            continue;
        }
        // The connection itself refuses another file or a pragma (`Connection::confine`); the migrations' record is
        // the harness's.
        if text.to_ascii_lowercase().contains("_hc_migrations") {
            return Err(format!("迁移 {name} 不能碰迁移记录（_hc_migrations），没有做。"));
        }
        pending.push((name, text));
    }
    if pending.is_empty() {
        return Ok(vec![]);
    }
    before()?;
    let tx = app.unchecked_transaction().map_err(|e| e.to_string())?;
    for (name, text) in &pending {
        app.execute_batch(text).map_err(|e| format!("迁移 {name} 没有成功，这一批迁移全部撤回了：{e}"))?;
        // A migration may not end the transaction itself (`COMMIT;`): what it did before that is kept, unrecorded.
        if !app.in_transaction() {
            return Err(format!("迁移 {name} 自己结束了事务（迁移里不能写 COMMIT、ROLLBACK、BEGIN）：数据可能只改了一半，改之前的备份在 backups 文件夹里。"));
        }
        app.execute("INSERT INTO _hc_migrations(name) VALUES (?1)", [name.as_str()]).map_err(|e| e.to_string())?;
    }
    tx.commit().map_err(|e| e.to_string())?;
    Ok(pending.into_iter().map(|(name, _)| name).collect())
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
    for r in routes.iter().filter(|r| r.stream.is_none()) {
        if crate::func::file_of(conn, Mode::Preview, &func_path(r)).is_none() {
            problems.push(format!("{} {} 要运行的函数 {SERVER}/{}/{}.js 不存在。", r.method, r.path, crate::func::DIR, r.func));
        }
    }
    let described = crate::site::file(conn, Mode::Preview, INTERFACE)?.unwrap_or_default();
    if !routes.is_empty() && described.trim().is_empty() {
        problems.push(format!("还没有接口说明：在 {INTERFACE} 里把每个地址写清楚（地址、方法、要带什么、回答什么、谁能用），系统被拿出去时它跟着走。"));
    } else {
        for r in &routes {
            if !described.contains(&r.path) {
                problems.push(format!("接口说明 {INTERFACE} 里没有写 {} {}。", r.method, r.path));
            }
        }
    }
    if let Some(text) = crate::site::file(conn, Mode::Preview, SETTINGS)? {
        if !serde_json::from_str::<Value>(&text).is_ok_and(|v| v.is_object()) {
            problems.push(format!("{SETTINGS} 读不懂：要是一个 JSON 对象，比如 {{\"max_body_mb\": 100}}。"));
        }
    }
    // The migrations, drafted, in order, on an empty database: what a new copy of the system would make.
    let paths: Vec<String> = conn
        .prepare("SELECT path FROM site_files WHERE draft_deleted = 0 AND coalesce(draft, published) IS NOT NULL AND path LIKE '_server/migrations/%' ORDER BY path")
        .and_then(|mut s| s.query_map([], |r| r.get::<_, String>(0)).map(|rows| rows.flatten().collect()))
        .map_err(|e| e.to_string())?;
    let empty = Connection::open_in_memory().map_err(|e| e.to_string())?;
    empty.confine().map_err(|e| e.to_string())?;
    for p in paths.iter().filter(|p| p.ends_with(".sql")) {
        let text = crate::site::file(conn, Mode::Preview, p)?.unwrap_or_default();
        if let Err(e) = empty.execute_batch(&text) {
            problems.push(format!("迁移 {} 在一个空的数据库上做不成：{e}", p.trim_start_matches(MIGRATIONS)));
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
