//! The rule that lets an environment go back a version without putting an older database back: the last
//! release still works on a database this version has set up and written to. Runs only when
//! `HC_PREVIOUS_BINARY` names that release's program (CI downloads it); otherwise it passes without checking.
// ponytail: SQLite only. The same check on Postgres needs the old program pointed at this test's schema; add
// it when a change of structure ever differs between the two engines.
mod common;
use common::*;
use serde_json::json;
use std::time::{Duration, Instant};

/// Stops the old program when the test ends, however it ends.
struct Running(std::process::Child);
impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[tokio::test]
async fn the_previous_release_serves_a_database_this_version_made() {
    let Ok(previous) = std::env::var("HC_PREVIOUS_BINARY") else {
        eprintln!("HC_PREVIOUS_BINARY is not set: not checked.");
        return;
    };
    let (laid, old_key);
    // A data folder made and written by this version, then closed.
    let dir = std::env::temp_dir().join(format!("cms-harness-previous-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    {
        let conn = cms_harness::store::open(&dir.join("harness.db").to_string_lossy()).unwrap();
        let app = cms_harness::App::new(conn, dir.clone(), "http://127.0.0.1:4200".into(), "测试站".into());
        news(&app);
        ok(&app, &builder(), "update_collection", json!({ "name": "news", "public_read": true, "note": "公开" }));
        ok(&app, &builder(), "create_record", json!({ "collection": "news", "note": "n", "data": { "title": "开业", "slug": "open" } }));
        ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "note": "首页",
            "content": "{% for n in collection('news') %}[{{ n.title }}]{% endfor %}" }));
        // A record with a layout of its own (`_page` in its document, which the last release has never heard of):
        // a paragraph of its body moved on its own page, as the preview's canvas does it.
        ok(&app, &builder(), "write_site_file", json!({ "path": "news/_item.html", "note": "每条的网页", "content": "<h1>{{ item.title }}</h1><div>{{ item.body }}</div>" }));
        laid = ok(&app, &builder(), "create_record", json!({ "collection": "news", "note": "n", "data": { "title": "laid", "slug": "laid", "body": "<p>正文一段</p>" } }))["id"].as_i64().unwrap();
        let s = admin_session(&app, "builder").await;
        let moved = [("src", format!("_hc/r/{laid}/body.html#1")), ("tag", "p".into()), ("tier", "desktop".into()), ("prop", "translate".into()), ("value", "30px 10px".into())];
        let (status, _, body) = post_form(&app, "/admin/canvas/style", Some(&s), &moved.iter().map(|(k, v)| (*k, v.as_str())).collect::<Vec<_>>()).await;
        assert_eq!(status, 200, "{body}");
        publish_all(&app);
        assert!(get_text(&app, "/news/laid").await.contains("translate:30px 10px"));
        old_key = key(&app, &[cms_harness::auth::Scope::Write]);
        app.conn().checkpoint().unwrap();
    }

    // The previous release on that folder, on a port nothing else has.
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
    let client = reqwest::Client::builder().user_agent("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36").build().unwrap();
    let started = Instant::now();
    let home = loop {
        if let Ok(Some(status)) = running.0.try_wait() {
            panic!("the previous release stopped as it started ({status}): it cannot read this version's database");
        }
        match client.get(&origin).send().await {
            Ok(r) => break r,
            Err(_) if started.elapsed() < Duration::from_secs(30) => tokio::time::sleep(Duration::from_millis(200)).await,
            Err(e) => panic!("the previous release never answered: {e}"),
        }
    };
    assert_eq!(home.status(), 200);
    assert!(home.text().await.unwrap().contains("[开业]"), "the page reads the record this version wrote");
    let login = client.get(format!("{origin}/admin/login")).send().await.unwrap();
    assert_eq!(login.status(), 200);
    let api = client.get(format!("{origin}/api/v1/content/news")).send().await.unwrap();
    assert_eq!(api.status(), 200);
    let listed = api.text().await.unwrap();
    assert!(listed.contains("开业") && listed.contains("laid") && !listed.contains("_page"), "{listed}");
    // The record with a layout of its own: the last release draws it from its template, body in reading order,
    // and shows nothing of the layout.
    let page = client.get(format!("{origin}/news/laid")).send().await.unwrap();
    assert_eq!(page.status(), 200);
    let page = page.text().await.unwrap();
    assert!(page.contains("<h1>laid</h1>") && page.contains("正文一段") && !page.contains("translate"), "{page}");
    // Changing another of its fields there keeps the layout it does not know.
    let changed = client
        .post(format!("{origin}/api/v1/tools/update_record"))
        .bearer_auth(&old_key)
        .json(&json!({ "id": laid, "note": "老版本改标签", "data": { "tag": "公司" } }))
        .send()
        .await
        .unwrap();
    assert_eq!(changed.status(), 200, "{}", changed.text().await.unwrap_or_default());

    drop(running);
    let conn = cms_harness::store::open(&dir.join("harness.db").to_string_lossy()).unwrap();
    let draft: String = conn.query_row("SELECT draft FROM records WHERE id = ?1", [laid], |r| r.get(0)).unwrap();
    let draft: serde_json::Value = serde_json::from_str(&draft).unwrap();
    assert_eq!((draft["tag"].as_str(), draft["_page"]["els"][format!("_hc/r/{laid}/body.html#1")]["style"]["desktop"]["translate"].as_str()), (Some("公司"), Some("30px 10px")), "{draft}");
    drop(conn);
    let _ = std::fs::remove_dir_all(&dir);
}
