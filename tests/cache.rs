mod common;
use axum::http::Request;
use common::*;
use http_body_util::BodyExt;
use serde_json::json;
use tower::ServiceExt;

/// (x-cms-cache, body)
async fn fetch(app: &cms_harness::Shared, path: &str) -> (String, String) {
    let resp = cms_harness::api::router(app.clone()).oneshot(Request::get(path).body(axum::body::Body::empty()).unwrap()).await.unwrap();
    let cache = resp.headers().get("x-cms-cache").map(|v| v.to_str().unwrap().to_string()).unwrap_or_default();
    (cache, String::from_utf8_lossy(&resp.into_body().collect().await.unwrap().to_bytes()).into_owned())
}

fn write(app: &cms_harness::Shared, path: &str, content: &str) {
    ok(app, &builder(), "write_site_file", json!({ "path": path, "content": content, "note": "页面" }));
}

fn collection(app: &cms_harness::Shared, name: &str) {
    ok(app, &builder(), "create_collection", json!({ "name": name, "title": name, "read": "public", "create": "public", "note": "建",
        "fields": [{ "name": "title", "title": "标题", "type": "text" }] }));
}

fn record(app: &cms_harness::Shared, c: &str, title: &str) -> i64 {
    ok(app, &builder(), "create_record", json!({ "collection": c, "note": "写", "data": { "title": title } }))["id"].as_i64().unwrap()
}

#[tokio::test]
async fn a_publish_recomputes_only_the_pages_it_touched() {
    let app = app();
    collection(&app, "news");
    collection(&app, "jobs");
    record(&app, "news", "First news");
    write(&app, "index.html", "{% for n in collection('news') %}<p>{{ n.title }}</p>{% endfor %}");
    write(&app, "jobs.html", "{% for j in collection('jobs') %}<p>{{ j.title }}</p>{% endfor %}");
    publish_all(&app);
    assert_eq!(fetch(&app, "/").await.0, "miss");
    assert_eq!(fetch(&app, "/").await.0, "hit");
    assert_eq!(fetch(&app, "/jobs").await.0, "miss");

    // Something the home page does not read: it stays cached.
    record(&app, "jobs", "Drummer wanted");
    publish_all(&app);
    assert_eq!(fetch(&app, "/").await.0, "hit");
    let (state, page) = fetch(&app, "/jobs").await;
    assert_eq!(state, "miss");
    assert!(page.contains("Drummer wanted"));

    // A draft changes nothing live.
    let id = record(&app, "news", "Second news");
    assert_eq!(fetch(&app, "/").await.0, "hit");
    // Its publish does.
    ok(&app, &builder(), "publish", json!({ "note": "x", "targets": [format!("record:{id}")] }));
    let (state, page) = fetch(&app, "/").await;
    assert_eq!(state, "miss");
    assert!(page.contains("Second news"));
    assert_eq!(fetch(&app, "/jobs").await.0, "hit", "the jobs page did not read news");

    // A visitor's submission is live at once, and so is the page that lists it.
    let (s, _) = post_json(&app, "/api/v1/content/news", None, json!({ "title": "From a visitor" })).await;
    assert_eq!(s, axum::http::StatusCode::CREATED);
    let (state, page) = fetch(&app, "/").await;
    assert_eq!(state, "miss");
    assert!(page.contains("From a visitor"));

    // The site name is in every page's settings: everything is recomputed.
    ok(&app, &builder(), "set_site_settings", json!({ "name": "新名字", "note": "改名" }));
    assert_eq!(fetch(&app, "/jobs").await.0, "hit", "a draft setting changes nothing");
    publish_all(&app);
    assert_eq!(fetch(&app, "/jobs").await.0, "miss");
}

#[tokio::test]
async fn files_and_addresses_are_part_of_what_a_page_depends_on() {
    let app = app();
    collection(&app, "news");
    record(&app, "news", "About");
    write(&app, "_item.html", "<h1>record page {{ item.title }}</h1>");
    write(&app, "layout.html", "<main>{% block main %}{% endblock %}</main>v1");
    write(&app, "page.html", "{% extends 'layout.html' %}{% block main %}page{% endblock %}");
    publish_all(&app);
    assert_eq!(fetch(&app, "/news/about").await.0, "miss");
    assert_eq!(fetch(&app, "/page").await.0, "miss");
    assert_eq!(fetch(&app, "/page").await.0, "hit");
    // A layout the page extends.
    write(&app, "layout.html", "<main>{% block main %}{% endblock %}</main>v2");
    publish_all(&app);
    let (state, page) = fetch(&app, "/page").await;
    assert_eq!(state, "miss");
    assert!(page.contains("v2"));
    // A site file that now answers an address a record page used to.
    write(&app, "news/about.html", "<h1>a file wins</h1>");
    publish_all(&app);
    let (state, page) = fetch(&app, "/news/about").await;
    assert_eq!(state, "miss");
    assert!(page.contains("a file wins"), "{page}");
}

#[tokio::test]
async fn signed_in_members_and_the_preview_are_never_cached() {
    let app = app();
    write(&app, "index.html", "<p>home</p>");
    publish_all(&app);
    fetch(&app, "/").await;
    assert_eq!(fetch(&app, "/").await.0, "hit");
    let s = admin_session(&app, "builder").await;
    let base = preview_base(&app, &s.0).await;
    assert_eq!(fetch(&app, &format!("{base}/")).await.0, "", "the preview has no cache");
}

/// A hit asks the database nothing while the counters this server last read are fresh (`cache::FRESH`). A write here outdates them at once.
#[test]
fn a_hit_asks_the_database_nothing_while_the_counters_it_knows_are_fresh() {
    let app = pooled_app();
    app.cache.put(&app.read(), "page".into(), std::collections::BTreeSet::from(["c:news".to_string()]), 200, vec![], b"news".to_vec());
    let asked: u64 = (0..10)
        .map(|_| {
            let reader = app.read();
            let before = reader.statements();
            assert!(app.cache.get(&reader, reader.writes(), "page").is_some());
            reader.statements() - before
        })
        .sum();
    // One reading of the counters, two should the bound pass in between.
    assert!(asked <= 2, "ten hits asked {asked} statements");
    app.conn().execute("INSERT INTO epochs VALUES ('c:news', 1) ON CONFLICT (key) DO UPDATE SET n = epochs.n + 1", []).unwrap();
    let reader = app.read();
    assert!(app.cache.get(&reader, reader.writes(), "page").is_none(), "a page outdated here is served after the write");
}

/// Another server on the same database: what it publishes outdates the pages this one keeps within `cache::FRESH`,
/// with nothing said between the two servers.
#[tokio::test]
async fn another_servers_publish_outdates_the_pages_here_within_the_bound() {
    let app = pooled_app();
    write(&app, "index.html", "<p>one</p>");
    publish_all(&app);
    assert_eq!(fetch(&app, "/").await.0, "miss");
    assert_eq!(fetch(&app, "/").await.0, "hit");
    let other = cms_harness::App::new(another_ledger(&app).expect("a ledger two servers can open"), another_server(&app).expect("a database two servers can open"), app.data_dir.clone(), app.origin.clone(), "测试站".into());
    write(&other, "index.html", "<p>two</p>");
    publish_all(&other);
    tokio::time::sleep(cms_harness::cache::FRESH).await;
    let (state, page) = fetch(&app, "/").await;
    assert!(state == "miss" && page.contains("two"), "{state} {page}");
    assert_eq!(fetch(&app, "/").await.0, "hit");
}

#[tokio::test]
async fn a_query_spelled_to_look_like_another_is_not_kept_as_it() {
    let app = app();
    write(&app, "index.html", "a={{ request.query.a }};b={{ request.query.b }}");
    publish_all(&app);
    // One parameter whose value holds `&b=2`, then two parameters: two pages, two entries.
    assert!(fetch(&app, "/?a=1%26b%3D2").await.1.contains("a=1&amp;b=2;b="));
    let (cache, page) = fetch(&app, "/?a=1&b=2").await;
    assert_eq!(cache, "miss");
    assert!(page.contains("a=1;b=2"), "{page}");
}

/// A site file is the same whatever the query (`?v=…` a page adds to bust a browser's copy): it is kept once for
/// all of them, and a publish of it is seen at once whatever the query. A page that reads its query is not shared.
#[tokio::test]
async fn a_file_asked_with_any_query_is_kept_once_and_its_publish_is_seen_at_once() {
    use base64::Engine;
    let app = app();
    write(&app, "style.css", "body{color:red}");
    write(&app, "page.html", "v={{ request.query.v }}");
    // A picture: kept as it is, never gzipped.
    let png: Vec<u8> = (0..4096u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
    write(&app, "hero.png", &base64::engine::general_purpose::STANDARD.encode(&png));
    publish_all(&app);
    assert_eq!(fetch(&app, "/style.css?v=1").await.0, "miss");
    assert_eq!(fetch(&app, "/style.css?v=2").await.0, "hit");
    assert_eq!(fetch(&app, "/style.css").await.0, "hit");
    assert_eq!(fetch(&app, "/hero.png").await.0, "miss");
    let resp = cms_harness::api::router(app.clone())
        .oneshot(Request::get("/hero.png?v=9").header("accept-encoding", "gzip").body(axum::body::Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.headers()["x-cms-cache"], "hit");
    assert!(resp.headers().get("content-encoding").is_none(), "a picture is sent as it is");
    assert_eq!(resp.into_body().collect().await.unwrap().to_bytes(), png);
    write(&app, "style.css", "body{color:blue}");
    publish_all(&app);
    let (state, css) = fetch(&app, "/style.css?v=3").await;
    assert!(state == "miss" && css.contains("blue"), "{state} {css}");
    assert!(fetch(&app, "/style.css?v=1").await.1.contains("blue"));
    assert!(fetch(&app, "/page?v=1").await.1.contains("v=1"));
    let (state, page) = fetch(&app, "/page?v=2").await;
    assert!(state == "miss" && page.contains("v=2"), "{state} {page}");
}

/// (status, x-cms-cache, body) of a content API read, as a visitor, a member (`cookie`) or a key.
async fn api(app: &cms_harness::Shared, path: &str, cookie: Option<&str>, key: Option<&str>) -> (u16, String, serde_json::Value) {
    let mut req = Request::get(path);
    if let Some(c) = cookie {
        req = req.header("cookie", c);
    }
    if let Some(k) = key {
        req = req.header("authorization", format!("Bearer {k}"));
    }
    let resp = cms_harness::api::router(app.clone()).oneshot(req.body(axum::body::Body::empty()).unwrap()).await.unwrap();
    let status = resp.status().as_u16();
    let cache = resp.headers().get("x-cms-cache").map(|v| v.to_str().unwrap().to_string()).unwrap_or_default();
    (status, cache, serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap_or_default())
}

/// What a visitor with neither a key nor a session reads from the content API is kept like a page: a publish of
/// what it read is seen at once. A member or a key is never given it, and what they read is never kept for visitors.
#[tokio::test]
async fn the_content_api_keeps_a_visitors_answer_and_no_one_elses() {
    let app = app();
    ok(&app, &builder(), "set_member_login", json!({ "enabled": true, "note": "登录" }));
    collection(&app, "news");
    for (name, read) in [("club", "members"), ("vault", "private")] {
        ok(&app, &builder(), "create_collection", json!({ "name": name, "title": name, "read": read, "note": "建", "fields": [{ "name": "title", "title": "标题", "type": "text" }] }));
        record(&app, name, "inside");
    }
    record(&app, "news", "One");
    publish_all(&app);
    let (status, cache, list) = api(&app, "/api/v1/content/news", None, None).await;
    assert_eq!((status, cache.as_str(), list["items"].as_array().unwrap().len()), (200, "miss", 1));
    assert_eq!(api(&app, "/api/v1/content/news", None, None).await.1, "hit");
    record(&app, "news", "Two");
    publish_all(&app);
    let (_, cache, list) = api(&app, "/api/v1/content/news", None, None).await;
    assert_eq!((cache.as_str(), list["items"].as_array().unwrap().len()), ("miss", 2), "a publish is seen at once");
    // A member's and a key's answers are neither kept nor taken from what was kept.
    let signup = cms_harness::api::router(app.clone())
        .oneshot(Request::post("/api/v1/members/signup").header("content-type", "application/json")
            .body(axum::body::Body::from(json!({ "email": "a@example.com", "password": "long-enough-1" }).to_string())).unwrap())
        .await
        .unwrap();
    let cookie = signup.headers()["set-cookie"].to_str().unwrap().split(';').next().unwrap().to_string();
    let k = key(&app, &[]);
    for _ in 0..2 {
        assert_eq!(api(&app, "/api/v1/content/club", Some(&cookie), None).await.0, 200);
        assert_eq!(api(&app, "/api/v1/content/club", Some(&cookie), None).await.1, "");
        assert_eq!(api(&app, "/api/v1/content/vault", None, Some(&k)).await.0, 200);
        assert_eq!(api(&app, "/api/v1/content/vault", None, Some(&k)).await.1, "");
        assert_eq!(api(&app, "/api/v1/content/news", Some(&cookie), None).await.1, "");
        assert_eq!(api(&app, "/api/v1/content/club", None, None).await.0, 401);
        assert_eq!(api(&app, "/api/v1/content/vault", None, None).await.0, 401);
    }
}

/// A page whose templates never read the query is the same whatever the query (a link's `?utm_source=…`): kept
/// once for all of them. One that reads it, by name or by going through `request`, and an account page, which is
/// given the query's `next`, are kept for their own query alone.
#[tokio::test]
async fn a_page_that_reads_no_query_is_kept_once_for_every_query() {
    let app = app();
    ok(&app, &builder(), "set_member_login", json!({ "enabled": true, "note": "登录" }));
    write(&app, "layout.html", "<main>{% block main %}{% endblock %}</main>");
    write(&app, "index.html", "{% extends 'layout.html' %}{% block main %}home{% endblock %}");
    write(&app, "whole.html", "{{ request }}");
    write(&app, "each.html", "{% for k, v in request|items %}{{ k }}={{ v }};{% endfor %}");
    write(&app, "maybe.html", "{% if request.path == '/maybe' %}{{ request.query.a }}{% endif %}");
    publish_all(&app);
    assert_eq!(fetch(&app, "/?utm_source=one").await.0, "miss");
    assert_eq!(fetch(&app, "/?utm_source=two").await.0, "hit");
    assert_eq!(fetch(&app, "/").await.0, "hit");
    for page in ["whole", "each", "maybe"] {
        assert!(fetch(&app, &format!("/{page}?a=first")).await.1.contains("first"), "{page}");
        let (state, html) = fetch(&app, &format!("/{page}?a=second")).await;
        assert!(state == "miss" && html.contains("second") && !html.contains("first"), "{page}: {state} {html}");
    }
    assert!(fetch(&app, "/account/login?next=/first").await.1.contains("first"));
    let (state, html) = fetch(&app, "/account/login?next=/second").await;
    assert!(state == "miss" && html.contains("second") && !html.contains("first"), "{state}");
    // A publish is seen at once whatever the query.
    write(&app, "index.html", "{% extends 'layout.html' %}{% block main %}changed{% endblock %}");
    publish_all(&app);
    let (state, html) = fetch(&app, "/?utm_source=three").await;
    assert!(state == "miss" && html.contains("changed"), "{state}");
}

/// Visitors who ask for one address at once wait for the one who draws it (`Cache::flight`): each still gets its
/// own answer when the page reads the query, and the page as a publish left it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn visitors_asking_at_once_each_get_their_own_answer() {
    let app = pooled_app();
    // So many at once from one address would be asked to prove they are people.
    app.shield.set_config(cms_harness::shield::Config { mode: cms_harness::shield::Mode::Off, ..Default::default() });
    write(&app, "index.html", "home v1");
    write(&app, "each.html", "a={{ request.query.a }};");
    publish_all(&app);
    for version in ["v1", "v2"] {
        if version == "v2" {
            write(&app, "index.html", "home v2");
            publish_all(&app);
        }
        let asks = (0..32).map(|i| {
            let app = app.clone();
            tokio::spawn(async move { (i, fetch(&app, &if i % 2 == 0 { format!("/each?a={i}") } else { "/".into() }).await.1) })
        });
        for done in futures_util::future::join_all(asks).await {
            let (i, page) = done.unwrap();
            let want = if i % 2 == 0 { format!("a={i};") } else { format!("home {version}") };
            assert!(page.contains(&want), "{i}: {page}");
        }
    }
}

/// A visitor's kept API answer also depends on what it read beyond its own collection: an expanded relation's
/// records, the collection a read rule looks into, and the collection's own access, which turned private refuses
/// the visitor at once.
#[tokio::test]
async fn a_kept_api_answer_follows_its_relations_rules_and_access() {
    let app = app();
    collection(&app, "people");
    let ada = record(&app, "people", "Ada");
    ok(&app, &builder(), "create_collection", json!({ "name": "books", "title": "书", "read": "public", "note": "建",
        "fields": [{ "name": "title", "title": "标题", "type": "text" }, { "name": "author", "title": "作者", "type": "relation", "target": "people" }] }));
    ok(&app, &builder(), "create_record", json!({ "collection": "books", "note": "写", "data": { "title": "Notes", "author": ada } }));
    collection(&app, "open");
    ok(&app, &builder(), "create_collection", json!({ "name": "doors", "title": "门", "read": "exists(open, it.title == record.title)", "note": "建",
        "fields": [{ "name": "title", "title": "标题", "type": "text" }] }));
    record(&app, "doors", "front");
    publish_all(&app);
    let books = "/api/v1/content/books?expand=author";
    assert_eq!(api(&app, books, None, None).await.2["items"][0]["author"]["title"], "Ada");
    assert_eq!(api(&app, books, None, None).await.1, "hit");
    ok(&app, &builder(), "update_record", json!({ "id": ada, "note": "改", "data": { "title": "Ada L." } }));
    publish_all(&app);
    let (_, cache, list) = api(&app, books, None, None).await;
    assert_eq!((cache.as_str(), &list["items"][0]["author"]["title"]), ("miss", &json!("Ada L.")), "the expanded record as published");
    let doors = "/api/v1/content/doors";
    assert_eq!(api(&app, doors, None, None).await.2["items"].as_array().unwrap().len(), 0);
    assert_eq!(api(&app, doors, None, None).await.1, "hit");
    record(&app, "open", "front");
    publish_all(&app);
    assert_eq!(api(&app, doors, None, None).await.2["items"].as_array().unwrap().len(), 1, "what the rule looks into, as published");
    ok(&app, &builder(), "update_collection", json!({ "name": "books", "read": "private", "note": "收起" }));
    publish_all(&app);
    assert_eq!(api(&app, books, None, None).await.0, 401, "a collection made private refuses visitors at once");
}

/// A visitor past the shield's budget for records is told so as readably from another site's page on a kept answer
/// as on one drawn for them, and nothing they ask for meanwhile is kept (each new `?offset=` would push pages out).
#[tokio::test]
async fn a_visitor_past_the_records_budget_is_refused_readably_and_keeps_nothing() {
    use axum::http::StatusCode;
    let app = app();
    ok(&app, &builder(), "create_collection", json!({"name": "news", "title": "新闻", "read": "public", "note": "x",
        "fields": [{"name": "title", "title": "标题", "type": "text"}]}));
    ok(&app, &builder(), "write_site_file", json!({"path": "_fn/fill.js", "note": "x",
        "content": "export default function () { db.create('news', Array.from({ length: 100 }, (_, i) => ({ title: 't' + i }))); return {}; }"}));
    publish_all(&app);
    assert!(post_json(&app, "/_fn/fill", None, json!({})).await.0.is_success());
    let page = "/api/v1/content/news?limit=100&total=false";
    for i in 0..cms_harness::shield::RECORDS_PER_MINUTE / 100 {
        assert_eq!(get(&app, page, None).await.0, StatusCode::OK, "page {i}");
    }
    let (status, headers, _) = get(&app, page, None).await;
    let allowed = headers.get("access-control-allow-origin").and_then(|v| v.to_str().ok());
    assert_eq!((status, allowed), (StatusCode::TOO_MANY_REQUESTS, Some("*")), "the kept answer's refusal, as the answer itself goes out");
    let held = app.cache.bytes();
    for n in 0..5 {
        assert_eq!(get(&app, &format!("{page}&offset={}", 1000 + n), None).await.0, StatusCode::TOO_MANY_REQUESTS);
    }
    assert_eq!(app.cache.bytes(), held, "what a refused visitor asked for is not kept");
}

/// A draft of a live record leaves the time a visitor's answer gives (`_updated_at`): a reader with a key, who is
/// answered fresh, and a visitor, whose answer is kept until the live copy changes, are told the same.
#[tokio::test]
async fn a_draft_of_a_live_record_leaves_the_time_visitors_are_told() {
    let app = app();
    collection(&app, "news");
    let id = record(&app, "news", "First");
    publish_all(&app);
    app.conn().execute("UPDATE records SET updated_at = '2000-01-01 00:00:00' WHERE id = ?1", [id]).unwrap();
    let path = format!("/api/v1/content/news/{id}");
    let kept = get(&app, &path, None).await.2["_updated_at"].clone();
    ok(&app, &editor(), "update_record", json!({ "id": id, "data": { "title": "Draft" }, "note": "改" }));
    let k = key(&app, &[]);
    assert_eq!((get(&app, &path, Some(&k)).await.2["_updated_at"].clone(), get(&app, &path, None).await.2["_updated_at"].clone()), (kept.clone(), kept));
    // Nor does dropping the draft, or a deletion waiting to be published.
    let at = || app.conn().query_row("SELECT updated_at FROM records WHERE id = ?1", [id], |r| r.get::<_, String>(0)).unwrap();
    ok(&app, &editor(), "discard_draft", json!({ "target": format!("record:{id}"), "note": "不改了" }));
    ok(&app, &editor(), "delete_record", json!({ "id": id, "note": "删" }));
    assert_eq!(at(), "2000-01-01 00:00:00");
}
