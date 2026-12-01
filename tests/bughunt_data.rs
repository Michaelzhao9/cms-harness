//! What a read-through of the data layer found: a copy of an environment that leaves a collection out of search,
//! taking a release back when it changed, deleted or first wrote something that is not a record, a new address
//! that waits with its draft, a write refused half-way, and two values the engines read differently.

mod common;

use cms_harness::convert::copy_all;
use cms_harness::db::Connection;
use cms_harness::{store, Shared};
use common::*;
use serde_json::{json, Value};

/// A `pages` collection with a title, and whatever else is asked for.
fn pages(app: &Shared, extra: Value) {
    let mut def = json!({"name": "pages", "title": "页面", "read": "public", "note": "建", "fields": [{"name": "title", "title": "标题", "type": "text"}]});
    def.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    ok(app, &builder(), "create_collection", def);
}

fn page(app: &Shared, title: &str) -> i64 {
    ok(app, &builder(), "create_record", json!({"collection": "pages", "data": {"title": title}, "note": "写"}))["id"].as_i64().unwrap()
}

fn release(app: &Shared) -> i64 {
    publish_all(app)["release_id"].as_i64().unwrap()
}

fn undo(app: &Shared, release: i64) -> Value {
    ok(app, &builder(), "undo_release", json!({"release_id": release, "note": "撤回"}))
}

fn names(list: &Value) -> Vec<&str> {
    list.as_array().unwrap().iter().filter_map(Value::as_str).collect()
}

fn count(conn: &Connection, of: &str) -> i64 {
    conn.query_row(&format!("SELECT count(*) FROM {of}"), [], |r| r.get(0)).unwrap()
}

fn slug(app: &Shared, id: i64) -> Value {
    ok(app, &reader(), "get_record", json!({"id": id}))["slug"].clone()
}

#[test]
fn an_environment_with_a_collection_left_out_of_search_is_copied() {
    let app = app();
    pages(&app, json!({}));
    page(&app, "找得到的");
    ok(&app, &builder(), "create_collection", json!({"name": "readings", "title": "读数", "search": false, "note": "建",
        "fields": [{"name": "word", "title": "词", "type": "text"}]}));
    ok(&app, &builder(), "create_record", json!({"collection": "readings", "data": {"word": "zebra"}, "note": "写"}));
    publish_all(&app);
    let mut targets = vec![store::setup(Connection::open_in_memory().unwrap()).unwrap()];
    if let Ok(url) = std::env::var("HC_TEST_DATABASE_URL") {
        targets.push(store::setup(Connection::open_scratch(&url).unwrap()).unwrap());
    }
    for to in targets {
        copy_all(&app.conn(), &to, false).unwrap();
        assert_eq!((count(&to, "records WHERE published IS NOT NULL"), count(&to, "search"), count(&to, "search_skip")), (2, 1, 1));
    }

    // Over an environment that left the other collection out: what is searched follows what came in.
    let other = common::app();
    pages(&other, json!({"search": false}));
    page(&other, "原来不搜的");
    publish_all(&other);
    copy_all(&app.conn(), &other.conn(), true).unwrap();
    {
        let to = other.conn();
        assert_eq!((count(&to, "search"), count(&to, "search_skip")), (1, 1));
    }
    assert_eq!(ok(&other, &builder(), "search", json!({"q": "找得到的"})).as_array().map(Vec::len), Some(1));
}

#[test]
fn a_release_that_changed_a_collection_is_taken_back() {
    let app = app();
    pages(&app, json!({}));
    page(&app, "一页");
    publish_all(&app);
    ok(&app, &builder(), "update_collection", json!({"name": "pages", "add_fields": [{"name": "lead", "title": "导语", "type": "text"}], "note": "加导语"}));
    let undone = undo(&app, release(&app));
    assert_eq!((names(&undone["put_back"]), names(&undone["left"])), (vec!["collection:pages"], vec![]), "{undone}");
    ok(&app, &builder(), "publish", json!({"targets": undone["publish_targets"], "note": "撤回"}));
    let now = ok(&app, &reader(), "get_collection", json!({"name": "pages"}));
    assert_eq!((now["status"].as_str(), now["definition"]["fields"].as_array().map(Vec::len)), (Some("published"), Some(1)), "{now}");
}

#[test]
fn a_release_that_deleted_a_collection_is_taken_back() {
    let app = app();
    pages(&app, json!({}));
    page(&app, "一页");
    publish_all(&app);
    ok(&app, &builder(), "delete_collection", json!({"name": "pages", "confirm": 1, "note": "不要了"}));
    let undone = undo(&app, release(&app));
    assert_eq!((names(&undone["put_back"]), names(&undone["left"])), (vec!["collection:pages"], vec![]), "{undone}");
    ok(&app, &builder(), "publish", json!({"targets": undone["publish_targets"], "note": "撤回"}));
    let live = ok(&app, &reader(), "query_records", json!({"collection": "pages", "live": true}));
    assert_eq!(live["total"], 1, "its records are live again: {live}");
}

#[test]
fn a_release_that_made_a_collection_deleted_since_leaves_it_deleted() {
    let app = app();
    pages(&app, json!({}));
    let made = release(&app);
    ok(&app, &builder(), "delete_collection", json!({"name": "pages", "note": "不要了"}));
    publish_all(&app);
    let undone = undo(&app, made);
    assert_eq!((names(&undone["put_back"]), names(&undone["left"])), (vec![], vec!["collection:pages"]), "{undone}");
    assert!(ok(&app, &reader(), "list_pending", json!({})).as_array().unwrap().is_empty(), "nothing waits: it is deleted already");
}

#[test]
fn a_release_that_first_wrote_the_notes_is_taken_back_but_for_them() {
    let app = app();
    pages(&app, json!({}));
    ok(&app, &builder(), "set_site_notes", json!({"text": "这个站卖手工陶瓷。", "note": "备忘"}));
    let undone = undo(&app, release(&app));
    assert_eq!((names(&undone["put_back"]), names(&undone["left"])), (vec!["collection:pages"], vec!["notes"]), "{undone}");
}

#[test]
fn a_new_address_waits_with_the_draft_and_goes_with_it() {
    let app = app();
    pages(&app, json!({}));
    let id = page(&app, "old");
    publish_all(&app);
    let update = |args: Value| ok(&app, &builder(), "update_record", args);
    // Written again without the address: the address still waits.
    update(json!({"id": id, "data": {}, "slug": "moved", "note": "改网址"}));
    update(json!({"id": id, "data": {"title": "new"}, "note": "改标题"}));
    assert_eq!(slug(&app, id), "moved");
    publish_all(&app);
    assert_eq!(app.conn().query_row("SELECT slug FROM records WHERE id = ?1", [id], |r| r.get::<_, String>(0)).unwrap(), "moved");
    // Dropped with the draft, and free for another record.
    update(json!({"id": id, "data": {}, "slug": "again", "note": "改网址"}));
    ok(&app, &builder(), "discard_draft", json!({"target": format!("record:{id}")}));
    assert_eq!(slug(&app, id), "moved");
    let other = page(&app, "other");
    publish_all(&app);
    update(json!({"id": other, "data": {}, "slug": "again", "note": "改网址"}));
    // One left behind by a draft dropped before this was so does not come back with the next draft.
    app.conn().execute("UPDATE records SET draft_slug = 'stale' WHERE id = ?1", [id]).unwrap();
    update(json!({"id": id, "data": {"title": "newer"}, "note": "改标题"}));
    assert_eq!(slug(&app, id), "moved");
}

#[test]
fn a_record_refused_for_its_address_is_not_written() {
    let app = app();
    pages(&app, json!({}));
    let total = |app: &Shared| ok(app, &reader(), "query_records", json!({"collection": "pages"}))["total"].clone();
    let said = err(&app, &builder(), "create_record", json!({"collection": "pages", "data": {"title": "一页"}, "slug": "a b", "note": "写"}));
    assert!(said.contains("不合法"), "{said}");
    assert_eq!(total(&app), 0, "nothing was added");
    ok(&app, &builder(), "create_record", json!({"collection": "pages", "data": {"title": "一页"}, "slug": "one", "note": "写"}));
    let other = page(&app, "另一页");
    publish_all(&app);
    let said = err(&app, &builder(), "update_record", json!({"id": other, "data": {"title": "改了"}, "slug": "one", "note": "改"}));
    assert!(said.contains("已经被"), "{said}");
    assert_eq!(ok(&app, &reader(), "get_record", json!({"id": other}))["status"], "published", "nothing was changed");
}

#[test]
fn text_with_a_nul_character_is_refused() {
    let app = app();
    pages(&app, json!({}));
    let said = err(&app, &builder(), "create_record", json!({"collection": "pages", "data": {"title": "a\u{0}b"}, "note": "写"}));
    assert!(said.contains("U+0000"), "{said}");
}

#[test]
fn the_live_view_without_a_value_of_many_holds_only_what_is_live() {
    let app = app();
    pages(&app, json!({"fields": [{"name": "title", "title": "标题", "type": "text"},
        {"name": "tags", "title": "标签", "type": "select", "multiple": true, "options": ["a", "b"]}]}));
    let tagged = |title: &str, tag: &str| ok(&app, &builder(), "create_record", json!({"collection": "pages", "data": {"title": title, "tags": [tag]}, "note": "写"}));
    tagged("线上的", "a");
    publish_all(&app);
    tagged("只有草稿", "a");
    let found = ok(&app, &reader(), "query_records", json!({"collection": "pages", "live": true, "filter": {"tags": {"ne": "b"}}}));
    assert_eq!((found["total"].as_i64(), found["items"].as_array().map(Vec::len)), (Some(1), Some(1)), "{found}");
}

#[test]
fn a_relation_field_becomes_another_type() {
    let app = app();
    pages(&app, json!({}));
    ok(&app, &builder(), "create_collection", json!({"name": "books", "title": "书", "note": "建", "fields": [
        {"name": "title", "title": "书名", "type": "text"}, {"name": "about", "title": "讲哪一页", "type": "relation", "target": "pages"}]}));
    ok(&app, &builder(), "update_collection", json!({"name": "books", "change_fields": [{"name": "about", "type": "text"}], "note": "改成文字"}));
    let def = ok(&app, &reader(), "get_collection", json!({"name": "books"}))["definition"].clone();
    assert_eq!((def["fields"][1]["type"].as_str(), def["fields"][1]["target"].is_null()), (Some("text"), true), "{def}");
}
