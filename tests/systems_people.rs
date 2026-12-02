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
    // The tags are the system's, set once; an 端 says only whom it lets in.
    ok(&app, &b, "set_people", json!({ "system": "staff", "title": "员工", "tags": ["销售", "仓库"], "tags_title": "岗位", "note": "t" }));
    ok(&app, &b, "set_end", json!({ "system": "staff", "name": "office", "title": "办公室", "enter": "members", "note": "t" }));
    ok(&app, &b, "set_end", json!({ "system": "staff", "name": "store", "title": "库房", "enter": "member.tag == '仓库'", "note": "t" }));
    let e = err(&app, &b, "set_end", json!({ "system": "staff", "name": "store", "tags": ["会计"], "note": "t" }));
    assert!(e.contains("set_people"), "{e}");
    ok(&app, &b, "publish", json!({ "system": "staff", "note": "t" }));
    let made = ok(&app, &b, "create_member", json!({ "system": "staff", "email": "laowang", "password": "pass-123456", "name": "老王", "note": "t" }));
    ok(&app, &b, "set_member_tags", json!({ "system": "staff", "id": made["id"], "tags": ["仓库"], "note": "t" }));
    let at_store = ok(&app, &b, "list_members", json!({ "system": "staff", "end": "store" }));
    assert!(at_store.to_string().contains("老王"), "the same person is in the other 端's list: {at_store}");
    let ends = ok(&app, &b, "list_ends", json!({ "system": "staff" }));
    assert!(ends.as_array().unwrap().iter().all(|e| e["tags"] == json!(["销售", "仓库"]) && e["people_title"] == "员工"), "every 端 shows the system's: {ends}");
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

#[test]
fn an_end_moved_into_a_system_of_its_own_brings_its_people_as_the_system_s_list() {
    let app = app();
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    let b = builder();
    ok(&app, &b, "set_member_login", json!({ "enabled": true, "note": "t" }));
    ok(&app, &b, "set_end", json!({ "name": "login", "title": "公司管理", "accounts": "login", "tags": ["销售", "仓库"], "people_title": "员工", "note": "t" }));
    ok(&app, &b, "publish", json!({ "note": "t" }));
    let made = ok(&app, &b, "create_member", json!({ "email": "laowang", "password": "pass-123456", "name": "老王", "end": "login", "note": "t" }));
    ok(&app, &b, "set_member_tags", json!({ "id": made["id"], "end": "login", "tags": ["仓库"], "note": "t" }));
    let moved = ok(&app, &b, "move_end", json!({ "name": "login", "to": "company", "new_title": "公司管理", "confirm": "login", "note": "t" }));
    assert_eq!(moved["people"], "system", "{moved}");
    // One list now, the system's: listed without naming an 端, with the tags the 端 had.
    let all = ok(&app, &b, "list_members", json!({ "system": "company" }));
    assert!(all.to_string().contains("老王") && all.to_string().contains("仓库"), "{all}");
    let ends = ok(&app, &b, "list_ends", json!({ "system": "company" }));
    assert_eq!(ends[0]["tags"], json!(["销售", "仓库"]), "{ends}");
    assert!(err(&app, &b, "set_end", json!({ "system": "company", "name": "login", "tags": ["会计"], "note": "t" })).contains("set_people"));
}

/// A member's own WeChat comes in through no page: in a system with one list of people (members kept under the
/// empty name) it talks to the assistant of the 端 that has one; the old `site` keeps each 端's own.
#[test]
fn a_members_wechat_finds_the_assistant_of_their_systems_end() {
    let app = app();
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    let b = builder();
    ok(&app, &b, "create_system", json!({ "name": "staff", "title": "员工管理", "note": "t" }));
    ok(&app, &b, "set_member_login", json!({ "system": "staff", "enabled": true, "note": "t" }));
    ok(&app, &b, "set_people", json!({ "system": "staff", "title": "员工", "tags": ["销售"], "tags_title": "岗位", "note": "t" }));
    ok(&app, &b, "set_end", json!({ "system": "staff", "name": "login", "title": "公司管理", "enter": "members", "note": "t" }));
    ok(&app, &b, "publish", json!({ "system": "staff", "note": "t" }));
    let staff = app.system("staff").unwrap();
    let conn = staff.conn();
    assert_eq!(cms_harness::assistant::assistant_surface(&conn, ""), "", "no assistant yet: nothing to find");
    cms_harness::assistant::save(&conn, "login", "http://127.0.0.1:9/v1", "m", Some("k")).unwrap();
    assert_eq!(cms_harness::assistant::assistant_surface(&conn, ""), "login");
    // The old site system: a member of the site stays the site's, whatever another 端 has.
    let site = app.conn();
    cms_harness::assistant::save(&site, "shop", "http://127.0.0.1:9/v1", "m", Some("k")).unwrap();
    assert_eq!(cms_harness::assistant::assistant_surface(&site, ""), "");
    assert_eq!(cms_harness::assistant::assistant_surface(&site, "shop"), "shop");
}
