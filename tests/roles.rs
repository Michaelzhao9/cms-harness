//! The back office's accounts as three roles, one managing the next: the top admin, admins, and editors. An admin
//! given surfaces builds inside them (templates, functions, structure) and nowhere else; an editor changes
//! content and nothing else, with surfaces or without.
mod common;
use axum::http::StatusCode;
use cms_harness::auth::{self, Actor, Scope};
use cms_harness::reach::NOT_THEIRS;
use cms_harness::Shared;
use common::*;
use serde_json::{json, Value};

/// A school: the site shows news, the teacher surface shows grades, the student surface shows homework, and both
/// show lessons. Salaries are used by nothing. The teacher surface has a function and a timer that calls it.
fn school(app: &Shared) {
    for (name, title) in [("news", "新闻"), ("grades", "成绩"), ("homework", "作业"), ("lessons", "课程"), ("salaries", "工资")] {
        ok(app, &builder(), "create_collection", json!({ "name": name, "title": title, "public_read": true, "note": "建", "fields": [{ "name": "title", "title": "标题", "type": "text" }] }));
    }
    ok(app, &builder(), "set_end", json!({ "name": "teacher", "title": "老师端", "note": "建" }));
    ok(app, &builder(), "set_end", json!({ "name": "student", "title": "学生端", "note": "建" }));
    for (path, content) in [
        ("index.html", "<h1>学校</h1>{% for n in collection(\"news\") %}{{ n.title }}{% endfor %}"),
        ("teacher/index.html", "<h1>老师</h1>{% for g in collection(\"grades\") %}{{ g.title }}{% endfor %}{% for l in collection(\"lessons\") %}{{ l.title }}{% endfor %}"),
        ("teacher/_fn/sweep.js", "export default function () { return { ok: true }; }"),
        ("student/index.html", "<h1>学生</h1>{% for h in collection(\"homework\") %}{{ h.title }}{% endfor %}{% for l in collection(\"lessons\") %}{{ l.title }}{% endfor %}"),
        ("student/_fn/tidy.js", "export default function () { return { ok: true }; }"),
    ] {
        ok(app, &builder(), "write_site_file", json!({ "path": path, "content": content, "note": "写" }));
    }
    ok(app, &builder(), "set_timer", json!({ "name": "sweep", "path": "/teacher/_fn/sweep", "every_minutes": 60, "note": "建" }));
    ok(app, &builder(), "set_timer", json!({ "name": "tidy", "path": "/student/_fn/tidy", "every_minutes": 60, "note": "建" }));
    publish_all(app);
}

/// An admin of the teacher surface, and an editor of it, as the kernel sees them.
fn teacher_admin() -> Actor {
    auth::admin_actor("teacher@test", "builder", Some(vec!["teacher".into()]))
}

fn teacher_editor() -> Actor {
    auth::admin_actor("marker@test", "editor", Some(vec!["teacher".into()]))
}

fn call(app: &Shared, who: &Actor, tool: &str, args: Value) -> Result<Value, String> {
    cms_harness::tools::call(app, who, tool, args)
}

fn names(list: &Value) -> Vec<String> {
    list.as_array().into_iter().flatten().filter_map(|c| c["name"].as_str().map(String::from)).collect()
}

#[test]
fn an_admin_with_surfaces_keeps_every_right_and_an_editor_has_none_to_build() {
    let (admin, editor) = (teacher_admin(), teacher_editor());
    assert!(admin.can(Scope::Write) && admin.can(Scope::Publish) && admin.can(Scope::Structure));
    assert!(editor.can(Scope::Write) && editor.can(Scope::Publish) && !editor.can(Scope::Structure));
}

#[test]
fn a_limited_admin_changes_templates_functions_and_structure_in_their_surfaces() {
    let app = app();
    school(&app);
    let who = teacher_admin();
    // Pages and templates of the surface, and its server functions.
    ok(&app, &who, "write_site_file", json!({ "path": "teacher/report.html", "content": "<h1>报告</h1>", "note": "写" }));
    ok(&app, &who, "edit_site_file", json!({ "path": "teacher/index.html", "find": "<h1>老师</h1>", "replace": "<h1>老师们</h1>", "note": "改" }));
    ok(&app, &who, "write_site_file", json!({ "path": "teacher/_fn/grade.js", "content": "export default function () { return { n: 1 }; }", "note": "写" }));
    let ran = ok(&app, &who, "run_function", json!({ "path": "/teacher/_fn/grade" }));
    assert_eq!(ran["status"], 200, "{ran}");
    ok(&app, &who, "delete_site_file", json!({ "path": "teacher/report.html", "note": "删" }));
    // The structure the surface uses: a field more, a screen, and the surface's own name.
    ok(&app, &who, "update_collection", json!({ "name": "grades", "add_fields": [{ "name": "score", "title": "分数", "type": "number" }], "note": "加字段" }));
    ok(&app, &who, "set_view", json!({ "name": "grades_board", "title": "成绩榜", "collection": "grades", "columns": ["title"], "note": "建" }));
    ok(&app, &who, "set_end", json!({ "name": "teacher", "title": "教师端", "note": "改名" }));
    assert_eq!(ok(&app, &who, "check_end", json!({ "end": "teacher" }))["ok"].is_boolean(), true);
    // What waits is theirs to publish, the surface's new name among it.
    let pending: Vec<String> = ok(&app, &who, "list_pending", json!({})).as_array().unwrap().iter().map(|p| p["target"].as_str().unwrap().to_string()).collect();
    for t in ["file:teacher/index.html", "file:teacher/_fn/grade.js", "collection:grades", "view:grades_board", "setting:ends"] {
        assert!(pending.iter().any(|p| p == t), "{t} is not among {pending:?}");
    }
    ok(&app, &who, "publish", json!({ "note": "老师端的改动" }));
    assert!(ok(&app, &who, "list_pending", json!({})).as_array().unwrap().is_empty());
    let ends = ok(&app, &builder(), "list_ends", json!({}));
    assert!(ends.as_array().unwrap().iter().any(|e| e["name"] == "teacher" && e["title"] == "教师端" && e["status"] == "published"), "{ends}");
}

#[test]
fn a_limited_admin_changes_nothing_outside_their_surfaces() {
    let app = app();
    school(&app);
    let who = teacher_admin();
    // A file made anywhere else is refused, with the same words whether or not one is there.
    for path in ["student/index.html", "student/new.html", "index.html", "about.html", "student/_fn/x.js"] {
        assert_eq!(call(&app, &who, "write_site_file", json!({ "path": path, "content": "<p>x</p>", "note": "写" })).unwrap_err(), NOT_THEIRS, "{path}");
    }
    // A file of another surface is answered as one that is not there: the same words as for one that is not.
    for tool in ["edit_site_file", "delete_site_file"] {
        let args = |path: &str| json!({ "path": path, "find": "<h1>", "replace": "<h2>", "note": "改" });
        let args = |path: &str| if tool == "delete_site_file" { json!({ "path": path, "note": "删" }) } else { args(path) };
        let there = call(&app, &who, tool, args("student/index.html")).unwrap_err();
        let gone = call(&app, &who, tool, args("student/nothing.html")).unwrap_err();
        assert_eq!(there.replace("student/index.html", "X"), gone.replace("student/nothing.html", "X"), "{tool}");
    }
    let there = call(&app, &who, "run_function", json!({ "path": "/student/_fn/tidy" }));
    let gone = call(&app, &who, "run_function", json!({ "path": "/student/_fn/nothing" }));
    assert_eq!(format!("{there:?}").replace("tidy", "X"), format!("{gone:?}").replace("nothing", "X"));
    // Another surface's collection, and one only the site uses, as ones that are not there.
    for name in ["homework", "news"] {
        let there = call(&app, &who, "update_collection", json!({ "name": name, "title": "改", "note": "改" })).unwrap_err();
        let gone = call(&app, &who, "update_collection", json!({ "name": "nothing_here", "title": "改", "note": "改" })).unwrap_err();
        assert_eq!(there.replace(name, "X"), gone.replace("nothing_here", "X"));
        assert_eq!(call(&app, &who, "set_view", json!({ "name": "v1", "title": "看", "collection": name, "columns": ["title"], "note": "建" })).unwrap_err().replace(name, "X"),
            call(&app, &who, "set_view", json!({ "name": "v1", "title": "看", "collection": "nothing_here", "columns": ["title"], "note": "建" })).unwrap_err().replace("nothing_here", "X"));
    }
    // Another surface's settings, a new surface, removing one, and everything that is the whole environment's.
    for (tool, args) in [
        ("set_end", json!({ "name": "student", "title": "改", "note": "改" })),
        ("set_end", json!({ "name": "brand_new", "title": "新的", "note": "建" })),
        ("set_end", json!({ "name": "teacher", "accounts": "student", "note": "借账号" })),
        ("delete_end", json!({ "name": "teacher", "note": "删" })),
        ("check_end", json!({ "end": "student" })),
        ("check_end", json!({ "end": "" })),
        ("set_site_settings", json!({ "name": "我的", "note": "改" })),
        ("set_site_notes", json!({ "text": "说明", "note": "改" })),
        ("get_site_notes", json!({})),
        ("set_member_login", json!({ "enabled": true, "note": "开" })),
        ("set_timer", json!({ "name": "mine", "path": "/teacher/_fn/sweep", "every_minutes": 5, "note": "建" })),
        ("delete_timer", json!({ "name": "sweep", "note": "删" })),
        ("delete_routine", json!({ "name": "x", "note": "删" })),
        ("upload_site_bundle", json!({ "zip_base64": "", "note": "传" })),
        ("wrap_project", json!({ "end": "student", "zip_base64": "", "note": "包" })),
        ("wrap_project", json!({ "end": "", "zip_base64": "", "note": "包" })),
        ("list_members", json!({})),
        ("list_versions", json!({ "target": "setting:ends" })),
    ] {
        assert_eq!(call(&app, &who, tool, args.clone()).unwrap_err(), NOT_THEIRS, "{tool} {args}");
    }
    // Nothing was drafted by any of it.
    assert!(ok(&app, &builder(), "list_pending", json!({})).as_array().unwrap().is_empty());
    // The list of surfaces is not theirs to publish while another surface's change waits in it.
    ok(&app, &builder(), "set_end", json!({ "name": "student", "title": "学员端", "note": "改名" }));
    ok(&app, &who, "set_end", json!({ "name": "teacher", "title": "教师端", "note": "改名" }));
    assert!(!ok(&app, &who, "list_pending", json!({})).as_array().unwrap().iter().any(|p| p["target"] == "setting:ends"));
    assert!(call(&app, &who, "publish", json!({ "targets": ["setting:ends"], "note": "发" })).is_err());
    assert_eq!(call(&app, &who, "discard_draft", json!({ "target": "setting:ends" })).unwrap_err(), NOT_THEIRS);
}

#[test]
fn a_collection_nobody_uses_yet_is_any_admins_and_no_editors() {
    let app = app();
    school(&app);
    let (admin, editor) = (teacher_admin(), teacher_editor());
    // What the surface uses, and for the admin what nothing uses yet; never another surface's.
    let mut listed = names(&ok(&app, &admin, "list_collections", json!({})));
    listed.sort();
    assert_eq!(listed, ["grades", "lessons", "salaries"]);
    let mut listed = names(&ok(&app, &editor, "list_collections", json!({})));
    listed.sort();
    assert_eq!(listed, ["grades", "lessons"]);
    // One the admin makes is theirs before any page uses it: listed, filled, published.
    ok(&app, &admin, "create_collection", json!({ "name": "notices", "title": "通知", "note": "建", "fields": [{ "name": "title", "title": "标题", "type": "text" }] }));
    assert!(names(&ok(&app, &admin, "list_collections", json!({}))).contains(&"notices".to_string()));
    let id = ok(&app, &admin, "create_record", json!({ "collection": "notices", "data": { "title": "放假" }, "note": "加" }))["id"].as_i64().unwrap();
    ok(&app, &admin, "publish", json!({ "note": "通知" }));
    assert_eq!(ok(&app, &admin, "get_record", json!({ "id": id }))["status"], "published");
    assert!(call(&app, &editor, "get_collection", json!({ "name": "notices" })).is_err(), "nothing of the editor's uses it");
    // Once a page of their surface uses it, it is the surface's: the editor has it too.
    ok(&app, &admin, "edit_site_file", json!({ "path": "teacher/index.html", "find": "<h1>老师</h1>", "replace": "<h1>老师</h1>{% for n in collection(\"notices\") %}{{ n.title }}{% endfor %}", "note": "用上" }));
    ok(&app, &editor, "get_collection", json!({ "name": "notices" }));
    // And once only another surface's page uses one, it is that surface's and no longer this admin's.
    ok(&app, &builder(), "edit_site_file", json!({ "path": "student/index.html", "find": "<h1>学生</h1>", "replace": "<h1>学生</h1>{% for s in collection(\"salaries\") %}{{ s.title }}{% endfor %}", "note": "用上" }));
    assert!(!names(&ok(&app, &admin, "list_collections", json!({}))).contains(&"salaries".to_string()));
    assert!(call(&app, &admin, "get_collection", json!({ "name": "salaries" })).is_err());
}

#[test]
fn a_limited_editor_builds_nothing() {
    let app = app();
    school(&app);
    let who = teacher_editor();
    for (tool, args) in [
        ("write_site_file", json!({ "path": "teacher/x.html", "content": "<p>x</p>", "note": "写" })),
        ("edit_site_file", json!({ "path": "teacher/index.html", "find": "<h1>", "replace": "<h2>", "note": "改" })),
        ("delete_site_file", json!({ "path": "teacher/index.html", "note": "删" })),
        ("update_collection", json!({ "name": "grades", "title": "改", "note": "改" })),
        ("create_collection", json!({ "name": "c9", "title": "新", "note": "建", "fields": [] })),
        ("set_view", json!({ "name": "v1", "title": "看", "collection": "grades", "columns": ["title"], "note": "建" })),
        ("set_end", json!({ "name": "teacher", "title": "改", "note": "改" })),
    ] {
        let e = call(&app, &who, tool, args).unwrap_err();
        assert!(e.contains("没有权限"), "{tool}: {e}");
    }
    // Nor the tools an admin of the surface reads with.
    for tool in ["run_function", "function_log", "list_timers", "list_routines", "list_services", "check_end", "get_site_settings"] {
        assert_eq!(call(&app, &who, tool, json!({ "path": "/teacher/_fn/sweep", "end": "teacher" })).unwrap_err(), NOT_THEIRS, "{tool}");
    }
}

#[test]
fn an_editor_has_no_tool_for_a_surfaces_people() {
    let app = app();
    school(&app);
    ok(&app, &builder(), "set_member_login", json!({ "enabled": true, "note": "开" }));
    publish_all(&app);
    let id = ok(&app, &builder(), "create_member", json!({ "email": "pupil@test.com", "password": "secret1", "note": "建" }))["id"].as_i64().unwrap();
    for who in [auth::admin_actor("ed@test", "editor", None), teacher_editor()] {
        for (tool, args) in [
            ("list_members", json!({})),
            ("create_member", json!({ "email": "x@test.com", "password": "secret1", "note": "建" })),
            ("set_member_data", json!({ "id": id, "data": { "kind": "vip" }, "note": "改" })),
            ("set_member_password", json!({ "id": id, "password": "another1", "note": "改" })),
            ("set_member_tags", json!({ "id": id, "end": "teacher", "tags": [], "note": "改" })),
            ("move_member", json!({ "id": id, "end": "teacher", "note": "挪" })),
            ("set_member_status", json!({ "id": id, "status": "disabled", "note": "停" })),
        ] {
            let e = call(&app, &who, tool, args).unwrap_err();
            assert!(e.contains("是编辑"), "{tool}: {e}");
            assert!(!cms_harness::tools::offered(&who, tool), "{tool} is offered to an editor");
        }
    }
    // An admin has them, and a key keeps what its scopes give it.
    ok(&app, &builder(), "set_member_status", json!({ "id": id, "status": "disabled", "note": "停" }));
    let key = Actor { name: "key:app".into(), scopes: vec![Scope::Read, Scope::Write], admin: false, ends: None };
    ok(&app, &key, "set_member_status", json!({ "id": id, "status": "active", "note": "恢复" }));
}

#[test]
fn a_limited_admin_sees_the_timers_of_their_surfaces_and_the_routines_they_set() {
    let app = app();
    school(&app);
    let who = teacher_admin();
    assert_eq!(names(&ok(&app, &who, "list_timers", json!({}))), ["sweep"]);
    assert_eq!(names(&ok(&app, &builder(), "list_timers", json!({}))).len(), 2);
    ok(&app, &builder(), "set_routine", json!({ "name": "daily", "instruction": "每天汇总", "every_minutes": 1440, "at": "08:00", "publish": "ask", "note": "建" }));
    assert!(ok(&app, &who, "list_routines", json!({})).as_array().unwrap().is_empty(), "another admin's routine is not theirs");
}

#[tokio::test]
async fn placeholder_for_http_checks() {
    let _ = StatusCode::OK;
}
