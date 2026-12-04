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
    assert!(ok(&app, &who, "check_end", json!({ "end": "teacher" }))["ok"].is_boolean());
    // What waits is theirs to publish, the surface's new name among it.
    let pending: Vec<String> = ok(&app, &who, "list_pending", json!({}))["items"].as_array().unwrap().iter().map(|p| p["target"].as_str().unwrap().to_string()).collect();
    for t in ["file:teacher/index.html", "file:teacher/_fn/grade.js", "collection:grades", "view:grades_board", "setting:ends"] {
        assert!(pending.iter().any(|p| p == t), "{t} is not among {pending:?}");
    }
    ok(&app, &who, "publish", json!({ "note": "老师端的改动" }));
    assert!(ok(&app, &who, "list_pending", json!({}))["items"].as_array().unwrap().is_empty());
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
        ("set_end", json!({ "name": "teacher", "accounts": "", "note": "借网站的账号" })),
        ("set_end", json!({ "name": "teacher", "accounts": "site", "note": "借网站的账号" })),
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
    assert!(ok(&app, &builder(), "list_pending", json!({}))["items"].as_array().unwrap().is_empty());
    // The list of surfaces is not theirs to publish while another surface's change waits in it.
    ok(&app, &builder(), "set_end", json!({ "name": "student", "title": "学员端", "note": "改名" }));
    ok(&app, &who, "set_end", json!({ "name": "teacher", "title": "教师端", "note": "改名" }));
    assert!(!ok(&app, &who, "list_pending", json!({}))["items"].as_array().unwrap().iter().any(|p| p["target"] == "setting:ends"));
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
            ("delete_member", json!({ "id": id, "confirm": "pupil@test.com", "note": "删" })),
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

type Session = (String, String);

/// Signs in to a new account: `ends` are its surfaces, `None` the whole environment. The first made is the top one.
async fn account(app: &Shared, email: &str, role: &str, ends: Option<&[&str]>) -> Session {
    auth::create_admin(&app.ledger().conn(), email, role, Some("secret-pass")).unwrap();
    if let Some(list) = ends {
        let id: i64 = app.ledger().conn().query_row("SELECT id FROM admins WHERE email = ?1", [email], |r| r.get(0)).unwrap();
        auth::set_ends(&app.ledger().conn(), id, Some(&list.iter().map(|s| s.to_string()).collect::<Vec<_>>())).unwrap();
    }
    let (status, headers, body) = post_form(app, "/admin/login", None, &[("email", email), ("password", "secret-pass")]).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "login failed: {body}");
    let cookie = headers[axum::http::header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap().to_string();
    let mut h = axum::http::HeaderMap::new();
    h.insert(axum::http::header::COOKIE, cookie.parse().unwrap());
    let csrf = cms_harness::web::session::from_cookie(&app.ledger().conn(), &h).unwrap().csrf;
    (cookie, csrf)
}

/// The school with people to look after on the site and on the teacher surface, and its three kinds of account.
async fn staffed(app: &Shared) -> (Session, Session, Session, Session) {
    school(app);
    ok(app, &builder(), "set_member_login", json!({ "enabled": true, "note": "开" }));
    ok(app, &builder(), "set_end", json!({ "name": "teacher", "enter": "members", "note": "关门" }));
    ok(app, &builder(), "set_end", json!({ "name": "student", "enter": "members", "note": "关门" }));
    publish_all(app);
    let top = account(app, "top@test", "builder", None).await;
    let admin = account(app, "lead@test", "builder", Some(&["teacher"])).await;
    let editor = account(app, "writer@test", "editor", None).await;
    let marker = account(app, "marker@test", "editor", Some(&["teacher"])).await;
    (top, admin, editor, marker)
}

fn nav_of(page: &str) -> &str {
    &page[page.find("<nav class=\"nav\"").expect("a sidebar")..page.find("</nav>").unwrap()]
}

#[tokio::test]
async fn an_editor_is_refused_by_address_what_is_an_admins() {
    let app = app();
    let (top, _, editor, marker) = staffed(&app).await;
    // The pages are there for the top admin: what follows is refused for who asks, not for a wrong address.
    for page in ["/admin/people", "/admin/e/teacher/people", "/admin/timers", "/admin/ops", "/admin/ops/data", "/admin/basics", "/admin/e/teacher/basics", "/admin/new/content", "/admin/new/end"] {
        assert_eq!(get_with(&app, page, Some(&top.0)).await.0, StatusCode::OK, "{page}");
        for who in [&editor, &marker] {
            assert_eq!(get_with(&app, page, Some(&who.0)).await.0, StatusCode::NOT_FOUND, "{page}");
        }
    }
    for who in [&editor, &marker] {
        // Neither menu offers any of it.
        let (_, _, home) = get_with(&app, "/admin/c/grades", Some(&who.0)).await;
        for hidden in ["/admin/timers", "/admin/ops", "/people", "/basics", "/admin/new/"] {
            assert!(!nav_of(&home).contains(hidden), "{hidden} is in an editor's menu");
        }
        // A surface's people, by a form posted by hand.
        for path in ["/admin/people", "/admin/e/teacher/people"] {
            let (status, _, _) = post_form(&app, path, Some(who), &[("account", "new@test.com"), ("password", "secret1"), ("name", "新")]).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        }
        // Structure, templates and functions, by the forms and by the tools page.
        for (path, fields) in [
            ("/admin/env/collection", vec![("title", "报名表")]),
            ("/admin/env/end", vec![("name", "teacher"), ("title", "改"), ("enter", "public")]),
            ("/admin/c/grades/field", vec![("title", "电话"), ("kind", "text")]),
            ("/admin/tools/write_site_file", vec![("f.path", "teacher/x.html"), ("f.content", "<p>x</p>"), ("f.note", "写")]),
            ("/admin/tools/set_timer", vec![("f.name", "t"), ("f.path", "/teacher/_fn/sweep"), ("f.every_minutes", "5"), ("f.note", "建")]),
            ("/admin/ops/block", vec![("client", "203.0.113.7"), ("on", "1")]),
        ] {
            let (status, headers, body) = post_form(&app, path, Some(who), &fields).await;
            let refused = status == StatusCode::NOT_FOUND || status == StatusCode::FORBIDDEN || headers.get("location").is_some_and(|l| l.to_str().unwrap().contains("error=")) || body.contains("没有权限");
            assert!(refused, "{path}: {status} {body}");
        }
        // Every setting of the whole environment, and the accounts.
        for path in ["keys", "model", "web-search", "languages", "hooks", "services", "address", "subdomains", "channels/add", "skills/x/enable", "backup", "restore", "admins", "admins/1/reset", "admins/1/ends", "admins/1/delete"] {
            let (status, _, _) = post_form(&app, &format!("/admin/settings/{path}"), Some(who), &[("name", "x"), ("email", "x@test"), ("role", "editor")]).await;
            assert!(status == StatusCode::FORBIDDEN || status == StatusCode::NOT_FOUND, "{path}: {status}");
        }
        for path in ["rehearse", "switch", "back", "now"] {
            let (status, _, _) = post_form(&app, &format!("/admin/upgrade/{path}"), Some(who), &[("version", "0.0.1")]).await;
            assert!(status == StatusCode::FORBIDDEN || status == StatusCode::NOT_FOUND, "upgrade/{path}: {status}");
        }
    }
    // Nothing came of any of it.
    assert!(ok(&app, &builder(), "list_pending", json!({}))["items"].as_array().unwrap().is_empty());
    assert_eq!(ok(&app, &builder(), "list_members", json!({}))["total"], 0);
    assert_eq!(app.ledger().conn().query_row("SELECT count(*) FROM admins", [], |r| r.get::<_, i64>(0)).unwrap(), 4);
}

#[tokio::test]
async fn a_limited_admin_opens_the_pages_of_their_surfaces_and_no_others() {
    let app = app();
    let (_, admin, _, _) = staffed(&app).await;
    for page in ["/admin/e/teacher/basics", "/admin/e/teacher/people", "/admin/new/content", "/admin/tools", "/admin/timers", "/admin/ops", "/admin/env/fit?end=teacher", "/admin/c/salaries"] {
        assert_eq!(get_with(&app, page, Some(&admin.0)).await.0, StatusCode::OK, "{page}");
    }
    for page in ["/admin/e/student/basics", "/admin/e/student/people", "/admin/basics", "/admin/people", "/admin/new/end", "/admin/env/fit?end=student", "/admin/c/homework", "/admin/media", "/admin/hand"] {
        assert_eq!(get_with(&app, page, Some(&admin.0)).await.0, StatusCode::NOT_FOUND, "{page}");
    }
    // The menu: their surface with its Setup folder, what nothing uses yet, the timers and operations.
    let (_, _, page) = get_with(&app, "/admin/c/grades", Some(&admin.0)).await;
    let nav = nav_of(&page);
    for shown in ["老师端", "/admin/e/teacher/basics", "/admin/e/teacher/people", "/admin/c/salaries", "/admin/timers", "/admin/ops"] {
        assert!(nav.contains(shown), "{shown} is not in {nav}");
    }
    for hidden in ["学生端", "student", "homework", "news", "/admin/new/end", "/admin/basics\"", "/admin/people\""] {
        assert!(!nav.contains(hidden), "{hidden} is in {nav}");
    }
    // The tools page lists what they have, and a tool run there is checked like any other.
    let (_, _, tools) = get_with(&app, "/admin/tools", Some(&admin.0)).await;
    assert!(tools.contains("t-write_site_file") && tools.contains("t-set_end") && !tools.contains("t-delete_end") && !tools.contains("t-set_timer") && !tools.contains("t-set_site_notes"));
    let (status, _, body) = post_form(&app, "/admin/tools/write_site_file", Some(&admin), &[("f.path", "teacher/by-hand.html"), ("f.content", "<p>手写</p>"), ("f.note", "写")]).await;
    assert!(status.is_success() || status.is_redirection(), "{status} {body}");
    assert_eq!(ok(&app, &builder(), "get_site_file", json!({ "path": "teacher/by-hand.html" }))["status"], "draft");
    let (_, _, body) = post_form(&app, "/admin/tools/write_site_file", Some(&admin), &[("f.path", "student/by-hand.html"), ("f.content", "<p>手写</p>"), ("f.note", "写")]).await;
    assert!(body.contains("不在你管理的范围里"), "{body}");
    assert!(cms_harness::tools::call(&app, &builder(), "get_site_file", json!({ "path": "student/by-hand.html" })).is_err());
    // Their surface's name, from its own page; and a kind of content made by hand.
    let (status, headers, _) = post_form(&app, "/admin/env/end", Some(&admin), &[("name", "teacher"), ("title", "教师端"), ("enter", "keep")]).await;
    assert_eq!((status, headers["location"].to_str().unwrap()), (StatusCode::SEE_OTHER, "/admin/e/teacher/basics?done=1"));
    let (_, headers, _) = post_form(&app, "/admin/env/end", Some(&admin), &[("name", "student"), ("title", "改"), ("enter", "keep")]).await;
    assert!(headers["location"].to_str().unwrap().contains("error="));
    assert_eq!(post_form(&app, "/admin/env/end/teacher/delete", Some(&admin), &[]).await.0, StatusCode::NOT_FOUND);
    let (status, headers, _) = post_form(&app, "/admin/env/collection", Some(&admin), &[("title", "notices")]).await;
    assert_eq!((status, headers["location"].to_str().unwrap()), (StatusCode::SEE_OTHER, "/admin/c/notices"));
    assert_eq!(get_with(&app, "/admin/c/notices", Some(&admin.0)).await.0, StatusCode::OK);
    // No setting of the whole environment, no backup, no upgrade.
    for path in ["keys", "model", "web-search", "languages", "hooks", "services", "address", "backup", "restore", "notes", "name"] {
        assert_eq!(post_form(&app, &format!("/admin/settings/{path}"), Some(&admin), &[("name", "x")]).await.0, StatusCode::NOT_FOUND, "{path}");
    }
    assert_eq!(post_form(&app, "/admin/upgrade/now", Some(&admin), &[]).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_limited_admins_operations_and_timers_show_their_surfaces_only() {
    let app = app();
    let (top, admin, _, _) = staffed(&app).await;
    // The server's own round tells the counters which surfaces there are; here it is told by hand.
    app.ops.surfaces(vec!["teacher".into(), "student".into()]);
    let data = |s: &Session| {
        let (app, cookie) = (app.clone(), s.0.clone());
        async move { serde_json::from_str::<Value>(&get_with(&app, "/admin/ops/data", Some(&cookie)).await.2).unwrap() }
    };
    let all = data(&top).await;
    assert!(names(&all["ends"]).len() >= 5 && all["server"].is_object() && all["shield"].is_object() && all["machine"].is_object(), "{all}");
    let theirs = data(&admin).await;
    assert_eq!(names(&theirs["ends"]), ["teacher"]);
    assert_eq!(theirs["ends"][0]["title"], "老师端");
    let keys: Vec<&String> = theirs.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["ends", "step"], "nothing of the server leaves it");
    // The page has the surfaces' table and none of the server's parts; an address cannot be blocked from it.
    let (_, _, page) = get_with(&app, "/admin/ops", Some(&admin.0)).await;
    assert!(page.contains("data-ends") && !page.contains("data-chart") && !page.contains("id=\"shield\"") && !page.contains("/admin/ops/block") && !page.contains("data-v=\"cpu\""));
    assert!(get_with(&app, "/admin/ops", Some(&top.0)).await.2.contains("id=\"shield\""));
    assert_eq!(post_form(&app, "/admin/ops/block", Some(&admin), &[("client", "203.0.113.7"), ("on", "1")]).await.0, StatusCode::NOT_FOUND);
    assert_eq!(app.ledger().conn().query_row("SELECT count(*) FROM shield_blocked", [], |r| r.get::<_, i64>(0)).unwrap_or(0), 0);
    // The timers: the one that calls a function of their surface.
    let (_, _, page) = get_with(&app, "/admin/timers", Some(&admin.0)).await;
    assert!(page.contains(">sweep<") && !page.contains("tidy") && !page.contains("student"), "{page}");
    let (_, _, page) = get_with(&app, "/admin/timers", Some(&top.0)).await;
    assert!(page.contains(">sweep<") && page.contains(">tidy<"));
}
