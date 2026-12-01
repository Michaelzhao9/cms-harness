mod common;
use cms_harness::store;

#[test]
fn creates_all_tables_and_is_idempotent() {
    let conn = common::store();
    let names = conn.tables().unwrap();
    // The full-text index is FTS5's five tables on SQLite and two tables of this project's own on Postgres; on
    // both, the list of collections left out of it.
    let search: &[&str] = match conn.engine() {
        cms_harness::db::Engine::Sqlite => &["search", "search_config", "search_content", "search_data", "search_docsize", "search_idx", "search_skip"],
        cms_harness::db::Engine::Postgres => &["search", "search_skip", "search_stale"],
    };
    let mut expected = vec!["assistant_notes", "collections", "epochs", "file_uses", "fn_log", "hand_edits", "hook_outbox", "hooks", "known_devices", "member_attempts", "member_connections", "member_files", "member_sessions", "members", "notes", "options", "publish_requests", "record_feed", "records", "releases", "routine_runs", "routine_state", "schedules", "services", "site_files", "site_settings", "surface_assistants", "timer_runs", "url_history", "versions", "views"];
    expected.extend(search);
    expected.sort();
    assert_eq!(names, expected, "a system's database holds nothing of the ledger's");
    conn.execute_batch(store::SYSTEM_SCHEMA).unwrap(); // second run must not fail
    // The ledger: its own tables, and two that both kinds have (a system's rows of them are the system's).
    let ledger = common::ledger();
    assert_eq!(ledger.tables().unwrap(), ["admin_sessions", "admins", "api_keys", "connections", "known_devices", "llm_settings", "login_attempts", "preview_tokens", "shield_blocked", "shield_events", "site_settings", "skill_files", "skills", "systems", "web_search"]);
    ledger.execute_batch(store::LEDGER_SCHEMA).unwrap();
}

#[test]
fn record_ids_are_never_reused() {
    let conn = common::store();
    conn.execute("INSERT INTO records(collection, draft) VALUES('a', '{}')", []).unwrap();
    conn.execute("DELETE FROM records", []).unwrap();
    let id: i64 = conn.query_row("INSERT INTO records(collection, draft) VALUES('a', '{}') RETURNING id", [], |r| r.get(0)).unwrap();
    assert_eq!(id, 2);
}

#[test]
fn legacy_site_settings_move_into_published_options() {
    let path = std::env::temp_dir().join(format!("cms-harness-legacy-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&path);
    {
        let conn = cms_harness::db::Connection::open(&path).unwrap();
        conn.execute_batch("CREATE TABLE site_settings(key TEXT PRIMARY KEY, value TEXT NOT NULL);
            INSERT INTO site_settings VALUES ('import_map', '{\"imports\":{\"react\":\"https://esm.sh/react@19\"}}');").unwrap();
    }
    let conn = store::open(path.to_str().unwrap()).unwrap();
    let live = cms_harness::changes::setting(&conn, "import_map", false);
    assert_eq!(live["imports"]["react"], "https://esm.sh/react@19");
    let left: i64 = conn.query_row("SELECT count(*) FROM site_settings", [], |r| r.get(0)).unwrap();
    assert_eq!(left, 0);
    drop(conn);
    let _ = std::fs::remove_file(&path);
}
