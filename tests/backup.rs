mod common;
use axum::http::{header, StatusCode};
use cms_harness::{backup, store, App, Shared};
use common::*;
use serde_json::json;
use std::io::{Cursor, Read, Write};

/// An app with a data directory, as a real server has, with one published record and one upload, on a SQLite file
/// (a backup of a database in memory cannot be restored into it).
fn file_app() -> (Shared, std::path::PathBuf) {
    let dir = common::scratch::root().join(format!("hc-backup-{:016x}", rand::random::<u64>()));
    std::fs::create_dir_all(dir.join("uploads")).unwrap();
    let conn = store::open(dir.join("harness.db").to_str().unwrap()).unwrap();
    let app = App::new(common::file_ledger(&dir), conn, dir.clone(), "http://127.0.0.1:4200".into(), "测试站".into());
    cms_harness::auth::create_admin(&app.ledger().conn(), "owner@test", "builder", Some("secret-pass")).unwrap();
    ok(&app, &builder(), "create_collection", json!({ "name": "notes", "title": "笔记", "read": "public", "note": "建",
        "fields": [{ "name": "title", "title": "标题", "type": "text" }] }));
    ok(&app, &builder(), "create_record", json!({ "collection": "notes", "note": "写", "data": { "title": "备份之前的笔记" } }));
    publish_all(&app);
    std::fs::write(dir.join("uploads").join("ab12cd.png"), b"png bytes").unwrap();
    (app, dir)
}

fn archive(app: &Shared) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    backup::export(&app.ledger().conn(), &app.conn(), &app.data_dir, &mut out).unwrap();
    out.into_inner()
}

fn titles(app: &Shared) -> Vec<String> {
    let v = ok(app, &reader(), "query_records", json!({ "collection": "notes" }));
    v["items"].as_array().unwrap().iter().map(|r| r["data"]["title"].as_str().unwrap_or_default().to_string()).collect()
}

#[test]
fn a_backup_holds_the_database_and_the_uploads() {
    let (app, _) = file_app();
    let bytes = archive(&app);
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut names: Vec<String> = zip.file_names().map(|n| n.unwrap().to_string()).collect();
    names.sort();
    assert_eq!(names, ["backup.json", "ledger.db", "systems/site/data.db", "uploads/ab12cd.png"]);
    let mut manifest = String::new();
    zip.by_name("backup.json").unwrap().read_to_string(&mut manifest).unwrap();
    assert!(manifest.contains("\"app\": \"cms-harness\""), "{manifest}");
}

#[test]
fn a_restore_brings_back_the_site_and_keeps_what_it_replaced() {
    let (app, dir) = file_app();
    let bytes = archive(&app);
    ok(&app, &builder(), "create_record", json!({ "collection": "notes", "note": "写", "data": { "title": "备份之后的笔记" } }));
    publish_all(&app);
    std::fs::remove_file(dir.join("uploads").join("ab12cd.png")).unwrap();
    assert_eq!(titles(&app).len(), 2);

    let saved = backup::restore_live(&app, std::io::Cursor::new(&bytes)).unwrap();
    assert_eq!(titles(&app), ["备份之前的笔记"]);
    assert!(dir.join("uploads").join("ab12cd.png").exists(), "uploads come back");
    assert!(saved.starts_with(dir.join("backups")) && saved.exists());
    // The server keeps working on the restored database: writes, publishing, search.
    ok(&app, &builder(), "create_record", json!({ "collection": "notes", "note": "写", "data": { "title": "恢复之后的笔记" } }));
    publish_all(&app);
    assert_eq!(cms_harness::search::search(&app.conn(), "恢复之后", None, cms_harness::access::Viewer::Anon, 5).unwrap().len(), 1);
    // The safety copy is itself a backup that restores.
    backup::restore_live(&app, std::io::Cursor::new(&std::fs::read(&saved).unwrap())).unwrap();
    assert_eq!(titles(&app).len(), 2);
}

#[test]
fn bad_archives_change_nothing() {
    let (app, dir) = file_app();
    let zip_of = |files: &[(&str, &[u8])]| {
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, body) in files {
            w.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            w.write_all(body).unwrap();
        }
        w.finish().unwrap().into_inner()
    };
    let good_db = std::fs::read(dir.join("harness.db")).unwrap_or_default();
    for (bytes, needle) in [
        (b"not a zip".to_vec(), "读不出来"),
        (zip_of(&[("backup.json", b"{}")]), "没有数据库"),
        (zip_of(&[("harness.db", &good_db), ("../evil.sh", b"x")]), "不认识的文件"),
        (zip_of(&[("harness.db", &good_db), ("uploads/../x.png", b"x")]), "不认识的文件"),
        (zip_of(&[("harness.db", b"garbage, not sqlite")]), "打不开"),
    ] {
        let e = backup::restore_live(&app, std::io::Cursor::new(&bytes)).unwrap_err();
        assert!(e.contains(needle), "{needle}: {e}");
    }
    // A backup without a builder would lock everyone out.
    let empty = common::scratch::root().join(format!("hc-nobody-{:016x}", rand::random::<u64>()));
    std::fs::create_dir_all(&empty).unwrap();
    let nobody = App::new(common::file_ledger(&empty), store::open(empty.join("harness.db").to_str().unwrap()).unwrap(), empty, "http://127.0.0.1:4200".into(), "x".into());
    let e = backup::restore_live(&app, std::io::Cursor::new(&archive(&nobody))).unwrap_err();
    assert!(e.contains("没有管理员"), "{e}");
    assert_eq!(titles(&app), ["备份之前的笔记"], "the site is untouched");
    assert!(!dir.join("backups").exists(), "no safety copy for a refused restore");
    let leftovers: Vec<_> = std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()?.file_name().into_string().ok()).filter(|n| n.contains("restore")).collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

#[tokio::test]
async fn only_the_top_account_downloads_and_restores_from_settings() {
    let (app, _) = file_app();
    // The site's first admin made it: the top account.
    let log_in = |email: &'static str| {
        let app = app.clone();
        async move {
            let (_, headers, _) = post_form(&app, "/admin/login", None, &[("email", email), ("password", "secret-pass")]).await;
            let cookie = headers["set-cookie"].to_str().unwrap().split(';').next().unwrap().to_string();
            let page = get_with(&app, "/admin/settings", Some(&cookie)).await.2;
            let csrf = page.split("name=\"csrf\" value=\"").nth(1).and_then(|r| r.split('"').next()).unwrap().to_string();
            (cookie, csrf)
        }
    };
    let s = log_in("owner@test").await;
    let (status, h, _) = post_form(&app, "/admin/settings/backup", Some(&s), &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(h[header::CONTENT_TYPE], "application/zip");
    assert!(h[header::CONTENT_DISPOSITION].to_str().unwrap().starts_with("attachment; filename=\"cms-harness-backup-"));
    let (status, _, page) = post_form(&app, "/admin/settings/restore", Some(&s), &[("confirm", "yes")]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(page.contains("请先选择一个备份文件"), "{page}");
    // Backups that keep files beside the database come from a release that reads them: only that one speaks of them.
    assert_eq!(page.contains("备份里的文件存在磁盘上时"), !cms_harness::blobs::rows_only(), "{page}");
    // Anyone else, a builder among them: a backup holds every admin's account and which one is the top, so whoever
    // could take one and put an edited one back would be appointing themselves.
    for other in [admin_session(&app, "builder").await, admin_session(&app, "editor").await] {
        assert_eq!(post_form(&app, "/admin/settings/backup", Some(&other), &[]).await.0, StatusCode::FORBIDDEN);
        assert_eq!(post_form(&app, "/admin/settings/restore", Some(&other), &[("confirm", "yes")]).await.0, StatusCode::FORBIDDEN);
        let (_, _, settings) = get_with(&app, "/admin/settings", Some(&other.0)).await;
        assert!(!settings.contains("id=\"s-backup\"") && !settings.contains("/admin/settings/restore"), "no backup row on their page");
    }
}

#[tokio::test]
async fn a_restore_brings_back_no_login() {
    let (app, _) = file_app();
    let (cookie, _) = admin_session(&app, "editor").await;
    assert_eq!(get_with(&app, "/admin", Some(&cookie)).await.0, axum::http::StatusCode::OK);
    // The backup is taken while they are logged in; they log out; the backup comes back.
    let bytes = archive(&app);
    app.ledger().conn().execute("DELETE FROM admin_sessions", []).unwrap();
    backup::restore_live(&app, std::io::Cursor::new(&bytes)).unwrap();
    assert_ne!(get_with(&app, "/admin", Some(&cookie)).await.0, axum::http::StatusCode::OK, "a session that was ended stays ended");
    let ledger: i64 = app.ledger().conn().query_row("SELECT (SELECT count(*) FROM admin_sessions) + (SELECT count(*) FROM known_devices) + (SELECT count(*) FROM preview_tokens)", [], |r| r.get(0)).unwrap();
    let site: i64 = app.conn().query_row("SELECT (SELECT count(*) FROM member_sessions) + (SELECT count(*) FROM known_devices)", [], |r| r.get(0)).unwrap();
    assert_eq!((ledger, site), (0, 0));
}

/// The top account signed in: its cookie and the settings page's CSRF token.
async fn top(app: &Shared) -> (String, String) {
    let (_, headers, _) = post_form(app, "/admin/login", None, &[("email", "owner@test"), ("password", "secret-pass")]).await;
    let cookie = headers["set-cookie"].to_str().unwrap().split(';').next().unwrap().to_string();
    let page = get_with(app, "/admin/settings", Some(&cookie)).await.2;
    let csrf = page.split("name=\"csrf\" value=\"").nth(1).and_then(|r| r.split('"').next()).unwrap().to_string();
    (cookie, csrf)
}

/// A form sent as `multipart/form-data`, its parts in the order given: (name, file name, bytes).
async fn multipart(app: &Shared, path: &str, cookie: &str, parts: &[(&str, Option<&str>, &[u8])]) -> StatusCode {
    use tower::ServiceExt;
    let b = "hc-boundary-7MA4YWxkTrZu0gW";
    let mut body = vec![];
    for (name, file, data) in parts {
        body.extend(format!("--{b}\r\nContent-Disposition: form-data; name=\"{name}\"").as_bytes());
        if let Some(f) = file {
            body.extend(format!("; filename=\"{f}\"\r\nContent-Type: application/zip").as_bytes());
        }
        body.extend(b"\r\n\r\n");
        body.extend(*data);
        body.extend(b"\r\n");
    }
    body.extend(format!("--{b}--\r\n").as_bytes());
    let req = axum::http::Request::post(path)
        .header(header::COOKIE, cookie)
        .header(header::CONTENT_TYPE, format!("multipart/form-data; boundary={b}"))
        .body(axum::body::Body::from(body))
        .unwrap();
    cms_harness::api::router(app.clone()).oneshot(req).await.unwrap().status()
}

#[tokio::test]
async fn a_restore_from_the_settings_page_goes_to_the_disk_as_it_comes_and_leaves_nothing_there() {
    let (app, dir) = file_app();
    let bytes = archive(&app);
    ok(&app, &builder(), "create_record", json!({ "collection": "notes", "note": "写", "data": { "title": "备份之后的笔记" } }));
    publish_all(&app);
    let (cookie, csrf) = top(&app).await;
    let spooled = || std::fs::read_dir(&dir).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with(".restore")).count();
    // The file before the form's token: refused, nothing of it kept.
    let s = multipart(&app, "/admin/settings/restore", &cookie, &[("file", Some("b.zip"), &bytes), ("csrf", None, csrf.as_bytes()), ("confirm", None, b"yes")]).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert_eq!((titles(&app).len(), spooled()), (2, 0));
    let s = multipart(&app, "/admin/settings/restore", &cookie, &[("csrf", None, csrf.as_bytes()), ("file", Some("b.zip"), &bytes), ("confirm", None, b"yes")]).await;
    assert!(s.is_redirection(), "{s}");
    assert_eq!(titles(&app), ["备份之前的笔记"]);
    assert_eq!(spooled(), 0, "what came in is gone once it is restored");
}
