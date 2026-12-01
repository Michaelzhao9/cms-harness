use crate::db::{Connection, Engine};
use std::path::{Path, PathBuf};

/// The harness's ledger: admins and what signs them in, API keys, and the rest that is no system's.
pub const LEDGER_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS admins(id INTEGER PRIMARY KEY, email TEXT NOT NULL UNIQUE, password_hash TEXT NOT NULL,
  role TEXT NOT NULL CHECK(role IN ('builder','editor')), prefs TEXT NOT NULL DEFAULT '{}', ends TEXT, top INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS api_keys(id INTEGER PRIMARY KEY, name TEXT NOT NULL, key_hash TEXT NOT NULL UNIQUE, scopes TEXT NOT NULL,
  created_at TEXT NOT NULL DEFAULT (datetime('now')), revoked INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS site_settings(key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS admin_sessions(token_hash TEXT PRIMARY KEY, admin_id INTEGER NOT NULL REFERENCES admins(id) ON DELETE CASCADE,
  csrf TEXT NOT NULL, created_at TEXT NOT NULL DEFAULT (datetime('now')), expires_at TEXT NOT NULL, prefs TEXT NOT NULL DEFAULT '{}');
CREATE TABLE IF NOT EXISTS preview_tokens(token_hash TEXT PRIMARY KEY,
  session TEXT NOT NULL REFERENCES admin_sessions(token_hash) ON DELETE CASCADE, expires_at TEXT NOT NULL, created_at TEXT, system TEXT);
CREATE TABLE IF NOT EXISTS login_attempts(key TEXT NOT NULL, at TEXT NOT NULL DEFAULT (datetime('now')));
CREATE INDEX IF NOT EXISTS login_attempts_key ON login_attempts(key, at);
CREATE INDEX IF NOT EXISTS login_attempts_at ON login_attempts(at);
CREATE TABLE IF NOT EXISTS known_devices(id INTEGER PRIMARY KEY AUTOINCREMENT, token_hash TEXT NOT NULL UNIQUE, who TEXT NOT NULL,
  failures INTEGER NOT NULL DEFAULT 0, at TEXT NOT NULL DEFAULT (datetime('now')));
CREATE INDEX IF NOT EXISTS known_devices_who ON known_devices(who);
CREATE TABLE IF NOT EXISTS systems(name TEXT PRIMARY KEY, title TEXT NOT NULL, engine TEXT NOT NULL, location TEXT NOT NULL,
  created_at TEXT NOT NULL DEFAULT (datetime('now')));
";

/// One system's own tables.
pub const SYSTEM_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS collections(name TEXT PRIMARY KEY, published TEXT, draft TEXT,
  draft_deleted INTEGER NOT NULL DEFAULT 0, deleted INTEGER NOT NULL DEFAULT 0, draft_actor TEXT, draft_note TEXT);
CREATE TABLE IF NOT EXISTS records(id INTEGER PRIMARY KEY AUTOINCREMENT, collection TEXT NOT NULL, published TEXT, draft TEXT,
  draft_deleted INTEGER NOT NULL DEFAULT 0, draft_actor TEXT, draft_note TEXT, updated_at TEXT NOT NULL DEFAULT (datetime('now')));
CREATE INDEX IF NOT EXISTS records_collection ON records(collection);
CREATE INDEX IF NOT EXISTS records_live ON records(collection) WHERE published IS NOT NULL;
CREATE INDEX IF NOT EXISTS records_pending ON records(collection, id) WHERE draft IS NOT NULL OR draft_deleted = 1;
CREATE TABLE IF NOT EXISTS views(name TEXT PRIMARY KEY, published TEXT, draft TEXT,
  draft_deleted INTEGER NOT NULL DEFAULT 0, draft_actor TEXT, draft_note TEXT);
CREATE TABLE IF NOT EXISTS site_files(path TEXT PRIMARY KEY, published TEXT, draft TEXT,
  draft_deleted INTEGER NOT NULL DEFAULT 0, draft_actor TEXT, draft_note TEXT);
CREATE TABLE IF NOT EXISTS site_settings(key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS options(key TEXT PRIMARY KEY, published TEXT, draft TEXT,
  draft_deleted INTEGER NOT NULL DEFAULT 0, draft_actor TEXT, draft_note TEXT);
CREATE TABLE IF NOT EXISTS members(id INTEGER PRIMARY KEY AUTOINCREMENT, email TEXT NOT NULL, password_hash TEXT NOT NULL,
  name TEXT NOT NULL DEFAULT '', status TEXT NOT NULL DEFAULT 'active' CHECK(status IN ('active','disabled')),
  created_at TEXT NOT NULL DEFAULT (datetime('now')), last_login TEXT);
CREATE TABLE IF NOT EXISTS member_sessions(token_hash TEXT PRIMARY KEY, member_id INTEGER NOT NULL REFERENCES members(id) ON DELETE CASCADE,
  expires_at TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS member_files(name TEXT PRIMARY KEY, member_id INTEGER NOT NULL, bytes INTEGER NOT NULL,
  created_at TEXT NOT NULL DEFAULT (datetime('now')));
CREATE INDEX IF NOT EXISTS member_files_member ON member_files(member_id, created_at);
CREATE INDEX IF NOT EXISTS member_files_at ON member_files(created_at);
CREATE TABLE IF NOT EXISTS file_uses(name TEXT NOT NULL, record INTEGER NOT NULL, PRIMARY KEY(name, record));
CREATE INDEX IF NOT EXISTS file_uses_record ON file_uses(record);
CREATE TABLE IF NOT EXISTS member_attempts(key TEXT NOT NULL, at TEXT NOT NULL DEFAULT (datetime('now')));
CREATE INDEX IF NOT EXISTS member_attempts_key ON member_attempts(key, at);
CREATE INDEX IF NOT EXISTS member_attempts_at ON member_attempts(at);
CREATE TABLE IF NOT EXISTS notes(id INTEGER PRIMARY KEY CHECK(id = 1), published TEXT, draft TEXT, draft_actor TEXT, draft_note TEXT);
CREATE TABLE IF NOT EXISTS releases(id INTEGER PRIMARY KEY, actor TEXT NOT NULL, note TEXT NOT NULL,
  created_at TEXT NOT NULL DEFAULT (datetime('now')));
CREATE TABLE IF NOT EXISTS versions(id INTEGER PRIMARY KEY, release_id INTEGER NOT NULL REFERENCES releases(id),
  target TEXT NOT NULL, doc TEXT, prev TEXT, actor TEXT NOT NULL, note TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS versions_target ON versions(target, id);
CREATE TABLE IF NOT EXISTS known_devices(id INTEGER PRIMARY KEY AUTOINCREMENT, token_hash TEXT NOT NULL UNIQUE, who TEXT NOT NULL,
  failures INTEGER NOT NULL DEFAULT 0, at TEXT NOT NULL DEFAULT (datetime('now')));
CREATE INDEX IF NOT EXISTS known_devices_who ON known_devices(who);
CREATE TABLE IF NOT EXISTS publish_requests(id INTEGER PRIMARY KEY AUTOINCREMENT, targets TEXT NOT NULL, fingerprint TEXT NOT NULL,
  note TEXT NOT NULL, origin TEXT NOT NULL, actor TEXT NOT NULL, status TEXT NOT NULL DEFAULT 'pending', release_id INTEGER,
  decided_by TEXT, created_at TEXT NOT NULL DEFAULT (datetime('now')), decided_at TEXT);
";

/// A record's `version` goes up by one whenever its live copy changes, whatever wrote it: a publish, a visitor, a
/// function, a definition change that rewrites it. A writer that says which version it read is refused once it
/// moved on (`access::update`, a function's `db.update`). Kept by the database, so no way of writing can forget it.
const VERSION_TRIGGER: &str = "
CREATE TRIGGER IF NOT EXISTS records_version AFTER UPDATE OF published ON records WHEN new.published IS NOT old.published BEGIN
  UPDATE records SET version = old.version + 1 WHERE id = new.id;
END;";

/// The same on Postgres, before the row is written.
const PG_VERSION_TRIGGER: &str = r#"
CREATE OR REPLACE FUNCTION hc_record_version() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  IF NEW.published IS DISTINCT FROM OLD.published THEN NEW.version := OLD.version + 1; END IF;
  RETURN NEW;
END $$;
CREATE OR REPLACE TRIGGER records_version BEFORE UPDATE OF published ON records FOR EACH ROW EXECUTE FUNCTION hc_record_version();"#;

/// Opens the database of a system at `target` (a SQLite file, or `postgres://…`) and makes it one.
pub fn open(target: &str) -> anyhow::Result<Connection> {
    setup(connect(target)?)
}

/// Opens the ledger at `path` (always a SQLite file) and makes it one.
pub fn open_ledger(path: &str) -> anyhow::Result<Connection> {
    setup_ledger(connect(path)?)
}

/// The database at `target`, opened and no more: a SQLite file is made the owner's alone first.
pub fn connect(target: &str) -> crate::db::Result<Connection> {
    if !crate::db::is_postgres(target) {
        private_database(target);
    }
    Connection::open(target)
}

/// Creates what is missing in an open database of a system: its tables, and what older versions lacked.
///
/// The rule for everything in here: a change of structure only adds. A table, a column or an index may be new;
/// no column is dropped, renamed or retyped, and no value in an existing column changes its meaning. That is
/// what lets an older program go on working on this database, so going back a version never means putting an
/// older database back. `guarded` holds every change to it. (The one exception is the move of the ledger out of
/// the one database an environment had before systems, `systems::convert`: going back across it is by the
/// backup taken before it.)
pub fn setup(conn: Connection) -> anyhow::Result<Connection> {
    prepared(conn, system_structure, true)
}

/// `setup` for the harness's ledger.
pub fn setup_ledger(conn: Connection) -> anyhow::Result<Connection> {
    prepared(conn, ledger_structure, false)
}

fn prepared(conn: Connection, structure: fn(&Connection) -> anyhow::Result<()>, system: bool) -> anyhow::Result<Connection> {
    // Two servers opening one empty Postgres database at once would both make the same tables: one at a time.
    // (When something here fails the connection is dropped, and the lock goes with it.)
    conn.lock()?;
    // A second process on the same SQLite file (the command line, a backup) makes a write here wait, not fail:
    // for a few seconds, and with the write lock taken as a transaction begins. (Postgres: see `wait_for_writers`.)
    conn.wait_for_writers(std::time::Duration::from_secs(5))?;
    // Neither of these can be asked for inside a transaction.
    conn.enforce_foreign_keys()?;
    conn.use_wal();
    guarded(&conn, structure)?;
    // After the rest, not in it: SQLite changes a table's own rule only by making the table again with foreign
    // keys off, and that cannot be asked for inside a transaction. It guards its own change.
    if system {
        crate::members::one_name_per_surface(&conn)?;
    }
    conn.unlock()?;
    Ok(conn)
}

/// How many rows of `table` a change of structure must leave. The two site settings that became drafted options
/// (`system_structure` moves them) are the one thing a setup was ever allowed to take out.
fn kept_rows(conn: &Connection, table: &str) -> crate::db::Result<i64> {
    let moved = if table == "site_settings" { " WHERE key NOT IN ('import_map', 'script_origins')" } else { "" };
    conn.query_row(&format!("SELECT count(*) FROM {table}{moved}"), [], |r| r.get(0))
}

/// Runs `change` in one transaction and keeps it only if nothing people made is gone afterwards: every table
/// of `convert::LEDGER_TABLES` and `convert::SYSTEM_TABLES` that was there before still has at least its rows and
/// all of its columns. Otherwise, and when `change` fails, the database is as it was.
// ponytail: counts every data table twice on each open, and counts rows rather than comparing them (a change
// that deleted one row and added another passes; the rehearsal before an upgrade compares the values). If
// opening a very large Postgres database gets slow, count only when `change` altered a table.
pub(crate) fn guarded(conn: &Connection, change: impl FnOnce(&Connection) -> anyhow::Result<()>) -> anyhow::Result<()> {
    let tx = conn.unchecked_transaction()?;
    let there = conn.tables()?;
    let mut before = Vec::new();
    for table in crate::convert::all_tables().into_iter().filter(|t| there.iter().any(|x| x == t)) {
        before.push((table, kept_rows(conn, table)?, conn.columns(table)?));
    }
    change(conn)?;
    for (table, rows, columns) in before {
        let now = kept_rows(conn, table)?;
        anyhow::ensure!(now >= rows, "改数据库结构时表 {table} 少了 {} 行：已撤销，数据库和之前一样。", rows - now);
        let have = conn.columns(table)?;
        if let Some(gone) = columns.iter().find(|c| !have.contains(c)) {
            anyhow::bail!("改数据库结构时表 {table} 的列 {gone} 不见了：已撤销，数据库和之前一样。");
        }
    }
    tx.commit()?;
    Ok(())
}

/// Everything `setup_ledger` creates or adds. Runs inside `guarded`.
fn ledger_structure(conn: &Connection) -> anyhow::Result<()> {
    conn.execute_batch(LEDGER_SCHEMA)?;
    // The attempt counter has no key, and a login takes back the very rows it counted.
    conn.number_rows("login_attempts")?;
    if !conn.has_column("preview_tokens", "created_at")? {
        conn.execute_batch("ALTER TABLE preview_tokens ADD COLUMN created_at TEXT")?;
    }
    // Which system a preview shows (none: `site`).
    if !conn.has_column("preview_tokens", "system")? {
        conn.execute_batch("ALTER TABLE preview_tokens ADD COLUMN system TEXT")?;
    }
    // Databases from before per-admin preferences lack the column.
    if !conn.has_column("admins", "prefs")? {
        conn.execute_batch("ALTER TABLE admins ADD COLUMN prefs TEXT NOT NULL DEFAULT '{}'")?;
    }
    // Who manages what (`reach`): the surfaces an admin was given (none: the whole environment), and which account
    // is the top one. In a database from before, the first builder there is made it: that is who set it up. The
    // top account is an admin, always (`auth::create_admin`): one kept as an editor from before is made one.
    if !conn.has_column("admins", "ends")? {
        conn.execute_batch("ALTER TABLE admins ADD COLUMN ends TEXT; ALTER TABLE admins ADD COLUMN top INTEGER NOT NULL DEFAULT 0;")?;
    }
    conn.execute_batch(
        "UPDATE admins SET top = 1 WHERE id = (SELECT min(id) FROM admins WHERE role = 'builder') AND NOT EXISTS (SELECT 1 FROM admins WHERE top = 1);
         UPDATE admins SET ends = NULL WHERE top = 1;
         UPDATE admins SET role = 'builder' WHERE top = 1 AND role <> 'builder';",
    )?;
    conn.execute_batch(crate::websearch::SCHEMA)?;
    conn.execute_batch(crate::shield::SCHEMA)?;
    conn.execute_batch(crate::channels::link::SCHEMA)?;
    crate::llm::ensure_table(conn).map_err(|e| anyhow::anyhow!(e))?;
    // Secrets the settings pages save are kept sealed (`services::seal_own`), each in a column of its own: the
    // column an older version wrote, and reads, is left as it was.
    for (table, column) in [("llm_settings", "api_key_sealed"), ("web_search", "api_key_sealed")] {
        if !conn.has_column(table, column)? {
            conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} TEXT"))?;
        }
    }
    crate::skills::ensure_tables(conn).map_err(|e| anyhow::anyhow!(e))?;
    Ok(())
}

/// Everything `setup` creates or adds. Runs inside `guarded`.
fn system_structure(conn: &Connection) -> anyhow::Result<()> {
    // Triggers are written once for each engine: SQLite's and Postgres's trigger syntax share nothing.
    let sqlite = conn.engine() == Engine::Sqlite;
    conn.execute_batch(SYSTEM_SCHEMA)?;
    // The attempt counter has no key, and a login takes back the very rows it counted.
    conn.number_rows("member_attempts")?;
    // Records added by visitors or members carry their owner and when they came in.
    if !conn.has_column("records", "owner")? {
        conn.execute_batch("ALTER TABLE records ADD COLUMN owner INTEGER; ALTER TABLE records ADD COLUMN submitted_at TEXT;")?;
    }
    // Site options used to change the live site at once; they are drafted options now. Keep what was live.
    conn.execute_batch(
        "INSERT INTO options(key, published) SELECT key, value FROM site_settings WHERE key IN ('import_map', 'script_origins')
           ON CONFLICT (key) DO NOTHING;
         DELETE FROM site_settings WHERE key IN ('import_map', 'script_origins');",
    )?;
    // Record pages: each record's slug (live, and a pending change), and the slugs records used to have.
    if !conn.has_column("records", "slug")? {
        conn.execute_batch("ALTER TABLE records ADD COLUMN slug TEXT; ALTER TABLE records ADD COLUMN draft_slug TEXT;")?;
    }
    // Members carry attributes a builder defines.
    if !conn.has_column("members", "data")? {
        conn.execute_batch("ALTER TABLE members ADD COLUMN data TEXT NOT NULL DEFAULT '{}'")?;
    }
    // Each account is one surface's (`""`: the site's). An older environment had one list for every surface: it
    // is split where its people can be told apart by their tags, and shared where not (`ends::split_old_list`).
    if !conn.has_column("members", "surface")? {
        conn.execute_batch("ALTER TABLE members ADD COLUMN surface TEXT NOT NULL DEFAULT ''")?;
        crate::ends::split_old_list(conn).map_err(|e| anyhow::anyhow!(e))?;
    }
    // Each record's version: raised whenever its live copy changes, by whatever changed it.
    if !conn.has_column("records", "version")? {
        conn.execute_batch("ALTER TABLE records ADD COLUMN version INTEGER NOT NULL DEFAULT 0")?;
    }
    conn.execute_batch(if sqlite { VERSION_TRIGGER } else { PG_VERSION_TRIGGER })?;
    // What a record's live copy was when its pending draft began: publishing sees what the site changed since.
    if !conn.has_column("records", "draft_base")? {
        conn.execute_batch("ALTER TABLE records ADD COLUMN draft_base TEXT")?;
    }
    // The member a record is to be handed to once its draft is published (`change_records`' owner_to).
    if !conn.has_column("records", "draft_owner")? {
        conn.execute_batch("ALTER TABLE records ADD COLUMN draft_owner INTEGER")?;
    }
    // The change feed: every change of a live record, numbered in the order changes became visible.
    conn.execute_batch(crate::feed::SCHEMA)?;
    conn.execute_batch(if sqlite { crate::feed::TRIGGERS } else { crate::feed::PG_TRIGGERS })?;
    conn.execute_batch(crate::routes::SCHEMA)?;
    conn.execute_batch(if sqlite { crate::routes::TRIGGERS } else { crate::routes::PG_TRIGGERS })?;
    // Full-text search: the index, what keeps it up to date, and the records published before it.
    crate::search::setup(conn)?;
    conn.execute_batch(crate::schedule::SCHEMA)?;
    conn.execute_batch(crate::cache::SCHEMA)?;
    conn.execute_batch(if sqlite { crate::cache::TRIGGERS } else { crate::cache::PG_TRIGGERS })?;
    conn.execute_batch(crate::func::SCHEMA)?;
    conn.execute_batch(crate::hooks::SCHEMA)?;
    conn.execute_batch(crate::services::SCHEMA)?;
    conn.execute_batch(crate::timers::SCHEMA)?;
    crate::timers::upgrade(conn)?;
    conn.execute_batch(crate::routines::SCHEMA)?;
    conn.execute_batch(crate::hand::SCHEMA)?;
    conn.execute_batch(crate::assistant::SCHEMA)?;
    conn.execute_batch(crate::appforms::SCHEMA)?;
    // Secrets saved sealed, each in a column of its own (as `ledger_structure` says).
    for (table, column) in [("hooks", "url_sealed"), ("hooks", "secret_sealed")] {
        if !conn.has_column(table, column)? {
            conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} TEXT"))?;
        }
    }
    crate::routes::backfill(conn).map_err(|e| anyhow::anyhow!(e))?;
    Ok(())
}

/// Where a data folder keeps the harness's ledger.
pub fn ledger_file(data: &Path) -> PathBuf {
    data.join("ledger.db")
}

/// Where system `name` keeps its database when it is a SQLite file.
pub fn system_file(data: &Path, name: &str) -> PathBuf {
    data.join("systems").join(name).join("data.db")
}

/// The rows of the tables both kinds of database have that belong in the ledger: `site_settings`' harness keys and
/// the browsers admins were known by (`auth::remember_device` names them `admin:<id>`).
const LEDGER_ROWS: [(&str, &str); 2] = [("site_settings", "key IN ('admin_origin', 'end_subdomains')"), ("known_devices", "who LIKE 'admin:%'")];

/// An environment as it is opened: the ledger, and system `site`.
pub struct Environment {
    pub ledger: Connection,
    pub site: Connection,
}

/// Opens the environment in the data folder `data`: the ledger (`ledger.db`) and system `site`, on Postgres when
/// `url` is given, else in `systems/site/data.db`. An environment from before systems (one database at `old`, or
/// at `url`) is converted first (`convert_old`). `adopt`: an empty Postgres takes in the system's SQLite file
/// (`convert::open`); the `convert` command, which is told what to copy, opens it without.
pub fn open_environment(data: &Path, old: &Path, url: Option<&str>, adopt: bool) -> Result<Environment, String> {
    let site_file = system_file(data, "site");
    if url.is_none() && !ledger_file(data).exists() {
        crate::convert::not_moved(old)?;
    }
    convert_old(data, old, url)?;
    let ledger = ledger_file(data);
    let ledger = open_ledger(&ledger.to_string_lossy()).map_err(|e| format!("打不开账本 {}：{e}", ledger.display()))?;
    if url.is_none() {
        private_dir(site_file.parent().unwrap_or(data)).map_err(|e| format!("创建数据目录失败：{e}"))?;
    }
    let target = url.map_or_else(|| site_file.to_string_lossy().into_owned(), String::from);
    let site = match adopt {
        true => crate::convert::open(&target, &site_file)?,
        false => open(&target).map_err(|e| e.to_string())?,
    };
    Ok(Environment { ledger, site })
}

/// The database an environment from before systems kept everything in, if `data` holds one: on Postgres at `url`
/// when that one has the ledger's tables, else the SQLite file `old`. `None` once the folder has its ledger.
pub fn old_layout(data: &Path, old: &Path, url: Option<&str>) -> Result<Option<Connection>, String> {
    if ledger_file(data).exists() {
        return Ok(None);
    }
    let fail = |e: crate::db::Error| format!("打不开数据库：{e}");
    if let Some(url) = url {
        let pg = connect(url).map_err(fail)?;
        if pg.tables().map_err(fail)?.iter().any(|t| t == "admins") {
            return Ok(Some(pg));
        }
    }
    match old.is_file() {
        true => connect(&old.to_string_lossy()).map(Some).map_err(fail),
        false => Ok(None),
    }
}

/// An environment from before systems becomes one with a ledger and system `site` (decision 2 of the systems
/// plan): a backup of the old database first (`backups/before-systems-<time>.zip`, which the older version can
/// restore), then the ledger's tables are copied into `ledger.db` and taken out of the old database, which is
/// system `site` from then on (a SQLite file moves to `systems/site/data.db`; on Postgres it stays where it is).
/// `ledger.db` is put in place in one step, and that step is the change: before it the old database is as it
/// was and the next start does it all again; after it, the next start only tidies what was left (the old file,
/// on Postgres the old tables). Nothing to do for an environment that has its ledger, or a new one.
pub fn convert_old(data: &Path, old: &Path, url: Option<&str>) -> Result<(), String> {
    let ledger_path = ledger_file(data);
    let site_file = system_file(data, "site");
    let stamp = || Connection::open_in_memory().and_then(|c| c.query_row("SELECT strftime('%Y%m%d-%H%M%S', 'now')", [], |r| r.get::<_, String>(0))).unwrap_or_default();
    if ledger_path.exists() {
        // What a conversion stopped short of: the old file, kept under a name nothing opens, and on Postgres the
        // ledger's tables left in the system (or made again there by an older version since: going back is by
        // the backup, and what that version wrote in them is not carried).
        if url.is_none() && old.is_file() && site_file.is_file() {
            let kept = old.with_extension(format!("before-systems-{}.db", stamp()));
            // Its log folded in first, so the one file is the whole of it.
            drop(Connection::open(old).and_then(|c| c.checkpoint()));
            if std::fs::rename(old, &kept).is_ok() {
                eprintln!("数据目录里还有升级前的数据库文件 {}，已经改名为 {}：现在用的是 ledger.db 和 systems/site/data.db。", old.display(), kept.display());
            }
        }
        if let Some(url) = url {
            let pg = connect(url).map_err(|e| format!("打不开数据库：{e}"))?;
            take_ledger_out(&pg)?;
        }
        return Ok(());
    }
    let Some(conn) = old_layout(data, old, url)? else { return Ok(()) };
    let postgres = conn.engine() == Engine::Postgres;
    let shown = if postgres { "HC_DATABASE_URL 指向的 Postgres".to_string() } else { old.display().to_string() };
    eprintln!("这个环境还是一个数据库装全部（{shown}）：正在把它分成账本（ledger.db）和系统 site……");
    // Today's tables on it first, as the older version would have them: setting up only adds.
    let conn = setup(setup_ledger(conn).map_err(|e| format!("整理旧数据库失败：{e}"))?).map_err(|e| format!("整理旧数据库失败：{e}"))?;
    let failed = |e: String| format!("{e}。旧数据库原样没动，还能用原来的版本打开；解决后重新启动会再转一次。");
    let saved = crate::backup::save_old(&conn, data).map_err(failed)?;
    eprintln!("转换前的整站备份在 {}（原来的版本能用它恢复）。", saved.display());
    let part = data.join("ledger.db.part");
    write_ledger(&conn, &part).map_err(failed)?;
    if !postgres {
        // The system's file is a copy without the ledger, made beside where it goes and moved there whole.
        let dir = site_file.parent().unwrap_or(data);
        private_dir(dir).map_err(|e| failed(e.to_string()))?;
        let next = site_file.with_extension("db.part");
        crate::backup::save_db(&conn, &next).map_err(failed)?;
        let copy = connect(&next.to_string_lossy()).map_err(|e| failed(e.to_string()))?;
        take_ledger_out(&copy).and_then(|()| copy.checkpoint().map_err(|e| e.to_string())).map_err(failed)?;
        drop(copy);
        std::fs::rename(&next, &site_file).map_err(|e| failed(e.to_string()))?;
    }
    if cfg!(debug_assertions) && std::env::var("HC_TEST_CONVERT_CRASH").is_ok_and(|v| v == "before") {
        return Err(failed("测试：转换在放上账本之前停下".into()));
    }
    // The change itself. From here no older version can read the folder: nothing older is switched to again
    // (`upgrade::runnable`), and going back is by the backup.
    std::fs::rename(&part, &ledger_path).map_err(|e| failed(e.to_string()))?;
    if let Err(e) = crate::upgrade::raise_floor(data, &crate::upgrade::me()) {
        eprintln!("{e}：没能记下更早的版本不能再用这个数据目录。");
    }
    if postgres {
        take_ledger_out(&conn)?;
    } else {
        conn.checkpoint().map_err(|e| e.to_string())?;
        drop(conn);
        let kept = old.with_extension(format!("before-systems-{}.db", stamp()));
        if let Err(e) = std::fs::rename(old, &kept) {
            eprintln!("原来的数据库文件 {} 没能改名（{e}）：它不再使用。", old.display());
        }
    }
    eprintln!("转好了：账本在 {}，系统 site 在 {}。要退回原来的版本，用转换前的备份 {} 恢复。", ledger_path.display(), if postgres { "原来的 Postgres" } else { "systems/site/data.db" }, saved.display());
    Ok(())
}

/// Writes the ledger kept in `old`, a database from before systems, to a new file at `to` (whatever is there goes),
/// closed with its log folded in.
pub(crate) fn write_ledger(old: &Connection, to: &Path) -> Result<(), String> {
    crate::backup::remove_db(to);
    let fail = |e: &dyn std::fmt::Display| format!("写账本失败：{e}");
    let ledger = setup_ledger(connect(&to.to_string_lossy()).map_err(|e| fail(&e))?).map_err(|e| fail(&e))?;
    crate::convert::copy_tables(old, &ledger, &crate::convert::LEDGER_TABLES)?;
    for (table, ours) in LEDGER_ROWS {
        ledger.execute(&format!("DELETE FROM {table} WHERE NOT ({ours})"), []).map_err(|e| fail(&e))?;
    }
    ledger.checkpoint().map_err(|e| fail(&e))
}

/// Takes the ledger's tables and rows out of a system's database, in one transaction. Nothing when there are none.
pub(crate) fn take_ledger_out(conn: &Connection) -> Result<(), String> {
    let fail = |e: crate::db::Error| format!("从系统数据库里移走账本失败：{e}");
    let there = conn.tables().map_err(fail)?;
    if !there.iter().any(|t| t == "admins") {
        return Ok(());
    }
    let tx = conn.unchecked_transaction().map_err(fail)?;
    for table in crate::convert::LEDGER_TABLES.iter().rev() {
        if crate::convert::SYSTEM_TABLES.contains(table) {
            if let Some((_, ours)) = LEDGER_ROWS.iter().find(|(t, _)| t == table) {
                tx.execute(&format!("DELETE FROM {table} WHERE {ours}"), []).map_err(fail)?;
            }
        } else if there.iter().any(|t| t == table) {
            tx.execute_batch(&format!("DROP TABLE {table}")).map_err(fail)?;
        }
    }
    tx.commit().map_err(fail)
}

/// Makes a directory (and the ones above it that are missing) that only its owner may enter: the database, the
/// uploads and the backups live in one. On other systems than Unix, a plain directory.
pub fn private_dir(path: &std::path::Path) -> std::io::Result<()> {
    let mut dir = std::fs::DirBuilder::new();
    dir.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut dir, 0o700);
    dir.create(path)
}

/// Creates a file, or empties the one there, that only its owner may read: a backup holds everything the
/// database does. On other systems than Unix, a plain file.
pub fn private_file(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    let mut file = std::fs::OpenOptions::new();
    file.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut file, 0o600);
    let file = file.open(path)?;
    // One that was already there keeps the mode it had: tighten it.
    #[cfg(unix)]
    file.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    Ok(file)
}

/// The SQLite database file is the owner's alone: made that way before SQLite creates it (SQLite gives its WAL
/// files the database's mode), and one from an older version is tightened. What cannot be changed is left as it
/// is. (A Postgres database is no file of ours: who may read it is the server's to say.)
fn private_database(path: &str) {
    #[cfg(unix)]
    if !path.is_empty() && !path.starts_with(':') && !path.starts_with("file:") {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        // An empty file is a new database to SQLite.
        let _ = std::fs::OpenOptions::new().write(true).create(true).truncate(false).mode(0o600).open(path);
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::set_permissions(format!("{path}{suffix}"), std::fs::Permissions::from_mode(0o600));
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

#[cfg(test)]
mod guarded_tests {
    use super::*;

    /// On SQLite, and on Postgres when `HC_TEST_DATABASE_URL` names a server.
    fn databases() -> Vec<Connection> {
        let mut all = vec![setup(Connection::open_in_memory().unwrap()).unwrap()];
        if let Ok(url) = std::env::var("HC_TEST_DATABASE_URL") {
            all.push(setup(Connection::open_scratch(&url).unwrap()).unwrap());
        }
        all
    }

    fn settings(conn: &Connection) -> i64 {
        conn.query_row("SELECT count(*) FROM site_settings", [], |r| r.get(0)).unwrap()
    }

    #[test]
    fn a_change_that_only_adds_is_kept() {
        for conn in databases() {
            guarded(&conn, |c| Ok(c.execute_batch("ALTER TABLE site_settings ADD COLUMN extra TEXT")?)).unwrap();
            assert!(conn.has_column("site_settings", "extra").unwrap());
        }
    }

    #[test]
    fn a_change_that_takes_rows_away_is_undone() {
        for conn in databases() {
            conn.execute_batch("INSERT INTO site_settings(key, value) VALUES ('k', 'v')").unwrap();
            let e = guarded(&conn, |c| Ok(c.execute_batch("ALTER TABLE site_settings ADD COLUMN extra TEXT; DELETE FROM site_settings")?)).unwrap_err().to_string();
            assert!(e.contains("site_settings"), "{e}");
            assert_eq!(settings(&conn), 1, "the row is back");
            assert!(!conn.has_column("site_settings", "extra").unwrap(), "and what the change added is gone with it");
        }
    }

    #[test]
    fn a_change_that_drops_a_column_is_undone() {
        for conn in databases() {
            let e = guarded(&conn, |c| Ok(c.execute_batch("ALTER TABLE site_settings DROP COLUMN value")?)).unwrap_err().to_string();
            assert!(e.contains("site_settings") && e.contains("value"), "{e}");
            assert!(conn.has_column("site_settings", "value").unwrap());
        }
    }

    #[test]
    fn a_change_that_fails_halfway_leaves_nothing() {
        for conn in databases() {
            let failed = guarded(&conn, |c| {
                c.execute_batch("ALTER TABLE site_settings ADD COLUMN extra TEXT")?;
                anyhow::bail!("stopped halfway")
            });
            assert!(failed.is_err());
            assert!(!conn.has_column("site_settings", "extra").unwrap());
        }
    }

    #[test]
    fn setting_up_twice_changes_nothing() {
        for conn in databases() {
            conn.execute_batch("INSERT INTO site_settings(key, value) VALUES ('k', 'v')").unwrap();
            let conn = setup(conn).unwrap();
            assert_eq!(settings(&conn), 1);
        }
    }
}
