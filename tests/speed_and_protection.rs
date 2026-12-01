//! What is kept between requests so that a busy site answers fast (function files made ready, compiled templates,
//! the sitemap, missing pages) never outlives a publish; and the limits that keep one client from holding what
//! everyone needs (the records budget on search and streams, a turn at the writer for each address, a body that
//! stops coming, a host that is not ours, secrets sealed in the database).

mod common;

use axum::extract::ConnectInfo;
use axum::http::{header, Request, StatusCode};
use cms_harness::{hooks, llm, shield, websearch, Shared};
use common::*;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use tower::ServiceExt;

fn write(app: &Shared, path: &str, content: &str) {
    ok(app, &builder(), "write_site_file", json!({ "path": path, "content": content, "note": "写" }));
}

fn collection(app: &Shared, name: &str, read: &str) {
    ok(app, &builder(), "create_collection", json!({ "name": name, "title": name, "read": read, "create": "public", "note": "建",
        "fields": [{ "name": "title", "title": "标题", "type": "text" }] }));
}

/// A GET as `host` (none: no `Host` header) from `peer` (none: no address, as the other tests ask).
async fn ask(app: &Shared, path: &str, host: Option<&str>, peer: Option<&str>) -> (StatusCode, axum::http::HeaderMap, String) {
    let mut req = Request::get(path);
    if let Some(host) = host {
        req = req.header(header::HOST, host);
    }
    let mut req = req.body(axum::body::Body::empty()).unwrap();
    if let Some(peer) = peer {
        req.extensions_mut().insert(ConnectInfo(format!("{peer}:50000").parse::<std::net::SocketAddr>().unwrap()));
    }
    let resp = cms_harness::api::router(app.clone()).oneshot(req).await.unwrap();
    let (status, headers) = (resp.status(), resp.headers().clone());
    (status, headers, String::from_utf8_lossy(&resp.into_body().collect().await.unwrap().to_bytes()).into_owned())
}

/// (status, x-cms-cache, body) of a page.
async fn page(app: &Shared, path: &str) -> (StatusCode, String, String) {
    let (status, headers, body) = ask(app, path, None, None).await;
    (status, headers.get("x-cms-cache").map(|v| v.to_str().unwrap().to_string()).unwrap_or_default(), body)
}

// ---- speed: what is kept never outlives a publish ----

#[tokio::test]
async fn a_function_kept_ready_is_never_an_older_version_of_itself_or_of_what_it_imports() {
    for app in [app(), pooled_app()] {
        write(&app, "_fn/_lib.ts", "export const rate: number = 1;");
        write(&app, "_fn/price.ts", "import { rate } from \"./_lib.ts\";\nexport default function (req: { query: { n?: string } }) { return { v: rate * 10, n: req.query.n ?? null }; }");
        publish_all(&app);
        let call = |n: u32| {
            let app = app.clone();
            async move { serde_json::from_str::<Value>(&ask(&app, &format!("/_fn/price?n={n}"), None, None).await.2).unwrap() }
        };
        assert_eq!(call(1).await, json!({ "v": 10, "n": "1" }));
        assert_eq!(call(2).await, json!({ "v": 10, "n": "2" }), "the second call, from what the first made ready");

        // What it imports changes: a draft changes nothing live, its publish does.
        write(&app, "_fn/_lib.ts", "export const rate: number = 2;");
        assert_eq!(call(3).await["v"], 10);
        publish_all(&app);
        assert_eq!(call(4).await["v"], 20);

        // The function itself changes.
        write(&app, "_fn/price.ts", "import { rate } from \"./_lib.ts\";\nexport default function () { return { v: rate * 100 }; }");
        publish_all(&app);
        assert_eq!(call(5).await, json!({ "v": 200 }));

        // And back to content it had before: the version kept for that content is the right one again.
        write(&app, "_fn/_lib.ts", "export const rate: number = 1;");
        publish_all(&app);
        assert_eq!(call(6).await, json!({ "v": 100 }));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_page_drawn_from_kept_templates_shows_every_publish_and_only_its_own_request() {
    for app in [app(), pooled_app()] {
        write(&app, "layout.html", "<html><body><header>old layout</header>{% block main %}{% endblock %}</body></html>");
        write(&app, "part.html", "<aside>old part</aside>");
        write(&app, "index.html", "{% extends \"layout.html\" %}{% block main %}{% include \"part.html\" %}<p>n={{ request.query.n }}</p>{% endblock %}");
        publish_all(&app);
        // A new query each time: a new address, so the page is drawn each time, from the templates kept.
        let (_, _, first) = page(&app, "/?n=1").await;
        assert!(first.contains("old layout") && first.contains("old part") && first.contains("n=1"), "{first}");
        let (_, _, second) = page(&app, "/?n=2").await;
        assert!(second.contains("old layout") && second.contains("n=2") && !second.contains("n=1"), "{second}");

        // Many at once: each gets its own request's values, whichever kept environment drew it.
        let many = futures_util::future::join_all((100..132).map(|n| {
            let app = app.clone();
            async move { (n, page(&app, &format!("/?n={n}")).await.2) }
        }))
        .await;
        for (n, body) in many {
            assert!(body.contains(&format!("n={n}<")), "request {n} got {body}");
        }

        // The layout is published again: a draft first (nothing live changes), then the publish.
        write(&app, "layout.html", "<html><body><header>new layout</header>{% block main %}{% endblock %}</body></html>");
        assert!(page(&app, "/?n=3").await.2.contains("old layout"));
        publish_all(&app);
        let (_, _, third) = page(&app, "/?n=4").await;
        assert!(third.contains("new layout") && third.contains("old part"), "{third}");

        // The fragment it includes is published again; then the page itself.
        write(&app, "part.html", "<aside>new part</aside>");
        publish_all(&app);
        assert!(page(&app, "/?n=5").await.2.contains("new part"));
        write(&app, "index.html", "{% extends \"layout.html\" %}{% block main %}<p>a page without its part</p>{% endblock %}");
        publish_all(&app);
        let (_, _, last) = page(&app, "/?n=6").await;
        assert!(last.contains("without its part") && last.contains("new layout") && !last.contains("new part"), "{last}");
    }
}

#[tokio::test]
async fn two_sites_with_pages_of_the_same_name_never_show_each_others() {
    let (a, b) = (app(), app());
    write(&a, "index.html", "<html><body>site A</body></html>");
    write(&b, "index.html", "<html><body>site B</body></html>");
    publish_all(&a);
    publish_all(&b);
    for n in 0..4 {
        assert!(page(&a, &format!("/?n={n}")).await.2.contains("site A"));
        assert!(page(&b, &format!("/?n={n}")).await.2.contains("site B"));
    }
}

#[tokio::test]
async fn the_sitemap_is_kept_until_a_page_or_a_record_is_published() {
    let app = app_at("https://example.com");
    collection(&app, "news", "public");
    write(&app, "index.html", "<html><body>home</body></html>");
    write(&app, "news/_item.html", "<h1>{{ item.title }}</h1>");
    publish_all(&app);
    let (status, kept, xml) = page(&app, "/sitemap.xml").await;
    assert_eq!((status, kept.as_str()), (StatusCode::OK, "miss"));
    assert!(xml.contains("<loc>https://example.com/</loc>"), "{xml}");
    assert_eq!(page(&app, "/sitemap.xml").await.1, "hit");

    // A new page: a draft is not in it, its publish is.
    write(&app, "about.html", "<html><body>about</body></html>");
    assert_eq!(page(&app, "/sitemap.xml").await.1, "hit");
    publish_all(&app);
    let (_, kept, xml) = page(&app, "/sitemap.xml").await;
    assert!(kept == "miss" && xml.contains("https://example.com/about"), "{kept} {xml}");

    // A record with a page of its own, added by a visitor: live at once, and in the sitemap at once.
    assert_eq!(page(&app, "/sitemap.xml").await.1, "hit");
    let (s, _) = post_json(&app, "/api/v1/content/news", None, json!({ "title": "Opening day" })).await;
    assert_eq!(s, StatusCode::CREATED);
    let (_, kept, xml) = page(&app, "/sitemap.xml").await;
    assert!(kept == "miss" && xml.contains("https://example.com/news/opening-day"), "{kept} {xml}");

    // A page that becomes a fragment of another is no page of its own any more.
    write(&app, "index.html", "<html><body>home {% include \"about.html\" %}</body></html>");
    publish_all(&app);
    let (_, kept, xml) = page(&app, "/sitemap.xml").await;
    assert!(kept == "miss" && !xml.contains("/about"), "{kept} {xml}");
}

#[tokio::test]
async fn a_missing_page_is_kept_until_something_comes_to_live_there() {
    let app = app();
    collection(&app, "news", "public");
    write(&app, "index.html", "<html><body>home</body></html>");
    write(&app, "news/_item.html", "<h1>{{ item.title }}</h1>");
    publish_all(&app);
    for path in ["/nowhere", "/news/opening-day"] {
        let (status, kept, _) = page(&app, path).await;
        assert_eq!((status, kept.as_str()), (StatusCode::NOT_FOUND, "miss"), "{path}");
        let (status, kept, _) = page(&app, path).await;
        assert_eq!((status, kept.as_str()), (StatusCode::NOT_FOUND, "hit"), "{path}: a dead link asked for again is not drawn again");
    }
    // A page is published at the first address, a record comes to live at the second.
    write(&app, "nowhere.html", "<html><body>now here</body></html>");
    publish_all(&app);
    let (status, _, body) = page(&app, "/nowhere").await;
    assert!(status == StatusCode::OK && body.contains("now here"), "{status} {body}");
    assert_eq!(post_json(&app, "/api/v1/content/news", None, json!({ "title": "Opening day" })).await.0, StatusCode::CREATED);
    let (status, _, body) = page(&app, "/news/opening-day").await;
    assert!(status == StatusCode::OK && body.contains("Opening day"), "{status} {body}");

    // The site's own 404 page replaces the built-in one for addresses already asked for.
    assert_eq!(page(&app, "/still-nowhere").await.0, StatusCode::NOT_FOUND);
    write(&app, "404.html", "<html><body>our own not-found page</body></html>");
    publish_all(&app);
    assert!(page(&app, "/still-nowhere").await.2.contains("our own not-found page"));
}

#[tokio::test]
async fn missing_pages_are_not_kept_where_a_read_rule_may_open_one_as_time_passes() {
    let app = app();
    ok(&app, &builder(), "create_collection", json!({ "name": "posts", "title": "posts", "read": "record.day <= today", "create": "none", "note": "建",
        "fields": [{ "name": "title", "title": "标题", "type": "text" }, { "name": "day", "title": "哪天", "type": "date" }] }));
    write(&app, "posts/_item.html", "<h1>{{ item.title }}</h1>");
    publish_all(&app);
    for _ in 0..2 {
        let (status, kept, _) = page(&app, "/posts/tomorrow").await;
        assert_eq!((status, kept.as_str()), (StatusCode::NOT_FOUND, ""), "asked for and worked out each time");
    }
}

#[tokio::test]
async fn a_file_that_is_not_there_gets_a_few_bytes_not_the_404_page() {
    let app = app();
    write(&app, "index.html", "<html><body>home</body></html>");
    publish_all(&app);
    for path in ["/missing.png", "/assets/app.js", "/backup.zip"] {
        let (status, headers, body) = ask(&app, path, None, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        assert!(headers[header::CONTENT_TYPE].to_str().unwrap().starts_with("text/plain") && body.len() < 100 && !body.contains('<'), "{path}: {body}");
    }
    let (status, headers, body) = ask(&app, "/missing.html", None, None).await;
    assert!(status == StatusCode::NOT_FOUND && headers[header::CONTENT_TYPE].to_str().unwrap().starts_with("text/html") && body.contains("<html"), "a page that is not there is still told so on a page");
    // One that is there is served as ever.
    write(&app, "assets/app.js", "export const x = 1;");
    publish_all(&app);
    assert_eq!(ask(&app, "/assets/app.js", None, None).await.0, StatusCode::OK);
}

#[tokio::test]
async fn a_kept_page_is_answered_without_the_database_only_while_what_this_server_knows_is_fresh() {
    let app = pooled_app();
    // One visitor asks for the page far more often than the shield lets a person.
    app.shield.set_config(shield::Config { mode: shield::Mode::Off, ..Default::default() });
    write(&app, "index.html", "<html><body>home</body></html>");
    publish_all(&app);
    // The key of `/` for a visitor with no language of their own, asked under no host: after the language come
    // who may frame the page (the site itself) and the languages the browser asks for (none said).
    let key = "zh|'self'|||/?";
    assert!(app.cache.peek(key).is_none(), "nothing kept yet");
    assert_eq!(ask(&app, "/", None, None).await.1["x-cms-cache"], "miss");
    // A request reads the counters; for a moment after (`cache::FRESH`) they are known to be current. Asked a few
    // times over, so a machine busy with other tests does not let the moment pass between the two lines.
    let mut known = false;
    for _ in 0..50 {
        assert_eq!(ask(&app, "/", None, None).await.1["x-cms-cache"], "hit");
        known = known || app.cache.peek(key).is_some();
    }
    assert!(known, "kept, and known to be current without asking the database");
    // This server writes: what it knew is not trusted until it is read again.
    app.cache.wrote();
    assert!(app.cache.peek(key).is_none());
    assert_eq!(ask(&app, "/", None, None).await.1["x-cms-cache"], "hit", "asked of the database, it is still current");
    // Time passes: another server may have published.
    tokio::time::sleep(cms_harness::cache::FRESH + Duration::from_millis(20)).await;
    assert!(app.cache.peek(key).is_none());
    // A publish here: the very next request sees it.
    write(&app, "index.html", "<html><body>home, published again</body></html>");
    publish_all(&app);
    assert!(app.cache.peek(key).is_none());
    let (_, headers, body) = ask(&app, "/", None, None).await;
    assert!(headers["x-cms-cache"] == "miss" && body.contains("published again"));
}

#[tokio::test]
async fn links_to_records_and_expanded_relations_come_out_as_before_read_together() {
    let app = app();
    collection(&app, "authors", "public");
    ok(&app, &builder(), "create_collection", json!({ "name": "posts", "title": "posts", "read": "public", "note": "建", "fields": [
        { "name": "title", "title": "标题", "type": "text" }, { "name": "body", "title": "正文", "type": "richtext" },
        { "name": "by", "title": "作者", "type": "relation", "target": "authors" }, { "name": "also", "title": "还有", "type": "relation", "target": "authors", "multiple": true }] }));
    collection(&app, "hidden", "private");
    write(&app, "authors/_item.html", "<h1>{{ item.title }}</h1>");
    write(&app, "hidden/_item.html", "<h1>{{ item.title }}</h1>");
    write(&app, "posts/_item.html", "<article>{{ item.body }}</article>");
    let author = |name: &str| ok(&app, &builder(), "create_record", json!({ "collection": "authors", "note": "写", "data": { "title": name } }))["id"].as_i64().unwrap();
    let (ann, bob) = (author("Ann"), author("Bob"));
    let secret = ok(&app, &builder(), "create_record", json!({ "collection": "hidden", "note": "写", "data": { "title": "Secret" } }))["id"].as_i64().unwrap();
    let body = format!("<p><a href=\"/_r/{ann}\">Ann</a> <a href=\"/_r/{bob}\">Bob</a> <a href=\"/_r/{ann}\">Ann again</a> <a href=\"/_r/{secret}\">no</a> <a href=\"/_r/{ann}x\">not a link</a></p>");
    for (title, by, also) in [("First", ann, vec![ann, bob]), ("Second", bob, vec![]), ("Third", ann, vec![bob])] {
        ok(&app, &builder(), "create_record", json!({ "collection": "posts", "note": "写", "data": { "title": title, "body": body, "by": by, "also": also } }));
    }
    publish_all(&app);
    let (_, _, html) = page(&app, "/posts/first").await;
    assert!(html.matches("href=\"/authors/ann\"").count() == 2 && html.contains("href=\"/authors/bob\""), "{html}");
    assert!(html.contains(&format!("href=\"/_r/{secret}\"")) && html.contains(&format!("href=\"/_r/{ann}x\"")), "what cannot be shown stays as it was: {html}");

    let (_, _, list) = get(&app, "/api/v1/content/posts?expand=by,also&sort=id", None).await;
    let items = list["items"].as_array().unwrap();
    assert_eq!(items.len(), 3);
    assert_eq!((items[0]["by"]["title"].as_str(), items[0]["by"]["id"].as_i64()), (Some("Ann"), Some(ann)));
    assert_eq!(items[0]["also"].as_array().unwrap().iter().map(|a| a["title"].as_str().unwrap()).collect::<Vec<_>>(), ["Ann", "Bob"]);
    assert_eq!((items[1]["by"]["title"].as_str(), items[1]["also"].clone()), (Some("Bob"), json!([])));
    assert_eq!((items[2]["by"]["title"].as_str(), items[2]["also"][0]["title"].as_str()), (Some("Ann"), Some("Bob")));

    let (_, _, found) = get(&app, "/api/v1/search?q=First", None).await;
    assert_eq!((found["items"][0]["collection"].as_str(), found["items"][0]["url"].as_str(), found["items"][0]["data"]["title"].as_str()), (Some("posts"), Some("/posts/first"), Some("First")), "{found}");
}

// ---- protection ----

/// A hundred public records whose titles all hold one word.
fn hundred(app: &Shared) {
    collection(app, "news", "public");
    for i in 0..100 {
        ok(app, &builder(), "create_record", json!({ "collection": "news", "note": "写", "data": { "title": format!("harvest report {i}") } }));
    }
    publish_all(app);
}

#[tokio::test]
async fn searching_is_held_to_the_budget_that_reading_lists_is_and_a_key_is_not() {
    let app = app();
    hundred(&app);
    let q = "/api/v1/search?q=harvest&limit=50";
    let (s, _, v) = get(&app, q, None).await;
    assert_eq!((s, v["items"].as_array().map(Vec::len)), (StatusCode::OK, Some(50)), "{v}");
    for i in 1..shield::RECORDS_PER_MINUTE / 50 {
        assert_eq!(get(&app, q, None).await.0, StatusCode::OK, "search {i}");
    }
    let (s, _, v) = get(&app, q, None).await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS, "{v}");
    let k = key(&app, &[]);
    assert_eq!(get(&app, q, Some(&k)).await.0, StatusCode::OK, "a program with a key is not counted");
}

/// The next piece of a stream's body, if one comes within `wait`.
async fn piece(body: &mut axum::body::Body, wait: Duration) -> Option<String> {
    let frame = tokio::time::timeout(wait, body.frame()).await.ok()??.ok()?;
    frame.into_data().ok().map(|data| String::from_utf8_lossy(&data).into_owned())
}

async fn stream(app: &Shared, collection: &str) -> axum::response::Response {
    cms_harness::api::router(app.clone()).oneshot(Request::get(format!("/api/v1/content/{collection}/changes/stream")).body(axum::body::Body::empty()).unwrap()).await.unwrap()
}

#[tokio::test]
async fn a_stream_spends_the_same_budget_and_past_it_waits_rather_than_hands_out_more() {
    let app = app();
    collection(&app, "wall", "public");
    publish_all(&app);
    let open = stream(&app, "wall").await;
    assert_eq!(open.status(), StatusCode::OK);
    let mut body = open.into_body();
    assert!(piece(&mut body, Duration::from_secs(5)).await.is_some_and(|first| first.contains("cursor")));
    // What it hands out is counted.
    assert_eq!(post_json(&app, "/api/v1/content/wall", None, json!({ "title": "counted" })).await.0, StatusCode::CREATED);
    assert!(piece(&mut body, Duration::from_secs(5)).await.is_some_and(|next| next.contains("counted")));
    assert!(app.shield.spend("unknown", shield::RECORDS_PER_MINUTE - 2, Instant::now()));
    assert!(!app.shield.spend("unknown", 1, Instant::now()), "the stream's two answers came out of the same budget");

    // The client is over its budget now: no new stream, and the open one holds back what comes.
    assert_eq!(stream(&app, "wall").await.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(post_json(&app, "/api/v1/content/wall", None, json!({ "title": "held back" })).await.0, StatusCode::CREATED);
    let held = piece(&mut body, Duration::from_millis(2500)).await;
    assert!(held.is_none(), "nothing more is handed out, and the stream is not ended either: {held:?}");
}

#[tokio::test]
async fn streams_share_one_look_at_the_feed_and_still_see_what_another_server_wrote() {
    let app = pooled_app();
    collection(&app, "wall", "public");
    publish_all(&app);
    let Some(other) = another_server(&app) else { return };
    let mut bodies = vec![];
    for _ in 0..3 {
        let mut body = stream(&app, "wall").await.into_body();
        assert!(piece(&mut body, Duration::from_secs(5)).await.is_some_and(|first| first.contains("cursor")));
        bodies.push(body);
    }
    // Nothing happens for a while: the streams have nothing to say.
    assert!(piece(&mut bodies[0], Duration::from_millis(1500)).await.is_none());
    // Another server on the same database takes a visitor's record: this one wrote nothing, and is told nothing.
    cms_harness::access::submit(&other, "wall", &json!({ "title": "from the other server" }), &cms_harness::access::Submitter::Public("203.0.113.7".into())).unwrap();
    for body in &mut bodies {
        let next = piece(body, Duration::from_secs(5)).await;
        assert!(next.as_deref().is_some_and(|n| n.contains("from the other server")), "{next:?}");
    }
}

#[tokio::test]
async fn a_request_body_that_stops_coming_or_trickles_for_ever_is_given_up_on() {
    use axum::body::{Body, Bytes};
    use cms_harness::serve::timed;
    use futures_util::{stream, StreamExt};
    let chunk = |text: &'static str| Ok::<_, std::io::Error>(Bytes::from(text));
    let read = |body: Body| tokio::time::timeout(Duration::from_secs(5), axum::body::to_bytes(body, usize::MAX));

    // It stops after two bytes: the next piece never comes.
    let stalled = Body::from_stream(stream::once(async move { chunk("ab") }).chain(stream::pending()));
    assert!(read(timed(stalled, Duration::from_millis(50), Duration::from_secs(60))).await.expect("given up on, not waited for").is_err());
    // A byte every little while, each in time, for ever: the whole has a deadline too.
    let trickle = Body::from_stream(stream::unfold((), move |()| async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        Some((chunk("a"), ()))
    }));
    assert!(read(timed(trickle, Duration::from_secs(60), Duration::from_millis(200))).await.expect("given up on, not waited for").is_err());
    // A body that arrives is the body; no body is no body.
    let slow = Body::from_stream(stream::iter(["hel", "lo"]).then(move |part| async move {
        tokio::time::sleep(Duration::from_millis(10)).await;
        chunk(part)
    }));
    assert_eq!(read(timed(slow, Duration::from_secs(1), Duration::from_secs(5))).await.unwrap().unwrap(), "hello");
    assert_eq!(read(timed(Body::empty(), Duration::from_millis(1), Duration::from_millis(1))).await.unwrap().unwrap(), "");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_server_itself_takes_a_body_and_keeps_a_stream_open() {
    let app = pooled_app();
    collection(&app, "wall", "public");
    write(&app, "_fn/echo.js", "export default (req) => ({ got: req.body })");
    publish_all(&app);
    app.shield.set_config(shield::Config { mode: shield::Mode::Off, ..Default::default() });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(cms_harness::serve::serve(listener, cms_harness::api::router(app.clone()), None, async move { drop(stopped.await) }));
    let http = reqwest::Client::new();
    // A body goes through the deadlines it is read under.
    let big = "x".repeat(40_000);
    let echoed: Value = http.post(format!("{base}/_fn/echo")).json(&json!({ "text": big })).send().await.unwrap().json().await.unwrap();
    assert_eq!(echoed["got"]["text"].as_str().map(str::len), Some(40_000));
    // A stream of events stays open with nothing to say, and says what happens when it does.
    let mut events = http.get(format!("{base}/api/v1/content/wall/changes/stream")).send().await.unwrap();
    assert_eq!(events.status(), StatusCode::OK);
    assert!(String::from_utf8_lossy(&events.chunk().await.unwrap().unwrap()).contains("cursor"));
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert_eq!(http.post(format!("{base}/api/v1/content/wall")).json(&json!({ "title": "after a while" })).send().await.unwrap().status(), StatusCode::CREATED);
    let next = tokio::time::timeout(Duration::from_secs(5), events.chunk()).await.expect("the stream is still open").unwrap().unwrap();
    assert!(String::from_utf8_lossy(&next).contains("after a while"));
    drop(events);
    let _ = stop.send(());
    let _ = tokio::time::timeout(Duration::from_secs(15), serving).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_address_has_one_function_run_at_the_writer_and_the_rest_wait_in_its_own_line() {
    // On a database with readers: the writer is held below, and everything but the runs themselves goes on reading.
    let app = pooled_app();
    collection(&app, "notes", "private");
    write(&app, "_fn/add.js", "export default function (req) { return { id: db.create('notes', { title: 'n' }) } }");
    write(&app, "_fn/read.js", "export default function () { return { n: db.query('notes', {}).total } }");
    publish_all(&app);
    let post = |peer: &'static str| {
        let app = app.clone();
        async move {
            let mut req = Request::post("/_fn/add").header(header::CONTENT_TYPE, "application/json").body(axum::body::Body::from("{}")).unwrap();
            req.extensions_mut().insert(ConnectInfo(format!("{peer}:50000").parse::<std::net::SocketAddr>().unwrap()));
            cms_harness::api::router(app).oneshot(req).await.unwrap().status()
        }
    };
    // Its first run teaches the server that it writes.
    assert_eq!(post("203.0.113.5").await, StatusCode::OK);
    let waiting = |client: &str| app.fn_turns.lock().unwrap().get(client).map(std::sync::Arc::strong_count);
    // The writer is busy with something else.
    let writer = app.conn();
    let from_a: Vec<_> = (0..3).map(|_| tokio::spawn(post("203.0.113.5"))).collect();
    let from_b = tokio::spawn(post("203.0.113.6"));
    // One address's three: one holds its turn and waits for the writer, two wait behind it without asking for
    // the writer at all. (The line itself, its holder, and those two.) The other address has a turn of its own.
    let started = Instant::now();
    while (waiting("203.0.113.5"), waiting("203.0.113.6")) != (Some(4), Some(2)) {
        assert!(started.elapsed() < Duration::from_secs(10), "{:?} {:?}", waiting("203.0.113.5"), waiting("203.0.113.6"));
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    drop(writer);
    for run in from_a {
        assert_eq!(run.await.unwrap(), StatusCode::OK);
    }
    assert_eq!(from_b.await.unwrap(), StatusCode::OK);
    assert!(app.fn_turns.lock().unwrap().is_empty(), "an address nobody waits for is forgotten");
    // A function that only reads takes no turn.
    let (status, _, body) = ask(&app, "/_fn/read", None, Some("203.0.113.5")).await;
    assert_eq!((status, serde_json::from_str::<Value>(&body).unwrap()), (StatusCode::OK, json!({ "n": 5 })));
    assert!(app.fn_turns.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_site_at_a_public_address_answers_only_under_its_own_names() {
    let app = app_at("https://example.com");
    write(&app, "index.html", "<html><body>home</body></html>");
    publish_all(&app);
    let status = |host: Option<&'static str>| {
        let app = app.clone();
        async move { ask(&app, "/", host, None).await.0 }
    };
    for ours in ["example.com", "EXAMPLE.com:443", "example.com."] {
        assert_eq!(status(Some(ours)).await, StatusCode::OK, "{ours}");
    }
    // Somebody else's name pointed here, or the bare address: nothing is answered under it.
    for theirs in ["evil.test", "example.com.evil.test", "notexample.com", "8.8.8.8", "8.8.8.8:8080", "[2001:db8::1]:443"] {
        let (s, _, body) = ask(&app, "/", Some(theirs), None).await;
        assert_eq!(s, StatusCode::MISDIRECTED_REQUEST, "{theirs}");
        assert!(!body.contains("home"), "{theirs}");
        assert_eq!(ask(&app, "/admin/login", Some(theirs), None).await.0, StatusCode::MISDIRECTED_REQUEST, "{theirs}: the admin neither");
    }
    // The machine itself and its private network: a proxy that does not pass the name on, a health check, a developer.
    for inside in ["127.0.0.1:4200", "localhost", "localhost:4200", "[::1]:4200", "cms:4200", "10.0.0.5", "192.168.1.20:4200"] {
        assert_eq!(status(Some(inside)).await, StatusCode::OK, "{inside}");
    }
    assert_eq!(status(None).await, StatusCode::OK, "no Host at all");
    // Names under the site's are the front door's to answer (a surface's own address, or none there).
    assert_ne!(status(Some("www.example.com")).await, StatusCode::MISDIRECTED_REQUEST);
    assert_ne!(status(Some("teacher.example.com")).await, StatusCode::MISDIRECTED_REQUEST);
    // The admin's own address, once it has one.
    assert_eq!(status(Some("admin.example.net")).await, StatusCode::MISDIRECTED_REQUEST);
    cms_harness::web::address::save(&app.ledger().conn(), Some("https://admin.example.net")).unwrap();
    assert_ne!(ask(&app, "/admin/login", Some("admin.example.net"), None).await.0, StatusCode::MISDIRECTED_REQUEST);

    // A site whose address is `www.` answers under the bare name too.
    let www = app_at("https://www.example.org");
    assert_ne!(ask(&www, "/", Some("example.org"), None).await.0, StatusCode::MISDIRECTED_REQUEST);
    assert_eq!(ask(&www, "/", Some("example.com"), None).await.0, StatusCode::MISDIRECTED_REQUEST);
    // An environment at a local address (development) is asked under any name.
    let dev = common::app();
    write(&dev, "index.html", "<html><body>dev</body></html>");
    publish_all(&dev);
    assert_eq!(ask(&dev, "/", Some("anything.example"), None).await.0, StatusCode::OK);
}

/// Every stored value of the three tables that hold a secret, as one text.
fn stored(app: &Shared) -> String {
    let mut all = String::new();
    for (table, columns) in [("llm_settings", "api_key, api_key_sealed"), ("web_search", "api_key, api_key_sealed"), ("hooks", "url, secret, url_sealed, secret_sealed")] {
        let n = columns.split(", ").count();
        // The model's and web search's settings are the ledger's; the hooks, the site's.
        let conn = if table == "hooks" { app.conn() } else { app.ledger().conn() };
        let mut st = conn.prepare(&format!("SELECT {columns} FROM {table}")).unwrap();
        let rows: Vec<String> = st.query_map([], |r| Ok((0..n).map(|i| r.get::<_, Option<String>>(i).unwrap().unwrap_or_default()).collect::<Vec<_>>().join(" | "))).unwrap().map(Result::unwrap).collect();
        all.push_str(&format!("{table}: {}\n", rows.join("\n")));
    }
    all
}

#[test]
fn the_secrets_the_settings_save_are_sealed_and_what_an_older_version_stored_still_reads() {
    let app = app();
    llm::save(&app.ledger().conn(), "deepseek", "", "deepseek-chat", Some("sk-model-secret")).unwrap();
    websearch::save(&app.ledger().conn(), "brave", "", "brave-secret", true).unwrap();
    hooks::add(&app.conn(), "https://hooks.example.com/in/abc123", "signing-secret", &["publish".to_string()]).unwrap();
    let at_rest = stored(&app);
    for plain in ["sk-model-secret", "brave-secret", "hooks.example.com", "abc123", "signing-secret"] {
        assert!(!at_rest.contains(plain), "{plain} is in the database as it was typed:\n{at_rest}");
    }
    assert_eq!(at_rest.matches("v1:").count(), 4, "{at_rest}");
    // They read back as what was typed.
    assert_eq!(llm::load_saved(&app.ledger().conn()).unwrap().unwrap().1.api_key.as_deref(), Some("sk-model-secret"));
    assert_eq!(websearch::active(&app.ledger().conn()).unwrap().api_key.as_deref(), Some("brave-secret"));
    let hook = &hooks::list(&app.conn())[0];
    assert_eq!((hook["host"].as_str(), hook["signed"].as_bool()), (Some("hooks.example.com"), Some(true)));
    // Saving again without typing the key keeps it, sealed for where it goes now.
    let again = llm::save(&app.ledger().conn(), "deepseek", "", "deepseek-reasoner", None).unwrap();
    assert_eq!(again.api_key.as_deref(), Some("sk-model-secret"));
    assert!(!stored(&app).contains("sk-model-secret"));

    // What an older version wrote, as it was typed: read as it is, and sealed the next time it is saved.
    {
        let ledger = app.ledger().conn();
        ledger.execute("UPDATE llm_settings SET api_key = 'sk-from-before', api_key_sealed = NULL", []).unwrap();
        ledger.execute("UPDATE web_search SET api_key = 'brave-from-before', api_key_sealed = NULL", []).unwrap();
        drop(ledger);
        let conn = app.conn();
        conn.execute("INSERT INTO hooks(kind, url, secret, events) VALUES ('custom', 'https://before.example.com/hook', 'old-secret', '[\"publish\"]')", []).unwrap();
    }
    assert_eq!(llm::load_saved(&app.ledger().conn()).unwrap().unwrap().1.api_key.as_deref(), Some("sk-from-before"));
    assert_eq!(websearch::active(&app.ledger().conn()).unwrap().api_key.as_deref(), Some("brave-from-before"));
    let hosts: Vec<String> = hooks::list(&app.conn()).iter().map(|h| h["host"].as_str().unwrap().to_string()).collect();
    assert_eq!(hosts, ["hooks.example.com", "before.example.com"]);
    llm::save(&app.ledger().conn(), "deepseek", "", "deepseek-chat", None).unwrap();
    websearch::save(&app.ledger().conn(), "brave", "", "", true).unwrap();
    let at_rest = stored(&app);
    assert!(!at_rest.contains("sk-from-before") && !at_rest.contains("brave-from-before"), "{at_rest}");
    assert_eq!(llm::load_saved(&app.ledger().conn()).unwrap().unwrap().1.api_key.as_deref(), Some("sk-from-before"));
    assert_eq!(websearch::active(&app.ledger().conn()).unwrap().api_key.as_deref(), Some("brave-from-before"));
}

#[tokio::test]
async fn a_database_moved_without_the_servers_key_asks_for_each_secret_again() {
    use base64::Engine;
    let app = app();
    llm::save(&app.ledger().conn(), "deepseek", "", "deepseek-chat", Some("sk-model-secret")).unwrap();
    websearch::save(&app.ledger().conn(), "brave", "", "brave-secret", true).unwrap();
    let hook = hooks::add(&app.conn(), "https://hooks.example.com/in/abc123", "", &["publish".to_string()]).unwrap();
    // As another server's key sealed them: nothing here opens it.
    let theirs = format!("v1:{}", base64::engine::general_purpose::STANDARD.encode([7u8; 60]));
    {
        let ledger = app.ledger().conn();
        ledger.execute("UPDATE llm_settings SET api_key_sealed = ?1", [&theirs]).unwrap();
        ledger.execute("UPDATE web_search SET api_key_sealed = ?1", [&theirs]).unwrap();
        drop(ledger);
        let conn = app.conn();
        conn.execute("UPDATE hooks SET url_sealed = ?1", [&theirs]).unwrap();
    }
    // The chat model: its settings are there, the key is not, and saving without one says why.
    let (preset, saved) = llm::load_saved(&app.ledger().conn()).unwrap().unwrap();
    assert_eq!((preset.as_str(), saved.model.as_str(), saved.api_key), ("deepseek", "deepseek-chat", None));
    let why = llm::save(&app.ledger().conn(), "deepseek", "", "deepseek-chat", None).unwrap_err();
    assert!(why.contains("secret.key") && why.contains("重新填"), "{why}");
    let english = |said: &str| cms_harness::i18n::tr(cms_harness::i18n::Lang::En, said).into_owned();
    assert!(english(&why).contains("Enter the key again"), "{}", english(&why));
    llm::save(&app.ledger().conn(), "deepseek", "", "deepseek-chat", Some("sk-typed-again")).unwrap();
    assert_eq!(llm::load_saved(&app.ledger().conn()).unwrap().unwrap().1.api_key.as_deref(), Some("sk-typed-again"));
    // Web search: still on, and a search says the key has to be entered again rather than asking the service without one.
    let cfg = websearch::active(&app.ledger().conn()).unwrap();
    assert_eq!(cfg.api_key, None);
    let why = websearch::search(&cfg, "anything", 3).await.unwrap_err();
    assert!(why.contains("secret.key") && why.contains("重新填"), "{why}");
    assert!(english(&why).contains("Settings → Web search"), "{}", english(&why));
    // A notification: nothing is sent, and the settings page says so where it says how the last message went.
    let listed = &hooks::list(&app.conn())[0];
    assert_eq!((listed["host"].as_str(), listed["last_ok"].as_bool()), (Some(""), Some(false)));
    assert!(listed["last_note"].as_str().unwrap().contains("再加一次"), "{listed}");
    assert!(english(listed["last_note"].as_str().unwrap()).contains("add it again"), "{listed}");
    assert!(hooks::test(&app, &app.site(), hook).await.unwrap_err().contains("再加一次"));
    hooks::fire(&app.conn(), "publish", "发布了", json!({}));
    assert_eq!(hooks::deliver_due(&app).await, 1);
    let note: String = app.conn().query_row("SELECT last_note FROM hooks WHERE id = ?1", [hook], |r| r.get(0)).unwrap();
    assert!(note.contains("secret.key"), "{note}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_connection_kept_open_that_says_nothing_more_is_closed() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let app = app();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(cms_harness::serve::serve(listener, cms_harness::api::router(app.clone()), None, std::future::pending()));
    // One request, answered, on a connection the client then keeps open and never uses again.
    let mut idle = tokio::net::TcpStream::connect(addr).await.unwrap();
    idle.write_all(b"GET /robots.txt HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").await.unwrap();
    // And one that began a request with a body and stopped sending it.
    let mut stalled = tokio::net::TcpStream::connect(addr).await.unwrap();
    stalled.write_all(b"POST /api/v1/content/none HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: 100\r\n\r\n{\"a\":").await.unwrap();
    let started = Instant::now();
    let closed = |mut conn: tokio::net::TcpStream, most: Duration| async move {
        let mut seen = vec![];
        let mut buf = [0u8; 4096];
        loop {
            match tokio::time::timeout_at((started + most).into(), conn.read(&mut buf)).await {
                Ok(Ok(0)) | Ok(Err(_)) => return (seen, started.elapsed()),
                Ok(Ok(n)) => seen.extend_from_slice(&buf[..n]),
                Err(_) => panic!("still open after {most:?}"),
            }
        }
    };
    let (idle, stalled) = tokio::join!(
        closed(idle, cms_harness::serve::HEAD + Duration::from_secs(8)),
        closed(stalled, cms_harness::serve::BODY_PIECE + Duration::from_secs(8)),
    );
    assert!(String::from_utf8_lossy(&idle.0).starts_with("HTTP/1.1 200"), "it was answered first");
    assert!(idle.1 >= cms_harness::serve::HEAD - Duration::from_secs(2), "and not hung up on while it could still have asked: {:?}", idle.1);
    assert!(stalled.1 >= cms_harness::serve::BODY_PIECE - Duration::from_secs(2), "{:?}", stalled.1);
    assert!(String::from_utf8_lossy(&stalled.0).starts_with("HTTP/1.1 4"), "it is told its body did not arrive: {}", String::from_utf8_lossy(&stalled.0));
}
