//! What a third round of testing found: one test for each thing it reported.

mod common;

use axum::http::StatusCode;
use cms_harness::db::{Connection, Engine};
use cms_harness::{store, Shared};
use common::*;
use serde_json::json;
use std::time::{Duration, Instant};

fn file(app: &Shared, path: &str, content: &str) {
    ok(app, &builder(), "write_site_file", json!({"path": path, "content": content, "note": "写文件"}));
}

/// A live collection `slow` and a live function `/_fn/slow` that writes one record to it.
fn slow_function(app: &Shared) {
    ok(app, &builder(), "create_collection", json!({ "name": "slow", "title": "慢", "note": "建", "fields": [{ "name": "n", "title": "数", "type": "number" }] }));
    file(app, "_fn/slow.js", "export default () => ({ id: db.create('slow', { n: 1 }) })");
    publish_all(app);
}

fn slow_records(app: &Shared) -> i64 {
    app.conn().query_row("SELECT count(*) FROM records WHERE collection = 'slow'", [], |r| r.get(0)).unwrap()
}

// ---- 1: a function's 500 ms hold for the SQL a data call runs, and not for the wait before the run ----

#[tokio::test]
async fn a_data_call_whose_sql_runs_past_the_limit_is_stopped_there() {
    let app = app();
    slow_function(&app);
    // Writing a record of `slow` takes seconds: SQLite counts to fifty million, Postgres sleeps.
    let (slow, gone) = match app.conn().engine() {
        Engine::Sqlite => ("CREATE TRIGGER slow AFTER INSERT ON records WHEN new.collection = 'slow' BEGIN
            SELECT count(*) FROM (WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 50000000) SELECT x FROM c); END;", "DROP TRIGGER slow"),
        Engine::Postgres => ("CREATE FUNCTION hc_slow() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN PERFORM pg_sleep(5); RETURN NEW; END $$;
            CREATE TRIGGER slow AFTER INSERT ON records FOR EACH ROW WHEN (NEW.collection = 'slow') EXECUTE FUNCTION hc_slow();", "DROP TRIGGER slow ON records"),
    };
    app.conn().execute_batch(slow).unwrap();
    let started = Instant::now();
    let (status, body) = post_json(&app, "/_fn/slow", None, json!({})).await;
    let took = started.elapsed();
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert!(took < Duration::from_millis(1500), "the statement was stopped at the limit, not left to finish: {took:?}");
    let log = ok(&app, &builder(), "function_log", json!({ "path": "/_fn/slow" }));
    assert!(log[0]["error"].as_str().unwrap_or_default().contains("运行超过了时间上限（500 毫秒）"), "the same words as for JavaScript: {log}");
    assert_eq!(slow_records(&app), 0, "nothing it wrote is kept");
    // The writer is fine afterwards: the next statement is not stopped.
    app.conn().execute_batch(gone).unwrap();
    let (status, body) = post_json(&app, "/_fn/slow", None, json!({})).await;
    assert_eq!((status, slow_records(&app)), (StatusCode::OK, 1), "{body}");
}

/// A writer of its own on the database `app` is on, as another server on it has one: `None` for a database in
/// memory, which nothing else can open.
fn another_server(app: &Shared) -> Option<Connection> {
    let (path, schema) = {
        let conn = app.conn();
        let schema = conn.server().map(|_| conn.query_row("SELECT current_schema()", [], |r| r.get::<_, String>(0)).unwrap());
        (conn.path().map(String::from), schema)
    };
    let target = match (path.as_deref(), schema) {
        (Some(""), _) => return None,
        (Some(path), _) => path.to_string(),
        (None, schema) => {
            let url = std::env::var("HC_TEST_DATABASE_URL").unwrap();
            format!("{url}{}options=-c%20search_path%3D{}", if url.contains('?') { '&' } else { '?' }, schema.unwrap())
        }
    };
    Some(store::open(&target).unwrap())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn waiting_for_the_writer_before_the_run_is_not_on_its_clock() {
    let app = app();
    slow_function(&app);
    // It writes, then works for 300 ms: 300 ms of waiting on its clock would have stopped it.
    file(&app, "_fn/busy.js", "export default () => { const id = db.create('slow', { n: 1 }); const end = Date.now() + 300; while (Date.now() < end) {} return { id } }");
    publish_all(&app);
    // Another server's run is writing when the call comes in: it wrote, and works on for 450 ms holding that.
    // Where there is no other server, writes on this one are queued ahead.
    let (other, here) = (another_server(&app), app.clone());
    let ahead = std::thread::spawn(move || match other {
        Some(conn) => {
            let theirs = "export default () => { db.create('slow', { n: 2 }); const end = Date.now() + 450; while (Date.now() < end) {} return {} }";
            let out = cms_harness::func::run(&conn, std::path::Path::new("."), "_fn/theirs.js", theirs, &Default::default(), false);
            assert_eq!(out.error, None);
        }
        None => {
            let _writer = here.conn();
            std::thread::sleep(Duration::from_millis(450));
        }
    });
    std::thread::sleep(Duration::from_millis(150));
    let (status, body) = post_json(&app, "/_fn/busy", None, json!({})).await;
    ahead.join().unwrap();
    assert_eq!(status, StatusCode::OK, "{body}: {}", ok(&app, &builder(), "function_log", json!({})));
    assert!(body["id"].is_i64() && slow_records(&app) >= 1, "{body}");
}

// ---- 2: one server to a SQLite data folder ----

/// A server started by the test, stopped when it is dropped. Its output is kept open, so it can go on writing.
struct Server(std::process::Child, #[allow(dead_code)] std::io::BufReader<std::process::ChildStdout>);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The binary, on the data folder `dir`, with nothing else from the environment that would change where it looks.
fn cli(dir: &std::path::Path, args: &[&str], env: &[(&str, &str)]) -> std::process::Command {
    let mut c = std::process::Command::new(env!("CARGO_BIN_EXE_cms-harness"));
    c.args(args).env("HC_DATA", dir);
    for unset in ["HC_DB", "HC_ORIGIN", "HC_DATABASE_URL", "HC_ADMIN_PASSWORD", "HC_PORT"] {
        c.env_remove(unset);
    }
    c.envs(env.iter().copied());
    c
}

/// A server on `dir`, once it says it is listening on a free port; or what it said on stopping instead.
fn start(dir: &std::path::Path, env: &[(&str, &str)]) -> Result<Server, String> {
    use std::io::{BufRead, Read};
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port().to_string();
    let piped = std::process::Stdio::piped;
    let mut child = cli(dir, &[], env).env("HC_PORT", &port).stdout(piped()).stderr(piped()).spawn().unwrap();
    let mut out = std::io::BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    out.read_line(&mut line).unwrap();
    if line.contains("已启动") {
        return Ok(Server(child, out));
    }
    let mut said = String::new();
    child.stderr.take().unwrap().read_to_string(&mut said).unwrap();
    let _ = child.wait();
    Err(said)
}

fn temp_dir() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("hc-round-three-{:016x}", rand::random::<u64>()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn a_second_server_on_one_sqlite_data_folder_is_refused() {
    let dir = temp_dir();
    let first = start(&dir, &[]).unwrap();
    let said = start(&dir, &[]).err().expect("the second server does not start");
    assert!(said.contains(dir.to_str().unwrap()) && said.contains("另一个 cms-harness"), "names the folder and says why: {said}");
    // The commands work beside a running server.
    let out = cli(&dir, &["admin", "owner@test"], &[]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let zip = dir.join("b.zip");
    let out = cli(&dir, &["backup", zip.to_str().unwrap()], &[]).output().unwrap();
    assert!(out.status.success() && zip.exists(), "{}", String::from_utf8_lossy(&out.stderr));
    // Once it has stopped, another one starts.
    drop(first);
    drop(start(&dir, &[]).unwrap());

    // Several servers on one Postgres database are meant, even with one data folder.
    let Ok(url) = std::env::var("HC_TEST_DATABASE_URL") else { return };
    let helper = Connection::open_scratch(&url).unwrap();
    let schema = format!("hc_two_{:016x}", rand::random::<u64>());
    helper.execute_batch(&format!("CREATE SCHEMA {schema}")).unwrap();
    let shared = format!("{url}{}options=-c%20search_path%3D{schema}", if url.contains('?') { '&' } else { '?' });
    let (pg, both) = (temp_dir(), [("HC_DATABASE_URL", shared.as_str())]);
    let one = start(&pg, &both).unwrap();
    let two = start(&pg, &both).unwrap_or_else(|said| panic!("a second server on Postgres starts: {said}"));
    drop((one, two));
    helper.execute_batch(&format!("DROP SCHEMA {schema} CASCADE")).unwrap();
}

// ---- 3: a backup from the admin does not hold the writer ----

/// An app as a server has it, with a data folder: on Postgres, or on a SQLite file (a backup of a database in
/// memory cannot be restored into it). One published note.
fn site() -> Shared {
    let dir = temp_dir();
    std::fs::create_dir_all(dir.join("uploads")).unwrap();
    let conn = if std::env::var("HC_TEST_DATABASE_URL").is_ok() { common::store() } else { store::open(dir.join("harness.db").to_str().unwrap()).unwrap() };
    let app = cms_harness::App::new(conn, dir, "http://127.0.0.1:4200".into(), "测试站".into());
    ok(&app, &builder(), "create_collection", json!({ "name": "notes", "title": "笔记", "read": "public", "note": "建", "fields": [{ "name": "title", "title": "标题", "type": "text" }] }));
    note(&app, "备份之前");
    app
}

fn note(app: &Shared, title: &str) {
    ok(app, &builder(), "create_record", json!({ "collection": "notes", "note": "写", "data": { "title": title } }));
    publish_all(app);
}

fn notes(app: &Shared) -> Vec<String> {
    let v = ok(app, &reader(), "query_records", json!({ "collection": "notes" }));
    v["items"].as_array().unwrap().iter().map(|r| r["data"]["title"].as_str().unwrap_or_default().to_string()).collect()
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_backup_from_the_admin_lets_writes_through_and_restores() {
    use axum::http::{header, Request};
    use http_body_util::BodyExt;
    use std::io::Write;
    use tower::ServiceExt;
    let app = site();
    let (cookie, csrf) = admin_session(&app, "builder").await;
    // An upload the backup has to wait for: a pipe, which gives its bytes only when the test writes them.
    let pipe = app.data_dir.join("uploads").join("ab12cd.png");
    assert!(std::process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
    let ((reached, reading), (go, told)) = (std::sync::mpsc::channel(), std::sync::mpsc::channel::<()>());
    let at = pipe.clone();
    let feeder = std::thread::spawn(move || {
        // Opens once the backup opens it to read.
        let mut upload = std::fs::OpenOptions::new().write(true).open(&at).unwrap();
        reached.send(()).unwrap();
        told.recv().unwrap();
        upload.write_all(b"png bytes").unwrap();
    });
    let req = Request::post("/admin/settings/backup").header(header::CONTENT_TYPE, "application/x-www-form-urlencoded").header(header::COOKIE, &cookie);
    let backup = tokio::spawn(cms_harness::api::router(app.clone()).oneshot(req.body(axum::body::Body::from(format!("csrf={csrf}"))).unwrap()));
    reading.recv_timeout(Duration::from_secs(10)).expect("the backup gets to the upload");
    // While it waits there, a write gets the writer.
    let writer = app.clone();
    let wrote = tokio::time::timeout(Duration::from_secs(5), tokio::task::spawn_blocking(move || note(&writer, "备份之中"))).await;
    go.send(()).unwrap();
    feeder.join().unwrap();
    let resp = backup.await.unwrap().unwrap();
    assert!(wrote.is_ok(), "a write is not kept waiting until the backup is made");
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = resp.into_body().collect().await.unwrap().to_bytes().to_vec();
    let mut names: Vec<String> = zip::ZipArchive::new(std::io::Cursor::new(&bytes)).unwrap().file_names().map(|n| n.unwrap().to_string()).collect();
    names.sort();
    assert_eq!(names, ["backup.json", "harness.db", "uploads/ab12cd.png"]);
    // It is a backup like any other: it brings back the site as it was, and the upload.
    std::fs::remove_file(&pipe).unwrap();
    assert_eq!(notes(&app).len(), 2);
    cms_harness::backup::restore_live(&app, &bytes).unwrap();
    assert_eq!(notes(&app), ["备份之前"]);
    assert_eq!(std::fs::read(&pipe).unwrap(), b"png bytes");
}
