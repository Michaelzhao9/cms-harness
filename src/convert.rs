//! The tables an environment's databases hold, and copying them from one SQLite database to another: what moves
//! the ledger out of an environment from before systems (`store::write_ledger`).

use crate::db::{Connection, Value};

/// Every table of a system that holds what people made or did, each before the ones that point at it.
/// `store::setup` makes them all, and a test holds this list to that. Not here, because triggers keep them from
/// these and they are made again rather than copied: the full-text index (`search`…) and the page cache's
/// counters (`epochs`). What only matters for a while moves too, so the environment goes on where it was: the
/// failed logins being counted (an address that was locked out stays so for its quarter of an hour), and when
/// each timer last ran (`timer_runs`: without it every timer would count as new, and a time that came due during
/// the move be skipped). `site_settings` and `known_devices` are in the ledger as well: the ledger's rows of them
/// are the harness's (`store::LEDGER_ROWS`: its two settings, admins' browsers), a system's the system's.
pub const SYSTEM_TABLES: [&str; 37] = [
    "collections", "record_feed", "records", "views", "site_files", "site_settings", "options", "members", "member_sessions",
    "member_attempts", "notes", "releases", "versions", "url_history", "schedules", "fn_log", "hooks", "hook_outbox", "timer_runs", "fn_waits", "fn_asks", "fn_secrets",
    "known_devices", "publish_requests", "routine_state", "routine_runs", "member_files", "file_uses", "services", "hand_edits",
    "surface_assistants", "member_connections", "assistant_notes", "app_history", "own_commits", "runs_to_check", "recognize_runs",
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

fn db(e: crate::db::Error) -> String {
    e.to_string()
}

/// Copies every row of `tables` from `from` into `to`, where they are empty, in one transaction on `to`, and
/// checks each table arrived whole. For tables no trigger or index of ours looks after: the ledger's.
pub(crate) fn copy_tables(from: &Connection, to: &Connection, tables: &[&str]) -> Result<(), String> {
    let _view = from.unchecked_transaction().map_err(db)?;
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
    // An old database may have a `rowid` column (older versions gave keyless tables one): it is not brought along.
    let columns: Vec<String> = to.columns(table).map_err(db)?.into_iter().filter(|c| c != "rowid" && theirs.contains(c)).collect();
    let names = columns.iter().map(|c| format!("\"{c}\"")).collect::<Vec<_>>().join(", ");
    let row = format!("({})", vec!["?"; columns.len()].join(", "));
    let mut copied = 0;
    // Many rows to a statement.
    let mut write = |rows: &[Vec<Value>]| -> Result<(), String> {
        for some in rows.chunks(200) {
            let sql = format!("INSERT INTO {table}({names}) VALUES {}", vec![row.as_str(); some.len()].join(", "));
            to.execute(&sql, some.concat()).map_err(db)?;
        }
        copied += rows.len() as i64;
        Ok(())
    };
    // A page at a time, so a large table is never in memory whole: by rowid, in the order SQLite wrote the rows.
    let n = columns.len();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_table_setup_makes_is_listed() {
        let conn = crate::store::setup(Connection::open_in_memory().unwrap()).unwrap();
        let mut copied = SYSTEM_TABLES.to_vec();
        copied.sort();
        let made: Vec<String> = conn.tables().unwrap().into_iter().filter(|t| !t.starts_with("search") && t != "epochs").collect();
        assert_eq!(made, copied, "a new table of a system goes into SYSTEM_TABLES, after the tables it points at");
        // What `copy_table` counts on: a row's own number is called `id`.
        let odd: i64 = conn.query_row("SELECT count(*) FROM sqlite_master m, pragma_table_info(m.name) c WHERE m.type = 'table' AND m.name NOT LIKE 'search%' AND m.name NOT LIKE 'sqlite_%' AND c.pk = 1 AND c.type = 'INTEGER' AND c.name != 'id'", [], |r| r.get(0)).unwrap();
        assert_eq!(odd, 0);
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
