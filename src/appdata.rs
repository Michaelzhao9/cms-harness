//! A system's own data: the tables its back end makes, kept apart from what the harness keeps for the system.
//!
//! Each system has a second database of its own: `app.db` in its folder (`systems/<name>/app.db`), or the one the
//! server's environment names for it (`outside`: Postgres, MySQL, another SQLite file; `owndb`). Nothing of the
//! harness is in it but the record of its migrations, only the tables its migrations make and the rows its back
//! end writes. It is what leaves with a system taken out (with its front end and its interface description), and
//! what a system's functions reach with `sql(…)`.
//!
//! The back end lives in the system's site files, under `_server/`, drafted, published and versioned like any other
//! file:
//! - `_server/routes.json`: the addresses the front end calls, each to a function (`_server/_fn/<name>.js`, a server
//!   function like any other). `[{ "method": "GET", "path": "/api/products/:id", "fn": "products" }]`: a segment
//!   `:name` is a parameter (`req.params.name`), a last segment `*` takes the rest (`req.params["*"]`).
//!   `{ "path": "/api/live", "stream": "orders" }` is a stream instead: server-sent events, one each time a run of
//!   the system's functions sends `signal("orders", …)` and is kept. `"socket"` is a plain WebSocket, `"socketio"`
//!   a Socket.IO server (`web::socketio`) at the client's `path`.
//!   A route may take any address but the harness's own (`reserved`): `/api/v1/…`, `/account/…` and `/uploads/…`
//!   too, when the front end was written for those; the harness's own answer there stays at `/_hc/api/v1/…` etc.
//! - `_server/migrations/<NNN>-<what>.sql`: the shape of the database, in the order of their names, each in that
//!   database's own SQL (nothing is translated). A migration is applied once, in the publish that puts it live
//!   (`stage`): on the data as it is, in a transaction kept only with the release, so one the data cannot take
//!   stops the release and changes nothing (MySQL changes a table outside any transaction: there each is kept as
//!   it is done). It is remembered in `_hc_migrations` inside the database, with a mark of its text: one changed
//!   after it was applied is not applied again, and a publish says so.
//!
//! What it is not: a place for the harness's own data, or for another system's. A script reaches only its own
//! system's database, and only through one statement at a time of the kinds `STATEMENTS` lists: no attaching
//! another file, no changing the shape of a table (that is a migration's to do), no pragmas. On a database of
//! another kind, what the harness's account there may reach is the owner's to set.

use crate::db::{Connection, Value as Sql};
pub use crate::owndb::Want;
use crate::owndb::{Begin, Column, Driver, Ends, Fail};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

/// The folder of a system's back end, among its site files.
pub const SERVER: &str = "_server";
/// The routes file.
pub const ROUTES: &str = "_server/routes.json";
/// Where the migrations are.
pub const MIGRATIONS: &str = "_server/migrations/";
/// Most routes one system may have.
pub(crate) const MAX_ROUTES: usize = 500;
/// Most rows `sql(…)` hands back at once.
pub const MAX_ROWS: usize = 1000;
/// Most rows `sql.many(…)` takes in one call.
pub const MAX_MANY: usize = 10_000;
/// What a script may run on its database: reading and changing rows.
const STATEMENTS: [&str; 6] = ["select", "with", "insert", "update", "delete", "replace"];

/// Where system `name`'s `app.db` is, in the environment whose data folder is `home`: its own data unless the
/// environment names another database for it (`outside`).
pub fn path(home: &Path, name: &str) -> PathBuf {
    home.join("systems").join(name).join("app.db")
}

/// The server's environment variable that names system `name`'s own database: `HC_SYSTEM_DB_<NAME>`, the name in
/// capitals with `_` for `-`.
pub fn env_key(name: &str) -> String {
    format!("HC_SYSTEM_DB_{}", name.to_ascii_uppercase().replace('-', "_"))
}

/// The address of the database the server's environment names for system `name`, when it names one: its owner's,
/// in place of `app.db`. Never shown to a script, the assistant or a page: it holds a password.
pub fn outside(name: &str) -> Option<String> {
    std::env::var(env_key(name)).ok().map(|u| u.trim().to_string()).filter(|u| !u.is_empty())
}

/// The kind of system `name`'s own database, as a person reads it.
pub fn kind(name: &str) -> &'static str {
    match outside(name).as_deref().and_then(|u| u.split_once(':')).map(|(scheme, _)| scheme) {
        None | Some("sqlite") => "SQLite",
        Some("postgres" | "postgresql") => "Postgres",
        Some("mysql") => "MySQL",
        // As the last connection found it; before one, what it is reached by.
        Some("odbc") => crate::owndb::odbc_kind(name).unwrap_or("ODBC"),
        Some(_) => "?",
    }
}

/// The SQLite file system `name`'s own data is in: `app.db`, or the file a `sqlite:` address names (relative to
/// `home`). `None` for a database on a server.
pub fn file(home: &Path, name: &str) -> Option<PathBuf> {
    match outside(name) {
        None => Some(path(home, name)),
        Some(url) if url.starts_with("sqlite:") => Some(home.join(crate::owndb::sqlite_path(&url))),
        Some(_) => None,
    }
}

/// What the harness does not do for a system whose own data is the owner's (`outside`): `what`, said plainly.
pub fn not_here(name: &str, what: &str) -> String {
    format!("系统“{name}”自己的数据在服务器环境变量 {} 指定的 {} 数据库里，不归 harness 管：{what}。", env_key(name), kind(name))
}

/// Opens (making it when it is not there yet) system `name`'s `app.db`, with the table that remembers migrations.
pub fn open(home: &Path, name: &str) -> Result<Connection, String> {
    open_file(&path(home, name), name)
}

/// SQLite's words for a file it could not open, without the file: they name it, and a `sqlite:` address names it.
fn unopened(e: impl std::fmt::Display, file: &Path) -> String {
    e.to_string().replace(&*file.to_string_lossy(), "…")
}

/// Opens (making it when it is not there yet) the SQLite file `file` of system `name`'s own data, with the table
/// that remembers migrations, and keeps it to that file.
pub fn open_file(file: &Path, name: &str) -> Result<Connection, String> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("建不了系统 {name} 的数据文件夹：{e}"))?;
    }
    let conn = Connection::open(file).map_err(|e| format!("打不开系统 {name} 自己的数据：{}", unopened(e, file)))?;
    if !conn.use_wal() {
        // It works all the same, readers and writers waiting for each other; a publish copies it before its
        // migrations instead of after (`Before::take`).
        eprintln!("system {name}: its own data file could not be switched to WAL: readers and the writer wait for each other");
    }
    // A savepoint's journal (`sql.many`, a trial) stays in memory, not in a temporary file a page at a time.
    let _ = conn.execute_batch("PRAGMA temp_store = MEMORY");
    sqlite_record_table(&conn).map_err(|e| format!("系统 {name} 的数据没法准备好：{e}"))?;
    // Whatever runs here (migrations, scripts) reaches this file and nothing else.
    conn.confine().map_err(|e| format!("系统 {name} 的数据没法准备好：{e}"))?;
    Ok(conn)
}

/// A connection to system `name`'s own database, whatever its kind, with the table that remembers migrations.
pub fn connect(home: &Path, name: &str) -> Result<Box<dyn Driver>, String> {
    connect_until(home, name, None)
}

/// `connect`, given up at `until` (and after `owndb::CONNECTING` in any case) when a server does not answer: its
/// first statement included.
pub fn connect_until(home: &Path, name: &str, until: Option<std::time::Instant>) -> Result<Box<dyn Driver>, String> {
    held(home, name)?;
    let until = until.unwrap_or_else(|| std::time::Instant::now() + crate::owndb::CONNECTING).min(std::time::Instant::now() + crate::owndb::CONNECTING);
    let mut conn = match outside(name) {
        None => Box::new(crate::owndb::Sqlite::new(open(home, name)?)) as Box<dyn Driver>,
        Some(url) if url.starts_with("sqlite:") => Box::new(crate::owndb::Sqlite::new(open_file(&home.join(crate::owndb::sqlite_path(&url)), name)?)),
        Some(url) => crate::owndb::connect_until(&url, name, Some(until))?,
    };
    conn.stop_at(Some(until));
    conn.record_table().map_err(|e| format!("系统 {name} 的数据没法准备好：{}", e.said))?;
    conn.stop_at(None);
    Ok(conn)
}

/// The systems (data folder, name) whose own databases a move left out of their places, its mark standing (changed
/// places, or one moved as a file: `systems::moving::hold`): `connect` opens none of them, so none takes anything from a database that is not its
/// own, nor writes there, nor is it copied (`copy`: a backup, a restore's backup of what it replaces, a take-out),
/// until the move is put right. Every way to a system's own database from its data.db goes through `connect`: a
/// catch-up, a request's look, a write, a release, a run.
// ponytail: one list for the process, by data folder (a test holds several environments at once).
static HELD: std::sync::Mutex<std::collections::BTreeSet<(PathBuf, String)>> = std::sync::Mutex::new(std::collections::BTreeSet::new());

/// The words a held system's database is refused in (`held`): a catch-up refused in them is no failure to keep.
pub const HELD_WORDS: &str = "不在原位";

/// Systems `names` of the environment in `home` held (`HELD`), in place of those held there before.
pub(crate) fn hold(home: &Path, names: Vec<String>) {
    let home = std::fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
    let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
    held.retain(|(h, _)| *h != home);
    held.extend(names.into_iter().map(|n| (home.clone(), n)));
}

/// Why system `name`'s own database is not opened now (`hold`).
fn held(home: &Path, name: &str) -> Result<(), String> {
    let held = HELD.lock().unwrap_or_else(|e| e.into_inner());
    if held.is_empty() {
        return Ok(());
    }
    let home = std::fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
    match held.contains(&(home, name.to_string())) {
        false => Ok(()),
        true => Err(format!("系统“{name}”自己的数据库{HELD_WORDS}（挪端停在了一半：和另一个系统的换了位置，或者整个挪到了那边）：理好以前，不从里面抄，也不往里写，下次启动再理")),
    }
}

/// The table that remembers which migrations a system's own data has had, each with a mark of its text (`mark`;
/// none for one applied before marks were kept), and the one that keeps changes made by hand (`appforms`), in a
/// SQLite file.
pub(crate) fn sqlite_record_table(conn: &Connection) -> Result<(), crate::db::Error> {
    conn.execute_batch("CREATE TABLE IF NOT EXISTS _hc_migrations(name TEXT PRIMARY KEY, applied_at TEXT NOT NULL DEFAULT (datetime('now')), sha TEXT);")?;
    if !conn.has_column("_hc_migrations", "sha")? {
        conn.execute_batch("ALTER TABLE _hc_migrations ADD COLUMN sha TEXT")?;
    }
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS _hc_history(id INTEGER PRIMARY KEY AUTOINCREMENT, at TEXT NOT NULL, actor TEXT NOT NULL, app_table TEXT NOT NULL,
           row_key TEXT NOT NULL, old_row TEXT, new_row TEXT, undoes INTEGER);
         CREATE INDEX IF NOT EXISTS _hc_history_row ON _hc_history(app_table, row_key, id);
         CREATE INDEX IF NOT EXISTS _hc_history_undoes ON _hc_history(undoes);",
    )
}

/// What a migration's text is remembered by: the same for the same statements, however the file ends its lines.
fn mark(text: &str) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(text.replace("\r\n", "\n").trim().as_bytes()))
}

/// Now, in UTC, as SQLite's `strftime` writes `format`.
pub(crate) fn now(format: &str) -> String {
    Connection::open_in_memory().and_then(|c| c.query_row("SELECT strftime(?1, 'now')", [format], |r| r.get(0))).unwrap_or_default()
}

/// Now, in UTC, for a line of the server's log.
pub fn utc_now() -> String {
    now("%Y-%m-%dT%H:%M:%SZ")
}

/// A consistent copy of system `name`'s own data into `to` (a backup, a system taken out), made through a
/// connection of the harness's own: the system's connection is confined to its file and may not write another.
/// Nothing when the system has none yet. One on a server is not copied, and says so.
pub fn copy(home: &Path, name: &str, to: &Path) -> Result<bool, String> {
    // The file at its path is not its own while a stopped move holds it: copied, it would be filed under the wrong
    // system (a backup, a take-out).
    held(home, name)?;
    let Some(from) = file(home, name) else {
        return Err(not_here(name, "它不能复制成一个文件，这里没有带上它；要连数据一起搬走或者备份，用那个数据库自己的工具"));
    };
    if !from.exists() {
        return Ok(false);
    }
    let c = Connection::open(&from).map_err(|e| format!("打不开系统 {name} 自己的数据：{}", unopened(e, &from)))?;
    // Under a name of its own until it is whole: one cut off by a stop is never taken for a copy.
    let part = PathBuf::from(format!("{}.part", to.display()));
    let _ = std::fs::remove_file(&part);
    // The owner's alone, as every copy of a database the harness makes.
    let made = crate::store::private_file(&part)
        .map_err(|e| e.to_string())
        .and_then(|_| c.execute("VACUUM INTO ?1", [part.to_string_lossy().as_ref()]).map_err(|e| e.to_string()))
        .and_then(|_| std::fs::rename(&part, to).map_err(|e| e.to_string()));
    if let Err(e) = made {
        let _ = std::fs::remove_file(&part);
        return Err(format!("复制系统 {name} 自己的数据失败：{e}"));
    }
    Ok(true)
}

/// A copy of a system's own data (`copy`) without the harness's record of its migrations: the system's tables and
/// rows and nothing else, as it leaves when the system is taken out.
pub fn without_record(file: &Path) -> Result<(), String> {
    let c = Connection::open(file).map_err(|e| format!("打不开拿出去的数据：{e}"))?;
    // Who changed which row by hand, and when, and which migrations ran, are the harness's; so, where the system's
    // content is in this database (`owncoll::moved`), are its log of changes, its releases and the triggers that keep
    // them. Every one is named `_hc_…`, a name a function's `sql` may not touch (`names_harness_table`): none leaves
    // with the system.
    let ours: Vec<(String, String)> = c
        .prepare("SELECT type, name FROM sqlite_master WHERE name LIKE '\\_hc\\_%' ESCAPE '\\' AND type IN ('table', 'view', 'trigger', 'index')")
        .and_then(|mut st| st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect())
        .map_err(|e| format!("整理拿出去的数据失败：{e}"))?;
    let drop: String = ours.iter().map(|(kind, name)| format!("DROP {} IF EXISTS \"{}\";\n", kind.to_uppercase(), name.replace('"', "\"\""))).collect();
    c.execute_batch(&format!("{drop}VACUUM;")).map_err(|e| format!("整理拿出去的数据失败：{e}"))
}

/// System `name`'s own data as a preview's trial run reads and writes it: with the migrations still in the drafts
/// applied, and nothing of it kept. On SQLite a throwaway copy of the file. On a server the live database, in a
/// transaction undone when the guard is dropped: a trial there runs on the tables as published, and is refused while
/// a migration waits (on MySQL a change of a table cannot be undone; on Postgres it would lock the live table, every
/// live run waiting, until the trial ended).
// ponytail: the SQLite copy is made whole for each trial that asks; keep one draft copy per system when its data
// grows large.
pub fn draft(home: &Path, name: &str, conn: &Connection) -> Result<Draft, String> {
    let all = migrations(conn, crate::site::Mode::Preview)?;
    let (mut app, made) = match file(home, name) {
        Some(from) => {
            let dir = from.parent().map(Path::to_path_buf).unwrap_or_else(|| home.to_path_buf());
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            let made = dir.join(format!("app.preview-{:016x}.db", rand::random::<u64>()));
            copy(home, name, &made)?;
            let c = open_file(&made, name).map_err(|e| format!("草稿的数据准备不好：{e}"))?;
            (Box::new(crate::owndb::Sqlite::new(c)) as Box<dyn Driver>, Some(made))
        }
        None => {
            let mut app = connect(home, name)?;
            // Changes of a table wait for the live runs' locks on it: not for ever.
            app.stop_at(Some(std::time::Instant::now() + AROUND));
            (app, None)
        }
    };
    // A guard from here on: whatever fails below leaves no copy behind.
    let pending = pending(&mut *app, all, false, &mut vec![]);
    let mut guard = Draft { conn: Some(app), file: made };
    let pending = pending?;
    let on_server = guard.file.is_none();
    let app = guard.conn();
    if !pending.is_empty() && on_server {
        let names: Vec<&str> = pending.iter().map(|(n, _)| n.as_str()).collect();
        return Err(format!(
            "草稿里还有没发布的迁移（{}）。这个系统的数据在 {} 里，试运行就在线上的数据库上做：在那里改表，线上的运行都要等着（MySQL 上还撤不回来），所以试运行不先做迁移：先发布迁移，再试运行。",
            names.join("、"),
            app.kind()
        ));
    }
    app.begin(if on_server { Begin::Trial } else { Begin::Write }).map_err(|e| e.said)?;
    for (name, text) in &pending {
        app.migrate(text).map_err(|e| format!("草稿里的迁移 {name} 做不成：{}", e.said))?;
        app.run("INSERT INTO _hc_migrations(name, sha, applied_at) VALUES (?, ?, ?)", &[json!(name), json!(mark(text)), json!(now("%Y-%m-%d %H:%M:%S"))], Want::Run).map_err(|e| e.said)?;
    }
    app.stop_at(None);
    Ok(guard)
}

/// How long the statements around migrations may wait on a database on a server (the look at what is pending, the
/// wait for the write lock, the commit of a publish), and migrations only tried (`foresee`): a server gone silent
/// then would hold the publish, and the system's writer with it, until its connection died.
const AROUND: std::time::Duration = std::time::Duration::from_secs(10);

/// How long migrations that are kept may take on a database on a server, with the counts and the record around
/// them: at a publish (which holds the system's writer meanwhile, so its runs that write wait too), and when they
/// are found undone at a system's first use (which every run of the system waits for). One not done by then is
/// stopped, and nothing of the batch is kept where the database can undo it.
// ponytail: one minute for every system; a setting of its own if a system's tables need longer to change.
pub const MIGRATING: std::time::Duration = std::time::Duration::from_secs(60);

/// The migrations in the drafts that the system's own data (`app`) has not had done on it yet, by name: what a
/// publish will do, and what `draft` does on its copy.
pub fn waiting(app: &mut dyn Driver, conn: &Connection) -> Result<Vec<String>, String> {
    Ok(pending(app, migrations(conn, crate::site::Mode::Preview)?, false, &mut vec![])?.into_iter().map(|(name, _)| name).collect())
}

/// A preview's hold on a system's own data (`draft`): in a transaction that is never kept; a copy of the file,
/// removed when dropped.
pub struct Draft {
    conn: Option<Box<dyn Driver>>,
    file: Option<PathBuf>,
}

impl Draft {
    pub fn conn(&mut self) -> &mut dyn Driver {
        &mut **self.conn.as_mut().expect("held until dropped")
    }
}

impl Drop for Draft {
    fn drop(&mut self) {
        if let Some(mut c) = self.conn.take() {
            c.stop_at(Some(std::time::Instant::now() + crate::owndb::SETTLE));
            c.rollback();
        }
        for f in self.file.iter().flat_map(|f| [f.clone(), f.with_extension("db-wal"), f.with_extension("db-shm")]) {
            let _ = std::fs::remove_file(f);
        }
    }
}

/// Whether system `name`'s own data has tables of its own (beyond the migrations' record), its content's tables
/// counted. In a system whose content is there (`moved`: `owncoll::moved::is_moved`), `_collections` is the
/// harness's, not data: a system made new has it from its first moment (`owncoll::moved::start`). One on a server
/// is not looked at, and says so.
pub fn has_tables(home: &Path, name: &str, moved: bool) -> Result<bool, String> {
    let Some(from) = file(home, name) else {
        return Err(not_here(name, "它不能跟着搬到别的系统"));
    };
    if !from.exists() {
        return Ok(false);
    }
    let tables = Connection::open(&from).and_then(|c| c.tables()).map_err(|e| format!("打不开系统 {name} 自己的数据：{}", unopened(e, &from)))?;
    Ok(tables.iter().any(|t| !t.starts_with("_hc_") && !t.starts_with("sqlite_") && !(moved && t == "_collections")))
}

/// `has_tables`, for a system whose content is in its own database (`content`: `owncoll::moved::is_moved`) without
/// that content: its collections' tables (those `_collections` names) and `_collections` are the harness's, and go
/// wherever the collections go (`systems::moving`).
pub fn has_own_tables(home: &Path, name: &str, content: bool) -> Result<bool, String> {
    let Some(from) = file(home, name) else {
        return Err(not_here(name, "它不能跟着搬到别的系统"));
    };
    if !from.exists() {
        return Ok(false);
    }
    let read = |c: &Connection| -> crate::db::Result<(Vec<String>, Vec<String>)> {
        let tables = c.tables()?;
        let content = match content && tables.iter().any(|t| t == "_collections") {
            true => c.prepare("SELECT name FROM _collections")?.query_map([], |r| r.get(0))?.collect::<crate::db::Result<_>>()?,
            false => vec![],
        };
        Ok((tables, content))
    };
    let (tables, collections) = Connection::open(&from).and_then(|c| read(&c)).map_err(|e| format!("打不开系统 {name} 自己的数据：{}", unopened(e, &from)))?;
    Ok(tables.iter().any(|t| !t.starts_with("_hc_") && !t.starts_with("sqlite_") && !(content && (t == "_collections" || collections.contains(t)))))
}

/// Whether no connection but the one this opens has database `file` open: SQLite lets a database in WAL mode leave
/// it only then (asked without waiting). Left in the mode it was in.
pub(crate) fn alone(file: &Path) -> Result<bool, String> {
    if !file.exists() {
        return Ok(true);
    }
    let c = Connection::open(file).map_err(|e| format!("系统自己的数据打不开：{e}"))?;
    c.execute_batch("PRAGMA busy_timeout = 0").map_err(|e| e.to_string())?;
    let mode = |set: &str| c.query_row(&format!("PRAGMA journal_mode{set}"), [], |r| r.get::<_, String>(0)).map(|m| m.to_lowercase());
    if mode("").map_err(|e| e.to_string())? != "wal" {
        return Ok(true);
    }
    if mode(" = DELETE").ok().as_deref() != Some("delete") {
        return Ok(false);
    }
    mode(" = WAL").map_err(|e| e.to_string())?;
    Ok(true)
}

/// `file` with no connection on it (`alone`; the harness's own closed first), or why it is not moved now: another
/// program would go on with the file where it went and its own index of the file's log (`-shm`), beside the one the
/// harness makes at the path: two of one database, which corrupt it once both write.
pub(crate) fn unheld(file: &Path) -> Result<(), String> {
    match alone(file)? {
        true => Ok(()),
        false => Err(format!("另一个程序还开着 {}：这时把它挪走或换掉，那个程序会接着用它自己那份日志的索引（-shm），和 harness 新开的那份各记各的，数据库会坏。先关掉那个程序再试", file.display())),
    }
}

/// Moves an `app.db` that no connection has open from `from` to `to`, with its log if one was left; whatever log was
/// at `to` goes first, so it is never read into the file moved in. Refused, nothing moved, while another program has
/// either open (`unheld`).
pub fn relocate(from: &Path, to: &Path) -> Result<(), String> {
    unheld(from)?;
    unheld(to)?;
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
    if ["attach ", "detach ", "pragma ", "load_extension"].iter().any(|w| lower.contains(w)) || names_harness_table(&lower) {
        return Err("sql 不能连别的数据库、改设置，也不能碰 harness 自己的表（_hc_ 开头的：迁移记录 _hc_migrations、手动改动的记录 _hc_history）。".into());
    }
    if escaped_name(&lower) {
        return Err("sql 里的名字不能写成 U&\"…\"（Unicode 转义）：直接写表名和列名。".into());
    }
    match refused_call(&lower) {
        Some("set_config") => Err("sql 不能改连接的设置（set_config）：它会留给之后用这条连接的运行。".into()),
        Some(_) => Err("sql 不能把一段文字当成 sql 来运行（query_to_xml、ts_stat 这类）：直接写出要查的语句。".into()),
        None => Ok(()),
    }
}

/// The function `lower` calls that a script may not: `set_config` (the setting would stay on the connection for the
/// runs after this one), or one that runs sql given as text (`query_to_xml` and its kin, `ts_stat`). A call is the
/// name as a word of its own, whatever stands before it (a schema, a quote), then `(`, past quotes and spaces: the
/// same letters inside another name (`asset_config`, `tickets_status`) are not one.
// ponytail: the functions found that do either; one an extension adds is the database user's rights to stop.
fn refused_call(lower: &str) -> Option<&str> {
    let text = |name: &str| ["query", "table", "schema", "database", "cursor"].iter().any(|of| name.strip_prefix(of).is_some_and(|r| r.starts_with("_to_xml")));
    call_of(lower, |name| name == "set_config" || name == "ts_stat" || text(name))
}

/// The first function `lower` calls whose name `which` takes.
fn call_of(lower: &str, which: impl Fn(&str) -> bool) -> Option<&str> {
    let b = lower.as_bytes();
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'$';
    let mut i = 0;
    while i < b.len() {
        if !word(b[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < b.len() && word(b[i]) {
            i += 1;
        }
        let name = &lower[start..i];
        // What follows the name, past quotes and spaces. A comment may stand between a name and its bracket
        // (`set_config/**/(`), so a name with one after it is taken as a call too.
        let rest = lower[i..].trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '"' || c == '`');
        let called = rest.starts_with('(') || rest.starts_with("/*") || rest.starts_with("--");
        if called && which(name) {
            return Some(name);
        }
    }
    None
}

/// Postgres reads `U&"\005Fhc_commits"` as `_hc_commits`: a name in escapes would pass the look for `_hc_`.
fn escaped_name(lower: &str) -> bool {
    lower.contains("u&\"")
}

/// Whether an expression a form's author wrote (`compute`) names one of the harness's own tables, by name or in
/// escapes.
pub(crate) fn names_harness(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    names_harness_table(&lower) || escaped_name(&lower)
}

/// Whether `lower` (sql in lowercase) names one of the harness's own tables: a name that begins `_hc_`.
fn names_harness_table(lower: &str) -> bool {
    lower.match_indices("_hc_").any(|(at, _)| lower[..at].chars().next_back().is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_')))
}

/// The values of a script's `sql(…)` for its `?`, in order.
fn values(params: &Value) -> Result<&[Value], String> {
    match params {
        Value::Null => Ok(&[]),
        Value::Array(a) => Ok(a),
        _ => Err("sql 的第二个参数要是一个列表：按顺序填进语句里的 ?。".into()),
    }
}

/// Runs one statement a script sent: `params` fill its `?` in order. And whether it wrote.
pub fn sql(app: &mut dyn Driver, text: &str, params: &Value, want: Want) -> Result<(Value, bool), Fail> {
    allowed(text).map_err(Fail::statement)?;
    let (rows, wrote) = app.run(text, values(params).map_err(Fail::statement)?, want)?;
    let rows = match (want, rows) {
        (Want::One, Value::Array(rows)) => rows.into_iter().next().unwrap_or(Value::Null),
        (Want::All, Value::Array(rows)) if rows.len() > MAX_ROWS => return Err(Fail::statement(format!("sql 一次最多返回 {MAX_ROWS} 行：加上 LIMIT，分几次取。"))),
        (_, v) => v,
    };
    Ok((rows, wrote))
}

/// `sql.many(text, rows)`: the one statement `text` run once for each list of values in `rows`, as one call, all
/// or none: a row that fails undoes the rows before it. How many rows changed in all, and the id of the last row
/// made.
pub fn many(app: &mut dyn Driver, text: &str, rows: &Value) -> Result<(Value, bool), Fail> {
    allowed(text).map_err(Fail::statement)?;
    let rows: Vec<&[Value]> = match rows {
        Value::Array(rows) if rows.len() > MAX_MANY => return Err(Fail::statement(format!("sql.many 一次最多 {MAX_MANY} 行：分几次写。"))),
        Value::Array(rows) => rows.iter().enumerate().map(|(i, row)| values(row).map_err(|e| Fail::statement(format!("第 {} 行：{e}", i + 1)))).collect::<Result<_, _>>()?,
        _ => return Err(Fail::statement("sql.many 的第二个参数要是一个列表，每一项是一行的值（也是一个列表）。")),
    };
    app.batch("SAVEPOINT hc_many")?;
    let (mut changes, mut last, mut wrote) = (0, Value::Null, false);
    for (i, row) in rows.into_iter().enumerate() {
        match app.run(text, row, Want::Run) {
            Ok((done, w)) => {
                changes += done["changes"].as_i64().unwrap_or(0);
                last = done["last_id"].clone();
                wrote |= w;
            }
            Err(e) => {
                if e.ends == Ends::Statement {
                    let _ = app.batch("ROLLBACK TO SAVEPOINT hc_many").and_then(|()| app.batch("RELEASE SAVEPOINT hc_many"));
                }
                return Err(Fail { said: format!("第 {} 行：{}", i + 1, e.said), ..e });
            }
        }
    }
    app.batch("RELEASE SAVEPOINT hc_many")?;
    Ok((json!({ "changes": changes, "last_id": last }), wrote))
}

/// One query that can only read: the database itself refuses any write while it runs, whatever the statement says
/// (`WITH … DELETE` included). On a trial's copy, inside its transaction, whatever it wrote is undone at once.
pub fn read(app: &mut dyn Driver, text: &str, params: &Value) -> Result<Value, String> {
    let only = "这里只能查询，不能改数据。";
    if app.in_transaction() {
        app.batch("SAVEPOINT hc_read").map_err(|e| e.said)?;
        let out = sql(app, text, params, Want::All);
        let undone = app.batch("ROLLBACK TO SAVEPOINT hc_read").and_then(|()| app.batch("RELEASE SAVEPOINT hc_read"));
        let (rows, wrote) = out.map_err(|e| e.said)?;
        undone.map_err(|e| e.said)?;
        return if wrote { Err(only.into()) } else { Ok(rows) };
    }
    app.begin(Begin::ReadOnly).map_err(|e| e.said)?;
    let out = sql(app, text, params, Want::All);
    app.rollback();
    match out {
        Ok((_, true)) => Err(only.into()),
        Ok((rows, false)) => Ok(rows),
        Err(e) => Err(e.said),
    }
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
    /// A Socket.IO server at `path` (the client's `path` option), for Engine.IO's own requests there (`engine_io`):
    /// `signal(name)` goes to all its connections, `signal(room)` to those in the room; `func`, when it names one,
    /// runs for each event.
    pub socketio: Option<String>,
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
/// Where a socketio route points (`func_path`), as a socket route does.
const SOCKETIOS: &str = "/_server/_socketio/";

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
    carried(func_path, SOCKETS)
}

/// The name a route's address (`func_path`) gives its Socket.IO server, when it is one, and its function's address.
pub fn socketio_of(func_path: &str) -> Option<(&str, Option<String>)> {
    carried(func_path, SOCKETIOS)
}

fn carried<'a>(func_path: &'a str, at: &str) -> Option<(&'a str, Option<String>)> {
    let rest = func_path.strip_prefix(at)?;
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
        let socketio = r["socketio"].as_str().map(|s| s.trim().to_string());
        if [&stream, &socket, &socketio].iter().filter(|k| k.is_some()).count() > 1 {
            return Err(format!("{ROUTES} 第 {} 条：stream、socket、socketio 只写一个。", i + 1));
        }
        if let Some(name) = &socketio {
            if method != "GET" {
                return Err(format!("{ROUTES} 第 {} 条：socketio 的路由不写 method：{{\"path\": \"/socket.io/\", \"socketio\": \"名字\", \"fn\": \"收到事件时运行的函数\"}}，fn 可以不写。", i + 1));
            }
            if !signal_name(name) {
                return Err(format!("{ROUTES} 第 {} 条：socketio 的名字只用字母、数字和 - _ . :，最长 64 个字符。", i + 1));
            }
            if path.split('/').any(|seg| seg == "*" || seg.starts_with(':')) {
                return Err(format!("{ROUTES} 第 {} 条：socketio 的 path 是前端 Socket.IO 客户端的 path 选项（不写时是 /socket.io/），原样写，不带 :参数 或 *。", i + 1));
            }
        }
        if (socket.is_some() || socketio.is_some()) && (func.contains("..") || func.starts_with('/') || func.contains('?')) {
            return Err(format!("{ROUTES} 第 {} 条：fn 写函数的名字，就是 {SERVER}/{}/ 下面的文件名（不带 .js）。", i + 1, crate::func::DIR));
        }
        if let Some(name) = &stream {
            if !func.is_empty() || method != "GET" {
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
        if stream.is_none() && socket.is_none() && socketio.is_none() && (func.is_empty() || func.contains("..") || func.starts_with('/')) {
            return Err(format!("{ROUTES} 第 {} 条：fn 写函数的名字，就是 {SERVER}/{}/ 下面的文件名（不带 .js）。", i + 1, crate::func::DIR));
        }
        let time = match &r["time_ms"] {
            Value::Null => None,
            ms => match ms.as_u64().filter(|ms| (1..=MAX_TIME_MS).contains(ms) && stream.is_none()) {
                Some(ms) => Some(std::time::Duration::from_millis(ms)),
                None => return Err(format!("{ROUTES} 第 {} 条：time_ms 是这条路由的函数最多能运行多少毫秒，1 到 {MAX_TIME_MS} 之间的整数；不写是 {}。", i + 1, crate::func::TIME.as_millis())),
            },
        };
        out.push(Route { method, path, func, stream, socket, socketio, time });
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

/// The route that answers `method` on `path`, with the parameters its pattern took. A socketio route is never
/// one: it takes only Engine.IO's own requests, which `find_asked` knows by their query.
pub fn find<'a>(routes: &'a [Route], method: &str, path: &str) -> Option<(&'a Route, Map<String, Value>)> {
    // The harness's own addresses are never a system's, whatever a pattern (`/*`, `/:a/:b`) would take.
    if reserved(path) {
        return None;
    }
    let asked: Vec<&str> = path.trim_matches('/').split('/').filter(|s| !s.is_empty()).collect();
    let answers = |r: &&Route| r.socketio.is_none() && (r.method == "*" || r.method == method || (method == "HEAD" && r.method == "GET"));
    routes.iter().filter(answers).find_map(|r| {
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

/// The route that answers a request as it was asked, its query too: Engine.IO's own request (`engine_io`), else
/// `find`'s.
pub fn find_asked<'a>(routes: &'a [Route], method: &str, path: &str, query: Option<&str>) -> Option<(&'a Route, Map<String, Value>)> {
    match engine_io(routes, path, query) {
        Some(r) => Some((r, Map::new())),
        None => find(routes, method, path),
    }
}

/// The socketio route a request of Engine.IO's is for: `EIO=` in its query, and its path the route's or under it,
/// as Engine.IO's server matches its own (with the trailing slash or without). Any other request at that address
/// is the site's: a client at `path: "/"` leaves the home page where it was.
pub fn engine_io<'a>(routes: &'a [Route], path: &str, query: Option<&str>) -> Option<&'a Route> {
    if reserved(path) || !query.is_some_and(|q| q.split('&').any(|p| p.starts_with("EIO="))) {
        return None;
    }
    routes.iter().filter(|r| r.socketio.is_some()).find(|r| socketio_at(r, path))
}

/// Whether `path` is at socketio route `r`'s path or under it.
pub fn socketio_at(r: &Route, path: &str) -> bool {
    let at = r.path.trim_end_matches('/');
    path == at || path.strip_prefix(at).is_some_and(|rest| rest.starts_with('/'))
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
    if let Some(name) = &route.socketio {
        return match route.func.is_empty() {
            true => format!("{SOCKETIOS}{name}"),
            false => format!("{SOCKETIOS}{name}?{}", route.func),
        };
    }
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
fn pending(app: &mut dyn Driver, all: Vec<(String, String)>, mark_old: bool, changed: &mut Vec<String>) -> Result<Vec<(String, String)>, String> {
    let (rows, _) = app.run("SELECT name, sha FROM _hc_migrations", &[], Want::All).map_err(|e| e.said)?;
    let had: std::collections::HashMap<String, Option<String>> =
        rows.as_array().into_iter().flatten().filter_map(|r| Some((r["name"].as_str()?.to_string(), r["sha"].as_str().map(String::from)))).collect();
    let mut out = vec![];
    for (name, text) in all {
        match had.get(&name) {
            Some(Some(was)) if was == STARTED => return Err(format!("迁移 {name} 上次开始做了，没有做完，可能只做了一部分：{}。", by_hand(&name))),
            Some(Some(was)) if *was != mark(&text) => changed.push(name),
            Some(Some(_)) => {}
            Some(None) if mark_old => drop(app.run("UPDATE _hc_migrations SET sha = ? WHERE name = ? AND sha IS NULL", &[json!(mark(&text)), json!(name)], Want::Run).map_err(|e| e.said)?),
            Some(None) => {}
            // The connection itself refuses another file or a pragma (`Connection::confine`); the migrations'
            // record is the harness's.
            None if names_harness(&text) => return Err(format!("迁移 {name} 不能碰 harness 自己的表（_hc_ 开头的：迁移记录 _hc_migrations、手动改动的记录 _hc_history），没有做。")),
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
    /// It was not tried (MySQL undoes no change to a table; elsewhere the try did not end in its time, or would
    /// have changed what no transaction undoes): `did` says only that, and what it would take cannot be seen before
    /// it is done.
    pub untried: bool,
}

/// Said to whoever is about to agree to a migration that takes data, or that could not be tried: whether the data
/// as it is now is copied aside first (a SQLite file: `Before`), or is its owner's to copy (a server's).
pub fn aside(home: &Path, name: &str) -> &'static str {
    match file(home, name) {
        Some(_) => "发布时先把现在的数据备份一份，放在数据文件夹的 backups 里",
        None => "这个数据库在服务器上，harness 不备份它：要留一份，同意之前自己先备份",
    }
}

/// A system's own tables as they are: each with its columns, in order, and how many rows it holds.
// ponytail: counts every row of every table around each migration; ask only the tables a migration names if a
// system's tables grow past what a count walks in a moment.
fn shape(app: &mut dyn Driver) -> Result<Vec<(String, Vec<String>, i64)>, String> {
    let mut out = vec![];
    for (t, columns) in app.tables().map_err(|e| e.said)? {
        let rows = count(app, &t);
        out.push((t, columns, rows));
    }
    Ok(out)
}

/// How many rows table `t` holds; 0 when it cannot be counted.
fn count(app: &mut dyn Driver, t: &str) -> i64 {
    let q = format!("SELECT count(*) AS n FROM {}", app.quote(t));
    app.run(&q, &[], Want::All).ok().and_then(|(rows, _)| rows[0]["n"].as_i64().or_else(|| rows[0]["n"].as_str()?.parse().ok())).unwrap_or(0)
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
/// publish's problems); the caller undoes the transaction. None of them can end it: SQLite refuses a `COMMIT` of
/// theirs (`Connection::confine_inside_transaction`), the others are asked whether it is still open.
/// `until`: the end set for them on a server (`stop_at`), past which one stopped, or a count cut short, is said as
/// that and not as what the data cannot take. `moved`: the system's content is in this database (`owncoll::moved`).
fn apply(app: &mut dyn Driver, pending: &[(String, String)], until: Option<std::time::Instant>, moved: bool) -> Result<Vec<Change>, String> {
    let late = |name: &str| until.is_some_and(|u| std::time::Instant::now() >= u).then(|| format!("迁移 {name} 没有在时限里做完，停下了（表很大，或者有别的会话正占着要改的表）"));
    let mut out = vec![];
    let mut before = shape(app)?;
    if let Some(first) = pending.first().and_then(|(name, _)| late(name)) {
        return Err(first);
    }
    // A system whose content lives here (`owncoll::moved`): its collections' tables change only with their
    // definitions, which the harness makes.
    let names: Vec<String> = before.iter().map(|(t, _, _)| t.clone()).collect();
    let mut held = crate::owncoll::moved::collection_tables(app, &names, moved)?;
    if !held.is_empty() {
        held.push("_collections".into());
    }
    let columns = |of: &[(String, Vec<String>, i64)], t: &str| of.iter().find(|(n, _, _)| n == t).map(|(_, c, _)| c.clone());
    let kept_as_made = (!app.transactional_ddl()).then(|| app.kind());
    for (name, text) in pending {
        let at = json!(now("%Y-%m-%d %H:%M:%S"));
        // Where each statement is kept as it ends (MySQL), the file is marked begun before its first: one left part
        // done (a statement refused, the minute out, the harness stopped) is not done again by the next publish.
        if kept_as_made.is_some() {
            app.run("INSERT INTO _hc_migrations(name, sha, applied_at) VALUES (?, ?, ?)", &[json!(name), json!(STARTED), at.clone()], Want::Run)
                .map_err(|e| late(name).unwrap_or(e.said))?;
        }
        if let Err(e) = app.migrate(text) {
            let said = late(name).unwrap_or_else(|| format!("迁移 {name} 在现在的数据上做不成：{}", e.said.trim_end_matches('。')));
            let Some(kind) = kept_as_made else { return Err(said) };
            return Err(match app.ran() {
                // Its first statement failed, or was stopped: nothing of it is kept, and its mark goes.
                Some(0) if unmark(app, name) => said,
                Some(0) => format!("{said}；它一句也没有做，但没能把它从 _hc_migrations 里去掉：{}", by_hand(name)),
                Some(n) => format!("{said}；{kind} 一句一句地改表，{name} 前面的 {n} 句做了、留着，后面的没有做：{}", by_hand(name)),
                None => format!("{said}；{kind} 一句一句地改表，{name} 可能只做了一部分：{}", by_hand(name)),
            });
        }
        // The database refused whatever would end it; if it ended all the same, what ran before is kept.
        if app.transactional_ddl() && !app.in_transaction() {
            return Err(format!("迁移 {name} 自己结束了事务（迁移里不能写 COMMIT、ROLLBACK、BEGIN），数据可能只改了一半"));
        }
        let recorded = match kept_as_made {
            Some(_) => app.run("UPDATE _hc_migrations SET sha = ?, applied_at = ? WHERE name = ?", &[json!(mark(text)), at, json!(name)], Want::Run),
            None => app.run("INSERT INTO _hc_migrations(name, sha, applied_at) VALUES (?, ?, ?)", &[json!(name), json!(mark(text)), at], Want::Run),
        };
        recorded.map_err(|e| match kept_as_made {
            Some(_) => format!("迁移 {name} 做完了，但没能记下（{}）：{}", late(name).unwrap_or(e.said), by_hand(name)),
            None => late(name).unwrap_or(e.said),
        })?;
        let after = shape(app);
        let cut = late(name);
        // Where a change is kept as it is made (MySQL), this one is done and recorded, whatever comes after it: said
        // so, and the next publish goes on from the one after it.
        if !app.transactional_ddl() && (after.is_err() || cut.is_some()) {
            let why = if cut.is_some() { "时限到了".to_string() } else { after.err().unwrap_or_default() };
            return Err(format!("迁移 {name} 做完了，也记下了，但没有数完它改了什么（{why}）；后面的迁移没有做"));
        }
        let after = after?;
        // A count the end cut short reads as no rows: not said as rows lost.
        if let Some(e) = cut {
            return Err(e);
        }
        if let Some(t) = held.iter().find(|t| columns(&before, t) != columns(&after, t)) {
            return Err(format!("迁移 {name} 改了集合的表 {t}：这个系统的内容在它自己的数据库里，集合的表只跟着集合的定义变，迁移不能改它；没有做"));
        }
        let (did, lost) = told(text, &before, &after);
        out.push(Change { name: name.clone(), did, lost, untried: false });
        before = after;
    }
    Ok(out)
}

/// The mark in `_hc_migrations` of a migration begun on a database that keeps each statement as it ends (MySQL),
/// in place of its text's: done, it is replaced; left there, the file stopped part way.
const STARTED: &str = "started";

/// What to do by hand with migration `name` left begun: the next publish does not touch it until then.
fn by_hand(name: &str) -> String {
    format!(
        "再发布之前先看一下那个数据库里的表。把它做完了，就把它记成做过：UPDATE _hc_migrations SET sha = NULL WHERE name = '{name}'；把它做了的撤回了，就去掉它的记录：DELETE FROM _hc_migrations WHERE name = '{name}'。没有这样做之前，发布不会再做它"
    )
}

/// Takes migration `name`'s begun mark away, on its own connection or, where that one was given up (a statement
/// stopped), on a new one; whether it went.
fn unmark(app: &mut dyn Driver, name: &str) -> bool {
    let gone = |d: &mut dyn Driver| d.run("DELETE FROM _hc_migrations WHERE name = ? AND sha = ?", &[json!(name), json!(STARTED)], Want::Run).is_ok();
    gone(app)
        || app.again().is_ok_and(|mut d| {
            // The system's writer is held meanwhile: not waited for long.
            d.stop_at(Some(std::time::Instant::now() + AROUND));
            gone(&mut *d)
        })
}

/// A copy of system `name`'s own data as it is, in the backups folder: taken before its tables change. Nothing
/// when it holds no table yet, and nothing for a database on a server: that one's backups are its owner's (the
/// publish says so, `outside_note`).
pub fn backup(home: &Path, name: &str, moved: bool) -> Result<(), String> {
    let Some(from) = file(home, name) else { return Ok(()) };
    if !has_tables(home, name, moved)? {
        return Ok(());
    }
    let to = copy_to(home, name, &from)?;
    copy(home, name, &to).map_err(|e| format!("改表之前没能备份系统 {name} 自己的数据，迁移没有做：{e}"))?;
    sweep_copies(home, name, Some(&to));
    Ok(())
}

/// Where the next copy of system `name`'s data (the file `from`) made before a migration goes, once there is room
/// for it: the plain words why not when there is not.
fn copy_to(home: &Path, name: &str, from: &Path) -> Result<PathBuf, String> {
    let dir = home.join("backups");
    std::fs::create_dir_all(&dir).map_err(|e| format!("建不了备份文件夹：{e}"))?;
    // The copy is no larger than the file and its log; a tenth over, and room to go on working.
    let size: u64 = [from.to_path_buf(), PathBuf::from(format!("{}-wal", from.display()))].iter().filter_map(|f| std::fs::metadata(f).ok()).map(|m| m.len()).sum();
    let needed = size + size / 10 + (16 << 20);
    if let Some(free) = crate::rehearse::free_bytes(&dir).filter(|free| *free < needed) {
        return Err(format!("磁盘不够放改表之前的那份数据副本：要 {} MB，只剩 {} MB。腾出空间（{} 里旧的副本也可以删）再发布，迁移没有做。", needed >> 20, free >> 20, dir.display()));
    }
    // A second copy within the same second gets a number after the time, not the first one's name.
    let at = now("%Y%m%d-%H%M%S");
    let named = |n: u32| dir.join(if n == 1 { format!("before-migration-{name}-app-{at}.db") } else { format!("before-migration-{name}-app-{at}-{n}.db") });
    Ok((1..).map(named).find(|f| !f.exists() && !PathBuf::from(format!("{}.part", f.display())).exists()).expect("a free name"))
}

/// How many copies made before a migration are kept for each system, the newest: `HC_MIGRATION_COPIES` in the
/// server's environment, three unless it says, and one at least: the newest is never removed.
fn copies_kept() -> usize {
    std::env::var("HC_MIGRATION_COPIES").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(3).max(1)
}

/// When `file` is named as this program names a copy of system `name`'s data made before a migration
/// (`before-migration-<name>-app-YYYYMMDD-HHMMSS.db`, or with `-<n>` after the time for another in the same
/// second), exactly: when it was made, and which of that second.
fn copy_made_at<'a>(file: &'a str, name: &str) -> Option<(&'a str, u32)> {
    let at = file.strip_prefix("before-migration-")?.strip_prefix(name)?.strip_prefix("-app-")?.strip_suffix(".db")?;
    let (at, n) = match at.split_at_checked(15) {
        Some((at, "")) => (at, 1),
        Some((at, more)) => (at, more.strip_prefix('-').filter(|n| !n.starts_with('0')).and_then(|n| n.parse().ok()).filter(|n| *n > 1)?),
        None => return None,
    };
    let ours = at.bytes().enumerate().all(|(i, b)| if i == 8 { b == b'-' } else { b.is_ascii_digit() });
    ours.then_some((at, n))
}

/// Removes the copies of system `name`'s data made before migrations past the newest `copies_kept`, the one just
/// `made` kept whatever its name says (the clock may have gone back since the others); or, with none just made
/// (at the server's start), what a copy cut off by a stop left (`….db.part`). Only files named exactly as this
/// program names them: whatever else is in the folder (an operator's own snapshots) is never touched.
fn sweep_copies(home: &Path, name: &str, made_now: Option<&Path>) {
    let start = made_now.is_none();
    let Ok(dir) = std::fs::read_dir(home.join("backups")) else { return };
    let mut made = vec![];
    for f in dir.flatten() {
        let file = f.file_name().to_string_lossy().into_owned();
        if let Some((at, n)) = copy_made_at(&file, name) {
            if Some(f.path().as_path()) != made_now {
                made.push(((at.to_string(), n), f.path()));
            }
        } else if start && [".part", ".part-journal"].iter().find_map(|end| file.strip_suffix(end)).is_some_and(|whole| copy_made_at(whole, name).is_some()) {
            eprintln!("system {name}: the copy of its own data made before a migration was cut off by a stop, and is removed: {file}");
            let _ = std::fs::remove_file(f.path());
        }
    }
    made.sort();
    for (_, old) in made.iter().rev().skip(copies_kept() - usize::from(made_now.is_some())) {
        let _ = std::fs::remove_file(old);
    }
}

/// What a stop left of system `name`'s files, removed as it is opened (`System::new`): its trials' throwaway copies
/// (`draft`: `app.preview-<16 hex digits>.db`, with their logs) and a copy made before a migration that was cut
/// off. Nothing is going on with either then. Only files named exactly as this program names them.
pub fn sweep(home: &Path, name: &str) {
    sweep_copies(home, name, None);
    let Some(dir) = file(home, name).and_then(|f| f.parent().map(Path::to_path_buf)) else { return };
    let Ok(dir) = std::fs::read_dir(dir) else { return };
    for f in dir.flatten() {
        let file = f.file_name().to_string_lossy().into_owned();
        let whole = ["-wal", "-shm", "-journal", ".part"].iter().find_map(|end| file.strip_suffix(end)).unwrap_or(&file);
        let hex = whole.strip_prefix("app.preview-").and_then(|r| r.strip_suffix(".db"));
        if hex.is_some_and(|h| h.len() == 16 && h.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))) {
            let _ = std::fs::remove_file(f.path());
        }
    }
}

/// System `name`'s own data as it was just before a publish's migrations, held as a read of its own (`take`) and
/// copied aside once the release is kept (`save`). Taken while the migrations hold the write lock and before they
/// change anything: nothing else can be kept meanwhile, so what it reads is the state they start from, and it
/// goes on reading that state while others write. The copy is made from it after the publish lets go, waiting for
/// nobody and with nobody waiting for it. A server stopped before the copy is done leaves none (`sweep_copies`
/// says so at the next start).
struct Before {
    read: rusqlite::Connection,
    to: PathBuf,
    home: PathBuf,
    name: String,
}

impl Before {
    /// `None` when there is nothing to copy yet. Taken with the write lock held, before any change.
    fn take(home: &Path, name: &str, moved: bool, from: &Path, to: PathBuf) -> Result<Option<Before>, String> {
        if !has_tables(home, name, moved)? {
            return Ok(None);
        }
        let failed = |e: rusqlite::Error| format!("改表之前没能备份系统 {name} 自己的数据，迁移没有做：{}", unopened(e, from));
        let read = rusqlite::Connection::open(from).map_err(failed)?;
        read.execute_batch("BEGIN").map_err(failed)?;
        read.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get::<_, i64>(0)).map_err(failed)?;
        let before = Before { read, to, home: home.to_path_buf(), name: name.to_string() };
        // A file not in WAL (`Connection::use_wal` could not switch it): there the read held would stop the
        // migrations' own commit, so the copy is made now, before they change anything, the write lock held.
        let wal = before.read.query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0)).is_ok_and(|m| m.eq_ignore_ascii_case("wal"));
        if !wal {
            before.make().map_err(|e| format!("改表之前没能备份系统 {name} 自己的数据，迁移没有做：{e}"))?;
            sweep_copies(home, name, Some(&before.to));
            return Ok(None);
        }
        // Its name taken now, before the tables change: a stop before the copy is whole leaves this behind, and
        // the next start says so (`sweep_copies`).
        crate::store::private_file(&before.part()).map_err(|e| format!("改表之前没能备份系统 {name} 自己的数据，迁移没有做：{e}"))?;
        Ok(Some(before))
    }

    /// Where the copy is made, until it is whole.
    fn part(&self) -> PathBuf {
        PathBuf::from(format!("{}.part", self.to.display()))
    }

    /// The copy, under a name of its own until it is whole.
    fn make(&self) -> Result<(), String> {
        let part = self.part();
        let made = (|| -> Result<(), String> {
            crate::store::private_file(&part).map_err(|e| e.to_string())?;
            let mut copy = rusqlite::Connection::open(&part).map_err(|e| e.to_string())?;
            // Every page in one step, inside the read held since the migrations began.
            let step = rusqlite::backup::Backup::new(&self.read, &mut copy).and_then(|b| b.step(-1)).map_err(|e| e.to_string())?;
            if step != rusqlite::backup::StepResult::Done {
                return Err(format!("{step:?}"));
            }
            drop(copy);
            std::fs::rename(&part, &self.to).map_err(|e| e.to_string())
        })();
        if made.is_err() {
            let _ = std::fs::remove_file(&part);
            let _ = std::fs::remove_file(format!("{}-journal", part.display()));
        }
        made
    }

    /// `make`, once the release is kept; then the oldest copies past those kept are removed.
    fn save(self) {
        match self.make() {
            Ok(()) => sweep_copies(&self.home, &self.name, Some(&self.to)),
            Err(e) => eprintln!("system {}: the copy of its own data from before the migrations just published was not made: {e}", self.name),
        }
    }
}

impl Drop for Before {
    /// One never made (the publish was not kept) leaves nothing behind.
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.part());
    }
}

/// What a builder is told with the migrations applied to a database on a server: the harness took no copy first.
fn outside_note(app: &dyn Driver) -> String {
    format!("这个系统的数据在 {} 数据库里，harness 在改表之前没有备份它（备份那个数据库是它的主人的事）", app.kind())
}

/// Applies, in order, the published migrations `app` has not had yet, all in one transaction: one that fails undoes
/// them all and says which. `before` runs first, only when there is something to apply (the caller's backup). What
/// was applied, by name. A publish does this itself (`stage`); this is for the data found behind its files: a
/// backup put back, a version switched, a system from before migrations were applied at the publish. `home` and
/// `name`: the system's, where a commit whose answer was lost is asked after (`owncoll::moved::commit_asked`).
pub fn migrate(conn: &Connection, home: &Path, name: &str, app: &mut dyn Driver, before: impl FnOnce() -> Result<(), String>) -> Result<Vec<String>, String> {
    let pending = pending(app, migrations(conn, crate::site::Mode::Live)?, true, &mut vec![])?;
    if pending.is_empty() {
        return Ok(vec![]);
    }
    let moved = crate::owncoll::moved::is_moved(conn)?;
    before()?;
    // What to do was found in time: done within `MIGRATING` on a server, as at a publish (every run of the system
    // waits for this); a SQLite file's as long as it takes.
    let kind = app.kind();
    let until = (kind != "SQLite").then(|| std::time::Instant::now() + MIGRATING);
    app.stop_at(until);
    // Where a change of a table is kept as it is made (MySQL), so is each migration and its record, as at a publish
    // (`Staged::keep`): a transaction around them would undo only the ones that change no table.
    if app.transactional_ddl() {
        app.begin(Begin::Write).map_err(|e| e.said)?;
    }
    let done = match apply(app, &pending, until, moved) {
        Ok(done) => done,
        Err(e) if !app.transactional_ddl() => {
            app.rollback();
            return Err(format!("{e}。{} 改表撤不回来：这之前做成的迁移留着。", app.kind()));
        }
        Err(e) => {
            app.rollback();
            return Err(format!("{e}。这一批迁移全部撤回了。"));
        }
    };
    // The commit's own wait, as at `Staged::keep`, not what the migrations left of theirs.
    if until.is_some() {
        app.stop_at(Some(std::time::Instant::now() + AROUND));
    }
    crate::owncoll::moved::commit_asked(conn, home, name, app).map_err(|e| match e.unknown {
        true => format!("提交迁移时没有等到 {kind} 的回答，也问不出那边存没存下，表有没有改好现在不知道：先看一下那个数据库里的表。"),
        false => e.said,
    })?;
    Ok(done.into_iter().map(|c| c.name).collect())
}

/// The migrations a release puts live, applied to the system's own data in a transaction that is still open:
/// `keep` keeps them, dropping this undoes them. What a publish holds while the rest of the release is decided.
/// Where a table cannot be changed inside a transaction (MySQL) nothing is applied until `keep`.
pub struct Staged {
    app: Box<dyn Driver>,
    /// Each migration applied here, and what it did.
    pub did: Vec<Change>,
    /// The migrations `keep` applies, where none could be held open (MySQL).
    later: Vec<(String, String)>,
    /// The data as it was before, copied aside once they are kept.
    before: Option<Before>,
    /// The system's content is in this database (`owncoll::moved`).
    moved: bool,
    /// Its log's top when the migrations began, under the write lock: lines after it are the migrations' own, which
    /// choose the words of a refusal (`owncoll::moved::push_into`) and switch no check off.
    mine_after: Option<i64>,
    /// Where the system's data is, and its name: a commit whose answer is lost is asked after there (`keep`).
    home: std::path::PathBuf,
    name: String,
}

impl Staged {
    /// A release's records, for a system whose content lives in its own database: written in this transaction, so
    /// that `keep` commits them with the migrations (`owncoll::moved::push_into`).
    pub fn push(&mut self, data: &Connection, release: Option<&crate::owncoll::moved::Release>) -> Result<(), crate::owncoll::moved::NotPushed> {
        crate::owncoll::moved::push_into(data, &mut *self.app, release, self.mine_after)
    }

    /// Keeps what was applied: the tables are changed for good. Its commit is asked after as a release's without
    /// migrations when its answer is lost (`owncoll::moved::commit_asked`): `unknown` when that finds nothing out.
    pub fn keep(mut self, data: &Connection) -> Result<Vec<Change>, crate::owncoll::moved::NotPushed> {
        if !self.later.is_empty() {
            let later = std::mem::take(&mut self.later);
            let mut did = vec![];
            let until = Some(std::time::Instant::now() + MIGRATING);
            self.app.stop_at(until);
            for one in later.chunks(1) {
                match apply(&mut *self.app, one, until, self.moved) {
                    Ok(mut done) => did.append(&mut done),
                    Err(e) => {
                        let kept: Vec<&str> = did.iter().map(|c: &Change| c.name.as_str()).collect();
                        let kept = if kept.is_empty() { "前面没有做成的".to_string() } else { format!("前面的 {} 已经做了，留着", kept.join("、")) };
                        return Err(format!("系统自己的数据没能按迁移改好，什么都没有上线：{e}。{} 改表不能撤回，{kept}。", self.app.kind()).into());
                    }
                }
            }
            if let Some(first) = did.first_mut() {
                first.did.insert(0, outside_note(&*self.app));
            }
            return Ok(did);
        }
        // A server's answer, not waited for without end; a SQLite file's commit is its own disk's to finish.
        if self.app.kind() != "SQLite" {
            self.app.stop_at(Some(std::time::Instant::now() + AROUND));
        }
        let (home, name) = (self.home.clone(), self.name.clone());
        crate::owncoll::moved::commit_asked(data, &home, &name, &mut *self.app).map_err(|e| crate::owncoll::moved::NotPushed {
            said: match e.unknown {
                true => "提交迁移时没有等到系统自己的数据库回答，也问不出那边存没存下，表有没有改好现在不知道，这次发布的其余部分都没有上线：先看一下那个数据库里的表，再发布一次（已经做成的迁移不会重做）。".to_string(),
                false => format!("系统自己的数据没能按迁移改好，什么都没有上线：{}", e.said),
            },
            ..e
        })?;
        if let Some(before) = self.before.take() {
            std::thread::spawn(move || before.save());
        }
        Ok(std::mem::take(&mut self.did))
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        self.app.stop_at(Some(std::time::Instant::now() + crate::owndb::SETTLE));
        self.app.rollback();
    }
}

/// Applies to system `name`'s own data the migrations among its files (`conn`: its database; `mode`: as published,
/// or as drafted) that it has not had, and holds them in an open transaction (`Staged`): nothing is changed until
/// that is kept. `None` when there is nothing to apply. What stands in the way is added to `problems`, and then
/// nothing is held: a migration the data as it is cannot take, one already applied whose text was changed since.
/// With `keep` the caller means to keep them: the data as it was is copied aside (`backup`), and made when the
/// system had none; without, a system that has no data yet is tried in memory and nothing is left behind.
pub fn stage(conn: &Connection, home: &Path, name: &str, mode: crate::site::Mode, keep: bool, problems: &mut Vec<String>) -> Result<Option<Staged>, String> {
    stage_of(drafted(conn, mode)?, home, name, mode, keep, problems)
}

/// What `stage` reads on the harness's side, and all it reads there: the migrations among the system's files, and
/// whether its content is kept in its own database. Read apart by a caller that will not hold `conn` while the try
/// waits on a server (the review page: `foreseen_of`).
pub struct Drafted(Vec<(String, String)>, bool);

pub fn drafted(conn: &Connection, mode: crate::site::Mode) -> Result<Drafted, String> {
    let all = migrations(conn, mode)?;
    let moved = !all.is_empty() && crate::owncoll::moved::is_moved(conn)?;
    Ok(Drafted(all, moved))
}

fn stage_of(Drafted(all, moved): Drafted, home: &Path, name: &str, mode: crate::site::Mode, keep: bool, problems: &mut Vec<String>) -> Result<Option<Staged>, String> {
    if all.is_empty() {
        return Ok(None);
    }
    // Only tried (the review page, a dry run, a request to publish): every statement on the server within `AROUND`
    // of here, the migrations too. Kept: the look and the lock within it, the migrations within `MIGRATING`.
    let trying = !keep || mode == crate::site::Mode::Preview;
    let until = std::time::Instant::now() + AROUND;
    let mut app = match file(home, name) {
        Some(f) if !keep && !f.exists() => {
            let c = Connection::open_in_memory().map_err(|e| e.to_string())?;
            sqlite_record_table(&c).and_then(|()| c.confine()).map_err(|e| e.to_string())?;
            Box::new(crate::owndb::Sqlite::new(c)) as Box<dyn Driver>
        }
        _ => connect_until(home, name, Some(until))?,
    };
    app.stop_at(Some(until));
    let mut changed = vec![];
    let pending = match pending(&mut *app, all, false, &mut changed) {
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
    // MySQL changes a table outside any transaction: nothing can be tried and undone, so the release applies them
    // when it is kept, and says what each did then.
    if !app.transactional_ddl() {
        let did = pending.iter().map(|(n, _)| Change { name: n.clone(), did: vec![format!("{} 改表不能先试再撤回：发布时才做，做之前看不出它会改掉什么", app.kind())], lost: vec![], untried: true }).collect();
        // Applied at `keep`, within `MIGRATING`.
        return Ok(Some(Staged { app, did, later: pending, before: None, moved, mine_after: None, home: home.to_path_buf(), name: name.to_string() }));
    }
    // A release to be kept copies the data as it was aside: one with no room for the copy is stopped first.
    let to = match (keep, file(home, name)) {
        (true, Some(from)) if from.exists() => match copy_to(home, name, &from) {
            Ok(to) => Some((from, to)),
            Err(e) => {
                problems.push(e);
                return Ok(None);
            }
        },
        _ => None,
    };
    // The write lock from the start: whoever else writes this data waits, or is waited for, here and not half-way.
    app.begin(Begin::Write).map_err(|e| format!("系统 {name} 自己的数据正在被别的运行改着，这次没有发布：稍后再试。（{}）", e.said))?;
    let mine_after = match moved {
        true => Some(crate::owncoll::moved::logged(&mut *app)?),
        false => None,
    };
    let before = match to {
        Some((from, to)) => Before::take(home, name, moved, &from, to)?,
        None => None,
    };
    let mut staged = Staged { app, did: vec![], later: vec![], before, moved, mine_after, home: home.to_path_buf(), name: name.to_string() };
    // Only tried, they hold the live tables no longer than the wait around them. Kept, a server's within
    // `MIGRATING`; a SQLite file's as long as they take.
    let end = match (trying, staged.app.kind()) {
        (true, _) => Some(until),
        (false, "SQLite") => None,
        (false, _) => Some(std::time::Instant::now() + MIGRATING),
    };
    staged.app.stop_at(end);
    // Postgres does not undo `setval` with its transaction: a try would move the live sequence at every look at the
    // review page. Not tried then, none of them: a later one may count on it. The publish does them, as on MySQL.
    if trying && pending.iter().any(|(_, sql)| call_of(&sql.to_ascii_lowercase(), |name| name == "setval").is_some()) {
        let untried = "迁移里调用了 setval：它一执行就真的改掉线上的序列，撤回不了，所以没有先试：发布时才做，做之前看不出它会改掉什么".to_string();
        staged.did = pending.iter().map(|(n, _)| Change { name: n.clone(), did: vec![untried.clone()], lost: vec![], untried: true }).collect();
        return Ok(Some(staged));
    }
    match apply(&mut *staged.app, &pending, end, staged.moved) {
        Ok(did) => staged.did = did,
        // Only tried, and not in time (a big table, or another session holding one): said so, and nothing stopped
        // by it. The publish does them, as on MySQL.
        Err(_) if trying && std::time::Instant::now() >= until => {
            let untried = format!(
                "{} 秒里没有试完（表很大，或者有别的会话正占着要改的表），没有再等：发布时才做，最多等 {} 秒，做之前看不出它会改掉什么",
                AROUND.as_secs(),
                MIGRATING.as_secs()
            );
            staged.did = pending.iter().map(|(n, _)| Change { name: n.clone(), did: vec![untried.clone()], lost: vec![], untried: true }).collect();
            return Ok(Some(staged));
        }
        Err(e) => {
            problems.push(e);
            return Ok(None);
        }
    }
    // A database on a server is not copied, and the builder is told. A SQLite file is copied as the release is kept
    // (`Before`); one stopped anyway changes no table, and gets no copy.
    if file(home, name).is_none() {
        if let Some(first) = staged.did.first_mut() {
            first.did.insert(0, outside_note(&*staged.app));
        }
    }
    Ok(Some(staged))
}

/// What the migrations still in the drafts would do to system `name`'s own data as it is now, each in plain words
/// (`Change`): they are applied and undone again. Empty when there is none waiting. An error when the system's data
/// could not be looked at (busy, its server not answering) or a migration cannot be applied (a publish says why):
/// "they do nothing" is not "it could not be seen what they do". What was tried is said whatever else is wrong (an
/// applied migration whose text was edited).
pub fn foreseen(conn: &Connection, home: &Path, name: &str) -> Result<Vec<Change>, String> {
    foreseen_of(drafted(conn, crate::site::Mode::Preview)?, home, name)
}

/// `foreseen`, of what was read before (`drafted`, as drafted): no connection of the harness's is held while the
/// try waits on the system's own database.
pub fn foreseen_of(drafted: Drafted, home: &Path, name: &str) -> Result<Vec<Change>, String> {
    let mut problems = vec![];
    match stage_of(drafted, home, name, crate::site::Mode::Preview, false, &mut problems)? {
        Some(staged) => Ok(staged.did.clone()),
        None => problems.into_iter().next().map_or(Ok(vec![]), Err),
    }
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

/// `describe_in` on a SQLite file's connection: the back office's, a system taken out.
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

/// The tables of `app` (its own, not the migrations' record) and their columns, and which kind of database it is
/// (its migrations are written in its own SQL), for the AI and the back office. `moved`: the system's content is in
/// this database (`owncoll::moved::is_moved`).
pub fn describe_in(app: &mut dyn Driver, moved: bool) -> Result<Value, String> {
    let (mut out, mut collections) = (vec![], vec![]);
    let tables = app.tables().map_err(|e| e.said)?;
    let held = crate::owncoll::moved::collection_tables(app, &tables.iter().map(|(t, _)| t.clone()).collect::<Vec<_>>(), moved)?;
    for (t, columns) in tables.into_iter().filter(|(t, _)| t != "_collections" || held.is_empty()) {
        let rows = count(app, &t);
        // Each column's type as the database names it, and the kind of field it reads as in `forms.json`
        // (`appforms::kind_of`; `binary`: shown as its size, never changed by hand).
        let typed = app.columns(&t).map_err(|e| e.said)?;
        let types: Map<String, Value> = typed.iter().map(|c| (c.name.clone(), json!(c.kind))).collect();
        let kinds: Map<String, Value> = typed.iter().map(|c| (c.name.clone(), json!(crate::appforms::kind_of(c)))).collect();
        let mut key: Vec<&Column> = typed.iter().filter(|c| c.key > 0).collect();
        key.sort_by_key(|c| c.key);
        let key: Vec<&str> = key.iter().map(|c| c.name.as_str()).collect();
        let generated: Vec<&str> = typed.iter().filter(|c| c.generated).map(|c| c.name.as_str()).collect();
        let entry = json!({ "table": t, "columns": columns, "rows": rows, "types": types, "kinds": kinds, "key": key, "generated": generated });
        match held.contains(&t) {
            true => collections.push(entry),
            false => out.push(entry),
        }
    }
    let (applied, _) = app.run("SELECT name FROM _hc_migrations WHERE sha IS NULL OR sha <> ? ORDER BY name", &[json!(STARTED)], Want::All).map_err(|e| e.said)?;
    let applied: Vec<Value> = applied.as_array().into_iter().flatten().map(|r| r["name"].clone()).collect();
    let mut said = json!({ "database": app.kind(), "tables": out, "migrations": applied });
    if !collections.is_empty() {
        said["collections"] = json!(collections);
        said["collections_note"] = json!("collections 里的表是这个系统各个集合的线上内容（内容在系统自己的数据库里）：sql 可以读写它们的行，写了的 harness 会抄回去；表的结构只跟着集合的定义变，迁移不能改，_collections 谁都不能改。");
    }
    Ok(said)
}

/// The interface description: what the front end may call. Leaves with a system taken out.
pub const INTERFACE: &str = "_server/interface.md";

/// Whether a description names the address `path` itself: written out whole, not as the beginning of a longer one
/// (`/api/products` is not said by a line about `/api/products/:id`).
fn mentions(described: &str, path: &str) -> bool {
    described.match_indices(path).any(|(at, _)| !described[at + path.len()..].starts_with(|c: char| c.is_ascii_alphanumeric() || "/:_-.*".contains(c)))
}

/// The drafted back end of system `name` checked as a whole, writing nothing: each route reaches a function, each
/// route is described in `interface.md`, the migrations apply in order to an empty database, and each table
/// `forms.json` names is made by them. What is wrong, in plain sentences; empty when all is well. Migrations in
/// the SQL of a database on a server are not tried here: the publish tries them on the database itself.
pub fn check(conn: &Connection, sys: &crate::System) -> Result<Value, String> {
    use crate::site::Mode;
    let name = sys.name.as_str();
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
    let database = kind(name);
    if database != "SQLite" {
        let mut note = format!("这个系统的数据在 {database} 里：迁移按 {database} 的写法写，这里没有试；发布时在那个数据库上做，做不成就不发布。");
        if crate::site::file(conn, Mode::Preview, FORMS)?.is_some() {
            // The tables there now, and those the migrations make: what the forms may show once published.
            let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
            let live = (|| -> Result<Vec<String>, String> {
                let pool = sys.own_pool(conn, until)?;
                let mut app = pool.take(Some(until))?;
                app.stop_at(Some(until));
                let tables = app.tables().map(|t| t.into_iter().map(|(t, _)| t).collect()).map_err(|e| e.said);
                pool.give(app);
                tables
            })();
            match live {
                Ok(mut tables) => {
                    tables.extend(migrations(conn, Mode::Preview)?.iter().flat_map(|(_, text)| created(text)));
                    forms_made(conn, &tables, &mut problems)?;
                }
                Err(e) => note.push_str(&format!("{FORMS} 里的表没有核对：{e}")),
            }
        }
        return Ok(json!({ "ok": problems.is_empty(), "problems": problems, "routes": routes.len(), "database": database, "note": note }));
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
    forms_made(conn, &tables, &mut problems)?;
    Ok(json!({ "ok": problems.is_empty(), "problems": problems, "routes": routes.len(), "tables": tables }))
}

/// Each table the drafted `forms.json` names is one of `tables`, else it is said in `problems`.
fn forms_made(conn: &Connection, tables: &[String], problems: &mut Vec<String>) -> Result<(), String> {
    if let Some(text) = crate::site::file(conn, crate::site::Mode::Preview, FORMS)? {
        if let Ok(Value::Array(forms)) = serde_json::from_str::<Value>(&text) {
            for f in forms {
                let t = f["table"].as_str().unwrap_or_default();
                if !tables.iter().any(|x| x == t) {
                    problems.push(format!("{FORMS} 里的表“{t}”没有哪个迁移建过。"));
                }
            }
        }
    }
    Ok(())
}

/// The tables a migration makes (`CREATE TABLE [IF NOT EXISTS] name`), by name as written, without quotes.
fn created(text: &str) -> Vec<String> {
    let words: Vec<&str> = text.split(|c: char| c.is_whitespace() || c == '(').filter(|w| !w.is_empty()).collect();
    let lower: Vec<String> = words.iter().map(|w| w.to_ascii_lowercase()).collect();
    let mut out = vec![];
    for i in 0..lower.len().saturating_sub(2) {
        if lower[i] == "create" && lower[i + 1] == "table" {
            let at = if lower.get(i + 2).map(String::as_str) == Some("if") { i + 5 } else { i + 2 };
            if let Some(name) = words.get(at) {
                out.push(name.trim_matches(|c| c == '"' || c == '`').to_string());
            }
        }
    }
    out
}

/// How the back office shows the system's own tables.
pub const FORMS: &str = "_server/forms.json";

/// A run's hold on its system's own database (`sql(…)`): a connection of its own, taken at the run's first
/// statement, in a transaction of its own until the run ends (`finish`). On a server database the runs of
/// different people go on side by side, and the database's own locking decides between them.
/// A trial (`dry`) works on the drafts' version of the data (`draft`) inside a savepoint, undone with the rest. A
/// chain of trials keeps a SQLite copy for the next run (`Draft`); on a server each run of a chain starts again from
/// the live data, what the one before wrote there undone.
pub struct Own<'a> {
    sys: &'a crate::System,
    /// The function, as runs of it are told apart (`System::own_reads`).
    func: &'a str,
    dry: bool,
    lent: Option<(std::sync::Arc<crate::owndb::Pool>, Box<dyn Driver>)>,
    draft: Option<Draft>,
    /// A trial has its savepoint.
    began: bool,
    wrote: bool,
    /// It changed rows of a collection's table since `taken` last looked (`owncoll::moved::take_in`): the system's
    /// log there grew past `top` (watched once `watch_log` is called).
    ahead: bool,
    watch: bool,
    top: Option<i64>,
    /// On a server, whether a statement there that reads may write (`owncoll::moved::logged_reads`), asked with the
    /// log after its first statement that reads.
    reads_write: Option<bool>,
    /// On a server at the harness's writer, statements ran since the log there was last read: it is read once before
    /// what needs it (`look`), not after each.
    unsure: bool,
    /// Up to which number its statements were handed the record numbers set aside (`owncoll::moved::give_back`):
    /// set aside again before it commits.
    given: Option<i64>,
    /// Why what it wrote cannot be kept: the run ends as failed.
    ended: Option<String>,
    /// It read without the write lock and another run wrote before it came to write (`Ends::Stale`).
    stale: bool,
    /// The run cannot be run again if what it read changes (`stale`): its transaction takes the write lock first,
    /// whatever the function was last seen to do. So does the run done again after `stale`, which then never finds
    /// it changed again.
    lock_first: bool,
    /// Its commit's own name, in the database and in the harness's data (`Driver::ticket`, `settle`).
    id: String,
    /// Its transaction there began with the write lock taken (`Begin::Write`).
    locked: bool,
}

static FAIL_LOG_READ: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// For a test: the next read of the log there after a statement (`Own::sql`) of a run at `data` fails. Debug
/// builds only.
#[doc(hidden)]
pub fn fail_next_log_read_for_test(data: &Connection) {
    if cfg!(debug_assertions) {
        *FAIL_LOG_READ.lock().unwrap_or_else(|e| e.into_inner()) = data.path().map(str::to_string);
    }
}

fn failed_for_test(data: &Connection) -> bool {
    cfg!(debug_assertions) && FAIL_LOG_READ.lock().unwrap_or_else(|e| e.into_inner()).take_if(|at| Some(at.as_str()) == data.path()).is_some()
}

/// Why what a run wrote to its own database was not kept, when it was to be.
pub enum NotKept {
    /// The database said no (a constraint checked at the end), or said afterwards that it undid it.
    Refused(String),
    /// The connection went before the database said, and it cannot say now: what was written may have been kept.
    /// `settle` finds out later, by the ticket (`Driver::ticket`) when there is one.
    Unknown(String, Option<String>),
}

impl<'a> Own<'a> {
    /// `draft`: a chain of trials' copy, the one the run before this one wrote to. `lock_first`: the run is not run
    /// again if what it read is changed under it.
    pub fn new(sys: &'a crate::System, func: &'a str, dry: bool, draft: Option<Draft>, lock_first: bool) -> Own<'a> {
        let id = commit_name(sys.harness.get().map_or("", String::as_str));
        Own { sys, func, dry, lent: None, draft, began: false, wrote: false, ahead: false, watch: false, top: None, given: None, ended: None, stale: false, lock_first, id, locked: false, reads_write: None, unsure: false }
    }

    /// From now on the run cannot be run again (it called an outside service): what it reads next it reads with
    /// the write lock taken first. On SQLite then no other run can write between its reading and its writing.
    pub fn lock_first(&mut self) {
        self.lock_first = true;
    }

    /// Its commit's own name (`settle`): what the harness's half of the run writes down beside the rest.
    pub fn commit_id(&self) -> &str {
        &self.id
    }

    /// Before a wait the run's clock does not count (a service, the harness's writer): a transaction that has
    /// written nothing, as the database itself says (`Driver::written`), is ended and its connection given back,
    /// so no run waits for its locks meanwhile. The next `sql` begins another: what was read before the wait is
    /// not held any more, and another run may change it meanwhile. One that wrote, or that the database cannot say
    /// of, is held on: a pause never undoes a write. Whether the run still holds a transaction there.
    pub fn pause(&mut self) -> bool {
        self.look();
        let Some((_, app)) = self.lent.as_mut() else { return false };
        if self.wrote || self.ended.is_some() {
            return true;
        }
        app.stop_at(Some(std::time::Instant::now() + crate::owndb::SETTLE));
        let written = app.written();
        app.stop_at(None);
        match written {
            Some(false) => {
                let (pool, mut app) = self.lent.take().expect("lent");
                // The numbers data.db gave while it held the write lock there (`owncoll::moved::handed`) are set aside
                // before the lock goes: their records go there after the run. It wrote nothing else to commit.
                if let Some(top) = self.locked.then(|| crate::owncoll::moved::handed(&self.sys.home, &self.sys.name)).flatten() {
                    app.stop_at(Some(std::time::Instant::now() + crate::owndb::SETTLE));
                    let set = crate::owncoll::moved::level(&mut *app, top).and_then(|()| app.commit().map_err(|e| e.said));
                    app.stop_at(None);
                    if let Err(e) = set {
                        self.ended = Some(format!("这次运行的记录编号没能在系统自己的数据库里留出来（{e}），这次运行的改动全部撤回了：请再试一次。"));
                    }
                }
                pool.give(app);
                (self.top, self.given, self.locked) = (None, None, false);
                crate::owncoll::moved::own_committed(&self.sys.home, &self.sys.name);
                false
            }
            Some(true) => {
                self.wrote = true;
                true
            }
            None => true,
        }
    }

    /// It wrote to its own database.
    pub fn wrote(&mut self) -> bool {
        self.look();
        self.wrote
    }

    /// Its transaction there takes the write lock first (`lock_first`): it is not run again.
    pub fn locks_first(&self) -> bool {
        self.lock_first
    }

    /// The system's content is in this database (`owncoll::moved`): from now on its statements are watched for the
    /// lines they add to the log there (`ahead`). Not a trial's.
    pub fn watch_log(&mut self) {
        self.watch = !self.dry;
    }

    /// It changed rows of a collection's table there that data.db has not taken in (`watch_log`, `taken`).
    pub fn ahead(&mut self) -> bool {
        self.look();
        self.ahead
    }

    /// The log there read for the statements since it was last read at the harness's writer (`unsure`): what it
    /// grew by is the run's (the run's transaction sees no other program's lines: Postgres's snapshot, MySQL's
    /// locking reads), and it wrote. One that cannot be read counts as grown, the top kept.
    fn look(&mut self) {
        if !std::mem::take(&mut self.unsure) {
            return;
        }
        let (Some(was), Some((_, app))) = (self.top, self.lent.as_mut()) else { return };
        app.stop_at(Some(std::time::Instant::now() + crate::owndb::SETTLE));
        let now = crate::owncoll::moved::logged(&mut **app);
        app.stop_at(None);
        let grew = match now {
            Ok(now) => {
                self.top = Some(now.max(was));
                now > was
            }
            Err(_) => true,
        };
        (self.ahead, self.wrote) = (self.ahead || grew, self.wrote || grew);
    }

    /// The connection it changed a collection's rows on since this was last asked, its transaction open: for
    /// data.db to take them in (`owncoll::moved::take_in`).
    pub fn taken(&mut self) -> Option<&mut (dyn Driver + 'static)> {
        self.look();
        match std::mem::take(&mut self.ahead) {
            true => self.open(),
            false => None,
        }
    }

    /// The connection it wrote on, its transaction open (with the write lock): for data.db's records to go there in
    /// it, and its rows to come in, before it commits (`owncoll::moved::take_in`).
    pub fn writing(&mut self) -> Option<&mut (dyn Driver + 'static)> {
        self.look();
        self.ahead = false;
        match self.wrote {
            true => self.open(),
            false => None,
        }
    }

    fn open(&mut self) -> Option<&mut (dyn Driver + 'static)> {
        if self.dry || self.ended.is_some() {
            return None;
        }
        let (_, app) = self.lent.as_mut()?;
        match app.in_transaction() {
            true => Some(&mut **app),
            false => None,
        }
    }

    /// It is to be run again from the start, with the write lock taken first: nothing it did can be kept.
    pub fn stale(&self) -> bool {
        self.stale
    }

    /// Why the run cannot keep what it wrote, when it cannot.
    pub fn ended(&self) -> Option<&str> {
        self.ended.as_deref()
    }

    /// A trial that used its system's own database on a server: there what it wrote is not seen by the next
    /// trial of a chain (`finish`).
    pub fn tried_on_server(&self) -> bool {
        self.draft.as_ref().is_some_and(|d| d.file.is_none())
    }

    /// The connection the run's statements go to, its transaction begun; `data`: the system's own database
    /// (where the migrations are), as the run reads it.
    fn conn(&mut self, data: &Connection, deadline: std::time::Instant) -> Result<&mut dyn Driver, Fail> {
        if self.dry {
            if self.draft.is_none() {
                self.draft = Some(draft(&self.sys.home, &self.sys.name, data).map_err(Fail::run)?);
            }
            let app = self.draft.as_mut().expect("just made").conn();
            if !self.began {
                app.stop_at(Some(deadline));
                app.batch("SAVEPOINT hc_run").map_err(|e| Fail::run(e.said))?;
                self.began = true;
            }
            return Ok(app);
        }
        if self.lent.is_none() {
            let pool = self.sys.own_pool(data, deadline).map_err(Fail::run)?;
            let (mut app, idle) = pool.take_idle(Some(deadline)).map_err(Fail::run)?;
            // Waiting for the write lock is on the run's clock.
            app.stop_at(Some(deadline));
            let how = if self.lock_first || !self.sys.own_reads(self.func) { Begin::Write } else { Begin::Read };
            let mut began = app.begin(how);
            // A connection the server dropped while it was idle (a restart) fails at once: a new one is tried,
            // while the run has time.
            if began.is_err() && idle && app.in_transaction() && std::time::Instant::now() < deadline {
                pool.give(app);
                app = pool.renew(Some(deadline)).map_err(Fail::run)?;
                app.stop_at(Some(deadline));
                began = app.begin(how);
            }
            if let Err(e) = began {
                pool.give(app);
                return Err(e);
            }
            self.locked = how == Begin::Write;
            self.lent = Some((pool, app));
        }
        Ok(&mut *self.lent.as_mut().expect("just taken").1)
    }

    /// One `sql(…)` of the script's: `args` as the script sent them (the statement, its values, what it wants back),
    /// stopped at `deadline`.
    pub fn sql(&mut self, data: &Connection, args: &str, deadline: std::time::Instant) -> Result<Value, String> {
        if let Some(e) = &self.ended {
            return Err(e.clone());
        }
        let a: Value = serde_json::from_str(args).map_err(|e| e.to_string())?;
        let (text, want) = (a[0].as_str().unwrap_or_default(), a[2].as_str().unwrap_or("all"));
        let (watch, top, mut reads_write, mut unsure) = (self.watch, self.top, self.reads_write, self.unsure);
        // The log's top before its first statement, and after each that wrote, or on a server after each that reads
        // too while the database has a function that may write (one that reads may call it); one that cannot be read
        // counts as grown, the top kept as it was, so data.db looks there itself (`taken`), and again after the next.
        // On a server at the harness's writer, read once before what needs it instead (`look`): the next `db` call,
        // a pause, the end of the run.
        let (out, open, top, grew, given) = match self.conn(data, deadline) {
            Err(e) => (Err(e), true, top, false, None),
            Ok(app) => {
                app.stop_at(Some(deadline));
                let top = match (watch, top) {
                    (true, None) => Some(crate::owncoll::moved::logged(app).unwrap_or(-1)),
                    _ => top,
                };
                // At the harness's writer, a statement that writes there finds the record numbers set aside given
                // back first (`owncoll::moved::give_back`): what it adds is numbered as with none set aside.
                let given = match watch && !data.read_only() && app.writes(text) {
                    true => crate::owncoll::moved::give_back(data, app),
                    false => Ok(None),
                };
                let (out, given) = match given {
                    Err(e) => (Err(e), None),
                    Ok(given) if want == "many" => (many(app, text, &a[1]), given),
                    Ok(given) => (sql(app, text, &a[1], Want::parse(want)), given),
                };
                let now = match (&out, top) {
                    (Ok(_), Some(_)) if failed_for_test(data) => Some(Err("for a test".to_string())),
                    (Ok(_), Some(_)) if app.kind() != "SQLite" && !data.read_only() => {
                        unsure = true;
                        None
                    }
                    (Ok((_, true)), Some(_)) => Some(crate::owncoll::moved::logged(app)),
                    (Ok((_, false)), Some(_)) if app.kind() != "SQLite" && reads_write != Some(false) => Some(match reads_write {
                        Some(_) => crate::owncoll::moved::logged(app),
                        None => crate::owncoll::moved::logged_reads(app).map(|(n, reads)| {
                            reads_write = Some(reads);
                            n
                        }),
                    }),
                    _ => None,
                };
                app.stop_at(None);
                let (top, grew) = match (now, top) {
                    (Some(Ok(now)), Some(was)) => (Some(now.max(was)), now > was),
                    (Some(Err(_)), was) => (was, true),
                    (_, was) => (was, false),
                };
                (out, app.in_transaction(), top, grew, given)
            }
        };
        // A statement after which the log grew wrote, whatever the driver said of it (`SELECT bump()` on a server):
        // the run's commit takes it in too (`writing`). On a server the run's transaction sees no other program's
        // lines meanwhile (Postgres's snapshot; MySQL's locking reads).
        (self.top, self.ahead, self.given, self.wrote, self.reads_write, self.unsure) = (top, self.ahead || grew, self.given.max(given), self.wrote || grew, reads_write, unsure);
        let out = match out {
            Ok((v, wrote)) => {
                self.wrote |= wrote;
                Ok(v)
            }
            Err(Fail { said, ends: Ends::Statement }) => Err(said),
            Err(Fail { said, ends }) => {
                self.stale |= ends == Ends::Stale;
                self.ended = Some(said.clone());
                Err(said)
            }
        };
        // The run's transaction is the run's: a statement that ended it (`INSERT OR ROLLBACK` on a conflict) ends
        // the run, and nothing after it is written on its own.
        if !open && self.ended.is_none() {
            let ended = "这次运行的数据改动被一条语句整个撤回了（比如 OR ROLLBACK），这次运行不再写任何东西。".to_string();
            self.ended = Some(ended.clone());
            return Err(ended);
        }
        out
    }

    /// Ends the run's hold: what it wrote kept (`keep`, unless it cannot be: `ended`) or undone, the connection
    /// given back. Whether something was kept; and a trial's version of the data, for the next run of a chain.
    /// `run`: which run, when it has the harness's data to keep too (`settle`).
    pub fn finish(mut self, keep: bool, run: Option<&str>) -> (Result<bool, NotKept>, Option<Draft>) {
        self.look();
        let keep = keep && self.ended.is_none();
        if let Some(mut d) = self.draft.take() {
            let mut done = Ok(false);
            if std::mem::take(&mut self.began) {
                let app = d.conn();
                // On a server the live database: not waited for without end.
                app.stop_at(Some(std::time::Instant::now() + crate::owndb::SETTLE));
                let ended = if keep { app.batch("RELEASE SAVEPOINT hc_run") } else { app.batch("ROLLBACK TO SAVEPOINT hc_run").and_then(|()| app.batch("RELEASE SAVEPOINT hc_run")) };
                app.stop_at(None);
                done = ended.map(|()| false).map_err(|e| NotKept::Refused(e.said));
            }
            // A server's draft is the live database: its locks are not held on into the next run of a chain.
            return (done, d.file.is_some().then_some(d));
        }
        let Some((pool, mut app)) = self.lent.take() else { return (Ok(false), None) };
        // Not waited for past `SETTLE`.
        app.stop_at(Some(std::time::Instant::now() + crate::owndb::SETTLE));
        // Holding the write lock there, it is the one to set aside the numbers data.db gave meanwhile past those set
        // aside (`owncoll::moved::handed`): their records go there after its commit.
        // Not kept, it leaves them for the next holder that is (another run's may be among them).
        let handed = (keep && (self.locked || self.wrote)).then(|| crate::owncoll::moved::handed(&self.sys.home, &self.sys.name)).flatten();
        let done = if !keep {
            Ok(false)
        } else if let Err(e) = self.given.max(handed).map_or(Ok(()), |mark| crate::owncoll::moved::level(&mut *app, mark)) {
            // The record numbers its statements were handed set aside again, pass or no pass: else another
            // program's next row there takes the number data.db gives next.
            Err(NotKept::Refused(e))
        } else {
            // Whether it wrote, as the database says: a statement may write where it seems only to read (a function
            // called in a query). One that wrote has a ticket, to ask after its commit by should it get no answer.
            // A kept run commits whatever it says: a commit does more than keep writes (Postgres sends `NOTIFY`).
            let wrote = app.written();
            self.wrote |= wrote == Some(true);
            let ticket = if wrote == Some(false) { None } else { app.ticket(&self.id, run) };
            match app.commit() {
                Ok(()) => Ok(wrote != Some(false)),
                // The database answered, or the commit was never sent: nothing was kept.
                Err(e) if e.ends != Ends::Unknown => Err(NotKept::Refused(e.said)),
                // Sent, its answer lost: one that wrote nothing has nothing to lose either way.
                Err(_) if wrote == Some(false) => Ok(false),
                Err(e) => match ticket.as_deref().and_then(|t| asked(&pool, t)) {
                    Some(true) => Ok(true),
                    Some(false) => Err(NotKept::Refused(e.said)),
                    None => Err(NotKept::Unknown(e.said, ticket)),
                },
            }
        };
        if keep && done.is_ok() {
            crate::owncoll::moved::own_committed(&self.sys.home, &self.sys.name);
        }
        self.sys.own_learn(self.func, self.wrote || self.stale);
        pool.give(app);
        (done, None)
    }
}

/// A new name for a commit in a system's own database (`Driver::ticket`), begun with the environment's name
/// `harness`: another environment's look leaves it alone (`settle`). Thirty-two characters, as MySQL's table has held
/// since before names (`VARCHAR(32)`): eight, a dot, 92 random bits.
pub(crate) fn commit_name(harness: &str) -> String {
    match harness.is_empty() {
        false => format!("{harness}.{:023x}", rand::random::<u128>() >> 36),
        true => format!("{:032x}", rand::random::<u128>()),
    }
}

/// Each environment's own name (`App::harness_id`) by its data folder: for a write that has only data.db in hand
/// (`owncoll::moved::push`). Several environments may run in one process (the tests).
static NAMES: std::sync::Mutex<std::collections::BTreeMap<std::path::PathBuf, String>> = std::sync::Mutex::new(std::collections::BTreeMap::new());

/// The environment whose data folder is `home` is named `harness` (`App::new`).
pub(crate) fn named(home: &Path, harness: &str) {
    NAMES.lock().unwrap_or_else(|e| e.into_inner()).insert(home.to_path_buf(), harness.to_string());
}

/// The name of the environment whose data folder is `home`; empty when none said.
pub(crate) fn name_of(home: &Path) -> String {
    NAMES.lock().unwrap_or_else(|e| e.into_inner()).get(home).cloned().unwrap_or_default()
}

/// Whether the transaction `ticket` names was kept, asked on a new connection (`Driver::committed`) until the
/// database can say, for `SETTLE` at most: after a commit that got no answer.
pub(crate) fn asked(pool: &crate::owndb::Pool, ticket: &str) -> Option<bool> {
    let until = std::time::Instant::now() + crate::owndb::SETTLE;
    // The connection that went likely went with the others idle beside it (a restart): a new one.
    let mut c = pool.renew(Some(until)).ok()?;
    let said = asked_on(&mut *c, ticket, until);
    pool.give(c);
    said
}

/// `asked`, on connection `c`, until `until`.
pub(crate) fn asked_on(c: &mut dyn Driver, ticket: &str, until: std::time::Instant) -> Option<bool> {
    c.stop_at(Some(until));
    let mut said = c.committed(ticket);
    while said.is_none() && std::time::Instant::now() < until {
        std::thread::sleep(std::time::Duration::from_millis(100));
        said = c.committed(ticket);
    }
    said
}

/// Finds out what became of the runs whose own database's commit got no answer (`NotKept::Unknown`), and finds the
/// runs whose own database kept what they wrote while the harness's half of them was not kept: the harness stopped
/// between the two commits, or its own commit failed after the database's. Each is said once (`noted`), and kept
/// for a person to see; then the rows of those commits are forgotten, here and there. How many runs were newly found
/// kept by their own database alone, and whether anything was left for the next look (its time ran out, a ticket had no
/// answer yet). The server does this (`System::settle_when_due`). Not for a SQLite file: its commit gets an answer,
/// and the window a stop of the harness between the two commits leaves on it is not looked for (the README says so).
/// A run is said not to be known when it has been asked after for over an hour and the looks have had no answer
/// for an hour (`System::unanswered`): a database that never comes back, or is no longer the system's, ends there
/// too, and one look that lost its connection ends nothing.
pub fn settle(sys: &crate::System) -> Result<(usize, bool), String> {
    if kind(&sys.name) == "SQLite" {
        // Runs still asked after from when the system's database was a server's: no ticket can be asked of a file.
        let asking = unasked(sys);
        // Rows a server of 0.6 in development noted for SQLite too, where nothing reads them: taken away, a hundred
        // thousand at a look, the next a minute later while any are left.
        let gone = sys.conn().execute("DELETE FROM own_commits WHERE rowid IN (SELECT rowid FROM own_commits LIMIT 100000)", []).map_err(|e| e.to_string())?;
        return Ok((0, gone == 100_000 || asking));
    }
    let until = std::time::Instant::now() + crate::owndb::SETTLE;
    let mut app = match connect_until(&sys.home, &sys.name, Some(until)) {
        Ok(app) => app,
        Err(e) => {
            unasked(sys);
            return Err(e);
        }
    };
    app.stop_at(Some(until));
    // First the commits that got no answer, asked after by their tickets, and before `unsettled`: on MySQL it takes
    // away the rows those tickets are, and one asked after then would be said undone. While one has no answer the
    // rest waits for the next look; after an hour of looks without one it is said not to be known. Read on a
    // reader, and asked with no lock held here: the system's writes do not wait for the database.
    let asking: Vec<(String, String, bool)> = {
        let conn = sys.read();
        let fail = |e: crate::db::Error| e.to_string();
        let mut st = conn.prepare("SELECT id, ticket, at < datetime('now', '-1 hour') FROM runs_to_check WHERE state = 'asking' ORDER BY at LIMIT 1000").map_err(fail)?;
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(fail)?.collect::<Result<_, _>>().map_err(fail)?
    };
    // A full thousand: more may wait unasked, whose rows the sweep below would take. Not swept by this look.
    let (mut found, mut waiting) = (0, asking.len() == 1000);
    // Whether an ask in the look's time got no answer, and whether one came past it.
    let (mut silent, mut late) = (false, false);
    for (id, ticket, old) in asking {
        let state = match app.committed(&ticket) {
            Some(true) => "kept",
            Some(false) => "undone",
            // Past the look's own time every ask answers nothing at once: not a reason to give up on the run, and
            // no sign of the database.
            None if std::time::Instant::now() >= until => {
                (waiting, late) = (true, true);
                continue;
            }
            None => {
                silent = true;
                if !(an_hour_unanswered(sys) && old) {
                    waiting = true;
                    continue;
                }
                "unknown"
            }
        };
        found += usize::from(noted(&sys.conn(), &sys.name, &id, state, None) == Ok(true) && state == "kept");
    }
    if !silent && !late {
        *sys.unanswered.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
    if waiting {
        return Ok((found, true));
    }
    // A thousand at a time, the oldest first, while the time lasts.
    loop {
        let rows = app.unsettled(sys.harness.get().map_or("", String::as_str)).map_err(|e| e.said)?;
        if rows.is_empty() {
            return Ok((found, false));
        }
        let mut ids: Vec<Value> = rows.iter().map(|r| r["id"].clone()).collect();
        // A run found that could not be written down here keeps its row there: it is all there is of it, and the
        // next look finds it again.
        let mut unsaid = vec![];
        {
            let conn = sys.conn();
            for r in rows.iter().filter(|r| r["run"].is_string()) {
                let id = r["id"].as_str().unwrap_or_default();
                let here = conn.query_row("SELECT count(*) FROM own_commits WHERE id = ?1", [id], |r| r.get::<_, i64>(0));
                if here.map_or(true, |n| n > 0) {
                    continue;
                }
                let at = r["at"].as_str().unwrap_or_default();
                match noted(&conn, &sys.name, id, "kept", Some((at.trim_end_matches(" UTC"), r["run"].as_str().unwrap_or_default()))) {
                    Ok(new) => found += usize::from(new),
                    Err(()) => unsaid.push(r["id"].clone()),
                }
            }
        }
        ids.retain(|id| !unsaid.contains(id));
        if ids.is_empty() {
            return Ok((found, true));
        }
        let marks = vec!["?"; ids.len()].join(", ");
        app.run(&format!("DELETE FROM _hc_commits WHERE id IN ({marks})"), &ids, Want::Run).map_err(|e| e.said)?;
        let ids: Vec<String> = ids.iter().filter_map(|v| v.as_str().map(String::from)).collect();
        let _ = sys.conn().execute(&format!("DELETE FROM own_commits WHERE id IN ({marks}) OR at < datetime('now', '-7 days')"), crate::db::params_from_iter(ids));
        if !unsaid.is_empty() || (rows.len() == 1000 && std::time::Instant::now() >= until) {
            return Ok((found, true));
        }
        if rows.len() < 1000 {
            return Ok((found, false));
        }
    }
}

/// Notes that a look got no answer from the system's own database, and whether its looks have had none for an hour.
fn an_hour_unanswered(sys: &crate::System) -> bool {
    let mut since = sys.unanswered.lock().unwrap_or_else(|e| e.into_inner());
    since.get_or_insert_with(std::time::SystemTime::now).elapsed().is_ok_and(|d| d >= std::time::Duration::from_secs(3600))
}

/// A look that could ask nothing (no connection to the system's own database, or the database is a SQLite file
/// now): the runs asked after for over an hour are said not to be known once the looks have had no answer for an
/// hour. Whether any is still asked after.
fn unasked(sys: &crate::System) -> bool {
    let conn = sys.conn();
    let asking: Vec<(String, bool)> = conn
        .prepare("SELECT id, at < datetime('now', '-1 hour') FROM runs_to_check WHERE state = 'asking' ORDER BY at LIMIT 1000")
        .and_then(|mut st| st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect())
        .unwrap_or_default();
    if asking.is_empty() {
        return false;
    }
    let given_up = an_hour_unanswered(sys);
    let mut left = asking.len() == 1000;
    for (id, old) in asking {
        left |= !(given_up && old && noted(&conn, &sys.name, &id, "unknown", None).is_ok());
    }
    left
}

/// What became of run `id`, said once: kept in `runs_to_check` until a person has seen it on the operations page
/// (the function log keeps only its newest rows), and written to the server's log and the function log when it is
/// new there. `state`: `kept` (its own database kept what it wrote; what it wrote to the harness's, if anything, was
/// not), `undone` (nothing of it was kept) or `unknown` (it could not be found out). `found`: a run found by its
/// row in `_hc_commits` (`at`, and `run` as method and path), which may have no row here yet. Whether it was new;
/// an error when it could not be written down.
fn noted(conn: &crate::db::Connection, system: &str, id: &str, state: &str, found: Option<(&str, &str)>) -> Result<bool, ()> {
    use crate::db::OptionalExtension;
    // One commit: the row and its line in the function log, or neither, and the next look says it.
    let whole = conn.savepoint("hc_noted").map_err(drop)?;
    let changed = match found {
        None => conn.query_row("UPDATE runs_to_check SET state = ?2, ticket = NULL WHERE id = ?1 AND state = 'asking' RETURNING at, method, path", [id, state], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))),
        Some((at, run)) => {
            let (method, path) = run.split_once(' ').unwrap_or(("", run));
            conn.query_row(
                "INSERT INTO runs_to_check(id, at, method, path, state) VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT(id) DO UPDATE SET state = ?5, ticket = NULL WHERE state <> ?5 RETURNING at, method, path",
                crate::db::params![id, at, method, path, state],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)),
            )
        }
    };
    let Some((at, method, path)) = changed.optional().map_err(drop)? else { return Ok(false) };
    let (log, said) = match state {
        "kept" => ("kept what it wrote to its own database, and not what it wrote to the harness's, if anything", format!("{at} 的这次运行写进系统自己数据库的改动存下了；写进 harness 的改动（记录、会员、通知等，如果有）没有存下。请对照系统自己的数据看要不要补上。")),
        "undone" => ("had its commit lost, and its own database did not keep it: nothing of it was kept", format!("{at} 的这次运行提交时没有得到回答；后来问清楚了，系统自己的数据库没有存下，这次运行什么都没有留下。")),
        _ => ("had its commit lost, and whether its own database kept it could not be found out", format!("{at} 的这次运行提交时没有得到回答，一个小时里也没能问清楚系统自己的数据库有没有存下：请对照系统自己的数据看一下。")),
    };
    let logged = conn.execute("INSERT INTO fn_log(path, method, status, ms, error, logs) VALUES (?1, ?2, 500, 0, ?3, '[]')", [path.as_str(), method.as_str(), said.as_str()]);
    if logged.is_err() || whole.release().is_err() {
        return Err(());
    }
    eprintln!("system {system}: the run {method} {path} of {at} UTC {log}");
    Ok(true)
}

impl Drop for Own<'_> {
    /// A hold not ended by `finish` keeps nothing, and gives its connection back.
    fn drop(&mut self) {
        if let Some((pool, app)) = self.lent.take() {
            pool.give(app);
        }
    }
}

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
        assert!(allowed("DELETE FROM \"_hc_history\"").is_err());
        // E16: settings that would stay on the connection, and sql given as text.
        assert!(allowed("select set_config('search_path', 'x', false)").is_err());
        assert!(allowed("select query_to_xml('select 1', true, false, '')").is_err());
        assert!(allowed("select * from ts_stat('select 1')").is_err());
        // F4: calls, not letters inside a name.
        for named in ["select * from asset_config", "select * from tickets_status where id = 1", "select data_to_xml_done from t", "select reset_config(1)"] {
            assert!(allowed(named).is_ok(), "{named}");
        }
        for call in [
            "select pg_catalog.set_config ('a', 'b', false)",
            "select \"set_config\"('a', 'b', false)",
            "select table_to_xmlschema('t', true, false, '')",
            "select * from pg_catalog.ts_stat ('select 1')",
            "select set_config/**/('a', 'b', false)",
            "select set_config -- x\n('a', 'b', false)",
            "select query_to_xml /* x */ ('select 1', true, false, '')",
        ] {
            assert!(allowed(call).is_err(), "{call}");
        }
        assert!(allowed("select my_hc_count from t").is_ok());
        assert!(allowed(r#"SELECT * FROM U&"\005Fhc_commits""#).is_err());
        assert!(allowed(r#"delete from u&"\005fhc_history""#).is_err());
        assert!(names_harness(r#"(SELECT count(*) FROM U&"\005Fhc_commits")"#) && names_harness("(select 1 from _hc_history)"));
        assert!(!names_harness("round(price * 0.9, 2)"));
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
        let dir = crate::scratch::root().join(format!("hc-appdata-{}", std::process::id()));
        let raw = open(&dir, "s").unwrap();
        raw.execute_batch("CREATE TABLE p(id INTEGER PRIMARY KEY, name TEXT, price REAL)").unwrap();
        let mut app = crate::owndb::Sqlite::new(raw);
        let app: &mut dyn Driver = &mut app;
        let (made, wrote) = sql(app, "INSERT INTO p(name, price) VALUES (?, ?)", &json!(["鼓", 12.5]), Want::Run).unwrap();
        assert_eq!((made["changes"].as_i64(), wrote), (Some(1), true));
        let (all, wrote) = sql(app, "SELECT * FROM p", &Value::Null, Want::All).unwrap();
        assert_eq!((all[0]["name"].as_str(), wrote), (Some("鼓"), false));
        let one = sql(app, "SELECT name FROM p WHERE id = ?", &json!([made["last_id"]]), Want::One).unwrap().0;
        assert_eq!(one["name"], "鼓");
        assert_eq!(sql(app, "SELECT * FROM p WHERE id = 99", &Value::Null, Want::One).unwrap().0, Value::Null);
        // Many rows in one call, the statement read once.
        let (done, _) = many(app, "INSERT INTO p(name, price) VALUES (?, ?)", &json!([["a", 1], ["b", 2.5], ["c", null]])).unwrap();
        assert_eq!(done["changes"], 3);
        assert!(many(app, "INSERT INTO p(name) VALUES (?)", &json!([["ok"], "not a row"])).unwrap_err().said.starts_with("第 2 行"));
        // All or none: a row the table refuses undoes the rows before it.
        assert!(many(app, "INSERT INTO p(id, name) VALUES (?, ?)", &json!([[100, "x"], [1, "taken"]])).is_err());
        assert_eq!(sql(app, "SELECT count(*) AS n FROM p WHERE id = 100", &Value::Null, Want::One).unwrap().0["n"], 0);
        // A read is a read, whatever the statement looks like.
        assert!(read(app, "WITH x AS (SELECT 1) DELETE FROM p", &Value::Null).is_err());
        assert_eq!(read(app, "SELECT count(*) AS n FROM p", &Value::Null).unwrap()[0]["n"], 4, "nothing of a refused sql.many is kept");
        assert!(sql(app, "INSERT INTO p(name) VALUES ('ok')", &Value::Null, Want::Run).is_ok(), "the connection writes again after a read");
        let _ = std::fs::remove_dir_all(&dir);
        let raw = open(&dir, "s").unwrap();
        // Nothing reaches another file, whatever path the SQL takes: not even through a batch, as a migration runs.
        let other = dir.join("other.db");
        assert!(raw.execute_batch(&format!("ATTACH '{}' AS o", other.display())).is_err());
        assert!(raw.execute_batch("PRAGMA writable_schema = 1").is_err());
        assert!(!other.exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_run_that_read_without_the_lock_finds_out_when_it_comes_to_write_after_another() {
        // SQLite refuses at once to let a transaction that read write after another wrote: the run must start over.
        let dir = crate::scratch::root().join(format!("hc-appdata-stale-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let setup = open(&dir, "s").unwrap();
        setup.execute_batch("CREATE TABLE c(n INTEGER); INSERT INTO c VALUES (0);").unwrap();
        let (mut a, mut b) = (crate::owndb::Sqlite::new(open(&dir, "s").unwrap()), crate::owndb::Sqlite::new(open(&dir, "s").unwrap()));
        a.stop_at(Some(std::time::Instant::now() + std::time::Duration::from_secs(2)));
        a.begin(Begin::Read).unwrap();
        assert_eq!(a.run("SELECT n FROM c", &[], Want::All).unwrap().0[0]["n"], 0);
        b.begin(Begin::Write).unwrap();
        b.run("UPDATE c SET n = n + 1", &[], Want::Run).unwrap();
        b.commit().unwrap();
        let started = std::time::Instant::now();
        let e = a.run("UPDATE c SET n = 5", &[], Want::Run).unwrap_err();
        assert_eq!(e.ends, Ends::Stale, "{e:?}");
        assert!(started.elapsed() < std::time::Duration::from_millis(500), "refused without waiting");
        a.rollback();
        // Begun with the write lock, a run waits its turn instead, and never reads something old.
        a.begin(Begin::Write).unwrap();
        a.run("UPDATE c SET n = n + 1", &[], Want::Run).unwrap();
        a.commit().unwrap();
        assert_eq!(setup.query_row("SELECT n FROM c", [], |r| r.get::<_, i64>(0)).unwrap(), 2);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_copy_before_migrations_on_a_file_not_in_wal_does_not_stop_their_commit() {
        let home = crate::scratch::root().join(format!("hc-appdata-nowal-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let file = path(&home, "nowal");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let w = rusqlite::Connection::open(&file).unwrap();
        w.execute_batch("PRAGMA journal_mode = DELETE; CREATE TABLE t(a); INSERT INTO t VALUES (1);").unwrap();
        let to = home.join("before.db");
        let held = Before::take(&home, "nowal", false, &file, to.clone()).unwrap();
        // The migrations' commit, while the copy's read would be held.
        w.execute_batch("PRAGMA busy_timeout = 200; BEGIN IMMEDIATE; INSERT INTO t VALUES (2); COMMIT;").unwrap();
        drop(held);
        let copy = rusqlite::Connection::open(&to).unwrap();
        assert_eq!(copy.query_row("SELECT count(*) FROM t", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn the_read_a_copy_before_migrations_is_made_from_holds_up_no_write() {
        let home = crate::scratch::root().join(format!("hc-appdata-held-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let file = path(&home, "held");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let w = rusqlite::Connection::open(&file).unwrap();
        w.execute_batch("PRAGMA journal_mode = WAL; CREATE TABLE t(a); INSERT INTO t VALUES (1);").unwrap();
        let to = home.join("before.db");
        let held = Before::take(&home, "held", false, &file, to.clone()).unwrap().expect("held");
        // Held for as long as the test likes, as while the copy is made: a write goes through without waiting.
        w.execute_batch("PRAGMA busy_timeout = 0; BEGIN IMMEDIATE; INSERT INTO t VALUES (2); COMMIT;").unwrap();
        held.save();
        let copy = rusqlite::Connection::open(&to).unwrap();
        assert_eq!(copy.query_row("SELECT count(*) FROM t", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn the_copy_before_migrations_has_its_name_before_the_tables_change() {
        let home = crate::scratch::root().join(format!("hc-appdata-part-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let file = path(&home, "parted");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let w = rusqlite::Connection::open(&file).unwrap();
        w.execute_batch("PRAGMA journal_mode = WAL; CREATE TABLE t(a);").unwrap();
        let to = home.join("before.db");
        let part = home.join("before.db.part");
        // A stop from here until the copy is whole leaves this for the next start to find.
        let held = Before::take(&home, "parted", false, &file, to.clone()).unwrap().expect("held");
        assert!(part.exists());
        drop(held);
        assert!(!part.exists() && !to.exists(), "a publish not kept leaves nothing");
        Before::take(&home, "parted", false, &file, to.clone()).unwrap().expect("held").save();
        assert!(!part.exists() && to.exists());
        let _ = std::fs::remove_dir_all(home);
    }
}
