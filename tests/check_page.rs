//! `check_page`: the builder (the chat, or an agent over MCP) looks at the draft page it just wrote, as the
//! preview would render it, and learns what is wrong with it without a person having to say so.

mod common;

use common::*;
use serde_json::{json, Value};

fn file(app: &cms_harness::Shared, path: &str, content: &str) {
    ok(app, &builder(), "write_site_file", json!({"path": path, "content": content, "note": "写页面"}));
}

fn check(app: &cms_harness::Shared, path: &str) -> Value {
    ok(app, &reader(), "check_page", json!({"path": path}))
}

fn list(v: &Value) -> Vec<&str> {
    v.as_array().unwrap_or_else(|| panic!("not a list: {v}")).iter().filter_map(Value::as_str).collect()
}

const GOOD: &str = "<!doctype html><html lang=\"zh\"><head><meta name=\"viewport\" content=\"width=device-width\"><title>青瓦陶器</title><link rel=\"stylesheet\" href=\"/style.css\"></head>\
<body><h1>慢慢做的器物</h1><h2>最近</h2><p><a href=\"/about\">关于</a> <a href=\"https://example.com/x\">外面</a> <a href=\"#top\">回顶部</a> <a href=\"mailto:a@b.c\">写信</a></p>\
<img src=\"/logo.svg\" alt=\"标志\"></body></html>";

#[test]
fn a_sound_draft_page_comes_back_clean_with_what_it_shows() {
    let app = app();
    file(&app, "index.html", GOOD);
    file(&app, "about.html", "<!doctype html><title>关于</title><h1>关于</h1>");
    file(&app, "style.css", "h1 { color: teal }");
    file(&app, "logo.svg", "<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>");

    let r = check(&app, "/");
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!((r["status"].as_i64(), r["title"].as_str()), (Some(200), Some("青瓦陶器")));
    assert_eq!(list(&r["headings"]), vec!["h1 慢慢做的器物", "h2 最近"]);
    assert!(list(&r["broken_links"]).is_empty() && list(&r["missing_files"]).is_empty() && list(&r["warnings"]).is_empty(), "{r}");
    assert_eq!(r["images_without_alt"], 0);
}

#[test]
fn links_and_files_that_lead_nowhere_are_named() {
    let app = app();
    file(&app, "index.html", "<!doctype html><html lang=\"zh\"><head><meta name=\"viewport\" content=\"width=device-width\"><title>首页</title>\
<link rel=\"stylesheet\" href=\"/gone.css\"><script type=\"module\" src=\"/app.js\"></script></head>\
<body><h1>首页</h1><a href=\"/missing\">没有的页面</a><a href=\"/missing?x=1#y\">同一个</a><a href=\"/account/login\">登录</a><img src=\"/uploads/nope.png\" alt=\"\"></body></html>");

    let r = check(&app, "/");
    assert_eq!(r["ok"], false, "{r}");
    assert_eq!(list(&r["broken_links"]), vec!["/missing", "/account/login"], "each address once; the login page is off");
    assert_eq!(list(&r["missing_files"]), vec!["/gone.css", "/app.js", "/uploads/nope.png"]);
}

#[test]
fn a_page_that_fails_to_render_says_why() {
    let app = app();
    file(&app, "index.html", "<!doctype html><title>首页</title><h1>{{ no_such_function() }}</h1>");
    let r = check(&app, "/");
    assert_eq!(r["ok"], false, "{r}");
    assert_eq!(r["status"], 500);
    assert!(r["error"].as_str().unwrap().contains("no_such_function"), "{r}");
}

#[test]
fn a_page_that_is_not_there_is_a_404_not_a_pass() {
    let app = app();
    file(&app, "index.html", GOOD);
    let r = check(&app, "/nowhere");
    assert_eq!((r["ok"].as_bool(), r["status"].as_i64()), (Some(false), Some(404)), "{r}");
    let e = err(&app, &reader(), "check_page", json!({"path": "nowhere"}));
    assert!(e.contains('/'), "a path starts with a slash: {e}");
}

#[test]
fn what_a_careful_builder_would_fix_comes_as_warnings() {
    let app = app();
    file(&app, "index.html", "<html><body><h1>一</h1><h1>二</h1><img src=\"/a.png\"><img src=\"/b.png\" alt=\"\"></body></html>");
    file(&app, "a.png", "iVBORw0KGgo=");
    file(&app, "b.png", "iVBORw0KGgo=");
    let r = check(&app, "/");
    let warnings = list(&r["warnings"]).join("\n");
    for needs in ["<title>", "viewport", "lang", "h1"] {
        assert!(warnings.contains(needs), "{needs} missing from: {warnings}");
    }
    assert_eq!(r["images_without_alt"], 1, "alt=\"\" is a decision; no alt at all is an omission");
    assert_eq!(r["ok"], true, "warnings alone do not fail the page: {r}");
}

#[test]
fn it_reads_the_draft_not_the_live_site() {
    let app = app();
    file(&app, "index.html", "<!doctype html><title>第一版</title><h1>第一版</h1>");
    publish_all(&app);
    file(&app, "index.html", "<!doctype html><title>第二版</title><h1>第二版</h1>");
    assert_eq!(check(&app, "/")["title"], "第二版");
}

#[test]
fn a_link_the_template_wrote_is_read_as_the_browser_reads_it() {
    let app = app();
    // Template output writes a slash as an entity: the link is still /about.
    file(&app, "index.html", "<!doctype html><title>首页</title><h1>首页</h1><a href=\"{{ '/about' }}\">关于</a> <a href=\"{{ '/nowhere' }}?x=1#top\">没有</a>");
    file(&app, "about.html", "<!doctype html><title>关于</title><h1>关于</h1>");
    let r = check(&app, "/");
    assert_eq!(list(&r["broken_links"]), vec!["/nowhere"], "{r}");
}

#[test]
fn what_the_site_will_not_run_is_not_a_pass() {
    let app = app();
    file(&app, "index.html", "<!doctype html><html lang=\"zh\"><head><meta name=\"viewport\" content=\"width=device-width\"><title>首页</title>\
<script src=\"https://cdn.example.com/lib.js\"></script></head><body><h1>首页</h1><button onclick=\"go()\">去</button><script>function go() {}</script></body></html>");
    let r = check(&app, "/");
    assert_eq!(r["ok"], false, "script written into the page does not run on the live site: {r}");
    let kinds: Vec<&str> = r["will_not_work"].as_array().unwrap().iter().map(|p| p["kind"].as_str().unwrap()).collect();
    assert!(kinds.contains(&"inline_script") && kinds.contains(&"inline_handler") && kinds.contains(&"outside_script"), "{r}");
    assert!(r["will_not_work"].as_array().unwrap().iter().all(|p| !p["fix"].as_str().unwrap_or_default().is_empty()), "{r}");

    // The same page with its script in a file is a pass.
    file(&app, "index.html", "<!doctype html><html lang=\"zh\"><head><meta name=\"viewport\" content=\"width=device-width\"><title>首页</title></head><body><h1>首页</h1><button id=\"go\">去</button><script src=\"/app.js\"></script></body></html>");
    file(&app, "app.js", "document.getElementById('go').addEventListener('click', () => {})");
    let r = check(&app, "/");
    assert_eq!((r["ok"].as_bool(), r["will_not_work"].as_array().map(Vec::len)), (Some(true), Some(0)), "{r}");
}

#[test]
fn a_page_is_checked_as_the_member_who_will_see_it_before_any_member_exists() {
    let app = app();
    ok(&app, &builder(), "set_member_login", json!({"enabled": true, "note": "登录"}));
    ok(&app, &builder(), "set_end", json!({"name": "teacher", "title": "老师端", "enter": "member.kind == 'teacher'", "note": "老师端"}));
    file(&app, "teacher/index.html", "<!doctype html><title>{{ member.class }} 班的作业</title><h1>{{ member.name }}</h1>");

    // Nothing is published and nobody has signed up: the page is still seen as a teacher of class 3 would see it.
    let r = ok(&app, &reader(), "check_page", json!({"path": "/teacher/", "member": {"name": "王老师", "kind": "teacher", "class": 3}}));
    assert_eq!((r["title"].as_str(), r["door"].as_str()), (Some("3 班的作业"), Some("open")), "{r}");
    assert_eq!(list(&r["headings"]), vec!["h1 王老师"]);
    // What the door of the surface would say to others.
    let r = ok(&app, &reader(), "check_page", json!({"path": "/teacher/", "member": {"kind": "student"}}));
    assert_eq!(r["door"], "refused", "{r}");
    assert_eq!(check(&app, "/teacher/")["door"], "login");
    file(&app, "index.html", "<!doctype html><title>首页</title><h1>首页</h1>");
    assert_eq!(check(&app, "/")["door"], "open");
}

#[test]
fn a_page_is_checked_with_the_query_it_is_asked_for() {
    let app = app();
    ok(&app, &builder(), "set_member_login", json!({"enabled": true, "note": "登录"}));
    ok(&app, &builder(), "set_end", json!({"name": "teacher", "title": "老师端", "enter": "members", "note": "老师端"}));
    file(&app, "teacher.html", "<!doctype html><title>老师</title><h1>{{ request.query.tab }}</h1>");
    file(&app, "list/probe.html", "<!doctype html><title>第 {{ request.query.page }} 页</title><h1>{{ request.query.q }}</h1><a href=\"other\">旁边</a>");
    file(&app, "list/other.html", "<!doctype html><title>旁边</title><h1>旁边</h1>");

    let r = check(&app, "/list/probe?page=2&q=%E9%99%B6%E7%93%B7+%E6%9D%AF&next=/a/b");
    assert_eq!((r["status"].as_i64(), r["title"].as_str()), (Some(200), Some("第 2 页")), "{r}");
    assert_eq!(list(&r["headings"]), vec!["h1 陶瓷 杯"]);
    assert!(list(&r["broken_links"]).is_empty(), "a link beside the page is beside its path, not its query: {r}");
    // The door is the one of the path.
    let r = check(&app, "/teacher?tab=classes");
    assert_eq!((list(&r["headings"]), r["door"].as_str()), (vec!["h1 classes"], Some("login")), "{r}");
}

#[tokio::test]
async fn a_member_a_page_is_checked_as_is_one_person_at_the_door_and_in_every_rule() {
    use tower::ServiceExt;
    let app = app();
    ok(&app, &builder(), "set_member_login", json!({"enabled": true, "note": "登录"}));
    ok(&app, &builder(), "create_collection", json!({"name": "leads", "title": "线索", "read": "record.dept == member.dept", "note": "建",
        "fields": [{"name": "title", "title": "标题", "type": "text"}, {"name": "dept", "title": "部门", "type": "text"}]}));
    ok(&app, &builder(), "create_collection", json!({"name": "notices", "title": "通知", "read": "members", "note": "建",
        "fields": [{"name": "title", "title": "标题", "type": "text"}]}));
    for (title, dept) in [("销售的线索", "sales"), ("运营的线索", "ops")] {
        ok(&app, &builder(), "create_record", json!({"collection": "leads", "data": {"title": title, "dept": dept}, "note": "写"}));
    }
    ok(&app, &builder(), "create_record", json!({"collection": "notices", "data": {"title": "周五开会"}, "note": "写"}));
    ok(&app, &builder(), "set_end", json!({"name": "sales", "title": "销售端", "enter": "member.dept == 'sales'", "note": "建"}));
    ok(&app, &builder(), "set_end", json!({"name": "staff", "title": "员工端", "enter": "members", "note": "建"}));
    let page = "<!doctype html><title>{{ member.dept }}</title>{% for l in collection('leads') %}<h2>{{ l.title }}</h2>{% endfor %}{% for n in collection('notices') %}<h3>{{ n.title }}</h3>{% endfor %}";
    file(&app, "sales/index.html", page);
    file(&app, "staff/index.html", page);
    file(&app, "sales/_fn/who.js", "export default function (req) { return req.member; }");
    publish_all(&app);
    // One real member, in sales.
    let resp = cms_harness::api::router(app.clone())
        .oneshot(axum::http::Request::post("/api/v1/members/signup").header("content-type", "application/json")
            .body(axum::body::Body::from(json!({"email": "real@example.com", "password": "long-enough-1"}).to_string())).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let real = ok(&app, &reader(), "list_members", json!({}))["items"][0]["id"].as_i64().unwrap();
    ok(&app, &editor(), "set_member_data", json!({"id": real, "data": {"dept": "sales"}, "note": "x"}));

    let seen = |path: &str, member: Value| {
        let r = ok(&app, &reader(), "check_page", json!({"path": path, "member": member}));
        (r["door"].as_str().unwrap().to_string(), list(&r["headings"]).join("|"))
    };
    let in_sales = ("open".to_string(), "h2 销售的线索|h3 周五开会".to_string());
    assert_eq!(seen("/sales/", json!({"id": real + 100, "dept": "sales"})), in_sales, "nobody has this id: they are what was given");
    assert_eq!(seen("/sales/", json!({"dept": "sales"})), in_sales, "no id at all");
    assert_eq!(seen("/sales/", json!({"id": real})), in_sales, "a real member comes with what is stored about them");
    assert_eq!(seen("/sales/", json!({"id": real, "dept": "ops"})), ("refused".to_string(), "h2 运营的线索|h3 周五开会".to_string()), "what was given wins over what is stored");
    assert_eq!(seen("/staff/", json!({"dept": "ops"})).0, "open", "someone tried out without an id is still logged in");

    // A function is tried as the same person.
    let r = ok(&app, &reader(), "run_function", json!({"path": "/sales/_fn/who", "member": {"id": real}}));
    assert_eq!((r["status"].as_i64(), r["body"]["dept"].as_str(), r["body"]["email"].as_str()), (Some(200), Some("sales"), Some("real@example.com")), "{r}");
    let r = ok(&app, &reader(), "run_function", json!({"path": "/sales/_fn/who", "member": {"id": real, "dept": "ops"}}));
    assert_eq!(r["status"], 403, "{r}");
}
