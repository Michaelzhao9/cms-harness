//! How fast a server function runs, measured through the router in this process as `bench_engine` measures (no
//! network, protection off). Not run with the other tests:
//!
//!   cargo test --release --test bench_fn -- --ignored --nocapture
//!
//! `ONLY=<words>` runs only the lines whose label has them, `TIMES=<n>` asks each line n times as often: what a
//! profiler needs to see one line long enough.
mod common;
use axum::http::{header, Request, StatusCode};
use common::*;
use serde_json::json;
use std::time::Instant;
use tower::ServiceExt;

/// Asks `path` `n` times, sixty-four at a time; with `clients`, each of the sixty-four from an address of its own.
async fn timed(app: &cms_harness::Shared, label: &str, path: &str, n: usize, clients: bool) {
    let only = std::env::var("ONLY").unwrap_or_default();
    if !only.split(',').any(|w| label.contains(w.trim())) {
        return;
    }
    let n = n * std::env::var("TIMES").ok().and_then(|t| t.parse().ok()).unwrap_or(1);
    let router = cms_harness::api::router(app.clone());
    let start = Instant::now();
    for batch in 0..n / 64 {
        let asks = (0..64).map(|i| {
            let mut req = Request::get(path.replace("{n}", &(batch * 64 + i).to_string())).header(header::USER_AGENT, "Mozilla/5.0 Chrome/130.0 Safari/537.36");
            if clients {
                let peer: std::net::SocketAddr = format!("10.0.{}.{}:4000", i / 250, 1 + i % 250).parse().unwrap();
                req = req.extension(axum::extract::ConnectInfo(peer));
            }
            router.clone().oneshot(req.body(axum::body::Body::empty()).unwrap())
        });
        for resp in futures_util::future::join_all(asks).await {
            let resp = resp.unwrap();
            let status = resp.status();
            let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            assert_eq!(status, StatusCode::OK, "{label} (batch {batch}): {}", String::from_utf8_lossy(&body));
        }
    }
    let secs = start.elapsed().as_secs_f64();
    println!("{label:<60} {:>9.0} requests/s", (n / 64 * 64) as f64 / secs);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "a measurement, run by hand in release mode"]
async fn how_fast_a_function_runs() {
    let app = pooled_app();
    app.shield.set_config(cms_harness::shield::Config { mode: cms_harness::shield::Mode::Off, ..Default::default() });
    let who = builder();
    ok(&app, &who, "create_collection", json!({ "name": "posts", "title": "Posts", "public_read": true, "fields": [{ "name": "title", "title": "Title", "type": "text" }, { "name": "body", "title": "Body", "type": "text" }], "note": "bench" }));
    for i in 0..100 {
        ok(&app, &who, "create_record", json!({ "collection": "posts", "data": { "title": format!("Post {i}"), "body": "Lorem ipsum dolor sit amet. ".repeat(4) }, "note": "bench" }));
    }
    // A tree of modules: each of twelve imports the next two, and has a few functions of its own.
    let mut files: Vec<(String, String)> = (0..12)
        .map(|i| {
            let below: String = [2 * i + 1, 2 * i + 2].iter().filter(|k| **k < 12).map(|k| format!("import {{ f{k} }} from \"./m{k}.js\";\n")).collect();
            let uses: String = [2 * i + 1, 2 * i + 2].iter().filter(|k| **k < 12).map(|k| format!(" + f{k}(x)")).collect();
            let own: String = (0..20).map(|j| format!("export function g{i}_{j}(x) {{ return x * {j} + {i}; }}\n")).collect();
            (format!("_fn/_tree/m{i}.js"), format!("{below}{own}export function f{i}(x) {{ return g{i}_3(x){uses}; }}\n"))
        })
        .collect();
    // What a module imports is written before it.
    files.reverse();
    let lib: String = (0..300).map(|i| format!("export function tax{i}(amount: number, rate: number = {i}): number {{ return Math.round(amount * rate) / 100; }}\n")).collect();
    for (path, content) in [
        ("_server/server.json", r#"{"run": {"calls": 100000}}"#.to_string()),
        ("_fn/nothing.js", "export default function () {}".to_string()),
        ("_fn/hello.js", "export default function (req) { return { hello: req.query.n || 'world' } }".to_string()),
        ("_fn/_lib.ts", lib),
        ("_fn/price.ts", "import { tax7, tax13 } from \"./_lib.ts\";\nexport default function (req: { query: { n?: string } }) {\n  const amount = Number(req.query.n || 100);\n  return { low: tax7(amount), high: tax13(amount) };\n}".to_string()),
        ("_fn/tree.js", "import { f0 } from \"./_tree/m0.js\";\nexport default function (req) { return f0(Number(req.query.n || 1)) }".to_string()),
        ("_fn/gets.js", "export default function () { const ids = db.query('posts', { limit: 100 }).items.map(p => p.id); let n = 0; for (let i = 0; i < 1000; i++) n += db.get('posts', ids[i % ids.length]) ? 1 : 0; return n }".to_string()),
        ("_fn/updates.js", "export default function (req) { const ids = db.query('posts', { limit: 100 }).items.map(p => p.id); for (let i = 0; i < 200; i++) db.update('posts', ids[i % ids.length], { body: 'u' + req.query.n + i }); return 200 }".to_string()),
        ("_fn/one.js", "export default function (req) { return db.create('posts', { title: 'n ' + req.query.n, body: 'b' }) }".to_string()),
    ] {
        files.push((path.to_string(), content));
    }
    for (path, content) in files {
        ok(&app, &who, "write_site_file", json!({ "path": path, "content": content, "note": "bench" }));
    }
    ok(&app, &who, "publish", json!({ "note": "bench" }));
    println!();
    timed(&app, "a function that does nothing", "/_fn/nothing?n={n}", 6400, false).await;
    timed(&app, "a function, plain script", "/_fn/hello?n={n}", 6400, false).await;
    timed(&app, "a function in TypeScript that imports a module", "/_fn/price?n={n}", 1280, false).await;
    timed(&app, "a function with a tree of 12 imported modules", "/_fn/tree?n={n}", 1280, false).await;
    timed(&app, "1,000 db.get in one run", "/_fn/gets?n={n}", 128, false).await;
    timed(&app, "200 db.update in one run", "/_fn/updates?n={n}", 128, false).await;
    timed(&app, "a function that writes one record, one client", "/_fn/one?n={n}", 1280, false).await;
    timed(&app, "a function that writes one record, 64 clients", "/_fn/one?n={n}", 1280, true).await;
}
