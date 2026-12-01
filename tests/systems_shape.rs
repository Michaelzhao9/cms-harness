//! The harness as a container of systems: one system, `site`, and the harness's ledger beside it, in a database
//! of its own.
mod common;

#[test]
fn the_one_system_is_site() {
    let app = common::app();
    let site = app.system("site").expect("an environment has system `site`");
    assert_eq!(site.name, "site");
    assert!(app.system("other").is_none(), "no system is made by asking for it");
    assert_eq!(app.systems().into_iter().map(|s| s.name.clone()).collect::<Vec<_>>(), ["site"]);
}

#[test]
fn the_ledger_and_site_are_apart() {
    let app = common::app();
    app.ledger().conn().execute("INSERT INTO site_settings (key, value) VALUES ('shape', 'ledger')", []).unwrap();
    let site = app.system("site").unwrap();
    let seen = |conn: &cms_harness::db::Connection| conn.query_row("SELECT count(*) FROM site_settings WHERE key = 'shape'", [], |r| r.get::<_, i64>(0)).unwrap();
    // One at a time: a database in memory has no readers, and a read holds its writer.
    let in_ledger = seen(&app.ledger().read());
    let in_site = seen(&site.read());
    let in_app = seen(&app.read());
    assert_eq!((in_ledger, in_site, in_app), (1, 0, 0), "`app.read()` is system `site`, not the ledger");
    // The ledger's tables are nowhere in the system, and the system's nowhere in the ledger.
    assert!(site.read().query_row("SELECT count(*) FROM admins", [], |r| r.get::<_, i64>(0)).is_err());
    assert!(app.ledger().read().query_row("SELECT count(*) FROM records", [], |r| r.get::<_, i64>(0)).is_err());
    // Each has its own count of writes: a write to the ledger does not outdate the site's pages.
    let before = app.cache.writes();
    drop(app.ledger().conn());
    assert_eq!(app.cache.writes(), before);
}

#[test]
fn what_belongs_to_one_database_lives_on_its_system() {
    let app = common::app();
    let site = app.system("site").unwrap();
    // The app's own handles are the system's: the same page cache, the same functions known to write.
    assert!(std::ptr::eq(&app.cache, &site.cache));
    assert!(std::ptr::eq(&app.fn_writes, &site.fn_writes));
    assert!(std::ptr::eq(&app.fn_turns, &site.fn_turns));
    assert!(std::ptr::eq(&app.feed_at, &site.feed_at));
    assert!(std::ptr::eq(&app.many_langs, &site.many_langs));
    // A write on the system's writer is counted by the system's page cache when the writer is let go.
    let before = site.cache.writes();
    drop(site.conn());
    assert!(site.cache.writes() > before);
}
