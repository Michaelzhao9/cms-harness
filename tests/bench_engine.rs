//! How fast the engine answers, measured through the router in this process (no network, protection off, since
//! one caller would be over every limit at once). Not run with the other tests:
//!
//!   cargo test --release --test bench_engine -- --ignored --nocapture
//!
//! It prints requests a second for a kept page, a page rendered every time, the site's own stylesheet and
//! script (kept, and asked for under an address that is not kept), a browser that already has the file, and a
//! list from the content API, two functions, the sitemap and addresses that are not there. The site is set up here by hand: this measures the engine, not what the assistant
//! can build.
mod common;
use axum::http::{header, Request, StatusCode};
use common::*;
use serde_json::json;
use std::time::Instant;
use tower::ServiceExt;

/// A page of `cards` cards that move by themselves, each with a line read from a record.
fn page(cards: usize) -> String {
    let mut html = String::from("{% extends \"layout.html\" %}\n{% block main %}\n<section class=\"grid\">\n{% for p in collection(\"posts\", limit=100) %}\n<article class=\"card spin\"><h2>{{ p.title }}</h2><p>{{ p.body }}</p></article>\n{% endfor %}\n");
    for i in 0..cards {
        html.push_str(&format!("<div class=\"card float d{}\" style=\"--i:{i}\"><span>{i}</span><button class=\"btn\">+</button></div>\n", i % 7));
    }
    html.push_str("</section>\n{% endblock %}\n");
    html
}

async fn timed(app: &cms_harness::Shared, label: &str, path: &str, headers: &[(&str, &str)], n: usize, expect: StatusCode) {
    let router = cms_harness::api::router(app.clone());
    let start = Instant::now();
    let mut bytes = 0;
    // Sixty-four askers at a time, as a busy site has.
    for batch in 0..n / 64 {
        let asks = (0..64).map(|i| {
            // `{n}` in the address is a new number each time: an address nothing was kept for.
            let mut req = Request::get(path.replace("{n}", &(batch * 64 + i).to_string())).header(header::USER_AGENT, "Mozilla/5.0 Chrome/130.0 Safari/537.36").header(header::ACCEPT_ENCODING, "gzip");
            for (k, v) in headers {
                req = req.header(*k, *v);
            }
            router.clone().oneshot(req.body(axum::body::Body::empty()).unwrap())
        });
        for resp in futures_util::future::join_all(asks).await {
            let resp = resp.unwrap();
            assert_eq!(resp.status(), expect, "{label} (batch {batch})");
            bytes += axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap().len();
        }
    }
    let secs = start.elapsed().as_secs_f64();
    println!("{label:<52} {:>9.0} requests/s  {:>7.1} KB each", (n / 64 * 64) as f64 / secs, bytes as f64 / (n / 64 * 64) as f64 / 1024.0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "a measurement, run by hand in release mode"]
async fn how_fast_the_engine_answers() {
    let app = pooled_app();
    app.shield.set_config(cms_harness::shield::Config { mode: cms_harness::shield::Mode::Off, ..Default::default() });
    let who = builder();
    ok(&app, &who, "create_collection", json!({ "name": "posts", "title": "Posts", "public_read": true, "fields": [{ "name": "title", "title": "Title", "type": "text" }, { "name": "body", "title": "Body", "type": "text" }], "note": "bench" }));
    for i in 0..100 {
        ok(&app, &who, "create_record", json!({ "collection": "posts", "data": { "title": format!("Post {i}"), "body": "Lorem ipsum dolor sit amet, consectetur adipiscing elit. ".repeat(4) }, "note": "bench" }));
    }
    let css: String = (0..1500).map(|i| format!(".d{i}{{animation:float {}s ease-in-out infinite;transform:translateY(calc(var(--i)*1px))}}\n", 2 + i % 5)).collect();
    let js: String = (0..6000).map(|i| format!("export const f{i} = (x) => x * {i} + Math.sin(x / {});\n", i + 1)).collect();
    let layout = "<!doctype html><html><head><title>Bench</title><link rel=\"stylesheet\" href=\"/style.css\"><script type=\"module\" src=\"/app.js\"></script></head><body><main>{% block main %}{% endblock %}</main></body></html>";
    // A function as plain script, and one in TypeScript that imports a module of some size.
    let hello = "export default function (req) { return { hello: req.query.n || 'world' } }";
    let lib: String = (0..300).map(|i| format!("export function tax{i}(amount: number, rate: number = {i}): number {{ return Math.round(amount * rate) / 100; }}\n")).collect();
    let price = "import { tax7, tax13 } from \"./_lib.ts\";\ninterface Line { amount: number }\nexport default function (req: { query: { n?: string } }) {\n  const line: Line = { amount: Number(req.query.n || 100) };\n  return { low: tax7(line.amount), high: tax13(line.amount) };\n}";
    // What a back office does: one record written, many at once, many read one by one, and a stock count
    // (each line read, changed, and its movement noted).
    let one = "export default function (req) { return db.create('posts', { title: 'n ' + req.query.n, body: 'b' }).id }";
    let many = "export default function (req) { const l = []; for (let i = 0; i < 500; i++) l.push({ title: 'm' + i, body: 'b' }); return db.create('posts', l).length }";
    let reads = "export default function () { const l = db.query('posts', { limit: 100 }).items; let n = 0; for (const p of l) n += db.get('posts', p.id) ? 1 : 0; return n }";
    let count = "export default function (req) { const l = db.query('posts', { limit: 60 }).items; for (const p of l) { const r = db.get('posts', p.id); db.update('posts', r.id, { body: 'c' + req.query.n }); db.create('posts', { title: 'move', body: 'of ' + r.id }); } return l.length }";
    for (path, content) in [("_fn/one.js", one), ("_fn/many.js", many), ("_fn/reads.js", reads), ("_fn/count.js", count)] {
        ok(&app, &who, "write_site_file", json!({ "path": path, "content": content, "note": "bench" }));
    }
    for (path, content) in [("layout.html", layout.to_string()), ("index.html", page(2000)), ("style.css", css), ("app.js", js), ("_fn/hello.js", hello.to_string()), ("_fn/_lib.ts", lib), ("_fn/price.ts", price.to_string())] {
        ok(&app, &who, "write_site_file", json!({ "path": path, "content": content, "note": "bench" }));
    }
    ok(&app, &who, "publish", json!({ "note": "bench" }));

    let (_, headers, _) = get_with(&app, "/style.css", None).await;
    let etag = headers[header::ETAG].to_str().unwrap().to_string();
    println!();
    timed(&app, "a page of 2,100 elements, kept", "/", &[], 6400, StatusCode::OK).await;
    timed(&app, "the same page, rendered every time (a new query each)", "/?n={n}", &[], 640, StatusCode::OK).await;
    timed(&app, "stylesheet (150 KB), kept", "/style.css", &[], 6400, StatusCode::OK).await;
    timed(&app, "stylesheet, not kept (asked with a query)", "/style.css?v={n}", &[], 1280, StatusCode::OK).await;
    timed(&app, "script (300 KB), kept", "/app.js", &[], 6400, StatusCode::OK).await;
    timed(&app, "script, not kept (asked with a query)", "/app.js?v={n}", &[], 640, StatusCode::OK).await;
    timed(&app, "stylesheet the browser already has (304)", "/style.css", &[("if-none-match", &etag)], 6400, StatusCode::NOT_MODIFIED).await;
    timed(&app, "100 records from the content API", "/api/v1/content/posts?limit=100", &[], 1280, StatusCode::OK).await;
    timed(&app, "a function, plain script", "/_fn/hello?n={n}", &[], 1280, StatusCode::OK).await;
    timed(&app, "a function in TypeScript that imports a module", "/_fn/price?n={n}", &[], 1280, StatusCode::OK).await;
    timed(&app, "a function that reads 100 records one by one", "/_fn/reads?n={n}", &[], 640, StatusCode::OK).await;
    timed(&app, "a function that writes one record", "/_fn/one?n={n}", &[], 640, StatusCode::OK).await;
    timed(&app, "a function that writes 500 records at once", "/_fn/many?n={n}", &[], 64, StatusCode::OK).await;
    timed(&app, "a stock count of 60 lines (read, change, note)", "/_fn/count?n={n}", &[], 64, StatusCode::OK).await;
    timed(&app, "sitemap.xml", "/sitemap.xml", &[], 1280, StatusCode::OK).await;
    timed(&app, "a page that is not there, asked for again", "/nowhere", &[], 1280, StatusCode::NOT_FOUND).await;
    timed(&app, "a picture that is not there", "/missing-{n}.png", &[], 1280, StatusCode::NOT_FOUND).await;
}
