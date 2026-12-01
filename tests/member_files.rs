//! Files a member uploads: theirs, and open only to them, the admin, a key, and whoever may read a live record
//! that holds the file.

mod common;

use axum::http::{header, Request, StatusCode};
use common::*;
use cms_harness::Shared;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

fn png(seed: u8) -> Vec<u8> {
    let img = image::RgbImage::from_pixel(4, 4, image::Rgb([seed, 0, 0]));
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

async fn send(app: &Shared, r: Request<axum::body::Body>) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let resp = cms_harness::api::router(app.clone()).oneshot(r).await.unwrap();
    let (s, h) = (resp.status(), resp.headers().clone());
    (s, h, resp.into_body().collect().await.unwrap().to_bytes().to_vec())
}

async fn signup(app: &Shared, email: &str) -> String {
    let r = Request::post("/api/v1/members/signup").header(header::CONTENT_TYPE, "application/json")
        .body(axum::body::Body::from(json!({"email": email, "password": "long-enough-1"}).to_string())).unwrap();
    let (s, h, _) = send(app, r).await;
    assert_eq!(s, StatusCode::OK);
    h[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap().to_string()
}

async fn upload(app: &Shared, cookie: Option<&str>, bytes: &[u8]) -> (StatusCode, Value) {
    let mut body = b"--XB\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.png\"\r\n\r\n".to_vec();
    body.extend(bytes);
    body.extend(b"\r\n--XB--\r\n");
    let mut r = Request::post("/api/v1/members/upload").header(header::CONTENT_TYPE, "multipart/form-data; boundary=XB");
    if let Some(c) = cookie {
        r = r.header(header::COOKIE, c);
    }
    let (s, _, b) = send(app, r.body(axum::body::Body::from(body)).unwrap()).await;
    (s, serde_json::from_slice(&b).unwrap_or(Value::Null))
}

/// (status, Cache-Control) of opening `path` as `cookie`, or with `key`.
async fn open(app: &Shared, path: &str, cookie: Option<&str>, key: Option<&str>) -> (StatusCode, String) {
    let mut r = Request::get(path);
    if let Some(c) = cookie {
        r = r.header(header::COOKIE, c);
    }
    if let Some(k) = key {
        r = r.header(header::AUTHORIZATION, format!("Bearer {k}"));
    }
    let (s, h, _) = send(app, r.body(axum::body::Body::empty()).unwrap()).await;
    (s, h.get(header::CACHE_CONTROL).map(|v| v.to_str().unwrap().to_string()).unwrap_or_default())
}

async fn write(app: &Shared, cookie: &str, method: &str, path: &str, body: Value) -> StatusCode {
    let r = Request::builder().method(method).uri(path).header(header::CONTENT_TYPE, "application/json").header(header::COOKIE, cookie)
        .body(axum::body::Body::from(body.to_string())).unwrap();
    send(app, r).await.0
}

/// Members log in; a teacher reads every piece of homework, a student only their own.
fn school(app: &Shared) {
    ok(app, &builder(), "set_member_login", json!({"enabled": true, "note": "登录"}));
    ok(app, &builder(), "create_collection", json!({"name": "homework", "title": "作业", "read": "member.kind == 'teacher' || record.owner == member.id",
        "create": "members", "update": "record.owner == member.id", "note": "x",
        "fields": [{"name": "title", "title": "标题", "type": "text"}, {"name": "file", "title": "附件", "type": "media"}, {"name": "body", "title": "正文", "type": "text"}]}));
    publish_all(app);
}

#[tokio::test]
async fn a_members_file_opens_for_them_and_for_who_may_read_the_record_that_holds_it() {
    let app = app();
    school(&app);
    let (a, b, t) = (signup(&app, "a@example.com").await, signup(&app, "b@example.com").await, signup(&app, "t@example.com").await);
    ok(&app, &builder(), "set_member_data", json!({"id": 3, "data": {"kind": "teacher"}, "note": "老师"}));
    let k = key(&app, &[cms_harness::auth::Scope::Read]);

    assert_eq!(upload(&app, None, &png(1)).await.0, StatusCode::UNAUTHORIZED, "a visitor uploads nothing");
    let (s, up) = upload(&app, Some(&a), &png(1)).await;
    assert_eq!(s, StatusCode::OK, "{up}");
    let path = up["result"]["path"].as_str().unwrap().to_string();
    assert!(path.starts_with("/uploads/m/") && path.ends_with(".png"), "{path}");
    assert_eq!(up["result"]["width"], 4);

    let (s, cache) = open(&app, &path, Some(&a), None).await;
    assert_eq!(s, StatusCode::OK);
    assert!(cache.contains("private") && cache.contains("no-store"), "never kept by a cache on the way: {cache}");
    assert_eq!(open(&app, &path, Some(&b), None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(open(&app, &path, Some(&t), None).await.0, StatusCode::NOT_FOUND, "nothing holds it yet");
    assert_eq!(open(&app, &path, None, None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(open(&app, &path, None, Some(&k)).await.0, StatusCode::OK);
    let (admin, _) = admin_session(&app, "editor").await;
    assert_eq!(open(&app, &path, Some(&admin), None).await.0, StatusCode::OK, "an admin opens it");
    assert_eq!(open(&app, &path.replace("/m/", "/"), None, None).await.0, StatusCode::NOT_FOUND, "not among the public files");

    // Another member's file is not theirs to put anywhere, in a media field or in text.
    assert_eq!(write(&app, &b, "POST", "/api/v1/content/homework", json!({"title": "b", "file": path})).await, StatusCode::BAD_REQUEST);
    assert_eq!(write(&app, &b, "POST", "/api/v1/content/homework", json!({"title": "b", "body": format!("<img src=\"{path}\">")})).await, StatusCode::BAD_REQUEST);

    assert_eq!(write(&app, &a, "POST", "/api/v1/content/homework", json!({"title": "a", "file": path})).await, StatusCode::CREATED);
    assert_eq!(open(&app, &path, Some(&t), None).await.0, StatusCode::OK, "the teacher reads the homework, so its file");
    assert_eq!(open(&app, &path, Some(&b), None).await.0, StatusCode::NOT_FOUND, "the other student does not");

    // Taken off the record, it no longer opens for its readers.
    let id = ok(&app, &reader(), "query_records", json!({"collection": "homework", "status": ["published"]}))["items"][0]["id"].as_i64().unwrap();
    assert_eq!(write(&app, &a, "PATCH", &format!("/api/v1/content/homework/{id}"), json!({"file": null})).await, StatusCode::OK);
    assert_eq!(open(&app, &path, Some(&t), None).await.0, StatusCode::NOT_FOUND);

    // The same picture from someone else is a file of their own.
    let other = upload(&app, Some(&b), &png(1)).await.1["result"]["path"].as_str().unwrap().to_string();
    assert_ne!(other, path);
}

#[tokio::test]
async fn a_member_has_a_quota_and_unused_files_go_after_a_day() {
    let app = app();
    school(&app);
    let a = signup(&app, "a@example.com").await;
    let kept = upload(&app, Some(&a), &png(1)).await.1["result"]["path"].as_str().unwrap().to_string();
    let loose = upload(&app, Some(&a), &png(2)).await.1["result"]["path"].as_str().unwrap().to_string();
    assert_eq!(write(&app, &a, "POST", "/api/v1/content/homework", json!({"title": "a", "file": kept})).await, StatusCode::CREATED);

    // A day later the one nothing holds is gone; the other stays.
    app.conn().execute("UPDATE member_files SET created_at = datetime('now', '-2 days')", []).unwrap();
    cms_harness::media::sweep(&app).unwrap();
    assert_eq!(open(&app, &loose, Some(&a), None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(open(&app, &kept, Some(&a), None).await.0, StatusCode::OK);

    // 100 a day.
    for i in 0..100 {
        app.conn().execute("INSERT INTO member_files(name, member_id, bytes) VALUES (?1, 1, 1)", [format!("{i:032x}.png")]).unwrap();
    }
    let (s, b) = upload(&app, Some(&a), &png(3)).await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS, "{b}");
    // 200 MB in all.
    app.conn().execute("UPDATE member_files SET created_at = datetime('now', '-2 days'), bytes = 3000000 WHERE bytes = 1", []).unwrap();
    let (s, b) = upload(&app, Some(&a), &png(3)).await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS, "{b}");
    assert!(b["error"].as_str().unwrap().contains("200 MB"), "{b}");
}

#[tokio::test]
async fn a_backup_carries_members_files_and_an_export_leaves_them_out() {
    // A data directory and a database a restore can swap, as a real server has.
    let dir = std::env::temp_dir().join(format!("hc-member-files-{:016x}", rand::random::<u64>()));
    std::fs::create_dir_all(&dir).unwrap();
    let conn = if std::env::var("HC_TEST_DATABASE_URL").is_ok() { common::store() } else { cms_harness::store::open(dir.join("harness.db").to_str().unwrap()).unwrap() };
    let app = cms_harness::App::new(common::file_ledger(&dir), conn, dir.clone(), "http://127.0.0.1:4200".into(), "测试站".into());
    cms_harness::auth::create_admin(&app.ledger().conn(), "owner@test", "builder", Some("secret-pass")).unwrap();
    school(&app);
    let a = signup(&app, "a@example.com").await;
    let path = upload(&app, Some(&a), &png(1)).await.1["result"]["path"].as_str().unwrap().to_string();
    let mut out = std::io::Cursor::new(Vec::new());
    cms_harness::backup::export(&app.ledger().conn(), &app.conn(), &app.data_dir, &mut out).unwrap();
    let bytes = out.into_inner();
    let zip = zip::ZipArchive::new(std::io::Cursor::new(bytes.as_slice())).unwrap();
    let name = format!("uploads{}", &path["/uploads".len()..]);
    let names: Vec<String> = zip.file_names().filter_map(|n| n.ok().map(|n| n.to_string())).collect();
    assert!(names.contains(&name), "{name} in {names:?}");

    // Lost from the disk, a restore brings it back.
    std::fs::remove_file(dir.join(&path[1..])).unwrap();
    assert_eq!(open(&app, &path, Some(&a), None).await.0, StatusCode::NOT_FOUND);
    cms_harness::backup::restore_live(&app, &bytes).unwrap();
    // A restore brings back no login (tests/backup.rs): the member logs in again.
    assert_eq!(open(&app, &path, Some(&a), None).await.0, StatusCode::NOT_FOUND);
    let r = Request::post("/api/v1/members/login").header(header::CONTENT_TYPE, "application/json")
        .body(axum::body::Body::from(json!({"email": "a@example.com", "password": "long-enough-1"}).to_string())).unwrap();
    let (s, h, _) = send(&app, r).await;
    assert_eq!(s, StatusCode::OK);
    let a = h[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap().to_string();
    assert_eq!(open(&app, &path, Some(&a), None).await.0, StatusCode::OK);

    // A static export is for everyone: no member's file is in it.
    let site = dir.join("export-test");
    cms_harness::export::export(&app, &app.site(), &site).await.unwrap();
    let all: Vec<_> = walk(&site);
    assert!(!all.iter().any(|f| f.contains(&path["/uploads/m/".len()..])), "{all:?}");
}

fn walk(dir: &std::path::Path) -> Vec<String> {
    std::fs::read_dir(dir).into_iter().flatten().flatten().flat_map(|e| if e.path().is_dir() { walk(&e.path()) } else { vec![e.path().display().to_string()] }).collect()
}

#[tokio::test]
async fn another_members_file_is_refused_however_its_path_is_spelled() {
    let app = app();
    ok(&app, &builder(), "set_member_login", json!({"enabled": true, "note": "登录"}));
    ok(&app, &builder(), "create_collection", json!({"name": "posts", "title": "帖子", "read": "record.owner == member.id", "create": "members", "update": "record.owner == member.id", "note": "x",
        "fields": [{"name": "title", "title": "标题", "type": "text"}, {"name": "file", "title": "附件", "type": "media"}, {"name": "body", "title": "正文", "type": "richtext"}]}));
    publish_all(&app);
    let (a, b) = (signup(&app, "a@example.com").await, signup(&app, "b@example.com").await);
    let path = upload(&app, Some(&a), &png(7)).await.1["result"]["path"].as_str().unwrap().to_string();
    // The browser reads `&#47;` as `/`, and so does the cleaning before the text is stored.
    let spelled = path.replace("/m/", "/m&#47;");
    let link = |p: &str| json!({"title": "b", "body": format!("<p><a href=\"{p}\">看</a></p>")});
    assert_eq!(write(&app, &b, "POST", "/api/v1/content/posts", link(&path)).await, StatusCode::BAD_REQUEST);
    assert_eq!(write(&app, &b, "POST", "/api/v1/content/posts", link(&spelled)).await, StatusCode::BAD_REQUEST);
    assert_eq!(open(&app, &path, Some(&b), None).await.0, StatusCode::NOT_FOUND);
    // A record of their own, then the same in a change to it.
    assert_eq!(write(&app, &b, "POST", "/api/v1/content/posts", json!({"title": "b"})).await, StatusCode::CREATED);
    let id = ok(&app, &reader(), "query_records", json!({"collection": "posts", "status": ["published"]}))["items"][0]["id"].as_i64().unwrap();
    assert_eq!(write(&app, &b, "PATCH", &format!("/api/v1/content/posts/{id}"), link(&spelled)).await, StatusCode::BAD_REQUEST);
    assert_eq!(open(&app, &path, Some(&b), None).await.0, StatusCode::NOT_FOUND);
    // Their own file goes in either way.
    assert_eq!(write(&app, &a, "POST", "/api/v1/content/posts", link(&spelled)).await, StatusCode::CREATED);
}

#[tokio::test]
async fn a_member_puts_only_uploaded_files_in_a_media_field() {
    let app = app();
    school(&app);
    let a = signup(&app, "a@example.com").await;
    // A picture kept elsewhere tells whoever keeps it who opens the page, and can be changed after it was read.
    assert_eq!(write(&app, &a, "POST", "/api/v1/content/homework", json!({"title": "a", "file": "https://elsewhere.example/x.png"})).await, StatusCode::BAD_REQUEST);
    let path = upload(&app, Some(&a), &png(9)).await.1["result"]["path"].as_str().unwrap().to_string();
    assert_eq!(write(&app, &a, "POST", "/api/v1/content/homework", json!({"title": "a", "file": path})).await, StatusCode::CREATED);
}
