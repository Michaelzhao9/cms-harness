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

/// One visitor's call of `path`, answered by the harness in this process, from an address of its own.
async fn ask(app: &cms_harness::Shared, path: &str) -> u16 {
    use tower::ServiceExt;
    static PEER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
    let n = PEER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let peer: std::net::SocketAddr = format!("10.9.{}.{}:4000", n / 250 % 250, 1 + n % 250).parse().unwrap();
    let req = axum::http::Request::get(path)
        .header(axum::http::header::USER_AGENT, "Mozilla/5.0 Chrome/130.0 Safari/537.36")
        .extension(axum::extract::ConnectInfo(peer))
        .body(axum::body::Body::empty())
        .unwrap();
    cms_harness::api::router(app.clone()).oneshot(req).await.unwrap().status().as_u16()
}

/// Sixteen runs of system `shop`'s `/s/_fn/add` asked at once while the test holds its writer, so that they share
/// batches; each must be answered 200.
async fn sixteen_at_once(app: &cms_harness::Shared, tag: &str) {
    let shop = app.system("shop").unwrap();
    let held = shop.conn();
    let tasks: Vec<_> = (0..16).map(|i| {
        let (app, path) = (app.clone(), format!("/s/_fn/add?t={tag}{i}"));
        tokio::spawn(async move { ask(&app, &path).await })
    }).collect();
    tokio::time::sleep(Duration::from_millis(300)).await;
    drop(held);
    for t in tasks {
        assert_eq!(t.await.unwrap(), 200);
    }
}

/// The live titles of `shop`'s `items` here (data.db) and in its own database, by id.
fn shop_both(dir: &Path) -> (Vec<String>, Vec<String>) {
    let read = |file: &str, sql: &str| -> Vec<String> {
        let c = cms_harness::db::Connection::open(dir.join("systems/shop").join(file)).unwrap();
        let mut st = c.prepare(sql).unwrap();
        st.query_map([], |r| r.get::<_, String>(0)).unwrap().map(Result::unwrap).collect()
    };
    (
        read("data.db", "SELECT id || ' ' || json_extract(published, '$.title') FROM records WHERE collection = 'items' AND published IS NOT NULL ORDER BY id"),
        read("app.db", "SELECT id || ' ' || title FROM items ORDER BY id"),
    )
}

/// A data folder the last release made and this version then opened (an upgrade, its floor still the last
/// release's), in which this version made system `shop`: its content in its own database from its first moment, and
/// function runs wrote it in batches committed on both sides at once (`_hc_batch` there, `own_sent`, `own_batch`,
/// `own_reserved` here, numbers set aside there). Going back, the last release serves it and writes to it: a
/// visitor's function run, and a row another program adds there before the next run. This version then opens it
/// again: both sides read alike, and its batches go on. Runs only when `HC_PREVIOUS_BINARY` is set, as above.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn the_previous_release_serves_and_writes_a_system_this_version_made_with_its_content_in_its_own_database() {
    let Ok(previous) = std::env::var("HC_PREVIOUS_BINARY") else {
        eprintln!("HC_PREVIOUS_BINARY is not set: not checked.");
        return;
    };
    let dir = common::scratch::root().join(format!("cms-harness-previous-made-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let made = run(&previous, &dir, &["admin", "owner@test", "builder"]);
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    let open = || {
        let env = cms_harness::store::open_environment(&dir, &dir.join("harness.db")).unwrap();
        let app = cms_harness::App::new(env.ledger, env.site, dir.clone(), "http://127.0.0.1:4200".into(), "测试站".into());
        cms_harness::systems::open_all(&app).unwrap();
        app
    };
    {
        let app = open();
        assert!(!cms_harness::owncoll::moved::is_moved(&app.site().read()).unwrap(), "the site the last release made is not converted");
        let owner = cms_harness::auth::Actor { name: "owner@test".into(), ..builder() };
        ok(&app, &owner, "create_system", json!({ "name": "shop", "title": "店", "note": "x" }));
        ok(&app, &owner, "set_end", json!({ "system": "shop", "name": "s", "title": "店面", "note": "x" }));
        ok(&app, &owner, "create_collection", json!({ "system": "shop", "name": "items", "title": "货", "public_read": true, "fields": [{ "name": "title", "title": "名", "type": "text" }], "note": "x" }));
        ok(&app, &owner, "write_site_file", json!({ "system": "shop", "path": "s/index.html", "content": "{% for i in collection('items') %}[{{ i.title }}]{% endfor %}", "note": "x" }));
        ok(&app, &owner, "write_site_file", json!({ "system": "shop", "path": "s/_fn/add.js", "content": "export default function (req) { return db.create('items', { title: req.query.t }) }", "note": "x" }));
        ok(&app, &owner, "publish", json!({ "system": "shop", "note": "x" }));
        let shop = app.system("shop").unwrap();
        assert!(cms_harness::owncoll::moved::is_moved(&shop.read()).unwrap(), "a system made here starts in its own database");
        shop.fn_writes.lock().unwrap().insert("/s/_fn/add".to_string());
        shop.fn_quick.lock().unwrap().insert("/s/_fn/add".to_string());
        sixteen_at_once(&app, "新").await;
        let (at_once, _) = shop.moved_commits();
        assert!(at_once > 0, "batches committed on both sides at once");
        let setting = |k: &str| shop.read().query_row("SELECT count(*) FROM site_settings WHERE key = ?1", [k], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!((setting("own_batch"), setting("own_reserved")), (1, 1));
        let (here, there) = shop_both(&dir);
        assert_eq!(here.len(), 16);
        assert_eq!(here, there);
        shop.conn().checkpoint().unwrap();
        app.conn().checkpoint().unwrap();
    }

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
    let client = reqwest::Client::builder()
        .user_agent("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36")
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let started = Instant::now();
    let page = loop {
        if let Ok(Some(status)) = running.0.try_wait() {
            panic!("the previous release stopped as it started ({status}): it cannot read what this version made of its data folder");
        }
        match client.get(format!("{origin}/s/")).send().await {
            Ok(r) => break r,
            Err(_) if started.elapsed() < Duration::from_secs(30) => tokio::time::sleep(Duration::from_millis(200)).await,
            Err(e) => panic!("the previous release never answered: {e}"),
        }
    };
    assert_eq!(page.status(), 200);
    let page = page.text().await.unwrap();
    assert!((0..16).all(|i| page.contains(&format!("[新{i}]"))), "the last release serves what this version's batches wrote: {page}");
    let run_there = |t: &'static str| {
        let (client, origin) = (client.clone(), origin.clone());
        async move {
            let r = client.get(format!("{origin}/s/_fn/add?t={t}")).send().await.unwrap();
            assert_eq!(r.status(), 200, "{}", r.text().await.unwrap_or_default());
        }
    };
    run_there("旧一").await;
    // Another program's row there, which the last release's next write takes in.
    cms_harness::db::Connection::open(dir.join("systems/shop/app.db")).unwrap().execute("INSERT INTO items(title) VALUES ('别的程序')", []).unwrap();
    run_there("旧二").await;
    let page = client.get(format!("{origin}/s/")).send().await.unwrap().text().await.unwrap();
    assert!(page.contains("[旧一]") && page.contains("[旧二]") && page.contains("[别的程序]"), "{page}");
    drop(running);

    // This version again: both sides alike, nothing lost or doubled, and its batches go on.
    let app = open();
    cms_harness::systems::starting(&app);
    let (here, there) = shop_both(&dir);
    assert_eq!(here, there);
    assert_eq!(here.len(), 19, "{here:?}");
    let shop = app.system("shop").unwrap();
    shop.fn_writes.lock().unwrap().insert("/s/_fn/add".to_string());
    shop.fn_quick.lock().unwrap().insert("/s/_fn/add".to_string());
    sixteen_at_once(&app, "再").await;
    let (here, there) = shop_both(&dir);
    assert_eq!(here, there);
    assert_eq!(here.len(), 35, "{here:?}");
    drop(app);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A data folder this version makes new: its site keeps its content in its own database from its first moment, and
/// its floor is the version that made it (`upgrade::made`). Made by this build, numbered as the last release is, the
/// last release starts on it, serves the site, runs a function that writes there, and this version reads it all back
/// alike. Made as a later release makes it (`open_environment_as` with a later number), the last release refuses to
/// start on it, saying so. Runs only when `HC_PREVIOUS_BINARY` is set, as above.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_data_folder_this_version_makes_new_is_served_by_the_previous_release_only_below_its_floor() {
    let Ok(previous) = std::env::var("HC_PREVIOUS_BINARY") else {
        eprintln!("HC_PREVIOUS_BINARY is not set: not checked.");
        return;
    };
    let dir = common::scratch::root().join(format!("cms-harness-previous-new-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let open = || {
        let env = cms_harness::store::open_environment(&dir, &dir.join("harness.db")).unwrap();
        let app = cms_harness::App::new(env.ledger, env.site, dir.clone(), "http://127.0.0.1:4200".into(), "测试站".into());
        cms_harness::systems::open_all(&app).unwrap();
        app
    };
    {
        let app = open();
        cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
        assert!(cms_harness::owncoll::moved::is_moved(&app.site().read()).unwrap(), "a new folder's site starts in its own database");
        news(&app);
        ok(&app, &builder(), "update_collection", json!({ "name": "news", "public_read": true, "note": "公开" }));
        ok(&app, &builder(), "create_record", json!({ "collection": "news", "note": "n", "data": { "title": "开业", "slug": "open" } }));
        ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "note": "首页", "content": "{% for n in collection('news') %}[{{ n.title }}]{% endfor %}" }));
        ok(&app, &builder(), "write_site_file", json!({ "path": "_fn/add.js", "note": "函数", "content": "export default function (req) { return db.create('news', { title: req.query.t, slug: req.query.t }) }" }));
        publish_all(&app);
        app.site().conn().checkpoint().unwrap();
    }

    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let origin = format!("http://127.0.0.1:{port}");
    let serve = |dir: &Path| {
        std::process::Command::new(&previous)
            .env("HC_DATA", dir)
            .env("HC_HOST", "127.0.0.1")
            .env("HC_PORT", port.to_string())
            .env("HC_ORIGIN", &origin)
            .env_remove("HC_DB")
            .env_remove("HC_DATABASE_URL")
            .env_remove("HC_TLS")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap_or_else(|e| panic!("could not start {previous}: {e}"))
    };
    let mut running = Running(serve(&dir));
    let client = reqwest::Client::builder()
        .user_agent("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36")
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let started = Instant::now();
    let home = loop {
        if let Ok(Some(status)) = running.0.try_wait() {
            panic!("the previous release stopped as it started ({status}) on a folder this build made");
        }
        match client.get(&origin).send().await {
            Ok(r) => break r,
            Err(_) if started.elapsed() < Duration::from_secs(30) => tokio::time::sleep(Duration::from_millis(200)).await,
            Err(e) => panic!("the previous release never answered: {e}"),
        }
    };
    assert_eq!(home.status(), 200);
    assert!(home.text().await.unwrap().contains("[开业]"));
    let r = client.get(format!("{origin}/_fn/add?t=旧的")).send().await.unwrap();
    assert_eq!(r.status(), 200, "{}", r.text().await.unwrap_or_default());
    let page = client.get(&origin).send().await.unwrap().text().await.unwrap();
    assert!(page.contains("[开业]") && page.contains("[旧的]"), "{page}");
    drop(running);
    {
        let app = open();
        cms_harness::systems::starting(&app);
        let there: Vec<String> = {
            let c = cms_harness::db::Connection::open(dir.join("systems/site/app.db")).unwrap();
            let mut st = c.prepare("SELECT title FROM news ORDER BY id").unwrap();
            st.query_map([], |r| r.get::<_, String>(0)).unwrap().map(Result::unwrap).collect()
        };
        assert_eq!(there, ["开业", "旧的"], "what the last release wrote is in the site's own database");
        let v = ok(&app, &reader(), "query_records", json!({ "collection": "news", "sort": "id", "limit": 10 }));
        let here: Vec<&str> = v["items"].as_array().unwrap().iter().map(|r| r["data"]["title"].as_str().unwrap()).collect();
        assert_eq!(here, ["开业", "旧的"]);
    }
    let _ = std::fs::remove_dir_all(&dir);

    // As a later release makes it: its floor is that release, which the last release is below.
    let later = common::scratch::root().join(format!("cms-harness-previous-later-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&later);
    std::fs::create_dir_all(&later).unwrap();
    drop(cms_harness::store::open_environment_as(&later, &later.join("harness.db"), "99.0.0").unwrap());
    let mut refused = Running(serve(&later));
    let started = Instant::now();
    let status = loop {
        if let Ok(Some(status)) = refused.0.try_wait() {
            break status;
        }
        assert!(started.elapsed() < Duration::from_secs(30), "the previous release started on a folder whose floor is above it");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let mut said = String::new();
    if let Some(mut o) = refused.0.stdout.take() {
        let _ = std::io::Read::read_to_string(&mut o, &mut said);
    }
    if let Some(mut e) = refused.0.stderr.take() {
        let _ = std::io::Read::read_to_string(&mut e, &mut said);
    }
    assert!(!status.success() && said.contains("99.0.0"), "{status}: {said}");
    let _ = std::fs::remove_dir_all(&later);
}
