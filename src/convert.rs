//! One environment, one database: SQLite or Postgres, chosen with `HC_DATABASE_URL` when the server starts. Moving
//! from one to the other is the environment's own work, and `copy_all` is all of it: every row of every table,
//! from one database to another, whatever the two engines are. It runs at start, when the choice has become
//! Postgres and the environment is still in its SQLite file (`open`); for `cms-harness convert`, which is the way
//! back and the way in from anywhere else (`pull`); and for backup and restore on Postgres, where a backup stays
//! a SQLite file (`backup.rs`).

use crate::db::{Connection, Engine, Value};
use std::path::{Path, PathBuf};

/// Every table of a system that holds what people made or did, each before the ones that point at it.
/// `store::setup` makes them all, and a test holds this list to that. Not here, because triggers keep them from
/// these and they are made again rather than copied: the full-text index (`search`…) and the page cache's
/// counters (`epochs`). What only matters for a while moves too, so the environment goes on where it was: the
/// failed logins being counted (an address that was locked out stays so for its quarter of an hour), and when
/// each timer last ran (`timer_runs`: without it every timer would count as new, and a time that came due during
/// the move be skipped). `site_settings` and `known_devices` are in the ledger as well: the ledger's rows of them
/// are the harness's (`store::LEDGER_ROWS`: its two settings, admins' browsers), a system's the system's.
pub const SYSTEM_TABLES: [&str; 31] = [
    "collections", "record_feed", "records", "views", "site_files", "site_settings", "options", "members", "member_sessions",
    "member_attempts", "notes", "releases", "versions", "url_history", "schedules", "fn_log", "hooks", "hook_outbox", "timer_runs",
    "known_devices", "publish_requests", "routine_state", "routine_runs", "member_files", "file_uses", "services", "hand_edits",
    "surface_assistants", "member_connections", "assistant_notes", "app_history",
];

/// Every table of the harness's ledger (`store::setup_ledger`), each before the ones that point at it.
pub const LEDGER_TABLES: [&str; 15] = [
    "admins", "admin_sessions", "preview_tokens", "api_keys", "login_attempts", "llm_settings", "web_search", "shield_events",
    "shield_blocked", "skills", "skill_files", "connections", "known_devices", "site_settings", "systems",
];

/// The ledger's tables no system has: SQL naming one of them runs on the ledger, never on a system.
pub fn ledger_only() -> impl Iterator<Item = &'static str> {
    LEDGER_TABLES.into_iter().filter(|t| !SYSTEM_TABLES.contains(t))
}

/// Every table of either kind, once.
pub fn all_tables() -> Vec<&'static str> {
    SYSTEM_TABLES.into_iter().chain(ledger_only()).collect()
}

/// How many rows each table had, in the order of `SYSTEM_TABLES`.
pub type Counts = Vec<(&'static str, i64)>;

fn db(e: crate::db::Error) -> String {
    e.to_string()
}

/// Whether there is a row in any of a system's tables.
pub fn holds_data(conn: &Connection) -> Result<bool, String> {
    let any = SYSTEM_TABLES.map(|table| format!("EXISTS(SELECT 1 FROM {table})")).join(" OR ");
    conn.query_row(&format!("SELECT {any}"), [], |r| r.get(0)).map_err(db)
}

/// Copies every row of every table of a system from `from` to `to`, in one transaction on `to`: all of it arrives or `to` is
/// as it was. `to` must hold nothing, unless `replace` says this takes the place of what it holds. Both have been
/// through `store::setup`. Returns how many rows each table had.
pub fn copy_all(from: &Connection, to: &Connection, replace: bool) -> Result<Counts, String> {
    let postgres = to.engine() == Engine::Postgres;
    // One view of the source for the whole copy, whatever is written to it meanwhile.
    let _view = from.unchecked_transaction().map_err(db)?;
    if from.engine() == Engine::Postgres {
        from.execute_batch("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ").map_err(db)?;
    }
    let tx = to.unchecked_transaction().map_err(db)?;
    if postgres {
        // Postgres's triggers stay out of a bulk load: each row would bump the same few counters, and a row
        // changed again and again in one transaction costs the square of the times. What they keep is made
        // again below. (It also makes other servers' writes wait until the copy is in.) SQLite's cost little,
        // and index each record as it lands.
        for table in SYSTEM_TABLES {
            tx.execute_batch(&format!("ALTER TABLE {table} DISABLE TRIGGER USER")).map_err(db)?;
        }
    }
    if replace {
        for table in SYSTEM_TABLES.iter().rev() {
            tx.execute(&format!("DELETE FROM {table}"), []).map_err(db)?;
        }
    } else if holds_data(&tx)? {
        return Err("要写入的数据库里已经有内容，没有动它。要用来源整个替换它，请明确说替换（convert 命令加 --replace）".into());
    }
    let mut counts = vec![];
    for table in SYSTEM_TABLES {
        counts.push((table, copy_table(from, &tx, table).map_err(|e| format!("复制表 {table} 时出错：{e}"))?));
    }
    if postgres {
        for table in SYSTEM_TABLES {
            tx.execute_batch(&format!("ALTER TABLE {table} ENABLE TRIGGER USER")).map_err(db)?;
        }
    } else {
        // SQLite's triggers wrote each record that came in down as a change, after the changes that came with it
        // (`record_feed` is copied before `records`): they are the same changes again.
        let copied = from.last_id("record_feed").map_err(db)?.unwrap_or(0);
        tx.execute("DELETE FROM record_feed WHERE id > ?1", [copied]).map_err(db)?;
    }
    // Field indexes follow the collections, and those are other collections now. So does which of them search
    // leaves out (`search_skip` is made from the definitions, not copied): before the search index is made again,
    // so that it is made of the ones that came in.
    for (name, _) in tx.indexes().map_err(db)?.into_iter().filter(|(name, _)| name.starts_with("hc:")) {
        tx.execute(&format!("DROP INDEX \"{name}\""), []).map_err(db)?;
    }
    crate::changes::sync_all_indexes(&tx)?;
    crate::search::rebuild(&tx).map_err(db)?;
    // Every page any server has cached was made from what is gone, and every page depends on this counter.
    tx.execute("INSERT INTO epochs VALUES ('settings', 1) ON CONFLICT (key) DO UPDATE SET n = epochs.n + 1", []).map_err(db)?;
    // The proof, before any of it is kept: each table has the rows it had there, and every live record is indexed,
    // but for those of a collection search leaves out (`search: false`).
    let count = |conn: &Connection, of: &str| conn.query_row(&format!("SELECT count(*) FROM {of}"), [], |r| r.get::<_, i64>(0)).map_err(db);
    for table in SYSTEM_TABLES {
        let (theirs, ours) = (count(from, table)?, count(&tx, table)?);
        if theirs != ours {
            return Err(format!("表 {table} 复制后行数对不上：来源 {theirs} 行，这边 {ours} 行"));
        }
    }
    let (live, indexed) = (count(&tx, "records WHERE published IS NOT NULL AND collection NOT IN (SELECT collection FROM search_skip)")?, count(&tx, "search")?);
    if live != indexed {
        return Err(format!("搜索索引没有建全：线上记录 {live} 条，索引里 {indexed} 条"));
    }
    tx.commit().map_err(db)?;
    Ok(counts)
}

/// Copies every row of `tables` from `from` into `to`, where they are empty, in one transaction on `to`, and
/// checks each table arrived whole. For tables no trigger or index of ours looks after: the ledger's.
pub(crate) fn copy_tables(from: &Connection, to: &Connection, tables: &[&str]) -> Result<(), String> {
    let _view = from.unchecked_transaction().map_err(db)?;
    if from.engine() == Engine::Postgres {
        from.execute_batch("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ").map_err(db)?;
    }
    let tx = to.unchecked_transaction().map_err(db)?;
    for table in tables {
        let copied = copy_table(from, &tx, table).map_err(|e| format!("复制表 {table} 时出错：{e}"))?;
        let have: i64 = tx.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0)).map_err(db)?;
        if have != copied {
            return Err(format!("表 {table} 复制后行数对不上：来源 {copied} 行，这边 {have} 行"));
        }
    }
    tx.commit().map_err(db)
}

/// One table: every row, in the columns both databases have, and the numbering of its rows carried on.
fn copy_table(from: &Connection, to: &Connection, table: &str) -> Result<i64, String> {
    let theirs = from.columns(table).map_err(db)?;
    // `rowid` is how Postgres names keyless rows (`number_rows`): it is made there, not brought along.
    let columns: Vec<String> = to.columns(table).map_err(db)?.into_iter().filter(|c| c != "rowid" && theirs.contains(c)).collect();
    let names = columns.iter().map(|c| format!("\"{c}\"")).collect::<Vec<_>>().join(", ");
    // ponytail: every column is TEXT or INTEGER today, and Postgres hands both back as text SQLite stores right.
    // A BLOB would arrive as its `\x…` text and be kept as that; convert by the column's type if one is added.
    let row = format!("({})", vec!["?"; columns.len()].join(", "));
    let mut copied = 0;
    // Many rows to a statement: a trip to the server for each two hundred, not for each one.
    let mut write = |rows: &[Vec<Value>]| -> Result<(), String> {
        for some in rows.chunks(200) {
            let sql = format!("INSERT INTO {table}({names}) VALUES {}", vec![row.as_str(); some.len()].join(", "));
            to.execute(&sql, some.concat()).map_err(db)?;
        }
        copied += rows.len() as i64;
        Ok(())
    };
    // A page at a time, so a large table is never in memory whole: by rowid, in the order SQLite wrote the rows; on
    // Postgres from a cursor in the copy's one view.
    let n = columns.len();
    match from.engine() {
        Engine::Sqlite => {
            let mut last = i64::MIN;
            loop {
                let page: Vec<(i64, Vec<Value>)> = from
                    .prepare(&format!("SELECT rowid, {names} FROM {table} WHERE rowid > ?1 ORDER BY rowid LIMIT {PAGE}"))
                    .map_err(db)?
                    .query_map([last], |r| Ok((r.get(0)?, (1..=n).map(|i| r.get_ref(i).cloned()).collect::<crate::db::Result<Vec<_>>>()?)))
                    .map_err(db)?
                    .collect::<crate::db::Result<_>>()
                    .map_err(db)?;
                let Some((at, _)) = page.last() else { break };
                last = *at;
                write(&page.into_iter().map(|(_, v)| v).collect::<Vec<_>>())?;
            }
        }
        Engine::Postgres => {
            from.execute_batch(&format!("DECLARE hc_copy NO SCROLL CURSOR FOR SELECT {names} FROM {table}")).map_err(db)?;
            loop {
                let page: Vec<Vec<Value>> = from
                    .prepare(&format!("FETCH {PAGE} FROM hc_copy"))
                    .map_err(db)?
                    .query_map([], |r| (0..n).map(|i| r.get_ref(i).cloned()).collect())
                    .map_err(db)?
                    .collect::<crate::db::Result<_>>()
                    .map_err(db)?;
                if page.is_empty() {
                    break;
                }
                write(&page)?;
            }
            from.execute_batch("CLOSE hc_copy").map_err(db)?;
        }
    }
    if columns.iter().any(|c| c == "id") {
        // The next row gets a number no row has had: past the highest here, and past where the source had got to,
        // which is further when it has deleted rows.
        let highest: Option<i64> = to.query_row(&format!("SELECT max(id) FROM {table}"), [], |r| r.get(0)).map_err(db)?;
        if let Some(n) = from.last_id(table).map_err(db)?.max(highest) {
            to.set_last_id(table, n).map_err(db)?;
        }
    }
    Ok(copied)
}

/// Rows read at a time from a table being copied.
const PAGE: usize = 2000;

/// "1234 rows in all (records 120, versions 300)", said in Chinese: the tables that had rows.
pub fn summary(counts: &[(&str, i64)]) -> String {
    let each: Vec<String> = counts.iter().filter(|(_, n)| *n > 0).map(|(table, n)| format!("{table} {n}")).collect();
    format!("共 {} 行（{}）", counts.iter().map(|(_, n)| n).sum::<i64>(), each.join("、"))
}

/// Opens the environment's database at `target` and sets it up. When that is a Postgres database with nothing in
/// it and `file` is the SQLite database the environment has been in, everything moves across first (`adopt`).
pub fn open(target: &str, file: &Path) -> Result<Connection, String> {
    if !crate::db::is_postgres(target) {
        not_moved(file)?;
    }
    let conn = crate::store::connect(target).map_err(db)?;
    // Held from before the tables are made until the move is over: of two servers starting at once, the second
    // waits here and finds it all done.
    conn.lock().map_err(db)?;
    let conn = crate::store::setup(conn).map_err(|e| e.to_string())?;
    adopt(&conn, file)?;
    conn.unlock().map_err(db)?;
    Ok(conn)
}

/// An environment that moved to Postgres keeps its old file under another name (`adopt`). Opened on SQLite again
/// it would start empty and look wiped: that is a missing HC_DATABASE_URL, not a new environment.
pub(crate) fn not_moved(file: &Path) -> Result<(), String> {
    match moved_away(file).filter(|_| !file.exists()) {
        Some(kept) => Err(format!(
            "这个环境已经搬到 Postgres 了：数据目录里没有现用的 SQLite 文件，只有搬走前留下的 {}。启动时要设 HC_DATABASE_URL 指向那个 Postgres。真要回到 SQLite，先在设着 HC_DATABASE_URL 时做一次备份，再去掉它，用 cms-harness convert <Postgres 地址> 把内容转回来。",
            kept.display()
        )),
        None => Ok(()),
    }
}

/// The copy `adopt` left beside `file` when the environment moved to Postgres, if there is one.
fn moved_away(file: &Path) -> Option<PathBuf> {
    let stem = file.file_stem()?.to_string_lossy().into_owned();
    let mut kept: Vec<PathBuf> = std::fs::read_dir(file.parent()?)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(&format!("{stem}.before-postgres-"))))
        .collect();
    kept.sort();
    kept.pop()
}

/// The move the environment makes by itself: `to` is Postgres and holds nothing, `file` is a SQLite database that
/// holds something. Everything is copied, stderr is told, and the file is kept under a name nothing opens again.
/// Anything else, and nothing is copied. A failure leaves `to` empty and the file as it was.
pub fn adopt(to: &Connection, file: &Path) -> Result<(), String> {
    if to.engine() != Engine::Postgres || !file.is_file() {
        return Ok(());
    }
    let shown = file.display();
    if holds_data(to)? {
        // Which of the two is the environment is not for this to guess: Postgres was chosen and is used. Said every
        // time, so that content left behind in the file is not taken for lost.
        eprintln!("注意：现在用的是 HC_DATABASE_URL 指向的 Postgres，它里面已经有内容，所以没有转换；数据目录里的 SQLite 文件 {shown} 没有被用到。要用它整个替换 Postgres 里的内容，运行 cms-harness convert {shown} --replace；不再需要就把它移走。");
        return Ok(());
    }
    // Opened as starting on it would have: with today's tables, whatever version wrote it.
    let from = crate::store::open(&file.to_string_lossy()).map_err(|e| format!("打不开数据目录里的 SQLite 文件 {shown}：{e}"))?;
    if !holds_data(&from)? {
        return Ok(());
    }
    eprintln!("数据库选的是 Postgres（HC_DATABASE_URL），它还是空的，而 {shown} 里有这个环境的内容：正在把全部内容复制过去……");
    let started = std::time::Instant::now();
    let counts = copy_all(&from, to, false).map_err(|e| {
        format!("把 {shown} 的内容转到 Postgres 没有成功：{e}。Postgres 里什么都没留下，SQLite 文件原样没动；解决后重新启动会再转一次，去掉 HC_DATABASE_URL 则继续用 SQLite。")
    })?;
    eprintln!("转好了：{}，用时 {:.1} 秒。", summary(&counts), started.elapsed().as_secs_f64());
    let stamp: String = to.query_row("SELECT strftime('%Y%m%d-%H%M%S', 'now')", [], |r| r.get(0)).map_err(db)?;
    let kept = file.with_extension(format!("before-postgres-{stamp}.db"));
    // Its log folded in and the file closed, so the one file is the whole copy.
    let moved = from.checkpoint().map_err(db).and_then(|()| {
        drop(from);
        std::fs::rename(file, &kept).map_err(|e| e.to_string())
    });
    match moved {
        Ok(()) => eprintln!("原来的 SQLite 文件留作转换前的副本，改名为 {}。从现在起这个环境用 Postgres。", kept.display()),
        Err(e) => eprintln!("从现在起这个环境用 Postgres。原来的 SQLite 文件没能改名（{e}）：它还在 {shown}，不再使用。"),
    }
    Ok(())
}

/// `cms-harness convert <source>`: everything of a system from `source`, a `postgres://…` address or the path of a SQLite
/// file, into `to`. With `replace`, what `to` holds is saved first, as a restore saves it: the rows each table
/// had, and where that copy went.
pub fn pull(source: &str, ledger: &Connection, to: &Connection, data_dir: &Path, replace: bool) -> Result<(Counts, Option<PathBuf>), String> {
    let address = crate::db::is_postgres(source);
    // An address holds a password: it is not said back.
    let shown = if address { "来源的 Postgres 数据库".to_string() } else { format!(" SQLite 文件 {source}") };
    // Opening a path that is not there would make an empty database of it.
    if !address && !Path::new(source).is_file() {
        return Err(format!("找不到{shown}"));
    }
    let from = crate::store::open(source).map_err(|e| format!("打不开{shown}：{e}"))?;
    let saved = if replace && holds_data(to)? { Some(crate::backup::safety_copy(ledger, to, data_dir)?) } else { None };
    Ok((copy_all(&from, to, replace)?, saved))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On SQLite, and on Postgres when `HC_TEST_DATABASE_URL` names a server.
    #[test]
    fn every_table_setup_makes_is_copied_or_made_again() {
        let mut databases = vec![Connection::open_in_memory().unwrap()];
        if let Ok(url) = std::env::var("HC_TEST_DATABASE_URL") {
            databases.push(Connection::open_scratch(&url).unwrap());
        }
        for conn in databases {
            let conn = crate::store::setup(conn).unwrap();
            let mut copied = SYSTEM_TABLES.to_vec();
            copied.sort();
            let made: Vec<String> = conn.tables().unwrap().into_iter().filter(|t| !t.starts_with("search") && t != "epochs").collect();
            assert_eq!(made, copied, "a new table of a system goes into SYSTEM_TABLES, after the tables it points at");
            assert!(!holds_data(&conn).unwrap(), "setting up puts no rows in");
            // What `copy_table` counts on: a row's own number is called `id`, and nothing is a BLOB.
            if conn.engine() == Engine::Sqlite {
                let odd: i64 = conn.query_row("SELECT count(*) FROM sqlite_master m, pragma_table_info(m.name) c WHERE m.type = 'table' AND m.name NOT LIKE 'search%' AND m.name NOT LIKE 'sqlite_%' AND (upper(c.type) NOT IN ('TEXT', 'INTEGER') OR (c.pk = 1 AND c.type = 'INTEGER' AND c.name != 'id'))", [], |r| r.get(0)).unwrap();
                assert_eq!(odd, 0);
            }
        }
    }

    #[test]
    fn every_table_of_the_ledger_is_listed() {
        let conn = crate::store::setup_ledger(Connection::open_in_memory().unwrap()).unwrap();
        let mut listed = LEDGER_TABLES.to_vec();
        listed.sort();
        assert_eq!(conn.tables().unwrap(), listed, "a new table of the ledger goes into LEDGER_TABLES, after the tables it points at");
        assert!(!conn.tables().unwrap().iter().any(|t| t == "records"), "the ledger holds no system's data");
    }
}
