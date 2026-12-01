//! Moving an environment from one database to another: every row arrives, and the site answers as it did.
//! The copy is tried SQLite → SQLite always. With `HC_TEST_DATABASE_URL` naming a Postgres server it goes
//! SQLite → Postgres → SQLite, and the tests that are about Postgres (each says so) run at all.

mod common;

use axum::http::{header, StatusCode};
use cms_harness::convert::{adopt, copy_all, holds_data};
use cms_harness::db::{Connection, Value as Stored};
use cms_harness::{store, App, Shared};
use common::*;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn sqlite() -> Connection {
    store::setup(Connection::open_in_memory().unwrap()).unwrap()
}

/// A Postgres database of its own (a schema, dropped with the connection), when there is a server to ask.
fn postgres() -> Option<Connection> {
    std::env::var("HC_TEST_DATABASE_URL").ok().map(|url| store::setup(Connection::open_scratch(&url).unwrap()).unwrap())
}

/// An empty database on each engine there is.
fn engines() -> Vec<Connection> {
    postgres().into_iter().chain([sqlite()]).collect()
}

fn dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("hc-convert-{:016x}", rand::random::<u64>()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn on(conn: Connection, data: &Path) -> Shared {
    App::new(common::file_ledger(data), conn, data.to_path_buf(), "http://127.0.0.1:4200".into(), "测试站".into())
}

/// Every row of every table that is copied, each value through `show`, sorted.
fn rows(conn: &Connection, show: fn(&Stored) -> String) -> BTreeMap<String, Vec<String>> {
    let made_again = |t: &str| t.starts_with("search") || t == "epochs";
    let rows = |table: &String| {
        // Not Postgres's own numbering of keyless rows.
        let columns: Vec<String> = conn.columns(table).unwrap().into_iter().filter(|c| c != "rowid").map(|c| format!("\"{c}\"")).collect();
        let mut stmt = conn.prepare(&format!("SELECT {} FROM {table}", columns.join(", "))).unwrap();
        let mut rows: Vec<String> = stmt.query_map([], |r| Ok((0..columns.len()).map(|i| show(r.get_ref(i).unwrap())).collect::<Vec<_>>().join(" | "))).unwrap().map(Result::unwrap).collect();
        rows.sort();
        rows
    };
    conn.tables().unwrap().into_iter().filter(|t| !made_again(t)).map(|t| (t.clone(), rows(&t))).collect()
}

/// What two databases are compared by, whatever their engines: every value as text, as Postgres hands it over.
fn dump(conn: &Connection) -> BTreeMap<String, Vec<String>> {
    rows(conn, |v| match v {
        Stored::Null => "∅".to_string(),
        Stored::Integer(n) => n.to_string(),
        Stored::Real(n) => n.to_string(),
        Stored::Text(t) => t.clone(),
        Stored::Blob(b) => format!("{b:?}"),
    })
}

fn png() -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::RgbImage::new(4, 4).write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

fn b64(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn q(text: &str) -> String {
    percent_encoding::utf8_percent_encode(text, percent_encoding::NON_ALPHANUMERIC).to_string()
}

/// What the tests go back to in a filled environment.
struct Made {
    /// A member's session, from before any copy.
    member: String,
    upload: String,
    /// The highest number a record was ever given; that record is deleted.
    gone: i64,
}

/// One of every kind of thing: admins, a session, a key; collections and records that are live, changed, moved,
/// deleted, dropped and never published; site files (a page, a binary, a function, a members' surface); a member with
/// attributes; settings and notes; releases and versions; a schedule; a notification waiting; a function's log; a
/// timer that has had its turn.
async fn fill(app: &Shared) -> Made {
    let b = builder();
    let file = |path: &str, content: &str| ok(app, &b, "write_site_file", json!({ "path": path, "content": content, "note": "写" }));
    let admin = admin_session(app, "builder").await;
    preview_base(app, &admin.0).await;
    key(app, &[cms_harness::auth::Scope::Write]);
    // Before anything is published, so that a publish leaves a message waiting to go out.
    cms_harness::hooks::add(&app.conn(), "https://hooks.example.com/x", "shh", &["publish".to_string()]).unwrap();

    let upload = ok(app, &editor(), "upload_media", json!({ "filename": "cup.png", "data_base64": b64(&png()) }))["path"].as_str().unwrap().to_string();
    ok(app, &b, "create_collection", json!({ "name": "posts", "title": "文章", "read": "public", "note": "建", "fields": [
        { "name": "title", "title": "标题", "type": "text", "index": true },
        { "name": "body", "title": "正文", "type": "richtext" },
        { "name": "cover", "title": "封面", "type": "media" }] }));
    let post = |title: &str, body: &str| ok(app, &b, "create_record", json!({ "collection": "posts", "note": "写", "data": { "title": title, "body": body, "cover": upload } }))["id"].as_i64().unwrap();
    let cup = post("手工陶瓷杯", "<p>每一只杯子要烧三周。</p>");
    let moved = post("Old name", "<p>Closed on Mondays.</p>");
    ok(app, &b, "set_view", json!({ "name": "posts_list", "title": "文章列表", "collection": "posts", "note": "n", "columns": ["title"], "filters": [], "sort": "title", "actions": ["create", "edit"] }));
    ok(app, &b, "set_member_login", json!({ "enabled": true, "note": "登录" }));
    ok(app, &b, "set_end", json!({ "name": "teacher", "title": "老师端", "enter": "member.kind == 'teacher'", "accounts": "site", "note": "建老师端" }));
    ok(app, &b, "set_site_settings", json!({ "name": "陶瓷小站", "note": "改名" }));
    ok(app, &b, "set_site_notes", json!({ "text": "这个站卖手工陶瓷。", "note": "备忘" }));
    file("index.html", "<h1>首页</h1>{% for p in collection('posts', sort='id') %}<p>{{ p.title }}<img src=\"{{ p.cover }}\"></p>{% endfor %}");
    file("_item.html", "<h1>{{ item.title }}</h1>{{ item.body }}");
    file("search.html", "{% for r in search(request.query.q or '') %}<li>{{ r.title }}</li>{% endfor %}");
    file("logo.png", &b64(&png()));
    file("_fn/hello.js", "export default function (req) { console.log('asked by', req.query.name); return { hello: req.query.name, posts: db.query('posts', {}).total } }");
    file("teacher/index.html", "<h1>{{ member.kind }} 的工作台</h1>");
    ok(app, &b, "set_timer", json!({ "name": "hourly", "path": "/_fn/hello", "every_minutes": 60, "note": "每小时" }));
    publish_all(app);
    // The timer is seen, and an hour later it runs: when it last did is a row of its own.
    cms_harness::timers::run_due(app, 1_800_000_000);
    assert_eq!(cms_harness::timers::run_due(app, 1_800_003_600), 1);

    // History: an edit and a new address go live (the old address redirects from then on).
    ok(app, &b, "update_record", json!({ "id": cup, "note": "改", "data": { "body": "<p>每一只杯子要烧四周。</p>" } }));
    ok(app, &b, "update_record", json!({ "id": moved, "note": "改网址", "data": {}, "slug": "new-name" }));
    publish_all(app);
    // Left as drafts: a record never published, a change to a live one, a file, and a time to publish them.
    post("只有草稿", "");
    ok(app, &b, "update_record", json!({ "id": cup, "note": "草稿", "data": { "title": "还没发布的标题" } }));
    file("draft.html", "<h1>还没发布</h1>");
    let later: String = app.conn().query_row("SELECT datetime('now', '+30 days')", [], |r| r.get(0)).unwrap();
    ok(app, &b, "schedule_publish", json!({ "at": later[..16], "note": "到时候发布", "tz_offset_minutes": 0 }));
    // A record published and then deleted stays as a row with nothing live in it.
    let buried = post("发布过又删掉的", "");
    let only = json!({ "note": "发布", "targets": [format!("record:{buried}")] });
    ok(app, &b, "publish", only.clone());
    ok(app, &b, "delete_record", json!({ "id": buried, "note": "删" }));
    ok(app, &b, "publish", only);
    // The last record made is dropped before it was ever published: its number is the highest ever given, and
    // no row has it.
    let gone = post("要删掉的", "");
    ok(app, &b, "delete_record", json!({ "id": gone, "note": "删" }));

    // A member, with attributes a builder gave; a wrong password counted against them; a function that logged.
    let (status, headers, _) = post_form_json(app, "/api/v1/members/signup", json!({ "email": "t@example.com", "password": "long-enough-1", "name": "王老师" })).await;
    assert_eq!(status, StatusCode::OK);
    let member = headers[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap().to_string();
    let id: i64 = app.conn().query_row("SELECT id FROM members", [], |r| r.get(0)).unwrap();
    ok(app, &editor(), "set_member_data", json!({ "id": id, "data": { "kind": "teacher", "class": 3 }, "note": "设属性" }));
    post_json(app, "/api/v1/members/login", None, json!({ "email": "t@example.com", "password": "wrong-password" })).await;
    assert_eq!(get_with(app, "/_fn/hello?name=fill", None).await.0, StatusCode::OK);

    // What only the settings pages write.
    let ledger = app.ledger().conn();
    cms_harness::llm::save(&ledger, "anthropic", "", "claude-test", Some("sk-test")).unwrap();
    cms_harness::websearch::save(&ledger, "brave", "", "brave-key", true).unwrap();
    cms_harness::skills::install(&ledger, vec![("SKILL.md".into(), "---\nname: tone\ndescription: 文案的语气\n---\n说人话。".into())], "upload", "builder@test").unwrap();
    cms_harness::shield::log(&ledger, "203.0.113.9", "probe", "/wp-login.php", "curl/8");
    drop(ledger);
    let conn = app.conn();
    conn.execute("INSERT INTO site_settings(key, value) VALUES ('kept', '是')", []).unwrap();
    let top: i64 = conn.query_row("SELECT max(id) FROM records", [], |r| r.get(0)).unwrap();
    assert!(top < gone, "the deleted record's row is gone");
    Made { member, upload, gone }
}

/// A JSON POST from the site, with the response's headers.
async fn post_form_json(app: &Shared, path: &str, body: serde_json::Value) -> (StatusCode, axum::http::HeaderMap, String) {
    use tower::ServiceExt;
    let req = axum::http::Request::post(path).header(header::CONTENT_TYPE, "application/json").body(axum::body::Body::from(body.to_string())).unwrap();
    let resp = cms_harness::api::router(app.clone()).oneshot(req).await.unwrap();
    let (status, headers) = (resp.status(), resp.headers().clone());
    let bytes = http_body_util::BodyExt::collect(resp.into_body()).await.unwrap().to_bytes();
    (status, headers, String::from_utf8_lossy(&bytes).into_owned())
}

/// What the site says from outside: the home page, a record's page and its old address, a search in Chinese, a
/// binary file, an upload, a function, a members' surface (as a visitor, and with the session the member already
/// had), and the member's login by password.
async fn answers(app: &Shared, made: &Made) -> Vec<String> {
    let mut said = vec![];
    for path in ["/", "/posts/new-name", "/posts/old-name", &format!("/search?q={}", q("陶瓷")), "/search?q=monday", "/logo.png", &made.upload, "/_fn/hello?name=x", "/teacher/"] {
        for cookie in [None, Some(made.member.as_str())] {
            let (status, headers, body) = get_with(app, path, cookie).await;
            // A picture by its size: its bytes are not text.
            let body = if path.ends_with(".png") { format!("{} bytes", body.len()) } else { body };
            said.push(format!("{path} {status} {:?} {body}", headers.get(header::LOCATION)));
        }
    }
    for password in ["long-enough-1", "wrong-password"] {
        let (status, v) = post_json(app, "/api/v1/members/login", None, json!({ "email": "t@example.com", "password": password })).await;
        said.push(format!("login {status} {} {}", v["member"]["email"], v["member"]["kind"]));
    }
    said
}

#[tokio::test]
async fn everything_arrives_and_the_site_answers_the_same() {
    let data = dir();
    let first = on(sqlite(), &data);
    let made = fill(&first).await;
    // SQLite → Postgres → SQLite, or SQLite → SQLite when there is no Postgres to ask.
    let mut ends = vec![first];
    for to in engines() {
        let counts = copy_all(&ends.last().unwrap().conn(), &to, false).unwrap();
        let rows = |table: &str| counts.iter().find(|(t, _)| *t == table).unwrap().1;
        assert_eq!((rows("records"), rows("members"), rows("url_history"), rows("schedules"), rows("timer_runs")), (4, 1, 1, 1, 1), "{counts:?}");
        assert!(rows("hook_outbox") > 0 && rows("versions") > rows("releases"), "{counts:?}");
        ends.push(on(to, &data));
    }
    let original = dump(&ends[0].conn());
    assert!(original.values().filter(|rows| !rows.is_empty()).count() >= 19, "most of a system's tables have rows: {:?}", original.iter().filter(|(_, rows)| rows.is_empty()).map(|(t, _)| t).collect::<Vec<_>>());
    for end in &ends[1..] {
        let copy = dump(&end.conn());
        for (table, rows) in &original {
            assert_eq!(&copy[table], rows, "{table} on {:?}", end.conn().engine());
        }
    }

    // Both ends of the chain are SQLite, which keeps each value's type with it: a number is still a number.
    let typed = |app: &Shared| rows(&app.conn(), |v| format!("{v:?}"));
    assert_eq!(typed(&ends[0]), typed(ends.last().unwrap()));

    // The same answers from outside, wherever the environment is.
    let expected = answers(&ends[0], &made).await;
    let all = expected.join("\n");
    for needle in ["<p>手工陶瓷杯<img", "/posts/old-name 301 Moved Permanently Some(\"/posts/new-name\")", "<li>手工陶瓷杯</li>", "<li>Old name</li>", "\"hello\":\"x\"", "teacher 的工作台", "/teacher/ 303", "login 200 OK \"t@example.com\" \"teacher\"", "login 401"] {
        assert!(all.contains(needle), "{needle} is not in:\n{all}");
    }
    assert!(all.contains(&format!("{} 200 OK", made.upload)), "{all}");
    for end in &ends[1..] {
        assert_eq!(answers(end, &made).await, expected, "on {:?}", end.conn().engine());
    }

    // And it goes on working where it landed: a new record gets a number no record ever had, and publishing it
    // reaches the search and the page a visitor was already served.
    for end in &ends {
        let id = ok(end, &builder(), "create_record", json!({ "collection": "posts", "note": "写", "data": { "title": "搬家之后的茶壶" } }))["id"].as_i64().unwrap();
        assert_eq!(id, made.gone + 1, "on {:?}", end.conn().engine());
        ok(end, &builder(), "publish", json!({ "note": "发布", "targets": [format!("record:{id}")] }));
        assert!(get_text(end, &format!("/search?q={}", q("茶壶"))).await.contains("<li>搬家之后的茶壶</li>"));
        assert!(get_text(end, "/").await.contains("搬家之后的茶壶"));
        // A timer goes on from where it was: not again for the hour it has had, and then for the next.
        let turns = (cms_harness::timers::run_due(end, 1_800_003_660), cms_harness::timers::run_due(end, 1_800_007_200));
        assert_eq!(turns, (0, 1), "on {:?}", end.conn().engine());
    }
}

#[tokio::test]
async fn a_database_that_holds_something_is_refused_unless_it_is_to_be_replaced() {
    for to in engines() {
        let first = on(sqlite(), &dir());
        fill(&first).await;
        // Another site, live and with a page already served.
        let other = on(to, &dir());
        ok(&other, &builder(), "create_collection", json!({ "name": "old", "title": "旧", "read": "public", "note": "建", "fields": [{ "name": "title", "title": "标题", "type": "text", "index": true }] }));
        ok(&other, &builder(), "create_record", json!({ "collection": "old", "note": "写", "data": { "title": "旧站的花瓶" } }));
        ok(&other, &builder(), "write_site_file", json!({ "path": "index.html", "content": "<h1>旧站</h1>", "note": "写" }));
        publish_all(&other);
        assert!(get_text(&other, "/").await.contains("旧站"));
        let before = dump(&other.conn());

        let refused = copy_all(&first.conn(), &other.conn(), false).unwrap_err();
        assert!(refused.contains("已经有内容"), "{refused}");
        assert_eq!(dump(&other.conn()), before);

        copy_all(&first.conn(), &other.conn(), true).unwrap();
        assert_eq!(dump(&other.conn()), dump(&first.conn()));
        // What is made from the rows is the new rows': the search, the field indexes, the cached page.
        let found = |text: &str| cms_harness::search::search(&other.conn(), text, None, cms_harness::access::Viewer::Anon, 5).unwrap().len();
        assert_eq!((found("花瓶"), found("陶瓷")), (0, 1));
        let indexes: Vec<String> = other.conn().indexes().unwrap().into_iter().map(|(name, _)| name).filter(|name| name.starts_with("hc:")).collect();
        assert_eq!(indexes, ["hc:posts:title"]);
        assert!(get_text(&other, "/").await.contains("首页"), "a page cached from the old rows is not served");
    }
}

#[test]
fn a_copy_that_fails_changes_nothing() {
    // A row the other side's rules refuse, in a table that comes after others.
    let from = sqlite();
    from.execute_batch("INSERT INTO collections(name) VALUES ('kept');
        PRAGMA ignore_check_constraints = ON;
        INSERT INTO members(email, password_hash, status) VALUES ('m@test', 'x', 'asleep');").unwrap();
    for to in engines() {
        assert!(copy_all(&from, &to, false).unwrap_err().contains("members"));
        assert!(!holds_data(&to).unwrap(), "an empty database stays empty");
        to.execute("INSERT INTO members(email, password_hash) VALUES ('kept@test', 'x')", []).unwrap();
        let before = dump(&to);
        assert!(copy_all(&from, &to, true).is_err());
        assert_eq!(dump(&to), before, "and one that held something keeps it");
        // Its triggers are at work again.
        to.execute("INSERT INTO records(collection, published) VALUES ('c', '{\"t\":\"x\"}')", []).unwrap();
        assert_eq!(to.query_row("SELECT n FROM epochs WHERE key = 'records'", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
    }
}

fn kept_files(data: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(data).unwrap().map(|e| e.unwrap().path()).filter(|p| p.file_name().unwrap().to_string_lossy().starts_with("harness.before-postgres-")).collect()
}

/// Needs Postgres: runs when `HC_TEST_DATABASE_URL` is set.
#[tokio::test]
async fn an_empty_postgres_takes_over_what_the_sqlite_file_holds() {
    let Some(pg) = postgres() else { return };
    let data = dir();
    let file = data.join("harness.db");
    let before = {
        let app = on(store::open(file.to_str().unwrap()).unwrap(), &data);
        fill(&app).await;
        let rows = dump(&app.conn());
        rows
    };
    adopt(&pg, &file).unwrap();
    assert_eq!(dump(&pg), before);
    // The file is kept as the copy from before, under a name nothing opens by itself.
    let kept = kept_files(&data);
    assert!(kept.len() == 1 && kept[0].extension().unwrap() == "db" && !file.exists(), "{kept:?}");
    assert_eq!(dump(&store::open(kept[0].to_str().unwrap()).unwrap()), before);
    adopt(&pg, &file).unwrap();
    // A file beside a Postgres that already holds something is left alone, and so is what Postgres holds.
    std::fs::copy(&kept[0], &file).unwrap();
    pg.execute("DELETE FROM shield_events", []).unwrap();
    adopt(&pg, &file).unwrap();
    assert!(file.exists() && kept_files(&data).len() == 1 && dump(&pg)["shield_events"].is_empty());
}

/// Needs Postgres: runs when `HC_TEST_DATABASE_URL` is set.
#[test]
fn a_move_that_fails_leaves_postgres_empty_and_the_file_where_it_was() {
    let Some(pg) = postgres() else { return };
    let data = dir();
    let file = data.join("harness.db");
    store::open(file.to_str().unwrap()).unwrap().execute_batch("PRAGMA ignore_check_constraints = ON; INSERT INTO members(email, password_hash, status) VALUES ('m@test', 'x', 'asleep');").unwrap();
    let failed = adopt(&pg, &file).unwrap_err();
    assert!(failed.contains("members") && failed.contains("没有成功"), "{failed}");
    assert!(!holds_data(&pg).unwrap() && kept_files(&data).is_empty());
    assert_eq!(store::open(file.to_str().unwrap()).unwrap().query_row("SELECT count(*) FROM members", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
    // An empty file, or none, is nothing to move.
    let empty = dir().join("harness.db");
    adopt(&pg, &empty).unwrap();
    assert!(!empty.exists());
    drop(store::open(empty.to_str().unwrap()).unwrap());
    adopt(&pg, &empty).unwrap();
    assert!(empty.exists() && !holds_data(&pg).unwrap());
}

/// Needs Postgres: runs when `HC_TEST_DATABASE_URL` is set. Servers that start at once on one empty database:
/// none fails on a table another is making, and the SQLite file moves in once.
#[test]
fn servers_starting_at_once_on_one_empty_postgres_do_not_collide() {
    let Ok(url) = std::env::var("HC_TEST_DATABASE_URL") else { return };
    let data = dir();
    let file = data.join("harness.db");
    store::open(file.to_str().unwrap()).unwrap().execute("INSERT INTO members(email, password_hash) VALUES ('m@test', 'x')", []).unwrap();
    // One schema they all open, as servers given one address open one database.
    let helper = Connection::open_scratch(&url).unwrap();
    let schema = format!("hc_shared_{:016x}", rand::random::<u64>());
    helper.execute_batch(&format!("CREATE SCHEMA {schema}")).unwrap();
    let shared = format!("{url}{}options=-c%20search_path%3D{schema}", if url.contains('?') { '&' } else { '?' });
    let starts: Vec<_> = (0..6)
        .map(|_| {
            let (shared, file) = (shared.clone(), file.clone());
            std::thread::spawn(move || cms_harness::convert::open(&shared, &file).map(|conn| conn.query_row("SELECT count(*) FROM members", [], |r| r.get::<_, i64>(0)).unwrap()))
        })
        .collect();
    let started: Vec<_> = starts.into_iter().map(|t| t.join().unwrap()).collect();
    helper.execute_batch(&format!("DROP SCHEMA {schema} CASCADE")).unwrap();
    assert_eq!(started, vec![Ok(1); 6]);
    assert!(kept_files(&data).len() == 1 && !file.exists());
}

/// The admin says which database the environment is on, and never the password to it.
#[tokio::test]
async fn settings_say_which_database_it_is() {
    let (app, said) = match std::env::var("HC_TEST_DATABASE_URL") {
        Ok(url) => {
            let app = app();
            let place = app.conn().server().unwrap().to_string();
            let password = url.split('@').next().unwrap().rsplit(':').next().unwrap().to_string();
            assert!(!place.contains(&password) && place.contains('/'), "{place}");
            // As the page writes a slash.
            (app, vec!["Postgres".to_string(), place.replace('/', "&#x2f;")])
        }
        Err(_) => {
            let data = dir();
            let app = on(store::open(data.join("harness.db").to_str().unwrap()).unwrap(), &data);
            (app, vec!["SQLite".to_string(), "harness.db".to_string(), " KB".to_string()])
        }
    };
    let builder = admin_session(&app, "builder").await;
    let (_, _, page) = get_with(&app, "/admin/settings", Some(&builder.0)).await;
    let row = &page[page.find("id=\"s-database\"").expect("the row")..];
    let row = &row[..row.find("</details>").unwrap()];
    for text in said.iter().map(String::as_str).chain(["HC_DATABASE_URL"]) {
        assert!(row.contains(text), "{text} is not in {row}");
    }
    assert!(!row.contains("<form") && !row.contains("<input"), "read-only: {row}");
    if let Ok(url) = std::env::var("HC_TEST_DATABASE_URL") {
        let password = url.split('@').next().unwrap().rsplit(':').next().unwrap();
        assert!(!page.contains(password), "the password is on the page");
    }
    let editor = admin_session(&app, "editor").await;
    assert!(!get_with(&app, "/admin/settings", Some(&editor.0)).await.2.contains("s-database"), "builders only");
}

/// After a move to Postgres the SQLite file is kept under another name. Starting without HC_DATABASE_URL would
/// make a new, empty SQLite file and serve an environment that looks wiped: it is refused, and says why.
#[test]
fn an_environment_that_moved_to_postgres_does_not_start_empty_on_sqlite() {
    let data = dir();
    let file = data.join("harness.db");
    drop(cms_harness::store::open(&file.to_string_lossy()).unwrap());
    std::fs::rename(&file, data.join("harness.before-postgres-20261127-080000.db")).unwrap();
    let e = cms_harness::convert::open(&file.to_string_lossy(), &file).err().expect("refused");
    assert!(e.contains("HC_DATABASE_URL") && e.contains("harness.before-postgres-20261127-080000.db"), "{e}");
    assert!(!file.exists(), "no empty file is made");
    // Where nothing ever moved, a new environment starts as always.
    let fresh = dir().join("harness.db");
    cms_harness::convert::open(&fresh.to_string_lossy(), &fresh).unwrap();
}
