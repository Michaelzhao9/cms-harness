//! The back office divided: an editor given surfaces of their own manages the content those surfaces use, and is
//! told nothing of the rest, by any way in: the tools, the pages, the preview, publishing, the assistant. (An
//! admin given surfaces builds inside them as well: `tests/roles.rs`.)
mod common;
use axum::http::StatusCode;
use cms_harness::auth::{self, Actor, Scope};
use cms_harness::Shared;
use common::*;
use serde_json::{json, Value};

/// A school: the site shows news, the teacher surface shows grades, the student surface shows homework, and both
/// show lessons. Drafts of salaries are used by nothing.
fn school(app: &Shared) {
    for (name, title) in [("news", "新闻"), ("grades", "成绩"), ("homework", "作业"), ("lessons", "课程"), ("salaries", "工资")] {
        ok(app, &builder(), "create_collection", json!({ "name": name, "title": title, "public_read": true, "note": "建", "fields": [{ "name": "title", "title": "标题", "type": "text" }] }));
    }
    ok(app, &builder(), "set_end", json!({ "name": "teacher", "title": "老师端", "note": "建" }));
    ok(app, &builder(), "set_end", json!({ "name": "student", "title": "学生端", "note": "建" }));
    for (path, content) in [
        ("index.html", "<h1>学校</h1>{% for n in collection(\"news\") %}{{ n.title }}{% endfor %}"),
        ("site.css", "body{margin:0}"),
        ("assets/logo.svg", "<svg xmlns=\"http://www.w3.org/2000/svg\"/>"),
        ("teacher/index.html", "<h1>老师</h1>{% for g in collection(\"grades\") %}{{ g.title }}{% endfor %}{% for l in collection(\"lessons\") %}{{ l.title }}{% endfor %}"),
        ("teacher/app.js", "console.log('teacher')"),
        ("student/index.html", "<h1>学生</h1>{% for h in collection(\"homework\") %}{{ h.title }}{% endfor %}{% for l in collection(\"lessons\") %}{{ l.title }}{% endfor %}"),
        ("student/app.js", "console.log('student secret')"),
    ] {
        ok(app, &builder(), "write_site_file", json!({ "path": path, "content": content, "note": "写" }));
    }
    publish_all(app);
}

fn record(app: &Shared, collection: &str, title: &str) -> i64 {
    ok(app, &builder(), "create_record", json!({ "collection": collection, "data": { "title": title }, "note": "加" }))["id"].as_i64().unwrap()
}

/// An editor of the teacher surface, as the kernel sees them.
fn teacher() -> Actor {
    auth::admin_actor("teacher@test", "editor", Some(vec!["teacher".into()]))
}

fn call(app: &Shared, who: &Actor, tool: &str, args: Value) -> Result<Value, String> {
    cms_harness::tools::call(app, who, tool, args)
}

#[test]
fn surfaces_take_no_right_away_and_the_role_alone_says_who_builds() {
    let who = teacher();
    assert!(who.can(Scope::Write) && who.can(Scope::Publish) && !who.can(Scope::Structure));
    assert!(auth::admin_actor("b@test", "builder", None).can(Scope::Structure), "the whole environment: as before");
    assert!(auth::admin_actor("b@test", "builder", Some(vec!["teacher".into()])).can(Scope::Structure), "an admin of one surface builds in it");
}

#[test]
fn the_tools_reach_the_content_their_surfaces_use_and_nothing_else() {
    let app = app();
    school(&app);
    let (grade, homework, lesson, salary) = (record(&app, "grades", "三班"), record(&app, "homework", "第一课"), record(&app, "lessons", "数学"), record(&app, "salaries", "王老师"));
    let who = teacher();
    let names = |v: Value, key: &str| v.as_array().unwrap().iter().map(|x| x[key].as_str().unwrap_or_default().to_string()).collect::<Vec<_>>();

    // What they list is theirs: the collections their pages use (one shared with the student surface), their
    // surface, their files, their pending changes.
    assert_eq!(names(call(&app, &who, "list_collections", json!({})).unwrap(), "name"), ["grades", "lessons"]);
    assert_eq!(names(call(&app, &who, "list_ends", json!({})).unwrap(), "name"), ["teacher"]);
    assert_eq!(names(call(&app, &who, "list_site_files", json!({})).unwrap()["items"].clone(), "path"), ["teacher/app.js", "teacher/index.html"]);
    assert_eq!(names(call(&app, &who, "list_pending", json!({})).unwrap()["items"].clone(), "target"), [format!("record:{grade}"), format!("record:{lesson}")]);
    // A page at a time, counted within reach: the files outside it are not even a number.
    let first = call(&app, &who, "list_site_files", json!({ "limit": 1 })).unwrap();
    assert_eq!((names(first["items"].clone(), "path"), &first["total"], &first["more"]), (vec!["teacher/app.js".to_string()], &json!(2), &json!(true)));
    let next = call(&app, &who, "list_site_files", json!({ "limit": 1, "offset": 1 })).unwrap();
    assert_eq!((names(next["items"].clone(), "path"), &next["more"]), (vec!["teacher/index.html".to_string()], &json!(false)));
    assert_eq!(call(&app, &who, "list_pending", json!({ "limit": 1 })).unwrap()["total"], 2);

    // Within reach they read and write records.
    assert_eq!(call(&app, &who, "get_record", json!({ "id": grade })).unwrap()["data"]["title"], "三班");
    call(&app, &who, "update_record", json!({ "id": lesson, "data": { "title": "数学（上）" }, "note": "改" })).unwrap();
    call(&app, &who, "create_record", json!({ "collection": "grades", "data": { "title": "四班" }, "note": "加" })).unwrap();
    assert_eq!(call(&app, &who, "query_records", json!({ "collection": "grades" })).unwrap()["items"].as_array().unwrap().len(), 2);
    assert!(call(&app, &who, "get_site_file", json!({ "path": "teacher/index.html" })).is_ok());

    // Outside it, each thing is answered exactly as a thing that is not there.
    // Asked as them about a thing outside, and as the top account about a thing that is not there: the same
    // sentence, word for word, but for the name or the number.
    let missing = |tool: &str, there: Value, not_there: Value| {
        let (a, b) = (call(&app, &who, tool, there.clone()), call(&app, &builder(), tool, not_there.clone()));
        let word = |v: &Value| ["id", "collection", "name", "path", "target"].iter().find_map(|k| v.get(*k)).map(|x| x.as_str().map(str::to_string).unwrap_or_else(|| x.to_string())).unwrap();
        let said = |r: Result<Value, String>| r.map(|v| v.to_string()).unwrap_or_else(|e| format!("ERR {e}"));
        assert_eq!(said(a), said(b).replace(&word(&not_there), &word(&there)), "{tool}: what is outside reads as what does not exist");
    };
    missing("get_record", json!({ "id": homework }), json!({ "id": 999_999 }));
    missing("get_record", json!({ "id": salary }), json!({ "id": 999_999 }));
    missing("get_collection", json!({ "name": "homework" }), json!({ "name": "nothing" }));
    missing("get_collection", json!({ "name": "salaries" }), json!({ "name": "nothing" }));
    missing("get_site_file", json!({ "path": "student/index.html" }), json!({ "path": "student/none.html" }));
    missing("get_site_file", json!({ "path": "index.html" }), json!({ "path": "none.html" }));
    missing("query_records", json!({ "collection": "homework" }), json!({ "collection": "nothing" }));
    missing("create_record", json!({ "collection": "salaries", "data": { "title": "x" }, "note": "n" }), json!({ "collection": "nothing", "data": { "title": "x" }, "note": "n" }));
    missing("update_record", json!({ "id": homework, "data": { "title": "x" }, "note": "n" }), json!({ "id": 999_999, "data": { "title": "x" }, "note": "n" }));
    missing("delete_record", json!({ "id": salary, "note": "n" }), json!({ "id": 999_999, "note": "n" }));
    missing("list_versions", json!({ "target": "collection:homework" }), json!({ "target": "collection:nothing" }));
    missing("discard_draft", json!({ "target": format!("record:{homework}") }), json!({ "target": "record:999999" }));
    missing("check_page", json!({ "path": "/student/" }), json!({ "path": "/student/zz" }));
    for (tool, args) in [
        ("query_records", json!({ "collection": "homework" })),
        ("aggregate_records", json!({ "collection": "salaries" })),
        ("create_record", json!({ "collection": "homework", "data": { "title": "x" }, "note": "n" })),
        ("change_records", json!({ "collection": "news", "set": { "title": "x" }, "note": "n" })),
        ("update_record", json!({ "id": homework, "data": { "title": "x" }, "note": "n" })),
        ("delete_record", json!({ "id": salary, "note": "n" })),
        ("set_translation", json!({ "id": homework, "lang": "en", "data": {}, "note": "n" })),
        ("discard_draft", json!({ "target": format!("record:{homework}") })),
    ] {
        assert!(call(&app, &who, tool, args.clone()).is_err(), "{tool} {args}");
    }
    assert_eq!(ok(&app, &builder(), "get_record", json!({ "id": homework }))["data"]["title"], "第一课", "and nothing was changed");

    // A list of targets is checked whole, not up to the first one outside: nothing in it that is not theirs is
    // acted on, wherever in the call it is named and whatever comes before it.
    let (second, spare) = (record(&app, "homework", "第二课"), record(&app, "grades", "一条可以丢的"));
    let drafted = |id: i64| app.conn().query_row("SELECT draft IS NOT NULL FROM records WHERE id = ?1", [id], |r| r.get::<_, bool>(0)).unwrap();
    for args in [
        json!({ "targets": [format!("record:{homework}"), format!("record:{second}")] }),
        json!({ "targets": [format!("record:{spare}"), format!("record:{homework}"), format!("record:{second}")] }),
        json!({ "targets": [format!("record:{homework}")], "target": format!("record:{second}") }),
        json!({ "target": format!("record:{second}"), "targets": ["records:homework"] }),
        json!({ "targets": [format!("record:{second}"), 7, null] }),
        json!({ "targets": ["setting:ends", format!("record:{second}")] }),
    ] {
        let _ = call(&app, &who, "discard_draft", args.clone());
        assert!(drafted(homework) && drafted(second) && drafted(salary), "{args}: a draft that is not theirs was thrown away");
    }
    assert!(call(&app, &who, "schedule_publish", json!({ "at": "2099-01-01 00:00", "targets": [format!("record:{grade}"), format!("record:{second}"), "setting:ends"], "note": "n" })).is_err());

    // The whole environment's own things are not theirs at all, whatever the tool's own rights say.
    for tool in ["get_site_notes", "get_site_settings", "list_members", "list_timers", "list_routines", "list_services", "function_log", "list_schedules_of_others"] {
        assert!(call(&app, &who, tool, json!({})).is_err(), "{tool}");
    }
    for (tool, args) in [
        ("run_function", json!({ "path": "/teacher/_fn/x" })),
        ("check_end", json!({ "end": "teacher" })),
        ("write_site_file", json!({ "path": "teacher/index.html", "content": "{{ collection(\"salaries\") }}", "note": "n" })),
        ("create_collection", json!({ "name": "mine", "title": "我的", "note": "n", "fields": [] })),
        ("set_end", json!({ "name": "teacher", "title": "改名", "note": "n" })),
        ("set_view", json!({ "name": "v", "title": "V", "collection": "grades", "columns": ["title"], "note": "n" })),
        ("set_member_data", json!({ "id": 1, "data": { "kind": "teacher" } })),
    ] {
        assert!(call(&app, &who, tool, args.clone()).is_err(), "{tool} {args}");
    }

    // A search finds only what is theirs.
    publish_all(&app);
    let hits = call(&app, &who, "search", json!({ "q": "第一课" })).unwrap();
    assert!(hits.as_array().unwrap().is_empty(), "{hits}");
    assert!(!call(&app, &who, "search", json!({ "q": "三班" })).unwrap().as_array().unwrap().is_empty());
    // Asked for inside a collection that is not theirs: nothing, as inside one that is not there.
    assert_eq!(call(&app, &who, "search", json!({ "q": "第一课", "collection": "homework" })).unwrap(), json!([]));
}

#[test]
fn they_publish_and_take_back_only_what_is_within_reach() {
    let app = app();
    school(&app);
    let who = teacher();
    let grade = record(&app, "grades", "三班");
    let homework = record(&app, "homework", "第一课");
    let live = |id: i64| app.conn().query_row("SELECT published IS NOT NULL FROM records WHERE id = ?1", [id], |r| r.get::<_, bool>(0)).unwrap();

    // Naming what is outside: not waiting, as far as they can tell. Nothing went live.
    let said = call(&app, &who, "publish", json!({ "targets": [format!("record:{homework}")], "note": "发" })).unwrap_err();
    assert!(said.contains("没有待发布的改动"), "{said}");
    assert!(!live(homework));
    // "Everything" is everything of theirs, and what it skipped is not listed.
    let out = call(&app, &who, "publish", json!({ "note": "发" })).unwrap();
    assert!(live(grade) && !live(homework), "{out}");
    assert_eq!((&out["published"], &out["skipped"]), (&json!([format!("record:{grade}")]), &json!([])), "what is not theirs is not even named as skipped");
    // With nothing of theirs waiting, there is nothing waiting.
    assert!(call(&app, &who, "publish", json!({ "note": "发" })).unwrap_err().contains("没有待发布的改动"));

    // A release that changed anything else is not theirs to see or to take back; their own is.
    let theirs = out["release_id"].as_i64().unwrap();
    let mixed = publish_all(&app)["release_id"].as_i64().unwrap();
    let listed: Vec<i64> = call(&app, &who, "list_releases", json!({})).unwrap().as_array().unwrap().iter().map(|r| r["id"].as_i64().unwrap()).collect();
    assert_eq!(listed, [theirs]);
    let (refused, missing) = (call(&app, &who, "undo_release", json!({ "release_id": mixed, "note": "撤" })).unwrap_err(), call(&app, &builder(), "undo_release", json!({ "release_id": 999_999, "note": "撤" })).unwrap_err());
    assert_eq!(refused, missing.replace("999999", &mixed.to_string()));
    assert!(live(homework));
    // The kernel's own way in says the same, without a tool in between (the chat and a chat app use it).
    let direct = cms_harness::changes::undo(&app.conn(), &who, mixed, "撤");
    assert!(direct.is_err());
    assert!(call(&app, &who, "undo_release", json!({ "release_id": theirs, "note": "撤" })).is_ok());

    // A request to publish something outside is not there for them to approve or refuse.
    let second = record(&app, "homework", "第二课");
    let request = cms_harness::requests::create(&app.conn(), &app.ledger().read(), &builder(), &[format!("record:{second}")], "助手申请", "chat:x").unwrap();
    let approved = cms_harness::requests::approve(&app.conn(), &app.ledger().read(), &who, request).map(drop);
    let declined = cms_harness::requests::decline(&app.conn(), &who, request);
    for decided in [approved, declined] {
        assert!(decided.unwrap_err().contains("没有编号为"));
    }
    assert_eq!(cms_harness::requests::get(&app.conn(), request).unwrap().unwrap().status, "pending");
    // And they cannot ask for it either: there is nothing of that name waiting, for them.
    assert!(cms_harness::requests::create(&app.conn(), &app.ledger().read(), &who, &[format!("record:{second}")], "申请", "chat:y").unwrap_err().contains("没有待发布的改动"));
}

fn id_of(app: &Shared, email: &str) -> i64 {
    app.ledger().conn().query_row("SELECT id FROM admins WHERE email = ?1", [email], |r| r.get(0)).unwrap()
}

fn is_top(app: &Shared, email: &str) -> bool {
    app.ledger().conn().query_row("SELECT top FROM admins WHERE email = ?1", [email], |r| r.get(0)).unwrap()
}

#[test]
fn surfaces_are_read_as_they_are_now_and_a_bad_row_gives_none() {
    let app = app();
    school(&app);
    auth::create_admin(&app.ledger().conn(), "top@test", "builder", Some("secret-pass-1")).unwrap();
    auth::create_admin(&app.ledger().conn(), "lead@test", "builder", Some("secret-pass-2")).unwrap();
    let (top, lead) = (id_of(&app, "top@test"), id_of(&app, "lead@test"));
    assert!(is_top(&app, "top@test") && !is_top(&app, "lead@test"), "whoever was first made the environment");
    assert_eq!(auth::ends_of(&app.ledger().conn(), lead), None, "nobody gave them surfaces: the whole environment, as before");

    auth::set_ends(&app.ledger().conn(), lead, Some(&["teacher".to_string()])).unwrap();
    assert_eq!(auth::ends_of(&app.ledger().conn(), lead), Some(vec!["teacher".to_string()]));
    // Whoever acts as them acts with the surfaces they have at that moment.
    let sees = |email: &str, id: i64| {
        let ends = auth::ends_of(&app.ledger().conn(), id);
        cms_harness::tools::call(&app, &auth::admin_actor(email, "builder", ends), "list_collections", json!({})).unwrap().as_array().unwrap().len()
    };
    // The two their surface uses and, being an admin, the one nothing uses yet.
    assert_eq!((sees("lead@test", lead), sees("top@test", top)), (3, 5));
    // The top account has everything, always; and a reset changes neither who is top nor anyone's surfaces.
    assert!(auth::set_ends(&app.ledger().conn(), top, Some(&[])).is_err());
    auth::create_admin(&app.ledger().conn(), "lead@test", "editor", Some("secret-pass-3")).unwrap();
    assert_eq!(auth::ends_of(&app.ledger().conn(), lead), Some(vec!["teacher".to_string()]));
    assert!(is_top(&app, "top@test") && !is_top(&app, "lead@test"));
    // A row that is not a list of names is no surface at all, never all of them.
    app.ledger().conn().execute("UPDATE admins SET ends = 'garbage' WHERE email = 'lead@test'", []).unwrap();
    assert_eq!(auth::ends_of(&app.ledger().conn(), lead), Some(vec![]));
    assert_eq!(sees("lead@test", lead), 0);
    // Back to the whole environment.
    auth::set_ends(&app.ledger().conn(), lead, None).unwrap();
    assert_eq!(auth::ends_of(&app.ledger().conn(), lead), None);
}

/// A session for an admin of the teacher surface: (cookie, csrf).
async fn teacher_session(app: &Shared) -> (String, String) {
    // The builder comes first and is the top account.
    admin_session(app, "builder").await;
    let s = admin_session(app, "editor").await;
    let conn = app.ledger().conn();
    let id: i64 = conn.query_row("SELECT id FROM admins WHERE email = 'editor@test'", [], |r| r.get(0)).unwrap();
    auth::set_ends(&conn, id, Some(&["teacher".to_string()])).unwrap();
    s
}

#[tokio::test]
async fn the_back_office_shows_them_their_surface_as_if_there_were_no_other() {
    let app = app();
    school(&app);
    let (grade, homework) = (record(&app, "grades", "三班"), record(&app, "homework", "第一课"));
    record(&app, "salaries", "王老师");
    let s = teacher_session(&app).await;

    // The sidebar: their surface, the content it uses, and nothing that tells of the rest.
    let (status, _, page) = get_with(&app, "/admin/c/grades", Some(&s.0)).await;
    assert_eq!(status, StatusCode::OK);
    let nav = &page[page.find("<nav class=\"nav\"").unwrap()..page.find("</nav>").unwrap()];
    assert!(nav.contains("老师端") && nav.contains("/admin/c/grades") && nav.contains("/admin/c/lessons"), "{nav}");
    for hidden in ["学生端", "student", "homework", "作业", "salaries", "工资", "news", "新闻", "还没用上的内容", "/admin/env", "/admin/new/", "/admin/timers", "基本信息", "素材库", "data-ends"] {
        assert!(!nav.contains(hidden), "{hidden} in {nav}");
    }

    // Pages of theirs open; a page outside and a page that is not there get the same answer.
    for path in ["/admin", "/admin/c/lessons", &format!("/admin/r/{grade}"), "/admin/publish", "/admin/releases"] {
        assert_eq!(get_with(&app, path, Some(&s.0)).await.0, StatusCode::OK, "{path}");
    }
    let nowhere = get_with(&app, "/admin/c/nothing_at_all", Some(&s.0)).await;
    for path in ["/admin/c/homework", "/admin/c/salaries", "/admin/c/news", &format!("/admin/r/{homework}"), "/admin/r/999999", "/admin/env", "/admin/timers", "/admin/new/end", "/admin/new/content", "/admin/basics", "/admin/e/teacher/basics", "/admin/members", "/admin/media", "/admin/tools", "/admin/hand", "/admin/source", "/admin/navlinks", "/admin/c/homework/export.csv"] {
        let got = get_with(&app, path, Some(&s.0)).await;
        assert_eq!((got.0, got.2.as_str()), (nowhere.0, nowhere.2.as_str()), "{path}");
    }
    assert_eq!(nowhere.0, StatusCode::NOT_FOUND);
    for path in ["/admin/settings/keys", "/admin/settings/backup", "/admin/settings/admins", "/admin/env/end", "/admin/c/grades/field", "/admin/pages/new", "/admin/canvas/text", "/admin/settings/channels/weixin", &format!("/admin/r/{homework}/delete")] {
        assert_eq!(post_form(&app, path, Some(&s), &[("name", "x")]).await.0, StatusCode::NOT_FOUND, "{path}");
    }
    // The workbench opens on a page of theirs and suggests only theirs. Asked for an address of another surface,
    // it shows that address as asked, exactly as it shows one where nothing is: neither is there.
    for asked in ["/admin", "/admin?p=/"] {
        let page = get_with(&app, asked, Some(&s.0)).await.2;
        assert!(page.contains("/teacher/") && !page.contains("/student/") && !page.contains("学生端"), "{asked}");
    }
    let (other, none) = (get_with(&app, "/admin?p=/student/x", Some(&s.0)).await.2, get_with(&app, "/admin?p=/nosuch/x", Some(&s.0)).await.2);
    assert!(!other.contains("学生端") && other.matches("/student/x").count() == none.matches("/nosuch/x").count(), "another surface's address is treated as any address");
    let base = preview_base(&app, &s.0).await;
    let (other, none) = (get_with(&app, &format!("{base}/student/x"), None).await, get_with(&app, &format!("{base}/nosuch/x"), None).await);
    assert_eq!((other.0, other.2.replace("student/x", "·")), (none.0, none.2.replace("nosuch/x", "·")), "and the preview says the same of both, but for the address each was asked");
    // A fold is remembered for a surface of theirs; another's is answered as one that is not there.
    assert_eq!(post_form_with(&app, "/admin/prefs", Some(&s), &[("end", "teacher"), ("fold", "closed")], &[("x-hc-fetch", "1")]).await.0, StatusCode::NO_CONTENT);
    let (other, none) = (post_form(&app, "/admin/prefs", Some(&s), &[("end", "student"), ("fold", "open")]).await, post_form(&app, "/admin/prefs", Some(&s), &[("end", "nobody"), ("fold", "open")]).await);
    assert_eq!((other.0, other.2.replace("student/x", "·")), (none.0, none.2.replace("nosuch/x", "·")));

    // The publish page lists what is theirs to publish, and publishing it leaves the rest waiting.
    let review = get_with(&app, "/admin/publish", Some(&s.0)).await.2;
    assert!(review.contains(&format!("record:{grade}")) && !review.contains(&format!("record:{homework}")) && !review.contains("第一课") && !review.contains("王老师"), "{review}");
    assert_eq!(post_form(&app, "/admin/publish", Some(&s), &[("target", &format!("record:{homework}")), ("note", "发")]).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(post_form(&app, "/admin/publish", Some(&s), &[("target", &format!("record:{grade}")), ("note", "发")]).await.0, StatusCode::SEE_OTHER);
    let live = |id: i64| app.conn().query_row("SELECT published IS NOT NULL FROM records WHERE id = ?1", [id], |r| r.get::<_, bool>(0)).unwrap();
    assert!(live(grade) && !live(homework));
    // A scheduled publish someone else set is not theirs to cancel, by the page or by the tool: it is answered as
    // one that is not there, and it stays. Their own they cancel.
    let at = "2099-01-01 00:00:00";
    let others = cms_harness::schedule::create(&app.conn(), &builder(), at, None, "别人定的").unwrap();
    let waiting = |id: i64| app.conn().query_row("SELECT status FROM schedules WHERE id = ?1", [id], |r| r.get::<_, String>(0)).unwrap();
    let (page, none) = (post_form(&app, &format!("/admin/publish/schedule/{others}/cancel"), Some(&s), &[]).await, post_form(&app, "/admin/publish/schedule/999999/cancel", Some(&s), &[]).await);
    assert_eq!(page.0, none.0);
    assert!(page.2.contains(&format!("没有等待中的定时发布 {others}")) && none.2.contains("没有等待中的定时发布 999999"));
    let who = auth::admin_actor("editor@test", "editor", Some(vec!["teacher".into()]));
    let (tool, missing) = (call(&app, &who, "cancel_schedule", json!({ "id": others })).unwrap_err(), call(&app, &builder(), "cancel_schedule", json!({ "id": 999_999 })).unwrap_err());
    assert_eq!(tool, missing.replace("999999", &others.to_string()));
    assert_eq!(waiting(others), "waiting");
    assert!(!get_with(&app, "/admin/publish", Some(&s.0)).await.2.contains("别人定的"), "nor is it listed for them");
    let own = cms_harness::schedule::create(&app.conn(), &who, at, None, "自己定的").unwrap();
    assert_eq!(post_form(&app, &format!("/admin/publish/schedule/{own}/cancel"), Some(&s), &[]).await.0, StatusCode::SEE_OTHER);
    assert_eq!(waiting(own), "cancelled");
    // Their own account's page opens, with nothing of the environment's on it (tests/admin_reach_settings.rs).
    assert_eq!(get_with(&app, "/admin/settings", Some(&s.0)).await.0, StatusCode::OK);
}

#[tokio::test]
async fn their_preview_shows_their_surfaces_drafts_and_not_anothers() {
    let app = app();
    school(&app);
    let s = teacher_session(&app).await;
    let base = preview_base(&app, &s.0).await;
    let get = |path: &'static str| {
        let (app, base) = (app.clone(), base.clone());
        async move { get_with(&app, &format!("{base}{path}"), None).await }
    };
    assert_eq!(get("/teacher/").await.0, StatusCode::OK);
    assert_eq!(get("/teacher/app.js").await.0, StatusCode::OK);
    // What their pages may load from the site's own folders.
    assert_eq!(get("/site.css").await.0, StatusCode::OK);
    assert_eq!(get("/assets/logo.svg").await.0, StatusCode::OK);
    // Another surface's pages and files, and the site's own pages, are not there; nor is a page that is not there.
    let nowhere = get("/teacher/nothing-here").await;
    for path in ["/student/", "/student/app.js", "/", "/index.html", "/student/_fn/x"] {
        let got = get(path).await;
        assert_eq!(got.0, StatusCode::NOT_FOUND, "{path}");
        assert!(!got.2.contains("学生") && !got.2.contains("student secret") && !got.2.contains("学校"), "{path}: {}", got.2);
    }
    assert_eq!(nowhere.0, StatusCode::NOT_FOUND);
    // The top account's preview shows everything, as before.
    let b = admin_session(&app, "builder").await;
    let all = preview_base(&app, &b.0).await;
    assert_eq!(get_with(&app, &format!("{all}/student/"), None).await.0, StatusCode::OK);
}

/// A session for an admin given these surfaces, made after the top account: (cookie, csrf).
async fn session_with(app: &Shared, ends: &[&str]) -> (String, String) {
    admin_session(app, "builder").await;
    let s = admin_session(app, "editor").await;
    let (list, id): (Vec<String>, i64) = (ends.iter().map(|e| e.to_string()).collect(), id_of(app, "editor@test"));
    auth::set_ends(&app.ledger().conn(), id, Some(&list)).unwrap();
    s
}

#[tokio::test]
async fn a_language_in_front_of_an_address_does_not_change_whose_surface_it_is() {
    let app = app();
    school(&app);
    ok(&app, &builder(), "set_site_settings", json!({ "note": "多语言", "languages": { "list": [{ "code": "zh", "name": "中文" }, { "code": "en", "name": "English" }] } }));
    publish_all(&app);
    let homework = record(&app, "homework", "第一课");
    publish_all(&app);

    // An admin of the site only: the student surface is not theirs in any language, by the preview or by a check.
    let site = session_with(&app, &[""]).await;
    let base = preview_base(&app, &site.0).await;
    for path in ["/student/", "/en/student/", "/en/student/app.js", "/en/teacher/"] {
        let got = get_with(&app, &format!("{base}{path}"), None).await;
        assert!(got.0 == StatusCode::NOT_FOUND && !got.2.contains("学生") && !got.2.contains("student secret"), "{path}: {} {}", got.0, got.2);
    }
    assert_eq!(get_with(&app, &format!("{base}/en/"), None).await.0, StatusCode::OK, "their own site, in English");
    let who = auth::admin_actor("editor@test", "editor", Some(vec![String::new()]));
    for (asked, absent) in [("/en/student/", "/en/student/zz"), ("/student/", "/student/zz")] {
        let (theirs, missing) = (call(&app, &who, "check_page", json!({ "path": asked })).unwrap(), call(&app, &builder(), "check_page", json!({ "path": absent })).unwrap());
        assert_eq!(theirs.to_string(), missing.to_string().replace(absent, asked), "{asked}: checked as a page that is not there");
    }
    // A link by a record's number answers with where that record's page is: not for a record that is not theirs.
    let got = get_with(&app, &format!("{base}/_r/{homework}"), None).await;
    assert!(got.0 == StatusCode::NOT_FOUND && !got.1.contains_key("location"), "{} {:?}", got.0, got.1.get("location"));
    // The workbench shows a page of theirs whatever language the address asked for began with.
    let page = get_with(&app, "/admin?p=/en/student/", Some(&site.0)).await.2;
    assert!(!page.contains("学生端"), "the workbench names another surface");
    // To an admin of the site, a surface's address and an address where nothing is read the same in the preview.
    let (other, none) = (get_with(&app, &format!("{base}/student/x"), None).await, get_with(&app, &format!("{base}/nosuch/x"), None).await);
    assert_eq!((other.0, other.2.replace("student/x", "·")), (none.0, none.2.replace("nosuch/x", "·")));
}

#[tokio::test]
async fn an_admin_of_one_surface_opens_it_in_every_language_and_no_other_surfaces_files() {
    let app = app();
    school(&app);
    ok(&app, &builder(), "set_site_settings", json!({ "note": "多语言", "languages": { "list": [{ "code": "zh", "name": "中文" }, { "code": "en", "name": "English" }] } }));
    publish_all(&app);
    let s = session_with(&app, &["teacher"]).await;
    let base = preview_base(&app, &s.0).await;
    // Their own surface in English is theirs (the same check, seen from the other side).
    for path in ["/teacher/", "/en/teacher/", "/en/teacher/app.js", "/site.css", "/en/site.css"] {
        assert_eq!(get_with(&app, &format!("{base}{path}"), None).await.0, StatusCode::OK, "{path}");
    }
    // Another surface's file is not let through as "the site's own" because a language stands in front of it.
    for path in ["/en/student/app.js", "/en/student/", "/student/app.js"] {
        let got = get_with(&app, &format!("{base}{path}"), None).await;
        assert!(got.0 == StatusCode::NOT_FOUND && !got.2.contains("student secret"), "{path}: {} {}", got.0, got.2);
    }
}

#[test]
fn asking_to_publish_a_collection_outside_reach_says_nothing_of_what_waits_there() {
    let app = app();
    school(&app);
    let who = teacher();
    record(&app, "grades", "三班");
    let salary = record(&app, "salaries", "王老师");
    // Outside with a draft waiting, outside with nothing waiting, and not there at all: the same words, and no
    // record of theirs or anyone's is named.
    let said = |collection: &str| call(&app, &who, "publish", json!({ "targets": [format!("records:{collection}")], "note": "发" })).unwrap_err();
    let (waiting, idle, nowhere) = (said("salaries"), said("news"), said("nothing"));
    assert_eq!(waiting.replace("salaries", "·"), nowhere.replace("nothing", "·"));
    assert_eq!(idle.replace("news", "·"), nowhere.replace("nothing", "·"));
    assert!(!waiting.contains(&format!("record:{salary}")) && !waiting.contains("zz_none"), "{waiting}");
    // The same from the kernel's own way in, which the assistant's publish comes through.
    let direct = cms_harness::changes::expand(&app.conn(), &who, &["records:salaries".to_string()]).unwrap_err();
    let missing = cms_harness::changes::expand(&app.conn(), &builder(), &["records:nothing".to_string()]).unwrap_err();
    assert_eq!(direct, missing.replace("nothing", "salaries"));
    // By its number, a record outside is not waiting, as one that is not there is not.
    let by_number = |id: i64| call(&app, &who, "publish", json!({ "targets": [format!("record:{id}")], "note": "发" })).unwrap_err();
    assert_eq!(by_number(salary).replace(&salary.to_string(), "·"), by_number(999_999).replace("999999", "·"));
    // And their own still publishes.
    assert!(call(&app, &who, "publish", json!({ "targets": ["records:grades"], "note": "发" })).is_ok());
}

/// A model that says "好了。" and keeps what it was sent.
#[derive(Default)]
struct Listening(std::sync::Mutex<Vec<String>>);

impl cms_harness::llm::Model for Listening {
    fn send<'a>(&'a self, system: &'a str, _: &'a [cms_harness::llm::ToolDef], messages: &'a [cms_harness::llm::Message]) -> cms_harness::llm::BoxFut<'a, Result<cms_harness::llm::Reply, String>> {
        Box::pin(async move {
            self.0.lock().unwrap().push(format!("{system}\n{messages:?}"));
            Ok(cms_harness::llm::Reply { content: vec![cms_harness::llm::Block::Text("好了。".into())], stop: cms_harness::llm::Stop::EndTurn, usage: Default::default() })
        })
    }
}

#[tokio::test]
async fn what_they_are_shown_in_passing_is_cut_down_to_what_is_theirs() {
    let app = app();
    school(&app);
    let s = teacher_session(&app).await;
    let who = auth::admin_actor("editor@test", "editor", Some(vec!["teacher".into()]));
    let user = {
        let mut h = axum::http::HeaderMap::new();
        h.insert(axum::http::header::COOKIE, s.0.parse().unwrap());
        cms_harness::web::session::from_cookie(&app.ledger().conn(), &h).unwrap()
    };

    // The count of what waits to be published, on every page and in every event of the chat: theirs alone.
    record(&app, "grades", "三班");
    for title in ["第一课", "第二课", "第三课"] {
        record(&app, "homework", title);
    }
    assert_eq!(cms_harness::web::chat::view(&app, &user)["pending"], 1);

    // A request that is not theirs is not there, whatever became of it: its number tells nothing of how it ended.
    let homework = record(&app, "homework", "第四课");
    let decided = cms_harness::requests::create(&app.conn(), &app.ledger().read(), &builder(), &[format!("record:{homework}")], "申请", "chat:x").unwrap();
    cms_harness::requests::approve(&app.conn(), &app.ledger().read(), &builder(), decided).unwrap();
    for id in [decided, 999_999] {
        let approve = cms_harness::requests::approve(&app.conn(), &app.ledger().read(), &who, id).map(drop).unwrap_err();
        let decline = cms_harness::requests::decline(&app.conn(), &who, id).unwrap_err();
        assert!(approve.starts_with("没有编号为") && decline.starts_with("没有编号为"), "{approve} / {decline}");
    }

    // What the assistant is told they are looking at: a place of theirs, and of anything else nothing.
    let model = std::sync::Arc::new(Listening::default());
    app.set_model(model.clone());
    for (ctx, told) in [("page:/teacher/", true), ("page:/student/", false), ("page:/", false), (&format!("record:{homework}") as &str, false)] {
        assert!(post_form_with(&app, "/admin/chat", Some(&s), &[("text", "看看这里"), ("ctx", ctx)], &[("x-hc-fetch", "1")]).await.0.is_success());
        let before = model.0.lock().unwrap().len();
        for _ in 0..200 {
            if model.0.lock().unwrap().len() > before || !app.chat.get(&user.token_hash).running {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        for _ in 0..200 {
            if !app.chat.get(&user.token_hash).running {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let heard = model.0.lock().unwrap().last().cloned().unwrap_or_default();
        assert_eq!(heard.contains(ctx.trim_start_matches("page:").trim_start_matches("record:")) && heard.contains(ctx), told, "{ctx}");
        post_form_with(&app, "/admin/chat/new", Some(&s), &[], &[("x-hc-fetch", "1")]).await;
    }

    // A relation that points into a collection that is not theirs: the form opens, and offers nothing from there.
    ok(&app, &builder(), "create_collection", json!({ "name": "reviews", "title": "批改", "public_read": true, "note": "建", "fields": [
        { "name": "title", "title": "标题", "type": "text" }, { "name": "of", "title": "哪份作业", "type": "relation", "target": "homework" }] }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "teacher/reviews.html", "content": "{% for r in collection(\"reviews\") %}{{ r.title }}{% endfor %}", "note": "写" }));
    let form = get_with(&app, "/admin/c/reviews?new=1", Some(&s.0)).await;
    assert!(form.0 == StatusCode::OK && !form.2.contains("第一课") && !form.2.contains("第四课"), "{}", form.0);
}

#[test]
fn publishing_checks_name_nothing_outside_and_do_not_probe_it() {
    let app = app();
    school(&app);
    let who = teacher();
    let waiting = record(&app, "homework", "还没发布的作业");
    // A link of theirs to a record outside: whether that record is live is not theirs to learn, so it is not
    // checked. (For the top account the same link to a record that is not live stops the publish.)
    let linking = record(&app, "grades", &format!("见 /_r/{waiting} 和 /_r/999999"));
    let theirs = call(&app, &who, "publish", json!({ "targets": [format!("record:{linking}")], "note": "发" }));
    assert!(theirs.is_ok(), "{theirs:?}");
    // A record of theirs that something outside links to: stopped, and what holds the link is not named.
    let grade = record(&app, "grades", "三班");
    let holder = record(&app, "homework", &format!("成绩见 /_r/{grade}"));
    publish_all(&app);
    call(&app, &who, "delete_record", json!({ "id": grade, "note": "删" })).unwrap();
    let said = call(&app, &who, "publish", json!({ "targets": [format!("record:{grade}")], "note": "发" })).unwrap_err();
    assert!(said.contains("你管理的范围之外还有东西拦着这次发布") && !said.contains(&format!("record:{holder}")), "{said}");
    // The top account is told which.
    let named = call(&app, &builder(), "publish", json!({ "targets": [format!("record:{grade}")], "note": "发" })).unwrap_err();
    assert!(named.contains(&format!("record:{holder}")), "{named}");
}

#[tokio::test]
async fn a_chat_app_connection_is_its_own_admins_and_the_top_accounts() {
    use cms_harness::channels::link::{self, Kind};
    let app = app();
    let boss = admin_session(&app, "builder").await;
    cms_harness::auth::create_admin(&app.ledger().conn(), "second@test", "builder", Some("secret-pass")).unwrap();
    let (_, headers, _) = post_form(&app, "/admin/login", None, &[("email", "second@test"), ("password", "secret-pass")]).await;
    let cookie = headers["set-cookie"].to_str().unwrap().split(';').next().unwrap().to_string();
    let page = get_with(&app, "/admin/settings", Some(&cookie)).await.2;
    let second = (cookie, page.split("name=\"csrf\" value=\"").nth(1).and_then(|r| r.split('"').next()).unwrap().to_string());
    let (top, other) = (id_of(&app, "builder@test"), id_of(&app, "second@test"));
    let of_top = link::create(&app.ledger().conn(), Kind::Telegram, top, "5", &json!({ "token": "t1" })).unwrap();
    let of_other = link::create(&app.ledger().conn(), Kind::Telegram, other, "6", &json!({ "token": "t2" })).unwrap();
    // Another builder is not shown the top account's connection and cannot take it away: to them it is not there.
    assert!(!page.contains(&format!("/admin/settings/channels/{of_top}/delete")));
    let (theirs, none) = (post_form_with(&app, &format!("/admin/settings/channels/{of_top}/delete"), Some(&second), &[], &[("x-hc-fetch", "1")]).await, post_form_with(&app, "/admin/settings/channels/999999/delete", Some(&second), &[], &[("x-hc-fetch", "1")]).await);
    assert_eq!((theirs.0, theirs.2), (none.0, none.2));
    assert!(link::get(&app.ledger().conn(), of_top).is_some());
    // Their own they remove; the top account removes anyone's.
    let own = link::create(&app.ledger().conn(), Kind::Telegram, other, "7", &json!({ "token": "t3" })).unwrap();
    assert_eq!(post_form(&app, &format!("/admin/settings/channels/{own}/delete"), Some(&second), &[]).await.0, StatusCode::SEE_OTHER);
    assert!(get_with(&app, "/admin/settings", Some(&boss.0)).await.2.contains(&format!("/admin/settings/channels/{of_other}/delete")));
    assert_eq!(post_form(&app, &format!("/admin/settings/channels/{of_other}/delete"), Some(&boss), &[]).await.0, StatusCode::SEE_OTHER);
    let gone = link::get(&app.ledger().conn(), of_other).is_none();
    let also = link::get(&app.ledger().conn(), own).is_none();
    assert!(gone && also);
}

#[tokio::test]
async fn they_take_back_changes_within_reach_and_hear_nothing_of_the_rest() {
    let app = app();
    school(&app);
    let (grade, homework) = (record(&app, "grades", "旧"), record(&app, "homework", "旧"));
    publish_all(&app);
    // A change to each, written down as the assistant's writes are.
    let entry = |id: i64| {
        let target = cms_harness::changes::Target::Record(id);
        let before = cms_harness::hand::before(&app.conn(), std::slice::from_ref(&target)).unwrap();
        cms_harness::tools::call(&app, &builder(), "update_record", json!({ "id": id, "data": { "title": "新" }, "note": "改" })).unwrap();
        cms_harness::hand::record(&app.conn(), &builder(), before, &json!({ "kind": "chat", "label": "改" })).unwrap().unwrap()
    };
    let (theirs, other) = (entry(grade), entry(homework));
    let s = session_with(&app, &["teacher"]).await;

    let (status, _, body) = post_form(&app, &format!("/admin/hand/{other}/undo"), Some(&s), &[("along", "0")]).await;
    assert_eq!((status, body.as_str()), (StatusCode::NOT_FOUND, cms_harness::hand::GONE), "as if there were no such change");
    assert_eq!(ok(&app, &builder(), "get_record", json!({ "id": homework }))["data"]["title"], "新");

    let (status, _, body) = post_form(&app, &format!("/admin/hand/{theirs}/undo"), Some(&s), &[("along", "0")]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ok(&app, &builder(), "get_record", json!({ "id": grade }))["data"]["title"], "旧");
    let (status, _, _) = get_with(&app, "/admin/hand", Some(&s.0)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "the list of every change stays the whole environment's");
}
