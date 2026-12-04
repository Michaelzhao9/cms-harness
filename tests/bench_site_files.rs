//! What bringing a whole static site in costs, measured in this process (no network). Not run with the other
//! tests: where the time of wrapping a site goes, what the database grows to, what writing its files beside the
//! database by hash would cost, and what serving a stored picture costs against reading it from disk.
//!
//!   cargo test --release --test bench_site_files -- --ignored --nocapture
mod common;
use axum::http::{header, Request, StatusCode};
use base64::Engine;
use common::*;
use rand::RngCore;
use serde_json::json;
use sha2::Digest;
use std::io::Write;
use std::time::Instant;
use tower::ServiceExt;

fn noise(n: usize) -> Vec<u8> {
    let mut v = vec![0u8; n];
    rand::thread_rng().fill_bytes(&mut v);
    v
}

/// A static export shaped like the real one: 7 KB pages that link to their neighbours and name pictures, ~113 KB
/// JPEGs (incompressible), ~152 KB PNGs.
fn site(pages: usize, jpgs: usize, pngs: usize, jpg_bytes: usize) -> Vec<(String, Vec<u8>)> {
    let mut files = vec![];
    for i in 0..pages {
        let mut html = String::from("<!doctype html><html><head><meta charset=utf-8><title>p</title><link rel=stylesheet href=\"/assets/site.css\"></head><body><nav>");
        for j in 0..20 {
            html.push_str(&format!("<a href=\"/list-{}-1.html\">Section {j}</a> ", (i + j) % pages));
        }
        html.push_str("</nav><main>");
        for j in 0..5 {
            html.push_str(&format!("<img src=\"/assets/img/{}.jpg\" alt=\"\">", (i * 5 + j) % jpgs.max(1)));
        }
        while html.len() < 7000 {
            html.push_str("<p>Lorem ipsum dolor sit amet, consectetur adipiscing elit, sed do eiusmod tempor incididunt.</p>");
        }
        html.push_str("</main></body></html>");
        let name = if i == 0 { "index.html".to_string() } else { format!("list-{i}-1.html") };
        files.push((name, html.into_bytes()));
    }
    // The first page is `index.html`: its neighbours link to `list-0-1.html`, so give that one too.
    files.push(("list-0-1.html".into(), files[0].1.clone()));
    files.push(("assets/site.css".into(), b"body{margin:0}".repeat(2000)));
    for i in 0..jpgs {
        let mut b = vec![0xFF, 0xD8, 0xFF];
        b.extend(noise(jpg_bytes));
        files.push((format!("assets/img/{i}.jpg"), b));
    }
    for i in 0..pngs {
        let mut b = b"\x89PNG\r\n\x1a\n".to_vec();
        b.extend(noise(152 * 1024));
        files.push((format!("assets/png/{i}.png"), b));
    }
    files
}

fn zip_of(files: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, data) in files {
        w.start_file(name.as_str(), opts).unwrap();
        w.write_all(data).unwrap();
    }
    w.finish().unwrap().into_inner()
}

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

#[test]
#[ignore = "a measurement, run by hand in release mode"]
fn where_a_wrap_spends_its_time() {
    // The starter's part: 545 files, about 26 MB.
    let files = site(205, 300, 38, 60 * 1024);
    let total: usize = files.iter().map(|(_, b)| b.len()).sum();
    let zip = zip_of(&files);
    println!("site: {} files, {:.1} MB unpacked, zip {:.1} MB", files.len(), total as f64 / 1048576.0, zip.len() as f64 / 1048576.0);

    let t = Instant::now();
    let b64 = base64::engine::general_purpose::STANDARD.encode(&zip);
    println!("{:<48} {:>9.0} ms", "base64 of the zip (HTTP route)", ms(t));
    let t = Instant::now();
    let w = cms_harness::wrap::prepare("", &zip).unwrap();
    println!("{:<48} {:>9.0} ms  ({} files)", "wrap::prepare (unzip, base64, checks)", ms(t), w.files.len());

    let app = pooled_app();
    let t = Instant::now();
    let out = ok(&app, &builder(), "wrap_project", json!({ "end": "", "zip_base64": b64, "note": "bench" }));
    let whole = ms(t);
    let t = Instant::now();
    let check = ok(&app, &builder(), "check_end", json!({ "end": "" }));
    let check_ms = ms(t);
    println!("{:<48} {:>9.0} ms  (written {})", "wrap_project tool, whole", whole, out["written"]);
    println!("{:<48} {:>9.0} ms  (pages {})", "  of which check_end (again, alone)", check_ms, check["pages"]);
    println!("{:<48} {:>9.0} ms", "  so: decode + prepare + stage + mark", whole - check_ms);
    let t = Instant::now();
    let p = ok(&app, &builder(), "publish", json!({ "note": "bench" }));
    println!("{:<48} {:>9.0} ms  ({} published)", "publish", ms(t), p["published"].as_array().map_or(0, |a| a.len()));
    let sys = app.site();
    let conn = sys.conn();
    let size: i64 = conn.query_row("SELECT page_count * page_size FROM pragma_page_count(), pragma_page_size()", [], |r| r.get(0)).unwrap();
    let versions: i64 = conn.query_row("SELECT coalesce(sum(length(doc)), 0) FROM versions", [], |r| r.get(0)).unwrap();
    println!("database after publish: {:.1} MB, of which versions.doc {:.1} MB", size as f64 / 1048576.0, versions as f64 / 1048576.0);
}

#[test]
#[ignore = "a measurement, run by hand in release mode"]
fn what_storing_on_disk_would_cost() {
    // The new path's floor: every entry read from the zip, hashed and written once to a file named by its hash.
    let files = site(1752, 2546, 348, 113 * 1024);
    let total: usize = files.iter().map(|(_, b)| b.len()).sum();
    let dir = std::env::temp_dir().join(format!("hc-bench-blobs-{}", rand::random::<u64>()));
    std::fs::create_dir_all(&dir).unwrap();
    let zpath = dir.join("in.zip");
    let t = Instant::now();
    std::fs::write(&zpath, zip_of(&files)).unwrap();
    println!("site: {} files, {:.1} MB unpacked; zip written in {:.0} ms", files.len(), total as f64 / 1048576.0, ms(t));
    drop(files);
    let t = Instant::now();
    let mut zip = zip::ZipArchive::new(std::fs::File::open(&zpath).unwrap()).unwrap();
    let blobs = dir.join("blobs");
    std::fs::create_dir_all(&blobs).unwrap();
    let mut buf = Vec::new();
    for i in 0..zip.len() {
        let mut f = zip.by_index(i).unwrap();
        buf.clear();
        std::io::Read::read_to_end(&mut f, &mut buf).unwrap();
        let hash = hex::encode(sha2::Sha256::digest(&buf));
        let tmp = blobs.join(format!(".{hash}.tmp"));
        std::fs::write(&tmp, &buf).unwrap();
        std::fs::rename(&tmp, blobs.join(&hash)).unwrap();
    }
    println!("{:<48} {:>9.0} ms", "unzip from disk + sha256 + write + rename, all", ms(t));
    // Pieces of it, on 100 MB.
    let big = noise(100 << 20);
    let t = Instant::now();
    let h = sha2::Sha256::digest(&big);
    println!("{:<48} {:>9.0} ms  ({})", "sha256 of 100 MB", ms(t), &hex::encode(h)[..8]);
    let t = Instant::now();
    let e = base64::engine::general_purpose::STANDARD.encode(&big);
    println!("{:<48} {:>9.0} ms", "base64 encode of 100 MB", ms(t));
    let t = Instant::now();
    let d = base64::engine::general_purpose::STANDARD.decode(&e).unwrap();
    println!("{:<48} {:>9.0} ms", "base64 decode of 133 MB", ms(t));
    let t = Instant::now();
    let j = serde_json::to_string(&serde_json::Value::String(e)).unwrap();
    println!("{:<48} {:>9.0} ms", "JSON string of the 133 MB base64", ms(t));
    let t = Instant::now();
    let _: String = serde_json::from_str(&j).unwrap();
    println!("{:<48} {:>9.0} ms", "JSON parse of it back", ms(t));
    assert_eq!(d.len(), big.len());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "a measurement, run by hand in release mode"]
async fn what_serving_a_stored_file_costs() {
    let app = pooled_app();
    app.shield.set_config(cms_harness::shield::Config { mode: cms_harness::shield::Mode::Off, ..Default::default() });
    let who = builder();
    let small = noise(113 * 1024);
    let large = noise(4_500_000);
    for (path, bytes) in [("a.jpg", &small), ("b.jpg", &large)] {
        let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
        ok(&app, &who, "write_site_file", json!({ "path": path, "content": b64, "note": "bench" }));
    }
    ok(&app, &who, "publish", json!({ "note": "bench" }));
    // The same bytes stored by reference, as the writer will store them.
    let sys = app.site();
    for (path, bytes) in [("c.jpg", &small), ("d.jpg", &large)] {
        let hash = hex::encode(sha2::Sha256::digest(bytes));
        let at = cms_harness::site::blob_path(&sys.site_files(), &cms_harness::site::BlobHash::parse(&hash).unwrap());
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(&at, bytes).unwrap();
        let reference = json!({ "blob": hash, "size": bytes.len() }).to_string();
        sys.conn().execute("INSERT INTO site_files(path, published) VALUES (?1, ?2)", cms_harness::db::params![path, reference]).unwrap();
    }
    let router = cms_harness::api::router(app.clone());
    for (label, path, n) in [
        ("113 KB jpg (kept after the first)", "/a.jpg", 2000),
        ("4.5 MB jpg (over MAX_ENTRY: never kept)", "/b.jpg", 100),
        ("113 KB jpg by reference (kept after first)", "/c.jpg", 2000),
        ("4.5 MB jpg by reference (never kept)", "/d.jpg", 100),
    ] {
        let t = Instant::now();
        for _ in 0..n {
            let req = Request::get(path).header(header::USER_AGENT, "Mozilla/5.0 Chrome/130.0").body(axum::body::Body::empty()).unwrap();
            let resp = router.clone().oneshot(req).await.unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let _ = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        }
        let per = t.elapsed().as_secs_f64() / n as f64;
        println!("router, one at a time: {label:<44} {:>9.3} ms each  {:>7.0} /s", per * 1000.0, 1.0 / per);
    }
    // The same bytes from a file named by their hash.
    let dir = std::env::temp_dir().join(format!("hc-bench-serve-{}", rand::random::<u64>()));
    std::fs::create_dir_all(&dir).unwrap();
    for (label, bytes, n) in [("113 KB file", &small, 2000), ("4.5 MB file", &large, 100)] {
        let p = dir.join(hex::encode(sha2::Sha256::digest(bytes)));
        std::fs::write(&p, bytes).unwrap();
        let t = Instant::now();
        for _ in 0..n {
            let b = tokio::fs::read(&p).await.unwrap();
            assert_eq!(b.len(), bytes.len());
        }
        let per = t.elapsed().as_secs_f64() / n as f64;
        println!("tokio::fs::read of a hash-named {label:<26} {:>9.3} ms each  {:>7.0} /s", per * 1000.0, 1.0 / per);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "a measurement, run by hand in release mode"]
async fn many_pictures_against_the_page_budget() {
    let app = pooled_app();
    app.shield.set_config(cms_harness::shield::Config { mode: cms_harness::shield::Mode::Off, ..Default::default() });
    let who = builder();
    let n = 1900; // 1,900 x 113 KB = 210 MB against the 64 MB page budget
    let dir = std::env::temp_dir().join(format!("hc-bench-rr-{}", rand::random::<u64>()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut on_disk = vec![];
    for i in 0..n {
        let mut b = vec![0xFF, 0xD8, 0xFF];
        b.extend(noise(113 * 1024));
        let p = dir.join(hex::encode(sha2::Sha256::digest(&b)));
        std::fs::write(&p, &b).unwrap();
        on_disk.push(p);
        ok(&app, &who, "write_site_file", json!({ "path": format!("img/{i}.jpg"), "content": base64::engine::general_purpose::STANDARD.encode(&b), "note": "bench" }));
    }
    ok(&app, &who, "write_site_file", json!({ "path": "index.html", "content": "<!doctype html><p>home</p>", "note": "bench" }));
    ok(&app, &who, "publish", json!({ "note": "bench" }));
    let router = cms_harness::api::router(app.clone());
    let ask = |path: String| {
        let r = router.clone();
        async move {
            let req = Request::get(path).header(header::USER_AGENT, "Mozilla/5.0 Chrome/130.0").body(axum::body::Body::empty()).unwrap();
            let resp = r.oneshot(req).await.unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let hit = resp.headers().get("x-cms-cache").map(|v| v.to_str().unwrap().to_string()).unwrap_or_default();
            let _ = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            hit
        }
    };
    ask("/".into()).await;
    println!("home page before: {}", ask("/".into()).await);
    for round in 0..2 {
        let t = Instant::now();
        for i in 0..n {
            ask(format!("/img/{i}.jpg")).await;
        }
        let per = t.elapsed().as_secs_f64() / n as f64;
        println!("round {round}: {n} distinct 113 KB pictures in turn, router     {:>7.3} ms each", per * 1000.0);
    }
    println!("home page after: {}", ask("/".into()).await);
    for round in 0..2 {
        let t = Instant::now();
        for p in &on_disk {
            let _ = tokio::fs::read(p).await.unwrap();
        }
        let per = t.elapsed().as_secs_f64() / n as f64;
        println!("round {round}: the same bytes, tokio::fs::read (floor)        {:>7.3} ms each", per * 1000.0);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Every publish and every dry run of the review page draws each live page (`site::check_live`), inside the
/// release's transaction: what that costs as a site grows.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "a measurement, run by hand in release mode"]
async fn publishing_a_site_of_many_pages() {
    for n in [1_000usize, 5_000, 20_000, 100_000] {
        let app = pooled_app();
        let sys = app.site();
        let who = builder();
        {
            let conn = sys.conn();
            let tx = conn.unchecked_transaction().unwrap();
            let put = |path: &str, text: &str| {
                tx.execute("INSERT INTO site_files(path, draft, draft_actor, draft_note) VALUES (?1, ?2, 'builder', 'bench')", [path, &json!(text).to_string()]).unwrap();
            };
            put("layout.html", "<!doctype html><title>{% block title %}{% endblock %}</title><nav>{% for i in [1, 2, 3, 4, 5] %}<a href=\"/p/{{ i }}\">{{ i }}</a>{% endfor %}</nav>{% block main %}{% endblock %}");
            for i in 0..n {
                put(&format!("p/{i}.html"), &format!("{{% extends 'layout.html' %}}{{% block title %}}Page {i}{{% endblock %}}{{% block main %}}<h1>Page {i}</h1><p>{}</p>{{% endblock %}}", "Text of the page. ".repeat(380)));
            }
            tx.commit().unwrap();
        }
        let t = Instant::now();
        let pending = ok(&app, &who, "list_pending", json!({})).to_string().len();
        println!("{n:>6} pages: list_pending, all waiting {:>7.2} s, answer {:>6.2} MB", t.elapsed().as_secs_f64(), pending as f64 / 1e6);
        let t = Instant::now();
        changes_publish(&app, &who);
        let first = t.elapsed();
        let t = Instant::now();
        let files = ok(&app, &who, "list_site_files", json!({})).to_string().len();
        println!("{n:>6} pages: list_site_files {:>7.2} s, answer {:>6.2} MB", t.elapsed().as_secs_f64(), files as f64 / 1e6);
        ok(&app, &who, "write_site_file", json!({ "path": "p/0.html", "content": "{% extends 'layout.html' %}{% block main %}<h1>again</h1>{% endblock %}", "note": "bench" }));
        let t = Instant::now();
        cms_harness::changes::dry_run_publish(&sys.conn(), &app.ledger().conn(), &who, None).unwrap();
        let dry = t.elapsed();
        let t = Instant::now();
        changes_publish(&app, &who);
        let one = t.elapsed();
        let t = Instant::now();
        let mut problems = vec![];
        cms_harness::site::check_live(&sys.read(), &mut problems).unwrap();
        let check = t.elapsed();
        assert!(problems.is_empty(), "{problems:?}");
        println!("{n:>6} pages: first publish {:>8.2} s | dry run of one change {:>7.2} s | publish of one change {:>7.2} s | check_live alone {:>7.2} s", first.as_secs_f64(), dry.as_secs_f64(), one.as_secs_f64(), check.as_secs_f64());
        // The system's database is in a folder of its own (`pooled_app`): a 100,000-page one is 1.6 GB.
        let db: String = sys.conn().query_row("SELECT file FROM pragma_database_list WHERE name = 'main'", [], |r| r.get(0)).unwrap();
        let _ = std::fs::remove_dir_all(&app.data_dir);
        let _ = std::path::Path::new(&db).parent().map(std::fs::remove_dir_all);
    }
}

fn changes_publish(app: &cms_harness::Shared, who: &cms_harness::auth::Actor) {
    cms_harness::changes::publish(&app.site().conn(), &app.ledger().conn(), who, None, "bench").unwrap();
}
