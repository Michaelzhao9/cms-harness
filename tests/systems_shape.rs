//! The harness as a container of systems, as it stands after the first step: one system, `site`, over the one
//! database, and the ledger on that same database until it gets a file of its own.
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
fn the_ledger_and_site_see_the_same_data_for_now() {
    let app = common::app();
    app.ledger().conn().execute("INSERT INTO site_settings (key, value) VALUES ('shape', 'ledger')", []).unwrap();
    let site = app.system("site").unwrap();
    let seen: String = site.read().query_row("SELECT value FROM site_settings WHERE key = 'shape'", [], |r| r.get(0)).unwrap();
    assert_eq!(seen, "ledger");
    let seen: String = app.read().query_row("SELECT value FROM site_settings WHERE key = 'shape'", [], |r| r.get(0)).unwrap();
    assert_eq!(seen, "ledger", "`app.read()` is system `site`");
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
