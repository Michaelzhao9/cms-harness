//! How fast reads are answered, alone and while something is being written, measured through the router in this
//! process as `bench_engine` does (no network, protection off). Not run with the other tests:
//!
//!   cargo test --release --test bench_read -- --ignored --nocapture
//!
//! Each line runs for about a second (`BENCH_SECS` to change it); `BENCH_ONLY=<words>` runs the lines whose
//! label holds them, for a profiler to watch one path. The mixed lines run the same reads while a second task
//! writes a record a hundred times a second: a visitor's order (a collection no page reads), or a post (the
//! collection the page and the list read). The askers are polled by one task, as in `bench_engine`, so a line
//! measures what one request costs one core; `BENCH_SPAWN=1` gives each request a task of its own instead, so the
//! runtime's threads share them as they share a server's connections. The first line is the floor: a handler
//! that does nothing, behind everything every request goes through.
mod common;
use axum::http::{header, Request, StatusCode};
use common::*;
use serde_json::json;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tower::ServiceExt;

/// A page of `cards` cards, each with a line read from a record, as in `bench_engine`.
fn page(cards: usize) -> String {
    let mut html = String::from("{% extends \"layout.html\" %}\n{% block main %}\n<section class=\"grid\">\n{% for p in collection(\"posts\", limit=100) %}\n<article class=\"card spin\"><h2>{{ p.title }}</h2><p>{{ p.body }}</p></article>\n{% endfor %}\n");
    for i in 0..cards {
        html.push_str(&format!("<div class=\"card float d{}\" style=\"--i:{i}\"><span>{i}</span><button class=\"btn\">+</button></div>\n", i % 7));
    }
    html.push_str("</section>\n{% endblock %}\n");
    html
}

fn secs() -> f64 {
    std::env::var("BENCH_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(1.0)
}

fn wanted(label: &str) -> bool {
    std::env::var("BENCH_ONLY").map_or(true, |only| only.split(',').any(|w| label.contains(w.trim())))
}

/// Requests a second for `path`, sixty-four at a time, for about `secs()`.
async fn timed(app: &cms_harness::Shared, label: &str, path: &str, headers: &[(&str, &str)], expect: StatusCode) {
    if !wanted(label) {
        return;
    }
    let router = cms_harness::api::router(app.clone());
    let start = Instant::now();
    let (mut done, mut bytes, mut batch) = (0usize, 0usize, 0usize);
    while start.elapsed().as_secs_f64() < secs() {
        let asks = (0..64).map(|i| {
            // `{n}` in the address is a new number each time: an address nothing was kept for.
            let mut req = Request::get(path.replace("{n}", &(batch * 64 + i).to_string())).header(header::USER_AGENT, "Mozilla/5.0 Chrome/130.0 Safari/537.36").header(header::ACCEPT_ENCODING, "gzip");
            for (k, v) in headers {
                req = req.header(*k, *v);
            }
            let ask = router.clone().oneshot(req.body(axum::body::Body::empty()).unwrap());
            async move {
                match std::env::var("BENCH_SPAWN").is_ok_and(|v| v == "1") {
                    true => tokio::spawn(ask).await.unwrap(),
                    false => ask.await,
                }
            }
        });
        for resp in futures_util::future::join_all(asks).await {
            let resp = resp.unwrap();
            assert_eq!(resp.status(), expect, "{label} (batch {batch})");
            bytes += axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap().len();
        }
        done += 64;
        batch += 1;
    }
    let secs = start.elapsed().as_secs_f64();
    println!("{label:<64} {:>9.0} requests/s  {:>7.1} KB each", done as f64 / secs, bytes as f64 / done as f64 / 1024.0);
}

/// Writes a record into `collection` a hundred times a second, as visitors do, until `stop`; counts them.
fn writer(app: &cms_harness::Shared, collection: &'static str, stop: Arc<AtomicBool>, written: Arc<AtomicUsize>) -> std::thread::JoinHandle<()> {
    let app = app.clone();
    std::thread::spawn(move || {
        let mut next = Instant::now();
        while !stop.load(Ordering::Relaxed) {
            let n = written.fetch_add(1, Ordering::Relaxed);
            // A client of its own each time: one visitor may only send so many an hour.
            let who = cms_harness::access::Submitter::Public(format!("10.{}.{}.{}", n >> 16 & 255, n >> 8 & 255, n & 255));
            let data = json!({ "title": format!("w{n}"), "body": "written while reading", "rank": n % 100, "tag": "w" });
            cms_harness::access::submit(&app.site().conn(), collection, &data, &who).expect("a visitor's submission");
            next += Duration::from_millis(10);
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
        }
    })
}

async fn reads(app: &cms_harness::Shared, tag: &str, etag: &str, record: &str) {
    let l = |s: &str| format!("{s}{tag}");
    timed(app, &l("the floor: a handler that does nothing"), "/admin/static/logo.svg", &[], StatusCode::OK).await;
    timed(app, &l("a page of 2,100 elements, kept"), "/", &[], StatusCode::OK).await;
    timed(app, &l("the same page, a new query each"), "/?n={n}", &[], StatusCode::OK).await;
    timed(app, &l("a page that reads its query, rendered every time"), "/echo?n={n}", &[], StatusCode::OK).await;
    timed(app, &l("a record's page"), record, &[], StatusCode::OK).await;
    timed(app, &l("stylesheet (150 KB), kept"), "/style.css", &[], StatusCode::OK).await;
    timed(app, &l("stylesheet asked with a query"), "/style.css?v={n}", &[], StatusCode::OK).await;
    timed(app, &l("script (300 KB), kept"), "/app.js", &[], StatusCode::OK).await;
    timed(app, &l("script asked with a query"), "/app.js?v={n}", &[], StatusCode::OK).await;
    timed(app, &l("picture (200 KB)"), "/hero.png", &[], StatusCode::OK).await;
    timed(app, &l("picture asked with a query"), "/hero.png?v={n}", &[], StatusCode::OK).await;
    timed(app, &l("stylesheet the browser already has (304)"), "/style.css", &[("if-none-match", etag)], StatusCode::NOT_MODIFIED).await;
    timed(app, &l("100 records from the content API"), "/api/v1/content/posts?limit=100", &[], StatusCode::OK).await;
    timed(app, &l("content API, a filter and a sort"), "/api/v1/content/posts?tag=b&rank__gte=10&sort=-rank&limit=20", &[], StatusCode::OK).await;
    timed(app, &l("one record from the content API"), "/api/v1/content/posts/7", &[], StatusCode::OK).await;
    timed(app, &l("a page that is not there"), "/nowhere", &[], StatusCode::NOT_FOUND).await;
    timed(app, &l("a picture that is not there"), "/missing-{n}.png", &[], StatusCode::NOT_FOUND).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "a measurement, run by hand in release mode"]
async fn how_fast_reads_are_answered() {
    use base64::Engine;
    let app = pooled_app();
    app.shield.set_config(cms_harness::shield::Config { mode: cms_harness::shield::Mode::Off, ..Default::default() });
    let who = builder();
    let fields = json!([{ "name": "title", "title": "Title", "type": "text" }, { "name": "body", "title": "Body", "type": "text" },
        { "name": "rank", "title": "Rank", "type": "number", "index": true }, { "name": "tag", "title": "Tag", "type": "text", "index": true }]);
    ok(&app, &who, "create_collection", json!({ "name": "posts", "title": "Posts", "read": "public", "create": "public", "fields": fields, "note": "bench" }));
    ok(&app, &who, "create_collection", json!({ "name": "orders", "title": "Orders", "read": "private", "create": "public", "fields": fields, "note": "bench" }));
    for i in 0..100 {
        ok(&app, &who, "create_record", json!({ "collection": "posts", "data": { "title": format!("Post {i}"), "body": "Lorem ipsum dolor sit amet, consectetur adipiscing elit. ".repeat(4), "rank": i, "tag": (["a", "b", "c"][i % 3]) }, "note": "bench" }));
    }
    let css: String = (0..1500).map(|i| format!(".d{i}{{animation:float {}s ease-in-out infinite;transform:translateY(calc(var(--i)*1px))}}\n", 2 + i % 5)).collect();
    let js: String = (0..6000).map(|i| format!("export const f{i} = (x) => x * {i} + Math.sin(x / {});\n", i + 1)).collect();
    // A picture's bytes: what it holds does not matter, only that it does not compress.
    let mut seed = 0x9e3779b97f4a7c15u64;
    let png: Vec<u8> = (0..200 * 1024).map(|_| { seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17; seed as u8 }).collect();
    let layout = "<!doctype html><html><head><title>Bench</title><link rel=\"stylesheet\" href=\"/style.css\"><script type=\"module\" src=\"/app.js\"></script></head><body><main>{% block main %}{% endblock %}</main></body></html>";
    let item = "{% extends \"layout.html\" %}{% block main %}<article><h1>{{ item.title }}</h1><p>{{ item.body }}</p></article>{% endblock %}";
    let echo = "{% extends \"layout.html\" %}{% block main %}<p>asked for {{ request.query.n }}</p>{% endblock %}";
    for (path, content) in [("layout.html", layout.to_string()), ("index.html", page(2000)), ("echo.html", echo.to_string()), ("posts/_item.html", item.to_string()),
        ("style.css", css), ("app.js", js), ("hero.png", base64::engine::general_purpose::STANDARD.encode(&png))] {
        ok(&app, &who, "write_site_file", json!({ "path": path, "content": content, "note": "bench" }));
    }
    ok(&app, &who, "publish", json!({ "note": "bench" }));

    let (_, headers, _) = get_with(&app, "/style.css", None).await;
    let etag = headers[header::ETAG].to_str().unwrap().to_string();
    let (status, headers, _) = get_with(&app, "/_r/8", None).await;
    assert_eq!(status, StatusCode::MOVED_PERMANENTLY);
    let record = headers[header::LOCATION].to_str().unwrap().to_string();
    println!();
    reads(&app, "", &etag, &record).await;

    for (collection, tag) in [("orders", " | orders written"), ("posts", " | posts written")] {
        let (stop, written) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicUsize::new(0)));
        let w = writer(&app, collection, stop.clone(), written.clone());
        let began = Instant::now();
        println!();
        reads(&app, tag, &etag, &record).await;
        stop.store(true, Ordering::Relaxed);
        w.join().unwrap();
        println!("({} {collection} written, {:.0} a second)", written.load(Ordering::Relaxed), written.load(Ordering::Relaxed) as f64 / began.elapsed().as_secs_f64());
    }
}
