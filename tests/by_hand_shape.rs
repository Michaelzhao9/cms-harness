//! The shape of a kind of content, by hand: a field changed, taken away, pointed at another kind of content, put
//! in another place; a kind of content taken away; and who may read, add, change and remove its records, as a
//! few choices. Each form goes through the tool the chat uses and leaves a draft.
mod common;
use axum::http::StatusCode;
use common::*;
use serde_json::{json, Value};

async fn posted(app: &cms_harness::Shared, s: &(String, String), path: &str, fields: &[(&str, &str)]) -> String {
    let (status, headers, body) = post_form(app, path, Some(s), fields).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{path}: {body}");
    headers["location"].to_str().unwrap().to_string()
}

/// What the page a refusal sends the person back to says.
async fn refused(app: &cms_harness::Shared, s: &(String, String), path: &str, fields: &[(&str, &str)]) -> String {
    let back = posted(app, s, path, fields).await;
    assert!(back.contains("?error="), "{path} should have been refused: {back}");
    let said = back.split("error=").nth(1).unwrap().split('&').next().unwrap();
    percent_encoding::percent_decode_str(said).decode_utf8().unwrap().into_owned()
}

/// A kind of content `c1` (姓名 `f1`, 年级 `f2`, 备注 `f3`) made through the form, as a person would.
async fn signups(app: &cms_harness::Shared, s: &(String, String)) {
    let to = posted(app, s, "/admin/env/collection", &[("title", "报名表"), ("ft", "姓名"), ("fk", "text"), ("fo", ""), ("ft", "年级"), ("fk", "select"), ("fo", "一年级，二年级"), ("ft", "备注"), ("fk", "text"), ("fo", "")]).await;
    assert_eq!(to, "/admin/c/c1");
}

fn fields(app: &cms_harness::Shared, name: &str) -> Vec<Value> {
    ok(app, &reader(), "get_collection", json!({ "name": name }))["definition"]["fields"].as_array().unwrap().clone()
}

fn names(app: &cms_harness::Shared, name: &str) -> Vec<String> {
    fields(app, name).iter().map(|f| f["name"].as_str().unwrap().to_string()).collect()
}

#[tokio::test]
async fn a_field_is_changed_from_its_own_form() {
    let app = app();
    let s = admin_session(&app, "builder").await;
    signups(&app, &s).await;

    // What it is called, whether it must be filled in, and what a new record starts with.
    assert_eq!(posted(&app, &s, "/admin/c/c1/field/f1", &[("title", "学生姓名"), ("kind", "text"), ("required", "1"), ("default", "")]).await, "/admin/c/c1");
    assert_eq!(posted(&app, &s, "/admin/c/c1/field/f3", &[("title", "备注"), ("kind", "text"), ("default", "无")]).await, "/admin/c/c1");
    let f = fields(&app, "c1");
    assert_eq!((f[0]["title"].clone(), f[0]["required"].clone(), f[0]["default"].clone()), (json!("学生姓名"), json!(true), Value::Null));
    assert_eq!(f[2]["default"], json!("无"));
    // A tick taken off is taken off, and an emptied default goes.
    posted(&app, &s, "/admin/c/c1/field/f1", &[("title", "学生姓名"), ("kind", "text")]).await;
    posted(&app, &s, "/admin/c/c1/field/f3", &[("title", "备注"), ("kind", "text"), ("default", " ")]).await;
    let f = fields(&app, "c1");
    assert_eq!((f[0]["required"].clone(), f[2]["default"].clone()), (json!(false), Value::Null));

    // The choices of a list, one more of them; several may be picked.
    posted(&app, &s, "/admin/c/c1/field/f2", &[("title", "年级"), ("kind", "select"), ("options", "一年级、二年级\n三年级"), ("many", "1"), ("default", "")]).await;
    let f = fields(&app, "c1");
    assert_eq!((f[1]["options"].clone(), f[1]["multiple"].clone()), (json!(["一年级", "二年级", "三年级"]), json!(true)));

    // What it holds changes while every record can follow; a default is read as what the field holds.
    posted(&app, &s, "/admin/c/c1/field/f3", &[("title", "人数"), ("kind", "number"), ("default", "2")]).await;
    let f = fields(&app, "c1");
    assert_eq!((f[2]["type"].clone(), f[2]["default"].clone()), (json!("number"), json!(2)));
    posted(&app, &s, "/admin/c/c1/field/f3", &[("title", "来过"), ("kind", "boolean"), ("default", "true")]).await;
    assert_eq!(fields(&app, "c1")[2]["default"], json!(true));
    posted(&app, &s, "/admin/c/c1/field/f3", &[("title", "备注"), ("kind", "text"), ("default", "")]).await;

    // No two alike, for what can be told apart: said in words when it cannot be, with nothing saved.
    posted(&app, &s, "/admin/c/c1/field/f1", &[("title", "学生姓名"), ("kind", "text"), ("unique", "1")]).await;
    assert_eq!(fields(&app, "c1")[0]["unique"], json!(true));
    let why = refused(&app, &s, "/admin/c/c1/field/f1", &[("title", "学生姓名"), ("kind", "text"), ("unique", "1"), ("default", "张三")]).await;
    assert!(why.contains("不能重复") && !why.contains("unique"), "{why}");
    let why = refused(&app, &s, "/admin/c/c1/field/f2", &[("title", "年级"), ("kind", "select"), ("options", "一年级"), ("unique", "1")]).await;
    assert!(why.contains("不能重复") && !why.contains("unique"), "{why}");
    assert_eq!(fields(&app, "c1")[1]["options"], json!(["一年级", "二年级", "三年级"]), "a refused change saves nothing");

    // A record whose value cannot follow keeps the field as it was, and is named by what people call the field.
    ok(&app, &builder(), "create_record", json!({ "collection": "c1", "data": { "f1": "张三", "f3": "下午来" }, "note": "n" }));
    let why = refused(&app, &s, "/admin/c/c1/field/f3", &[("title", "备注"), ("kind", "number"), ("default", "")]).await;
    assert!(why.contains("“备注”") && !why.contains("f3"), "{why}");
    assert_eq!(fields(&app, "c1")[2]["type"], json!("text"));
    // A list of choices needs its choices; a field that is not there is not changed.
    let why = refused(&app, &s, "/admin/c/c1/field/f2", &[("title", "年级"), ("kind", "select"), ("options", " ")]).await;
    assert!(why.contains("可选"), "{why}");
    let why = refused(&app, &s, "/admin/c/c1/field/nope", &[("title", "x"), ("kind", "text")]).await;
    assert!(why.contains("没有这个字段"), "{why}");

    // The page shows the reason, and an editor changes nothing here.
    let back = posted(&app, &s, "/admin/c/c1/field/f1", &[("title", ""), ("kind", "text")]).await;
    let (_, _, page) = get_with(&app, &back, Some(&s.0)).await;
    assert!(page.contains("字段的名字不能空着"), "the reason is on the page");
    let editor = admin_session(&app, "editor").await;
    let (status, _, _) = post_form(&app, "/admin/c/c1/field/f1", Some(&editor), &[("title", "改了"), ("kind", "text")]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(fields(&app, "c1")[0]["title"], json!("学生姓名"));
    // All of it is a draft.
    assert!(ok(&app, &reader(), "list_pending", json!({}))["items"].to_string().contains("c1"));
}

#[tokio::test]
async fn a_field_points_at_another_kind_of_content() {
    let app = app();
    let s = admin_session(&app, "builder").await;
    signups(&app, &s).await;
    assert_eq!(posted(&app, &s, "/admin/env/collection", &[("title", "班级"), ("ft", "名称"), ("fk", "text"), ("fo", "")]).await, "/admin/c/c2");

    // Added like any field: which kind of content it picks from, and whether one or several.
    assert_eq!(posted(&app, &s, "/admin/c/c1/field", &[("title", "所在班级"), ("kind", "relation"), ("target", "c2")]).await, "/admin/c/c1");
    assert_eq!(posted(&app, &s, "/admin/c/c1/field", &[("title", "选修"), ("kind", "relation"), ("target", "c2"), ("many", "1"), ("required", "1")]).await, "/admin/c/c1");
    let f = fields(&app, "c1");
    assert_eq!((f[3]["type"].clone(), f[3]["target"].clone(), f[3]["multiple"].clone()), (json!("relation"), json!("c2"), json!(false)));
    assert_eq!((f[4]["target"].clone(), f[4]["multiple"].clone(), f[4]["required"].clone()), (json!("c2"), json!(true), json!(true)));
    // A new field may start with a default and must-fill like a changed one.
    posted(&app, &s, "/admin/c/c1/field", &[("title", "人数"), ("kind", "number"), ("default", "1"), ("required", "1")]).await;
    let f = fields(&app, "c1");
    assert_eq!((f[5]["default"].clone(), f[5]["required"].clone()), (json!(1), json!(true)));

    // Pointing nowhere, or at something that is not there, is refused in words.
    let why = refused(&app, &s, "/admin/c/c1/field", &[("title", "老师"), ("kind", "relation"), ("target", "")]).await;
    assert!(why.contains("哪种内容"), "{why}");
    let why = refused(&app, &s, "/admin/c/c1/field", &[("title", "老师"), ("kind", "relation"), ("target", "ghosts")]).await;
    assert!(why.contains("哪种内容") && !why.contains("target"), "{why}");
    // An existing field is turned to point elsewhere, or into one that points.
    posted(&app, &s, "/admin/c/c1/field/f4", &[("title", "所在班级"), ("kind", "relation"), ("target", "c1")]).await;
    assert_eq!(fields(&app, "c1")[3]["target"], json!("c1"));
    posted(&app, &s, "/admin/c/c1/field/f3", &[("title", "同桌"), ("kind", "relation"), ("target", "c1")]).await;
    let f = fields(&app, "c1");
    assert_eq!((f[2]["type"].clone(), f[2]["target"].clone()), (json!("relation"), json!("c1")));
    // And back into plain text: it points nowhere any more.
    posted(&app, &s, "/admin/c/c1/field/f3", &[("title", "备注"), ("kind", "text")]).await;
    assert_eq!(fields(&app, "c1")[2].get("target").cloned().unwrap_or(Value::Null), Value::Null);
}

#[tokio::test]
async fn fields_are_put_in_another_order() {
    let app = app();
    let s = admin_session(&app, "builder").await;
    signups(&app, &s).await;
    // One field moved one place, as a button does.
    assert_eq!(posted(&app, &s, "/admin/c/c1/fields/order", &[("field", "f3"), ("dir", "up")]).await, "/admin/c/c1");
    assert_eq!(names(&app, "c1"), ["f1", "f3", "f2"]);
    posted(&app, &s, "/admin/c/c1/fields/order", &[("field", "f1"), ("dir", "down")]).await;
    assert_eq!(names(&app, "c1"), ["f3", "f1", "f2"]);
    // At the end already: nothing to do, and nothing goes wrong.
    posted(&app, &s, "/admin/c/c1/fields/order", &[("field", "f2"), ("dir", "down")]).await;
    assert_eq!(names(&app, "c1"), ["f3", "f1", "f2"]);
    // The whole order at once, as dragging gives it.
    posted(&app, &s, "/admin/c/c1/fields/order", &[("order", "f2,f1,f3")]).await;
    assert_eq!(names(&app, "c1"), ["f2", "f1", "f3"]);
    let why = refused(&app, &s, "/admin/c/c1/fields/order", &[("order", "f2,nope")]).await;
    assert!(why.contains("没有这个字段"), "{why}");

    // The chat and a key have the same: the fields named come first, the rest keep their order.
    ok(&app, &builder(), "update_collection", json!({ "name": "c1", "order_fields": ["f3"], "note": "备注放最前" }));
    assert_eq!(names(&app, "c1"), ["f3", "f2", "f1"]);
    assert!(err(&app, &builder(), "update_collection", json!({ "name": "c1", "order_fields": ["f3", "f3"], "note": "n" })).contains("f3"));
    assert!(err(&app, &builder(), "update_collection", json!({ "name": "c1", "order_fields": ["ghost"], "note": "n" })).contains("ghost"));
    // What records hold does not move with the order.
    let id = ok(&app, &builder(), "create_record", json!({ "collection": "c1", "data": { "f1": "张三", "f3": "下午" }, "note": "n" }))["id"].as_i64().unwrap();
    posted(&app, &s, "/admin/c/c1/fields/order", &[("order", "f1,f2,f3")]).await;
    let got = ok(&app, &reader(), "get_record", json!({ "id": id }));
    assert!(got.to_string().contains("张三") && got.to_string().contains("下午"), "{got}");
}

#[tokio::test]
async fn a_field_is_taken_away_after_asking_when_records_hold_it() {
    let app = app();
    let s = admin_session(&app, "builder").await;
    signups(&app, &s).await;
    // Nothing holds it: gone at once (a draft, like the rest).
    assert_eq!(posted(&app, &s, "/admin/c/c1/field/f3/delete", &[]).await, "/admin/c/c1");
    assert_eq!(names(&app, "c1"), ["f1", "f2"]);

    for name in ["张三", "李四"] {
        ok(&app, &builder(), "create_record", json!({ "collection": "c1", "data": { "f1": name }, "note": "n" }));
    }
    // Records hold it: the page asks first, saying how many and that nothing is erased.
    let (status, _, page) = post_form(&app, "/admin/c/c1/field/f1/delete", Some(&s), &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("“姓名”") && page.contains("2 条记录") && page.contains("/admin/c/c1/field/f1/delete?n=2"), "{page}");
    assert_eq!(names(&app, "c1"), ["f1", "f2"]);
    // Another record came in meanwhile: asked again with the new number, not taken on the old one.
    ok(&app, &builder(), "create_record", json!({ "collection": "c1", "data": { "f1": "王五" }, "note": "n" }));
    let (status, _, page) = post_form(&app, "/admin/c/c1/field/f1/delete?n=2", Some(&s), &[("confirm", "1")]).await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("3 条记录"), "{page}");
    assert_eq!(posted(&app, &s, "/admin/c/c1/field/f1/delete?n=3", &[("confirm", "1")]).await, "/admin/c/c1");
    assert_eq!(names(&app, "c1"), ["f2"]);

    let why = refused(&app, &s, "/admin/c/c1/field/nope/delete", &[]).await;
    assert!(why.contains("没有这个字段"), "{why}");
    // The last field stays: a kind of content holds something.
    let why = refused(&app, &s, "/admin/c/c1/field/f2/delete", &[]).await;
    assert!(why.contains("最后一个字段"), "{why}");
}

#[tokio::test]
async fn a_kind_of_content_is_taken_away_after_asking() {
    let app = app();
    let s = admin_session(&app, "builder").await;
    signups(&app, &s).await;
    // Always asked, with what becomes of it.
    let (status, _, page) = post_form(&app, "/admin/c/c1/delete", Some(&s), &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("“报名表”") && page.contains("/admin/c/c1/delete?n=0"), "{page}");
    assert!(ok(&app, &reader(), "list_collections", json!({})).to_string().contains("c1"));
    // Never published: it is gone, and the person lands on the admin's first page.
    assert_eq!(posted(&app, &s, "/admin/c/c1/delete?n=0", &[("confirm", "1")]).await, "/admin");
    assert!(!ok(&app, &reader(), "list_collections", json!({})).to_string().contains("c1"));

    // Published, with records: the number is said, and the removal waits to be published like any change.
    signups(&app, &s).await;
    ok(&app, &builder(), "create_record", json!({ "collection": "c1", "data": { "f1": "张三" }, "note": "n" }));
    publish_all(&app);
    let (_, _, page) = post_form(&app, "/admin/c/c1/delete", Some(&s), &[]).await;
    assert!(page.contains("1 条记录") && page.contains("/admin/c/c1/delete?n=1"), "{page}");
    assert_eq!(posted(&app, &s, "/admin/c/c1/delete?n=1", &[("confirm", "1")]).await, "/admin/publish");
    assert!(ok(&app, &reader(), "list_pending", json!({}))["items"].to_string().contains("c1"));
    assert_eq!(ok(&app, &reader(), "get_collection", json!({ "name": "c1" }))["status"], json!("deleting"));

    // An editor takes nothing away.
    let editor = admin_session(&app, "editor").await;
    ok(&app, &builder(), "discard_draft", json!({ "target": "collection:c1" }));
    let (_, _, _) = post_form(&app, "/admin/c/c1/delete?n=1", Some(&editor), &[("confirm", "1")]).await;
    assert_eq!(ok(&app, &reader(), "get_collection", json!({ "name": "c1" }))["status"], json!("published"));
}

#[tokio::test]
async fn who_may_do_what_is_a_few_choices() {
    let app = app();
    let s = admin_session(&app, "builder").await;
    signups(&app, &s).await;
    let access = |app: &cms_harness::Shared| ok(app, &reader(), "get_collection", json!({ "name": "c1" }))["definition"]["access"].clone();
    assert_eq!(access(&app), json!({ "read": "private", "create": "none" }));

    assert_eq!(posted(&app, &s, "/admin/c/c1/access", &[("read", "public"), ("create", "members"), ("update", "owner"), ("delete", "none")]).await, "/admin/c/c1");
    assert_eq!(access(&app), json!({ "read": "public", "create": "members", "update": "owner" }));
    // Members are named: member accounts came on with it, as a draft.
    assert!(ok(&app, &reader(), "list_pending", json!({}))["items"].to_string().contains("member_login"));
    posted(&app, &s, "/admin/c/c1/access", &[("read", "owner"), ("create", "public"), ("update", "members"), ("delete", "owner")]).await;
    assert_eq!(access(&app), json!({ "read": "owner", "create": "public", "update": "members", "delete": "owner" }));

    // A rule the assistant wrote is kept as it is while the person changes the others.
    ok(&app, &builder(), "update_collection", json!({ "name": "c1", "read": "record.f1 == 'x' or member.id == record.owner", "note": "n" }));
    posted(&app, &s, "/admin/c/c1/access", &[("read", "keep"), ("create", "none"), ("update", "none"), ("delete", "none")]).await;
    assert_eq!(access(&app), json!({ "read": "record.f1 == 'x' or member.id == record.owner", "create": "none" }));
    // And replaced by a plain choice when the person picks one.
    posted(&app, &s, "/admin/c/c1/access", &[("read", "private"), ("create", "keep"), ("update", "keep"), ("delete", "keep")]).await;
    assert_eq!(access(&app), json!({ "read": "private", "create": "none" }));

    // Only the choices: a rule typed into the form is not one of them, nor a choice that belongs to another line.
    for bad in [[("read", "member.id == 1"), ("create", "none")], [("read", "public"), ("create", "owner")], [("read", ""), ("create", "none")]] {
        let why = refused(&app, &s, "/admin/c/c1/access", &[bad[0], bad[1], ("update", "none"), ("delete", "none")]).await;
        assert!(why.contains("选一下"), "{why}");
    }
    let why = refused(&app, &s, "/admin/c/c1/access", &[("read", "public"), ("create", "none"), ("update", "public"), ("delete", "none")]).await;
    assert!(why.contains("选一下"), "{why}");
    assert_eq!(access(&app), json!({ "read": "private", "create": "none" }));
    let editor = admin_session(&app, "editor").await;
    post_form(&app, "/admin/c/c1/access", Some(&editor), &[("read", "public"), ("create", "none"), ("update", "none"), ("delete", "none")]).await;
    assert_eq!(access(&app), json!({ "read": "private", "create": "none" }));
}

#[tokio::test]
async fn what_these_forms_say_follows_the_admins_language() {
    let app = app();
    let s = admin_session(&app, "builder").await;
    post_form(&app, "/admin/settings/appearance", Some(&s), &[("lang", "en")]).await;
    posted(&app, &s, "/admin/env/collection", &[("title", "Signups"), ("ft", "Name"), ("fk", "text"), ("fo", ""), ("ft", "Note"), ("fk", "text"), ("fo", "")]).await;
    ok(&app, &builder(), "create_record", json!({ "collection": "signups", "data": { "name": "Ann", "note": "pm" }, "note": "n" }));
    // The site's name is the owner's text, not the admin's.
    let chinese = |page: &str| page.replace("测试站", "").chars().filter(|c| ('\u{4e00}'..='\u{9fff}').contains(c)).collect::<String>();

    let (_, _, page) = post_form(&app, "/admin/c/signups/field/name/delete", Some(&s), &[]).await;
    assert!(page.contains("Delete the field “Name”?") && page.contains("1 records hold something in “Name”"), "{page}");
    assert_eq!(chinese(&page), "", "the page that asks about a field");
    let (_, _, page) = post_form(&app, "/admin/c/signups/delete", Some(&s), &[]).await;
    assert!(page.contains("Delete “Signups”?") && page.contains("was never published"), "{page}");
    assert_eq!(chinese(&page), "", "the page that asks about a kind of content");
    // A refusal of the form's own, and one of the tool's with the field called by its title.
    let mut said = vec![];
    for fields in [&[("title", "Name"), ("kind", "boolean"), ("unique", "1")][..], &[("title", "Count"), ("kind", "number")][..], &[("title", ""), ("kind", "text")][..]] {
        let back = posted(&app, &s, "/admin/c/signups/field/note", fields).await;
        let (_, _, page) = get_with(&app, &back, Some(&s.0)).await;
        assert_eq!(chinese(&page), "", "{back}");
        said.push(page);
    }
    assert!(said[0].contains("Only text, numbers and dates") && said[1].contains("“Count”") && said[2].contains("name cannot be empty"), "{}", said[1]);
    let back = posted(&app, &s, "/admin/c/signups/access", &[("read", "everyone"), ("create", "none"), ("update", "none"), ("delete", "none")]).await;
    let (_, _, page) = get_with(&app, &back, Some(&s.0)).await;
    assert!(page.contains("Choose who may read") && chinese(&page).is_empty(), "{page}");
}
