//! Going back across the version that gave the harness its own ledger is by the backup taken before the
//! conversion: the last release cannot read a data folder this version has converted (its one database is now
//! the ledger and system `site`), and it can restore that backup and serve the site from it. Runs only when
//! `HC_PREVIOUS_BINARY` names that release's program (CI downloads it); otherwise it passes without checking.
// ponytail: SQLite only. The same check on Postgres needs the old program pointed at this test's schema; add it
// if a Postgres environment is ever taken back this way.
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
async fn the_previous_release_comes_back_by_the_backup_taken_before_the_conversion() {
    let Ok(previous) = std::env::var("HC_PREVIOUS_BINARY") else {
        eprintln!("HC_PREVIOUS_BINARY is not set: not checked.");
        return;
    };
    let dir = std::env::temp_dir().join(format!("cms-harness-previous-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // A data folder as the last release keeps it: one database with everything, made by that release, with an
    // admin it made; then the site's content written into it.
    let made = run(&previous, &dir, &["admin", "owner@test", "builder"]);
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    {
        let old = dir.join("harness.db").to_string_lossy().into_owned();
        let one = |setup: fn(cms_harness::db::Connection) -> anyhow::Result<cms_harness::db::Connection>| setup(cms_harness::store::connect(&old).unwrap()).unwrap();
        // The ledger and the site on the one file, as they were before systems.
        let app = cms_harness::App::new(one(cms_harness::store::setup_ledger), one(cms_harness::store::setup), dir.clone(), "http://127.0.0.1:4200".into(), "测试站".into());
        news(&app);
        ok(&app, &builder(), "update_collection", json!({ "name": "news", "public_read": true, "note": "公开" }));
        ok(&app, &builder(), "create_record", json!({ "collection": "news", "note": "n", "data": { "title": "开业", "slug": "open" } }));
        ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "note": "首页", "content": "{% for n in collection('news') %}[{{ n.title }}]{% endfor %}" }));
        publish_all(&app);
        app.conn().checkpoint().unwrap();
    }

    // This version converts it as it starts (any command opens the environment).
    let converted = run(env!("CARGO_BIN_EXE_cms-harness"), &dir, &["key", "probe"]);
    assert!(converted.status.success(), "{}", String::from_utf8_lossy(&converted.stderr));
    assert!(dir.join("ledger.db").is_file() && dir.join("systems/site/data.db").is_file() && !dir.join("harness.db").exists());
    let backup = std::fs::read_dir(dir.join("backups")).unwrap().flatten().map(|e| e.path()).find(|p| p.file_name().unwrap().to_string_lossy().starts_with("before-systems-")).expect("a backup before the conversion");

    // Going back: the last release restores that backup into a folder, and serves the site from it.
    let back = dir.join("back");
    std::fs::create_dir_all(&back).unwrap();
    let restored = run(&previous, &back, &["restore", &backup.to_string_lossy()]);
    assert!(restored.status.success(), "{}", String::from_utf8_lossy(&restored.stderr));
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let origin = format!("http://127.0.0.1:{port}");
    let child = std::process::Command::new(&previous)
        .env("HC_DATA", &back)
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
            panic!("the previous release stopped as it started ({status}) on the restored backup");
        }
        match client.get(&origin).send().await {
            Ok(r) => break r,
            Err(_) if started.elapsed() < Duration::from_secs(30) => tokio::time::sleep(Duration::from_millis(200)).await,
            Err(e) => panic!("the previous release never answered: {e}"),
        }
    };
    assert_eq!(home.status(), 200);
    assert!(home.text().await.unwrap().contains("[开业]"), "the page reads the record from before");
    // The admin it made signs in again.
    let login = client.post(format!("{origin}/admin/login")).form(&[("email", "owner@test"), ("password", "secret-pass")]).send().await.unwrap();
    assert_eq!(login.status(), 303, "{}", login.text().await.unwrap_or_default());
    drop(running);
    let _ = std::fs::remove_dir_all(&dir);
}
