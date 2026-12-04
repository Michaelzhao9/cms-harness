//! Site files stored by reference (`{"blob":"<sha256>","size":n}` in the row, the bytes in the system's
//! `site-files` folder): a later release writes them; this one reads them everywhere a site file is read. The
//! references here are written by hand, as that release would leave them.
mod common;
use axum::http::{header, HeaderMap, Request, StatusCode};
use base64::Engine;
use cms_harness::db::params;
use cms_harness::Shared;
use common::*;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use tower::ServiceExt;

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// `bytes` put into `sys`'s `site-files` as that release puts them; their reference.
fn kept(sys: &cms_harness::System, bytes: &[u8]) -> String {
    let hash = hex::encode(Sha256::digest(bytes));
    let at = cms_harness::site::blob_path(&sys.site_files(), &cms_harness::site::BlobHash::parse(&hash).unwrap());
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::write(&at, bytes).unwrap();
    json!({ "blob": hash, "size": bytes.len() }).to_string()
}

/// A site file of `sys` live as `json` (as stored), nothing waiting.
fn live(sys: &cms_harness::System, path: &str, json: &str) {
    sys.conn().execute("INSERT INTO site_files(path, published) VALUES (?1, ?2) ON CONFLICT(path) DO UPDATE SET published = ?2", params![path, json]).unwrap();
}

/// A site file of `sys` drafted as `json` (as stored).
fn drafted(sys: &cms_harness::System, path: &str, json: &str) {
    sys.conn()
        .execute("INSERT INTO site_files(path, draft, draft_actor, draft_note) VALUES (?1, ?2, 'builder', 'x') ON CONFLICT(path) DO UPDATE SET draft = ?2", params![path, json])
        .unwrap();
}

fn picture(n: usize, seed: u8) -> Vec<u8> {
    (0..n).map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed)).collect()
}

async fn fetch(app: &Shared, path: &str, etag: Option<&str>) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut req = Request::get(path);
    if let Some(e) = etag {
        req = req.header(header::IF_NONE_MATCH, e);
    }
    let resp = cms_harness::api::router(app.clone()).oneshot(req.body(axum::body::Body::empty()).unwrap()).await.unwrap();
    let (status, headers) = (resp.status(), resp.headers().clone());
    (status, headers, resp.into_body().collect().await.unwrap().to_bytes().to_vec())
}

fn pending(app: &Shared) -> Vec<String> {
    ok(app, &reader(), "list_pending", json!({}))["items"].as_array().unwrap().iter().map(|p| p["target"].as_str().unwrap().to_string()).collect()
}

#[tokio::test]
async fn a_file_stored_by_reference_is_served_listed_and_read() {
    let app = pooled_app();
    let sys = app.site();
    let png = picture(3000, 1);
    let pdf = picture(5000, 2);
    live(&sys, "img/a.png", &kept(&sys, &png));
    // An extension this release does not write: a later one stores any.
    live(&sys, "docs/Guide.PDF", &kept(&sys, &pdf));
    live(&sys, "index.html", &json!("<h1>首页</h1>").to_string());

    let (status, headers, body) = fetch(&app, "/img/a.png", None).await;
    assert_eq!((status, headers[header::CONTENT_TYPE].to_str().unwrap()), (StatusCode::OK, "image/png"));
    assert_eq!(body, png);
    let etag = headers[header::ETAG].to_str().unwrap().to_string();
    assert_eq!(etag, format!("\"{}\"", &hex::encode(Sha256::digest(&png))[..16]), "the validator its base64 in a row would have");
    assert_eq!(fetch(&app, "/img/a.png", Some(&etag)).await.0, StatusCode::NOT_MODIFIED);
    let (status, headers, body) = fetch(&app, "/docs/Guide.PDF", None).await;
    // The 304 is the reference's own, decided before a byte is read: no kept answer gives it, and no bytes are
    // needed for it.
    let a = cms_harness::site::blob_path(&sys.site_files(), &cms_harness::site::BlobHash::of(&png));
    std::fs::rename(&a, a.with_extension("away")).unwrap();
    sys.cache.clear();
    assert_eq!(fetch(&app, "/img/a.png", Some(&etag)).await.0, StatusCode::NOT_MODIFIED);
    std::fs::rename(a.with_extension("away"), &a).unwrap();
    assert_eq!((status, headers[header::CONTENT_TYPE].to_str().unwrap(), body), (StatusCode::OK, "application/pdf", pdf.clone()));
    assert_eq!(fetch(&app, "/", None).await.0, StatusCode::OK);

    let listed = ok(&app, &reader(), "list_site_files", json!({}))["items"].clone();
    let of = |p: &str| listed.as_array().unwrap().iter().find(|f| f["path"] == p).unwrap().clone();
    assert_eq!((of("img/a.png")["bytes"].as_u64(), of("img/a.png")["binary"].as_bool()), (Some(3000), Some(true)), "{listed}");
    assert_eq!(of("docs/Guide.PDF")["bytes"].as_u64(), Some(5000));
    assert_eq!(of("index.html")["lines"].as_u64(), Some(1));
    let got = ok(&app, &reader(), "get_site_file", json!({ "path": "img/a.png" }));
    assert_eq!((got["content"].as_str(), got["binary"].as_bool()), (Some(b64(&png).as_str()), Some(true)), "{got}");
    assert!(err(&app, &builder(), "edit_site_file", json!({ "path": "img/a.png", "find": "a", "replace": "b", "note": "x" })).contains("二进制"));
    // This release still writes as the previous one: only the extensions it knows.
    assert!(err(&app, &builder(), "write_site_file", json!({ "path": "docs/new.pdf", "content": b64(&pdf), "note": "x" })).contains("扩展名"));
    assert!(err(&app, &builder(), "write_site_file", json!({ "path": "a.JPG", "content": b64(&pdf), "note": "x" })).contains("扩展名"));

    // Bytes that went missing, or that are not the length their row says, are not there for a visitor: a few
    // bytes of "not found" (usually for an `<img>`), not an empty file, not the site's error page.
    let gone = kept(&sys, &picture(100, 16));
    live(&sys, "img/gone.png", &gone);
    let at = cms_harness::site::blob_path(&sys.site_files(), &cms_harness::site::BlobHash::parse(serde_json::from_str::<Value>(&gone).unwrap()["blob"].as_str().unwrap()).unwrap());
    std::fs::remove_file(&at).unwrap();
    let (status, headers, body) = fetch(&app, "/img/gone.png", None).await;
    assert_eq!((status, headers[header::CONTENT_TYPE].to_str().unwrap()), (StatusCode::NOT_FOUND, "text/plain; charset=utf-8"));
    assert!(body.len() < 64, "{}", String::from_utf8_lossy(&body));
    std::fs::write(&at, picture(99, 16)).unwrap();
    assert_eq!(fetch(&app, "/img/gone.png", None).await.0, StatusCode::NOT_FOUND, "one byte short");
}

#[test]
fn the_same_bytes_in_either_form_are_the_same_file() {
    let app = pooled_app();
    let sys = app.site();
    let png = picture(2000, 3);
    live(&sys, "a.png", &kept(&sys, &png));
    // Its bytes written again, as base64: nothing to publish.
    ok(&app, &builder(), "write_site_file", json!({ "path": "a.png", "content": b64(&png), "note": "x" }));
    assert!(pending(&app).is_empty(), "{:?}", pending(&app));
    // Other bytes wait to be published; the live ones again take the draft away.
    ok(&app, &builder(), "write_site_file", json!({ "path": "a.png", "content": b64(&picture(2000, 4)), "note": "x" }));
    assert_eq!(pending(&app), ["file:a.png"]);
    ok(&app, &builder(), "write_site_file", json!({ "path": "a.png", "content": b64(&png), "note": "x" }));
    assert!(pending(&app).is_empty());
    // A bundle that brings the same picture changes nothing either.
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    zip.start_file("a.png", zip::write::SimpleFileOptions::default()).unwrap();
    zip.write_all(&png).unwrap();
    let zip = zip.finish().unwrap().into_inner();
    let out = ok(&app, &builder(), "upload_site_bundle", json!({ "zip_base64": b64(&zip), "note": "x" }));
    assert_eq!(out["unchanged"], 1, "{out}");
    // A draft by reference, and its bytes written as base64 again: still one change, not a new one.
    drafted(&sys, "b.png", &kept(&sys, &picture(100, 5)));
    ok(&app, &builder(), "write_site_file", json!({ "path": "b.png", "content": b64(&picture(100, 5)), "note": "x" }));
    let draft: String = sys.conn().query_row("SELECT draft FROM site_files WHERE path = 'b.png'", [], |r| r.get(0)).unwrap();
    assert!(draft.starts_with('{'), "left as it was: {draft}");
}

#[tokio::test]
async fn undo_and_restore_put_a_reference_back() {
    let app = pooled_app();
    let sys = app.site();
    let (v1, v2) = (picture(1500, 6), picture(1500, 7));
    let first = kept(&sys, &v1);
    drafted(&sys, "a.png", &first);
    publish_all(&app);
    let doc: String = sys.conn().query_row("SELECT doc FROM versions WHERE target = 'file:a.png'", [], |r| r.get(0)).unwrap();
    assert_eq!(doc, first, "the version keeps the reference");
    ok(&app, &builder(), "write_site_file", json!({ "path": "a.png", "content": b64(&v2), "note": "x" }));
    let second = publish_all(&app)["release_id"].as_i64().unwrap();
    assert_eq!(fetch(&app, "/a.png", None).await.2, v2);

    // Taking the second release back puts the first's reference in the draft.
    ok(&app, &builder(), "undo_release", json!({ "release_id": second, "note": "撤回" }));
    publish_all(&app);
    assert_eq!(fetch(&app, "/a.png", None).await.2, v1);

    // A version whose bytes are cut short or gone is not put back.
    let id: i64 = sys.conn().query_row("SELECT id FROM versions WHERE target = 'file:a.png' ORDER BY id LIMIT 1", [], |r| r.get(0)).unwrap();
    ok(&app, &builder(), "write_site_file", json!({ "path": "a.png", "content": b64(&v2), "note": "x" }));
    publish_all(&app);
    let at = cms_harness::site::blob_path(&sys.site_files(), &cms_harness::site::BlobHash::of(&v1));
    std::fs::OpenOptions::new().write(true).open(&at).unwrap().set_len(1).unwrap();
    let e = err(&app, &builder(), "restore_version", json!({ "target": "file:a.png", "version_id": id, "note": "x" }));
    assert!(e.contains("不完整"), "{e}");
    std::fs::remove_dir_all(sys.site_files()).unwrap();
    let e = err(&app, &builder(), "restore_version", json!({ "target": "file:a.png", "version_id": id, "note": "x" }));
    assert!(e.contains("不在了"), "{e}");
}

/// A later release that may not yet keep bytes beside the database stores a file of any extension as base64 in
/// its row: read, served and put back here.
#[tokio::test]
async fn a_file_of_any_extension_as_base64_is_served_and_put_back() {
    let app = pooled_app();
    let sys = app.site();
    let pdf = picture(6000, 17);
    drafted(&sys, "docs/a.pdf", &json!(b64(&pdf)).to_string());
    publish_all(&app);
    let (status, headers, body) = fetch(&app, "/docs/a.pdf", None).await;
    assert_eq!((status, headers[header::CONTENT_TYPE].to_str().unwrap(), body), (StatusCode::OK, "application/pdf", pdf.clone()));
    ok(&app, &builder(), "delete_site_file", json!({ "path": "docs/a.pdf", "note": "x" }));
    publish_all(&app);
    let id: i64 = sys.conn().query_row("SELECT id FROM versions WHERE target = 'file:docs/a.pdf' ORDER BY id LIMIT 1", [], |r| r.get(0)).unwrap();
    ok(&app, &builder(), "restore_version", json!({ "target": "file:docs/a.pdf", "version_id": id, "note": "找回" }));
    publish_all(&app);
    assert_eq!(fetch(&app, "/docs/a.pdf", None).await.2, pdf);
}

#[test]
fn undo_takes_a_release_back_when_the_live_bytes_are_the_same_in_the_other_form() {
    let app = pooled_app();
    let sys = app.site();
    let png = picture(800, 8);
    ok(&app, &builder(), "write_site_file", json!({ "path": "a.png", "content": b64(&png), "note": "x" }));
    let release = publish_all(&app)["release_id"].as_i64().unwrap();
    // The same bytes, now kept by reference (as a later release migrates them).
    live(&sys, "a.png", &kept(&sys, &png));
    let out = ok(&app, &builder(), "undo_release", json!({ "release_id": release, "note": "撤回" }));
    assert!(out.to_string().contains("a.png") && pending(&app) == ["file:a.png"], "{out}");
}

/// Every entry of a zip, by name.
fn entries(zip: &[u8]) -> Vec<(String, Vec<u8>)> {
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(zip)).unwrap();
    (0..z.len())
        .map(|i| {
            let mut f = z.by_index(i).unwrap();
            let mut data = vec![];
            f.read_to_end(&mut data).unwrap();
            (f.name().unwrap().to_string(), data)
        })
        .collect()
}

fn zip_of(entries: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, data) in entries {
        w.start_file(name.as_str(), zip::write::SimpleFileOptions::default()).unwrap();
        w.write_all(data).unwrap();
    }
    w.finish().unwrap().into_inner()
}

#[test]
fn a_backup_carries_the_bytes_and_a_restore_checks_them() {
    let app = pooled_app();
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    let sys = app.site();
    let png = picture(4000, 9);
    let reference = kept(&sys, &png);
    live(&sys, "a.png", &reference);
    let hash = serde_json::from_str::<Value>(&reference).unwrap()["blob"].as_str().unwrap().to_string();
    let mut out = std::io::Cursor::new(Vec::new());
    cms_harness::backup::export(&app.ledger().conn(), &sys.conn(), &app.data_dir, &mut out).unwrap();
    let archive = out.into_inner();
    let name = format!("site-files/{}/{hash}", &hash[..2]);
    let all = entries(&archive);
    assert_eq!(all.iter().find(|(n, _)| *n == name).map(|(_, d)| d.clone()), Some(png.clone()), "{:?}", all.iter().map(|(n, _)| n).collect::<Vec<_>>());

    // Into an empty environment: the bytes are where the restored row finds them.
    let elsewhere = common::scratch::root().join(format!("hc-blobs-restore-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&elsewhere);
    std::fs::create_dir_all(&elsewhere).unwrap();
    as_reader(|| cms_harness::backup::unpack(std::io::Cursor::new(&archive), &elsewhere, None)).unwrap();
    let at = cms_harness::site::blob_path(&cms_harness::site::files_dir(&elsewhere, "site"), &cms_harness::site::BlobHash::parse(&hash).unwrap());
    assert_eq!(std::fs::read(&at).unwrap(), png);

    // Bytes that are not what their name says are refused, and not put where a file would read them.
    let other = common::scratch::root().join(format!("hc-blobs-bad-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&other);
    std::fs::create_dir_all(&other).unwrap();
    let bad: Vec<(String, Vec<u8>)> = all.into_iter().map(|(n, d)| if n == name { (n, b"not these".to_vec()) } else { (n, d) }).collect();
    let e = as_reader(|| cms_harness::backup::unpack(std::io::Cursor::new(&zip_of(&bad)), &other, None)).err().unwrap();
    assert!(e.contains("对不上"), "{e}");
    assert!(!cms_harness::site::blob_path(&cms_harness::site::files_dir(&other, "site"), &cms_harness::site::BlobHash::parse(&hash).unwrap()).exists());
    // A name that is not a hash is nothing of ours.
    let mut odd = bad;
    odd.push(("site-files/ab/not-a-hash".into(), b"x".to_vec()));
    assert!(cms_harness::backup::unpack(std::io::Cursor::new(&zip_of(&odd)), &other, None).err().unwrap().contains("不认识"));
    let _ = std::fs::remove_dir_all(&elsewhere);
    let _ = std::fs::remove_dir_all(&other);
}

#[tokio::test]
async fn a_moved_end_takes_the_bytes_of_its_files_along() {
    let app = pooled_app();
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    ok(&app, &builder(), "set_end", json!({ "name": "b", "title": "乙", "note": "x" }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "b/index.html", "content": "<h1>乙</h1>", "note": "x" }));
    publish_all(&app);
    let sys = app.site();
    let png = picture(2500, 10);
    live(&sys, "b/logo.png", &kept(&sys, &png));
    ok(&app, &builder(), "move_end", json!({ "name": "b", "to": "staff", "new_title": "员工", "confirm": "b", "note": "拆出去" }));
    let staff = app.system("staff").unwrap();
    assert!(cms_harness::site::blob_path(&staff.site_files(), &cms_harness::site::BlobHash::of(&png)).is_file());
    let (status, _, body) = fetch(&app, "/b/logo.png", None).await;
    assert_eq!((status, body), (StatusCode::OK, png));
}

#[tokio::test]
async fn a_take_out_hands_back_the_bytes() {
    let app = pooled_app();
    let sys = app.site();
    let png = picture(3500, 11);
    live(&sys, "index.html", &json!("<h1>首页</h1><img src=\"/a.png\" alt=\"\">").to_string());
    live(&sys, "a.png", &kept(&sys, &png));
    let dir = common::scratch::root().join(format!("hc-blobs-take-out-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();
    assert_eq!(std::fs::read(dir.join("site/a.png")).unwrap(), png);
    let _ = std::fs::remove_dir_all(&dir);
}

/// What this release stores, the previous one reads: every site file in a row is a JSON string (text, or a binary's
/// base64), never a reference, however it was written.
#[test]
fn this_release_stores_files_as_the_previous_one_reads_them() {
    let app = pooled_app();
    let png = picture(1200, 12);
    ok(&app, &builder(), "write_site_file", json!({ "path": "a.png", "content": b64(&png), "note": "x" }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "content": "<h1>v1</h1>", "note": "x" }));
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, data) in [("b.png", picture(900, 13)), ("c.woff2", picture(700, 14))] {
        zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(&data).unwrap();
    }
    let zip = zip.finish().unwrap().into_inner();
    ok(&app, &builder(), "upload_site_bundle", json!({ "zip_base64": b64(&zip), "note": "x" }));
    let first = publish_all(&app)["release_id"].as_i64().unwrap();
    ok(&app, &builder(), "write_site_file", json!({ "path": "a.png", "content": b64(&picture(1200, 15)), "note": "x" }));
    publish_all(&app);
    ok(&app, &builder(), "undo_release", json!({ "release_id": first + 1, "note": "x" }));
    let sys = app.site();
    let conn = sys.conn();
    let stored: Vec<String> = conn
        .prepare("SELECT published FROM site_files WHERE published IS NOT NULL UNION ALL SELECT draft FROM site_files WHERE draft IS NOT NULL UNION ALL SELECT doc FROM versions WHERE target LIKE 'file:%' AND doc IS NOT NULL UNION ALL SELECT prev FROM versions WHERE target LIKE 'file:%' AND prev IS NOT NULL")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(stored.len() >= 8, "{}", stored.len());
    for json in &stored {
        assert!(serde_json::from_str::<String>(json).is_ok(), "the previous release reads every one as a string: {json}");
    }
    assert!(!app.site().site_files().exists(), "nothing written beside the database");
}

#[tokio::test]
async fn a_move_takes_bytes_only_a_version_names_and_a_failed_one_leaves_nothing() {
    let app = pooled_app();
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    ok(&app, &builder(), "set_end", json!({ "name": "b", "title": "乙", "note": "x" }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "b/index.html", "content": "<h1>乙</h1>", "note": "x" }));
    publish_all(&app);
    let sys = app.site();
    let (old, now) = (picture(2600, 12), picture(2700, 13));
    live(&sys, "b/logo.png", &kept(&sys, &now));
    // Only an old version names these bytes.
    sys.conn()
        .execute("INSERT INTO versions(release_id, target, doc, prev, actor, note) VALUES ((SELECT max(id) FROM releases), 'file:b/logo.png', ?1, ?2, 't', 't')", params![kept(&sys, &now), kept(&sys, &old)])
        .unwrap();
    ok(&app, &builder(), "create_system", json!({ "name": "staff", "title": "员工", "note": "x" }));
    let staff = app.system("staff").unwrap();
    let there = |b: &[u8]| cms_harness::site::blob_path(&staff.site_files(), &cms_harness::site::BlobHash::of(b));
    // A folder that cannot take the bytes: the move fails whole, and nothing is left under a name there.
    std::fs::create_dir_all(staff.site_files()).unwrap();
    std::fs::write(staff.site_files().join(".tmp"), b"in the way").unwrap();
    let e = err(&app, &builder(), "move_end", json!({ "name": "b", "to": "staff", "confirm": "b", "note": "x" }));
    assert!(e.contains("一样"), "{e}");
    assert!(!there(&now).exists() && !there(&old).exists());
    assert_eq!(fetch(&app, "/b/logo.png", None).await.2, now);
    std::fs::remove_file(staff.site_files().join(".tmp")).unwrap();
    ok(&app, &builder(), "move_end", json!({ "name": "b", "to": "staff", "confirm": "b", "note": "x" }));
    assert_eq!((std::fs::read(there(&now)).unwrap(), std::fs::read(there(&old)).unwrap()), (now, old));
}

#[tokio::test]
async fn a_move_keeps_the_whole_copy_the_target_has_over_one_as_long_from_here() {
    let app = pooled_app();
    open_floor(&app);
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    ok(&app, &builder(), "set_end", json!({ "name": "b", "title": "乙", "note": "x" }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "b/index.html", "content": "<h1>乙</h1>", "note": "x" }));
    // An earlier logo, kept in the history only.
    let (old, new) = (picture(2500, 12), picture(2500, 13));
    for png in [&old, &new] {
        ok(&app, &builder(), "write_site_file", json!({ "path": "b/logo.png", "content": b64(png), "note": "x" }));
        publish_all(&app);
    }
    ok(&app, &builder(), "create_system", json!({ "name": "staff", "title": "员工", "note": "x" }));
    let (sys, staff) = (app.site(), app.system("staff").unwrap());
    kept(&staff, &old);
    // Here its bytes went bad and kept their length (a backup leaves out what only the history names, and says so);
    // there they are whole, and stay so.
    let hash = cms_harness::site::BlobHash::of(&old);
    std::fs::write(cms_harness::site::blob_path(&sys.site_files(), &hash), vec![0u8; old.len()]).unwrap();
    ok(&app, &builder(), "move_end", json!({ "name": "b", "to": "staff", "confirm": "b", "note": "x" }));
    assert!(std::fs::read(cms_harness::site::blob_path(&staff.site_files(), &hash)).unwrap() == old);
    let (status, _, body) = fetch(&app, "/b/logo.png", None).await;
    assert_eq!((status, body == new), (StatusCode::OK, true));
}

/// What a stop left, put right by the tick: bytes a sweep had taken aside and not yet put back go back on the next
/// tick, however recent the last sweep was (the first tick is as the server starts); an archive the settings page
/// was taking in, untouched for a day, goes with the next sweep, and one still coming stays.
#[test]
fn what_a_stopped_sweep_or_restore_left_is_put_right_by_the_tick() {
    let app = pooled_app();
    open_floor(&app);
    let sys = app.site();
    let files = sys.site_files();
    let bytes = b"bytes a row names".to_vec();
    let hash = cms_harness::site::BlobHash::of(&bytes);
    std::fs::create_dir_all(files.join(".tmp")).unwrap();
    let aside = files.join(".tmp").join(format!("swept-{hash}-0123456789abcdef"));
    std::fs::write(&aside, &bytes).unwrap();
    // A sweep just ran: the next whole one is an hour off.
    std::fs::write(files.join(".swept"), b"").unwrap();
    let (old, new) = (app.data_dir.join(".restore-00ff.zip"), app.data_dir.join(".restore-11ee.zip"));
    std::fs::write(&old, b"PK").unwrap();
    std::fs::File::options().append(true).open(&old).unwrap().set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 24 * 3600)).unwrap();
    std::fs::write(&new, b"PK").unwrap();
    cms_harness::blobs::sweep(&sys).unwrap();
    assert_eq!(std::fs::read(cms_harness::site::blob_path(&files, &hash)).unwrap(), bytes, "put back");
    assert!(!aside.exists());
    std::fs::remove_file(files.join(".swept")).unwrap();
    cms_harness::blobs::sweep(&sys).unwrap();
    assert!(!old.exists() && new.exists(), "a day untouched goes, one still coming stays");
}
