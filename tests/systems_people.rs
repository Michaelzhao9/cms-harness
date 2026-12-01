//! A system made new keeps one list of people for all its 端, each person with roles; the 端 let in whom they let
//! in. A converted environment's `site` keeps each 端's own list.
mod common;
use common::*;
use serde_json::json;

#[test]
fn a_new_system_has_one_list_of_people_for_all_its_ends() {
    let app = app();
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    let b = builder();
    ok(&app, &b, "create_system", json!({ "name": "staff", "title": "员工管理", "note": "t" }));
    ok(&app, &b, "set_member_login", json!({ "system": "staff", "enabled": true, "note": "t" }));
    for (end, title) in [("office", "办公室"), ("store", "库房")] {
        ok(&app, &b, "set_end", json!({ "system": "staff", "name": end, "title": title, "enter": "members", "tags": ["销售", "仓库"], "note": "t" }));
    }
    ok(&app, &b, "publish", json!({ "system": "staff", "note": "t" }));
    let made = ok(&app, &b, "create_member", json!({ "system": "staff", "email": "laowang", "password": "pass-123456", "name": "老王", "end": "office", "note": "t" }));
    ok(&app, &b, "set_member_tags", json!({ "system": "staff", "id": made["id"], "end": "office", "tags": ["仓库"], "note": "t" }));
    let at_store = ok(&app, &b, "list_members", json!({ "system": "staff", "end": "store" }));
    assert!(at_store.to_string().contains("老王"), "the same person is in the other 端's list: {at_store}");
    // The site, as an environment from before has it, keeps each 端's own people.
    ok(&app, &b, "set_member_login", json!({ "enabled": true, "note": "t" }));
    for end in ["a", "c"] {
        ok(&app, &b, "set_end", json!({ "name": end, "title": end, "enter": "members", "note": "t" }));
    }
    ok(&app, &b, "publish", json!({ "note": "t" }));
    ok(&app, &b, "create_member", json!({ "email": "only-a", "password": "pass-123456", "name": "只在 a", "end": "a", "note": "t" }));
    let at_c = ok(&app, &b, "list_members", json!({ "end": "c" }));
    assert!(!at_c.to_string().contains("只在 a"), "{at_c}");
}

#[test]
fn an_end_of_a_system_with_one_list_of_people_is_not_moved_away() {
    let app = app();
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    let b = builder();
    ok(&app, &b, "create_system", json!({ "name": "staff", "title": "员工管理", "note": "t" }));
    ok(&app, &b, "set_end", json!({ "system": "staff", "name": "office", "title": "办公室", "note": "t" }));
    ok(&app, &b, "publish", json!({ "system": "staff", "note": "t" }));
    let e = err(&app, &b, "move_end", json!({ "name": "office", "to": "other", "new_title": "别的", "confirm": "office", "note": "t" }));
    assert!(e.contains("共用一份人员名单"), "{e}");
}
