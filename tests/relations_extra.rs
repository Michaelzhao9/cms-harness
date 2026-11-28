mod common;
use common::*;
use serde_json::json;

fn coll(app: &cms_harness::Shared, name: &str, fields: serde_json::Value) {
    ok(app, &builder(), "create_collection", json!({ "name": name, "title": name, "note": "n", "fields": fields }));
}

fn rec(app: &cms_harness::Shared, collection: &str, data: serde_json::Value) -> i64 {
    ok(app, &editor(), "create_record", json!({ "collection": collection, "note": "n", "data": data }))["id"].as_i64().unwrap()
}

#[test]
fn every_id_of_a_multi_valued_relation_is_checked() {
    let app = app();
    coll(&app, "tags", json!([{ "name": "name", "title": "名称", "type": "text" }]));
    coll(&app, "posts", json!([{ "name": "tags", "title": "标签", "type": "relation", "target": "tags", "multiple": true }]));
    let (a, b) = (rec(&app, "tags", json!({ "name": "a" })), rec(&app, "tags", json!({ "name": "b" })));
    let post = rec(&app, "posts", json!({ "tags": [a, b] }));
    // Publish the structure, one tag and the post: the other tag is still a draft.
    let e = err(&app, &builder(), "publish", json!({ "note": "n",
        "targets": ["collection:tags", "collection:posts", format!("record:{a}"), format!("record:{post}")] }));
    assert!(e.contains(&format!("record:{b}")) && !e.contains(&format!("指向 record:{a}，")), "{e}");
    publish_all(&app);
}

#[test]
fn a_collection_cannot_go_live_pointing_at_an_unpublished_collection() {
    let app = app();
    coll(&app, "people", json!([{ "name": "name", "title": "姓名", "type": "text" }]));
    coll(&app, "posts", json!([{ "name": "author", "title": "作者", "type": "relation", "target": "people" }]));
    let e = err(&app, &builder(), "publish", json!({ "note": "n", "targets": ["collection:posts"] }));
    assert!(e.contains("collection:posts") && e.contains("people"), "{e}");
    assert_eq!(ok(&app, &reader(), "get_collection", json!({ "name": "posts" }))["status"], "draft");
}

#[test]
fn a_record_may_point_at_another_record_of_its_own_collection() {
    let app = app();
    coll(&app, "pages", json!([
        { "name": "title", "title": "标题", "type": "text" },
        { "name": "parent", "title": "上级", "type": "relation", "target": "pages" }
    ]));
    let home = rec(&app, "pages", json!({ "title": "首页" }));
    let about = rec(&app, "pages", json!({ "title": "关于", "parent": home }));
    publish_all(&app);
    // The parent cannot be deleted while the child still points at it.
    ok(&app, &editor(), "delete_record", json!({ "id": home, "note": "n" }));
    assert!(err(&app, &builder(), "publish", json!({ "note": "n" })).contains(&format!("record:{about}")));
}

#[test]
fn a_release_is_not_blocked_by_a_collection_it_did_not_touch() {
    let app = app();
    coll(&app, "people", json!([{ "name": "name", "title": "姓名", "type": "text" }]));
    coll(&app, "posts", json!([{ "name": "author", "title": "作者", "type": "relation", "target": "people" }]));
    news(&app);
    let p = rec(&app, "people", json!({ "name": "张" }));
    let post = rec(&app, "posts", json!({ "author": p }));
    publish_all(&app);
    // Simulate an old dangling reference in posts; a release that only touches news must still go through.
    app.conn().execute("UPDATE records SET published = '{\"author\": 9999}' WHERE id = ?1", [post]).unwrap();
    ok(&app, &editor(), "create_record", json!({ "collection": "news", "note": "n", "data": { "title": "A", "slug": "a" } }));
    assert_eq!(publish_all(&app)["published"].as_array().unwrap().len(), 1);
    // One more person breaks nobody's pointer either, so posts is not read again.
    rec(&app, "people", json!({ "name": "李" }));
    publish_all(&app);
    // Taking a person away is what could break one: posts is read, and the dangling reference is reported.
    ok(&app, &editor(), "delete_record", json!({ "id": p, "note": "n" }));
    assert!(err(&app, &builder(), "publish", json!({ "note": "n" })).contains(&format!("record:{post}")));
}

#[test]
fn a_target_in_the_wrong_collection_is_refused() {
    let app = app();
    coll(&app, "people", json!([{ "name": "name", "title": "姓名", "type": "text" }]));
    coll(&app, "posts", json!([{ "name": "author", "title": "作者", "type": "relation", "target": "people" }]));
    let p = rec(&app, "people", json!({ "name": "张" }));
    let post = rec(&app, "posts", json!({ "author": p }));
    publish_all(&app);
    // A draft that points at a posts record, slipped past the draft-time check.
    app.conn().execute("INSERT INTO records(collection, draft) VALUES('posts', ?1)", [format!("{{\"author\": {post}}}")]).unwrap();
    let e = err(&app, &builder(), "publish", json!({ "note": "n" }));
    assert!(e.contains(&format!("record:{post}")) && e.contains("people"), "{e}");
}

#[test]
fn the_collection_level_problem_names_both_ends() {
    let app = app();
    coll(&app, "people", json!([{ "name": "name", "title": "姓名", "type": "text" }]));
    coll(&app, "posts", json!([{ "name": "author", "title": "作者", "type": "relation", "target": "people" }]));
    publish_all(&app);
    ok(&app, &builder(), "delete_collection", json!({ "name": "people", "note": "n" }));
    let e = err(&app, &builder(), "publish", json!({ "note": "n" }));
    assert!(e.contains("collection:posts") && e.contains("collection:people") && e.contains("author"), "{e}");
}
