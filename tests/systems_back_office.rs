//! The back office, the tools and the admin's chat, one system at a time: the system a page shows is the one its
//! address names (`?system=`), else the one last picked, else the admin's own; an admin given only an 端 of
//! system B is on B and cannot name another, by address or by tool.
mod common;

use axum::http::{header, StatusCode};
use cms_harness::auth::{self, Actor, Scope};
use cms_harness::llm::{Block, BoxFut, Message, Model, Reply, Stop, ToolDef, Usage};
use cms_harness::Shared;
use common::*;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

/// System `site` with news of its own; system `b` ("系统乙") with its 端 `bend`, a page, news of its own, open
/// sign-up and one member. The top account is `builder@test`, signed in: (cookie, csrf).
async fn two(app: &Shared) -> (String, String) {
    let s = admin_session(app, "builder").await;
    ok(app, &builder(), "create_system", json!({"name": "b", "title": "系统乙", "note": "x"}));
    for (sys, title) in [("site", "网站新闻"), ("b", "乙的新闻")] {
        ok(app, &builder(), "create_collection", json!({"system": sys, "name": "news", "title": title, "read": "public", "note": "x",
            "fields": [{"name": "title", "title": "标题", "type": "text", "required": true}]}));
        ok(app, &builder(), "create_record", json!({"system": sys, "collection": "news", "data": {"title": format!("{sys} 的新闻")}, "note": "x"}));
    }
    ok(app, &builder(), "write_site_file", json!({"path": "index.html", "content": "<h1>网站首页</h1>", "note": "x"}));
    ok(app, &builder(), "set_member_login", json!({"system": "b", "enabled": true, "note": "x"}));
    ok(app, &builder(), "set_end", json!({"system": "b", "name": "bend", "title": "乙端", "signup": true, "note": "x"}));
    ok(app, &builder(), "write_site_file", json!({"system": "b", "path": "bend/index.html", "content": "<h1>乙的页面</h1>{% for n in collection('news') %}<p>{{ n.title }}</p>{% endfor %}<a href=\"/api/v1/members/logout\">退出</a>", "note": "x"}));
    for sys in ["site", "b"] {
        ok(app, &builder(), "publish", json!({"system": sys, "note": "发布"}));
    }
    ok(app, &builder(), "create_member", json!({"system": "b", "end": "bend", "email": "worker@b.test", "password": "long-enough-1", "note": "x"}));
    s
}

/// An admin (not the top one) given only 端 `bend` of system B: (cookie, csrf).
async fn of_b_only(app: &Shared) -> (String, String) {
    auth::create_admin(&app.ledger().conn(), "lead@test", "builder", Some("secret-pass")).unwrap();
    let id: i64 = app.ledger().conn().query_row("SELECT id FROM admins WHERE email = 'lead@test'", [], |r| r.get(0)).unwrap();
    auth::set_ends(&app.ledger().conn(), id, Some(&["bend".to_string()])).unwrap();
    let (status, headers, body) = post_form(app, "/admin/login", None, &[("email", "lead@test"), ("password", "secret-pass")]).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
    let cookie = headers[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap().to_string();
    let mut h = axum::http::HeaderMap::new();
    h.insert(header::COOKIE, cookie.parse().unwrap());
    let csrf = cms_harness::web::session::from_cookie(&app.ledger().conn(), &h).unwrap().csrf;
    (cookie, csrf)
}

fn lead() -> Actor {
    Actor { name: "lead@test".into(), scopes: vec![Scope::Read, Scope::Write, Scope::Structure, Scope::Publish], admin: true, ends: Some(vec!["bend".into()]) }
}

fn with(cookie: &str, system: &str) -> String {
    format!("{cookie}; hc_system={system}")
}

fn titles(app: &Shared, sys: &str) -> Vec<String> {
    let found = ok(app, &builder(), "query_records", json!({"system": sys, "collection": "news", "limit": 100}));
    found["items"].as_array().unwrap().iter().map(|r| r["data"]["title"].as_str().unwrap_or_default().to_string()).collect()
}

#[test]
fn every_tool_of_a_system_says_which_system_it_is_about() {
    for spec in cms_harness::tools::specs() {
        let has = spec.schema["properties"].get("system").is_some();
        let harness = ["list_systems", "create_system", "delete_system", "move_end", "rehearse_upgrade"].contains(&spec.name);
        assert_eq!(has, !harness, "{}", spec.name);
    }
    // The admin's chat is about one system: its tools are not asked which.
    let chat = cms_harness::chat::chat_tools(&builder());
    assert!(chat.iter().all(|t| t.input_schema["properties"].get("system").is_none()));
    // A tool that takes nothing says so as an object or not at all: a strict model service (DeepSeek) refuses a
    // `"properties": null`, and with it every turn of the chat.
    for t in &chat {
        assert!(t.input_schema.get("properties").is_none_or(|p| p.is_object()), "{}: {}", t.name, t.input_schema);
    }
    assert!(chat.iter().any(|t| t.name == "list_systems"), "the tool that takes nothing is offered");
}

#[tokio::test]
async fn an_admin_of_an_end_of_b_works_on_b_alone_by_tool() {
    let app = app();
    two(&app).await;
    of_b_only(&app).await;
    // Their own system without naming it.
    let ends = ok(&app, &lead(), "list_ends", json!({}));
    assert!(ends.as_array().unwrap().iter().any(|e| e["name"] == "bend"), "{ends}");
    ok(&app, &lead(), "create_record", json!({"collection": "news", "data": {"title": "领班加的"}, "note": "x"}));
    assert!(titles(&app, "b").contains(&"领班加的".to_string()));
    assert!(!titles(&app, "site").contains(&"领班加的".to_string()));
    // Another system is not there for them, by name or by default.
    for named in ["site", "nobody"] {
        let e = err(&app, &lead(), "list_collections", json!({"system": named}));
        assert!(e.contains(&format!("没有叫“{named}”的系统")), "{e}");
    }
    assert!(err(&app, &lead(), "list_systems", json!({})).contains("不是整个环境"));
    // A tool call naming B changes B only, for whoever has the whole environment.
    ok(&app, &builder(), "update_record", json!({"system": "b", "id": 1, "data": {"title": "乙改过"}, "note": "x"}));
    assert_eq!(titles(&app, "site"), vec!["site 的新闻"]);
}

#[tokio::test]
async fn the_back_office_shows_one_system_with_a_switch_at_the_top() {
    let app = app();
    let (cookie, csrf) = two(&app).await;
    // The site at first: its news, and a switch naming both systems.
    let (s, _, page) = get_with(&app, "/admin/c/news", Some(&cookie)).await;
    assert_eq!(s, StatusCode::OK, "{page}");
    assert!(page.contains("site 的新闻") && !page.contains("b 的新闻"), "{page}");
    assert!(page.contains("class=\"menu sys\"") && page.contains("系统乙") && page.contains("/admin?system=b"), "{page}");
    // Picked by its address: the page is B's, and the pick is kept.
    let (s, headers, page) = get_with(&app, "/admin/c/news?system=b", Some(&cookie)).await;
    assert_eq!(s, StatusCode::OK, "{page}");
    assert!(page.contains("b 的新闻") && !page.contains("site 的新闻"), "{page}");
    assert!(headers.get_all(header::SET_COOKIE).iter().any(|c| c.to_str().unwrap().starts_with("hc_system=b;")), "{headers:?}");
    let on_b = with(&cookie, "b");
    let (_, _, page) = get_with(&app, "/admin/c/news", Some(&on_b)).await;
    assert!(page.contains("b 的新闻"), "{page}");
    // A record made from B's page is B's.
    let (s, _, body) = post_form(&app, "/admin/c/news/new", Some(&(on_b.clone(), csrf.clone())), &[("title", "后台加的")]).await;
    assert!(s.is_redirection(), "{s} {body}");
    assert!(titles(&app, "b").contains(&"后台加的".to_string()), "{:?}", titles(&app, "b"));
    assert!(!titles(&app, "site").contains(&"后台加的".to_string()));
    // B's people, and the members per system and 端 on the operations page.
    let (_, _, people) = get_with(&app, "/admin/people", Some(&on_b)).await;
    assert!(people.contains("worker@b.test"), "{people}");
    // (The server learns the 端 there are every half minute.)
    app.ops.surfaces(vec!["bend".into()]);
    let (_, _, ops) = get_with(&app, "/admin/ops/data", Some(&on_b)).await;
    let ops: Value = serde_json::from_str(&ops).unwrap();
    let bend = ops["ends"].as_array().unwrap().iter().find(|e| e["name"] == "bend").unwrap_or_else(|| panic!("{ops}"));
    assert_eq!((bend["system"].as_str(), bend["people"].as_i64()), (Some("b"), Some(1)), "{bend}");
    // A system that is not there is no page.
    assert_eq!(get_with(&app, "/admin?system=nobody", Some(&cookie)).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn one_system_has_no_switch() {
    let app = app();
    let (cookie, _) = admin_session(&app, "builder").await;
    let (_, _, page) = get_with(&app, "/admin/settings", Some(&cookie)).await;
    assert!(!page.contains("class=\"menu sys\""), "{page}");
}

#[tokio::test]
async fn an_admin_of_an_end_of_b_sees_b_alone_by_address() {
    let app = app();
    two(&app).await;
    let (cookie, _) = of_b_only(&app).await;
    // B without asking for it: its 端 and its news.
    let (s, _, page) = get_with(&app, "/admin/c/news", Some(&cookie)).await;
    assert_eq!(s, StatusCode::OK, "{page}");
    assert!(page.contains("b 的新闻") && !page.contains("site 的新闻"), "{page}");
    assert!(!page.contains("class=\"menu sys\""), "one system is theirs: no switch: {page}");
    // The site, by its address or by a cookie, is not there for them.
    for path in ["/admin?system=site", "/admin/c/news?system=site", "/admin/ops/data?system=site"] {
        assert_eq!(get_with(&app, path, Some(&cookie)).await.0, StatusCode::NOT_FOUND, "{path}");
    }
    let (_, _, page) = get_with(&app, "/admin/c/news", Some(&with(&cookie, "site"))).await;
    assert!(page.contains("b 的新闻") && !page.contains("site 的新闻"), "a kept pick they may not have is not theirs: {page}");
    // Their preview shows B's pages.
    let base = preview_base(&app, &cookie).await;
    let (s, _, page) = get_with(&app, &format!("{base}/bend/"), None).await;
    assert_eq!(s, StatusCode::OK, "{page}");
    assert!(page.contains("乙的页面") && page.contains("b 的新闻"), "{page}");
}

#[tokio::test]
async fn the_preview_of_the_system_shown() {
    let app = app();
    let (cookie, _) = two(&app).await;
    let base = preview_base(&app, &with(&cookie, "b")).await;
    let (_, _, page) = get_with(&app, &format!("{base}/bend/"), None).await;
    assert!(page.contains("乙的页面"), "{page}");
    let base = preview_base(&app, &cookie).await;
    let (_, _, page) = get_with(&app, &format!("{base}/"), None).await;
    assert!(page.contains("网站首页"), "{page}");
}

/// A model that answers from a script.
#[derive(Default)]
struct Scripted(Mutex<VecDeque<Reply>>);

impl Model for Scripted {
    fn send<'a>(&'a self, _: &'a str, _: &'a [ToolDef], _: &'a [Message]) -> BoxFut<'a, Result<Reply, String>> {
        Box::pin(async move { self.0.lock().unwrap().pop_front().ok_or_else(|| "script ran out".to_string()) })
    }
}

#[tokio::test]
async fn the_chat_started_on_bs_page_edits_b() {
    let app = app();
    let (cookie, csrf) = two(&app).await;
    let call = Reply { content: vec![Block::ToolUse { id: "t1".into(), name: "create_record".into(), input: json!({"collection": "news", "data": {"title": "助理加的"}, "note": "x"}) }], stop: Stop::ToolUse, usage: Usage::default() };
    let end = Reply { content: vec![Block::Text("好了".into())], stop: Stop::EndTurn, usage: Usage::default() };
    app.set_model(Arc::new(Scripted(Mutex::new([call, end].into()))));
    let on_b = with(&cookie, "b");
    let (s, _, body) = post_form_with(&app, "/admin/chat", Some(&(on_b, csrf)), &[("text", "加一条新闻")], &[("x-hc-fetch", "1")]).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{body}");
    for _ in 0..500 {
        if !app.chat.version(&cms_harness::auth::sha256_hex(cookie.split('=').nth(1).unwrap())).2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(titles(&app, "b").contains(&"助理加的".to_string()), "{:?}", titles(&app, "b"));
    assert!(!titles(&app, "site").contains(&"助理加的".to_string()));
}
