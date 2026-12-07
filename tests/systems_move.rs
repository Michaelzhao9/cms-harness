//! Moving an 端 into a system of its own (`move_end`): the 端 goes with its files, its accounts, the collections only
//! it uses and their records, history, search and uploads, and answers at the same address on its new system.
//! A collection another 端 also uses refuses the move; a move that fails half-way leaves both systems as they were.
mod common;

use axum::http::{header, Method, Request, StatusCode};
use cms_harness::Shared;
use common::*;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg==";
const HOST: &str = "example.com";

/// What a request answers: status, the cookie it leaves, the body.
async fn ask(app: &Shared, method: Method, path: &str, referer: Option<&str>, cookie: Option<&str>, body: Option<Value>) -> (StatusCode, String, String) {
    let mut r = Request::builder().method(method).uri(path).header(header::HOST, HOST);
    if let Some(from) = referer {
        r = r.header(header::REFERER, from);
    }
    if let Some(c) = cookie {
        r = r.header(header::COOKIE, c);
    }
    let body = match body {
        Some(b) => {
            r = r.header(header::CONTENT_TYPE, "application/json").header(header::ORIGIN, format!("https://{HOST}"));
            axum::body::Body::from(b.to_string())
        }
        None => axum::body::Body::empty(),
    };
    let resp = cms_harness::api::router(app.clone()).oneshot(r.body(body).unwrap()).await.unwrap();
    let status = resp.status();
    let cookie = resp.headers().get(header::SET_COOKIE).and_then(|v| v.to_str().ok()).unwrap_or_default().split(';').next().unwrap_or_default().to_string();
    (status, cookie, String::from_utf8_lossy(&resp.into_body().collect().await.unwrap().to_bytes()).into_owned())
}

async fn page(app: &Shared, path: &str) -> (StatusCode, String) {
    let (s, _, t) = ask(app, Method::GET, path, None, None, None).await;
    (s, t)
}

async fn signup(app: &Shared, end: &str, email: &str) -> String {
    let from = format!("https://{HOST}/{end}/");
    let (s, cookie, body) = ask(app, Method::POST, "/api/v1/members/signup", Some(&from), None, Some(json!({"email": email, "password": "long-enough-1"}))).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    cookie
}

async fn login(app: &Shared, end: &str, email: &str) -> (StatusCode, String) {
    let from = format!("https://{HOST}/{end}/");
    let (s, cookie, _) = ask(app, Method::POST, "/api/v1/members/login", Some(&from), None, Some(json!({"email": email, "password": "long-enough-1"}))).await;
    (s, cookie)
}

fn collection(app: &Shared, name: &str) {
    ok(app, &builder(), "create_collection", json!({"name": name, "title": name, "read": "public", "note": "x",
        "fields": [{"name": "title", "title": "标题", "type": "text", "required": true}, {"name": "cover", "title": "图", "type": "media"}]}));
}

fn names(list: &Value) -> Vec<String> {
    list.as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap().to_string()).collect()
}

/// System `site` with two 端: `a` (posts) and `b` (tasks with a picture, a function, a timer, accounts of its own).
async fn two_ends(app: &Shared) -> (String, String) {
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    ok(app, &builder(), "set_member_login", json!({"enabled": true, "note": "x"}));
    for end in ["a", "b"] {
        ok(app, &builder(), "set_end", json!({"name": end, "title": format!("{end} 端"), "signup": true, "note": "x"}));
    }
    collection(app, "posts");
    collection(app, "tasks");
    let up = ok(app, &builder(), "upload_media", json!({"filename": "a.png", "data_base64": PNG}))["path"].as_str().unwrap().to_string();
    ok(app, &builder(), "create_record", json!({"collection": "posts", "data": {"title": "甲的文章"}, "note": "x"}));
    ok(app, &builder(), "create_record", json!({"collection": "tasks", "data": {"title": "乙的任务", "cover": up}, "note": "x"}));
    for (path, content) in [
        ("a/index.html", "<h1>甲</h1>{% for p in collection('posts') %}<p>{{ p.title }}</p>{% endfor %}"),
        ("b/index.html", "<h1>乙</h1>{% for t in collection('tasks') %}<p>{{ t.title }}</p><img src=\"{{ t.cover }}\" alt=\"\">{% endfor %}"),
        ("b/_fn/who.js", "export default function (req) { return { tasks: db.query('tasks').items.length, member: req.member ? req.member.email : null }; }"),
        ("b/_fn/_jobs/tick.js", "export default function () { return {}; }"),
    ] {
        ok(app, &builder(), "write_site_file", json!({"path": path, "content": content, "note": "x"}));
    }
    ok(app, &builder(), "set_timer", json!({"name": "tick", "path": "/b/_fn/_jobs/tick", "every_minutes": 5, "note": "x"}));
    ok(app, &builder(), "publish", json!({"note": "发布"}));
    signup(app, "a", "reader@a.test").await;
    signup(app, "b", "worker@b.test").await;
    (up, "worker@b.test".into())
}

#[tokio::test]
async fn an_end_moves_into_a_new_system_and_both_go_on_working() {
    let app = app_at(&format!("https://{HOST}"));
    let (upload, worker) = two_ends(&app).await;
    let (_, cookie) = login(&app, "b", &worker).await;
    // A hand edit of each record, as the canvas keeps them: the moved record's goes with it, the other's stays.
    let n = |sys: &str, sql: &str| -> i64 { app.system(sys).unwrap().read().query_row(sql, [], |r| r.get(0)).unwrap() };
    let (post, task) = (n("site", "SELECT id FROM records WHERE collection = 'posts'"), n("site", "SELECT id FROM records WHERE collection = 'tasks'"));
    let edit = |id: i64| format!("_hc/r/{id}/title.html#1");
    let els = json!({"els": {edit(post): {"fp": "x", "style": {"base": {"color": "#123456"}}}, edit(task): {"fp": "y", "style": {"base": {"color": "#654321"}}}}});
    app.system("site").unwrap().conn().execute("INSERT OR REPLACE INTO options(key, published, draft) VALUES ('canvas', ?1, NULL)", [els.to_string()]).unwrap();
    // And a member's file the task shows (`media::note_uses`).
    app.system("site").unwrap().conn().execute("INSERT INTO file_uses(name, record) VALUES ('m1.png', ?1)", [task]).unwrap();
    let edited = |sys: &str| -> Vec<String> {
        let doc: Option<String> = app.system(sys).unwrap().read().query_row("SELECT published FROM options WHERE key = 'canvas'", [], |r| r.get(0)).ok();
        doc.map(|d| serde_json::from_str::<Value>(&d).unwrap()["els"].as_object().unwrap().keys().cloned().collect()).unwrap_or_default()
    };
    let used = |sys: &str| (n(sys, &format!("SELECT count(*) FROM versions WHERE target = 'record:{task}'")), n(sys, &format!("SELECT count(*) FROM file_uses WHERE record = {task}")));
    let (versions, uses) = used("site");
    assert!(versions > 0 && uses > 0, "the task has history and a member's file it shows: {versions}, {uses}");
    let e = err(&app, &builder(), "move_end", json!({"name": "b", "to": "staff", "new_title": "员工系统", "confirm": "a", "note": "拆出去"}));
    assert!(e.contains("confirm"), "{e}");
    let out = ok(&app, &builder(), "move_end", json!({"name": "b", "to": "staff", "new_title": "员工系统", "confirm": "b", "note": "拆出去"}));
    assert_eq!((out["from"].as_str(), out["to"].as_str(), out["members"].as_i64(), out["records"].as_i64()), (Some("site"), Some("staff"), Some(1), Some(1)), "{out}");
    assert_eq!(out["collections"], json!(["tasks"]));
    assert_eq!(out["backups"].as_array().unwrap().len(), 1, "the old system's; the new one held nothing");

    // Where things are now.
    assert_eq!(names(&ok(&app, &reader(), "list_ends", json!({}))), ["", "a"]);
    assert_eq!(names(&ok(&app, &reader(), "list_ends", json!({"system": "staff"}))), ["b"]);
    assert!(err(&app, &reader(), "query_records", json!({"collection": "tasks"})).contains("tasks"));
    assert_eq!(ok(&app, &reader(), "query_records", json!({"system": "staff", "collection": "tasks"}))["total"], 1);
    assert_eq!(ok(&app, &reader(), "search", json!({"system": "staff", "q": "乙的任务"})).as_array().unwrap().len(), 1);
    assert_eq!(names(&ok(&app, &reader(), "list_timers", json!({"system": "staff"}))), ["tick"]);
    assert!(ok(&app, &reader(), "list_timers", json!({})).as_array().unwrap().is_empty());
    assert_eq!(ok(&app, &reader(), "list_versions", json!({"system": "staff", "target": "collection:tasks"})).as_array().map(Vec::len), Some(1), "its history came along");
    assert_eq!((used("site"), used("staff")), ((0, 0), (versions, uses)), "its record's history and the member's file it shows came along");
    assert_eq!((edited("site"), edited("staff")), (vec![edit(post)], vec![edit(task)]), "a record's hand edit goes with it");
    assert_eq!(ok(&app, &builder(), "list_members", json!({"system": "staff"}))["total"], 1);
    assert_eq!(ok(&app, &builder(), "list_members", json!({}))["total"], 1, "a's reader stays");

    // `b` at the same address, on its new system: its page with its picture, its function, its people.
    let (s, body) = page(&app, "/b/").await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert!(body.contains("乙的任务"), "{body}");
    let moved = upload.replace("/uploads/", "/uploads/~staff/");
    assert!(body.replace("&#x2f;", "/").contains(&moved), "the picture's address is the new system's: {body}");
    assert_eq!(page(&app, &moved).await.0, StatusCode::OK);
    let (_, _, who) = ask(&app, Method::GET, "/b/_fn/who", None, Some(&cookie), None).await;
    assert_eq!(serde_json::from_str::<Value>(&who).unwrap(), json!({"tasks": 1, "member": worker}), "still signed in");
    assert_eq!(login(&app, "b", &worker).await.0, StatusCode::OK);
    // `a` as it was.
    let (s, body) = page(&app, "/a/").await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert!(body.contains("甲的文章") && !body.contains("乙"), "{body}");
    assert_eq!(login(&app, "a", "reader@a.test").await.0, StatusCode::OK);
    // The 端 cannot be made again where it was: its name is the new system's now.
    assert!(err(&app, &builder(), "set_end", json!({"name": "b", "title": "又一个", "note": "x"})).contains("staff"));
}

#[tokio::test]
async fn a_collection_used_elsewhere_refuses_the_move_with_who_uses_it() {
    let app = app_at(&format!("https://{HOST}"));
    two_ends(&app).await;
    ok(&app, &builder(), "write_site_file", json!({"path": "index.html", "content": "{% for t in collection('tasks') %}{{ t.title }}{% endfor %}", "note": "x"}));
    ok(&app, &builder(), "write_site_file", json!({"path": "a/tasks.html", "content": "{% for t in collection('tasks') %}{{ t.title }}{% endfor %}", "note": "x"}));
    let e = err(&app, &builder(), "move_end", json!({"name": "b", "to": "staff", "new_title": "员工系统", "confirm": "b", "note": "x"}));
    assert!(e.contains("tasks") && e.contains("网站本身") && e.contains("端 a"), "{e}");
    assert!(app.system("staff").is_none(), "the system made for it is gone again");
    assert_eq!(names(&ok(&app, &reader(), "list_ends", json!({}))), ["", "a", "b"]);
    // Nor a move of the site itself, nor one by anyone but the top account.
    assert!(err(&app, &builder(), "move_end", json!({"name": "", "to": "staff", "new_title": "x", "confirm": "", "note": "x"})).contains("网站本身"));
    cms_harness::auth::create_admin(&app.ledger().conn(), "other@test", "builder", Some("secret-pass")).unwrap();
    let other = cms_harness::auth::admin_actor("other@test", "builder", None);
    assert!(err(&app, &other, "move_end", json!({"name": "b", "to": "staff", "new_title": "x", "confirm": "b", "note": "x"})).contains("只有最初"));
}

/// Into system `c` as it is made now (its content in its own database), and as an older version made it (its content
/// in data.db, as `site`'s is here): the move between two systems whose content is in data.db is every existing
/// install's.
#[tokio::test]
async fn a_move_that_fails_half_way_leaves_both_as_they_were() {
    for older in [false, true] {
        a_move_that_fails_half_way_into(older).await;
    }
}

async fn a_move_that_fails_half_way_into(older: bool) {
    let app = app_at(&format!("https://{HOST}"));
    let (_, worker) = two_ends(&app).await;
    ok(&app, &builder(), "create_system", json!({"name": "c", "title": "丙", "note": "x"}));
    if older {
        as_before(&app, "c");
    }
    let c = app.system("c").unwrap();
    assert_eq!(cms_harness::owncoll::moved::is_moved(&c.read()).unwrap(), !older);
    assert!(!cms_harness::owncoll::moved::is_moved(&app.site().read()).unwrap());
    // The other system's database refuses site files: its accounts and records are in by then.
    c.conn().execute_batch("CREATE TRIGGER no_files BEFORE INSERT ON site_files BEGIN SELECT RAISE(ABORT, 'disk full'); END;").unwrap();
    let e = err(&app, &builder(), "move_end", json!({"name": "b", "to": "c", "confirm": "b", "note": "x"}));
    assert!(e.contains("没有挪") && e.contains("disk full"), "{e}");
    // `site` as it was.
    assert_eq!(names(&ok(&app, &reader(), "list_ends", json!({}))), ["", "a", "b"]);
    assert_eq!(ok(&app, &builder(), "list_members", json!({}))["total"], 2);
    assert_eq!(ok(&app, &reader(), "query_records", json!({"collection": "tasks"}))["total"], 1);
    assert_eq!(names(&ok(&app, &reader(), "list_timers", json!({}))), ["tick"]);
    let (s, body) = page(&app, "/b/").await;
    assert!(s == StatusCode::OK && body.contains("乙的任务"), "{body}");
    assert_eq!(login(&app, "b", &worker).await.0, StatusCode::OK);
    // `c` as it was: nothing, not even a copied upload.
    assert!(ok(&app, &reader(), "list_ends", json!({"system": "c"})).as_array().unwrap().is_empty());
    assert_eq!(ok(&app, &builder(), "list_members", json!({"system": "c"}))["total"], 0);
    assert!(ok(&app, &reader(), "list_collections", json!({"system": "c"})).as_array().unwrap().is_empty());
    assert!(ok(&app, &reader(), "list_timers", json!({"system": "c"})).as_array().unwrap().is_empty());
    assert!(std::fs::read_dir(c.uploads()).map_or(true, |d| d.flatten().all(|f| f.path().is_dir())), "no upload left behind");
    // Once the other system takes files again, the same move goes through.
    c.conn().execute_batch("DROP TRIGGER no_files").unwrap();
    let out = ok(&app, &builder(), "move_end", json!({"name": "b", "to": "c", "confirm": "b", "note": "x"}));
    assert_eq!(out["backups"].as_array().unwrap().len(), 2);
    let (s, body) = page(&app, "/b/").await;
    assert!(s == StatusCode::OK && body.contains("乙的任务"), "{body}");
}

/// A front end wrapped as it came keeps its two marks through a move: the files its wrap held back stay held back,
/// its pages are still sent as written and not drawn as templates, live and drafted alike; the system it left keeps
/// no entry for files it no longer has.
#[tokio::test]
async fn a_moved_end_keeps_what_its_wrap_held_back_and_sends_its_pages_as_they_came() {
    use std::io::Write;
    let zip = |files: &[(&str, &[u8])]| {
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, bytes) in files {
            w.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            w.write_all(bytes).unwrap();
        }
        base64::Engine::encode(&base64::engine::general_purpose::STANDARD, w.finish().unwrap().into_inner())
    };
    let app = pooled_app();
    // The first admin made: the one who may move an 端 between systems.
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    ok(&app, &builder(), "set_end", json!({ "name": "shop", "title": "商店", "note": "建" }));
    publish_all(&app);
    let index: &[u8] = b"<h1>Shop {{ 1 + 1 }}</h1>";
    ok(&app, &builder(), "wrap_project", json!({ "end": "shop", "zip_base64": zip(&[("index.html", index), ("config.json", b"{\"password\":1}")]), "note": "包进来" }));
    publish_all(&app);
    // A second wrap, not published: one more file held back, in the draft only.
    ok(&app, &builder(), "wrap_project", json!({ "end": "shop", "zip_base64": zip(&[("index.html", index), ("config.json", b"{\"password\":1}"), ("notes.md", b"# private")]), "note": "再包" }));
    let shop = |app: &Shared| {
        let app = app.clone();
        async move {
            let held = [page_status(&app, "/shop/config.json").await, page_status(&app, "/shop/notes.md").await];
            let (s, body) = page(&app, "/shop/").await;
            (held, s, body)
        }
    };
    let (held, s, body) = shop(&app).await;
    assert_eq!(held, [StatusCode::NOT_FOUND; 2]);
    assert!(s == StatusCode::OK && body.contains("{{ 1 + 1 }}"), "{s} {body}");

    ok(&app, &builder(), "move_end", json!({ "name": "shop", "to": "store", "new_title": "商店系统", "confirm": "shop", "note": "拆出去" }));
    let (held, s, body) = shop(&app).await;
    assert_eq!(held, [StatusCode::NOT_FOUND; 2], "held back after the move");
    assert!(s == StatusCode::OK && body.contains("{{ 1 + 1 }}"), "sent as it came, not drawn: {s} {body}");
    // The draft came too: published there, the second wrap's file stays held back.
    ok(&app, &builder(), "publish", json!({ "system": "store", "note": "发布" }));
    let (held, s, body) = shop(&app).await;
    assert_eq!(held, [StatusCode::NOT_FOUND; 2], "held back once the moved draft is published");
    assert!(s == StatusCode::OK && body.contains("{{ 1 + 1 }}"), "{s} {body}");
    // What stays behind names none of the files that left.
    let site = app.site();
    for preview in [false, true] {
        let site = site.conn();
        let held = cms_harness::changes::setting(&site, cms_harness::site::HELD_BACK, preview);
        assert!(!held.to_string().contains("shop/"), "{held}");
        assert!(cms_harness::changes::setting(&site, cms_harness::site::AS_IS, preview).get("shop").is_none());
    }
}

async fn page_status(app: &Shared, path: &str) -> StatusCode {
    page(app, path).await.0
}
