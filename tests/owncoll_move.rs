//! A system's content moved into its own database (`owncoll::moved`), on SQLite: moved in and back, written to by a
//! visitor, written to by another program, and stopped between the two commits of a write.
mod common;

use cms_harness::access::{self, Refusal, Submitter};
use cms_harness::db::Connection;
use cms_harness::owncoll::moved;
use cms_harness::{store, systems, App, Shared};
use common::*;
use serde_json::json;
use std::path::{Path, PathBuf};

/// A member's own upload, as a member's record holds it.
const PIC: &str = "0123456789abcdef0123456789abcdef.png";

fn dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("owncoll-move-{:016x}", rand::random::<u64>()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The environment in `dir` as a server opens it: system `site` in `systems/site/data.db`.
fn open(dir: &Path) -> Shared {
    let env = store::open_environment(dir, &dir.join("harness.db")).unwrap();
    let app = App::new(env.ledger, env.site, dir.to_path_buf(), "http://127.0.0.1:4200".into(), "测试站".into());
    systems::open_all(&app).unwrap();
    app
}

/// `open` on a new folder, its site's content in data.db as an older version made it (`as_before`): for the command
/// (`move-content`) these tests are about to move.
fn older(dir: &Path) -> Shared {
    let app = open(dir);
    as_before(&app, "site");
    app
}

/// A site with a live collection `notes` (a unique title, a number, a list, a member's picture), two records written
/// in the admin and one a member sent; the member's id.
fn site(dir: &Path) -> (Shared, i64) {
    let app = older(dir);
    ok(&app, &builder(), "set_member_login", json!({"enabled": true, "note": "登录"}));
    ok(&app, &builder(), "create_collection", json!({"name": "notes", "title": "留言", "read": "public", "create": "members", "update": "owner", "delete": "owner", "note": "x", "fields": [
        {"name": "title", "title": "标题", "type": "text", "unique": true}, {"name": "stars", "title": "评分", "type": "number"},
        {"name": "done", "title": "完成", "type": "boolean"}, {"name": "tags", "title": "标签", "type": "select", "options": ["甲", "乙"], "multiple": true},
        {"name": "pic", "title": "图", "type": "media"}]}));
    for (title, stars) in [("后台一", 5), ("后台二", 4)] {
        ok(&app, &builder(), "create_record", json!({"collection": "notes", "data": {"title": title, "stars": stars, "tags": ["甲"]}, "note": "x"}));
    }
    publish_all(&app);
    let member: i64 = app.conn().query_row("INSERT INTO members(email, password_hash, name) VALUES ('a@example.com', 'x', 'A') RETURNING id", [], |r| r.get(0)).unwrap();
    app.conn().execute("INSERT INTO member_files(name, member_id, bytes) VALUES (?1, ?2, 1)", cms_harness::db::params![PIC, member]).unwrap();
    access::submit(&app.conn(), "notes", &json!({"title": "会员的", "stars": 4.5, "done": true}), &Submitter::Member(member)).unwrap();
    (app, member)
}

/// The system's own database, opened as another program would.
fn app_db(dir: &Path) -> Connection {
    Connection::open(dir.join("systems/site/app.db")).unwrap()
}

/// Each live record of `notes` as one line, from data.db and from the system's table.
fn both(app: &Shared, dir: &Path) -> (Vec<String>, Vec<String>) {
    // `quote`: each value as SQL writes it, so 4 and 4.0 and '4' differ.
    let read = |c: &Connection, sql: &str| c.prepare(sql).unwrap().query_map([], |r| r.get::<_, String>(0)).unwrap().collect::<Result<Vec<_>, _>>().unwrap();
    let here = read(
        &app.conn(),
        "SELECT concat_ws('|', id, quote(json_extract(published, '$.title')), quote(json_extract(published, '$.stars')), version, quote(slug), quote(owner), \
         quote(json_extract(published, '$.pic')), quote(updated_at)) FROM records WHERE collection = 'notes' AND published IS NOT NULL ORDER BY id",
    );
    let app_db = app_db(dir);
    let there = match count(&app_db, "SELECT count(*) FROM sqlite_master WHERE name = 'notes'") {
        0 => vec![],
        _ => read(&app_db, "SELECT concat_ws('|', id, quote(title), quote(stars), _version, quote(_slug), quote(_owner), quote(pic), quote(_updated_at)) FROM notes ORDER BY id"),
    };
    (here, there)
}

fn setting(app: &Shared, key: &str) -> Option<String> {
    use cms_harness::db::OptionalExtension;
    app.conn().query_row("SELECT value FROM site_settings WHERE key = ?1", [key], |r| r.get(0)).optional().unwrap()
}

fn count(c: &Connection, sql: &str) -> i64 {
    c.query_row(sql, [], |r| r.get(0)).unwrap()
}

#[test]
fn a_system_moves_its_content_in_and_back_and_every_write_reaches_its_own_database_first() {
    let dir = dir();
    let (app, member) = site(&dir);
    let sys = app.system("site").unwrap();
    let before = both(&app, &dir).0;
    let said = moved::move_in(&sys).unwrap();
    assert!(said.contains("1 个集合、3 条线上记录"), "{said}");
    assert!(moved::move_in(&sys).unwrap_err().contains("已经在它自己的数据库里"));
    let (here, there) = both(&app, &dir);
    assert_eq!((here.clone(), there), (before.clone(), before), "every live record there as here");
    assert_eq!(count(&app_db(&dir), "SELECT count(*) FROM _collections"), 1);
    assert!(!std::fs::read_dir(&dir).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().starts_with(".move-content")), "the rehearsal's copies are gone");

    // A member's write goes there first, and data.db is even with the log after it.
    let id = access::submit(&app.conn(), "notes", &json!({"title": "搬家以后", "stars": 3, "pic": format!("/uploads/m/{PIC}")}), &Submitter::Member(member)).unwrap();
    access::update(&app.conn(), "notes", id, &json!({"stars": 2}), &Submitter::Member(member), None).unwrap();
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM own_out"), 0);
    assert_eq!(setting(&app, "own_seen").unwrap(), count(&app_db(&dir), "SELECT max(n) FROM _hc_changes").to_string());

    // A slug alone leaves the version as it is, on both sides.
    {
        let conn = app.conn();
        let tx = conn.savepoint("t").unwrap();
        conn.execute("UPDATE records SET slug = 'renamed' WHERE id = ?1", [id]).unwrap();
        moved::push(&conn, None, None).unwrap();
        tx.release().unwrap();
    }
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there, "slug and version alike after a slug alone");

    // Another program changes the record: the next write of it here is refused, as a conflict, and nothing of it kept.
    let outside = app_db(&dir);
    outside.execute("UPDATE notes SET title = '外面改的' WHERE id = ?1", [id]).unwrap();
    let v: i64 = outside.query_row("SELECT _version FROM notes WHERE id = ?1", [id], |r| r.get(0)).unwrap();
    let refused = access::update(&app.conn(), "notes", id, &json!({"stars": 1}), &Submitter::Member(member), None).unwrap_err();
    assert_eq!(refused.0, Refusal::Conflict, "{}", refused.1);
    assert_eq!(outside.query_row("SELECT stars FROM notes WHERE id = ?1", [id], |r| r.get::<_, i64>(0)).unwrap(), 2);
    // Its change is here once the write is refused, the version as it is there; tried again, the write is kept.
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    assert!(here.iter().any(|l| l.contains("外面改的") && l.contains(&format!("|{v}|"))), "{here:?}");
    access::update(&app.conn(), "notes", id, &json!({"stars": 1}), &Submitter::Member(member), None).unwrap();
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    assert!(here.iter().any(|l| l.starts_with(&format!("{id}|'外面改的'|1|{}|", v + 1))), "{here:?}");
    // At start there is nothing left to copy.
    moved::catch_up(&sys).unwrap();
    assert_eq!(both(&app, &dir).0, here);

    // Back: data.db is what is live again, the system's tables are gone, and data.db keeps nothing of the move.
    let said = moved::move_out(&sys).unwrap();
    assert!(said.contains("4 条线上记录"), "{said}");
    assert_eq!(both(&app, &dir).0, here);
    assert_eq!(count(&app_db(&dir), "SELECT count(*) FROM sqlite_master WHERE name IN ('notes', '_collections', '_hc_changes')"), 0);
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM sqlite_master WHERE name GLOB 'own_out*' OR name = 'own_held'"), 0);
    assert!(setting(&app, "content_home").is_none());
    assert!(setting(&app, "own_left").is_none(), "nothing of the move is left in data.db");
    // A write now touches data.db alone.
    access::update(&app.conn(), "notes", id, &json!({"stars": 1}), &Submitter::Member(member), None).unwrap();
    assert!(moved::move_out(&sys).unwrap_err().contains("本来就在"));

    // And in again, from what data.db has now. A rehearsal's folder a stop left an hour ago is taken away; one
    // another command may be using now is not.
    let (stale, young) = (dir.join(".move-content-0000dead"), dir.join(".move-content-0000beef"));
    for d in [&stale, &young] {
        std::fs::create_dir_all(d).unwrap();
        std::fs::write(d.join("data.db"), b"x").unwrap();
    }
    assert!(std::process::Command::new("touch").args(["-t", "202001010000"]).arg(&stale).status().unwrap().success());
    moved::move_in(&sys).unwrap();
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    assert!(!stale.exists() && young.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_move_that_stopped_half_way_is_done_again_and_one_changed_since_is_refused() {
    let dir = dir();
    let (app, _) = site(&dir);
    let sys = app.system("site").unwrap();
    // A move that stopped after the system's database committed: data.db never heard of it.
    let forget = |app: &Shared| {
        let conn = app.conn();
        conn.execute_batch("DELETE FROM site_settings WHERE key IN ('content_home', 'own_seen'); DROP TRIGGER own_out_new; DROP TRIGGER own_out_change; DROP TRIGGER own_out_gone; DROP TABLE own_out; DROP TABLE own_held;").unwrap();
    };
    moved::move_in(&sys).unwrap();
    forget(&app);
    moved::move_in(&sys).unwrap();
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    // Left behind again, and another program wrote there since: not taken away.
    forget(&app);
    app_db(&dir).execute("UPDATE notes SET stars = 9 WHERE id = (SELECT min(id) FROM notes)", []).unwrap();
    let e = moved::move_in(&sys).unwrap_err();
    assert!(e.contains("之后又被改过"), "{e}");
    assert_eq!(count(&app_db(&dir), "SELECT count(*) FROM notes WHERE stars = 9"), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_record_left_in_the_outbox_that_another_program_changed_refuses_one_write_not_every_one() {
    let dir = dir();
    let (app, member) = site(&dir);
    moved::move_in(&app.system("site").unwrap()).unwrap();
    let id: i64 = app.conn().query_row("SELECT id FROM records WHERE slug = '后台一'", [], |r| r.get(0)).unwrap();
    // A writer that does not push yet (a publish here) leaves the record in the outbox; another program changes it.
    app.conn().execute("UPDATE records SET slug = 'renamed' WHERE id = ?1", [id]).unwrap();
    app_db(&dir).execute("UPDATE notes SET title = '外面改的' WHERE id = ?1", [id]).unwrap();
    let new = json!({"title": "第二次", "stars": 1});
    let refused = access::submit(&app.conn(), "notes", &new, &Submitter::Member(member)).unwrap_err();
    assert!(refused.contains("别的程序改过"), "{refused}");
    // Settled as at start: the system's record is live here, what was here is its draft, and the next write is kept.
    let (live, draft): (String, String) = app.conn().query_row("SELECT published, draft FROM records WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert!(live.contains("外面改的") && draft.contains("后台一"), "{live} / {draft}");
    access::submit(&app.conn(), "notes", &new, &Submitter::Member(member)).unwrap();
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM own_out"), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The child of `a_stop_between_the_two_commits_is_caught_up_at_start`: one member's record, stopped by
/// `HC_TEST_OWNCOLL_CRASH` right after the system's database committed it.
#[test]
#[ignore]
fn child_writes_one_record() {
    let Ok(dir) = std::env::var("HC_TEST_OWNCOLL_DIR") else { return };
    let app = open(Path::new(&dir));
    let member: i64 = app.conn().query_row("SELECT id FROM members", [], |r| r.get(0)).unwrap();
    let _ = access::submit(&app.conn(), "notes", &json!({"title": "半路", "stars": 1, "pic": format!("/uploads/m/{PIC}")}), &Submitter::Member(member));
    unreachable!("stopped between the two commits");
}

#[test]
fn a_stop_between_the_two_commits_is_caught_up_at_start() {
    let dir = dir();
    {
        let (app, _) = site(&dir);
        moved::move_in(&app.system("site").unwrap()).unwrap();
    }
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child_writes_one_record", "--ignored", "--nocapture", "--test-threads=1"])
        .env("HC_TEST_OWNCOLL_DIR", &dir)
        .env("HC_TEST_OWNCOLL_CRASH", "between")
        .output()
        .unwrap();
    assert!(!out.status.success(), "the child was to stop: {}", String::from_utf8_lossy(&out.stderr));
    assert!(!String::from_utf8_lossy(&out.stderr).contains("unreachable"), "it stopped inside the write: {}", String::from_utf8_lossy(&out.stderr));
    // The system's database has it; data.db does not.
    assert_eq!(count(&app_db(&dir), "SELECT count(*) FROM notes WHERE title = '半路'"), 1);
    let app = open(&dir);
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM records WHERE json_extract(published, '$.title') = '半路'"), 0);
    // The next start copies it in: the record, what it carries, the member's file it holds, and the log looked at.
    systems::starting(&app);
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    let id: i64 = app.conn().query_row("SELECT id FROM records WHERE json_extract(published, '$.title') = '半路'", [], |r| r.get(0)).unwrap();
    let (owner, submitted): (Option<i64>, Option<String>) = app.conn().query_row("SELECT owner, submitted_at FROM records WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    let there: (Option<i64>, Option<String>) = app_db(&dir).query_row("SELECT _owner, _submitted_at FROM notes WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!((owner, submitted.clone()), there);
    assert!(owner.is_some() && submitted.is_some());
    assert_eq!(count(&app.conn(), &format!("SELECT count(*) FROM file_uses WHERE record = {id} AND name = '{PIC}'")), 1);
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM own_out"), 0);
    assert_eq!(setting(&app, "own_seen").unwrap(), count(&app_db(&dir), "SELECT max(n) FROM _hc_changes").to_string());
    // Started again: nothing more to do.
    systems::starting(&app);
    assert_eq!(both(&app, &dir), (here.clone(), here));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The child of `a_release_stopped_between_the_two_commits_is_published_again_at_start`: a change, a new record, a
/// deletion and a page in one release, stopped by `HC_TEST_OWNCOLL_CRASH` right after the system's database committed.
#[test]
#[ignore]
fn child_publishes_a_release() {
    let Ok(dir) = std::env::var("HC_TEST_OWNCOLL_DIR") else { return };
    let app = open(Path::new(&dir));
    let id_of = |slug: &str| -> i64 { app.conn().query_row("SELECT id FROM records WHERE slug = ?1", [slug], |r| r.get(0)).unwrap() };
    let (one, two) = (id_of("后台一"), id_of("后台二"));
    ok(&app, &builder(), "update_record", json!({"id": one, "data": {"stars": 3}, "note": "x"}));
    ok(&app, &builder(), "create_record", json!({"collection": "notes", "data": {"title": "新的", "stars": 2}, "note": "x"}));
    ok(&app, &builder(), "delete_record", json!({"id": two, "note": "x"}));
    ok(&app, &builder(), "write_site_file", json!({"path": "index.html", "content": "<h1>新的</h1>", "note": "x"}));
    let _ = cms_harness::tools::call(&app, &builder(), "publish", json!({"note": "半路的发布"}));
    unreachable!("stopped between the two commits");
}

/// A moved site whose release stopped between the two commits; `other`: its line in the system's database is
/// another environment's. The app opened again, before its start.
fn a_release_stopped(dir: &Path, other: bool) -> Shared {
    {
        let (app, _) = site(dir);
        // The person the release is published again as, at start.
        cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
        moved::move_in(&app.system("site").unwrap()).unwrap();
    }
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child_publishes_a_release", "--ignored", "--nocapture", "--test-threads=1"])
        .env("HC_TEST_OWNCOLL_DIR", dir)
        .env("HC_TEST_OWNCOLL_CRASH", "between")
        .output()
        .unwrap();
    assert!(!out.status.success(), "the child was to stop: {}", String::from_utf8_lossy(&out.stderr));
    assert!(!String::from_utf8_lossy(&out.stderr).contains("unreachable"), "it stopped inside the release: {}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(count(&app_db(dir), "SELECT count(*) FROM notes WHERE title = '新的'"), 1);
    assert_eq!(count(&app_db(dir), "SELECT count(*) FROM _hc_releases"), 1);
    if other {
        app_db(dir).execute("UPDATE _hc_releases SET harness = 'another'", []).unwrap();
    }
    let app = open(dir);
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM releases WHERE note = '半路的发布'"), 0);
    app
}

fn pending(app: &Shared) -> Vec<String> {
    let items = ok(app, &builder(), "list_pending", json!({}))["items"].clone();
    items.as_array().unwrap().iter().map(|i| i["target"].as_str().unwrap_or_default().to_string()).collect()
}

#[test]
fn a_release_stopped_between_the_two_commits_is_published_again_at_start() {
    let dir = dir();
    let app = a_release_stopped(&dir, false);
    assert_eq!(pending(&app).len(), 4, "{:?}", pending(&app));
    systems::starting(&app);
    // All of it is live, once, on both sides, with its line in the history.
    assert_eq!(pending(&app), Vec::<String>::new());
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    assert!(here.iter().any(|l| l.contains("|'后台一'|3|")) && here.iter().any(|l| l.contains("'新的'")) && !here.iter().any(|l| l.contains("后台二")), "{here:?}");
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM records WHERE json_extract(published, '$.title') = '新的'"), 1);
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM releases WHERE note = '半路的发布'"), 1);
    assert_eq!(ok(&app, &reader(), "get_site_file", json!({"path": "index.html"}))["content"], "<h1>新的</h1>");
    // Started again: nothing more.
    let releases = count(&app.conn(), "SELECT count(*) FROM releases");
    systems::starting(&app);
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM releases"), releases);
    assert_eq!(both(&app, &dir), (here.clone(), here));
    let _ = std::fs::remove_dir_all(&dir);

    // Another environment's line: its records are copied in as another program's writes, nothing is published.
    let dir = self::dir();
    let app = a_release_stopped(&dir, true);
    systems::starting(&app);
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    assert!(here.iter().any(|l| l.contains("'新的'")), "{here:?}");
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM releases WHERE note = '半路的发布'"), 0);
    assert!(pending(&app).contains(&"file:index.html".to_string()), "{:?}", pending(&app));
    let _ = std::fs::remove_dir_all(&dir);

    // A draft of it changed before the start: not published as the person did not see it; the rest waits.
    let dir = self::dir();
    let app = a_release_stopped(&dir, false);
    ok(&app, &builder(), "write_site_file", json!({"path": "index.html", "content": "<h1>又改了</h1>", "note": "x"}));
    systems::starting(&app);
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM releases WHERE note = '半路的发布'"), 0);
    assert!(pending(&app).contains(&"file:index.html".to_string()), "{:?}", pending(&app));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A call to a function, from an address of its own: its status and body.
async fn ask(app: &Shared, path: &str) -> (axum::http::StatusCode, serde_json::Value) {
    use tower::ServiceExt;
    static PEER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
    let n = PEER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let peer: std::net::SocketAddr = format!("10.8.{}.{}:4000", n / 250 % 250, 1 + n % 250).parse().unwrap();
    let req = axum::http::Request::get(path)
        .header(axum::http::header::USER_AGENT, "Mozilla/5.0 Chrome/130.0 Safari/537.36")
        .extension(axum::extract::ConnectInfo(peer))
        .body(axum::body::Body::empty())
        .unwrap();
    let resp = cms_harness::api::router(app.clone()).oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null))
}

/// `paths` asked at once while the test holds the writer, then let go: the runs that wait for it share batches
/// (as in `tests/batch.rs`).
async fn at_once(app: &Shared, paths: Vec<String>) -> Vec<(String, axum::http::StatusCode, serde_json::Value)> {
    at_once_after(app, paths, || {}).await
}

/// `at_once`, `meanwhile` done while the test holds the writer, before the runs are asked.
async fn at_once_after(app: &Shared, paths: Vec<String>, meanwhile: impl FnOnce()) -> Vec<(String, axum::http::StatusCode, serde_json::Value)> {
    let held = app.conn();
    meanwhile();
    let tasks: Vec<_> = paths.into_iter().map(|p| {
        let app = app.clone();
        tokio::spawn(async move {
            let (s, b) = ask(&app, &p).await;
            (p, s, b)
        })
    }).collect();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    drop(held);
    let mut out = vec![];
    for t in tasks {
        out.push(t.await.unwrap());
    }
    out
}

/// Runs of a function that writes a record, on a moved system, sharing batches: one whose statement ends the whole
/// transaction (`kill`) undoes the runs before it in its batch, there too (the batch's transaction there is undone
/// with data.db's), and they are run again alone: every run answered 200 has its record once, here and there.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn runs_whose_batch_a_later_run_undid_on_a_moved_system_are_run_again_and_kept_once_on_both_sides() {
    let dir = dir();
    let (app, _) = site(&dir);
    app.shield.set_config(cms_harness::shield::Config { mode: cms_harness::shield::Mode::Off, ..Default::default() });
    ok(&app, &builder(), "write_site_file", json!({"path": "_fn/one.js", "content": "export default function (req) { return db.create('notes', { title: req.query.n, stars: 1 }) }", "note": "t"}));
    // Writes nothing: a batch it begins stays open for the runs waiting behind it.
    ok(&app, &builder(), "write_site_file", json!({"path": "_fn/spin.js", "content": "export default function (req) { return 'done' }", "note": "t"}));
    publish_all(&app);
    let sys = app.system("site").unwrap();
    moved::move_in(&sys).unwrap();
    app.conn().execute_batch("CREATE TRIGGER killer AFTER INSERT ON records WHEN json_extract(new.published, '$.title') = 'kill' BEGIN SELECT RAISE(ROLLBACK, 'killed on purpose'); END;").unwrap();
    let alone = |app: &Shared| -> usize {
        let log = cms_harness::func::log(&app.conn(), Some("/_fn/one"), 100).unwrap();
        log.as_array().into_iter().flatten().filter(|l| l["logs"].to_string().contains("单独重跑")).count()
    };
    let titles = |c: &Connection, sql: &str| -> Vec<String> { c.prepare(sql).unwrap().query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap() };
    let mut again = 0;
    for round in 0..4 {
        let before = alone(&app);
        for path in ["/_fn/one", "/_fn/spin"] {
            app.site().fn_writes.lock().unwrap().insert(path.to_string());
            app.site().fn_quick.lock().unwrap().insert(path.to_string());
        }
        let paths = (0..24).map(|i| match i {
            9 => "/_fn/one?n=kill".to_string(),
            _ if i % 3 == 0 => format!("/_fn/spin?n={i}"),
            _ => format!("/_fn/one?n=r{round}-{i}"),
        }).collect();
        for (p, status, body) in at_once(&app, paths).await {
            if p.contains("spin") {
                assert_eq!(status.as_u16(), 200, "{p}: {body}");
                continue;
            }
            let title = p.split("n=").nth(1).unwrap();
            let want = if title == "kill" { 500 } else { 200 };
            assert_eq!(status.as_u16(), want, "{p}: {body}");
        }
        again += alone(&app) - before;
    }
    println!("runs undone with their batch and run again alone: {again}");
    assert!(again >= 1, "in 4 rounds no batch was undone by a later run");
    // Nothing waits to be copied either way, and each record is there once on both sides.
    moved::catch_up(&sys).unwrap();
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM own_out"), 0);
    let here = titles(&app.conn(), "SELECT json_extract(published, '$.title') FROM records WHERE collection = 'notes' AND published IS NOT NULL");
    let there = titles(&app_db(&dir), "SELECT title FROM notes");
    for round in 0..4 {
        for i in (0..24).filter(|i| *i != 9 && i % 3 != 0) {
            let t = format!("r{round}-{i}");
            assert_eq!((here.iter().filter(|h| **h == t).count(), there.iter().filter(|h| **h == t).count()), (1, 1), "{t}");
        }
    }
    assert!(!here.contains(&"kill".to_string()) && !there.contains(&"kill".to_string()));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The commits the SQLite file `db` has had since its write-ahead log last began, with the log's salt (as in
/// `tests/batch.rs`).
fn logged(db: &Path) -> (u32, u64) {
    let Ok(log) = std::fs::read(format!("{}-wal", db.display())) else { return (0, 0) };
    if log.len() < 32 {
        return (0, 0);
    }
    let at = |b: &[u8], i: usize| u32::from_be_bytes(b[i..i + 4].try_into().unwrap());
    let (page, salt) = (at(&log, 8) as usize, (at(&log, 16), at(&log, 20)));
    let mut commits = 0;
    for frame in log[32..].chunks_exact(24 + page) {
        if (at(frame, 8), at(frame, 12)) != salt {
            break;
        }
        commits += u64::from(at(frame, 4) != 0);
    }
    (salt.0, commits)
}

/// A moved site with `_fn/one.js`, which creates a note titled `n` (and fails when asked to), taught as a function
/// that writes and is quick, so that its runs may share batches.
fn batched_site(dir: &Path) -> Shared {
    let (app, _) = site(dir);
    app.shield.set_config(cms_harness::shield::Config { mode: cms_harness::shield::Mode::Off, ..Default::default() });
    ok(&app, &builder(), "write_site_file", json!({"path": "_fn/one.js", "content": "export default function (req) { if (req.query.fail) throw new Error('on purpose'); return db.create('notes', { title: req.query.n, stars: 1 }) }", "note": "t"}));
    publish_all(&app);
    moved::move_in(&app.system("site").unwrap()).unwrap();
    app.site().fn_writes.lock().unwrap().insert("/_fn/one".to_string());
    app.site().fn_quick.lock().unwrap().insert("/_fn/one".to_string());
    app
}

/// Runs of a function that writes a record on a moved system share a commit as they do on one not moved: one
/// commit there and one here for a batch, there first. One that fails is undone on both sides, the others kept.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn runs_that_write_records_on_a_moved_system_share_one_commit_there_and_one_here() {
    let dir = dir();
    let app = batched_site(&dir);
    let (data, there) = (dir.join("systems/site/data.db"), dir.join("systems/site/app.db"));
    // Both logs emptied and kept from restarting: data.db's on the writer, which runs use; the system's by a
    // connection held open, so that one closing there does not end the log.
    app.conn().execute_batch("PRAGMA wal_autocheckpoint = 0; PRAGMA wal_checkpoint(TRUNCATE);").unwrap();
    let held = app_db(&dir);
    held.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);").unwrap();
    let (before_here, before_there) = (logged(&data), logged(&there));
    let paths = (0..32).map(|i| format!("/_fn/one?n=b{i}{}", if i == 11 { "&fail=1" } else { "" })).collect();
    for (p, status, body) in at_once(&app, paths).await {
        match p.contains("fail") {
            true => assert_eq!(status.as_u16(), 500, "{p}: {body}"),
            false => assert_eq!(status.as_u16(), 200, "{p}: {body}"),
        }
    }
    let (after_here, after_there) = (logged(&data), logged(&there));
    let (here_commits, there_commits) = (after_here.1 - before_here.1, after_there.1 - before_there.1);
    println!("31 runs kept, 1 failed: {here_commits} commits here, {there_commits} there");
    for (before, after) in [(before_here, after_here), (before_there, after_there)] {
        assert!(before.0 == 0 || before.0 == after.0, "a log began again: {before:?} {after:?}");
    }
    assert!(here_commits < 31 && there_commits < 31, "{here_commits} commits here, {there_commits} there: no batch shared one");
    drop(held);
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    let titles = |c: &Connection, sql: &str| -> Vec<String> { c.prepare(sql).unwrap().query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap() };
    let here = titles(&app.conn(), "SELECT json_extract(published, '$.title') FROM records WHERE collection = 'notes' AND published IS NOT NULL");
    let there = titles(&app_db(&dir), "SELECT title FROM notes");
    for i in 0..32 {
        let want = usize::from(i != 11);
        let t = format!("b{i}");
        assert_eq!((here.iter().filter(|h| **h == t).count(), there.iter().filter(|h| **h == t).count()), (want, want), "{t}");
    }
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM own_out"), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Batches that write records on a moved system commit there and here at once, once the system's database has ids
/// set aside past data.db's (`moved::RESERVE`), on a system moved before a batch's records were listed too: every
/// record once on both sides. A record made in the admin then takes the id after the last one, not one past those set
/// aside.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn batches_on_a_moved_system_commit_both_sides_at_once_and_a_record_made_in_the_admin_takes_the_next_id() {
    let dir = dir();
    let app = batched_site(&dir);
    // As a system moved by a build before the list and the token: neither table.
    app.conn().execute_batch("DROP TABLE IF EXISTS own_sent").unwrap();
    app_db(&dir).execute_batch("DROP TABLE IF EXISTS _hc_batch").unwrap();
    for round in 0..3 {
        let paths = (0..16).map(|i| format!("/_fn/one?n=r{round}-{i}")).collect();
        for (p, status, body) in at_once(&app, paths).await {
            assert_eq!(status.as_u16(), 200, "{p}: {body}");
        }
    }
    let (together, in_turn) = app.system("site").unwrap().moved_commits();
    println!("{together} batches at once, {in_turn} in turn");
    assert!(together > 0, "no batch committed both sides at once ({in_turn} in turn)");
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    let titles = |c: &Connection, sql: &str| -> Vec<String> { c.prepare(sql).unwrap().query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap() };
    let here = titles(&app.conn(), "SELECT json_extract(published, '$.title') FROM records WHERE collection = 'notes' AND published IS NOT NULL");
    let there = titles(&app_db(&dir), "SELECT title FROM notes");
    for t in (0..3).flat_map(|r| (0..16).map(move |i| format!("r{r}-{i}"))) {
        assert_eq!((here.iter().filter(|h| **h == t).count(), there.iter().filter(|h| **h == t).count()), (1, 1), "{t}");
    }
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM own_out"), 0);
    let last = count(&app.conn(), "SELECT max(id) FROM records");
    ok(&app, &builder(), "create_record", json!({"collection": "notes", "data": {"title": "后台新建", "stars": 2}, "note": "x"}));
    assert_eq!(count(&app.conn(), "SELECT id FROM records WHERE json_extract(draft, '$.title') = '后台新建'"), last + 1);
    // So does a row a function's `sql` adds, after a batch set numbers aside again.
    for (p, status, body) in at_once(&app, vec!["/_fn/one?n=再一批".to_string()]).await {
        assert_eq!(status.as_u16(), 200, "{p}: {body}");
    }
    ok(&app, &builder(), "write_site_file", json!({"path": "_fn/raw.js", "content": "export default function (req) { return sql.run('INSERT INTO notes(title, stars) VALUES (?, 1)', [req.query.t]).last_id }", "note": "t"}));
    publish_all(&app);
    let (status, body) = ask(&app, "/_fn/raw?t=直接").await;
    assert_eq!(status.as_u16(), 200, "{body}");
    assert_eq!(body.as_i64(), Some(last + 3), "{body}");
    let (here, there) = alike_soon(&app, &dir).await;
    assert_eq!(here, there);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A moved site whose function `path` (`_fn/<name>.js`, `content`) writes and is quick, as `batched_site`'s.
fn with_fn(app: &Shared, name: &str, content: &str) {
    ok(app, &builder(), "write_site_file", json!({"path": format!("_fn/{name}.js"), "content": content, "note": "t"}));
    publish_all(app);
    app.site().fn_writes.lock().unwrap().insert(format!("/_fn/{name}"));
    app.site().fn_quick.lock().unwrap().insert(format!("/_fn/{name}"));
}

/// A run at the harness's writer whose `sql` changes a collection's row, and whose `db` call then takes that row in
/// (`appdata::Own::taken`), is learnt as a run that writes (`calls::learn`): the change is asked after once at the
/// end at the writer, and the `db` call has cleared it by then.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_run_at_the_writer_whose_db_call_takes_in_its_sql_rows_is_learnt_as_one_that_writes() {
    let dir = dir();
    let app = batched_site(&dir);
    with_fn(&app, "upd", "export default function () { sql.run('UPDATE notes SET stars = 9 WHERE title = ?', ['后台一']); return db.query('notes', {}).items.length }");
    app.site().fn_quick.lock().unwrap().remove("/_fn/upd");
    let (status, body) = ask(&app, "/_fn/upd").await;
    assert_eq!(status.as_u16(), 200, "{body}");
    assert!(app.site().fn_writes.lock().unwrap().contains("/_fn/upd"), "not learnt as a run that writes");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A record one run of a batch makes and a later run of it deletes, on a moved system, is gone there too: the later
/// run's pass, quick (`moved::quick`: the batch looked there already), still asks the log where the id has a row.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_record_one_run_of_a_batch_makes_and_a_later_one_deletes_on_a_moved_system_is_gone_on_both_sides() {
    let dir = dir();
    let app = batched_site(&dir);
    with_fn(&app, "del", "export default function (req) { const l = db.query('notes', { filter: { title: req.query.n } }); for (const r of l.items) db.delete('notes', r.id); return l.items.length }");
    let mut deleted = 0;
    for round in 0..4 {
        let paths = (0..12).flat_map(|i| [format!("/_fn/one?n=g{round}-{i}"), format!("/_fn/del?n=g{round}-{i}")]).collect();
        for (p, status, body) in at_once(&app, paths).await {
            assert_eq!(status.as_u16(), 200, "{p}: {body}");
            deleted += i64::from(p.contains("del") && body == json!(1));
        }
    }
    let quick = app.system("site").unwrap().quick_passes();
    println!("{deleted} deleted, {quick} quick passes");
    assert!(deleted > 0 && quick > 0, "{deleted} deleted, {quick} quick passes");
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    assert_eq!(count(&app_db(&dir), "SELECT count(*) FROM notes WHERE title LIKE 'g%'"), 48 - deleted);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A record whose row there is held (`own_held`) is not written over by a run of a batch, quick or not: every run that
/// changes it is refused, the batch's others kept, and the row there stays as the other program left it.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_run_of_a_batch_on_a_moved_system_that_changes_a_record_whose_row_there_is_held_is_refused_and_the_others_kept() {
    let dir = dir();
    let app = batched_site(&dir);
    with_fn(&app, "up", "export default function (req) { db.update('notes', Number(req.query.id), { stars: Number(req.query.s) }); return 1 }");
    for (p, status, body) in at_once(&app, (0..4).map(|i| format!("/_fn/one?n=a{i}")).collect()).await {
        assert_eq!(status.as_u16(), 200, "{p}: {body}");
    }
    let mine = id_of(&app, "会员的");
    app_db(&dir).execute("UPDATE notes SET tags = '[\"丙\"]', stars = 1 WHERE id = ?1", [mine]).unwrap();
    moved::catch_up(&app.system("site").unwrap()).unwrap();
    assert_eq!(held_ids(&app), [mine]);
    let paths = (0..16).map(|i| match i % 4 {
        3 => format!("/_fn/up?id={mine}&s={i}"),
        _ => format!("/_fn/one?n=h{i}"),
    }).collect();
    for (p, status, body) in at_once(&app, paths).await {
        match p.contains("up") {
            true => assert_eq!(status.as_u16(), 500, "{p}: {body}"),
            false => assert_eq!(status.as_u16(), 200, "{p}: {body}"),
        }
    }
    assert_eq!(count(&app_db(&dir), &format!("SELECT count(*) FROM notes WHERE id = {mine} AND stars = 1 AND tags = '[\"丙\"]'")), 1);
    assert_eq!(held_ids(&app), [mine]);
    once_both(&app, &dir, &(0..16).filter(|i| i % 4 != 3).map(|i| format!("h{i}")).collect::<Vec<_>>());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A line of the system's log that a batch's own write there made for another row (a trigger of another program's
/// that changes it) is copied in, not stepped over, quick passes or not: data.db ends with the row as it is there.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_row_a_trigger_there_changes_on_each_write_of_a_batch_on_a_moved_system_is_copied_in_with_every_change() {
    let dir = dir();
    let app = batched_site(&dir);
    let mine = id_of(&app, "后台一");
    app_db(&dir).execute_batch(&format!("CREATE TRIGGER tick AFTER INSERT ON notes WHEN new.title LIKE 't%' BEGIN UPDATE notes SET stars = stars + 1 WHERE id = {mine}; END;")).unwrap();
    for round in 0..3 {
        for (p, status, body) in at_once(&app, (0..16).map(|i| format!("/_fn/one?n=t{round}-{i}")).collect()).await {
            assert_eq!(status.as_u16(), 200, "{p}: {body}");
        }
    }
    let quick = app.system("site").unwrap().quick_passes();
    let log = cms_harness::func::log(&app.conn(), Some("/_fn/one"), 500).unwrap();
    // Run again because its batch was undone (`calls::UNDONE`), not because it was cut from a batch too old.
    let alone = log.as_array().into_iter().flatten().filter(|l| l["logs"].to_string().contains("所在的一批整个撤回")).count();
    println!("{quick} quick passes, {alone} runs run again alone");
    assert!(quick > 0, "no quick pass");
    // A quick pass handed on that finds such a line undoes its batch's later runs (they took no look there): once
    // seen, the system's passes are written at once, so one batch at most is run again.
    assert!(alone <= 16, "{alone} runs run again alone");
    let (here, there) = alike_soon(&app, &dir).await;
    assert_eq!(here, there);
    assert_eq!(count(&app_db(&dir), &format!("SELECT stars FROM notes WHERE id = {mine}")), 5 + 48);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A run's quick pass on a moved system is written there on a thread of the batch's own once the run is kept here,
/// while the runs after it go on (`moved::There::hand_on`). One that the system's database refuses there (a trigger
/// of another program's) undoes the batch on both sides: its runs are run again alone, each with a look there of
/// its own, and the refused one fails with why; the others are kept once on both sides.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_quick_pass_a_moved_systems_database_refuses_after_its_run_was_kept_has_the_batch_run_again_alone() {
    let dir = dir();
    let app = batched_site(&dir);
    app_db(&dir).execute_batch("CREATE TRIGGER no_boom BEFORE INSERT ON notes WHEN new.title LIKE 'boom%' BEGIN SELECT RAISE(ABORT, 'refused on purpose'); END;").unwrap();
    ok(&app, &builder(), "write_site_file", json!({"path": "_server/server.json", "content": r#"{"run": {"time_ms": 5000}}"#, "note": "t"}));
    with_fn(&app, "slow", "export default function (req) { const end = Date.now() + Number(req.query.w); while (Date.now() < end) {} return db.create('notes', { title: req.query.n, stars: 1 }) }");
    // The path needs the refused run to join a batch after its first run, with a run waiting behind it. The batch
    // takes runs for 10 s here, not 10 ms (`batch_budget_for_test`), and the runs come in that order: the first is
    // under way 600 ms, the refused one waits behind it and is under way 2 s, the third comes in the middle of those.
    app.system("site").unwrap().batch_budget_for_test(std::time::Duration::from_secs(10));
    let start = |p: &'static str| {
        let app = app.clone();
        tokio::spawn(async move { ask(&app, p).await })
    };
    let first = start("/_fn/slow?n=first&w=600");
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    let boom = start("/_fn/slow?n=boom&w=2000");
    tokio::time::sleep(std::time::Duration::from_millis(1350)).await;
    let last = start("/_fn/slow?n=last&w=0");
    let (boom, first, last) = (boom.await.unwrap(), first.await.unwrap(), last.await.unwrap());
    let log = cms_harness::func::log(&app.conn(), Some("/_fn/slow"), 20).unwrap();
    assert_eq!(boom.0.as_u16(), 500, "{boom:?}\n{log}");
    assert_eq!((first.0.as_u16(), last.0.as_u16()), (200, 200), "{first:?} {last:?}\n{log}");
    // The two kept were run again alone (`calls::UNDONE`), and the refused one says why, once.
    let alone = count(&app.conn(), "SELECT count(*) FROM fn_log WHERE path = '/_fn/slow' AND logs LIKE '%所在的一批整个撤回%'");
    assert_eq!(alone, 2, "{log}");
    let refused = count(&app.conn(), "SELECT count(*) FROM fn_log WHERE path = '/_fn/slow' AND (coalesce(error, '') || logs) LIKE '%没有收下%'");
    assert_eq!(refused, 1, "{log}");
    let (here, there) = alike_soon(&app, &dir).await;
    assert_eq!(here, there);
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM own_out"), 0);
    once_both(&app, &dir, &["first".to_string(), "last".to_string()]);
    assert_eq!(count(&app_db(&dir), "SELECT count(*) FROM notes WHERE title LIKE 'boom%'"), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A moved system's batches hand their quick passes to one thread of the system's, kept between them: none starts
/// one of its own. Rounds of runs at once until it has been lent a batch's connection twice (a run kept while another
/// waits to join), however the runs fall into batches.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_moved_systems_batches_write_there_on_one_thread_kept_between_them() {
    let dir = dir();
    let app = batched_site(&dir);
    let sys = app.system("site").unwrap();
    for round in 0..50 {
        if sys.away_threads().1 >= 2 {
            break;
        }
        let paths = (0..16).map(|i| format!("/_fn/one?n=k{round}-{i}")).collect();
        for (p, status, body) in at_once(&app, paths).await {
            assert_eq!(status.as_u16(), 200, "{p}: {body}");
        }
    }
    let (started, lent) = sys.away_threads();
    assert!(lent >= 2, "in 50 rounds of 16 runs at once, a batch's connection was lent fewer than twice: {lent}");
    assert_eq!(started, 1, "threads started for {lent} lendings of a batch's connection");
    let (here, there) = alike_soon(&app, &dir).await;
    assert_eq!(here, there);
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM own_out"), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A row another program adds there while a batch waits for the writer is copied in by the batch's first pass, which
/// then is no quick one (the log has a line past `own_seen`): on both sides as soon as the batch is answered.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_row_another_program_adds_there_just_before_a_batch_on_a_moved_system_is_copied_in_by_it() {
    let dir = dir();
    let app = batched_site(&dir);
    for round in 0..3 {
        let paths = (0..16).map(|i| format!("/_fn/one?n=p{round}-{i}")).collect();
        let other = || {
            app_db(&dir).execute("INSERT INTO notes(title, stars) VALUES (?1, 2)", [format!("别的程序 {round}")]).unwrap();
        };
        for (p, status, body) in at_once_after(&app, paths, other).await {
            assert_eq!(status.as_u16(), 200, "round {round}, {p}: {body}\n{}", cms_harness::func::log(&app.conn(), Some("/_fn/one"), 20).unwrap());
        }
        let (here, there) = both(&app, &dir);
        assert_eq!(here, there, "round {round}");
    }
    assert!(app.system("site").unwrap().quick_passes() > 0, "no quick pass");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Right after a move, another program's row there is numbered past every record number data.db gives next: the
/// move sets them aside (`RESERVE`), as each pass does. A run's create, which data.db numbers alone before the run
/// looks there, then never takes the number of a row it has not seen, and is not refused for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn right_after_a_move_another_programs_row_is_numbered_past_what_data_db_gives_next() {
    let dir = dir();
    let app = batched_site(&dir);
    let next = count(&app.conn(), "SELECT max(coalesce((SELECT seq FROM sqlite_sequence WHERE name = 'records'), 0), coalesce((SELECT max(id) FROM records), 0)) + 1");
    let theirs = count(&app_db(&dir), "INSERT INTO notes(title, stars) VALUES ('别的程序', 2) RETURNING id");
    assert!(theirs > next, "another program's row took {theirs}, and data.db gives {next} next");
    for (p, status, body) in at_once(&app, (0..16).map(|i| format!("/_fn/one?n=r{i}")).collect()).await {
        assert_eq!(status.as_u16(), 200, "{p}: {body}\n{}", cms_harness::func::log(&app.conn(), Some("/_fn/one"), 20).unwrap());
    }
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A function that makes `n` records by one `db.create` of a list, after waiting `w` ms (another program adds its row
/// there meanwhile, after any look the run's start makes there), with time for it (5 s a run).
fn with_lots(app: &Shared) {
    ok(app, &builder(), "write_site_file", json!({"path": "_server/server.json", "content": r#"{"run": {"time_ms": 5000}}"#, "note": "t"}));
    with_fn(app, "lots", "export default function (req) { const end = Date.now() + Number(req.query.w || 0); while (Date.now() < end) {} return db.create('notes', Array.from({ length: Number(req.query.n) }, (_, i) => ({ title: 'm' + (req.query.i || '') + '.' + i, stars: 1 }))) }");
}

/// A run whose `sql` statement takes the write lock there and changes no row, then makes more records than were set
/// aside: its own transaction there holds the lock as data.db numbers them, and takes them in before it commits
/// (`take_in`). Another program's row added right after that commit takes none of their numbers: the run is kept
/// whole, and the row too.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_run_whose_sql_took_the_lock_there_and_makes_more_records_than_set_aside_keeps_them_from_a_row_added_after_its_commit() {
    let dir = dir();
    let (app, _) = site(&dir);
    app.shield.set_config(cms_harness::shield::Config { mode: cms_harness::shield::Mode::Off, ..Default::default() });
    ok(&app, &builder(), "write_site_file", json!({"path": "_server/server.json", "content": r#"{"run": {"time_ms": 5000}}"#, "note": "t"}));
    ok(&app, &builder(), "write_site_file", json!({"path": "_fn/sqlmany.js", "content": "export default function (req) { sql.run('UPDATE notes SET stars = 1 WHERE id = -1'); return db.create('notes', Array.from({ length: Number(req.query.n) }, (_, i) => ({ title: 'h' + i, stars: 1 }))).length }", "note": "t"}));
    publish_all(&app);
    let sys = app.system("site").unwrap();
    moved::move_in(&sys).unwrap();
    moved::after_own_commit_for_test(&dir, "site", "INSERT INTO notes(title, stars) VALUES ('提交以后别的程序的', 1)");
    let (status, body) = ask(&app, "/_fn/sqlmany?n=1100").await;
    assert_eq!((status.as_u16(), &body), (200, &json!(1100)), "{}", cms_harness::func::log(&app.conn(), Some("/_fn/sqlmany"), 3).unwrap());
    moved::catch_up(&sys).unwrap();
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    let there = app_db(&dir);
    assert_eq!(count(&there, "SELECT count(*) FROM notes WHERE title LIKE 'h%'"), 1100);
    assert_eq!(count(&there, "SELECT count(*) FROM notes WHERE title = '提交以后别的程序的'"), 1);
    drop(there);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The same when a run of a function whose `sql` wrote before only reads this time: its transaction there begins
/// with the lock taken, as for one that writes, but writes nothing there, so takes nothing in; the records it made
/// are set aside there before it commits (`Own::finish`), and go there after.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_run_whose_sql_wrote_before_and_only_reads_now_and_makes_more_records_than_set_aside_keeps_them_from_a_row_added_after_its_commit() {
    let dir = dir();
    let (app, _) = site(&dir);
    app.shield.set_config(cms_harness::shield::Config { mode: cms_harness::shield::Mode::Off, ..Default::default() });
    ok(&app, &builder(), "write_site_file", json!({"path": "_server/server.json", "content": r#"{"run": {"time_ms": 5000}}"#, "note": "t"}));
    ok(&app, &builder(), "write_site_file", json!({"path": "_fn/sqlmany.js", "content": "export default function (req) { if (req.query.w) sql.run('UPDATE notes SET stars = 1 WHERE id = -1'); else sql.one('SELECT 1 AS x'); return db.create('notes', Array.from({ length: Number(req.query.n) }, (_, i) => ({ title: 'h' + req.query.n + '.' + i, stars: 1 }))).length }", "note": "t"}));
    publish_all(&app);
    let sys = app.system("site").unwrap();
    moved::move_in(&sys).unwrap();
    let (status, _) = ask(&app, "/_fn/sqlmany?n=1&w=1").await;
    assert_eq!(status.as_u16(), 200);
    moved::after_own_commit_for_test(&dir, "site", "INSERT INTO notes(title, stars) VALUES ('提交以后别的程序的', 1)");
    let (status, body) = ask(&app, "/_fn/sqlmany?n=1100").await;
    assert_eq!((status.as_u16(), &body), (200, &json!(1100)), "{}", cms_harness::func::log(&app.conn(), Some("/_fn/sqlmany"), 3).unwrap());
    moved::catch_up(&sys).unwrap();
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    let there = app_db(&dir);
    assert_eq!(count(&there, "SELECT count(*) FROM notes WHERE title LIKE 'h%'"), 1101);
    assert_eq!(count(&there, "SELECT count(*) FROM notes WHERE title = '提交以后别的程序的'"), 1);
    drop(there);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The same when such a run then calls an outside service, refused after a write and caught: the wait for it
/// gives back its transaction there, which wrote nothing, and the lock with it (`Own::pause`); the numbers are set
/// aside there first.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_run_whose_sql_only_read_and_that_made_more_records_than_set_aside_before_a_service_call_keeps_them_from_a_row_added_after_the_lock_went() {
    let dir = dir();
    let (app, _) = site(&dir);
    app.shield.set_config(cms_harness::shield::Config { mode: cms_harness::shield::Mode::Off, ..Default::default() });
    ok(&app, &builder(), "write_site_file", json!({"path": "_server/server.json", "content": r#"{"run": {"time_ms": 5000}}"#, "note": "t"}));
    ok(&app, &builder(), "write_site_file", json!({"path": "_fn/sqlmany.js", "content": "export default function (req) { if (req.query.w) sql.run('UPDATE notes SET stars = 1 WHERE id = -1'); else sql.one('SELECT 1 AS x'); const n = db.create('notes', Array.from({ length: Number(req.query.n) }, (_, i) => ({ title: 'h' + req.query.n + '.' + i, stars: 1 }))).length; try { services.call('out', '/fast') } catch (e) {} return n }", "note": "t"}));
    publish_all(&app);
    let sys = app.system("site").unwrap();
    moved::move_in(&sys).unwrap();
    let (status, _) = ask(&app, "/_fn/sqlmany?n=1&w=1").await;
    assert_eq!(status.as_u16(), 200);
    moved::after_own_commit_for_test(&dir, "site", "INSERT INTO notes(title, stars) VALUES ('提交以后别的程序的', 1)");
    let (status, body) = ask(&app, "/_fn/sqlmany?n=1100").await;
    assert_eq!((status.as_u16(), &body), (200, &json!(1100)), "{}", cms_harness::func::log(&app.conn(), Some("/_fn/sqlmany"), 3).unwrap());
    moved::catch_up(&sys).unwrap();
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    let there = app_db(&dir);
    assert_eq!(count(&there, "SELECT count(*) FROM notes WHERE title LIKE 'h%'"), 1101);
    assert_eq!(count(&there, "SELECT count(*) FROM notes WHERE title = '提交以后别的程序的'"), 1);
    drop(there);
    let _ = std::fs::remove_dir_all(&dir);
}

/// data.db's next record number.
fn next_here(app: &Shared) -> i64 {
    count(&app.conn(), "SELECT max(coalesce((SELECT seq FROM sqlite_sequence WHERE name = 'records'), 0), coalesce((SELECT max(id) FROM records), 0)) + 1")
}

/// A run that makes more records than were set aside, while another program's row there sits just past them and is
/// not copied in yet: its records are kept, none takes that row's number, and the row is kept too.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_run_that_makes_more_records_than_were_set_aside_is_kept_beside_another_programs_row() {
    let dir = dir();
    let app = batched_site(&dir);
    with_lots(&app);
    let next = next_here(&app);
    let theirs = count(&app_db(&dir), "SELECT seq FROM sqlite_sequence WHERE name = 'notes'") + 1;
    let n = theirs - next + 1;
    let run = tokio::spawn({
        let app = app.clone();
        async move { ask(&app, &format!("/_fn/lots?n={n}&w=1500")).await }
    });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(count(&app_db(&dir), "INSERT INTO notes(title, stars) VALUES ('别的程序', 2) RETURNING id"), theirs);
    let (status, body) = run.await.unwrap();
    assert_eq!(status.as_u16(), 200, "{n} records: {body}\n{}", cms_harness::func::log(&app.conn(), Some("/_fn/lots"), 5).unwrap());
    assert!(body.as_array().is_some_and(|ids| ids.len() as i64 == n && !ids.contains(&json!(theirs))), "{body}");
    // The write lock there was free: they are numbered right past that row, and more are set aside past them.
    assert_eq!(body[0], json!(theirs + 1), "{body}");
    assert!(count(&app_db(&dir), "SELECT min(seq) FROM sqlite_sequence WHERE name IN (SELECT name FROM _collections)") >= theirs + n + 1000);
    let (here, there) = alike_soon(&app, &dir).await;
    assert_eq!(here, there);
    assert_eq!(count(&app_db(&dir), "SELECT count(*) FROM notes WHERE title = '别的程序'"), 1);
    assert_eq!(count(&app_db(&dir), "SELECT count(*) FROM notes WHERE title LIKE 'm%'"), n);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The same while another program holds the write lock there, and adds more rows than were ever set aside before it
/// lets go: the run waits for the lock, then numbers its records past every one of those rows. Nothing rests on a
/// margin.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_run_that_makes_more_records_than_were_set_aside_while_another_program_writes_there_waits_for_it() {
    let dir = dir();
    let app = batched_site(&dir);
    with_lots(&app);
    let next = next_here(&app);
    let set_aside = count(&app_db(&dir), "SELECT seq FROM sqlite_sequence WHERE name = 'notes'");
    let n = set_aside - next + 2;
    let run = tokio::spawn({
        let app = app.clone();
        async move { ask(&app, &format!("/_fn/lots?n={n}&w=1500")).await }
    });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let held = app_db(&dir);
    held.execute_batch("BEGIN IMMEDIATE").unwrap();
    assert_eq!(count(&held, "INSERT INTO notes(title, stars) VALUES ('别的程序', 2) RETURNING id"), set_aside + 1);
    // Past the moment the run makes its records, 1,001 rows more, then the commit: 500 ms of the run's wait.
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    held.execute_batch("WITH RECURSIVE k(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM k WHERE i < 1001) INSERT INTO notes(title, stars) SELECT '别的程序' || i, 2 FROM k").unwrap();
    let theirs = count(&held, "SELECT max(id) FROM notes");
    held.execute_batch("COMMIT").unwrap();
    let (status, body) = run.await.unwrap();
    assert_eq!(status.as_u16(), 200, "{n} records: {}\n{}", body.to_string().chars().take(300).collect::<String>(), cms_harness::func::log(&app.conn(), Some("/_fn/lots"), 5).unwrap());
    assert!(body.as_array().is_some_and(|ids| ids.len() as i64 == n), "{body}");
    assert_eq!(body[0], json!(theirs + 1), "numbered past their last, {theirs}");
    let (here, there) = alike_soon(&app, &dir).await;
    assert_eq!(here, there);
    assert_eq!(count(&app_db(&dir), "SELECT count(*) FROM notes WHERE title LIKE '别的程序%'"), 1002);
    assert_eq!(count(&app_db(&dir), "SELECT count(*) FROM notes WHERE title LIKE 'm%'"), n);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The wait for that lock has its limit: held by another program past it, the run is refused, in words that say so,
/// and nothing of it is kept.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_run_past_the_numbers_set_aside_waits_for_another_programs_write_lock_a_limited_time() {
    let dir = dir();
    let app = batched_site(&dir);
    with_lots(&app);
    let next = next_here(&app);
    let set_aside = count(&app_db(&dir), "SELECT seq FROM sqlite_sequence WHERE name = 'notes'");
    let n = set_aside - next + 2;
    let run = tokio::spawn({
        let app = app.clone();
        async move { ask(&app, &format!("/_fn/lots?n={n}&w=1000")).await }
    });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let held = app_db(&dir);
    held.execute_batch("BEGIN IMMEDIATE").unwrap();
    count(&held, "INSERT INTO notes(title, stars) VALUES ('别的程序', 2) RETURNING id");
    tokio::time::sleep(std::time::Duration::from_millis(3500)).await;
    held.execute_batch("COMMIT").unwrap();
    let (status, body) = run.await.unwrap();
    let line = cms_harness::func::log(&app.conn(), Some("/_fn/lots"), 1).unwrap()[0].clone();
    assert_eq!(status.as_u16(), 500, "{body}");
    assert!(line["error"].as_str().is_some_and(|e| e.contains("占着写，等了 2 秒也没轮到")), "{line}");
    assert_eq!(count(&app_db(&dir), "SELECT count(*) FROM notes WHERE title LIKE 'm%'"), 0);
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM records WHERE json_extract(published, '$.title') LIKE 'm%'"), 0);
    let (here, there) = alike_soon(&app, &dir).await;
    assert_eq!(here, there);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A run past the numbers set aside in a batch whose transaction there holds the write lock (this process's own):
/// it does not wait for it, and numbers its records right past what is committed there, as nobody else can write
/// there until that transaction commits with them.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_run_past_the_numbers_set_aside_in_a_batch_holding_the_lock_there_numbers_past_what_is_committed() {
    let dir = dir();
    let app = batched_site(&dir);
    with_lots(&app);
    app.system("site").unwrap().batch_budget_for_test(std::time::Duration::from_secs(10));
    let set_aside = count(&app_db(&dir), "SELECT seq FROM sqlite_sequence WHERE name = 'notes'");
    let start = |p: &'static str| {
        let app = app.clone();
        tokio::spawn(async move { ask(&app, p).await })
    };
    // The first is under way 600 ms, the second waits behind it and joins its batch.
    let first = start("/_fn/lots?n=10&i=a&w=600");
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    let second = start("/_fn/lots?n=1100&i=b");
    let (first, second) = (first.await.unwrap(), second.await.unwrap());
    let log = cms_harness::func::log(&app.conn(), Some("/_fn/lots"), 5).unwrap();
    assert_eq!((first.0.as_u16(), second.0.as_u16()), (200, 200), "{}\n{log}", second.1.to_string().chars().take(300).collect::<String>());
    assert_eq!(second.1[0], json!(set_aside + 1), "{log}");
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM fn_log WHERE path = '/_fn/lots' AND logs LIKE '%所在的一批整个撤回%'"), 0, "{log}");
    let (here, there) = alike_soon(&app, &dir).await;
    assert_eq!(here, there);
    assert_eq!(count(&app_db(&dir), "SELECT count(*) FROM notes WHERE title LIKE 'm%'"), 1110);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A batch of runs that each make more records than are left set aside: the first numbers them under the write lock
/// there, the later ones while the batch's own transaction there holds it. All are kept, alike on both sides.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_batch_of_runs_that_each_make_more_records_than_were_set_aside_is_kept() {
    let dir = dir();
    let app = batched_site(&dir);
    with_lots(&app);
    for (p, status, body) in at_once(&app, (0..8).map(|i| format!("/_fn/lots?n=1100&i={i}")).collect()).await {
        assert_eq!(status.as_u16(), 200, "{p}: {}\n{}", body.to_string().chars().take(200).collect::<String>(), cms_harness::func::log(&app.conn(), Some("/_fn/lots"), 20).unwrap());    }
    let (here, there) = alike_soon(&app, &dir).await;
    assert_eq!(here, there);
    assert_eq!(count(&app_db(&dir), "SELECT count(*) FROM notes WHERE title LIKE 'm%'"), 8 * 1100);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Small runs at once, and then a run that makes more records than are left set aside: all are kept, alike on both
/// sides. (Seen here: the big run found the write lock there free, so the way taken when this process holds it, a
/// batch's transaction there, is not reached by this test.)
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn small_runs_at_once_and_then_one_past_the_numbers_set_aside_are_kept() {
    let dir = dir();
    let app = batched_site(&dir);
    with_lots(&app);
    let mut paths: Vec<String> = (0..7).map(|i| format!("/_fn/lots?n=10&i=s{i}")).collect();
    paths.push("/_fn/lots?n=1100&i=big".to_string());
    for (p, status, body) in at_once(&app, paths).await {
        assert_eq!(status.as_u16(), 200, "{p}: {}\n{}", body.to_string().chars().take(200).collect::<String>(), cms_harness::func::log(&app.conn(), Some("/_fn/lots"), 20).unwrap());
    }
    let (here, there) = alike_soon(&app, &dir).await;
    assert_eq!(here, there);
    assert_eq!(count(&app_db(&dir), "SELECT count(*) FROM notes WHERE title LIKE 'm%'"), 7 * 10 + 1100);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A system moved by an older build, with nothing recorded as set aside and the numbers there at data.db's last: a
/// run's create takes a number past another program's row added meanwhile, and both are kept.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn on_a_system_moved_with_nothing_set_aside_a_runs_create_takes_a_number_past_another_programs_row() {
    let dir = dir();
    let app = batched_site(&dir);
    with_lots(&app);
    let next = next_here(&app);
    app.conn().execute("DELETE FROM site_settings WHERE key = 'own_reserved'", []).unwrap();
    app_db(&dir).execute("UPDATE sqlite_sequence SET seq = ?1 WHERE name IN (SELECT name FROM _collections)", [next - 1]).unwrap();
    let run = tokio::spawn({
        let app = app.clone();
        async move { ask(&app, "/_fn/lots?n=1&w=1500").await }
    });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let theirs = count(&app_db(&dir), "INSERT INTO notes(title, stars) VALUES ('别的程序', 2) RETURNING id");
    assert_eq!(theirs, next);
    let (status, body) = run.await.unwrap();
    assert_eq!(status.as_u16(), 200, "{body}\n{}", cms_harness::func::log(&app.conn(), Some("/_fn/lots"), 5).unwrap());
    assert_eq!(body, json!([theirs + 1]));
    let (here, there) = alike_soon(&app, &dir).await;
    assert_eq!(here, there);
    let _ = std::fs::remove_dir_all(&dir);
}

/// So after a run that wrote by `sql`, which hands the numbers set aside back for its statements (`give_back`): its
/// pass sets them aside again, and another program's next row is numbered past what data.db gives next.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn after_a_run_that_wrote_by_sql_another_programs_row_is_numbered_past_what_data_db_gives_next() {
    let dir = dir();
    let app = batched_site(&dir);
    with_fn(&app, "raw", "export default function (req) { return sql.run('INSERT INTO notes(title, stars) VALUES (?, 1)', [req.query.t]).last_id }");
    let (status, body) = ask(&app, "/_fn/raw?t=直接").await;
    assert_eq!(status.as_u16(), 200, "{body}");
    let next = count(&app.conn(), "SELECT max(coalesce((SELECT seq FROM sqlite_sequence WHERE name = 'records'), 0), coalesce((SELECT max(id) FROM records), 0)) + 1");
    let theirs = count(&app_db(&dir), "INSERT INTO notes(title, stars) VALUES ('别的程序', 2) RETURNING id");
    assert!(theirs > next, "another program's row took {theirs}, and data.db gives {next} next");
    for (p, status, body) in at_once(&app, (0..16).map(|i| format!("/_fn/one?n=s{i}")).collect()).await {
        assert_eq!(status.as_u16(), 200, "{p}: {body}\n{}", cms_harness::func::log(&app.conn(), Some("/_fn/one"), 20).unwrap());
    }
    let (here, there) = alike_soon(&app, &dir).await;
    assert_eq!(here, there);
    let _ = std::fs::remove_dir_all(&dir);
}

/// So too after a run whose `sql` statements were handed the numbers and wrote no collection's row (an UPDATE that
/// matches none, a row of a table that is no collection's, a statement that fails, one refused), which the function
/// goes on past: no line in the log, so no
/// pass, and still they are set aside again before it commits; another program's next row is numbered past what
/// data.db gives next, and the next runs that make records are not refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn after_a_run_whose_sql_wrote_no_collection_row_another_programs_row_is_numbered_past_what_data_db_gives_next() {
    let dir = dir();
    let app = batched_site(&dir);
    ok(&app, &builder(), "write_site_file", json!({"path": "_server/migrations/001-biz.sql", "content": "CREATE TABLE biz(id INTEGER PRIMARY KEY, t TEXT NOT NULL);", "note": "t"}));
    with_fn(&app, "biz", "export default function () { return sql.run('INSERT INTO biz(t) VALUES (?)', ['x']).changes }");
    with_fn(&app, "none", "export default function () { return sql.run('UPDATE notes SET stars = stars WHERE id = -1').changes }");
    with_fn(&app, "bad", "export default function () { try { sql.run('INSERT INTO notes(nosuch) VALUES (1)') } catch (e) { return 'caught' } return 'not' }");
    with_fn(&app, "refused", "export default function () { try { sql.run('CREATE TABLE zz(a)') } catch (e) { return 'caught' } return 'not' }");
    for f in ["none", "biz", "bad", "refused"] {
        let (status, body) = ask(&app, &format!("/_fn/{f}")).await;
        assert_eq!(status.as_u16(), 200, "{f}: {body}");
        assert_ne!(body, json!("not"), "{f}");
        let next = next_here(&app);
        let theirs = count(&app_db(&dir), &format!("INSERT INTO notes(title, stars) VALUES ('别的程序 {f}', 2) RETURNING id"));
        assert!(theirs > next, "{f}: another program's row took {theirs}, and data.db gives {next} next");
        for (p, status, body) in at_once(&app, (0..4).map(|i| format!("/_fn/one?n={f}{i}")).collect()).await {
            assert_eq!(status.as_u16(), 200, "{p}: {body}");
        }
    }
    let (here, there) = alike_soon(&app, &dir).await;
    assert_eq!(here, there);
    let _ = std::fs::remove_dir_all(&dir);
}

/// After review: a run whose read of the log after a statement failed counts that statement as grown, and goes on
/// from the top it had: what its next `sql` statement writes is copied in before its next `db` call too, so
/// `db.get` reads it. Before, the failed read left the top at its highest, and nothing after it counted as grown.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_run_whose_read_of_the_log_failed_once_still_copies_in_what_its_next_statement_writes() {
    let dir = dir();
    let app = batched_site(&dir);
    with_fn(&app, "twice", "export default function () { const a = sql.run('INSERT INTO notes(title, stars) VALUES (?, 1)', ['甲']).last_id; const first = db.get('notes', a); const b = sql.run('INSERT INTO notes(title, stars) VALUES (?, 1)', ['乙']).last_id; return [first && first.title, (db.get('notes', b) || {}).title || null] }");
    cms_harness::appdata::fail_next_log_read_for_test(&app.conn());
    let (status, body) = ask(&app, "/_fn/twice").await;
    assert_eq!((status.as_u16(), body.clone()), (200, json!(["甲", "乙"])), "{body}");
    let (here, there) = alike_soon(&app, &dir).await;
    assert_eq!(here, there);
    let _ = std::fs::remove_dir_all(&dir);
}

/// After review: a batched run whose records' writes there take longer than the wait for the lock there (2 s;
/// another program's trigger there makes each new row slow) is kept, alike on both sides: past the lock, a batch's
/// writes there have no limit, as a release's. Before, its pass was stopped at 2 s, and the run again alone too.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_batched_run_whose_writes_there_take_longer_than_the_wait_is_kept() {
    let dir = dir();
    let app = batched_site(&dir);
    with_fn(&app, "many", "export default function (req) { return db.create('notes', Array.from({ length: 100 }, (_, i) => ({ title: req.query.n + i, stars: 1 }))).length }");
    app_db(&dir).execute_batch("CREATE TRIGGER slow_notes AFTER INSERT ON notes BEGIN SELECT count(*) FROM (WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 100000) SELECT x FROM c); END;").unwrap();
    let began = std::time::Instant::now();
    let (status, body) = ask(&app, "/_fn/many?n=慢").await;
    let took = began.elapsed();
    assert_eq!((status.as_u16(), body.clone()), (200, json!(100)), "after {took:?}: {body}\n{}", cms_harness::func::log(&app.conn(), Some("/_fn/many"), 5).unwrap());
    assert!(took > std::time::Duration::from_secs(2), "the writes there took {took:?}: not past the wait");
    let (here, there) = alike_soon(&app, &dir).await;
    assert_eq!(here, there);
    let _ = std::fs::remove_dir_all(&dir);
}

/// So in a site made new, whose content is in its own database from its first moment: a collection published
/// after the move, empty or with records, has its numbers set aside there with it, and another program's first row
/// in it is numbered past what data.db gives next.
#[test]
fn in_a_site_made_new_another_programs_first_row_in_a_new_collection_is_numbered_past_what_data_db_gives_next() {
    let dir = dir();
    let app = open(&dir);
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    assert!(moved::is_moved(&app.conn()).unwrap());
    let next = || count(&app.conn(), "SELECT max(coalesce((SELECT seq FROM sqlite_sequence WHERE name = 'records'), 0), coalesce((SELECT max(id) FROM records), 0)) + 1");
    for (name, records) in [("empty", 0), ("full", 2), ("later", 0)] {
        ok(&app, &builder(), "create_collection", json!({"name": name, "title": name, "read": "public", "note": "x", "fields": [{"name": "title", "title": "标题", "type": "text"}]}));
        for i in 0..records {
            ok(&app, &builder(), "create_record", json!({"collection": name, "data": {"title": format!("{name}{i}")}, "note": "x"}));
        }
        publish_all(&app);
        let theirs = count(&app_db(&dir), &format!("INSERT INTO {name}(title) VALUES ('别的程序') RETURNING id"));
        assert!(theirs > next(), "{name}: another program's row took {theirs}, and data.db gives {} next", next());
        moved::catch_up(&app.system("site").unwrap()).unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A run that writes a record, joins a batch on a moved system and goes on past the time the batch may wait is
/// stopped at its next write, undone, and run again alone: its records once on both sides, as every other run's.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_run_stopped_in_its_batch_on_a_moved_system_is_run_again_alone_and_kept_once_on_both_sides() {
    let dir = dir();
    let app = batched_site(&dir);
    ok(&app, &builder(), "write_site_file", json!({"path": "_fn/slow.js", "content": "export default function (req) { db.create('notes', { title: 'a ' + req.query.n }); const until = Date.now() + Number(req.query.ms || 0); while (Date.now() < until) {} return db.create('notes', { title: 'b ' + req.query.n }) }", "note": "t"}));
    publish_all(&app);
    app.site().fn_writes.lock().unwrap().insert("/_fn/slow".to_string());
    app.site().fn_quick.lock().unwrap().insert("/_fn/slow".to_string());
    let paths = (0..12).map(|i| if i == 2 { "/_fn/slow?n=s&ms=60".to_string() } else { format!("/_fn/one?n=q{i}") }).collect();
    for (p, status, body) in at_once(&app, paths).await {
        assert_eq!(status.as_u16(), 200, "{p}: {body}");
    }
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    let titles = |c: &Connection, sql: &str| -> Vec<String> { c.prepare(sql).unwrap().query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap() };
    let here = titles(&app.conn(), "SELECT json_extract(published, '$.title') FROM records WHERE collection = 'notes' AND published IS NOT NULL");
    let there = titles(&app_db(&dir), "SELECT title FROM notes");
    for t in (0..12).filter(|i| *i != 2).map(|i| format!("q{i}")).chain(["a s".to_string(), "b s".to_string()]) {
        assert_eq!((here.iter().filter(|h| **h == t).count(), there.iter().filter(|h| **h == t).count()), (1, 1), "{t}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The child of `a_batch_stopped_between_its_two_commits_on_a_moved_system_is_caught_up_whole_at_start`: runs that
/// write records, sharing batches, stopped by `HC_TEST_OWNCOLL_CRASH` right after the system's database committed.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore]
async fn child_runs_batches() {
    let Ok(dir) = std::env::var("HC_TEST_OWNCOLL_DIR") else { return };
    let app = open(Path::new(&dir));
    app.shield.set_config(cms_harness::shield::Config { mode: cms_harness::shield::Mode::Off, ..Default::default() });
    app.site().fn_writes.lock().unwrap().insert("/_fn/pair".to_string());
    app.site().fn_quick.lock().unwrap().insert("/_fn/pair".to_string());
    let runs: usize = std::env::var("HC_TEST_OWNCOLL_RUNS").ok().and_then(|n| n.parse().ok()).unwrap_or(16);
    let _ = at_once(&app, (0..runs).map(|i| format!("/_fn/pair?n=c{i}")).collect()).await;
    unreachable!("stopped between the two commits");
}

#[test]
fn a_batch_stopped_between_its_two_commits_on_a_moved_system_is_caught_up_whole_at_start() {
    // How many runs the batch takes is the machine's timing (`batch::BUDGET`): each run writes two records, so that
    // the batch holds more than one whatever it took. Once with sixteen runs asked at once, once with one.
    for runs in ["16", "1"] {
        a_batch_stopped_between_its_two_commits(runs);
    }
}

fn a_batch_stopped_between_its_two_commits(runs: &str) {
    let dir = dir();
    let app = batched_site(&dir);
    with_fn(&app, "pair", "export default function (req) { db.create('notes', { title: req.query.n + 'a', stars: 1 }); return db.create('notes', { title: req.query.n + 'b', stars: 1 }) }");
    drop(app);
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child_runs_batches", "--ignored", "--nocapture", "--test-threads=1"])
        .env("HC_TEST_OWNCOLL_DIR", &dir)
        .env("HC_TEST_OWNCOLL_CRASH", "between")
        .env("HC_TEST_OWNCOLL_RUNS", runs)
        .output()
        .unwrap();
    assert!(!out.status.success(), "the child was to stop: {}", String::from_utf8_lossy(&out.stderr));
    assert!(!String::from_utf8_lossy(&out.stderr).contains("unreachable"), "it stopped inside a run: {}", String::from_utf8_lossy(&out.stderr));
    // The system's database has the first batch, its runs' two records each; data.db none.
    let there = count(&app_db(&dir), "SELECT count(*) FROM notes WHERE title LIKE 'c%'");
    assert!(there >= 2 && there % 2 == 0, "{there} records there ({runs} runs asked): not the first batch's, whole");
    let app = open(&dir);
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM records WHERE json_extract(published, '$.title') LIKE 'c%'"), 0);
    // The next start copies them in, every one, once.
    systems::starting(&app);
    let (here, there_now) = both(&app, &dir);
    assert_eq!(here, there_now);
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM records WHERE json_extract(published, '$.title') LIKE 'c%' AND published IS NOT NULL"), there);
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM own_out"), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

/// `batched_site` with `_fn/two.js`, which sets record `id`'s stars to `s` and creates a note titled `n`, and eight
/// runs of `_fn/one` already kept (`w0`…`w7`), so that the system's database has record numbers set aside and the
/// next batches commit both sides at once; the id of a record written in the admin.
async fn two_site(dir: &Path) -> i64 {
    let app = batched_site(dir);
    ok(&app, &builder(), "write_site_file", json!({"path": "_fn/two.js", "content": "export default function (req) { db.update('notes', Number(req.query.id), { stars: Number(req.query.s) }); return db.create('notes', { title: req.query.n, stars: 1 }) }", "note": "t"}));
    publish_all(&app);
    for (p, status, body) in at_once(&app, (0..8).map(|i| format!("/_fn/one?n=w{i}")).collect()).await {
        assert_eq!(status.as_u16(), 200, "{p}: {body}");
    }
    let id = count(&app.conn(), "SELECT id FROM records WHERE slug = '后台一'");
    id
}

/// Each of `titles` once among the live notes here and once in the system's table.
fn once_both(app: &Shared, dir: &Path, titles: &[String]) {
    let read = |c: &Connection, sql: &str| -> Vec<String> { c.prepare(sql).unwrap().query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap() };
    let here = read(&app.conn(), "SELECT json_extract(published, '$.title') FROM records WHERE collection = 'notes' AND published IS NOT NULL");
    let there = read(&app_db(dir), "SELECT title FROM notes");
    for t in titles {
        assert_eq!((here.iter().filter(|h| *h == t).count(), there.iter().filter(|h| *h == t).count()), (1, 1), "{t}");
    }
}

/// `child_runs_rounds` in a process of its own, with `HC_TEST_OWNCOLL_CRASH` set to `crash`.
fn rounds_in_a_child(dir: &Path, crash: &str, id: i64) -> (bool, String, String) {
    rounds_at_in_a_child(dir, crash, id, "")
}

/// `rounds_in_a_child` on the functions under `at` (`/b` for 端 b's).
fn rounds_at_in_a_child(dir: &Path, crash: &str, id: i64, at: &str) -> (bool, String, String) {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child_runs_rounds", "--ignored", "--nocapture", "--test-threads=1"])
        .env("HC_TEST_OWNCOLL_DIR", dir)
        .env("HC_TEST_OWNCOLL_CRASH", crash)
        .env("HC_TEST_OWNCOLL_ID", id.to_string())
        .env("HC_TEST_OWNCOLL_AT", at)
        .output()
        .unwrap();
    (out.status.success(), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
}

/// The child of the tests of batches committed both sides at once on a moved system (`two_site`): four rounds of
/// sixteen `_fn/two` runs on record `HC_TEST_OWNCOLL_ID`, each answer said (`answered 200 k0-3`). A stop between the
/// two commits ends it inside a round. A commit there that fails: every answered run's note once on both sides, and
/// both sides alike, at once ("there-fails": made good in the batch) or after a look ("redo-fails").
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore]
async fn child_runs_rounds() {
    let Ok(dir) = std::env::var("HC_TEST_OWNCOLL_DIR") else { return };
    let (dir, crash) = (PathBuf::from(dir), std::env::var("HC_TEST_OWNCOLL_CRASH").unwrap_or_default());
    let id: i64 = std::env::var("HC_TEST_OWNCOLL_ID").unwrap().parse().unwrap();
    // Where its functions are: `/b` for 端 b's (`HC_TEST_OWNCOLL_AT`), the site's own by default.
    let at = std::env::var("HC_TEST_OWNCOLL_AT").unwrap_or_default();
    let app = open(&dir);
    app.shield.set_config(cms_harness::shield::Config { mode: cms_harness::shield::Mode::Off, ..Default::default() });
    app.site().fn_writes.lock().unwrap().insert(format!("{at}/_fn/two"));
    app.site().fn_quick.lock().unwrap().insert(format!("{at}/_fn/two"));
    let mut kept = vec![];
    for round in 0..4 {
        let paths = (0..16).map(|i| format!("{at}/_fn/two?id={id}&s={}&n=k{round}-{i}", round * 100 + i)).collect();
        for (p, status, _) in at_once(&app, paths).await {
            let n = p.rsplit("n=").next().unwrap().to_string();
            println!("answered {} {n}", status.as_u16());
            if status.is_success() {
                kept.push(n);
            }
        }
    }
    assert!(!["here-only", "there-only"].contains(&crash.as_str()), "never stopped between the two commits");
    let (here, there) = match crash.as_str() {
        "there-fails" => both(&app, &dir),
        _ => alike_soon(&app, &dir).await,
    };
    assert_eq!(here, there);
    once_both(&app, &dir, &kept);
    let (together, in_turn) = app.system("site").unwrap().moved_commits();
    assert!(together > 0, "no batch at once ({in_turn} in turn)");
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM own_out"), 0);
    println!("alike after {together} batches at once");
}

/// A batch committed at once whose commit in data.db held and whose commit in the system's database was lost to a
/// stop, after another batch kept on both sides. Before the next start another program adds a row there and changes
/// the record the lost batch changed (lines of the log that take the numbers the lost batch's had there). The start writes the lost batch there again under its own record numbers, which the other program's row
/// did not take; copies that row and that change in; keeps the other program's change on the record both changed,
/// the batch's becoming its draft. Every record once on both sides, the two alike, nothing left listed.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_batch_kept_here_and_lost_there_on_a_moved_system_is_written_there_at_start_without_taking_another_programs_numbers() {
    let dir = dir();
    let id = two_site(&dir).await;
    let (ended, out, err) = rounds_in_a_child(&dir, "here-only", id);
    assert!(!ended && !err.contains("never stopped"), "the child was to stop between the two commits: {err}");
    let answered: Vec<String> = out.lines().filter_map(|l| l.strip_prefix("answered 200 ")).map(str::to_string).collect();
    // data.db has the second batch at once, the system's database not.
    let data = Connection::open(dir.join("systems/site/data.db")).unwrap();
    let read = |c: &Connection, sql: &str| -> Vec<(i64, String)> { c.prepare(sql).unwrap().query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().collect::<Result<_, _>>().unwrap() };
    let here = read(&data, "SELECT id, json_extract(published, '$.title') FROM records WHERE json_extract(published, '$.title') LIKE 'k%'");
    let there = read(&app_db(&dir), "SELECT id, title FROM notes WHERE title LIKE 'k%'");
    let lost: Vec<&(i64, String)> = here.iter().filter(|r| !there.contains(r)).collect();
    assert!(!lost.is_empty(), "nothing lost there");
    let ours: i64 = data.query_row("SELECT json_extract(published, '$.stars') FROM records WHERE id = ?1", [id], |r| r.get(0)).unwrap();
    let theirs_before: i64 = app_db(&dir).query_row("SELECT stars FROM notes WHERE id = ?1", [id], |r| r.get(0)).unwrap();
    assert_ne!(ours, theirs_before, "the lost batch changed the record");
    drop(data);
    let other = app_db(&dir);
    other.execute("INSERT INTO notes(title, stars) VALUES ('别的程序加的', 5)", []).unwrap();
    let theirs = other.last_insert_rowid();
    other.execute("UPDATE notes SET stars = 77 WHERE id = ?1", [id]).unwrap();
    drop(other);
    assert!(lost.iter().all(|(n, _)| *n < theirs), "another program's row took {theirs}, a number the lost batch had: {lost:?}");

    let app = open(&dir);
    systems::starting(&app);
    let (here_now, there_now) = both(&app, &dir);
    assert_eq!(here_now, there_now);
    let mut titles: Vec<String> = here.iter().map(|(_, t)| t.clone()).chain(answered).chain((0..8).map(|i| format!("w{i}"))).collect();
    titles.push("别的程序加的".into());
    once_both(&app, &dir, &titles);
    for (n, t) in &lost {
        assert_eq!(count(&app_db(&dir), &format!("SELECT count(*) FROM notes WHERE id = {n} AND title = '{t}'")), 1, "{t} not there under {n}");
    }
    assert_eq!(count(&app.conn(), &format!("SELECT count(*) FROM records WHERE id = {theirs} AND json_extract(published, '$.title') = '别的程序加的'")), 1);
    assert_eq!(count(&app.conn(), &format!("SELECT json_extract(published, '$.stars') FROM records WHERE id = {id}")), 77);
    assert_eq!(count(&app.conn(), &format!("SELECT json_extract(draft, '$.stars') FROM records WHERE id = {id}")), ours);
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM own_out"), 0);
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM own_sent"), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A batch kept in data.db and lost in the system's database (a stop between the two commits), and the system taken
/// out before any start caught it up: the take-out writes the lost batch there first (`catch_up_on`), so what goes out
/// has every live record data.db has, once, the record the lost batch changed as it changed it.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_batch_lost_there_is_written_there_before_the_system_is_taken_out() {
    let dir = dir();
    let id = two_site(&dir).await;
    let (ended, _, err) = rounds_in_a_child(&dir, "here-only", id);
    assert!(!ended && !err.contains("never stopped"), "the child was to stop between the two commits: {err}");
    let read = |c: &Connection, sql: &str| -> Vec<String> { c.prepare(sql).unwrap().query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap() };
    let data = Connection::open(dir.join("systems/site/data.db")).unwrap();
    let here = read(&data, "SELECT id || ' ' || json_extract(published, '$.title') || ' ' || (json_extract(published, '$.stars') + 0.0) FROM records WHERE collection = 'notes' AND published IS NOT NULL ORDER BY id");
    drop(data);
    let there = "SELECT id || ' ' || title || ' ' || (stars + 0.0) FROM notes ORDER BY id";
    let before = read(&app_db(&dir), there);
    assert!(before.len() < here.len() && before.iter().any(|r| !here.contains(r)), "nothing lost there: {before:?} / {here:?}");
    // Opened, not started: the lost batch still waits when the take-out begins.
    let app = open(&dir);
    let out = dir.join("out");
    cms_harness::export::take_out(&app, &app.site(), &out).await.unwrap();
    assert_eq!(read(&Connection::open(out.join("data/app.db")).unwrap(), there), here);
    assert_eq!(read(&app_db(&dir), there), here);
    let _ = std::fs::remove_dir_all(&dir);
}

/// `two_site` with its functions and a page showing `notes` under 端 b, the site's own files none of them: `notes`
/// is 端 b's alone, and goes with it.
async fn end_two_site(dir: &Path) -> i64 {
    let (app, _) = site(dir);
    // The environment's first administrator: the one who may move a 端 out of a system.
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    app.shield.set_config(cms_harness::shield::Config { mode: cms_harness::shield::Mode::Off, ..Default::default() });
    ok(&app, &builder(), "set_end", json!({"name": "b", "title": "乙端", "note": "x"}));
    for (path, content) in [
        ("b/index.html", "<h1>乙</h1>{% for n in collection('notes') %}<p>{{ n.title }}</p>{% endfor %}"),
        ("b/_fn/one.js", "export default function (req) { return db.create('notes', { title: req.query.n, stars: 1 }) }"),
        ("b/_fn/two.js", "export default function (req) { db.update('notes', Number(req.query.id), { stars: Number(req.query.s) }); return db.create('notes', { title: req.query.n, stars: 1 }) }"),
    ] {
        ok(&app, &builder(), "write_site_file", json!({"path": path, "content": content, "note": "t"}));
    }
    publish_all(&app);
    moved::move_in(&app.system("site").unwrap()).unwrap();
    app.site().fn_writes.lock().unwrap().insert("/b/_fn/one".to_string());
    app.site().fn_quick.lock().unwrap().insert("/b/_fn/one".to_string());
    // One after another: nothing held, nothing timed.
    for i in 0..8 {
        let (status, body) = ask(&app, &format!("/b/_fn/one?n=w{i}")).await;
        assert_eq!(status.as_u16(), 200, "{i}: {body}");
    }
    let id = count(&app.conn(), "SELECT id FROM records WHERE slug = '后台一'");
    id
}

/// A batch kept in data.db and lost in the system's database (a stop between the two commits), then another program
/// adding a row there and changing the record the batch changed, and the 端 whose collection it all is moved into a
/// new system before any start caught up: the move catches up first (`catch_up_on`), so the target has every record
/// once, the other program's row and its change live, the batch's change the record's draft, as a start would have
/// left them.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_batch_lost_there_is_written_there_before_its_end_is_moved() {
    let dir = dir();
    let id = end_two_site(&dir).await;
    let (ended, _, err) = rounds_at_in_a_child(&dir, "here-only", id, "/b");
    assert!(!ended && !err.contains("never stopped"), "the child was to stop between the two commits: {err}");
    let read = |c: &Connection, sql: &str| -> Vec<String> { c.prepare(sql).unwrap().query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap() };
    let live = "SELECT id || ' ' || json_extract(published, '$.title') || ' ' || (json_extract(published, '$.stars') + 0.0) FROM records WHERE collection = 'notes' AND published IS NOT NULL ORDER BY id";
    let data = Connection::open(dir.join("systems/site/data.db")).unwrap();
    let here = read(&data, live);
    let ours: i64 = data.query_row("SELECT json_extract(published, '$.stars') FROM records WHERE id = ?1", [id], |r| r.get(0)).unwrap();
    drop(data);
    let there = "SELECT id || ' ' || title || ' ' || (stars + 0.0) FROM notes ORDER BY id";
    let before = read(&app_db(&dir), there);
    assert!(before.len() < here.len() && before.iter().any(|r| !here.contains(r)), "nothing lost there: {before:?} / {here:?}");
    assert!(!before.contains(&format!("{id} 后台一 {ours}.0")), "the lost batch changed the record");
    let other = app_db(&dir);
    other.execute("INSERT INTO notes(title, stars) VALUES ('别的程序加的', 5)", []).unwrap();
    let theirs = other.last_insert_rowid();
    other.execute("UPDATE notes SET stars = 77 WHERE id = ?1", [id]).unwrap();
    drop(other);
    // Opened, not started: the lost batch and the other program's lines still wait when the move begins.
    let app = open(&dir);
    let out = ok(&app, &builder(), "move_end", json!({"name": "b", "to": "lab", "new_title": "实验", "confirm": "b", "note": "x"}));
    assert_eq!(out["collections"], json!(["notes"]), "{out}");
    let mut want: Vec<String> = here.iter().map(|l| if l.starts_with(&format!("{id} ")) { format!("{id} 后台一 77.0") } else { l.clone() }).collect();
    want.push(format!("{theirs} 别的程序加的 5.0"));
    want.sort_by_key(|l| l.split(' ').next().unwrap().parse::<i64>().unwrap());
    let lab = dir.join("systems/lab");
    let lab_data = Connection::open(lab.join("data.db")).unwrap();
    assert_eq!(read(&Connection::open(lab.join("app.db")).unwrap(), there), want);
    assert_eq!(read(&lab_data, live), want);
    assert_eq!(count(&lab_data, &format!("SELECT json_extract(draft, '$.stars') FROM records WHERE id = {id}")), ours);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A batch committed at once whose commit in the system's database held and whose commit in data.db was lost to a
/// stop, after another batch kept on both sides: the start copies it in, every record once on both sides, and the
/// next record takes a number past them.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_batch_kept_there_and_lost_here_at_once_on_a_moved_system_is_copied_in_at_start() {
    let dir = dir();
    let id = two_site(&dir).await;
    let (ended, out, err) = rounds_in_a_child(&dir, "there-only", id);
    assert!(!ended && !err.contains("never stopped"), "the child was to stop between the two commits: {err}");
    let answered: Vec<String> = out.lines().filter_map(|l| l.strip_prefix("answered 200 ")).map(str::to_string).collect();
    let data = Connection::open(dir.join("systems/site/data.db")).unwrap();
    let here = count(&data, "SELECT count(*) FROM records WHERE json_extract(published, '$.title') LIKE 'k%'");
    drop(data);
    let read = |c: &Connection, sql: &str| -> Vec<(i64, String)> { c.prepare(sql).unwrap().query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().collect::<Result<_, _>>().unwrap() };
    let there = read(&app_db(&dir), "SELECT id, title FROM notes WHERE title LIKE 'k%'");
    assert!(there.len() as i64 > here, "{} there, {here} here: nothing lost here", there.len());

    let app = open(&dir);
    systems::starting(&app);
    let (here_now, there_now) = both(&app, &dir);
    assert_eq!(here_now, there_now);
    let titles: Vec<String> = there.iter().map(|(_, t)| t.clone()).chain(answered).chain((0..8).map(|i| format!("w{i}"))).collect();
    once_both(&app, &dir, &titles);
    app.shield.set_config(cms_harness::shield::Config { mode: cms_harness::shield::Mode::Off, ..Default::default() });
    let (status, body) = ask(&app, "/_fn/one?n=之后").await;
    assert_eq!(status.as_u16(), 200, "{body}");
    let after = body.as_i64().unwrap_or_else(|| body["id"].as_i64().unwrap());
    assert!(there.iter().all(|(n, _)| *n < after), "{after}");
    let (here_now, there_now) = alike_soon(&app, &dir).await;
    assert_eq!(here_now, there_now);
    once_both(&app, &dir, &["之后".to_string()]);
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM own_out"), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A batch whose commit in the system's database fails while data.db's holds, both at once: written there again in
/// the batch, every run answered and its note once on both sides; or, that failing too, at the next look, which comes
/// soon (`System::catch_up_soon`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_commit_there_that_fails_at_once_on_a_moved_system_is_made_good_and_every_run_answered() {
    for crash in ["there-fails", "redo-fails"] {
        let dir = dir();
        let id = two_site(&dir).await;
        let (ended, out, err) = rounds_in_a_child(&dir, crash, id);
        assert!(ended, "{crash}: {out}\n{err}");
        assert!(out.contains("alike after") && !out.lines().any(|l| l.starts_with("answered") && !l.starts_with("answered 200")), "{crash}: {out}");
        // Made good in the batch, or left for the next look: said in the server's log only then.
        assert_eq!(err.contains("再写过去也没有成功"), crash == "redo-fails", "{crash}: {err}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// What a function run does on a moved system besides being batched: a trial (a visit tried with `try_requests`,
/// whose runs each keep what they wrote for the next) leaves the system's database as it was; a run whose record
/// another program changed meanwhile fails, nothing of it kept, and the same run asked again is kept.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_trial_on_a_moved_system_writes_nothing_there_and_a_run_refused_there_fails_whole() {
    let dir = dir();
    let (app, _) = site(&dir);
    app.shield.set_config(cms_harness::shield::Config { mode: cms_harness::shield::Mode::Off, ..Default::default() });
    ok(&app, &builder(), "write_site_file", json!({"path": "_fn/one.js", "content": "export default function (req) { return db.create('notes', { title: req.query.n, stars: 1 }) }", "note": "t"}));
    ok(&app, &builder(), "write_site_file", json!({"path": "_fn/up.js", "content": "export default function (req) { if (req.query.hold) services.call('out', '/hold'); db.update('notes', Number(req.query.id), { stars: 9 }); return db.create('notes', { title: req.query.n }) }", "note": "t"}));
    publish_all(&app);
    let sys = app.system("site").unwrap();
    moved::move_in(&sys).unwrap();
    let before = both(&app, &dir);

    let tried = ok(&app, &builder(), "try_requests", json!({"requests": [{"path": "/_fn/one?n=试一"}, {"path": "/_fn/one?n=试二"}]}));
    let statuses: Vec<u64> = tried["answers"].as_array().unwrap().iter().map(|a| a["status"].as_u64().unwrap()).collect();
    assert_eq!(statuses, [200, 200], "{tried}");
    assert_eq!(both(&app, &dir), before, "a trial keeps nothing on either side");
    assert_eq!(count(&app_db(&dir), "SELECT count(*) FROM notes WHERE title LIKE '试%'"), 0);

    let id: i64 = app.conn().query_row("SELECT id FROM records WHERE slug = '后台一'", [], |r| r.get(0)).unwrap();
    // Changed there while the run is under way: after its reader looked (`System::look_outside`), before it writes.
    // The run asks a service on this machine first, which makes the change before it answers: nothing timed.
    let changed = changes_there_when_asked(&app, dir.join("systems/site/app.db"), id).await;
    let (status, body) = ask(&app, &format!("/_fn/up?id={id}&n=跟着写的&hold=1")).await;
    assert_eq!(changed.load(std::sync::atomic::Ordering::SeqCst), 1, "the run asked the service once, before it wrote");
    assert_eq!(status.as_u16(), 500, "{body}");
    let line = cms_harness::func::log(&app.conn(), Some("/_fn/up"), 1).unwrap()[0].clone();
    assert!(line["error"].as_str().is_some_and(|e| e.contains("别的程序改过")), "{line}");
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM records WHERE json_extract(published, '$.title') = '跟着写的'"), 0);
    assert_eq!(count(&app_db(&dir), "SELECT count(*) FROM notes WHERE title = '跟着写的'"), 0);
    // Settled: the other program's change is here, and the run asked again is kept on both sides.
    let (status, body) = ask(&app, &format!("/_fn/up?id={id}&n=跟着写的")).await;
    assert_eq!(status.as_u16(), 200, "{body}");
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    assert!(here.iter().any(|l| l.starts_with(&format!("{id}|'外面改的'|9|"))), "{here:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A release of many records whose writes there take longer than the wait for the lock there (2 s): once the lock
/// is held nothing after it has a limit, and the release is kept, alike on both sides. Another program's trigger
/// there makes each new row slow (a whole table read for it).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_release_of_many_records_whose_writes_there_take_longer_than_the_wait_is_kept() {
    let dir = dir();
    let (app, _) = site(&dir);
    moved::move_in(&app.system("site").unwrap()).unwrap();
    app_db(&dir).execute_batch("CREATE TABLE slow(x INTEGER); WITH RECURSIVE k(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM k WHERE i < 300000) INSERT INTO slow SELECT i FROM k;
        CREATE TRIGGER slow_notes AFTER INSERT ON notes BEGIN SELECT count(*) FROM slow WHERE x = -new.id; END;").unwrap();
    for i in 0..1000 {
        ok(&app, &builder(), "create_record", json!({"collection": "notes", "data": {"title": format!("多{i}"), "stars": 1}, "note": "x"}));
    }
    let began = std::time::Instant::now();
    let out = cms_harness::tools::call(&app, &builder(), "publish", json!({"note": "多"}));
    let took = began.elapsed();
    assert!(out.is_ok(), "after {took:?}: {out:?}");
    assert!(took > std::time::Duration::from_secs(2), "the writes there took {took:?}: not past the wait");
    assert_eq!(count(&app_db(&dir), "SELECT count(*) FROM notes WHERE title LIKE '多%'"), 1000);
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A release on a moved system: its records go to the system's database first. A release refused inside the
/// publish (here a unique title repeated, as two writers racing leave it) changes neither side; one refused because
/// another program changed a record it puts live changes neither side's live content beyond what that program did,
/// keeps the draft, and goes live when published again; a change of a collection's definition is refused while
/// moved. A scheduled publish refused that way is marked failed with the reason, which the Publish page lists.
#[test]
fn a_release_on_a_moved_system_goes_there_first_and_one_refused_changes_neither_side() {
    let dir = dir();
    let (app, _) = site(&dir);
    let sys = app.system("site").unwrap();
    moved::move_in(&sys).unwrap();
    let id_of = |slug: &str| -> i64 { app.conn().query_row("SELECT id FROM records WHERE slug = ?1", [slug], |r| r.get(0)).unwrap() };
    let (one, two) = (id_of("后台一"), id_of("后台二"));

    // A draft, a new record and a deletion, published: each there as here.
    ok(&app, &builder(), "update_record", json!({"id": one, "data": {"stars": 3}, "note": "x"}));
    ok(&app, &builder(), "create_record", json!({"collection": "notes", "data": {"title": "新的", "stars": 2}, "note": "x"}));
    ok(&app, &builder(), "delete_record", json!({"id": two, "note": "x"}));
    publish_all(&app);
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    assert!(here.iter().any(|l| l.starts_with(&format!("{one}|'后台一'|3|"))) && here.iter().any(|l| l.contains("'新的'")) && !here.iter().any(|l| l.contains("后台二")), "{here:?}");
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM own_out"), 0);

    // Refused inside the release: nothing goes live on either side.
    ok(&app, &builder(), "update_record", json!({"id": one, "data": {"stars": 1}, "note": "x"}));
    app.conn().execute("INSERT INTO records(collection, draft) VALUES('notes', '{\"title\":\"新的\"}')", []).unwrap();
    let before = both(&app, &dir);
    let e = err(&app, &builder(), "publish", json!({"note": "n"}));
    assert!(e.contains("title") || e.contains("标题"), "{e}");
    assert_eq!(both(&app, &dir), before, "a release refused inside the publish changes neither side");
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM own_out"), 0);
    app.conn().execute("DELETE FROM records WHERE published IS NULL AND json_extract(draft, '$.title') = '新的'", []).unwrap();

    // Refused for a conflict: the other program's change is here, the draft waits, and published again it is live.
    app_db(&dir).execute("UPDATE notes SET title = '外面改的' WHERE id = ?1", [one]).unwrap();
    let e = err(&app, &builder(), "publish", json!({"note": "n"}));
    assert!(e.contains("发布被拦下") && e.contains("别的程序改过"), "{e}");
    let (live, draft): (String, String) = app.conn().query_row("SELECT published, draft FROM records WHERE id = ?1", [one], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert!(live.contains("外面改的") && draft.contains("\"stars\":1"), "{live} / {draft}");
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    publish_all(&app);
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    assert!(here.iter().any(|l| l.starts_with(&format!("{one}|")) && l.contains("|1|")), "{here:?}");

    // A scheduled publish refused for a conflict: failed, with the reason; the draft still waits.
    ok(&app, &builder(), "update_record", json!({"id": one, "data": {"stars": 5}, "note": "x"}));
    app_db(&dir).execute("UPDATE notes SET stars = 4 WHERE id = ?1", [one]).unwrap();
    let at: String = app.conn().query_row("SELECT datetime('now', '+1 hour')", [], |r| r.get(0)).unwrap();
    cms_harness::auth::create_admin(&app.ledger().conn(), "ed@test", "builder", Some("secret-pass")).unwrap();
    let ed = cms_harness::auth::Actor { name: "ed@test".into(), scopes: cms_harness::auth::role_scopes("builder"), admin: true, ends: None };
    let later = cms_harness::schedule::create(&app.conn(), &ed, &at, None, "到点").unwrap();
    app.conn().execute("UPDATE schedules SET at = datetime('now', '-1 second') WHERE id = ?1", [later]).unwrap();
    cms_harness::schedule::run_due(&app.ledger().read(), &app.conn()).unwrap();
    let (status, result): (String, Option<String>) = app.conn().query_row("SELECT status, result FROM schedules WHERE id = ?1", [later], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!(status, "failed");
    assert!(result.as_deref().is_some_and(|r| r.contains("别的程序改过")), "{result:?}");
    assert_eq!(ok(&app, &reader(), "get_record", json!({"id": one}))["status"], "changed", "the draft waits");
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);

    // A collection's definition goes there with its release, the draft of a record still waiting.
    ok(&app, &builder(), "update_collection", json!({"name": "notes", "delete": "none", "note": "改规则"}));
    ok(&app, &builder(), "publish", json!({"note": "n", "targets": ["collection:notes"]}));
    assert_eq!(kept_def(&dir, "notes"), Some(live_def(&app, "notes")));
    assert_eq!(both(&app, &dir), (here.clone(), here));
    assert_eq!(ok(&app, &reader(), "get_record", json!({"id": one}))["status"], "changed");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A release with a migration on a moved system: its records go into the migrations' transaction there, one commit
/// for both. A migration the data cannot take stops the release, and nothing of its records is there or here.
#[test]
fn a_release_with_a_migration_puts_its_records_in_the_same_commit_there() {
    let dir = dir();
    let (app, _) = site(&dir);
    let sys = app.system("site").unwrap();
    moved::move_in(&sys).unwrap();
    let one: i64 = app.conn().query_row("SELECT id FROM records WHERE slug = '后台一'", [], |r| r.get(0)).unwrap();
    ok(&app, &builder(), "write_site_file", json!({"path": "_server/migrations/001-extra.sql", "content": "CREATE TABLE extra(n INTEGER);", "note": "t"}));
    ok(&app, &builder(), "update_record", json!({"id": one, "data": {"stars": 2}, "note": "x"}));
    publish_all(&app);
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    assert!(there.iter().any(|l| l.starts_with(&format!("{one}|'后台一'|2|"))), "{there:?}");
    assert_eq!(count(&app_db(&dir), "SELECT count(*) FROM sqlite_master WHERE name = 'extra'"), 1);

    // One the data cannot take (a table that is there already): nothing of the release on either side.
    ok(&app, &builder(), "write_site_file", json!({"path": "_server/migrations/002-again.sql", "content": "CREATE TABLE extra(n INTEGER);", "note": "t"}));
    ok(&app, &builder(), "update_record", json!({"id": one, "data": {"stars": 1}, "note": "x"}));
    let before = both(&app, &dir);
    let e = err(&app, &builder(), "publish", json!({"note": "n"}));
    assert!(e.contains("extra"), "{e}");
    assert_eq!(both(&app, &dir), before);
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM own_out"), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

/// `staff` both ways: made new, its content in its own database from its first moment; and made as an older version
/// made it (`as_before`), then moved by the command.
#[tokio::test]
async fn an_end_moves_in_and_the_system_is_taken_out_whole_while_its_content_is_in_its_own_database() {
    for by_command in [false, true] {
        an_end_moves_in_and_the_system_is_taken_out_whole(by_command).await;
    }
}

async fn an_end_moves_in_and_the_system_is_taken_out_whole(by_command: bool) {
    let dir = dir();
    let (app, _) = site(&dir);
    // The first admin of the environment: only they make systems and move 端 between them.
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    ok(&app, &builder(), "set_end", json!({"name": "b", "title": "b 端", "note": "x"}));
    publish_all(&app);
    // System `staff`, with a collection of its own, moved; `site` (no tables of its own, so nothing else stops a move
    // out of it) not.
    ok(&app, &builder(), "create_system", json!({"name": "staff", "title": "员工", "note": "x"}));
    if by_command {
        as_before(&app, "staff");
    }
    ok(&app, &builder(), "create_collection", json!({"system": "staff", "name": "tasks", "title": "任务", "note": "x", "fields": [{"name": "title", "title": "标题", "type": "text"}]}));
    ok(&app, &builder(), "create_record", json!({"system": "staff", "collection": "tasks", "data": {"title": "一"}, "note": "x"}));
    ok(&app, &builder(), "publish", json!({"system": "staff", "note": "x"}));
    let staff = app.system("staff").unwrap();
    if by_command {
        moved::move_in(&staff).unwrap();
    }
    let tasks = |sys: &str| count(&app.system(sys).unwrap().conn(), "SELECT count(*) FROM records WHERE collection = 'tasks'");
    // The 端 moves in (tests/systems_move_own.rs has the collections that go with one).
    ok(&app, &builder(), "move_end", json!({"name": "b", "to": "staff", "confirm": "b", "note": "x"}));
    assert_eq!(ok(&app, &reader(), "list_ends", json!({"system": "staff"})).as_array().map(Vec::len), Some(1));
    let out = dir.join("out");
    // Taken out whole, the system's content still in its own database (tests/take_out.rs has what goes out).
    let t = cms_harness::export::take_out(&app, &staff, &out).await.unwrap();
    assert_eq!(t.collections, 1);
    assert!(out.join("data/app.db").exists() && !out.join("data/collections.db").exists());
    assert!(moved::is_moved(&staff.read()).unwrap());
    assert_eq!(tasks("staff"), 1);
}

/// The live page, asked every `FRESH` as visitors do, until it has `text` (the catch-up runs in the background,
/// `System::catch_up_soon`), 3 s at most: the page then.
async fn page_soon(app: &Shared, text: &str) -> String {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        let page = get_text(app, "/").await;
        if page.contains(text) || std::time::Instant::now() > until {
            return page;
        }
        tokio::time::sleep(cms_harness::cache::FRESH).await;
    }
}

/// A reader asked every `FRESH`, as requests do, until both sides read alike, 3 s at most: what they then read.
async fn alike_soon(app: &Shared, dir: &Path) -> (Vec<String>, Vec<String>) {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        drop(app.site().read());
        let (here, there) = both(app, dir);
        if here == there || std::time::Instant::now() > until {
            return (here, there);
        }
        tokio::time::sleep(cms_harness::cache::FRESH).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_programs_write_is_on_the_live_site_shortly_without_a_write_here_or_a_start() {
    let dir = dir();
    let (app, _) = site(&dir);
    ok(&app, &builder(), "write_site_file", json!({"path": "index.html", "content": "{% for n in collection('notes') %}{{ n.title }};{% endfor %}", "note": "x"}));
    publish_all(&app);
    moved::move_in(&app.system("site").unwrap()).unwrap();
    assert!(get_text(&app, "/").await.contains("后台一;"));
    // The sqlite3 tool, as a person or another program would write there.
    let out = std::process::Command::new("sqlite3").arg(dir.join("systems/site/app.db")).arg("UPDATE notes SET title = '外面改的' WHERE title = '后台一';").output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let page = page_soon(&app, "外面改的;").await;
    assert!(page.contains("外面改的;") && !page.contains("后台一;"), "{page}");
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_previous_program_on_moved_content_writes_data_db_alone_and_the_next_start_and_the_move_back_keep_it() {
    let dir = dir();
    let (one, two) = {
        let (app, _) = site(&dir);
        moved::move_in(&app.system("site").unwrap()).unwrap();
        let id_of = |slug: &str| -> i64 { app.conn().query_row("SELECT id FROM records WHERE slug = ?1", [slug], |r| r.get(0)).unwrap() };
        (id_of("后台一"), id_of("后台二"))
    };
    // A version from before this one, back on the moved data: it knows nothing of the system's database and writes
    // data.db alone, as it always did (plain SQL on its writer, no push); data.db's own triggers keep the outbox.
    let prev = open(&dir);
    let old = prev.conn();
    old.execute("UPDATE records SET published = json_set(published, '$.stars', 1), updated_at = datetime('now') WHERE id = ?1", [one]).unwrap();
    old.execute("UPDATE records SET published = NULL WHERE id = ?1", [two]).unwrap();
    old.execute("INSERT INTO records(collection, published, slug) VALUES ('notes', '{\"title\":\"旧程序写的\",\"stars\":2}', '旧程序写的')", []).unwrap();
    drop(old);
    drop(prev);
    // Meanwhile another program changed the same record there.
    app_db(&dir).execute("UPDATE notes SET stars = 7 WHERE id = ?1", [one]).unwrap();

    // This version again: what the previous one wrote goes there, and the record both changed keeps the system's,
    // with the previous one's as its draft.
    let app = open(&dir);
    systems::starting(&app);
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    assert!(here.iter().any(|l| l.starts_with(&format!("{one}|'后台一'|7|"))), "{here:?}");
    assert!(!here.iter().any(|l| l.contains("后台二")) && here.iter().any(|l| l.contains("'旧程序写的'|2|")), "{here:?}");
    let draft: String = app.conn().query_row("SELECT draft FROM records WHERE id = ?1", [one], |r| r.get(0)).unwrap();
    assert!(draft.contains("\"stars\":1"), "{draft}");

    // And back: data.db is live with every row as it was there, and the tables are gone.
    moved::move_out(&app.system("site").unwrap()).unwrap();
    assert_eq!(both(&app, &dir), (here, vec![]));
    let left: Vec<String> = app_db(&dir).prepare("SELECT name FROM sqlite_master WHERE name IN ('notes', '_collections', '_hc_changes', '_hc_releases') OR tbl_name = 'notes'").unwrap().query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap();
    assert_eq!(left, Vec::<String>::new());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_move_back_whose_rows_do_not_read_back_equal_is_refused_on_the_copies_and_nothing_changes() {
    let dir = dir();
    let (app, _) = site(&dir);
    let sys = app.system("site").unwrap();
    moved::move_in(&sys).unwrap();
    // A difference the log does not carry: a row changed there, and its line taken out of the log by hand.
    app_db(&dir).execute_batch("UPDATE notes SET stars = 99 WHERE title = '后台一'; DELETE FROM _hc_changes WHERE tbl = 'notes' AND id = (SELECT id FROM notes WHERE title = '后台一');").unwrap();
    let before = both(&app, &dir);
    let e = moved::move_out(&sys).unwrap_err();
    let one: i64 = app.conn().query_row("SELECT id FROM records WHERE slug = '后台一'", [], |r| r.get(0)).unwrap();
    assert!(e.contains("先在副本上试着搬回") && e.contains("读出来不一样") && e.contains(&format!("记录 {one}")) && e.contains("stars"), "{e}");
    assert!(moved::is_moved(&app.conn()).unwrap());
    assert_eq!(both(&app, &dir), before);
    assert_eq!(count(&app_db(&dir), "SELECT count(*) FROM sqlite_master WHERE name = 'notes'"), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A moved site with server functions that write a collection's rows with `sql` and then use `db` on them, in one
/// run and in the next (found by the take-out work, against the standalone server, which answers 200 to each).
async fn sql_then_db_site(dir: &Path) -> Shared {
    let (app, _) = site(dir);
    app.shield.set_config(cms_harness::shield::Config { mode: cms_harness::shield::Mode::Off, ..Default::default() });
    for (name, content) in [
        ("both", "export default function (req) { sql.run('INSERT INTO notes(title, stars) VALUES (?, ?)', ['从sql' + req.query.i, 1]); return db.create('notes', { title: '从db' + req.query.i, stars: 2 }) }"),
        ("seen", "export default function () { const made = sql.run('INSERT INTO notes(title, stars) VALUES (?, ?)', ['看得见', 3]); return { got: db.get('notes', made.last_id) } }"),
        ("only", "export default function (req) { sql.run('INSERT INTO notes(title, stars) VALUES (?, ?)', [req.query.t, 4]); return {} }"),
        ("next", "export default function (req) { return db.create('notes', { title: req.query.t, stars: 5 }) }"),
        ("svc", "export default function (req) { services.call('out', '/fast'); sql.run('INSERT INTO notes(title, stars) VALUES (?, ?)', [req.query.t, 6]); return {} }"),
        ("biz", "export default function (req) { sql.run('INSERT INTO biz(t) VALUES (?)', [req.query.t]); return {} }"),
        ("rev", "export default function (req) { const r = db.create('notes', { title: '先db' + req.query.i, stars: 7 }); const s = sql.run('INSERT INTO notes(title, stars) VALUES (?, ?)', ['后sql' + req.query.i, 8]); return { made: r, added: s.last_id } }"),
    ] {
        ok(&app, &builder(), "write_site_file", json!({"path": format!("_server/_fn/{name}.js"), "content": content, "note": "t"}));
    }
    ok(&app, &builder(), "write_site_file", json!({"path": "_server/migrations/001-biz.sql", "content": "CREATE TABLE biz(id INTEGER PRIMARY KEY, t TEXT NOT NULL);", "note": "t"}));
    let routes: Vec<serde_json::Value> = ["both", "seen", "only", "next", "svc", "biz", "rev"].iter().map(|f| json!({"method": "GET", "path": format!("/api/{f}"), "fn": f})).collect();
    write_routes(&app, "site", &serde_json::Value::Array(routes).to_string());
    publish_all(&app);
    moved::move_in(&app.system("site").unwrap()).unwrap();
    app
}

/// `sql` adds a row to a collection's table and `db.create` then adds a record to it, in one run, three runs in a
/// row: all kept, each with a number of its own, alike on both sides.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_that_adds_a_row_with_sql_and_then_a_record_with_db_on_a_moved_system_keeps_both() {
    let dir = dir();
    let app = sql_then_db_site(&dir).await;
    for i in 0..3 {
        let (status, _, body) = get(&app, &format!("/api/both?i={i}"), None).await;
        assert_eq!(status.as_u16(), 200, "round {i}: {body} {}", cms_harness::func::log(&app.conn(), None, 3).unwrap());
    }
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    for t in ["从sql0", "从db0", "从sql1", "从db1", "从sql2", "从db2"] {
        assert_eq!(count(&app_db(&dir), &format!("SELECT count(*) FROM notes WHERE title = '{t}'")), 1, "{t}");
        assert!(here.iter().any(|l| l.contains(&format!("|'{t}'|"))), "{t}: {here:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The other order: `db.create` makes a record and `sql` then adds a row to the same collection's table, in one
/// run, three runs in a row. The row is numbered past the record, and both are kept, alike on both sides.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_that_makes_a_record_with_db_and_then_adds_a_row_with_sql_on_a_moved_system_keeps_both() {
    let dir = dir();
    let app = sql_then_db_site(&dir).await;
    for i in 0..3 {
        let (status, _, body) = get(&app, &format!("/api/rev?i={i}"), None).await;
        assert_eq!(status.as_u16(), 200, "round {i}: {body} {}", cms_harness::func::log(&app.conn(), None, 3).unwrap());
        let (made, added) = (body["made"].as_i64().unwrap_or_default(), body["added"].as_i64().unwrap_or_default());
        assert!(made > 0 && added > made, "round {i}: {body}");
    }
    let (here, there) = alike_soon(&app, &dir).await;
    assert_eq!(here, there);
    for t in ["先db0", "后sql0", "先db1", "后sql1", "先db2", "后sql2"] {
        assert_eq!(count(&app_db(&dir), &format!("SELECT count(*) FROM notes WHERE title = '{t}'")), 1, "{t}");
        assert!(here.iter().any(|l| l.contains(&format!("|'{t}'|"))), "{t}: {here:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A run that adds a row with `sql` and then a record with `db` commits once in the system's own database: the
/// record goes there in the run's own transaction, with nothing between that commit and data.db's that can refuse.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_that_adds_a_row_with_sql_and_a_record_with_db_on_a_moved_system_commits_once_there() {
    let dir = dir();
    let app = sql_then_db_site(&dir).await;
    app.site().fn_writes.lock().unwrap().insert("/_server/_fn/both".to_string());
    let there = dir.join("systems/site/app.db");
    let held = app_db(&dir);
    held.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);").unwrap();
    let before = logged(&there);
    let (status, _, body) = get(&app, "/api/both?i=0", None).await;
    assert_eq!(status.as_u16(), 200, "{body}");
    let after = logged(&there);
    assert!(before.0 == 0 || before.0 == after.0, "the log began again: {before:?} {after:?}");
    assert_eq!(after.1 - before.1, 1, "commits there");
    drop(held);
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM own_out"), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

/// `db.get` in a run reads the row its `sql` just added to a collection's table.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn db_get_in_a_run_on_a_moved_system_reads_the_row_its_sql_just_added() {
    let dir = dir();
    let app = sql_then_db_site(&dir).await;
    let (status, _, body) = get(&app, "/api/seen", None).await;
    assert_eq!(status.as_u16(), 200, "{body}");
    assert_eq!(body["got"]["title"], "看得见", "{body}");
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A run that adds a row with `sql` alone, and the next run's `db.create` right after, before any catch-up: the
/// record takes a number past the row's, and both are kept.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn db_create_right_after_a_run_whose_sql_added_a_row_on_a_moved_system_is_kept() {
    let dir = dir();
    let app = sql_then_db_site(&dir).await;
    for i in 0..3 {
        let (status, _, body) = get(&app, &format!("/api/only?t=s{i}"), None).await;
        assert_eq!(status.as_u16(), 200, "{body}");
        let (status, _, body) = get(&app, &format!("/api/next?t=d{i}"), None).await;
        assert_eq!(status.as_u16(), 200, "round {i}: {body} {}", cms_harness::func::log(&app.conn(), None, 5).unwrap());
    }
    let (here, there) = alike_soon(&app, &dir).await;
    assert_eq!(here, there);
    for t in ["s0", "d0", "s1", "d1", "s2", "d2"] {
        assert_eq!(count(&app_db(&dir), &format!("SELECT count(*) FROM notes WHERE title = '{t}'")), 1, "{t}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A run that writes by `sql` only to a table of the system's own that is no collection's has nothing for data.db
/// to take in: it is answered and kept while data.db cannot catch up (a collection's table renamed there under a
/// change waiting in its log).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_that_writes_only_a_table_of_its_own_by_sql_on_a_moved_system_is_kept_while_the_site_cannot_catch_up() {
    let dir = dir();
    let app = sql_then_db_site(&dir).await;
    let there = app_db(&dir);
    there.execute_batch("INSERT INTO notes(title, stars) VALUES ('别的程序', 7); ALTER TABLE notes RENAME TO notes_gone;").unwrap();
    for i in 0..3 {
        let (status, _, body) = get(&app, &format!("/api/biz?t=b{i}"), None).await;
        assert_eq!(status.as_u16(), 200, "round {i}: {body} {}", cms_harness::func::log(&app.conn(), None, 3).unwrap());
    }
    assert_eq!(count(&there, "SELECT count(*) FROM biz"), 3);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A service on this machine, registered as `out`, that answers at once.
async fn service(app: &Shared) {
    std::env::set_var("HC_FETCH_ALLOW_PRIVATE", "1");
    let answer = |_: axum::extract::Request| async { axum::response::Response::builder().header("content-type", "application/json").body(axum::body::Body::from("{}")).unwrap() };
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", tcp.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(tcp, axum::Router::new().fallback(answer)).await.unwrap() });
    let form = cms_harness::services::Form { name: "out".into(), base, auth: "none".into(), ..Default::default() };
    cms_harness::services::save(&app.conn(), &app.data_dir, &form).unwrap();
}

/// A service on this machine, registered as `out`, that changes record `id`'s row in the system's database (`app_db`)
/// as another program would, before it answers: a run that asks it has its reader's look behind it and its write
/// still to come. How many times it was asked.
async fn changes_there_when_asked(app: &Shared, app_db: PathBuf, id: i64) -> std::sync::Arc<std::sync::atomic::AtomicUsize> {
    std::env::set_var("HC_FETCH_ALLOW_PRIVATE", "1");
    let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let answer = {
        let asked = asked.clone();
        move |_: axum::extract::Request| {
            asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Connection::open(&app_db).unwrap().execute("UPDATE notes SET title = '外面改的' WHERE id = ?1", [id]).unwrap();
            async { axum::response::Response::builder().header("content-type", "application/json").body(axum::body::Body::from("{}")).unwrap() }
        }
    };
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", tcp.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(tcp, axum::Router::new().fallback(answer)).await.unwrap() });
    let form = cms_harness::services::Form { name: "out".into(), base, auth: "none".into(), ..Default::default() };
    cms_harness::services::save(&app.conn(), &app.data_dir, &form).unwrap();
    asked
}

/// A run that calls a service and then adds a row with `sql` (it is not run again: it moves to the writer before
/// its `sql`), and the next run's `db.create` right after: both kept, alike on both sides.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn db_create_right_after_a_run_that_called_a_service_and_added_a_row_with_sql_on_a_moved_system_is_kept() {
    let dir = dir();
    let app = sql_then_db_site(&dir).await;
    service(&app).await;
    for i in 0..3 {
        let (status, _, body) = get(&app, &format!("/api/svc?t=v{i}"), None).await;
        assert_eq!(status.as_u16(), 200, "{body}");
        let (status, _, body) = get(&app, &format!("/api/next?t=e{i}"), None).await;
        assert_eq!(status.as_u16(), 200, "round {i}: {body} {}", cms_harness::func::log(&app.conn(), None, 5).unwrap());
    }
    let (here, there) = alike_soon(&app, &dir).await;
    assert_eq!(here, there);
    for t in ["v0", "e0", "v1", "e1", "v2", "e2"] {
        assert_eq!(count(&app_db(&dir), &format!("SELECT count(*) FROM notes WHERE title = '{t}'")), 1, "{t}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn its_own_database_lists_the_collections_apart_a_script_writes_their_rows_and_no_one_changes_their_tables_or_definitions() {
    let dir = dir();
    let (app, _) = site(&dir);
    for (name, content) in [
        ("star", "export default function () { sql.run('UPDATE notes SET stars = ? WHERE title = ?', [8, '后台一']); return sql('SELECT title, stars FROM notes ORDER BY id') }"),
        ("defs", "export default function () { sql.run(\"UPDATE _collections SET definition = '{}'\"); return {} }"),
    ] {
        ok(&app, &builder(), "write_site_file", json!({"path": format!("_server/_fn/{name}.js"), "content": content, "note": "t"}));
    }
    write_routes(&app, "site", &json!([{"method": "GET", "path": "/api/star", "fn": "star"}, {"method": "GET", "path": "/api/defs", "fn": "defs"}]).to_string());
    publish_all(&app);
    let sys = app.system("site").unwrap();
    moved::move_in(&sys).unwrap();

    // What the system's database holds, as the AI is told: the collections apart from its own tables.
    let d = ok(&app, &reader(), "app_data", json!({}));
    let names = |k: &str| d[k].as_array().into_iter().flatten().map(|t| t["table"].as_str().unwrap_or_default().to_string()).collect::<Vec<_>>();
    assert_eq!(names("collections"), ["notes"], "{d}");
    assert!(!names("tables").iter().any(|t| t == "notes" || t == "_collections"), "{d}");

    // A script's sql writes a collection's rows: logged there, and here shortly.
    let (status, _, body) = get(&app, "/api/star", None).await;
    assert_eq!(status.as_u16(), 200, "{body}");
    assert!(body.to_string().contains("\"stars\":8"), "{body}");
    let (here, there) = alike_soon(&app, &dir).await;
    assert_eq!(here, there);
    assert!(here.iter().any(|l| l.contains("|'后台一'|8|")), "{here:?}");

    // The definitions: refused to a script and to the sqlite3 tool.
    let (status, _, body) = get(&app, "/api/defs", None).await;
    assert_eq!(status.as_u16(), 500, "{body}");
    let line = cms_harness::func::log(&app.conn(), None, 1).unwrap();
    assert!(line.to_string().contains("不能改"), "{line:?}");
    let out = std::process::Command::new("sqlite3").arg(dir.join("systems/site/app.db")).arg("DELETE FROM _collections;").output().unwrap();
    assert!(!out.status.success() && String::from_utf8_lossy(&out.stderr).contains("不能改"), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(count(&app_db(&dir), "SELECT count(*) FROM _collections WHERE definition <> '{}'"), 1);

    // A migration that changes a collection's table is refused, and the release with it.
    let before = both(&app, &dir);
    ok(&app, &builder(), "write_site_file", json!({"path": "_server/migrations/001-more.sql", "content": "ALTER TABLE notes ADD COLUMN more TEXT;", "note": "t"}));
    let e = err(&app, &builder(), "publish", json!({"note": "n"}));
    assert!(e.contains("改了集合的表 notes"), "{e}");
    assert_eq!(both(&app, &dir), before);
    assert_eq!(count(&app_db(&dir), "SELECT count(*) FROM pragma_table_info('notes') WHERE name = 'more'"), 0);
    let _ = std::fs::remove_dir_all(&dir);
}


#[test]
fn a_move_is_refused_with_the_list_when_a_unique_fields_live_values_repeat_and_nothing_changes() {
    let dir = dir();
    let (app, _) = site(&dir);
    let sys = app.system("site").unwrap();
    // Two live records with one title, as an import before the field was unique left them.
    app.conn().execute("INSERT INTO records(collection, published, slug) VALUES ('notes', '{\"title\":\"后台一\",\"stars\":1}', '重复的')", []).unwrap();
    let e = moved::move_in(&sys).unwrap_err();
    assert!(e.contains("唯一的字段里有重复的值") && e.contains("集合 notes 的 title") && e.contains("后台一"), "{e}");
    assert!(!moved::is_moved(&app.conn()).unwrap());
    assert_eq!(count(&app_db(&dir), "SELECT count(*) FROM sqlite_master WHERE name IN ('notes', '_collections', '_hc_changes', '_hc_releases')"), 0);
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM sqlite_master WHERE name = 'own_out'"), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_live_restore_whose_own_database_is_ahead_of_its_data_db_is_caught_up_and_published_again_without_a_start() {
    let dir = dir();
    // The backup of a moved site whose release stopped between the two commits: its data.db without the release,
    // its own database with the records and the release's line.
    let app = a_release_stopped(&dir, false);
    let mut archive = std::io::Cursor::new(Vec::new());
    cms_harness::backup::export_system(&app, &app.system("site").unwrap(), &mut archive).unwrap();
    systems::starting(&app);
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM releases WHERE note = '半路的发布'"), 1);
    archive.set_position(0);
    cms_harness::backup::restore_system_live(&app, "site", archive).unwrap();
    // No start: read at once, it is all live, once, on both sides.
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    assert!(here.iter().any(|l| l.contains("|'后台一'|3|")) && here.iter().any(|l| l.contains("'新的'")) && !here.iter().any(|l| l.contains("后台二")), "{here:?}");
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM records WHERE json_extract(published, '$.title') = '新的'"), 1);
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM releases WHERE note = '半路的发布'"), 1);
    assert_eq!(ok(&app, &reader(), "get_site_file", json!({"path": "index.html"}))["content"], "<h1>新的</h1>");
    assert_eq!(pending(&app), Vec::<String>::new());
    let _ = std::fs::remove_dir_all(&dir);
}

/// `move-content` run as a command beside a live server (another process on the same folder, as the commands may):
/// the server's next writes, a function run's at the writer and a visitor's, reach the system's database. Nothing
/// in the server remembers whether the content is moved: each write asks inside the transaction it commits in.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_command_moves_the_content_beside_a_live_server_and_the_servers_next_writes_reach_the_systems_database() {
    let dir = dir();
    let (app, member) = site(&dir);
    app.shield.set_config(cms_harness::shield::Config { mode: cms_harness::shield::Mode::Off, ..Default::default() });
    ok(&app, &builder(), "write_site_file", json!({"path": "_fn/one.js", "content": "export default function (req) { return db.create('notes', { title: req.query.n, stars: 1 }) }", "note": "t"}));
    publish_all(&app);
    let run = |n: &str| {
        // Learnt as a run that writes: it goes straight to the writer.
        app.site().fn_writes.lock().unwrap().insert("/_fn/one".to_string());
        app.site().fn_quick.lock().unwrap().insert("/_fn/one".to_string());
        at_once(&app, vec![format!("/_fn/one?n={n}")])
    };
    let (p, status, body) = run("之前").await.remove(0);
    assert_eq!(status.as_u16(), 200, "{p}: {body}");
    let out = move_command(&dir).output().unwrap();
    assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(moved::is_moved(&app.conn()).unwrap());
    let there = || -> Vec<String> { app_db(&dir).prepare("SELECT title FROM notes").unwrap().query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap() };
    // Each looked at before the next write, which would carry what an earlier one left behind.
    let (p, status, body) = run("之后").await.remove(0);
    assert_eq!(status.as_u16(), 200, "{p}: {body}");
    assert!(there().contains(&"之后".to_string()), "the run's record is not in the system's database: {:?}", there());
    access::submit(&app.conn(), "notes", &json!({"title": "访客的", "stars": 2}), &Submitter::Member(member)).unwrap();
    assert!(there().contains(&"访客的".to_string()) && there().contains(&"之前".to_string()), "{:?}", there());
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM own_out"), 0);
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A transaction on data.db begun before `move-content` and still open while it runs cannot write past the move,
/// whatever it was told inside about whether the content is moved:
/// - The server's writer begins every transaction with the file's write lock (`BEGIN IMMEDIATE`,
///   `Connection::wait_for_writers`), and the command takes that lock before it reads anything there
///   (`owncoll::moved::fill`). So the command waits for the transaction to end: one that is still open when the
///   command ends cannot happen. What it wrote is committed before the command reads, and is moved with the rest.
/// - A transaction that has only read (`BEGIN DEFERRED`) holds an older view of the file once the command has
///   committed: SQLite refuses its first write (`SQLITE_BUSY_SNAPSHOT`), and it is still told "not moved".
#[test]
fn a_transaction_open_before_the_command_moves_the_content_does_not_write_past_it() {
    let dir = dir();
    let (app, member) = site(&dir);
    let view = Connection::open(dir.join("systems/site/data.db")).unwrap();
    view.execute_batch("BEGIN DEFERRED").unwrap();
    assert!(!moved::is_moved(&view).unwrap());
    let writer = app.conn();
    let tx = writer.unchecked_transaction().unwrap();
    assert!(!moved::is_moved(&tx).unwrap());
    let mut command = move_command(&dir).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
    // Long enough for the command to try the move on a copy and come to data.db's write lock (it waits 5 s).
    std::thread::sleep(std::time::Duration::from_millis(1500));
    access::submit(&tx, "notes", &json!({"title": "事务里的", "stars": 3}), &Submitter::Member(member)).unwrap();
    assert!(!moved::is_moved(&tx).unwrap(), "the command moved the content under an open write transaction");
    assert!(command.try_wait().unwrap().is_none(), "the command ended while a write transaction it needs the lock of was open");
    tx.commit().unwrap();
    drop(writer);
    let out = command.wait_with_output().unwrap();
    assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(moved::is_moved(&app.conn()).unwrap());
    let there: Vec<String> = app_db(&dir).prepare("SELECT title FROM notes").unwrap().query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap();
    assert!(there.contains(&"事务里的".to_string()), "{there:?}");
    // The view still reads the file as it was, and cannot write there.
    assert!(!moved::is_moved(&view).unwrap());
    let refused = view.execute("INSERT INTO site_settings(key, value) VALUES ('after_the_move', 'x')", []);
    assert!(refused.as_ref().is_err_and(|e| e.to_string().contains("locked")), "{refused:?}");
    view.execute_batch("ROLLBACK").unwrap();
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM site_settings WHERE key = 'after_the_move'"), 0);
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    let _ = std::fs::remove_dir_all(&dir);
}

/// `cms-harness move-content site` as another process, the environment's variables of a server left out.
fn move_command(dir: &Path) -> std::process::Command {
    let mut c = std::process::Command::new(env!("CARGO_BIN_EXE_cms-harness"));
    c.args(["move-content", "site"]).env("HC_DATA", dir);
    for unset in ["HC_DB", "HC_ORIGIN", "HC_DATABASE_URL", "HC_ADMIN_PASSWORD", "HC_TLS", "HC_READERS", "HC_TEST_OWNCOLL_HOLD"] {
        c.env_remove(unset);
    }
    c
}

/// The command started on `site` and held, in a debug build, with every row read and written in the system's
/// database and nothing committed (`HC_TEST_OWNCOLL_HOLD`); `let_go` lets it finish.
fn held_move(dir: &Path) -> (std::process::Child, PathBuf) {
    held(&mut move_command(dir), dir)
}

/// `command` (a move or a move back) started and held as `held_move` holds the move.
fn held(command: &mut std::process::Command, dir: &Path) -> (std::process::Child, PathBuf) {
    let hold = dir.join("hold");
    std::fs::write(&hold, b"").unwrap();
    let mut child = command.env("HC_TEST_OWNCOLL_HOLD", &hold).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
    let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !hold.with_extension("reached").exists() {
        assert!(std::time::Instant::now() < until && child.try_wait().unwrap().is_none(), "the move did not reach the hold");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    (child, hold)
}

fn let_go((child, hold): (std::process::Child, PathBuf)) {
    std::fs::remove_file(&hold).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
}

/// The move and the move back wait a limited time for the write lock of the system's database (`LONG`, here 0.3 s by
/// `HC_TEST_OWNCOLL_LONG_MS`), and once they hold it their work has no time limit: refused the lock, each says so
/// and moves nothing; held past that time with the lock, each still finishes.
#[test]
fn the_move_and_the_move_back_wait_a_limited_time_for_the_lock_and_none_once_they_hold_it() {
    let dir = dir();
    let (app, _) = site(&dir);
    for back in [false, true] {
        let command = || {
            let mut command = move_command(&dir);
            command.env("HC_TEST_OWNCOLL_LONG_MS", "300");
            if back {
                command.arg("--back");
            }
            command
        };
        let other = app_db(&dir);
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        let out = command().output().unwrap();
        other.execute_batch("ROLLBACK").unwrap();
        let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        let what = if back { "搬回" } else { "搬" };
        assert!(!out.status.success(), "{said}");
        assert!(said.contains(&format!("一直被别的程序占着写，{what}内容等它的写锁等了 0.3 秒也没等到：什么都没有动，稍后再{what}。")), "{said}");
        assert_eq!(moved::is_moved(&app.conn()).unwrap(), back);
        let held = held(&mut command(), &dir);
        // Its deadline for the lock was set before it took it, so it is past by now.
        std::thread::sleep(std::time::Duration::from_millis(500));
        let_go(held);
        assert_eq!(moved::is_moved(&app.conn()).unwrap(), !back);
    }
    assert_eq!(count(&app_db(&dir), "SELECT count(*) FROM sqlite_master WHERE name IN ('notes', '_collections', '_hc_changes')"), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

/// What another program wrote there and data.db has not copied yet: the move back's rehearsal copies it in, on its
/// copy of data.db, as the move back does (the search index's triggers run there too), and goes through.
#[test]
fn a_move_back_copies_in_what_another_program_wrote_there_in_its_rehearsal_too() {
    let dir = dir();
    let (app, _) = site(&dir);
    let sys = app.system("site").unwrap();
    moved::move_in(&sys).unwrap();
    let one = id_of(&app, "后台一");
    app_db(&dir).execute("UPDATE notes SET title = '外面改的' WHERE id = ?1", [one]).unwrap();
    app_db(&dir).execute_batch("INSERT INTO notes(title, stars) VALUES ('外面加的', 2)").unwrap();
    moved::move_out(&sys).unwrap();
    let titles: Vec<String> = app.conn().prepare("SELECT json_extract(published, '$.title') FROM records WHERE collection = 'notes' ORDER BY id").unwrap().query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap();
    assert!(titles.contains(&"外面改的".to_string()) && titles.contains(&"外面加的".to_string()), "{titles:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A move back stopped between its two commits (`HC_TEST_OWNCOLL_CRASH=back`) after it wrote a record there: data.db
/// has the content, the system's database its tables as they were before the move back (its log too). Nothing
/// changed there since, so the next move takes them away and moves again.
#[test]
fn a_move_back_stopped_between_its_two_commits_leaves_tables_the_next_move_takes_away() {
    let dir = dir();
    let (app, _) = site(&dir);
    let sys = app.system("site").unwrap();
    moved::move_in(&sys).unwrap();
    // A change data.db has not written there (a program that did not push): the move back writes it there first.
    let one: i64 = app.conn().query_row("SELECT id FROM records WHERE slug = '后台一'", [], |r| r.get(0)).unwrap();
    app.conn().execute("UPDATE records SET published = json_set(published, '$.stars', 7) WHERE id = ?1", [one]).unwrap();
    let out = move_command(&dir).arg("--back").env("HC_TEST_OWNCOLL_CRASH", "back").output().unwrap();
    assert!(!out.status.success(), "the move back was to stop: {}", String::from_utf8_lossy(&out.stdout));
    assert!(!moved::is_moved(&app.conn()).unwrap());
    assert_eq!(count(&app_db(&dir), "SELECT count(*) FROM sqlite_master WHERE name IN ('notes', '_collections', '_hc_changes')"), 3);
    moved::move_in(&sys).unwrap();
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    assert!(here.iter().any(|l| l.starts_with(&format!("{one}|'后台一'|7|"))), "{here:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A visitor's write through the server while the command moves the content: it waits for the move and is then on
/// both sides, or is refused busy and on neither. Never in data.db alone.
#[test]
fn a_write_the_server_makes_during_the_move_waits_for_it_and_is_then_on_both_sides() {
    let dir = dir();
    let (app, member) = site(&dir);
    let held = held_move(&dir);
    let writer = {
        let app = app.clone();
        std::thread::spawn(move || access::submit(&app.conn(), "notes", &json!({"title": "搬的时候", "stars": 3}), &Submitter::Member(member)).map(|_| ()).map_err(|e| format!("{e:?}")))
    };
    std::thread::sleep(std::time::Duration::from_millis(300));
    let went_through_during_the_move = writer.is_finished();
    let_go(held);
    let wrote = writer.join().unwrap();
    assert!(moved::is_moved(&app.conn()).unwrap());
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there, "a write during the move is in data.db alone");
    let kept = here.iter().any(|l| l.contains("'搬的时候'"));
    assert_eq!(kept, wrote.is_ok(), "{wrote:?}: {here:?}");
    assert!(!went_through_during_the_move, "the server committed a write while the move held data.db");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A visitor's write while the command moves the content for longer than a write waits for the file (5 s): refused
/// in plain words, as unavailable, and on neither side; sent again after the move, it is kept on both.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_write_during_a_move_longer_than_its_wait_is_refused_in_plain_words_and_kept_when_sent_again() {
    let dir = dir();
    let (app, _) = site(&dir);
    ok(&app, &builder(), "create_collection", json!({"name": "visits", "title": "来访", "read": "public", "create": "public", "note": "x",
        "fields": [{"name": "name", "title": "名字", "type": "text"}]}));
    publish_all(&app);
    let held = held_move(&dir);
    let started = std::time::Instant::now();
    let (status, body) = post_json(&app, "/api/v1/content/visits", None, json!({"name": "搬的时候"})).await;
    let waited = started.elapsed();
    let_go(held);
    assert_eq!(status.as_u16(), 503, "{body}");
    assert!(body.to_string().contains(cms_harness::db::BUSY), "{body}");
    assert!(waited >= std::time::Duration::from_secs(4), "refused after {waited:?}, before its wait");
    let visits = |c: &Connection| count(c, "SELECT count(*) FROM visits");
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM records WHERE collection = 'visits'"), 0);
    assert_eq!(visits(&app_db(&dir)), 0);
    let (status, body) = post_json(&app, "/api/v1/content/visits", None, json!({"name": "搬完以后"})).await;
    assert_eq!(status.as_u16(), 201, "{body}");
    assert_eq!(visits(&app_db(&dir)), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A release that starts while the command moves the content waits for it, and asks whether the content is moved
/// once it holds the write lock: its line is in the system's database, for a start to publish it again after a stop
/// between its two commits.
#[test]
fn a_release_during_the_move_asks_after_it_and_leaves_its_line_there() {
    let dir = dir();
    let (app, _) = site(&dir);
    let one: i64 = app.conn().query_row("SELECT id FROM records WHERE slug = '后台一'", [], |r| r.get(0)).unwrap();
    ok(&app, &builder(), "update_record", json!({"id": one, "data": {"stars": 2}, "note": "x"}));
    let held = held_move(&dir);
    let release = {
        let app = app.clone();
        std::thread::spawn(move || cms_harness::tools::call(&app, &builder(), "publish", json!({"note": "搬的时候发布"})))
    };
    std::thread::sleep(std::time::Duration::from_millis(300));
    let_go(held);
    release.join().unwrap().unwrap();
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    assert!(here.iter().any(|l| l.starts_with(&format!("{one}|'后台一'|2|"))), "{here:?}");
    assert_eq!(count(&app_db(&dir), "SELECT count(*) FROM _hc_releases WHERE note = '搬的时候发布'"), 1, "the release took the content for not moved");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A new draft on a moved system keeps its id from the system's database: another program's next row there takes
/// another, the catch-up makes it a record of its own, and publishing the draft leaves it as it is. A row given a
/// draft's id by hand is held back instead, and the draft is not published over it.
#[test]
fn a_new_draft_on_a_moved_system_keeps_its_id_from_another_programs_next_row() {
    let dir = dir();
    let (app, _) = site(&dir);
    let sys = app.system("site").unwrap();
    moved::move_in(&sys).unwrap();
    let draft = ok(&app, &builder(), "create_record", json!({"collection": "notes", "data": {"title": "草稿", "stars": 1}, "note": "x"}))["id"].as_i64().unwrap();
    let outside: i64 = app_db(&dir).query_row("INSERT INTO notes(title, stars) VALUES ('外面的', 2) RETURNING id", [], |r| r.get(0)).unwrap();
    assert_ne!(outside, draft, "another program's row took the draft's id");
    moved::catch_up(&sys).unwrap();
    publish_all(&app);
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    assert!(here.iter().any(|l| l.starts_with(&format!("{outside}|'外面的'|"))) && here.iter().any(|l| l.starts_with(&format!("{draft}|'草稿'|"))), "{here:?}");

    // Another program that gives its row a draft's id itself: the row is held and shown, never made one record with
    // the draft, and the draft's release is refused, changing nothing, until that row has another id there.
    let second = ok(&app, &builder(), "create_record", json!({"collection": "notes", "data": {"title": "第二稿", "stars": 1}, "note": "x"}))["id"].as_i64().unwrap();
    app_db(&dir).execute("INSERT INTO notes(id, title, stars) VALUES (?1, '外面同号', 3)", [second]).unwrap();
    moved::catch_up(&sys).unwrap();
    let held = moved::held(&app.conn()).unwrap().0;
    assert!(held.len() == 1 && held[0]["id"] == second && held[0]["why"].as_str().unwrap().contains("草稿"), "{held:?}");
    let titles = |id: i64| -> (Option<String>, Option<String>) {
        app.conn().query_row("SELECT json_extract(published, '$.title'), json_extract(draft, '$.title') FROM records WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?))).unwrap()
    };
    assert_eq!(titles(second), (None, Some("第二稿".to_string())));
    let before = both(&app, &dir);
    assert!(cms_harness::tools::call(&app, &builder(), "publish", json!({"note": "同号"})).is_err());
    assert_eq!(both(&app, &dir), before);
    assert_eq!(titles(second), (None, Some("第二稿".to_string())));
    app_db(&dir).execute("UPDATE notes SET id = id + 1000 WHERE id = ?1", [second]).unwrap();
    moved::catch_up(&sys).unwrap();
    assert!(moved::held(&app.conn()).unwrap().0.is_empty());
    publish_all(&app);
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    assert!(here.iter().any(|l| l.starts_with(&format!("{second}|'第二稿'|"))) && here.iter().any(|l| l.starts_with(&format!("{}|'外面同号'|", second + 1000))), "{here:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A member's save that changes nothing moves `updated_at` alone: it reaches the system's database as any change
/// does, so the two read back equal and the move back goes through.
#[test]
fn an_update_that_changes_nothing_moves_updated_at_on_both_sides_and_the_move_back_goes_through() {
    let dir = dir();
    let (app, member) = site(&dir);
    let sys = app.system("site").unwrap();
    app.conn().execute("UPDATE records SET updated_at = '2020-01-01 00:00:00' WHERE collection = 'notes'", []).unwrap();
    moved::move_in(&sys).unwrap();
    let mine: i64 = app.conn().query_row("SELECT id FROM records WHERE json_extract(published, '$.title') = '会员的'", [], |r| r.get(0)).unwrap();
    access::update(&app.conn(), "notes", mine, &json!({"title": "会员的"}), &Submitter::Member(member), None).unwrap();
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    assert!(here.iter().any(|l| l.starts_with(&format!("{mine}|")) && !l.contains("2020-01-01")), "the save did not move updated_at: {here:?}");
    moved::move_out(&sys).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// A system not moved whose own database has a table called `_collections` (its own, or what a move that stopped
/// half-way left) is a system not moved: data.db says so. Its migrations change the tables it lists, and the AI is
/// shown that table and the others as the system's own, with no word about collections.
#[test]
fn a_system_not_moved_with_its_own_collections_table_is_not_taken_for_moved() {
    let dir = dir();
    let (app, _) = site(&dir);
    let migration = |name: &str, sql: &str| {
        ok(&app, &builder(), "write_site_file", json!({"path": format!("_server/migrations/{name}.sql"), "content": sql, "note": "t"}));
        publish_all(&app);
    };
    migration("001-own", "CREATE TABLE _collections(name TEXT PRIMARY KEY, definition TEXT); INSERT INTO _collections VALUES ('things', '{}'); CREATE TABLE things(n INTEGER);");
    migration("002-more", "ALTER TABLE things ADD COLUMN m TEXT;");
    assert_eq!(count(&app_db(&dir), "SELECT count(*) FROM pragma_table_info('things') WHERE name = 'm'"), 1);
    let d = ok(&app, &reader(), "app_data", json!({}));
    let tables: Vec<&str> = d["tables"].as_array().into_iter().flatten().filter_map(|t| t["table"].as_str()).collect();
    assert!(tables.contains(&"_collections") && tables.contains(&"things"), "{d}");
    assert!(d.get("collections").is_none() && d.get("collections_note").is_none(), "{d}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Rows another program takes away with `REPLACE` through the unique title (`INSERT OR REPLACE`, `REPLACE INTO`,
/// `UPDATE OR REPLACE`), for which SQLite fires no delete trigger: after the catch-up each is gone here too.
#[test]
fn rows_another_program_replaces_through_a_unique_field_are_gone_here_too() {
    let dir = dir();
    let (app, _) = site(&dir);
    let sys = app.system("site").unwrap();
    moved::move_in(&sys).unwrap();
    let c = app_db(&dir);
    c.execute("INSERT INTO notes(title, stars) VALUES ('丙', 1), ('丁', 1)", []).unwrap();
    moved::catch_up(&sys).unwrap();
    assert_eq!(both(&app, &dir).0.len(), 5);
    c.execute("INSERT OR REPLACE INTO notes(title, stars) VALUES ('后台一', 7)", []).unwrap();
    c.execute("REPLACE INTO notes(title, stars) VALUES ('后台二', 8)", []).unwrap();
    c.execute("UPDATE OR REPLACE notes SET title = '丙' WHERE title = '丁'", []).unwrap();
    moved::catch_up(&sys).unwrap();
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there, "a row taken away by REPLACE is still live here");
    assert_eq!(here.len(), 4, "{here:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Another program changes a record there, then holds the system's write lock for 3 s: a visitor's page and a draft
/// saved in the back office each answer meanwhile without waiting for that lock (the catch-up waits for it in the
/// background, briefly, and tries again), and the change is live shortly after the lock is let go.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_write_lock_another_program_holds_there_stalls_no_read_or_write_here() {
    let dir = dir();
    let (app, _) = site(&dir);
    ok(&app, &builder(), "write_site_file", json!({"path": "index.html", "content": "{% for n in collection('notes') %}{{ n.title }};{% endfor %}", "note": "x"}));
    publish_all(&app);
    moved::move_in(&app.system("site").unwrap()).unwrap();
    let one: i64 = app.conn().query_row("SELECT id FROM records WHERE slug = '后台一'", [], |r| r.get(0)).unwrap();
    let held = std::time::Duration::from_secs(3);
    let holder = std::thread::spawn({
        let dir = dir.clone();
        move || {
            let c = app_db(&dir);
            c.execute_batch("UPDATE notes SET title = '外面改的' WHERE title = '后台二'; BEGIN IMMEDIATE;").unwrap();
            std::thread::sleep(held);
            c.execute_batch("COMMIT").unwrap();
        }
    });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let (started, mut slowest, mut stars) = (std::time::Instant::now(), std::time::Duration::ZERO, 0);
    while started.elapsed() < std::time::Duration::from_secs(2) {
        let t = std::time::Instant::now();
        let page = get_text(&app, "/").await;
        assert!(page.contains("后台一;"), "{page}");
        slowest = slowest.max(t.elapsed());
        stars += 1;
        let t = std::time::Instant::now();
        ok(&app, &builder(), "update_record", json!({"id": one, "data": {"stars": stars}, "note": "x"}));
        slowest = slowest.max(t.elapsed());
        tokio::time::sleep(cms_harness::cache::FRESH).await;
    }
    assert!(slowest < std::time::Duration::from_millis(500), "a read or a draft waited {slowest:?} for the lock another program holds");
    holder.join().unwrap();
    let page = page_soon(&app, "外面改的;").await;
    assert!(page.contains("外面改的;") && !page.contains("后台二;"), "not live shortly after the lock was let go: {page}");
    let (here, there) = alike_soon(&app, &dir).await;
    assert_eq!(here, there);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Rows another program writes there go live as a function's write of them would. Rich text with a script and an
/// event attribute goes live cleaned, and the cleaned row is written back there: the page serves neither, and the two
/// sides read alike. Rows a function's write could not be (a value outside a field's options, a required field empty,
/// a relation to no live record, an id past what a script holds, the id of another collection's record here) are held
/// back from the site and listed on the publish page, while one naming a record written there after it goes live;
/// the id past the top does not end new records; each goes live once it is put right there, and the move back waits
/// until none is held, then goes through.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rows_another_program_writes_go_live_as_a_function_could_write_them_or_are_held_back_and_shown() {
    let dir = dir();
    let (app, _) = site(&dir);
    ok(&app, &builder(), "create_collection", json!({"name": "posts", "title": "文章", "read": "public", "note": "x", "fields": [
        {"name": "name", "title": "名字", "type": "text", "required": true}, {"name": "body", "title": "正文", "type": "richtext"},
        {"name": "kind", "title": "类别", "type": "select", "options": ["甲", "乙"]}, {"name": "about", "title": "关于", "type": "relation", "target": "notes"}]}));
    ok(&app, &builder(), "write_site_file", json!({"path": "index.html", "content": "{% for p in collection('posts') %}{{ p.body }};{% endfor %}", "note": "x"}));
    publish_all(&app);
    let sys = app.system("site").unwrap();
    moved::move_in(&sys).unwrap();
    let c = app_db(&dir);
    let insert = |sql: &str| -> i64 { c.query_row(&format!("{sql} RETURNING id"), [], |r| r.get(0)).unwrap() };
    let fine = insert("INSERT INTO posts(name, body, kind) VALUES ('好的', '<p>正文</p>', '甲')");
    let script = insert("INSERT INTO posts(name, body) VALUES ('脚本', '<p onclick=\"alert(2)\">hi</p><script>alert(1)</script>')");
    let option = insert("INSERT INTO posts(name, kind) VALUES ('选项', '丙')");
    let required = insert("INSERT INTO posts(body) VALUES ('<p>没有名字</p>')");
    let dangling = insert("INSERT INTO posts(name, about) VALUES ('悬空', 999999)");
    // One naming a note written there after it: live with it, in the same catch-up.
    let later = insert("INSERT INTO posts(name, about) VALUES ('后来的', 900)");
    c.execute("INSERT INTO notes(id, title, stars) VALUES (900, '后来', 1)", []).unwrap();
    // Last: past it, SQLite gives the table no next id of its own.
    let huge = insert("INSERT INTO posts(id, name) VALUES (9223372036854775807, '太大')");
    // One with the id of a note here, written there with a change to that note: both are looked at.
    let one: i64 = app.conn().query_row("SELECT id FROM records WHERE slug = '后台一'", [], |r| r.get(0)).unwrap();
    c.execute("UPDATE notes SET stars = 9 WHERE id = ?1", [one]).unwrap();
    let twin = insert(&format!("INSERT INTO posts(id, name) VALUES ({one}, '同号')"));
    moved::catch_up(&sys).unwrap();
    let live = |id: i64| count(&app.conn(), &format!("SELECT count(*) FROM records WHERE id = {id} AND published IS NOT NULL")) == 1;
    let held = || -> Vec<i64> { moved::held(&app.conn()).unwrap().0.iter().map(|h| h["id"].as_i64().unwrap()).collect() };
    let page = get_text(&app, "/").await;
    assert!(page.contains("<p>hi</p>;") && !page.contains("<script") && !page.contains("onclick"), "{page}");
    let body = |id: i64| -> (String, String) {
        let here: String = app.conn().query_row("SELECT json_extract(published, '$.body') FROM records WHERE id = ?1", [id], |r| r.get(0)).unwrap();
        (here, c.query_row("SELECT body FROM posts WHERE id = ?1", [id], |r| r.get(0)).unwrap())
    };
    assert_eq!(body(script), ("<p>hi</p>".to_string(), "<p>hi</p>".to_string()), "the cleaned row is not what both have");
    assert!(live(fine) && live(script) && live(later) && live(900));
    for id in [option, required, dangling, huge] {
        assert!(!live(id) && held().contains(&id), "{id}: {:?}", held());
    }
    assert!(held().contains(&twin), "{:?}", held());
    let nine = format!("SELECT count(*) FROM records WHERE id = {one} AND collection = 'notes' AND json_extract(published, '$.stars') = 9");
    assert_eq!(count(&app.conn(), &nine), 1);
    let s = admin_session(&app, "builder").await;
    let (_, _, page) = get_with(&app, "/admin/publish", Some(&s.0)).await;
    assert!(page.contains("没有放到网站上的记录") && page.contains("“name”是必填的") && page.contains(&format!("<code>{required}</code>")), "{page}");
    let next = ok(&app, &builder(), "create_record", json!({"collection": "posts", "data": {"name": "后台的"}, "note": "x"}))["id"].as_i64().unwrap();
    assert!(next < moved::TOP_ID, "{next}");
    publish_all(&app);
    assert!(live(next));

    c.execute("UPDATE posts SET kind = '乙' WHERE id = ?1", [option]).unwrap();
    c.execute("DELETE FROM posts WHERE id = ?1", [huge]).unwrap();
    c.execute("DELETE FROM posts WHERE id = ?1", [twin]).unwrap();
    moved::catch_up(&sys).unwrap();
    assert!(live(option));
    assert_eq!(count(&app.conn(), &nine), 1, "the row of posts gone there took note {one} off the site");
    assert_eq!(held(), [required, dangling]);
    let e = moved::move_out(&sys).unwrap_err();
    assert!(e.contains("没有放到网站上"), "{e}");
    c.execute("UPDATE posts SET name = '有名字了' WHERE id = ?1", [required]).unwrap();
    c.execute("UPDATE posts SET about = NULL WHERE id = ?1", [dangling]).unwrap();
    moved::catch_up(&sys).unwrap();
    assert!(held().is_empty() && live(required) && live(dangling), "{:?}", held());
    moved::move_out(&sys).unwrap();
    let page = get_text(&app, "/").await;
    assert!(page.contains("<p>hi</p>;") && !page.contains("<script"), "{page}");
    let _ = std::fs::remove_dir_all(&dir);
}

fn held_ids(app: &Shared) -> Vec<i64> {
    moved::held(&app.conn()).unwrap().0.iter().map(|h| h["id"].as_i64().unwrap()).collect()
}

fn id_of(app: &Shared, title: &str) -> i64 {
    app.conn().query_row("SELECT id FROM records WHERE json_extract(coalesce(published, draft), '$.title') = ?1", [title], |r| r.get(0)).unwrap()
}

/// A new row another program writes there that is held keeps its id: the next live record made here (a member's form)
/// takes another, and the row there is left as it was, still held.
#[test]
fn a_new_row_held_there_keeps_its_id_from_the_next_live_record_made_here() {
    let dir = dir();
    let (app, member) = site(&dir);
    let sys = app.system("site").unwrap();
    moved::move_in(&sys).unwrap();
    let c = app_db(&dir);
    let outside: i64 = c.query_row("INSERT INTO notes(title, tags) VALUES ('外面的', '[\"丙\"]') RETURNING id", [], |r| r.get(0)).unwrap();
    moved::catch_up(&sys).unwrap();
    assert_eq!(held_ids(&app), [outside]);
    let mine = access::submit(&app.conn(), "notes", &json!({"title": "会员新的", "stars": 1}), &Submitter::Member(member)).unwrap();
    assert_ne!(mine, outside, "the member's record took the held row's id");
    assert_eq!(c.query_row("SELECT title FROM notes WHERE id = ?1", [outside], |r| r.get::<_, String>(0)).unwrap(), "外面的");
    assert_eq!(held_ids(&app), [outside]);
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there.into_iter().filter(|l| !l.starts_with(&format!("{outside}|"))).collect::<Vec<_>>());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A write here to a record whose row there is held (another program made it what cannot go live) is refused, saying
/// why and how it gets out, and changes neither side; once the row is put right there, it is live and the write goes
/// through.
#[test]
fn a_write_here_to_a_record_whose_row_there_is_held_is_refused_and_says_why() {
    let dir = dir();
    let (app, member) = site(&dir);
    let sys = app.system("site").unwrap();
    moved::move_in(&sys).unwrap();
    let mine = id_of(&app, "会员的");
    let c = app_db(&dir);
    c.execute("UPDATE notes SET tags = '[\"丙\"]', stars = 1 WHERE id = ?1", [mine]).unwrap();
    moved::catch_up(&sys).unwrap();
    let held = moved::held(&app.conn()).unwrap().0;
    assert_eq!(held_ids(&app), [mine]);
    let before = both(&app, &dir);
    let e = access::update(&app.conn(), "notes", mine, &json!({"stars": 2}), &Submitter::Member(member), None).unwrap_err();
    assert_eq!(e.0, Refusal::Conflict, "{}", e.1);
    assert!(e.1.contains(held[0]["why"].as_str().unwrap()) && e.1.contains("改好"), "{}", e.1);
    assert_eq!(both(&app, &dir), before);
    assert_eq!(count(&c, &format!("SELECT count(*) FROM notes WHERE id = {mine} AND stars = 1 AND tags = '[\"丙\"]'")), 1);
    assert_eq!(held_ids(&app), [mine]);
    c.execute("UPDATE notes SET tags = '[\"乙\"]' WHERE id = ?1", [mine]).unwrap();
    moved::catch_up(&sys).unwrap();
    assert!(held_ids(&app).is_empty());
    access::update(&app.conn(), "notes", mine, &json!({"stars": 2}), &Submitter::Member(member), None).unwrap();
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    assert!(here.iter().any(|l| l.starts_with(&format!("{mine}|'会员的'|2|"))), "{here:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A row another program adds without a field that has a default goes live with the default, written back there; a
/// record whose field with a default, or whose time, is set to NULL there reads the same on both sides; the move back
/// goes through.
#[test]
fn rows_another_program_writes_without_a_default_or_a_time_read_alike_on_both_sides() {
    let dir = dir();
    let app = older(&dir);
    ok(&app, &builder(), "create_collection", json!({"name": "posts", "title": "文章", "read": "public", "note": "x", "fields": [{"name": "name", "title": "名字", "type": "text"}]}));
    for name in ["旧一", "旧二"] {
        ok(&app, &builder(), "create_record", json!({"collection": "posts", "data": {"name": name}, "note": "x"}));
    }
    publish_all(&app);
    // A field with a default added after: its release writes the default into the old records' live copies.
    ok(&app, &builder(), "update_collection", json!({"name": "posts", "note": "x", "add_fields": [{"name": "rank", "title": "排序", "type": "number", "default": 3}]}));
    publish_all(&app);
    let named = |name: &str| -> i64 { app.conn().query_row("SELECT id FROM records WHERE json_extract(published, '$.name') = ?1", [name], |r| r.get(0)).unwrap() };
    let (one, two) = (named("旧一"), named("旧二"));
    let sys = app.system("site").unwrap();
    moved::move_in(&sys).unwrap();
    let c = app_db(&dir);
    let new: i64 = c.query_row("INSERT INTO posts(name) VALUES ('外面的') RETURNING id", [], |r| r.get(0)).unwrap();
    c.execute("UPDATE posts SET rank = NULL WHERE id = ?1", [one]).unwrap();
    c.execute("UPDATE posts SET _updated_at = NULL WHERE id = ?1", [two]).unwrap();
    moved::catch_up(&sys).unwrap();
    let rank = |id: i64| -> Option<f64> { c.query_row("SELECT rank FROM posts WHERE id = ?1", [id], |r| r.get(0)).unwrap() };
    assert_eq!((rank(new), rank(one)), (Some(3.0), None));
    let here: Option<String> = app.conn().query_row("SELECT updated_at FROM records WHERE id = ?1", [two], |r| r.get(0)).unwrap();
    let there: Option<String> = c.query_row("SELECT _updated_at FROM posts WHERE id = ?1", [two], |r| r.get(0)).unwrap();
    assert!(here.is_some() && here == there, "{here:?} {there:?}");
    moved::move_out(&sys).unwrap();
    let (rank_here, rank_new): (Option<f64>, Option<f64>) = app
        .conn()
        .query_row("SELECT json_extract(published, '$.rank'), (SELECT json_extract(published, '$.rank') FROM records WHERE id = ?2) FROM records WHERE id = ?1", [one, new], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap();
    assert_eq!((rank_here, rank_new), (None, Some(3.0)));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A record put back from a version older than a field with a default has no key of it in its live copy (a restore
/// fills no default) and reads the default. Set to NULL there, it reads NULL here too, and the move back goes
/// through.
#[test]
fn a_record_restored_from_before_a_field_with_a_default_reads_alike_once_that_field_is_null_there() {
    let dir = dir();
    let app = older(&dir);
    ok(&app, &builder(), "create_collection", json!({"name": "posts", "title": "文章", "read": "public", "note": "x", "fields": [{"name": "name", "title": "名字", "type": "text"}]}));
    let old = ok(&app, &builder(), "create_record", json!({"collection": "posts", "data": {"name": "旧"}, "note": "x"}))["id"].as_i64().unwrap();
    publish_all(&app);
    let first = ok(&app, &builder(), "list_versions", json!({"target": format!("record:{old}")})).as_array().unwrap().last().unwrap()["id"].clone();
    ok(&app, &builder(), "update_collection", json!({"name": "posts", "note": "x", "add_fields": [{"name": "rank", "title": "排序", "type": "number", "default": 3}]}));
    publish_all(&app);
    ok(&app, &builder(), "restore_version", json!({"target": format!("record:{old}"), "version_id": first, "note": "恢复"}));
    publish_all(&app);
    let keyed: bool = app.conn().query_row("SELECT json_type(published, '$.rank') IS NOT NULL FROM records WHERE id = ?1", [old], |r| r.get(0)).unwrap();
    assert!(!keyed, "the restored live copy holds no rank");
    let sys = app.system("site").unwrap();
    moved::move_in(&sys).unwrap();
    app_db(&dir).execute("UPDATE posts SET rank = NULL WHERE id = ?1", [old]).unwrap();
    moved::catch_up(&sys).unwrap();
    moved::move_out(&sys).unwrap();
    let rank: Option<f64> = app.conn().query_row("SELECT json_extract(published, '$.rank') FROM records WHERE id = ?1", [old], |r| r.get(0)).unwrap();
    assert_eq!(rank, None);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The child of `a_release_stopped_between_its_two_commits_keeps_its_pictures_at_start`.
#[test]
#[ignore]
fn child_publishes_a_picture() {
    let Ok(dir) = std::env::var("HC_TEST_OWNCOLL_DIR") else { return };
    let app = open(Path::new(&dir));
    let id: i64 = app.conn().query_row("SELECT id FROM records WHERE collection = 'posts'", [], |r| r.get(0)).unwrap();
    ok(&app, &builder(), "update_record", json!({"id": id, "data": {"body": "<p>新的</p><img src=\"/uploads/a.png\">"}, "note": "x"}));
    let _ = cms_harness::tools::call(&app, &builder(), "publish", json!({"note": "带图的发布"}));
    unreachable!("stopped between the two commits");
}

/// A release stopped between its two commits and not published again at start (its line is another environment's):
/// its rows are copied in as the release wrote them, the admin's picture in rich text kept, not cleaned as another
/// program's.
#[test]
fn a_release_stopped_between_its_two_commits_keeps_its_pictures_at_start() {
    let dir = dir();
    {
        let app = older(&dir);
        ok(&app, &builder(), "create_collection", json!({"name": "posts", "title": "文章", "read": "public", "note": "x", "fields": [{"name": "body", "title": "正文", "type": "richtext"}]}));
        ok(&app, &builder(), "create_record", json!({"collection": "posts", "data": {"body": "<p>旧的</p>"}, "note": "x"}));
        publish_all(&app);
        moved::move_in(&app.system("site").unwrap()).unwrap();
    }
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child_publishes_a_picture", "--ignored", "--nocapture", "--test-threads=1"])
        .env("HC_TEST_OWNCOLL_DIR", &dir)
        .env("HC_TEST_OWNCOLL_CRASH", "between")
        .output()
        .unwrap();
    assert!(!out.status.success() && !String::from_utf8_lossy(&out.stderr).contains("unreachable"), "{}", String::from_utf8_lossy(&out.stderr));
    app_db(&dir).execute("UPDATE _hc_releases SET harness = 'another'", []).unwrap();
    let app = open(&dir);
    systems::starting(&app);
    let here: String = app.conn().query_row("SELECT json_extract(published, '$.body') FROM records WHERE collection = 'posts'", [], |r| r.get(0)).unwrap();
    let there: String = app_db(&dir).query_row("SELECT body FROM posts", [], |r| r.get(0)).unwrap();
    assert!(here.contains("新的") && here.contains("<img") && here == there, "{here} / {there}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A live record with a pending draft, deleted there and added there again under its own id: held, saying it is the
/// same record coming back and that dropping the draft lets it in; once the draft is dropped, it is live again.
#[test]
fn a_record_with_a_draft_deleted_there_and_added_again_is_held_with_the_way_out() {
    let dir = dir();
    let (app, _) = site(&dir);
    let sys = app.system("site").unwrap();
    moved::move_in(&sys).unwrap();
    let one = id_of(&app, "后台一");
    ok(&app, &builder(), "update_record", json!({"id": one, "data": {"stars": 1}, "note": "x"}));
    let c = app_db(&dir);
    c.execute("DELETE FROM notes WHERE id = ?1", [one]).unwrap();
    moved::catch_up(&sys).unwrap();
    c.execute("INSERT INTO notes(id, title, stars) VALUES (?1, '后台一', 7)", [one]).unwrap();
    moved::catch_up(&sys).unwrap();
    let held = moved::held(&app.conn()).unwrap().0;
    assert!(held.len() == 1 && held[0]["why"].as_str().unwrap().contains("草稿") && !held[0]["why"].as_str().unwrap().contains("换个编号"), "{held:?}");
    ok(&app, &builder(), "discard_draft", json!({"target": format!("record:{one}")}));
    moved::catch_up(&sys).unwrap();
    assert!(held_ids(&app).is_empty());
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    assert!(here.iter().any(|l| l.starts_with(&format!("{one}|'后台一'|7|"))), "{here:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A new draft, a release and a visitor's save while another program holds the write lock there are refused in words
/// of their own, not a run's.
#[test]
fn a_new_draft_while_another_program_holds_the_lock_there_is_refused_in_its_own_words() {
    let dir = dir();
    let (app, member) = site(&dir);
    moved::move_in(&app.system("site").unwrap()).unwrap();
    let c = app_db(&dir);
    c.execute_batch("BEGIN IMMEDIATE").unwrap();
    let e = cms_harness::tools::call(&app, &builder(), "create_record", json!({"collection": "notes", "data": {"title": "等锁"}, "note": "x"})).unwrap_err();
    assert!(!e.contains("这次运行") && e.contains("没有建"), "{e}");
    // A release and a visitor's save, the same: words of their own, a visitor answered 503.
    c.execute_batch("ROLLBACK").unwrap();
    ok(&app, &builder(), "create_record", json!({"collection": "notes", "data": {"title": "等锁"}, "note": "x"}));
    c.execute_batch("BEGIN IMMEDIATE").unwrap();
    let e = cms_harness::tools::call(&app, &builder(), "publish", json!({"note": "x"})).unwrap_err();
    assert!(!e.contains("这次运行") && e.contains(cms_harness::db::BUSY), "{e}");
    let one = id_of(&app, "会员的");
    let (refusal, e) = access::update(&app.conn(), "notes", one, &json!({"stars": 1}), &Submitter::Member(member), None).unwrap_err();
    assert!(matches!(refusal, Refusal::Broken) && e.starts_with(cms_harness::db::BUSY), "{e}");
    c.execute_batch("ROLLBACK").unwrap();
    publish_all(&app);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A write here looks again only at the held rows the log names; the rest wait for the next catch-up (a start, the
/// background one): a row held for a relation to a record that is a draft here stays held as that record is published,
/// and goes live at the catch-up.
#[test]
fn a_write_here_looks_again_only_at_held_rows_the_log_names() {
    let dir = dir();
    let (app, _) = site(&dir);
    ok(&app, &builder(), "create_collection", json!({"name": "posts", "title": "文章", "read": "public", "note": "x", "fields": [
        {"name": "name", "title": "名字", "type": "text"}, {"name": "about", "title": "关于", "type": "relation", "target": "notes"}]}));
    publish_all(&app);
    let sys = app.system("site").unwrap();
    moved::move_in(&sys).unwrap();
    let draft = ok(&app, &builder(), "create_record", json!({"collection": "notes", "data": {"title": "草稿"}, "note": "x"}))["id"].as_i64().unwrap();
    let post: i64 = app_db(&dir).query_row("INSERT INTO posts(name, about) VALUES ('指着草稿', ?1) RETURNING id", [draft], |r| r.get(0)).unwrap();
    moved::catch_up(&sys).unwrap();
    assert_eq!(held_ids(&app), [post]);
    publish_all(&app);
    assert_eq!(held_ids(&app), [post], "a write here looked again at a held row the log does not name");
    moved::catch_up(&sys).unwrap();
    assert!(held_ids(&app).is_empty());
    assert_eq!(count(&app.conn(), &format!("SELECT count(*) FROM records WHERE id = {post} AND published IS NOT NULL")), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A row deleted there leaves the site even while something here points at it: the system's database is what is
/// live. Two records that point at each other, deleted there together, both leave; nothing is held, and the move
/// back goes through. A list that expands the pointer of a record whose target is gone still answers, with the id.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rows_deleted_there_leave_the_site_whatever_points_at_them_records_pointing_at_each_other_too() {
    let dir = dir();
    let (app, _) = site(&dir);
    ok(&app, &builder(), "create_collection", json!({"name": "posts", "title": "文章", "read": "public", "note": "x", "fields": [
        {"name": "name", "title": "名字", "type": "text"}, {"name": "about", "title": "关于", "type": "relation", "target": "notes"}]}));
    publish_all(&app);
    ok(&app, &builder(), "update_collection", json!({"name": "posts", "note": "x", "add_fields": [{"name": "next", "title": "相关", "type": "relation", "target": "posts"}]}));
    let one = id_of(&app, "后台一");
    let post = ok(&app, &builder(), "create_record", json!({"collection": "posts", "data": {"name": "指着", "about": one}, "note": "x"}))["id"].as_i64().unwrap();
    let a = ok(&app, &builder(), "create_record", json!({"collection": "posts", "data": {"name": "甲"}, "note": "x"}))["id"].as_i64().unwrap();
    let b = ok(&app, &builder(), "create_record", json!({"collection": "posts", "data": {"name": "乙", "next": a}, "note": "x"}))["id"].as_i64().unwrap();
    let me = ok(&app, &builder(), "create_record", json!({"collection": "posts", "data": {"name": "自己"}, "note": "x"}))["id"].as_i64().unwrap();
    ok(&app, &builder(), "update_record", json!({"id": a, "data": {"next": b}, "note": "x"}));
    ok(&app, &builder(), "update_record", json!({"id": me, "data": {"next": me}, "note": "x"}));
    publish_all(&app);
    let sys = app.system("site").unwrap();
    moved::move_in(&sys).unwrap();
    let c = app_db(&dir);
    c.execute("DELETE FROM notes WHERE id = ?1", [one]).unwrap();
    c.execute(&format!("DELETE FROM posts WHERE id IN ({a}, {b}, {me})"), []).unwrap();
    moved::catch_up(&sys).unwrap();
    let live = |id: i64| count(&app.conn(), &format!("SELECT count(*) FROM records WHERE id = {id} AND published IS NOT NULL")) == 1;
    assert!(!live(one) && !live(a) && !live(b) && !live(me) && live(post), "{:?}", held_ids(&app));
    assert!(held_ids(&app).is_empty(), "{:?}", held_ids(&app));
    let (status, _, list) = get(&app, "/api/v1/content/posts?expand=about", None).await;
    assert_eq!(status, 200, "{list}");
    let items = list["items"].as_array().unwrap();
    assert!(items.iter().any(|i| i["about"] == one), "{list}");
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    // The next release that touches the pointing record is refused, naming both.
    ok(&app, &builder(), "update_record", json!({"id": post, "data": {"name": "改过"}, "note": "x"}));
    let e = cms_harness::tools::call(&app, &builder(), "publish", json!({"note": "x"})).unwrap_err();
    assert!(e.contains(&format!("record:{post} ")) && e.contains(&format!("record:{one}，")), "{e}");
    moved::move_out(&sys).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// More rows than the driver answers to one statement (`appdata::MAX_ROWS`, a function's cap): 1,500 live records move
/// in and read back equal, 1,500 changes another program makes in one go are all live after one catch-up, and the
/// move back reads every row equal.
#[test]
fn more_rows_than_one_statement_answers_move_in_are_caught_up_and_move_back() {
    let dir = dir();
    let app = older(&dir);
    ok(&app, &builder(), "create_collection", json!({"name": "posts", "title": "文章", "read": "public", "note": "x", "fields": [{"name": "title", "title": "标题", "type": "text"}]}));
    publish_all(&app);
    let n = 1500;
    app.conn()
        .execute_batch(&format!(
            "WITH RECURSIVE k(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM k WHERE i < {n}) \
             INSERT INTO records(collection, published, slug) SELECT 'posts', json_object('title', 'post ' || i), 'post-' || i FROM k"
        ))
        .unwrap();
    let sys = app.system("site").unwrap();
    moved::move_in(&sys).unwrap();
    let c = app_db(&dir);
    assert_eq!(count(&c, "SELECT count(*) FROM posts"), n);
    c.execute("UPDATE posts SET title = title || '!'", []).unwrap();
    moved::catch_up(&sys).unwrap();
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM records WHERE collection = 'posts' AND json_extract(published, '$.title') LIKE '%!'"), n);
    assert_eq!(setting(&app, "own_seen").unwrap(), count(&c, "SELECT max(n) FROM _hc_changes").to_string(), "the mark at the last change copied");
    moved::move_out(&sys).unwrap();
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM records WHERE collection = 'posts' AND json_extract(published, '$.title') LIKE '%!'"), n);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The move looks for a table of the system's own named like a collection among every table there, not among the
/// first that one statement answers.
#[test]
fn a_table_of_its_own_named_like_a_collection_is_found_past_the_first_thousand_tables_there() {
    let dir = dir();
    let app = older(&dir);
    ok(&app, &builder(), "create_collection", json!({"name": "posts", "title": "文章", "read": "public", "note": "x", "fields": [{"name": "title", "title": "标题", "type": "text"}]}));
    publish_all(&app);
    let c = app_db(&dir);
    c.execute_batch(&(0..=cms_harness::appdata::MAX_ROWS).map(|i| format!("CREATE TABLE t{i}(x);")).collect::<String>()).unwrap();
    c.execute_batch("CREATE TABLE posts(x);").unwrap();
    let refused = moved::move_in(&app.system("site").unwrap()).unwrap_err();
    assert!(refused.contains("已经有一张叫 posts 的表"), "{refused}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// More rows held than the publish page lists (200): the page says how many more, and the move back's refusal
/// counts every one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn more_rows_held_than_the_publish_page_lists_are_counted_there_and_by_the_move_back() {
    let dir = dir();
    let (app, _) = site(&dir);
    ok(&app, &builder(), "create_collection", json!({"name": "posts", "title": "文章", "read": "public", "note": "x", "fields": [{"name": "name", "title": "名字", "type": "text", "required": true}]}));
    publish_all(&app);
    let sys = app.system("site").unwrap();
    moved::move_in(&sys).unwrap();
    app_db(&dir).execute_batch("WITH RECURSIVE k(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM k WHERE i < 205) INSERT INTO posts(name) SELECT NULL FROM k").unwrap();
    moved::catch_up(&sys).unwrap();
    let (shown, all) = moved::held(&app.conn()).unwrap();
    assert_eq!((shown.len(), all), (200, 205));
    let s = admin_session(&app, "builder").await;
    let (_, _, page) = get_with(&app, "/admin/publish", Some(&s.0)).await;
    assert!(page.contains("另有 5 项"), "{page}");
    let refused = moved::move_out(&sys).unwrap_err();
    assert!(refused.contains("有 205 条记录没有放到网站上"), "{refused}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A record whose row there is held, written here by a writer that did not push (data.db alone, as a previous
/// program after a fallback writes it: the outbox keeps it), at a start: the write is not written over the held
/// row, and it is not lost once the row is put right there and copied in: it waits as the record's draft.
#[test]
fn a_write_left_in_the_outbox_for_a_record_whose_row_there_is_held_waits_as_its_draft() {
    let dir = dir();
    let (app, _) = site(&dir);
    let one = id_of(&app, "后台一");
    let sys = app.system("site").unwrap();
    moved::move_in(&sys).unwrap();
    let c = app_db(&dir);
    c.execute(r#"UPDATE notes SET tags = '["丙"]' WHERE id = ?1"#, [one]).unwrap();
    moved::catch_up(&sys).unwrap();
    assert_eq!(held_ids(&app), [one]);
    app.conn().execute("UPDATE records SET published = json_set(published, '$.stars', 1) WHERE id = ?1", [one]).unwrap();
    moved::catch_up(&sys).unwrap();
    let stars_there = || -> f64 { c.query_row("SELECT stars FROM notes WHERE id = ?1", [one], |r| r.get(0)).unwrap() };
    assert_eq!(stars_there(), 5.0, "not written over the held row");
    c.execute(r#"UPDATE notes SET tags = '["乙"]' WHERE id = ?1"#, [one]).unwrap();
    moved::catch_up(&sys).unwrap();
    assert!(held_ids(&app).is_empty());
    let draft: Option<f64> = app.conn().query_row("SELECT json_extract(draft, '$.stars') FROM records WHERE id = ?1", [one], |r| r.get(0)).unwrap();
    assert_eq!(draft, Some(1.0), "the write here waits as the record's draft");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A delete here of a record whose id another collection's row there has, held (an import that wrote its own ids),
/// leaves that row: only the record's own is deleted there.
#[test]
fn a_delete_here_leaves_another_collections_held_row_with_the_same_id() {
    let dir = dir();
    let (app, _) = site(&dir);
    ok(&app, &builder(), "create_collection", json!({"name": "posts", "title": "文章", "read": "public", "note": "x", "fields": [{"name": "name", "title": "名字", "type": "text"}]}));
    publish_all(&app);
    let one = id_of(&app, "后台一");
    let sys = app.system("site").unwrap();
    moved::move_in(&sys).unwrap();
    let c = app_db(&dir);
    c.execute("INSERT INTO posts(id, name) VALUES (?1, '导入的')", [one]).unwrap();
    moved::catch_up(&sys).unwrap();
    assert_eq!(held_ids(&app), [one]);
    ok(&app, &builder(), "delete_record", json!({"id": one, "note": "x"}));
    publish_all(&app);
    assert_eq!(count(&c, &format!("SELECT count(*) FROM notes WHERE id = {one}")), 0);
    assert_eq!(count(&c, &format!("SELECT count(*) FROM posts WHERE id = {one}")), 1, "the other collection's row stays");
    assert_eq!(held_ids(&app), [one]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The publish page, listing held rows, has them looked at again in the background: a row held for a relation to a
/// draft here goes live once that record is published and the page is opened, with no change there since.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_publish_page_listing_held_rows_has_them_looked_at_again() {
    let dir = dir();
    let (app, _) = site(&dir);
    ok(&app, &builder(), "create_collection", json!({"name": "posts", "title": "文章", "read": "public", "note": "x", "fields": [
        {"name": "name", "title": "名字", "type": "text"}, {"name": "about", "title": "关于", "type": "relation", "target": "notes"}]}));
    publish_all(&app);
    let sys = app.system("site").unwrap();
    moved::move_in(&sys).unwrap();
    let draft = ok(&app, &builder(), "create_record", json!({"collection": "notes", "data": {"title": "草稿"}, "note": "x"}))["id"].as_i64().unwrap();
    let post: i64 = app_db(&dir).query_row("INSERT INTO posts(name, about) VALUES ('指着草稿', ?1) RETURNING id", [draft], |r| r.get(0)).unwrap();
    moved::catch_up(&sys).unwrap();
    publish_all(&app);
    assert_eq!(held_ids(&app), [post]);
    let s = admin_session(&app, "builder").await;
    let (_, _, page) = get_with(&app, "/admin/publish", Some(&s.0)).await;
    assert!(page.contains("没有放到网站上的记录"), "{page}");
    let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !held_ids(&app).is_empty() && std::time::Instant::now() < until {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(held_ids(&app).is_empty());
    assert_eq!(count(&app.conn(), &format!("SELECT count(*) FROM records WHERE id = {post} AND published IS NOT NULL")), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// An id above 2^52 written there is held, and ids here go on from where they were: one row near what a script holds
/// does not take every later id up there.
#[test]
fn an_id_near_the_top_written_there_is_held_and_the_next_ids_here_go_on_below() {
    let dir = dir();
    let (app, _) = site(&dir);
    let sys = app.system("site").unwrap();
    moved::move_in(&sys).unwrap();
    let near = (1i64 << 53) - 10;
    app_db(&dir).execute("INSERT INTO notes(id, title, stars) VALUES (?1, '高', 1)", [near]).unwrap();
    moved::catch_up(&sys).unwrap();
    assert_eq!(held_ids(&app), [near]);
    let next = ok(&app, &builder(), "create_record", json!({"collection": "notes", "data": {"title": "下一个"}, "note": "x"}))["id"].as_i64().unwrap();
    assert!(next < 1000, "{next}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// An id another program used and deleted there between two looks is not given again by a live create here.
#[test]
fn an_id_used_and_deleted_there_between_two_looks_is_not_given_again_here() {
    let dir = dir();
    let (app, member) = site(&dir);
    let sys = app.system("site").unwrap();
    moved::move_in(&sys).unwrap();
    let c = app_db(&dir);
    let gone: i64 = c.query_row("INSERT INTO notes(title, stars) VALUES ('一下', 1) RETURNING id", [], |r| r.get(0)).unwrap();
    c.execute("DELETE FROM notes WHERE id = ?1", [gone]).unwrap();
    moved::catch_up(&sys).unwrap();
    let id = access::submit(&app.conn(), "notes", &json!({"title": "会员新的", "stars": 2}), &Submitter::Member(member)).unwrap();
    assert!(id > gone, "{id} {gone}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A write refused because its record's row there is held does not set off a catch-up (a try again finds it held
/// still): another held row whose reason went away here waits for the next look, as it does after any write.
#[test]
fn a_write_refused_for_a_held_row_sets_off_no_catch_up() {
    let dir = dir();
    let (app, _) = site(&dir);
    ok(&app, &builder(), "create_collection", json!({"name": "posts", "title": "文章", "read": "public", "note": "x", "fields": [
        {"name": "name", "title": "名字", "type": "text"}, {"name": "about", "title": "关于", "type": "relation", "target": "notes"}]}));
    publish_all(&app);
    let one = id_of(&app, "后台一");
    let sys = app.system("site").unwrap();
    moved::move_in(&sys).unwrap();
    let draft = ok(&app, &builder(), "create_record", json!({"collection": "notes", "data": {"title": "草稿"}, "note": "x"}))["id"].as_i64().unwrap();
    let c = app_db(&dir);
    let post: i64 = c.query_row("INSERT INTO posts(name, about) VALUES ('指着草稿', ?1) RETURNING id", [draft], |r| r.get(0)).unwrap();
    c.execute(r#"UPDATE notes SET tags = '["丙"]' WHERE id = ?1"#, [one]).unwrap();
    moved::catch_up(&sys).unwrap();
    publish_all(&app);
    assert_eq!(held_ids(&app), [one, post]);
    ok(&app, &builder(), "update_record", json!({"id": one, "data": {"stars": 1}, "note": "x"}));
    let refused = cms_harness::tools::call(&app, &builder(), "publish", json!({"note": "x"})).unwrap_err();
    assert!(refused.contains("先在那边把它改好"), "{refused}");
    assert_eq!(held_ids(&app), [one, post], "the refusal set off a catch-up");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A record that does not read back as it went in refuses the move, naming the record and the field.
#[test]
fn a_move_whose_rows_do_not_read_back_equal_names_the_record_and_the_field() {
    let dir = dir();
    let (app, _) = site(&dir);
    let one = id_of(&app, "后台一");
    // A number field holding text in data.db: the table there takes it as a number.
    app.conn().execute("UPDATE records SET published = json_set(published, '$.stars', '5') WHERE id = ?1", [one]).unwrap();
    let refused = moved::move_in(&app.system("site").unwrap()).unwrap_err();
    assert!(refused.contains(&format!("记录 {one} 的 stars")), "{refused}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// More changes there than a write here copies in itself (`moved::CARRY`): a visitor's save and a release are refused
/// at once in words of their own, nothing copied, and a scheduled release due meanwhile stays waiting; the next look
/// (a read) has the catch-up in the background copy them all, and then the schedule and the writes go through.
#[test]
fn a_write_with_more_changes_there_than_it_carries_is_refused_at_once_and_the_background_catch_up_copies_them() {
    let dir = dir();
    let (app, member) = site(&dir);
    let sys = app.system("site").unwrap();
    moved::move_in(&sys).unwrap();
    let seen = setting(&app, "own_seen");
    let many = moved::CARRY as i64 + 1;
    app_db(&dir)
        .execute_batch(&format!("WITH RECURSIVE c(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM c WHERE i < {many}) INSERT INTO notes(title, stars) SELECT '外面 ' || i, 1 FROM c"))
        .unwrap();
    let outside = "SELECT count(*) FROM records WHERE collection = 'notes' AND json_extract(published, '$.title') LIKE '外面 %'";
    let one = id_of(&app, "会员的");
    let (refusal, e) = access::update(&app.conn(), "notes", one, &json!({"stars": 1}), &Submitter::Member(member), None).unwrap_err();
    assert!(matches!(refusal, Refusal::Broken) && e.starts_with(moved::CATCHING_UP), "{e}");
    ok(&app, &builder(), "create_record", json!({"collection": "notes", "data": {"title": "草稿"}, "note": "x"}));
    let e = cms_harness::tools::call(&app, &builder(), "publish", json!({"note": "x"})).unwrap_err();
    assert!(e.contains(moved::CATCHING_UP), "{e}");
    // A scheduled release due meanwhile stays waiting, for the next tick.
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    let due = cms_harness::schedule::create(&app.conn(), &builder(), "2000-01-01 00:00:00", None, "定时").unwrap();
    let state = || app.conn().query_row("SELECT status FROM schedules WHERE id = ?1", [due], |r| r.get::<_, String>(0)).unwrap();
    cms_harness::schedule::run_due(&app.ledger().read(), &app.conn()).unwrap();
    assert_eq!(state(), "waiting");
    assert_eq!(setting(&app, "own_seen"), seen);
    assert_eq!(count(&app.conn(), outside), 0);
    let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while count(&app.conn(), outside) < many && std::time::Instant::now() < until {
        drop(sys.read());
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!(count(&app.conn(), outside), many, "the background catch-up did not copy them");
    cms_harness::schedule::run_due(&app.ledger().read(), &app.conn()).unwrap();
    assert_eq!(state(), "done");
    access::update(&app.conn(), "notes", one, &json!({"stars": 1}), &Submitter::Member(member), None).unwrap();
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A catch-up that fails every time (another program renamed a collection's table there, after writing more rows than
/// a write copies in itself): writes are told to try again, and the publish page says why, as the catch-up said it.
/// Once the table is back, the look at the page has the catch-up copy them, and the cause is gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_catch_up_that_fails_every_time_says_why_on_the_publish_page() {
    let dir = dir();
    let (app, member) = site(&dir);
    let sys = app.system("site").unwrap();
    moved::move_in(&sys).unwrap();
    let many = moved::CARRY as i64 + 1;
    app_db(&dir)
        .execute_batch(&format!("WITH RECURSIVE c(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM c WHERE i < {many}) INSERT INTO notes(title, stars) SELECT '外面 ' || i, 1 FROM c; ALTER TABLE notes RENAME TO notes_away"))
        .unwrap();
    let e = moved::catch_up(&sys).unwrap_err();
    let one = id_of(&app, "会员的");
    let (_, refused) = access::update(&app.conn(), "notes", one, &json!({"stars": 1}), &Submitter::Member(member), None).unwrap_err();
    assert!(refused.starts_with(moved::CATCHING_UP), "{refused}");
    let stuck = setting(&app, "own_failed").expect("the failure is kept");
    assert!(stuck.ends_with(&e), "{stuck} / {e}");
    let s = admin_session(&app, "builder").await;
    let (_, _, page) = get_with(&app, "/admin/publish", Some(&s.0)).await;
    assert!(page.contains("上一次没能抄到这里") && page.contains(&e), "{page}");
    // Whatever the machine's speed: the catch-up that look asked for ends first (it fails as the last did), so the
    // table comes back with none at work; the next look, past `FRESH`, asks for one, which begins after it.
    let idle = || async {
        while sys.catching_up() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    };
    idle().await;
    app_db(&dir).execute_batch("ALTER TABLE notes_away RENAME TO notes").unwrap();
    tokio::time::sleep(cms_harness::cache::FRESH).await;
    let _ = get_with(&app, "/admin/publish", Some(&s.0)).await;
    idle().await;
    let outside = "SELECT count(*) FROM records WHERE collection = 'notes' AND json_extract(published, '$.title') LIKE '外面 %'";
    assert_eq!(count(&app.conn(), outside), many);
    assert_eq!(setting(&app, "own_failed"), None);
    let (_, _, page) = get_with(&app, "/admin/publish", Some(&s.0)).await;
    assert!(!page.contains("上一次没能抄到这里"), "{page}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A catch-up that began before `move-content --back` (run beside the server) and failed after it, waiting for the
/// command's lock, writes its failure when the content is back in data.db, where no catch-up runs again to clear it.
/// The publish page of a system not moved shows no such note, and asks for no catch-up.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_catch_up_failure_written_after_the_move_back_is_not_shown() {
    let dir = dir();
    let (app, _) = site(&dir);
    let sys = app.system("site").unwrap();
    moved::move_in(&sys).unwrap();
    moved::move_out(&sys).unwrap();
    // What that late catch-up writes (`caught_up`, out of time once it got data.db's lock from the command).
    app.conn().execute("INSERT INTO site_settings(key, value) VALUES ('own_failed', '2026-12-05T12:00:00Z 这次运行的时间用完了')", []).unwrap();
    assert_eq!(moved::stuck(&app.conn()).unwrap(), None);
    let s = admin_session(&app, "builder").await;
    let (_, _, page) = get_with(&app, "/admin/publish", Some(&s.0)).await;
    assert!(!page.contains("上一次没能抄到这里"), "{page}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// `many` rows written there by another program and caught up: "外面 1" and on, stars 1.
fn many_there(app: &Shared, dir: &Path, many: i64) {
    app_db(dir)
        .execute_batch(&format!("WITH RECURSIVE c(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM c WHERE i < {many}) INSERT INTO notes(title, stars) SELECT '外面 ' || i, 1 FROM c"))
        .unwrap();
    moved::catch_up(&app.system("site").unwrap()).unwrap();
}

/// A release's own migration that writes more rows of a collection's table than a write copies in itself
/// (`moved::CARRY`), with a record in the same release: refused in the release's own words (`moved::MIGRATED`, not
/// the catching-up ones), nothing changed on either side; a scheduled one fails once with them and is not tried
/// again. The way out: the migration alone, a catch-up, then the record; both sides alike, and the move back goes
/// through.
#[test]
fn a_release_whose_migration_writes_more_rows_there_than_a_write_carries_is_refused_in_its_own_words_a_scheduled_one_once() {
    let dir = dir();
    let (app, _) = site(&dir);
    let sys = app.system("site").unwrap();
    moved::move_in(&sys).unwrap();
    many_there(&app, &dir, moved::CARRY as i64 + 1);
    let one = id_of(&app, "后台一");
    let migration = "file:_server/migrations/001-two.sql";
    ok(&app, &builder(), "write_site_file", json!({"path": "_server/migrations/001-two.sql", "content": "UPDATE notes SET stars = 2 WHERE title LIKE '外面 %';", "note": "t"}));
    ok(&app, &builder(), "update_record", json!({"id": one, "data": {"stars": 2}, "note": "t"}));
    let before = both(&app, &dir);
    let e = cms_harness::tools::call(&app, &builder(), "publish", json!({"note": "迁移和记录"})).unwrap_err();
    assert!(e.contains(moved::MIGRATED) && !e.contains(moved::CATCHING_UP), "{e}");
    assert_eq!(both(&app, &dir), before);
    // Scheduled: failed once, in those words, and not taken for "later".
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    let due = cms_harness::schedule::create(&app.conn(), &builder(), "2000-01-01 00:00:00", None, "定时").unwrap();
    let state = || app.conn().query_row("SELECT status, result FROM schedules WHERE id = ?1", [due], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))).unwrap();
    cms_harness::schedule::run_due(&app.ledger().read(), &app.conn()).unwrap();
    let (status, why) = state();
    assert!(status == "failed" && why.as_deref().is_some_and(|w| w.contains(moved::MIGRATED)), "{status} {why:?}");
    cms_harness::schedule::run_due(&app.ledger().read(), &app.conn()).unwrap();
    assert_eq!(state().0, "failed");
    assert_eq!(both(&app, &dir), before);
    // The way out.
    ok(&app, &builder(), "publish", json!({"targets": [migration], "note": "迁移"}));
    moved::catch_up(&sys).unwrap();
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM records WHERE json_extract(published, '$.stars') = 2"), moved::CARRY as i64 + 1);
    ok(&app, &builder(), "publish", json!({"note": "记录"}));
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM records WHERE json_extract(published, '$.stars') = 2"), moved::CARRY as i64 + 2);
    moved::move_out(&sys).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// A release whose migration writes the row of a record the same release publishes: refused in the release's own
/// words, nothing changed on either side; the migration alone, a catch-up, then the record go through, and the
/// published record is what both sides have.
#[test]
fn a_release_whose_migration_writes_a_row_it_also_publishes_is_refused_in_its_own_words_and_the_way_out_goes_through() {
    let dir = dir();
    let (app, _) = site(&dir);
    let sys = app.system("site").unwrap();
    moved::move_in(&sys).unwrap();
    let one = id_of(&app, "后台一");
    ok(&app, &builder(), "write_site_file", json!({"path": "_server/migrations/001-one.sql", "content": format!("UPDATE notes SET stars = 1 WHERE id = {one};"), "note": "t"}));
    ok(&app, &builder(), "update_record", json!({"id": one, "data": {"stars": 9}, "note": "t"}));
    let before = both(&app, &dir);
    let e = cms_harness::tools::call(&app, &builder(), "publish", json!({"note": "迁移和同一条记录"})).unwrap_err();
    assert!(e.contains(moved::MIGRATED), "{e}");
    assert_eq!(both(&app, &dir), before);
    ok(&app, &builder(), "publish", json!({"targets": ["file:_server/migrations/001-one.sql"], "note": "迁移"}));
    moved::catch_up(&sys).unwrap();
    assert!(both(&app, &dir).0.iter().any(|l| l.starts_with(&format!("{one}|'后台一'|1|"))), "{:?}", both(&app, &dir).0);
    // The draft is written again over what is live now, as the release asks of a draft the site changed since.
    ok(&app, &builder(), "update_record", json!({"id": one, "data": {"stars": 9}, "note": "t"}));
    ok(&app, &builder(), "publish", json!({"note": "记录"}));
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    assert!(here.iter().any(|l| l.starts_with(&format!("{one}|'后台一'|9|"))), "{here:?}");
    moved::move_out(&sys).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// A release with a migration that changes another row and the record of a row held there (another program made it
/// what cannot go live): refused in the held row's own words, which name the way out, and not in the migration's
/// (`moved::MIGRATED`): publishing the migration alone first would not help it. Nothing changed on either side.
#[test]
fn a_release_with_a_migration_and_a_held_rows_record_is_refused_in_the_held_rows_words() {
    let dir = dir();
    let (app, _) = site(&dir);
    let sys = app.system("site").unwrap();
    moved::move_in(&sys).unwrap();
    let (one, two) = (id_of(&app, "后台一"), id_of(&app, "后台二"));
    app_db(&dir).execute("UPDATE notes SET tags = '[\"丙\"]' WHERE id = ?1", [one]).unwrap();
    moved::catch_up(&sys).unwrap();
    assert_eq!(held_ids(&app), [one]);
    ok(&app, &builder(), "write_site_file", json!({"path": "_server/migrations/001-two.sql", "content": format!("UPDATE notes SET stars = 1 WHERE id = {two};"), "note": "t"}));
    ok(&app, &builder(), "update_record", json!({"id": one, "data": {"stars": 9}, "note": "t"}));
    let before = both(&app, &dir);
    let e = cms_harness::tools::call(&app, &builder(), "publish", json!({"note": "迁移和扣着的记录"})).unwrap_err();
    assert!(e.contains("放不到网站上") && e.contains("先在那边把它改好") && !e.contains(moved::MIGRATED), "{e}");
    assert_eq!(both(&app, &dir), before);
    assert_eq!(held_ids(&app), [one]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A release whose migration changes rows of a collection's table, none of them a record the release publishes, and
/// fewer than `moved::CARRY`: it goes through and copies those rows itself; both sides alike, `own_seen` at the log's
/// top. Then one whose migration gives a row a value that cannot go live: that row is held and listed, the record
/// and the rest live, the release through.
#[test]
fn a_release_whose_migration_changes_other_rows_goes_through_and_copies_them() {
    let dir = dir();
    let (app, _) = site(&dir);
    let sys = app.system("site").unwrap();
    moved::move_in(&sys).unwrap();
    let (one, two, mine) = (id_of(&app, "后台一"), id_of(&app, "后台二"), id_of(&app, "会员的"));
    let line = |id: i64, stars: i64| format!("{id}|'{}'|{stars}|", ["后台一", "后台二", "会员的"][[one, two, mine].iter().position(|i| *i == id).unwrap()]);
    ok(&app, &builder(), "write_site_file", json!({"path": "_server/migrations/001-stars.sql", "content": format!("UPDATE notes SET stars = 3 WHERE id <> {one};"), "note": "t"}));
    ok(&app, &builder(), "update_record", json!({"id": one, "data": {"stars": 9}, "note": "t"}));
    ok(&app, &builder(), "publish", json!({"note": "迁移和别的记录"}));
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    for l in [line(one, 9), line(two, 3), line(mine, 3)] {
        assert!(here.iter().any(|h| h.starts_with(&l)), "{l}: {here:?}");
    }
    let top: i64 = app_db(&dir).query_row("SELECT max(n) FROM _hc_changes", [], |r| r.get(0)).unwrap();
    assert_eq!(setting(&app, "own_seen"), Some(top.to_string()));
    assert!(held_ids(&app).is_empty());

    ok(&app, &builder(), "write_site_file", json!({"path": "_server/migrations/002-tags.sql", "content": format!("UPDATE notes SET tags = '[\"丙\"]', stars = 4 WHERE id = {two};"), "note": "t"}));
    ok(&app, &builder(), "update_record", json!({"id": one, "data": {"stars": 8}, "note": "t"}));
    ok(&app, &builder(), "publish", json!({"note": "迁移放不上的行和别的记录"}));
    assert_eq!(held_ids(&app), [two]);
    let (here, there) = both(&app, &dir);
    let not_two = |v: Vec<String>| v.into_iter().filter(|l| !l.starts_with(&format!("{two}|"))).collect::<Vec<_>>();
    assert_eq!(not_two(here.clone()), not_two(there.clone()));
    assert!(here.iter().any(|h| h.starts_with(&line(one, 8))) && here.iter().any(|h| h.starts_with(&line(two, 3))), "{here:?}");
    assert!(there.iter().any(|h| h.starts_with(&line(two, 4))), "{there:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The fifth read's Major: a migration that touches a row another program changed there since the last catch-up, in
/// the same release as that row's record, with nothing reading the system between: the release is refused in its own
/// words and the other program's change is kept, on both sides; the migration alone, a catch-up and the record then
/// go through.
#[test]
fn a_release_whose_migration_touches_a_row_another_program_changed_keeps_that_change() {
    let dir = dir();
    let (app, _) = site(&dir);
    let sys = app.system("site").unwrap();
    moved::move_in(&sys).unwrap();
    let seven = id_of(&app, "后台一");
    ok(&app, &builder(), "write_site_file", json!({"path": "_server/migrations/001-stars.sql", "content": "UPDATE notes SET stars = 2;", "note": "t"}));
    ok(&app, &builder(), "update_record", json!({"id": seven, "data": {"title": "草稿改的"}, "note": "t"}));
    app_db(&dir).execute(&format!("UPDATE notes SET title = 'theirs' WHERE id = {seven}"), []).unwrap();
    let published = cms_harness::tools::call(&app, &builder(), "publish", json!({"note": "迁移和记录"}));
    let title = |c: &Connection, sql: &str| c.query_row(sql, [], |r| r.get::<_, String>(0)).unwrap();
    assert_eq!(title(&app_db(&dir), &format!("SELECT title FROM notes WHERE id = {seven}")), "theirs", "the other program's write is gone there: {published:?}");
    // Refused in the release's own words; nothing changed there but by the other program, whose write is live here
    // now (the refusal's catch-up), the draft still a draft.
    let e = published.unwrap_err();
    // The conflict's own words, naming the record, and the way out after them.
    assert!(e.contains(&format!("记录 {seven} 刚刚在系统自己的数据库里被别的程序改过")) && e.contains(moved::MIGRATED), "{e}");
    assert_eq!(count(&app_db(&dir), "SELECT count(*) FROM notes WHERE stars = 2"), 0);
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    assert!(here.iter().any(|l| l.starts_with(&format!("{seven}|'theirs'|"))), "{here:?}");
    assert_eq!(title(&app.conn(), &format!("SELECT json_extract(draft, '$.title') FROM records WHERE id = {seven}")), "草稿改的");
    // The way out: the migration alone, a catch-up, then the record.
    ok(&app, &builder(), "publish", json!({"targets": ["file:_server/migrations/001-stars.sql"], "note": "迁移"}));
    moved::catch_up(&sys).unwrap();
    ok(&app, &builder(), "update_record", json!({"id": seven, "data": {"title": "草稿改的"}, "note": "t"}));
    ok(&app, &builder(), "publish", json!({"note": "记录"}));
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    assert_eq!(count(&app_db(&dir), "SELECT count(*) FROM notes WHERE stars = 2"), count(&app_db(&dir), "SELECT count(*) FROM notes") - 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A function's run that writes more rows of a collection's table than a write copies in itself, by `sql`, and a
/// record by `db.update`: its `sql` committed first, so its lines are copied in by the run's own push, not refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_that_writes_many_rows_by_sql_and_a_record_by_db_goes_through() {
    let dir = dir();
    let (app, _) = site(&dir);
    let body = "export default function (req) { sql.run(\"UPDATE notes SET stars = 7 WHERE title LIKE '外面 %'\"); db.update('notes', Number(req.query.id), { stars: 4 }); return 'ok' }";
    ok(&app, &builder(), "write_site_file", json!({"path": "_server/_fn/many.js", "content": body, "note": "t"}));
    write_routes(&app, "site", &json!([{"method": "GET", "path": "/api/many", "fn": "many", "time_ms": 10000}]).to_string());
    publish_all(&app);
    moved::move_in(&app.system("site").unwrap()).unwrap();
    many_there(&app, &dir, moved::CARRY as i64 + 1);
    let two = id_of(&app, "后台二");
    let (status, _, body) = get(&app, &format!("/api/many?id={two}"), None).await;
    assert_eq!(status.as_u16(), 200, "{body}");
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM records WHERE json_extract(published, '$.stars') = 7"), moved::CARRY as i64 + 1);
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    assert!(here.iter().any(|l| l.starts_with(&format!("{two}|'后台二'|4|"))), "{here:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A release with a migration that writes no collection's rows: as a release with none, `own_seen` moves on over the
/// release's own lines there.
#[test]
fn a_release_whose_migration_writes_no_collection_rows_moves_the_mark_over_its_own_lines() {
    let dir = dir();
    let (app, _) = site(&dir);
    moved::move_in(&app.system("site").unwrap()).unwrap();
    let one = id_of(&app, "后台一");
    ok(&app, &builder(), "write_site_file", json!({"path": "_server/migrations/001-extra.sql", "content": "CREATE TABLE extra(n INTEGER); INSERT INTO extra VALUES (1);", "note": "t"}));
    ok(&app, &builder(), "update_record", json!({"id": one, "data": {"stars": 6}, "note": "t"}));
    publish_all(&app);
    assert_eq!(setting(&app, "own_seen").unwrap(), count(&app_db(&dir), "SELECT max(n) FROM _hc_changes").to_string());
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A row there taken just under the top id (`moved::TOP_ID`) levels the next ids here past it: a record made here
/// then is this harness's own, and another program's change to it is copied in, not held.
#[test]
fn a_record_made_here_past_the_top_id_takes_another_programs_change() {
    let dir = dir();
    let (app, _) = site(&dir);
    let sys = app.system("site").unwrap();
    moved::move_in(&sys).unwrap();
    let c = app_db(&dir);
    c.execute("INSERT INTO notes(id, title, stars) VALUES (?1, '顶下', 1)", [moved::TOP_ID - 1]).unwrap();
    moved::catch_up(&sys).unwrap();
    ok(&app, &builder(), "create_record", json!({"collection": "notes", "data": {"title": "到顶", "stars": 1}, "note": "x"}));
    let past = ok(&app, &builder(), "create_record", json!({"collection": "notes", "data": {"title": "过顶", "stars": 1}, "note": "x"}))["id"].as_i64().unwrap();
    publish_all(&app);
    assert!(past > moved::TOP_ID, "{past}");
    c.execute("UPDATE notes SET stars = 3 WHERE id = ?1", [past]).unwrap();
    moved::catch_up(&sys).unwrap();
    assert!(held_ids(&app).is_empty(), "{:?}", held_ids(&app));
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
    assert!(here.iter().any(|l| l.starts_with(&format!("{past}|'过顶'|3|"))), "{here:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The data folder a released 0.6.2 left after moving system `site`'s content (`moved_by_0_6_2`).
fn fixture_0_6_2() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/moved-0.6.2")
}

/// How the fixture was made, once, at e24143a, whose src/ is v0.6.2's byte for byte (`git diff v0.6.2 e24143a --
/// src` is empty): system `site` as `site` makes it, moved, a release written there, a row another program changed
/// that is held back, and a row it added after that, which the folder has not looked at. Run later, it makes that
/// later program's folder, not 0.6.2's: kept to say how it was made, not to be run again.
#[test]
#[ignore]
fn make_the_0_6_2_fixture() {
    let dir = dir();
    {
        let (app, _) = site(&dir);
        cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
        let sys = app.system("site").unwrap();
        moved::move_in(&sys).unwrap();
        ok(&app, &builder(), "update_record", json!({"id": id_of(&app, "后台一"), "data": {"stars": 3}, "note": "x"}));
        publish_all(&app);
        app_db(&dir).execute("UPDATE notes SET tags = '[\"丙\"]' WHERE title = '后台二'", []).unwrap();
        moved::catch_up(&sys).unwrap();
        assert_eq!(held_ids(&app), [id_of(&app, "后台二")]);
        app_db(&dir).execute("INSERT INTO notes(title, stars) VALUES ('外面的', 2)", []).unwrap();
        app.conn().checkpoint().unwrap();
        app.ledger().conn().checkpoint().unwrap();
    }
    let to = fixture_0_6_2();
    let _ = std::fs::remove_dir_all(&to);
    copy_folder(&dir, &to);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Every file under `from` to the same place under `to`; none may be a write-ahead log, which a copy would not keep
/// with its database.
fn copy_folder(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let name = e.file_name().to_string_lossy().to_string();
        assert!(!name.ends_with("-wal") && !name.ends_with("-shm"), "{} has a write-ahead log left", from.display());
        match e.file_type().unwrap().is_dir() {
            true => copy_folder(&e.path(), &to.join(&name)),
            false => drop(std::fs::copy(e.path(), to.join(&name)).unwrap()),
        }
    }
}

// A collection's definition published while the content is in the system's database: the table there follows it.

/// Collection `name`'s live definition here.
fn live_def(app: &Shared, name: &str) -> cms_harness::schema::CollectionDef {
    let text: String = app.conn().query_row("SELECT published FROM collections WHERE name = ?1", [name], |r| r.get(0)).unwrap();
    serde_json::from_str(&text).unwrap()
}

/// Each live record of collection `name` as one line, from data.db and from its table there, with every field of its
/// live definition and what a record carries beside them: what a move asks the two to read back as. The records of
/// `except` (rows held back there, whose live copy here is not what the row there holds) are left out.
fn alike(app: &Shared, dir: &Path, name: &str, except: &[i64]) -> (Vec<String>, Vec<String>) {
    let def = live_def(app, name);
    let read = |c: &Connection, sql: &str| c.prepare(sql).unwrap().query_map([], |r| r.get::<_, String>(0)).unwrap().collect::<Result<Vec<_>, _>>().unwrap();
    let fields = |each: &dyn Fn(&str) -> String| def.fields.iter().map(|f| each(&f.name)).collect::<Vec<_>>().join(", ");
    let not = except.iter().map(i64::to_string).collect::<Vec<_>>().join(", ");
    let here = read(
        &app.conn(),
        &format!(
            "SELECT concat_ws('|', id, {}, version, quote(slug), quote(owner), quote(updated_at)) FROM records WHERE collection = '{name}' AND published IS NOT NULL \
             AND id NOT IN ({not}) ORDER BY id",
            fields(&|f| format!("quote(json_extract(published, '$.{f}'))"))
        ),
    );
    let there = read(
        &app_db(dir),
        &format!("SELECT concat_ws('|', id, {}, _version, quote(_slug), quote(_owner), quote(_updated_at)) FROM \"{name}\" WHERE id NOT IN ({not}) ORDER BY id", fields(&|f| format!("quote(\"{f}\")"))),
    );
    (here, there)
}

/// The columns of table `name` there, by name.
fn columns_there(dir: &Path, name: &str) -> Vec<String> {
    let c = app_db(dir);
    let mut st = c.prepare(&format!("SELECT name FROM pragma_table_info('{name}') ORDER BY name")).unwrap();
    st.query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap()
}

/// The columns a move makes for `def` (`owncoll::columns`), by name.
fn columns_of(def: &cms_harness::schema::CollectionDef) -> Vec<String> {
    let mut out: Vec<String> = cms_harness::owncoll::columns(def).into_iter().map(String::from).collect();
    out.sort();
    out
}

/// What there is of `kind` (index, trigger) on table `name` there, by name.
fn on_table(dir: &Path, kind: &str, name: &str) -> Vec<String> {
    let c = app_db(dir);
    let mut st = c.prepare("SELECT name FROM sqlite_master WHERE type = ?1 AND tbl_name = ?2 ORDER BY name").unwrap();
    st.query_map([kind, name], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap()
}

/// The definition the system's database keeps for collection `name` (`_collections`).
fn kept_def(dir: &Path, name: &str) -> Option<cms_harness::schema::CollectionDef> {
    use cms_harness::db::OptionalExtension;
    let text: Option<String> = app_db(dir).query_row("SELECT definition FROM _collections WHERE name = ?1", [name], |r| r.get(0)).optional().unwrap();
    text.map(|t| serde_json::from_str(&t).unwrap())
}

const LOG_TRIGGERS: [&str; 4] = ["in", "out", "up", "v"];

/// Table `name` there as SQLite has it: each column (name, type, not null, default, key), in no order (one made
/// again goes last), and each index and trigger of the harness's with its SQL.
fn shape(dir: &Path, name: &str) -> (Vec<String>, Vec<String>) {
    let c = app_db(dir);
    let read = |sql: &str| c.prepare(sql).unwrap().query_map([name], |r| r.get::<_, String>(0)).unwrap().collect::<Result<Vec<_>, _>>().unwrap();
    let mut cols = read("SELECT concat_ws('|', name, type, \"notnull\", quote(dflt_value), pk) FROM pragma_table_info(?1)");
    cols.sort();
    let objects = read("SELECT concat_ws('|', type, name, sql) FROM sqlite_master WHERE tbl_name = ?1 AND (substr(name, 1, 4) = '_hc_' OR substr(name, 1, 3) = 'hc:') ORDER BY name");
    (cols, objects)
}

/// `shape` of collection `name`'s table as a move (`move-content`) makes it for its live definition here, on a site
/// of its own: made whole by the move, not changed by a release.
fn shape_made_new(app: &Shared, name: &str) -> (Vec<String>, Vec<String>) {
    let def = live_def(app, name);
    let other = dir();
    let fresh = older(&other);
    ok(&fresh, &builder(), "create_collection", json!({"name": name, "title": def.title, "note": "x", "fields": def.fields, "indexes": def.indexes}));
    publish_all(&fresh);
    moved::move_in(&fresh.system("site").unwrap()).unwrap();
    let made = live_def(&fresh, name);
    assert_eq!((made.fields, made.indexes), (def.fields, def.indexes));
    let out = shape(&other, name);
    let _ = std::fs::remove_dir_all(&other);
    out
}

#[test]
fn a_folder_whose_content_the_released_0_6_2_moved_works_with_no_command_and_its_definitions_publish() {
    let dir = dir();
    copy_folder(&fixture_0_6_2(), &dir);
    let app = open(&dir);
    systems::starting(&app);
    // What another program did while it was stopped: the row it added is live, the one it changed held still.
    let (two, outside, member) = (id_of(&app, "后台二"), id_of(&app, "外面的"), id_of(&app, "会员的"));
    assert_eq!(held_ids(&app), [two]);
    let (here, there) = alike(&app, &dir, "notes", &[two]);
    assert_eq!(here, there);
    assert!(here.iter().any(|l| l.starts_with(&format!("{outside}|'外面的'|2|"))), "{here:?}");
    // A record's release, as there.
    ok(&app, &builder(), "update_record", json!({"id": member, "data": {"stars": 2}, "note": "x"}));
    publish_all(&app);
    // A definition: the table there follows it, the row held back as it was.
    ok(&app, &builder(), "update_collection", json!({"name": "notes", "note": "x", "add_fields": [{"name": "mood", "title": "心情", "type": "text", "default": "好"}]}));
    publish_all(&app);
    assert_eq!(columns_there(&dir, "notes"), columns_of(&live_def(&app, "notes")));
    assert_eq!(kept_def(&dir, "notes"), Some(live_def(&app, "notes")));
    let (here, there) = alike(&app, &dir, "notes", &[two]);
    assert_eq!(here, there);
    assert!(here.iter().any(|l| l.starts_with(&format!("{member}|'会员的'|2|"))) && here.iter().all(|l| l.contains("|'好'|")), "{here:?}");
    assert_eq!(held_ids(&app), [two]);
    assert_eq!(count(&app_db(&dir), &format!("SELECT count(*) FROM notes WHERE id = {two} AND tags = '[\"丙\"]'")), 1);
    // Another program's change of the new field is copied in.
    app_db(&dir).execute("UPDATE notes SET mood = '坏' WHERE id = ?1", [outside]).unwrap();
    moved::catch_up(&app.system("site").unwrap()).unwrap();
    let (here, there) = alike(&app, &dir, "notes", &[two]);
    assert_eq!(here, there);
    assert!(here.iter().any(|l| l.starts_with(&format!("{outside}|'外面的'|")) && l.contains("|'坏'|")), "{here:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_collection_published_new_on_a_moved_system_makes_its_table_there_with_no_record_in_the_release() {
    let dir = dir();
    let (app, _) = site(&dir);
    moved::move_in(&app.system("site").unwrap()).unwrap();
    let log = count(&app_db(&dir), "SELECT coalesce(max(n), 0) FROM _hc_changes");
    ok(&app, &builder(), "create_collection", json!({"name": "posts", "title": "文章", "read": "public", "note": "x", "indexes": [["kind", "name"]], "fields": [
        {"name": "name", "title": "名字", "type": "text", "required": true}, {"name": "code", "title": "编号", "type": "text", "unique": true},
        {"name": "kind", "title": "类别", "type": "select", "options": ["甲", "乙"], "index": true}, {"name": "about", "title": "关于", "type": "relation", "target": "notes"}]}));
    publish_all(&app);
    let def = live_def(&app, "posts");
    assert_eq!(columns_there(&dir, "posts"), columns_of(&def));
    assert_eq!(kept_def(&dir, "posts"), Some(def));
    assert_eq!(on_table(&dir, "index", "posts"), ["hc:posts:code", "hc:posts:kind", "hc:posts:kind+name"]);
    let mut triggers: Vec<String> = LOG_TRIGGERS.iter().chain(&["roomin", "roomup"]).map(|t| format!("_hc_{t}_posts")).collect();
    triggers.sort();
    assert_eq!(on_table(&dir, "trigger", "posts"), triggers);
    assert_eq!(count(&app_db(&dir), "SELECT coalesce(max(n), 0) FROM _hc_changes"), log, "the release wrote lines in the log");
    // Another program's first row takes an id past every one here, and goes live.
    let top = count(&app.conn(), "SELECT max(id) FROM records");
    let first: i64 = app_db(&dir).query_row("INSERT INTO posts(name, kind) VALUES ('外面的', '甲') RETURNING id", [], |r| r.get(0)).unwrap();
    assert!(first > top, "{first} <= {top}");
    moved::catch_up(&app.system("site").unwrap()).unwrap();
    // A record made here goes there.
    ok(&app, &builder(), "create_record", json!({"collection": "posts", "data": {"name": "后台的", "kind": "乙"}, "note": "x"}));
    publish_all(&app);
    let (here, there) = alike(&app, &dir, "posts", &[]);
    assert_eq!(here, there);
    assert_eq!(here.len(), 2, "{here:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_new_collection_with_its_records_and_a_migration_goes_there_in_one_release() {
    let dir = dir();
    let (app, _) = site(&dir);
    moved::move_in(&app.system("site").unwrap()).unwrap();
    ok(&app, &builder(), "create_collection", json!({"name": "posts", "title": "文章", "read": "public", "note": "x", "fields": [{"name": "name", "title": "名字", "type": "text"}]}));
    for name in ["一", "二"] {
        ok(&app, &builder(), "create_record", json!({"collection": "posts", "data": {"name": name}, "note": "x"}));
    }
    ok(&app, &builder(), "write_site_file", json!({"path": "_server/migrations/001-extra.sql", "content": "CREATE TABLE extra(n INTEGER);", "note": "t"}));
    publish_all(&app);
    let (here, there) = alike(&app, &dir, "posts", &[]);
    assert_eq!(here, there);
    assert_eq!(here.len(), 2, "{here:?}");
    assert_eq!(count(&app_db(&dir), "SELECT count(*) FROM sqlite_master WHERE name = 'extra'"), 1);
    assert_eq!(kept_def(&dir, "posts"), Some(live_def(&app, "posts")));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_new_collection_named_as_a_table_the_system_has_there_is_refused_and_nothing_changes() {
    let dir = dir();
    let (app, _) = site(&dir);
    moved::move_in(&app.system("site").unwrap()).unwrap();
    app_db(&dir).execute_batch("CREATE TABLE orders(x TEXT); INSERT INTO orders VALUES ('mine');").unwrap();
    ok(&app, &builder(), "create_collection", json!({"name": "orders", "title": "订单", "note": "x", "fields": [{"name": "name", "title": "名字", "type": "text"}]}));
    let e = err(&app, &builder(), "publish", json!({"note": "n"}));
    assert!(e.contains("orders") && e.contains("已经有一张"), "{e}");
    assert!(pending(&app).contains(&"collection:orders".to_string()), "{:?}", pending(&app));
    assert_eq!(columns_there(&dir, "orders"), ["x"]);
    assert_eq!(kept_def(&dir, "orders"), None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_index_changed_on_a_moved_system_changes_its_table_there_and_nothing_else() {
    let dir = dir();
    let (app, _) = site(&dir);
    moved::move_in(&app.system("site").unwrap()).unwrap();
    let before = alike(&app, &dir, "notes", &[]);
    let log = count(&app_db(&dir), "SELECT coalesce(max(n), 0) FROM _hc_changes");
    ok(&app, &builder(), "update_collection", json!({"name": "notes", "note": "x", "change_fields": [{"name": "stars", "index": true}], "indexes": [["done", "stars"]]}));
    publish_all(&app);
    assert_eq!(on_table(&dir, "index", "notes"), ["hc:notes:done+stars", "hc:notes:stars", "hc:notes:title"]);
    assert_eq!(shape(&dir, "notes"), shape_made_new(&app, "notes"));
    assert_eq!(kept_def(&dir, "notes"), Some(live_def(&app, "notes")));
    assert_eq!(alike(&app, &dir, "notes", &[]), before);
    assert_eq!(count(&app_db(&dir), "SELECT coalesce(max(n), 0) FROM _hc_changes"), log, "the release wrote lines in the log");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fields_added_taken_away_renamed_and_brought_back_on_a_moved_system_change_its_table_and_keep_every_row() {
    let dir = dir();
    let (app, _) = site(&dir);
    let sys = app.system("site").unwrap();
    moved::move_in(&sys).unwrap();
    let one = id_of(&app, "后台一");
    // A field cannot be renamed: `stars` goes and `score` comes, `done` goes, `mood` comes with a default.
    ok(&app, &builder(), "update_collection", json!({"name": "notes", "note": "x", "remove_fields": ["stars", "done"], "confirm": 3,
        "add_fields": [{"name": "score", "title": "分数", "type": "number"}, {"name": "mood", "title": "心情", "type": "text", "default": "好"}]}));
    publish_all(&app);
    assert_eq!(columns_there(&dir, "notes"), columns_of(&live_def(&app, "notes")));
    assert_eq!(kept_def(&dir, "notes"), Some(live_def(&app, "notes")));
    let (here, there) = alike(&app, &dir, "notes", &[]);
    assert_eq!(here, there);
    assert_eq!(here.len(), 3, "{here:?}");
    assert!(here.iter().all(|l| l.contains("|'好'|")), "{here:?}");
    assert_eq!(shape(&dir, "notes"), shape_made_new(&app, "notes"));
    // A field taken away keeps its values in the harness, as anywhere: brought back, it has them on both sides.
    ok(&app, &builder(), "update_collection", json!({"name": "notes", "note": "x", "add_fields": [{"name": "stars", "title": "评分", "type": "number"}]}));
    publish_all(&app);
    let (here, there) = alike(&app, &dir, "notes", &[]);
    assert_eq!(here, there);
    assert_eq!(count(&app_db(&dir), &format!("SELECT count(*) FROM notes WHERE id = {one} AND stars = 5")), 1, "{there:?}");
    assert_eq!(shape(&dir, "notes"), shape_made_new(&app, "notes"));
    // The table's triggers know the new fields: another program's change of one is copied in, its version raised.
    let version = count(&app.conn(), &format!("SELECT version FROM records WHERE id = {one}"));
    app_db(&dir).execute("UPDATE notes SET mood = '坏' WHERE id = ?1", [one]).unwrap();
    moved::catch_up(&sys).unwrap();
    let (here, there) = alike(&app, &dir, "notes", &[]);
    assert_eq!(here, there);
    assert_eq!(count(&app.conn(), &format!("SELECT version FROM records WHERE id = {one} AND json_extract(published, '$.mood') = '坏'")), version + 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A moved site whose notes have a plain text field `memo` holding what rich text writes otherwise (after a builder
/// the release is published again as, at start); drafts waiting that make it rich text and change the member's record.
/// Its records' ids: (one, two, member).
fn memo_site(dir: &Path) -> (Shared, i64, i64, i64) {
    let (app, _) = site(dir);
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    ok(&app, &builder(), "update_collection", json!({"name": "notes", "note": "x", "add_fields": [{"name": "memo", "title": "备注", "type": "text"}]}));
    let (one, two, member) = (id_of(&app, "后台一"), id_of(&app, "后台二"), id_of(&app, "会员的"));
    for (id, memo) in [(one, "a<b"), (two, "c&d")] {
        ok(&app, &builder(), "update_record", json!({"id": id, "data": {"memo": memo}, "note": "x"}));
    }
    publish_all(&app);
    moved::move_in(&app.system("site").unwrap()).unwrap();
    ok(&app, &builder(), "update_collection", json!({"name": "notes", "note": "x", "change_fields": [{"name": "memo", "type": "richtext"}]}));
    ok(&app, &builder(), "update_record", json!({"id": member, "data": {"stars": 1}, "note": "x"}));
    (app, one, two, member)
}

/// Records `ids`' memo here and there.
fn memos(app: &Shared, dir: &Path, ids: &[i64]) -> Vec<(String, String)> {
    ids.iter()
        .map(|id| {
            let here: String = app.conn().query_row("SELECT json_extract(published, '$.memo') FROM records WHERE id = ?1", [id], |r| r.get(0)).unwrap();
            (here, app_db(dir).query_row("SELECT memo FROM notes WHERE id = ?1", [id], |r| r.get(0)).unwrap())
        })
        .collect()
}

/// Each memo converted once, on both sides.
fn once() -> Vec<(String, String)> {
    [("a&lt;b", "a&lt;b"), ("c&amp;d", "c&amp;d")].iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
}

/// The child of `a_retyped_field_converts_each_value_once_also_when_the_release_stopped_between_its_two_commits`: the
/// waiting release, stopped by `HC_TEST_OWNCOLL_CRASH` right after the system's database committed.
#[test]
#[ignore]
fn child_publishes_a_definition() {
    let Ok(dir) = std::env::var("HC_TEST_OWNCOLL_DIR") else { return };
    let app = open(Path::new(&dir));
    let _ = cms_harness::tools::call(&app, &builder(), "publish", json!({"note": "半路的结构"}));
    unreachable!("stopped between the two commits");
}

/// `memo_site`, its release stopped between the two commits; the app opened again, before its start.
fn a_definition_stopped(dir: &Path) -> (Shared, i64, i64, i64) {
    let (one, two, member) = {
        let (_, one, two, member) = memo_site(dir);
        (one, two, member)
    };
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child_publishes_a_definition", "--ignored", "--nocapture", "--test-threads=1"])
        .env("HC_TEST_OWNCOLL_DIR", dir)
        .env("HC_TEST_OWNCOLL_CRASH", "between")
        .output()
        .unwrap();
    assert!(!out.status.success(), "the child was to stop: {}", String::from_utf8_lossy(&out.stderr));
    assert!(!String::from_utf8_lossy(&out.stderr).contains("unreachable"), "it stopped inside the release: {}", String::from_utf8_lossy(&out.stderr));
    let app = open(dir);
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM releases WHERE note = '半路的结构'"), 0);
    assert!(kept_def(dir, "notes").unwrap().fields.iter().any(|f| f.name == "memo" && f.kind == cms_harness::schema::FieldType::Richtext));
    (app, one, two, member)
}

#[test]
fn a_retyped_field_converts_each_value_once_also_when_the_release_stopped_between_its_two_commits() {
    let dir = dir();
    let (app, one, two, _) = memo_site(&dir);
    publish_all(&app);
    assert_eq!(memos(&app, &dir, &[one, two]), once());
    assert_eq!(shape(&dir, "notes"), shape_made_new(&app, "notes"));
    let (here, there) = alike(&app, &dir, "notes", &[]);
    assert_eq!(here, there);
    let _ = std::fs::remove_dir_all(&dir);

    // Stopped between the two commits: the next start finishes it, each value converted once.
    let dir = self::dir();
    let (app, one, two, member) = a_definition_stopped(&dir);
    systems::starting(&app);
    assert_eq!(pending(&app), Vec::<String>::new());
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM releases WHERE note = '半路的结构'"), 1);
    assert_eq!(memos(&app, &dir, &[one, two]), once());
    let (here, there) = alike(&app, &dir, "notes", &[]);
    assert_eq!(here, there);
    assert!(here.iter().any(|l| l.starts_with(&format!("{member}|'会员的'|1|"))), "{here:?}");
    systems::starting(&app);
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM releases WHERE note = '半路的结构'"), 1);
    assert_eq!(alike(&app, &dir, "notes", &[]), (here.clone(), here));
    let _ = std::fs::remove_dir_all(&dir);

    // Its definition changed again before the start: not published again; published later, converted once still.
    let dir = self::dir();
    let (app, one, two, _) = a_definition_stopped(&dir);
    ok(&app, &builder(), "update_collection", json!({"name": "notes", "note": "x", "add_fields": [{"name": "extra", "title": "另外", "type": "text"}]}));
    systems::starting(&app);
    assert!(pending(&app).contains(&"collection:notes".to_string()), "{:?}", pending(&app));
    publish_all(&app);
    assert_eq!(memos(&app, &dir, &[one, two]), once());
    assert_eq!(columns_there(&dir, "notes"), columns_of(&live_def(&app, "notes")));
    let (here, there) = alike(&app, &dir, "notes", &[]);
    assert_eq!(here, there);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_field_made_unique_and_not_retyped_or_given_other_rules_on_a_moved_system_leaves_its_table_as_one_made_new() {
    let dir = dir();
    let (app, _) = site(&dir);
    moved::move_in(&app.system("site").unwrap()).unwrap();
    let changes = [
        // The only unique field made not unique: its index and the two triggers that keep room for it go.
        json!({"change_fields": [{"name": "title", "unique": false}]}),
        // Two made unique.
        json!({"change_fields": [{"name": "title", "unique": true}, {"name": "stars", "unique": true}]}),
        // One of two made not unique, and rules that are not the column's: required, a default, options, a title.
        json!({"change_fields": [{"name": "stars", "unique": false, "required": true, "title": "星"}, {"name": "done", "default": true}, {"name": "tags", "options": ["甲", "乙", "丙"]}]}),
        // A number made text: its column there made again (SQLite changes no column's type), each value kept.
        json!({"change_fields": [{"name": "stars", "type": "text"}]}),
    ];
    for change in changes {
        let mut args = change.clone();
        args["name"] = json!("notes");
        args["note"] = json!("x");
        ok(&app, &builder(), "update_collection", args);
        publish_all(&app);
        assert_eq!(shape(&dir, "notes"), shape_made_new(&app, "notes"), "{change}");
        assert_eq!(kept_def(&dir, "notes"), Some(live_def(&app, "notes")));
        let (here, there) = alike(&app, &dir, "notes", &[]);
        assert_eq!(here, there, "{change}");
        assert_eq!(here.len(), 3);
    }
    assert_eq!(count(&app_db(&dir), "SELECT count(*) FROM notes WHERE typeof(stars) = 'text'"), 3);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_row_held_back_there_stays_as_it_is_through_a_definition_change_and_goes_live_with_one_that_lets_it() {
    let dir = dir();
    let (app, _) = site(&dir);
    let sys = app.system("site").unwrap();
    moved::move_in(&sys).unwrap();
    let two = id_of(&app, "后台二");
    let c = app_db(&dir);
    c.execute("UPDATE notes SET tags = '[\"丙\"]' WHERE id = ?1", [two]).unwrap();
    moved::catch_up(&sys).unwrap();
    assert_eq!(held_ids(&app), [two]);
    let row = |id: i64| -> String {
        app_db(&dir).query_row("SELECT concat_ws('|', title, stars, tags, _version, _updated_at) FROM notes WHERE id = ?1", [id], |r| r.get(0)).unwrap()
    };
    let (raw, live) = (row(two), alike(&app, &dir, "notes", &[two]).0);
    // A change that does not let it in: published, and the row there as another program left it, held.
    ok(&app, &builder(), "update_collection", json!({"name": "notes", "note": "x", "add_fields": [{"name": "memo", "title": "备注", "type": "text"}]}));
    publish_all(&app);
    assert_eq!(held_ids(&app), [two]);
    assert_eq!(row(two), raw);
    let (here, there) = alike(&app, &dir, "notes", &[two]);
    assert_eq!(here, there);
    assert_eq!(here.len(), live.len());
    let tags_here = |id: i64| -> String { app.conn().query_row("SELECT json_extract(published, '$.tags') FROM records WHERE id = ?1", [id], |r| r.get(0)).unwrap() };
    assert_eq!(tags_here(two), "[\"甲\"]");
    // One that lets it in: it goes live with the release.
    ok(&app, &builder(), "update_collection", json!({"name": "notes", "note": "x", "change_fields": [{"name": "tags", "options": ["甲", "乙", "丙"]}]}));
    publish_all(&app);
    assert!(held_ids(&app).is_empty(), "{:?}", held_ids(&app));
    let (here, there) = alike(&app, &dir, "notes", &[]);
    assert_eq!(here, there);
    assert!(here.iter().any(|l| l.starts_with(&format!("{two}|'后台二'|4|NULL|'[\"丙\"]'|"))), "{here:?}");
    // A field made unique over values a held row repeats there: refused in words, nothing changes.
    c.execute("INSERT INTO notes(title, stars, tags) VALUES ('重复', 5, '[\"丁\"]')", []).unwrap();
    moved::catch_up(&sys).unwrap();
    assert_eq!(held_ids(&app).len(), 1);
    let before = (alike(&app, &dir, "notes", &held_ids(&app)), kept_def(&dir, "notes"), on_table(&dir, "index", "notes"));
    ok(&app, &builder(), "update_collection", json!({"name": "notes", "note": "x", "change_fields": [{"name": "stars", "unique": true}]}));
    let e = err(&app, &builder(), "publish", json!({"note": "n"}));
    assert!(e.contains("stars") && e.contains('5'), "{e}");
    assert_eq!((alike(&app, &dir, "notes", &held_ids(&app)), kept_def(&dir, "notes"), on_table(&dir, "index", "notes")), before);
    assert!(pending(&app).contains(&"collection:notes".to_string()));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_collection_deleted_on_a_moved_system_keeps_its_table_there_and_comes_back_whole() {
    let dir = dir();
    let (app, _) = site(&dir);
    let sys = app.system("site").unwrap();
    moved::move_in(&sys).unwrap();
    ok(&app, &builder(), "create_collection", json!({"name": "posts", "title": "文章", "read": "public", "note": "x", "fields": [{"name": "name", "title": "名字", "type": "text"}]}));
    ok(&app, &builder(), "create_record", json!({"collection": "posts", "data": {"name": "甲"}, "note": "x"}));
    publish_all(&app);
    ok(&app, &builder(), "delete_collection", json!({"name": "posts", "confirm": 1, "note": "x"}));
    publish_all(&app);
    // Off the site; there, the table, its rows and its definition as they were.
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM collections WHERE name = 'posts' AND deleted = 1"), 1);
    assert_eq!(count(&app_db(&dir), "SELECT count(*) FROM posts WHERE name = '甲'"), 1);
    assert!(kept_def(&dir, "posts").is_some());
    // Another program goes on writing it, and the harness on releasing the rest.
    app_db(&dir).execute("INSERT INTO posts(name) VALUES ('外面的')", []).unwrap();
    moved::catch_up(&sys).unwrap();
    ok(&app, &builder(), "update_record", json!({"id": id_of(&app, "后台一"), "data": {"stars": 1}, "note": "x"}));
    publish_all(&app);
    // Brought back: every row, the one written meanwhile too.
    let v = ok(&app, &reader(), "list_versions", json!({"target": "collection:posts"}));
    ok(&app, &builder(), "restore_version", json!({"target": "collection:posts", "version_id": v[1]["id"], "note": "恢复"}));
    publish_all(&app);
    let (here, there) = alike(&app, &dir, "posts", &[]);
    assert_eq!(here, there);
    assert_eq!(here.len(), 2, "{here:?}");
    // And moved back, all of it.
    moved::move_out(&sys).unwrap();
    assert_eq!(count(&app.conn(), "SELECT count(*) FROM records WHERE collection = 'posts' AND published IS NOT NULL"), 2);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_collection_deleted_then_restored_with_other_fields_on_a_moved_system_ends_alike_on_both_sides() {
    let dir = dir();
    let (app, _) = site(&dir);
    let sys = app.system("site").unwrap();
    moved::move_in(&sys).unwrap();
    let fields = json!([{"name": "name", "title": "名字", "type": "text"}, {"name": "n", "title": "数", "type": "number"}]);
    ok(&app, &builder(), "create_collection", json!({"name": "posts", "title": "文章", "read": "public", "note": "x", "fields": fields}));
    ok(&app, &builder(), "create_record", json!({"collection": "posts", "data": {"name": "甲", "n": 1}, "note": "x"}));
    publish_all(&app);
    ok(&app, &builder(), "delete_collection", json!({"name": "posts", "confirm": 1, "note": "x"}));
    publish_all(&app);
    // Written there while it was deleted.
    app_db(&dir).execute("INSERT INTO posts(name, n) VALUES ('外面的', 2)", []).unwrap();
    moved::catch_up(&sys).unwrap();
    // Its name is not free, as with the content in data.db: it is restored, then changed.
    let e = err(&app, &builder(), "create_collection", json!({"name": "posts", "title": "文章", "note": "x", "fields": fields}));
    assert!(e.contains("已删除"), "{e}");
    let v = ok(&app, &reader(), "list_versions", json!({"target": "collection:posts"}));
    ok(&app, &builder(), "restore_version", json!({"target": "collection:posts", "version_id": v[1]["id"], "note": "恢复"}));
    publish_all(&app);
    ok(&app, &builder(), "update_collection", json!({"name": "posts", "note": "x", "remove_fields": ["n"], "confirm": 2, "add_fields": [{"name": "code", "title": "编号", "type": "text", "unique": true}]}));
    ok(&app, &builder(), "create_record", json!({"collection": "posts", "data": {"name": "乙", "code": "b"}, "note": "x"}));
    publish_all(&app);
    assert_eq!(kept_def(&dir, "posts"), Some(live_def(&app, "posts")));
    assert_eq!(shape(&dir, "posts"), shape_made_new(&app, "posts"));
    let (here, there) = alike(&app, &dir, "posts", &[]);
    assert_eq!(here, there);
    assert_eq!(here.len(), 3, "{here:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn another_programs_index_trigger_and_view_on_a_collection_table_stay_and_one_on_a_field_taken_away_stops_the_release() {
    let dir = dir();
    let (app, _) = site(&dir);
    moved::move_in(&app.system("site").unwrap()).unwrap();
    app_db(&dir)
        .execute_batch(
            "CREATE INDEX mine ON notes(stars); CREATE VIEW best AS SELECT title FROM notes WHERE stars > 4; CREATE TABLE seen(t TEXT);
             CREATE TRIGGER mine_seen AFTER INSERT ON notes BEGIN INSERT INTO seen VALUES (new.title); END;",
        )
        .unwrap();
    ok(&app, &builder(), "update_collection", json!({"name": "notes", "note": "x", "add_fields": [{"name": "memo", "title": "备注", "type": "text"}]}));
    publish_all(&app);
    assert_eq!(columns_there(&dir, "notes"), columns_of(&live_def(&app, "notes")));
    assert!(on_table(&dir, "index", "notes").contains(&"mine".to_string()) && on_table(&dir, "trigger", "notes").contains(&"mine_seen".to_string()));
    assert_eq!(count(&app_db(&dir), "SELECT count(*) FROM best"), 2);
    ok(&app, &builder(), "create_record", json!({"collection": "notes", "data": {"title": "新的"}, "note": "x"}));
    publish_all(&app);
    assert_eq!(count(&app_db(&dir), "SELECT count(*) FROM seen WHERE t = '新的'"), 1);
    // Taking away a field another program's index is on: refused in words, nothing changes.
    let before = (columns_there(&dir, "notes"), kept_def(&dir, "notes"));
    ok(&app, &builder(), "update_collection", json!({"name": "notes", "note": "x", "remove_fields": ["stars"], "confirm": 3}));
    let e = err(&app, &builder(), "publish", json!({"note": "n"}));
    assert!(e.contains("stars") && e.contains("别的程序"), "{e}");
    assert_eq!((columns_there(&dir, "notes"), kept_def(&dir, "notes")), before);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_change_another_program_made_there_just_before_a_definition_release_is_converted_with_the_rest() {
    let dir = dir();
    let (app, one, two, _) = memo_site(&dir);
    // Not looked at here yet: the release copies it in first, and converts it as it converts the others.
    app_db(&dir).execute("UPDATE notes SET memo = 'x<y' WHERE id = ?1", [one]).unwrap();
    publish_all(&app);
    assert_eq!(memos(&app, &dir, &[one, two]), [("x&lt;y".to_string(), "x&lt;y".to_string()), ("c&amp;d".to_string(), "c&amp;d".to_string())]);
    let (here, there) = alike(&app, &dir, "notes", &[]);
    assert_eq!(here, there);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A catch-up that keeps failing (a collection's table renamed there) is said once, in the server's log and in
/// `own_failed` alike, then at most once a minute (here 300 ms) while it keeps failing, and once when it goes
/// through: never at every look. In a child process, whose log this reads; data.db counts each write of
/// `own_failed`.
#[test]
fn a_catch_up_that_keeps_failing_is_said_once_then_once_a_minute_then_once_it_goes_through() {
    let dir = dir();
    {
        let (app, _) = site(&dir);
        moved::move_in(&app.system("site").unwrap()).unwrap();
        app.conn()
            .execute_batch(
                "CREATE TABLE said(n INTEGER);
                 CREATE TRIGGER said_i AFTER INSERT ON site_settings WHEN new.key = 'own_failed' BEGIN INSERT INTO said VALUES (1); END;
                 CREATE TRIGGER said_u AFTER UPDATE ON site_settings WHEN new.key = 'own_failed' BEGIN INSERT INTO said VALUES (1); END;",
            )
            .unwrap();
    }
    app_db(&dir).execute_batch("INSERT INTO notes(title, stars) VALUES ('外面', 1); ALTER TABLE notes RENAME TO notes_away").unwrap();
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child_looks_that_keep_failing", "--ignored", "--nocapture", "--test-threads=1"])
        .env("HC_TEST_OWNCOLL_DIR", &dir)
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(out.status.success(), "{log}");
    let e = log.lines().find_map(|l| l.strip_prefix("first: ")).unwrap_or_else(|| panic!("{log}")).to_string();
    let (looks, ms): (usize, u128) = log
        .lines()
        .find_map(|l| {
            let (n, ms) = l.strip_prefix("looks: ")?.split_once(" in ")?;
            Some((n.parse().ok()?, ms.trim_end_matches(" ms").parse().ok()?))
        })
        .unwrap_or_else(|| panic!("{log}"));
    // Said, whatever the error: a look that fails for another reason meanwhile (its time ran out, the Mac busy) is
    // said as one more that keeps failing.
    let said = log.lines().filter(|l| !l.starts_with("first: ") && l.contains("追不上")).count();
    assert!(log.lines().any(|l| l.contains("追不上了") && l.contains(e.as_str())), "{log}");
    let back = log.lines().filter(|l| l.contains("又追上了")).count();
    assert!(looks >= 50, "{looks} looks: {log}");
    assert!((2..=2 + usize::try_from(ms / 300).unwrap()).contains(&said), "said {said} times in {looks} looks over {ms} ms: {log}");
    assert_eq!(back, 1, "{log}");
    let data = Connection::open(dir.join("systems/site/data.db")).unwrap();
    assert_eq!(usize::try_from(count(&data, "SELECT count(*) FROM said")).unwrap(), said, "{log}");
    assert_eq!(count(&data, "SELECT count(*) FROM site_settings WHERE key = 'own_failed'"), 0);
    eprintln!("{looks} looks over {ms} ms, said {said} times and once back:\n{}", log.lines().filter(|l| l.contains("追不上") || l.contains("又追上了")).collect::<Vec<_>>().join("\n"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The child of `a_catch_up_that_keeps_failing_is_said_once_then_once_a_minute_then_once_it_goes_through`: looks
/// that fail for a second at least, 50 at least, then the table back and two that go through.
#[test]
#[ignore]
fn child_looks_that_keep_failing() {
    use std::time::{Duration, Instant};
    let Ok(dir) = std::env::var("HC_TEST_OWNCOLL_DIR") else { return };
    let dir = PathBuf::from(dir);
    let app = open(&dir);
    let sys = app.system("site").unwrap();
    moved::say_every_for_test(Duration::from_millis(300));
    let e = moved::catch_up(&sys).unwrap_err();
    eprintln!("first: {e}");
    let began = Instant::now();
    let mut looks = 1;
    while began.elapsed() < Duration::from_secs(1) || looks < 50 {
        assert!(!moved::settle_soon(&app.conn()));
        looks += 1;
        std::thread::sleep(Duration::from_millis(10));
    }
    let took = began.elapsed();
    app_db(&dir).execute_batch("ALTER TABLE notes_away RENAME TO notes").unwrap();
    assert!(moved::settle_soon(&app.conn()));
    assert!(moved::settle_soon(&app.conn()));
    eprintln!("looks: {looks} in {} ms", took.as_millis());
}
