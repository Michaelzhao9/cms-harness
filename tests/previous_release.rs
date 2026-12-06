//! The rule that lets an environment go back a version without putting an older database back: the last release
//! still works on a data folder this version has opened and written to. The folder is one that release made, as an
//! upgraded environment's is. Runs only when `HC_PREVIOUS_BINARY` names that release's program (CI downloads it);
//! otherwise it passes without checking.
//!
//! Across 0.6.2 this was another test: that release changed how a data folder is kept (one database became the
//! ledger and system `site`), the release before it could not read the folder afterwards, and going back was by the
//! backup taken before the conversion. A release that does such a thing again says so in `release.json` (`back_to`
//! is its own version) and changes this test for that one release.
// ponytail: SQLite only, as the harness's own databases are.
mod common;
use common::*;
use serde_json::json;
use std::path::Path;
use std::time::{Duration, Instant};

/// Stops the old program when the test ends, however it ends.
struct Running(std::process::Child);
impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn run(program: &str, dir: &Path, args: &[&str]) -> std::process::Output {
    std::process::Command::new(program)
        .args(args)
        .env("HC_DATA", dir)
        .env("HC_ADMIN_PASSWORD", "secret-pass")
        .env_remove("HC_DB")
        .env_remove("HC_DATABASE_URL")
        .env_remove("HC_TLS")
        .output()
        .unwrap_or_else(|e| panic!("could not run {program}: {e}"))
}

#[tokio::test]
async fn the_previous_release_serves_a_data_folder_this_version_wrote() {
    let Ok(previous) = std::env::var("HC_PREVIOUS_BINARY") else {
        eprintln!("HC_PREVIOUS_BINARY is not set: not checked.");
        return;
    };
    let dir = common::scratch::root().join(format!("cms-harness-previous-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // A data folder the last release made, with an admin it made.
    let made = run(&previous, &dir, &["admin", "owner@test", "builder"]);
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    // This version opens it (setting up only adds) and writes the site's content into it, as after an upgrade.
    {
        let env = cms_harness::store::open_environment(&dir, &dir.join("harness.db")).unwrap();
        let app = cms_harness::App::new(env.ledger, env.site, dir.clone(), "http://127.0.0.1:4200".into(), "测试站".into());
        news(&app);
        ok(&app, &builder(), "update_collection", json!({ "name": "news", "public_read": true, "note": "公开" }));
        ok(&app, &builder(), "create_record", json!({ "collection": "news", "note": "n", "data": { "title": "开业", "slug": "open" } }));
        ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "note": "首页", "content": "{% for n in collection('news') %}[{{ n.title }}]{% endfor %}" }));
        publish_all(&app);
        app.conn().checkpoint().unwrap();
    }

    // Going back: the last release on that folder, on a port nothing else has.
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let origin = format!("http://127.0.0.1:{port}");
    let child = std::process::Command::new(&previous)
        .env("HC_DATA", &dir)
        .env("HC_HOST", "127.0.0.1")
        .env("HC_PORT", port.to_string())
        .env("HC_ORIGIN", &origin)
        .env_remove("HC_DB")
        .env_remove("HC_DATABASE_URL")
        .env_remove("HC_TLS")
        .spawn()
        .unwrap_or_else(|e| panic!("could not start {previous}: {e}"));
    let mut running = Running(child);
    // Asked as a browser would: the entry protection turns script tools away.
    let client = reqwest::Client::builder()
        .user_agent("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36")
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let started = Instant::now();
    let home = loop {
        if let Ok(Some(status)) = running.0.try_wait() {
            panic!("the previous release stopped as it started ({status}): it cannot read what this version made of its data folder");
        }
        match client.get(&origin).send().await {
            Ok(r) => break r,
            Err(_) if started.elapsed() < Duration::from_secs(30) => tokio::time::sleep(Duration::from_millis(200)).await,
            Err(e) => panic!("the previous release never answered: {e}"),
        }
    };
    assert_eq!(home.status(), 200);
    assert!(home.text().await.unwrap().contains("[开业]"), "the page reads the record this version wrote");
    let api = client.get(format!("{origin}/api/v1/content/news")).send().await.unwrap();
    assert_eq!(api.status(), 200);
    assert!(api.text().await.unwrap().contains("开业"), "the content API reads it too");
    // The admin it made signs in again.
    let login = client.post(format!("{origin}/admin/login")).form(&[("email", "owner@test"), ("password", "secret-pass")]).send().await.unwrap();
    assert_eq!(login.status(), 303, "{}", login.text().await.unwrap_or_default());
    drop(running);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A data folder whose content the last release moved into the system's own database (`cms-harness move-content`,
/// since 0.6.2) is an installed state: this version opens it with no command, serves what is there, and a record it
/// publishes is in the system's own table. Runs only when `HC_PREVIOUS_BINARY` is set, as above.
#[tokio::test]
async fn a_data_folder_the_previous_release_moved_is_opened_and_written_here() {
    let Ok(previous) = std::env::var("HC_PREVIOUS_BINARY") else {
        eprintln!("HC_PREVIOUS_BINARY is not set: not checked.");
        return;
    };
    let dir = common::scratch::root().join(format!("cms-harness-previous-moved-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let made = run(&previous, &dir, &["admin", "owner@test", "builder"]);
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    {
        let env = cms_harness::store::open_environment(&dir, &dir.join("harness.db")).unwrap();
        let app = cms_harness::App::new(env.ledger, env.site, dir.clone(), "http://127.0.0.1:4200".into(), "测试站".into());
        news(&app);
        ok(&app, &builder(), "update_collection", json!({ "name": "news", "public_read": true, "note": "公开" }));
        ok(&app, &builder(), "create_record", json!({ "collection": "news", "note": "n", "data": { "title": "开业", "slug": "open" } }));
        ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "note": "首页", "content": "{% for n in collection('news') %}[{{ n.title }}]{% endfor %}" }));
        publish_all(&app);
        app.conn().checkpoint().unwrap();
    }
    // The last release moves the content, as its command does on an installed folder.
    let moved = run(&previous, &dir, &["move-content", "site"]);
    assert!(moved.status.success(), "{}{}", String::from_utf8_lossy(&moved.stdout), String::from_utf8_lossy(&moved.stderr));
    let own = |sql: &str| -> Vec<String> {
        let there = cms_harness::db::Connection::open(dir.join("systems/site/app.db")).unwrap();
        let mut st = there.prepare(sql).unwrap();
        st.query_map([], |r| r.get::<_, String>(0)).unwrap().map(Result::unwrap).collect()
    };
    assert_eq!(own("SELECT title FROM news ORDER BY id"), ["开业"], "the last release put the live record in the system's own table");

    // This version on that folder: what is there is served, and a record published here is in the own table too.
    let env = cms_harness::store::open_environment(&dir, &dir.join("harness.db")).unwrap();
    let app = cms_harness::App::new(env.ledger, env.site, dir.clone(), "http://127.0.0.1:4200".into(), "测试站".into());
    assert!(cms_harness::owncoll::moved::is_moved(&app.conn()).unwrap(), "this version sees the content as moved");
    assert!(get_text(&app, "/").await.contains("[开业]"));
    ok(&app, &builder(), "create_record", json!({ "collection": "news", "note": "n", "data": { "title": "搬后", "slug": "after" } }));
    publish_all(&app);
    let home = get_text(&app, "/").await;
    assert!(home.contains("[开业]") && home.contains("[搬后]"), "{home}");
    assert_eq!(own("SELECT title FROM news ORDER BY id"), ["开业", "搬后"], "what this version published is in the system's own table");
    // A row another program writes there goes live here.
    cms_harness::db::Connection::open(dir.join("systems/site/app.db")).unwrap().execute("INSERT INTO news(title, _slug) VALUES ('别的程序', 'other')", []).unwrap();
    let started = Instant::now();
    while !get_text(&app, "/").await.contains("[别的程序]") {
        assert!(started.elapsed() < Duration::from_secs(10), "a row another program wrote did not go live");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    drop(app);
    let _ = std::fs::remove_dir_all(&dir);
}
