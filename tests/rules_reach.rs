//! Rules that look past the record in hand: into another collection (`exists`), along a relation
//! (`record.article.dept`), at the clock (`now`, `today`) and into a list (`in [...]`).

mod common;

use axum::http::{header, Method, Request, StatusCode};
use cms_harness::Shared;
use common::*;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

async fn send(app: &Shared, method: Method, path: &str, body: Option<Value>, cookie: Option<&str>) -> (StatusCode, Value) {
    let mut r = Request::builder().method(method).uri(path).header(header::CONTENT_TYPE, "application/json");
    if let Some(c) = cookie {
        r = r.header(header::COOKIE, c).header(header::ORIGIN, "http://127.0.0.1:4200");
    }
    let body = body.map_or_else(axum::body::Body::empty, |b| axum::body::Body::from(b.to_string()));
    let resp = cms_harness::api::router(app.clone()).oneshot(r.body(body).unwrap()).await.unwrap();
    let s = resp.status();
    let b = resp.into_body().collect().await.unwrap().to_bytes();
    (s, serde_json::from_slice(&b).unwrap_or(Value::Null))
}

/// Signs a member up; their cookie. Members are numbered 1, 2, 3 in the order they sign up.
async fn member(app: &Shared, email: &str) -> String {
    let resp = cms_harness::api::router(app.clone())
        .oneshot(Request::post("/api/v1/members/signup").header(header::CONTENT_TYPE, "application/json")
            .body(axum::body::Body::from(json!({"email": email, "password": "long-enough-1"}).to_string())).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    resp.headers()[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap().to_string()
}

fn collection(app: &Shared, def: Value) {
    ok(app, &builder(), "create_collection", def);
}

fn record(app: &Shared, collection: &str, data: Value) -> i64 {
    ok(app, &builder(), "create_record", json!({"collection": collection, "data": data, "note": "x"}))["id"].as_i64().unwrap()
}

/// The titles a member (or a visitor) is given when they list a collection.
async fn titles(app: &Shared, collection: &str, cookie: Option<&str>) -> Vec<String> {
    let (s, v) = send(app, Method::GET, &format!("/api/v1/content/{collection}?sort=id"), None, cookie).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    v["items"].as_array().unwrap().iter().map(|i| i["title"].as_str().unwrap_or_default().to_string()).collect()
}

const MEMBER_OF_ITS_ORG: &str = "exists(memberships, it.member == member.id and it.org == record.org)";

/// Two organisations, three people: alice runs org 1, bob is a member of org 2, carol belongs to neither.
async fn tenants(app: &Shared) -> (String, String, String) {
    ok(app, &builder(), "set_member_login", json!({"enabled": true, "note": "登录"}));
    collection(app, json!({"name": "memberships", "title": "成员关系", "note": "x", "fields": [
        {"name": "member", "title": "会员", "type": "number", "index": true},
        {"name": "org", "title": "组织", "type": "number", "index": true},
        {"name": "role", "title": "角色", "type": "select", "options": ["owner", "admin", "member"]}]}));
    collection(app, json!({"name": "tasks", "title": "任务", "note": "x",
        "read": MEMBER_OF_ITS_ORG,
        "create": "exists(memberships, it.member == member.id and it.org == data.org)",
        "update": "exists(memberships, it.member == member.id and it.org == record.org and it.role in ['owner', 'admin'])",
        "fields": [{"name": "title", "title": "标题", "type": "text", "required": true}, {"name": "org", "title": "组织", "type": "number", "index": true}]}));
    record(app, "memberships", json!({"member": 1, "org": 1, "role": "admin"}));
    record(app, "memberships", json!({"member": 2, "org": 2, "role": "member"}));
    record(app, "tasks", json!({"title": "一号组织的任务", "org": 1}));
    record(app, "tasks", json!({"title": "二号组织的任务", "org": 2}));
    publish_all(app);
    (member(app, "alice@example.com").await, member(app, "bob@example.com").await, member(app, "carol@example.com").await)
}

#[tokio::test]
async fn a_rule_looks_into_another_collection_for_who_belongs() {
    let app = app();
    let (alice, bob, carol) = tenants(&app).await;

    // Reading: each sees the tasks of the organisation they are in, by a row in another collection.
    assert_eq!(titles(&app, "tasks", Some(&alice)).await, ["一号组织的任务"]);
    assert_eq!(titles(&app, "tasks", Some(&bob)).await, ["二号组织的任务"]);
    assert!(titles(&app, "tasks", Some(&carol)).await.is_empty(), "no membership, nothing");
    assert!(titles(&app, "tasks", None).await.is_empty(), "a visitor is in no organisation");
    assert_eq!(send(&app, Method::GET, "/api/v1/content/tasks/4", None, Some(&alice)).await.0, StatusCode::NOT_FOUND, "another organisation's task by its number");

    // Adding: only into an organisation one belongs to.
    assert_eq!(send(&app, Method::POST, "/api/v1/content/tasks", Some(json!({"title": "新的", "org": 1})), Some(&alice)).await.0, StatusCode::CREATED);
    assert_eq!(send(&app, Method::POST, "/api/v1/content/tasks", Some(json!({"title": "越界", "org": 2})), Some(&alice)).await.0, StatusCode::FORBIDDEN);

    // Changing: the role in that row decides (`in [...]`).
    assert_eq!(send(&app, Method::PATCH, "/api/v1/content/tasks/3", Some(json!({"title": "改过"})), Some(&alice)).await.0, StatusCode::OK);
    assert_eq!(send(&app, Method::PATCH, "/api/v1/content/tasks/4", Some(json!({"title": "改过"})), Some(&bob)).await.0, StatusCode::FORBIDDEN, "a plain member may not");
    assert_eq!(send(&app, Method::PATCH, "/api/v1/content/tasks/4", Some(json!({"title": "改过"})), Some(&alice)).await.0, StatusCode::FORBIDDEN, "nor may another organisation's admin");

    // A membership taken away closes the door at once.
    ok(&app, &builder(), "delete_record", json!({"id": 1, "note": "移除"}));
    publish_all(&app);
    assert!(titles(&app, "tasks", Some(&alice)).await.is_empty());
}

#[tokio::test]
async fn the_door_of_a_surface_can_ask_the_data_too() {
    let app = app();
    let (alice, bob, _) = tenants(&app).await;
    ok(&app, &builder(), "set_end", json!({"name": "staff", "title": "管理端", "note": "x", "accounts": "site", "enter": "exists(memberships, it.member == member.id and it.role == 'admin')"}));
    ok(&app, &builder(), "write_site_file", json!({"path": "staff/index.html", "content": "<h1>管理端</h1>", "note": "x"}));
    publish_all(&app);
    assert_eq!(get_with(&app, "/staff/", Some(&alice)).await.0, StatusCode::OK);
    assert_eq!(get_with(&app, "/staff/", Some(&bob)).await.0, StatusCode::FORBIDDEN);
    assert_eq!(get_with(&app, "/staff/", None).await.0, StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn a_rule_follows_a_relation_to_the_record_it_points_at() {
    let app = app();
    ok(&app, &builder(), "set_member_login", json!({"enabled": true, "note": "登录"}));
    collection(&app, json!({"name": "articles", "title": "文章", "note": "x", "read": "public", "fields": [
        {"name": "title", "title": "标题", "type": "text"}, {"name": "dept", "title": "部门", "type": "text", "index": true}]}));
    collection(&app, json!({"name": "comments", "title": "评论", "note": "x",
        "read": "record.article.dept == member.dept",
        "create": "data.article.dept == member.dept",
        "fields": [{"name": "title", "title": "内容", "type": "text"}, {"name": "article", "title": "文章", "type": "relation", "target": "articles", "index": true}]}));
    let (dev, sales) = (record(&app, "articles", json!({"title": "部署指南", "dept": "dev"})), record(&app, "articles", json!({"title": "报价单", "dept": "sales"})));
    record(&app, "comments", json!({"title": "研发的评论", "article": dev}));
    record(&app, "comments", json!({"title": "销售的评论", "article": sales}));
    publish_all(&app);
    let (ann, sam) = (member(&app, "ann@example.com").await, member(&app, "sam@example.com").await);
    ok(&app, &builder(), "set_member_data", json!({"id": 1, "data": {"dept": "dev"}, "note": "x"}));
    ok(&app, &builder(), "set_member_data", json!({"id": 2, "data": {"dept": "sales"}, "note": "x"}));

    assert_eq!(titles(&app, "comments", Some(&ann)).await, ["研发的评论"]);
    assert_eq!(titles(&app, "comments", Some(&sam)).await, ["销售的评论"]);
    assert!(titles(&app, "comments", None).await.is_empty());
    let post = |article: i64, who: String| { let app = app.clone(); async move { send(&app, Method::POST, "/api/v1/content/comments", Some(json!({"title": "我来说一句", "article": article})), Some(&who)).await.0 } };
    assert_eq!(post(dev, ann.clone()).await, StatusCode::CREATED, "a comment on an article of one's own department");
    assert_eq!(post(sales, ann).await, StatusCode::FORBIDDEN, "not on another department's");
    assert_eq!(post(999, sam).await, StatusCode::FORBIDDEN, "an article that is not there belongs to no department");
}

#[tokio::test]
async fn a_rule_knows_what_time_it_is() {
    let app = app();
    ok(&app, &builder(), "set_member_login", json!({"enabled": true, "note": "登录"}));
    collection(&app, json!({"name": "slots", "title": "时段", "note": "x", "read": "record.start > now", "create": "members",
        "delete": "record.owner == member.id and record.start > now",
        "fields": [{"name": "title", "title": "名称", "type": "text"}, {"name": "start", "title": "开始", "type": "date", "index": true}]}));
    publish_all(&app);
    let me = member(&app, "me@example.com").await;
    for (title, start) in [("过去的", "2001-01-01T00:00:00Z"), ("将来的", "2999-01-01T00:00:00Z")] {
        assert_eq!(send(&app, Method::POST, "/api/v1/content/slots", Some(json!({"title": title, "start": start})), Some(&me)).await.0, StatusCode::CREATED);
    }
    assert_eq!(titles(&app, "slots", None).await, ["将来的"], "only what has not begun is listed");
    assert_eq!(send(&app, Method::DELETE, "/api/v1/content/slots/1", None, Some(&me)).await.0, StatusCode::FORBIDDEN, "what has begun cannot be cancelled");
    assert_eq!(send(&app, Method::DELETE, "/api/v1/content/slots/2", None, Some(&me)).await.0, StatusCode::OK);

    // A page that lists by the clock is drawn each time: a copy kept would go on showing what has since begun.
    ok(&app, &builder(), "write_site_file", json!({"path": "index.html", "note": "x", "content": "<ul>{% for s in collection('slots') %}<li>{{ s.title }}</li>{% endfor %}</ul>"}));
    publish_all(&app);
    for _ in 0..2 {
        let (_, headers, _) = get_with(&app, "/", None).await;
        assert!(headers.get("x-cms-cache").is_none(), "{headers:?}");
    }
    // `today` is the date alone.
    ok(&app, &builder(), "update_collection", json!({"name": "slots", "read": "record.start >= today", "note": "x"}));
}

#[test]
fn a_rule_that_reaches_where_it_cannot_is_refused_with_the_reason() {
    let app = app();
    collection(&app, json!({"name": "memberships", "title": "成员关系", "note": "x", "fields": [
        {"name": "member", "title": "会员", "type": "number", "index": true}, {"name": "org", "title": "组织", "type": "number"}]}));
    let try_rule = |rule: &str| {
        err(&app, &builder(), "create_collection", json!({"name": "tasks", "title": "任务", "note": "x", "read": rule,
            "fields": [{"name": "title", "title": "标题", "type": "text"}, {"name": "org", "title": "组织", "type": "number"}, {"name": "status", "title": "状态", "type": "text"}]}))
    };
    for (rule, says) in [
        ("exists(nowhere, it.member == member.id)", "nowhere"),
        ("exists(memberships, it.nope == member.id)", "nope"),
        ("exists(memberships, exists(memberships, it.member == 1))", "exists"),
        ("it.member == member.id", "exists"),
        ("exists(memberships)", "条件"),
        ("record.title.dept == 1", "title"),
        ("record.status in 'open'", "["),
        ("record.status in []", "in"),
    ] {
        let e = try_rule(rule);
        assert!(e.contains(says), "{rule} → {e}");
    }
    // A rule may look into its own collection, and name one that is still a draft.
    ok(&app, &builder(), "create_collection", json!({"name": "tasks", "title": "任务", "note": "x",
        "read": "exists(tasks, it.org == record.org and it.status == 'lead') or exists(memberships, it.member == member.id)",
        "fields": [{"name": "title", "title": "标题", "type": "text"}, {"name": "org", "title": "组织", "type": "number"}, {"name": "status", "title": "状态", "type": "text"}]}));
}

#[test]
fn looking_into_another_collection_goes_by_its_index() {
    let app = app();
    collection(&app, json!({"name": "memberships", "title": "成员关系", "note": "x", "fields": [
        {"name": "member", "title": "会员", "type": "number", "index": true}, {"name": "org", "title": "组织", "type": "number", "index": true}]}));
    collection(&app, json!({"name": "tasks", "title": "任务", "note": "x", "read": MEMBER_OF_ITS_ORG,
        "fields": [{"name": "title", "title": "标题", "type": "text"}, {"name": "org", "title": "组织", "type": "number", "index": true}]}));
    publish_all(&app);
    let conn = app.conn();
    // SQLite's own words; on Postgres the planner is asked the same question in its words.
    let def = cms_harness::changes::live_def(&conn, "tasks").unwrap();
    let rule = cms_harness::rules::compile(&conn, Some(&def), MEMBER_OF_ITS_ORG, Some(&json!({"id": 7})), None).unwrap();
    let explain = match conn.engine() {
        cms_harness::db::Engine::Sqlite => "EXPLAIN QUERY PLAN",
        cms_harness::db::Engine::Postgres => "EXPLAIN",
    };
    let sql = format!("{explain} SELECT id FROM records WHERE collection = 'tasks' AND published IS NOT NULL AND {}", rule.sql);
    let plan: Vec<String> = conn
        .prepare(&sql)
        .unwrap()
        .query_map(cms_harness::db::params_from_iter(rule.params.clone()), |r| r.get::<_, String>(if conn.engine() == cms_harness::db::Engine::Sqlite { 3 } else { 0 }))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let plan = plan.join("\n");
    assert!(plan.contains("hc:memberships:"), "the look into memberships uses one of its indexes:\n{plan}");
}

/// A page kept for visitors is drawn again when a collection its read rule looked into changes: otherwise it would
/// go on showing what the rule no longer lets anyone see.
#[tokio::test]
async fn a_kept_page_is_redrawn_when_what_its_rule_looked_at_changes() {
    let app = app();
    collection(&app, json!({"name": "approvals", "title": "批准", "note": "x", "fields": [{"name": "article", "title": "文章", "type": "number", "index": true}]}));
    collection(&app, json!({"name": "sections", "title": "栏目", "note": "x", "fields": [{"name": "open", "title": "公开", "type": "boolean"}]}));
    collection(&app, json!({"name": "articles", "title": "文章", "note": "x", "read": "exists(approvals, it.article == record.id)",
        "fields": [{"name": "title", "title": "标题", "type": "text"}]}));
    collection(&app, json!({"name": "notes", "title": "短讯", "note": "x", "read": "record.section.open == true",
        "fields": [{"name": "title", "title": "标题", "type": "text"}, {"name": "section", "title": "栏目", "type": "relation", "target": "sections"}]}));
    let article = record(&app, "articles", json!({"title": "批准过的文章"}));
    let approval = record(&app, "approvals", json!({"article": article}));
    let section = record(&app, "sections", json!({"open": true}));
    record(&app, "notes", json!({"title": "公开栏目的短讯", "section": section}));
    for (page, name) in [("a.html", "articles"), ("n.html", "notes")] {
        let content = format!("<ul>{{% for r in collection('{name}') %}}<li>{{{{ r.title }}}}</li>{{% endfor %}}</ul>");
        ok(&app, &builder(), "write_site_file", json!({"path": page, "note": "x", "content": content}));
    }
    publish_all(&app);
    for (path, title) in [("/a", "批准过的文章"), ("/n", "公开栏目的短讯")] {
        assert!(get_with(&app, path, None).await.2.contains(title));
        let (_, headers, _) = get_with(&app, path, None).await;
        assert_eq!(headers.get("x-cms-cache").unwrap(), "hit", "the page is kept");
    }

    ok(&app, &builder(), "delete_record", json!({"id": approval, "note": "撤回批准"}));
    ok(&app, &builder(), "update_record", json!({"id": section, "data": {"open": false}, "note": "关闭栏目"}));
    publish_all(&app);
    assert!(!get_with(&app, "/a", None).await.2.contains("批准过的文章"), "the approval is gone, so is the article");
    assert!(!get_with(&app, "/n", None).await.2.contains("公开栏目的短讯"), "the section closed, so did its notes");
}
