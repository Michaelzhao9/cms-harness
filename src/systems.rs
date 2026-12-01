//! Systems: what the harness holds. A system is one body of data with its back end, in a database of its own; the
//! harness keeps a small ledger of its own beside them (`App::ledger`). Here is one system as the server holds it:
//! its writer and readers, and what the server keeps in memory about that one database.

use crate::db::{self, Connection, Engine};
use crate::{cache, func, search, App};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

mod moving;
pub use moving::move_end;

/// One database as the server holds it, and the state that belongs to that database and to no other.
pub struct System {
    /// What the system is called: `site` for the one an environment has from the start.
    pub name: String,
    /// The folder its files are under.
    pub dir: PathBuf,
    /// The environment's data folder, where the server's own key is (`services`).
    pub home: PathBuf,
    /// Connections of their own for requests that only read (`read`). Before the writer here, so that they close
    /// before it when the server stops: the last connection to close a SQLite file folds the log into it and
    /// removes the log, and a reader cannot.
    readers: Readers,
    /// The one connection that writes: whatever may write takes its turn on it (`conn`).
    // ponytail: one writer behind a lock, so writes (function runs among them) queue. Postgres could take several
    // writers at once if write throughput matters.
    conn: Mutex<Connection>,
    /// Rendered live pages, kept until something they read is published again. Its count of writes is also what
    /// the server's short-lived readings of this database go by (`cache::Recent`).
    pub cache: cache::Cache,
    /// Where the change feed is, as last read: what every open stream asks before it looks for itself (`api`).
    pub feed_at: cache::Recent<i64>,
    /// Its live 端, as last read: what the front door asks of every system for every request (`ends::find`).
    pub ends: cache::Recent<Vec<crate::ends::End>>,
    /// The functions (by address) whose last run wrote: they go straight to the writer. The rest start on a reader.
    pub fn_writes: Mutex<std::collections::HashSet<String>>,
    /// The client addresses with a function run at the writer, or waiting for their turn at one (`web::func`).
    pub fn_turns: Mutex<std::collections::HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// How many function runs wait for an outside service now (`func::OnReader`).
    pub service_waits: AtomicUsize,
    /// The site is in several languages, as the last page drawn found it: a kept page then depends on the
    /// languages a browser asks for (`pages::vary`).
    pub many_langs: AtomicBool,
    /// Its own data (`appdata`): opened the first time something asks for it.
    // ponytail: one connection behind a lock for the system's own data, reads included; give it readers like the
    // system's database when its back end reads a lot at once.
    app: Mutex<Option<Connection>>,
}

impl System {
    /// Its own data (`appdata`), opened (and made) on first use, with every published migration it has not had yet
    /// applied first (`conn`: this system's own database, where the migrations are files). Held for as long as the
    /// guard lives: one at a time.
    // ponytail: migrations are applied when the data is next used after a publish, not at the publish itself, so a
    // migration that fails says so then (all of them undone); try them on a copy at publish when that matters.
    pub fn app(&self, conn: &Connection) -> Result<std::sync::MutexGuard<'_, Option<Connection>>, String> {
        let mut held = self.app.lock().unwrap_or_else(|e| e.into_inner());
        if held.is_none() {
            *held = Some(crate::appdata::open(&self.home, &self.name)?);
        }
        if let Some(app) = held.as_ref() {
            // Data it already holds is copied aside before its tables change.
            let backup = || {
                if !crate::appdata::has_tables(&self.home, &self.name)? {
                    return Ok(());
                }
                let stamp: String = app.query_row("SELECT strftime('%Y%m%d-%H%M%S', 'now')", [], |r| r.get(0)).map_err(|e| e.to_string())?;
                let dir = self.home.join("backups");
                std::fs::create_dir_all(&dir).map_err(|e| format!("建不了备份文件夹：{e}"))?;
                let to = dir.join(format!("before-migration-{}-app-{stamp}.db", self.name));
                crate::appdata::copy(&self.home, &self.name, &to).map(drop).map_err(|e| format!("改表之前没能备份系统 {} 自己的数据，迁移没有做：{e}", self.name))
            };
            crate::appdata::migrate(conn, app, backup)?;
        }
        Ok(held)
    }

    /// Its own data's connection closed, and kept closed (nothing opens it again) until what this returns is
    /// dropped: for whoever moves `app.db` from under it (a restore, a move). Taken after the system's writer, as
    /// everywhere; one held by a run that waits for that writer is not waited for long: the caller is told to try
    /// again instead.
    pub fn close_app(&self) -> Result<MutexGuard<'_, Option<Connection>>, String> {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            match self.app.try_lock() {
                Ok(mut held) => {
                    held.take();
                    return Ok(held);
                }
                Err(std::sync::TryLockError::Poisoned(e)) => {
                    let mut held = e.into_inner();
                    held.take();
                    return Ok(held);
                }
                Err(std::sync::TryLockError::WouldBlock) if std::time::Instant::now() < until => std::thread::sleep(std::time::Duration::from_millis(20)),
                Err(std::sync::TryLockError::WouldBlock) => return Err(format!("系统“{}”自己的数据（app.db）一直有运行在用，这次没有动它：稍后再试。", self.name)),
            }
        }
    }

    /// The system `name` over `conn`, with its files under `dir`, in the environment whose data folder is `home`.
    pub fn new(name: &str, home: PathBuf, dir: PathBuf, conn: Connection) -> System {
        // One for each core, four at least and eight at most: each is a connection the database keeps open, with a
        // cache of its own, and on a small server a slow render must not hold up every other page.
        // ponytail: each system gets as many readers as the server has cores; share one budget across systems if
        // many systems keep many connections open.
        let max = std::thread::available_parallelism().map_or(1, |n| n.get()).clamp(4, 8);
        System {
            name: name.to_string(),
            dir,
            home,
            readers: Readers { open: Mutex::new(conn.readers().map(Arc::new)), pool: Mutex::new(Pool { idle: vec![], made: 0, max }), back: Condvar::new() },
            conn: Mutex::new(conn),
            cache: cache::Cache::default(),
            feed_at: Default::default(),
            ends: Default::default(),
            fn_writes: Mutex::default(),
            fn_turns: Mutex::default(),
            service_waits: Default::default(),
            many_langs: Default::default(),
            app: Mutex::new(None),
        }
    }

    /// Its uploads: `<dir>/uploads`, members' own in `m/` under it.
    pub fn uploads(&self) -> PathBuf {
        self.dir.join("uploads")
    }

    /// Where thumbnails of its pictures are kept.
    pub fn thumbs(&self) -> PathBuf {
        self.dir.join("thumbs")
    }

    /// The address its uploads are served at: `/uploads/` for system `site`, `/uploads/~<name>/` for another.
    pub fn upload_url(&self) -> String {
        match self.name.as_str() {
            SITE => "/uploads/".into(),
            name => format!("/uploads/~{name}/"),
        }
    }

    /// The writer, for whatever may write: one holder at a time, the others wait their turn.
    pub fn conn(&self) -> Writer<'_> {
        Writer(self.conn.lock().unwrap_or_else(|e| e.into_inner()), &self.cache)
    }

    /// A connection for a request that only reads: one of the readers, which wait neither for the writer nor for
    /// each other. It sees the database as its first read finds it for as long as it is held, so it is held for
    /// one request and no longer; dropped, it goes back. Where there are no readers (a database in memory,
    /// `HC_READERS=0`, none could be opened) it is the writer, as it always was. So never take one while holding
    /// the writer or another one.
    // ponytail: a reader the database hung up on while it was idle fails the one request that finds out, and is
    // closed after it. Ask it something first if idle connections get cut where this runs.
    pub fn read(&self) -> Read<'_> {
        if let Some(conn) = self.readers.take() {
            if conn.snapshot().is_ok() {
                return Read(Held::Reader(&self.readers, Some(conn)));
            }
            self.readers.give(conn, false);
        }
        Read(Held::Writer(self.conn()))
    }

    /// A run on a reader, as this server runs it: how it gets the writer, and how many runs may wait for an outside
    /// service at once (half the readers, one at least), each holding its reader meanwhile.
    pub fn on_reader<'a>(&'a self, writer: &'a func::Upgrade<'a>, at_once: bool) -> func::OnReader<'a> {
        let most = (self.readers.lock().max / 2).max(1);
        func::OnReader { writer, at_once, waiting: &self.service_waits, most }
    }

    /// The readers now: how many are open, how many of those are idle, and how many there may be.
    pub fn readers(&self) -> (usize, usize, usize) {
        let pool = self.readers.lock();
        (pool.made, pool.idle.len(), pool.max)
    }

    /// How many readers there may be (`HC_READERS`). With none, every read uses the writer.
    pub fn set_readers(&self, max: usize) {
        let mut pool = self.readers.lock();
        // Those idle are closed and opened again as needed; those out are closed as they come back, if over.
        let idle = std::mem::take(&mut pool.idle);
        pool.made -= idle.len();
        pool.max = max;
        self.readers.back.notify_all();
    }

    /// Puts `conn`, another database with the same data, in place of the one this system is on, for whoever
    /// holds its `writer` with its readers paused (`convert`): the readers open on it from then on. Returns the one
    /// it was on.
    pub fn replace(&self, writer: &mut Writer<'_>, conn: Connection) -> Connection {
        *self.readers.open.lock().unwrap_or_else(|e| e.into_inner()) = conn.readers().map(Arc::new);
        std::mem::replace(&mut **writer, conn)
    }

    /// Closes every reader, waiting for those out to come back, and opens none until what this returns is dropped:
    /// for whoever replaces the database under them (a restore). Reads meanwhile queue for the writer.
    pub fn pause_readers(&self) -> Paused<'_> {
        let mut pool = self.readers.lock();
        let max = std::mem::replace(&mut pool.max, 0);
        // Requests waiting for a reader go to the writer; from here on only this waits to be told.
        self.readers.back.notify_all();
        loop {
            let idle = std::mem::take(&mut pool.idle);
            pool.made -= idle.len();
            if pool.made == 0 {
                return Paused { readers: &self.readers, max };
            }
            pool = self.readers.back.wait(pool).unwrap_or_else(|e| e.into_inner());
        }
    }
}

/// The writer while it is held (`System::conn`).
pub struct Writer<'a>(MutexGuard<'a, Connection>, &'a cache::Cache);

impl std::ops::Deref for Writer<'_> {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        &self.0
    }
}

impl std::ops::DerefMut for Writer<'_> {
    fn deref_mut(&mut self) -> &mut Connection {
        &mut self.0
    }
}

/// How long SQLite's write-ahead log may get before a writer empties it (`Connection::trim_log`). Left to itself
/// SQLite folds it in at 4 MB, when no reader is in the way.
const LOG_LIMIT: u64 = 16 << 20;

impl Drop for Writer<'_> {
    /// What the readers leave to the writer, done before it lets go.
    fn drop(&mut self) {
        // SQLite: the log is kept from growing without end under readers that never all stop.
        self.0.trim_log(LOG_LIMIT);
        // Postgres indexes what was written for search here, not in a trigger (`search::refresh`), and a reader
        // cannot: so no writer lets go with that undone, and a search on a reader finds what was just written.
        // (One short query when nothing changed; nothing at all on SQLite.)
        let _ = search::refresh(&self.0);
        // What it wrote is committed: a cached page is not served on the page cache's old reading of the counters.
        self.1.wrote();
    }
}

/// The readers: read-only connections to the same database, opened as they are first needed.
struct Readers {
    /// Opens one more; `None` when no second connection can see the database (SQLite in memory). Changed only
    /// with the readers paused (`System::replace`).
    open: Mutex<Option<Arc<db::Opener>>>,
    pool: Mutex<Pool>,
    /// Told when a reader comes back or is closed (one waiter), and when `max` changes (all of them).
    back: Condvar,
}

struct Pool {
    idle: Vec<Connection>,
    /// How many are open, idle or out.
    made: usize,
    max: usize,
}

impl Readers {
    fn lock(&self) -> MutexGuard<'_, Pool> {
        self.pool.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A reader, waiting for one to come back when all are out. `None` when there are none to be had.
    fn take(&self) -> Option<Connection> {
        let open = self.open.lock().unwrap_or_else(|e| e.into_inner()).clone()?;
        let mut pool = self.lock();
        loop {
            if pool.max == 0 {
                return None;
            }
            if let Some(conn) = pool.idle.pop() {
                return Some(conn);
            }
            if pool.made == pool.max {
                pool = self.back.wait(pool).unwrap_or_else(|e| e.into_inner());
                continue;
            }
            // Opened without the lock: the others go on taking and giving back meanwhile.
            pool.made += 1;
            drop(pool);
            match open() {
                Ok(conn) => return Some(conn),
                Err(e) => {
                    pool = self.lock();
                    pool.made -= 1;
                    // ponytail: the pool stays as small as it has got until a restart (down to none: reads use
                    // the writer). Try again after a while if a database refuses connections only for a time.
                    pool.max = pool.made;
                    eprintln!("打不开新的读连接：{e}。读请求{}。", if pool.max == 0 { "改用写连接" } else { "共用已经打开的读连接" });
                    self.back.notify_all();
                }
            }
        }
    }

    /// A reader comes back. One that is broken, or one more than are wanted now, is closed instead.
    fn give(&self, conn: Connection, sound: bool) {
        let mut pool = self.lock();
        let closed = if sound && pool.made <= pool.max {
            pool.idle.push(conn);
            None
        } else {
            pool.made -= 1;
            Some(conn)
        };
        drop(pool);
        self.back.notify_one();
        drop(closed);
    }
}

/// A connection held for one request that only reads (`System::read`).
pub struct Read<'a>(Held<'a>);

impl Read<'_> {
    /// It is the writer itself (there are no readers): taking the writer again would wait for ever.
    pub fn is_writer(&self) -> bool {
        matches!(self.0, Held::Writer(_))
    }
}

// A few are alive at a time, one for each request that reads: their size does not matter.
#[allow(clippy::large_enum_variant)]
enum Held<'a> {
    /// One of the readers, until it is given back.
    Reader(&'a Readers, Option<Connection>),
    Writer(Writer<'a>),
}

impl std::ops::Deref for Read<'_> {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        match &self.0 {
            Held::Reader(_, conn) => conn.as_ref().expect("held until dropped"),
            Held::Writer(conn) => conn,
        }
    }
}

impl Drop for Read<'_> {
    fn drop(&mut self) {
        if let Held::Reader(readers, conn) = &mut self.0 {
            if let Some(conn) = conn.take() {
                // Its view ends here: the next request it serves sees what is committed by then.
                let sound = conn.end_snapshot().is_ok();
                readers.give(conn, sound);
            }
        }
    }
}

/// The readers are closed while this is held (`System::pause_readers`).
pub struct Paused<'a> {
    readers: &'a Readers,
    max: usize,
}

impl Drop for Paused<'_> {
    fn drop(&mut self) {
        self.readers.lock().max = self.max;
        self.readers.back.notify_all();
    }
}

/// The system every environment has from the start, and the one a request or a tool call that names none is for.
pub const SITE: &str = "site";

/// How long a system's name may be.
const MAX_NAME: usize = 32;

/// Whether `name` will do for a new system: lowercase letters, digits and `-`, a letter first and no `-` last, at
/// most `MAX_NAME`; not `site`, and not `ledger` (what the harness's own database is called in the code).
pub fn check_name(name: &str) -> Result<(), String> {
    let shaped = name.len() <= MAX_NAME
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && !name.ends_with('-')
        && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if !shaped {
        return Err(format!("系统的名字“{name}”不能用：只能用小写字母、数字和 -，小写字母开头、不以 - 结尾，最多 {MAX_NAME} 个字符。"));
    }
    if [SITE, "ledger"].contains(&name) {
        return Err(format!("系统的名字不能是“{name}”：它已经另有用处。"));
    }
    Ok(())
}

/// The Postgres schema a system kept there is in: `sys_<name>`, its `-` as `_` (which no name has).
pub fn schema_of(name: &str) -> String {
    format!("sys_{}", name.replace('-', "_"))
}

/// System `site` in the ledger's list, once: an environment from before the list has it too.
pub(crate) fn register_site(ledger: &Connection, title: &str, engine: Engine) -> db::Result<()> {
    let (engine, location) = match engine {
        Engine::Sqlite => ("sqlite", "systems/site/data.db"),
        Engine::Postgres => ("postgres", "HC_DATABASE_URL"),
    };
    ledger.execute("INSERT INTO systems(name, title, engine, location) VALUES (?1, ?2, ?3, ?4) ON CONFLICT(name) DO NOTHING", db::params![SITE, title, engine, location]).map(drop)
}

/// A system as the ledger lists it: (name, title, engine, location, created_at).
type Listed = (String, String, String, String, String);

/// The systems the ledger lists: `site`, then the others in the order they were made.
fn listed(ledger: &Connection) -> db::Result<Vec<Listed>> {
    let mut q = ledger.prepare("SELECT name, title, engine, location, created_at FROM systems ORDER BY name <> 'site', created_at, name")?;
    let rows = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?;
    rows.collect()
}

/// Each listed system's name and title.
pub(crate) fn titles(ledger: &Connection) -> Vec<(String, String)> {
    listed(ledger).unwrap_or_default().into_iter().map(|(n, t, ..)| (n, t)).collect()
}

/// Each listed system's name, engine and location.
pub(crate) fn locations(ledger: &Connection) -> Vec<(String, String, String)> {
    listed(ledger).unwrap_or_default().into_iter().map(|(n, _, e, l, _)| (n, e, l)).collect()
}

/// Every system the harness holds: its name, title, engine and when it was made.
pub fn list(app: &App) -> Result<Value, String> {
    let rows = listed(&app.ledger().read()).map_err(|e| format!("读取系统列表失败：{e}"))?;
    Ok(Value::Array(rows.into_iter().map(|(name, title, engine, _, created_at)| json!({ "name": name, "title": title, "engine": engine, "created_at": created_at })).collect()))
}

/// The database of a system the ledger lists, opened and set up: a SQLite file under the data folder, or a schema
/// of the Postgres server the environment is on (`App::postgres`).
fn open(app: &App, engine: &str, location: &str) -> Result<Connection, String> {
    let opened = match engine {
        "postgres" => {
            let url = app.postgres.get().ok_or("这个环境没有连 Postgres（HC_DATABASE_URL），打不开放在 Postgres 里的系统")?;
            Connection::open_schema(url, location).map_err(|e| e.to_string()).and_then(|c| crate::store::setup(c).map_err(|e| e.to_string()))
        }
        _ => crate::store::open(&app.data_dir.join(location).to_string_lossy()).map_err(|e| e.to_string()),
    };
    opened.map_err(|e| format!("打不开数据库（{location}）：{e}"))
}

/// Opens every system the ledger lists besides `site` (which `App::new` was given): at start. One that cannot be
/// opened is said and left out; the others are served.
pub fn open_all(app: &App) -> Result<(), String> {
    let rows = listed(&app.ledger().read()).map_err(|e| format!("读取系统列表失败：{e}"))?;
    for (name, _, engine, location, _) in rows.into_iter().filter(|r| r.0 != SITE) {
        match open(app, &engine, &location) {
            Ok(conn) => app.add_system(Arc::new(System::new(&name, app.data_dir.clone(), app.data_dir.join("systems").join(&name), conn))),
            Err(e) => eprintln!("系统“{name}”没有打开：{e}"),
        }
    }
    Ok(())
}

/// Makes a new system: its own database (`engine` `sqlite`, the default: `systems/<name>/data.db`; `postgres`: the
/// schema `sys_<name>` of the environment's Postgres) with a system's tables, its folder for uploads, and its line
/// in the ledger. Empty: no 端, no pages, no accounts.
/// `people`: how its 端 take accounts — `Shared` (one list of people for the whole system, each with their roles,
/// every 端 letting in whom it lets in: a system made new) or `PerEnd` (each 端 its own list, as an 端 moved in
/// from `site` brings it).
pub fn create(app: &App, name: &str, title: &str, engine: Option<&str>) -> Result<Value, String> {
    create_with(app, name, title, engine, People::Shared)
}

/// How a system's 端 take accounts (`create`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum People {
    Shared,
    PerEnd,
}

pub fn create_with(app: &App, name: &str, title: &str, engine: Option<&str>, people: People) -> Result<Value, String> {
    check_name(name)?;
    let title = title.trim();
    if title.is_empty() || title.chars().count() > 40 || crate::schema::unseen(title) {
        return Err("系统的标题（title）要是 1 到 40 个字，里面不能有看不见的字符。".into());
    }
    let read = |e: db::Error| format!("读取系统列表失败：{e}");
    if listed(&app.ledger().read()).map_err(read)?.iter().any(|r| r.0 == name) {
        return Err(format!("已经有叫“{name}”的系统了。"));
    }
    let dir = app.data_dir.join("systems").join(name);
    let (engine, location) = match engine.unwrap_or("sqlite") {
        "sqlite" => ("sqlite", format!("systems/{name}/data.db")),
        "postgres" if app.postgres.get().is_some() => ("postgres", schema_of(name)),
        "postgres" => return Err("这个环境没有连 Postgres（HC_DATABASE_URL）：新系统只能放在 SQLite 文件里（engine 写 sqlite 或不写）。".into()),
        other => return Err(format!("engine 只能是 sqlite 或 postgres，不能是“{other}”。")),
    };
    // What is there already is somebody's: a system is never made over it.
    let left = match engine {
        "sqlite" => app.data_dir.join(&location).exists(),
        _ => !Connection::open_schema(app.postgres.get().map_or("", |u| u.as_str()), &location).and_then(|c| c.tables()).map_err(|e| format!("连不上 Postgres：{e}"))?.is_empty(),
    };
    if left {
        return Err(format!("“{name}”的位置（{location}）上已经有数据了，没有动它：换一个名字，或者先把那里的数据挪走。"));
    }
    crate::store::private_dir(&dir).map_err(|e| format!("创建系统的文件夹失败：{e}"))?;
    let undo = || {
        if engine == "sqlite" {
            let _ = std::fs::remove_dir_all(&dir);
        } else if let Some(url) = app.postgres.get() {
            let _ = Connection::open(url).and_then(|c| c.execute_batch(&format!("DROP SCHEMA IF EXISTS {location} CASCADE")));
        }
    };
    let conn = match open(app, engine, &location) {
        Ok(c) => c,
        Err(e) => {
            undo();
            return Err(e);
        }
    };
    // The new database is nobody else's yet: holding it while the ledger is written makes nobody wait.
    let added = app.ledger().conn().execute("INSERT INTO systems(name, title, engine, location) VALUES (?1, ?2, ?3, ?4)", db::params![name, title, engine, location]);
    if let Err(e) = added {
        drop(conn);
        undo();
        return Err(format!("记下新系统失败：{e}"));
    }
    if people == People::Shared {
        // One list of people for the whole system (`ends::load`): its 端 take the system's accounts unless one says
        // otherwise.
        let _ = conn.execute("INSERT INTO site_settings(key, value) VALUES ('accounts', 'system') ON CONFLICT(key) DO UPDATE SET value = 'system'", []);
    }
    app.add_system(Arc::new(System::new(name, app.data_dir.clone(), dir, conn)));
    Ok(json!({ "name": name, "title": title, "engine": engine }))
}

/// Moves system `name`'s data to the other engine (`sqlite`: `systems/<name>/data.db`; `postgres`: the schema
/// `sys_<name>` of the environment's Postgres). A backup of it is taken first (`backup::save_system`); its writer
/// is held and its readers paused while it is copied, then the copy is put in under the same `System`
/// (`System::replace`) and the ledger says where it is now; the old file or schema goes after. `site` is not
/// moved here: its place follows `HC_DATABASE_URL`.
pub fn convert(app: &App, name: &str, engine: &str) -> Result<Value, String> {
    if name == SITE {
        return Err("系统 site 用哪种数据库跟着服务器的设置走（HC_DATABASE_URL），不在这里换。".into());
    }
    let sys = app.system(name).ok_or_else(|| format!("没有叫“{name}”的系统：list_systems 列出这个环境里的系统。"))?;
    let now = locations(&app.ledger().read()).into_iter().find(|(n, ..)| n == name).map(|(_, e, _)| e).unwrap_or_default();
    if now == engine {
        return Err(format!("系统“{name}”已经在 {engine} 上了。"));
    }
    let file = crate::store::system_file(&app.data_dir, name);
    let (target, location) = match engine {
        "postgres" => {
            let url = app.postgres.get().ok_or("这个环境没有连 Postgres（HC_DATABASE_URL），系统换不到 Postgres 上。")?;
            let schema = schema_of(name);
            let fail = |e: db::Error| format!("连不上 Postgres：{e}");
            if !Connection::open_schema(url, &schema).and_then(|c| c.tables()).map_err(fail)?.is_empty() {
                return Err(format!("Postgres 里 {schema} 上已经有数据了，没有动它。"));
            }
            (open(app, "postgres", &schema)?, schema)
        }
        "sqlite" => {
            if file.exists() {
                return Err(format!("“{name}”的位置（{}）上已经有数据了，没有动它。", file.display()));
            }
            crate::store::private_dir(file.parent().unwrap_or(&app.data_dir)).map_err(|e| format!("创建系统的文件夹失败：{e}"))?;
            (open(app, "sqlite", &format!("systems/{name}/data.db"))?, format!("systems/{name}/data.db"))
        }
        other => return Err(format!("engine 只能是 sqlite 或 postgres，不能是“{other}”。")),
    };
    // What was made for it goes again when it is not put in.
    let undo = |target: Connection| match engine {
        "postgres" => drop(target.execute_batch(&format!("DROP SCHEMA IF EXISTS {location} CASCADE"))),
        _ => {
            drop(target);
            crate::backup::remove_db(&file);
        }
    };
    // Its own data (`app.db`) stays where it is: it is a SQLite file of its folder whichever engine the system is on
    // (`appdata`).
    let saved = match crate::backup::save_system(app, &sys) {
        Ok(p) => p,
        Err(e) => {
            undo(target);
            return Err(e);
        }
    };
    let _paused = sys.pause_readers();
    let mut writer = sys.conn();
    if let Err(e) = crate::convert::copy_all(&writer, &target, false).and_then(|_| crate::changes::sync_all_indexes(&target)) {
        drop(writer);
        undo(target);
        return Err(format!("没有换：{e}"));
    }
    let old = sys.replace(&mut writer, target);
    // Its writer is held, then the ledger's (`App::ledger`).
    let noted = app.ledger().conn().execute("UPDATE systems SET engine = ?2, location = ?3 WHERE name = ?1", db::params![name, engine, location]);
    if let Err(e) = noted {
        let target = sys.replace(&mut writer, old);
        drop(writer);
        undo(target);
        return Err(format!("没有换：记下系统的新位置失败：{e}"));
    }
    sys.cache.clear();
    drop(writer);
    // The old one goes: what it held is in the backup taken first.
    match now.as_str() {
        "postgres" => {
            if let Err(e) = old.execute_batch(&format!("DROP SCHEMA IF EXISTS {} CASCADE", schema_of(name))) {
                eprintln!("系统“{name}”原来的 Postgres schema 没删掉：{e}");
            }
        }
        _ => {
            let path = old.path().filter(|p| !p.is_empty()).map(PathBuf::from);
            drop(old);
            if let Some(path) = path {
                crate::backup::remove_db(&path);
            }
        }
    }
    Ok(json!({ "name": name, "engine": engine, "backup": saved.file_name().map(|f| f.to_string_lossy().into_owned()) }))
}

/// Deletes system `name` and everything in it, for good: its database, its uploads, its own data (`app.db`, in its
/// folder), its line in the ledger. A backup of it, its own data included, is taken first (`backup::save_system`),
/// and nothing is deleted when that fails. `site` stays.
pub fn delete(app: &App, name: &str) -> Result<Value, String> {
    if name == SITE {
        return Err("系统 site 不能删。".into());
    }
    let Some(system) = app.system(name) else {
        let known: Vec<String> = app.systems().iter().map(|s| s.name.clone()).collect();
        return Err(format!("没有叫“{name}”的系统。现有的系统：{}。", known.join("、")));
    };
    let saved = crate::backup::save_system(app, &system)?;
    take_out(app, name, system)?;
    Ok(json!({ "name": name, "deleted": true, "backup": saved.file_name().map(|f| f.to_string_lossy().into_owned()) }))
}

/// System `name` gone from the harness with everything in it, with no backup: what `delete` does once it has one,
/// and what undoes a system just made for a move that failed (`move_end`).
fn take_out(app: &App, name: &str, system: Arc<System>) -> Result<(), String> {
    // Taken out first, so no new request or call finds it; then its line in the ledger, without holding its
    // connection (`App::ledger`).
    app.remove_system(name);
    let engine = app.ledger().read().query_row("SELECT engine FROM systems WHERE name = ?1", [name], |r| r.get::<_, String>(0)).unwrap_or_default();
    if let Err(e) = app.ledger().conn().execute("DELETE FROM systems WHERE name = ?1", [name]) {
        app.add_system(system);
        return Err(format!("从系统列表里去掉“{name}”失败：{e}"));
    }
    if engine == "postgres" {
        let _readers = system.pause_readers();
        let dropped = system.conn().execute_batch(&format!("DROP SCHEMA IF EXISTS {} CASCADE", schema_of(name)));
        if let Err(e) = dropped {
            eprintln!("系统“{name}”的 Postgres schema 没删掉：{e}");
        }
    }
    let dir = system.dir.clone();
    // ponytail: a request still holding the system finishes on it; its SQLite file is removed from under it (Unix
    // keeps it open until then). On Windows the folder stays until a restart; remove it there if that matters.
    drop(system);
    if let Err(e) = std::fs::remove_dir_all(&dir) {
        eprintln!("系统“{name}”的文件夹 {} 没删掉：{e}", dir.display());
    }
    Ok(())
}

/// Whether `actor` may work on `sys`: one who has the whole environment may on every system; one given 端 of their
/// own on a system holding one of them, drafted or live (the site itself, the empty name, is system `site`'s).
pub fn reaches(actor: &crate::auth::Actor, sys: &System) -> bool {
    let Some(mine) = &actor.ends else { return true };
    if sys.name == SITE && mine.iter().any(String::is_empty) {
        return true;
    }
    let theirs = crate::reach::surfaces(&sys.read());
    mine.iter().any(|m| theirs.contains(m))
}

/// The 端 of `ends` that are on `sys`'s side: the site itself (the empty name) is system `site`'s alone, so on another
/// system it gives nothing (that system's root, its back end, is not the site's).
pub fn narrowed(ends: &Option<Vec<String>>, sys: &System) -> Option<Vec<String>> {
    ends.as_ref().map(|e| e.iter().filter(|n| sys.name == SITE || !n.is_empty()).cloned().collect())
}

/// Whether `actor` may work on `sys` here: as `reaches` says, and on `site` when they reach no system at all (their
/// 端 are gone, or they were given none), where they are shown nothing.
pub fn may(app: &App, actor: &crate::auth::Actor, sys: &System) -> bool {
    reaches(actor, sys) || (sys.name == SITE && reachable(app, actor).is_empty())
}

/// The systems `actor` may work on (`reaches`), `site` first.
pub fn reachable(app: &App, actor: &crate::auth::Actor) -> Vec<Arc<System>> {
    app.systems().into_iter().filter(|s| reaches(actor, s)).collect()
}

/// The system a call or a page of `actor`'s is for: `named` when they may work on it; with none named, `site` when
/// they may, else the first system holding one of their 端 (decision 13 of the systems plan). One who reaches no
/// system at all is on `site`, where they are shown nothing.
pub fn for_actor(app: &App, actor: &crate::auth::Actor, named: Option<&str>) -> Result<Arc<System>, String> {
    match named.filter(|n| !n.is_empty()) {
        Some(n) => {
            let not_theirs = || format!("没有叫“{n}”的系统：list_systems 列出这个环境里的系统。");
            let sys = app.system(n).ok_or_else(not_theirs)?;
            // One they may not work on is answered as one that is not there.
            if !may(app, actor, &sys) {
                return Err(not_theirs());
            }
            Ok(sys)
        }
        None if actor.ends.is_none() => Ok(app.site()),
        None => Ok(reachable(app, actor).into_iter().next().unwrap_or_else(|| app.site())),
    }
}
