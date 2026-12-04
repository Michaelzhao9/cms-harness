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

/// A site with a live collection `notes` (a unique title, a number, a list, a member's picture), two records written
/// in the admin and one a member sent; the member's id.
fn site(dir: &Path) -> (Shared, i64) {
    let app = open(dir);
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
         quote(json_extract(published, '$.pic'))) FROM records WHERE collection = 'notes' AND published IS NOT NULL ORDER BY id",
    );
    let app_db = app_db(dir);
    let there = match count(&app_db, "SELECT count(*) FROM sqlite_master WHERE name = 'notes'") {
        0 => vec![],
        _ => read(&app_db, "SELECT concat_ws('|', id, quote(title), quote(stars), _version, quote(_slug), quote(_owner), quote(pic)) FROM notes ORDER BY id"),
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
        moved::push(&conn).unwrap();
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
    // A write now touches data.db alone.
    access::update(&app.conn(), "notes", id, &json!({"stars": 1}), &Submitter::Member(member), None).unwrap();
    assert!(moved::move_out(&sys).unwrap_err().contains("本来就在"));

    // And in again, from what data.db has now.
    moved::move_in(&sys).unwrap();
    let (here, there) = both(&app, &dir);
    assert_eq!(here, there);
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
