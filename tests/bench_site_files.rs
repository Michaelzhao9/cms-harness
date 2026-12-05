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
    let w = cms_harness::wrap::prepare("", &zip, &Default::default()).unwrap();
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
    let dir = common::scratch::root().join(format!("hc-bench-blobs-{}", rand::random::<u64>()));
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
    let dir = common::scratch::root().join(format!("hc-bench-serve-{}", rand::random::<u64>()));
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
    let dir = common::scratch::root().join(format!("hc-bench-rr-{}", rand::random::<u64>()));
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
    let sizes: Vec<usize> = std::env::var("PAGES").map_or(vec![3_000, 30_000], |v| v.split(',').map(|n| n.parse().unwrap()).collect());
    for n in sizes {
        for as_is in [false, true] {
            publish_figures(n, as_is).await;
        }
    }
}

/// `n` pages of ~7 KB: templates that extend a layout, or (`as_is`) pages that came in as they were.
async fn publish_figures(n: usize, as_is: bool) {
    let app = pooled_app();
    let sys = app.site();
    let who = builder();
    let shape = if as_is { "as they came" } else { "templates" };
    let text = "Text of the page. ".repeat(380);
    let page = |i: usize, h1: &str| match as_is {
        true => format!("<!doctype html><html><head><title>Page {i}</title></head><body><nav><a href=\"/p/1\">1</a><a href=\"/p/2\">2</a></nav><h1>{h1}</h1><p>{text}</p></body></html>"),
        false => format!("{{% extends 'layout.html' %}}{{% block title %}}Page {i}{{% endblock %}}{{% block main %}}<h1>{h1}</h1><p>{text}</p>{{% endblock %}}"),
    };
    {
        let conn = sys.conn();
        let tx = conn.unchecked_transaction().unwrap();
        let put = |path: &str, text: &str| {
            tx.execute("INSERT INTO site_files(path, draft, draft_actor, draft_note) VALUES (?1, ?2, 'builder', 'bench')", [path, &json!(text).to_string()]).unwrap();
        };
        if as_is {
            cms_harness::changes::save_draft(&tx, &who, &cms_harness::changes::Target::Setting(cms_harness::site::AS_IS.into()), &json!({ "": { "routes_itself": false } }), "bench").unwrap();
        } else {
            put("layout.html", "<!doctype html><title>{% block title %}{% endblock %}</title><nav>{% for i in [1, 2, 3, 4, 5] %}<a href=\"/p/{{ i }}\">{{ i }}</a>{% endfor %}</nav>{% block main %}{% endblock %}");
        }
        for i in 0..n {
            put(&format!("p/{i}.html"), &page(i, &format!("Page {i}")));
        }
        tx.commit().unwrap();
    }
    ok(&app, &who, "create_collection", json!({ "name": "news", "title": "News", "read": "public", "note": "bench", "fields": [{ "name": "title", "title": "Title", "type": "text" }] }));
    let say = |what: &str, secs: f64, more: String| println!("{n:>6} pages, {shape:<12} {what:<42} {secs:>7.3} s {more}");
    let t = Instant::now();
    let pending = ok(&app, &who, "list_pending", json!({})).to_string().len();
    say("list_pending, all waiting", t.elapsed().as_secs_f64(), format!("answer {:.2} MB", pending as f64 / 1e6));
    let t = Instant::now();
    changes_publish(&app, &who);
    say("first publish", t.elapsed().as_secs_f64(), String::new());
    let t = Instant::now();
    let files = ok(&app, &who, "list_site_files", json!({})).to_string().len();
    say("list_site_files", t.elapsed().as_secs_f64(), format!("answer {:.2} MB", files as f64 / 1e6));
    ok(&app, &who, "write_site_file", json!({ "path": "p/0.html", "content": page(0, "again"), "note": "bench" }));
    let session = admin_session(&app, "builder").await;
    let t = Instant::now();
    let (status, _, review) = get_with(&app, "/admin/publish", Some(&session.0)).await;
    assert_eq!(status, StatusCode::OK);
    say("/admin/publish, one change waiting", t.elapsed().as_secs_f64(), format!("page {:.2} MB", review.len() as f64 / 1e6));
    let t = Instant::now();
    cms_harness::changes::dry_run_publish(&sys.conn(), &app.ledger().conn(), &who, None).unwrap();
    say("dry run of one change", t.elapsed().as_secs_f64(), String::new());
    let t = Instant::now();
    changes_publish(&app, &who);
    say("publish of one change", t.elapsed().as_secs_f64(), String::new());
    // Each kind of release, drawing only what it moved (`site::Checked`).
    let timed = |what: &str, change: &dyn Fn()| {
        change();
        let t = Instant::now();
        changes_publish(&app, &who);
        say(what, t.elapsed().as_secs_f64(), String::new());
    };
    timed("publish of a new page", &|| { ok(&app, &who, "write_site_file", json!({ "path": "p/new.html", "content": page(0, "new"), "note": "bench" })); });
    timed("publish of a deleted page", &|| { ok(&app, &who, "delete_site_file", json!({ "path": "p/1.html", "note": "bench" })); });
    timed("publish of a record", &|| { ok(&app, &who, "create_record", json!({ "collection": "news", "data": { "title": "one" }, "note": "bench" })); });
    timed("publish of a setting (a surface)", &|| { ok(&app, &who, "set_end", json!({ "name": "club", "title": format!("club {}", Instant::now().elapsed().as_nanos()), "note": "bench" })); });
    // Settings no page's drawing reads: a hand edit (the heading of one page; the publish writes it into that page's
    // file) and a timer.
    let heading = format!("p/2.html#{}", if as_is { 8 } else { 1 });
    let (status, _, body) = post_form(&app, "/admin/canvas/style", Some(&session), &[("src", &heading), ("tag", "h1"), ("prop", "color"), ("value", "#ff0000")]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let t = Instant::now();
    changes_publish(&app, &who);
    say("publish of a hand edit on one page", t.elapsed().as_secs_f64(), String::new());
    ok(&app, &who, "write_site_file", json!({ "path": "_fn/_jobs/tick.js", "content": "export default () => ({});", "note": "bench" }));
    changes_publish(&app, &who);
    timed("publish of a timer", &|| { ok(&app, &who, "set_timer", json!({ "name": "tick", "path": "/_fn/_jobs/tick", "every_minutes": 10, "note": "bench" })); });
    if !as_is {
        timed("publish of the layout every page extends", &|| { ok(&app, &who, "write_site_file", json!({ "path": "layout.html", "content": "<!doctype html><title>{% block title %}{% endblock %}</title><main>{% block main %}{% endblock %}</main>", "note": "bench" })); });
    }
    let t = Instant::now();
    let fragments = cms_harness::site::pulled_in(&sys.read(), cms_harness::site::Mode::Live).unwrap().len();
    say("  reading every page source", t.elapsed().as_secs_f64(), format!("({fragments} pulled in)"));
    let mut problems = vec![];
    let t = Instant::now();
    cms_harness::site::check_live_from(&sys.read(), &mut problems, false).unwrap();
    say("  check_live, every file drawn", t.elapsed().as_secs_f64(), String::new());
    let t = Instant::now();
    cms_harness::site::check_live(&sys.read(), &mut problems).unwrap();
    say("  check_live, nothing moved", t.elapsed().as_secs_f64(), String::new());
    assert!(problems.is_empty(), "{problems:?}");
    // The system's database is in a folder of its own (`pooled_app`): a 100,000-page one is 1.6 GB.
    let db: String = sys.conn().query_row("SELECT file FROM pragma_database_list WHERE name = 'main'", [], |r| r.get(0)).unwrap();
    let _ = std::fs::remove_dir_all(&app.data_dir);
    let _ = std::path::Path::new(&db).parent().map(std::fs::remove_dir_all);
}

/// A system of 200,000 files (small pages), all waiting to go live: what listing it costs in the tools and in the
/// admin.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "a measurement, run by hand in release mode"]
async fn listing_a_system_of_many_files() {
    let n: usize = std::env::var("FILES").map_or(200_000, |v| v.parse().unwrap());
    let app = pooled_app();
    let sys = app.site();
    let who = builder();
    {
        let conn = sys.conn();
        let tx = conn.unchecked_transaction().unwrap();
        for i in 0..n {
            tx.execute("INSERT INTO site_files(path, draft, draft_actor, draft_note) VALUES (?1, ?2, 'builder', 'bench')", [&format!("f/{i:06}.html"), &json!(format!("<!doctype html><title>{i}</title><p>{i}</p>")).to_string()]).unwrap();
        }
        tx.commit().unwrap();
    }
    let say = |what: &str, t: Instant, size: usize| println!("{n} files: {what:<40} {:>7.2} s, {:>7.2} MB", t.elapsed().as_secs_f64(), size as f64 / 1e6);
    let t = Instant::now();
    let size = ok(&app, &who, "list_site_files", json!({})).to_string().len();
    say("list_site_files", t, size);
    let t = Instant::now();
    let size = ok(&app, &who, "list_pending", json!({})).to_string().len();
    say("list_pending", t, size);
    let t = Instant::now();
    cms_harness::changes::dry_run_publish(&sys.conn(), &app.ledger().conn(), &who, None).unwrap();
    say("  dry run of everything waiting", t, 0);
    let (cookie, _) = admin_session(&app, "builder").await;
    for page in ["/admin/publish", "/admin"] {
        let t = Instant::now();
        let (status, _, body) = get_with(&app, page, Some(&cookie)).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        say(page, t, body.len());
    }
    let db: String = sys.conn().query_row("SELECT file FROM pragma_database_list WHERE name = 'main'", [], |r| r.get(0)).unwrap();
    let _ = std::fs::remove_dir_all(&app.data_dir);
    let _ = std::path::Path::new(&db).parent().map(std::fs::remove_dir_all);
}

fn changes_publish(app: &cms_harness::Shared, who: &cms_harness::auth::Actor) {
    cms_harness::changes::publish(&app.site().conn(), &app.ledger().conn(), who, None, "bench").unwrap();
}

/// How long a write of the system waits while a wrap is under way, and what the wrap's check costs: on a home page
/// whose menu holds 140,000 links (4 MB), or on the zip at `$BIG_ZIP` (a large preset export). The zip comes in in
/// parts, as a large one does; a write is tried every 20 ms while the wrap runs.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "a measurement, run by hand in release mode"]
async fn how_long_a_write_waits_behind_a_wrap() {
    let app = pooled_app();
    open_floor(&app);
    let (what, zip) = match std::env::var("BIG_ZIP") {
        Ok(p) => (p.clone(), std::fs::read(p).unwrap()),
        Err(_) => {
            let links: String = (0..140_000).map(|i| format!("<a href=\"p{i}.html\">w{i}</a>")).collect();
            let page = format!("<!DOCTYPE html><html><head><title>m</title></head><body><div class=\"menu\">{links}</div></body></html>");
            ("a menu of 140,000 links".to_string(), zip_of(&[("index.html".into(), page.into_bytes())]))
        }
    };
    let sys = app.site();
    let who = builder();
    let id = cms_harness::blobs::start(&sys, &who.name, zip.len() as u64, "site.zip").unwrap();
    let mut at = 0;
    for part in zip.chunks(cms_harness::blobs::PART as usize) {
        match cms_harness::blobs::append(sys.clone(), who.name.clone(), id.clone(), at, axum::body::Body::from(part.to_vec())).await {
            cms_harness::blobs::Appended::Done(n) => at = n,
            _ => panic!("a part was refused"),
        }
    }
    drop(zip);
    sys.conn().execute_batch("CREATE TABLE bench_pulse (n INTEGER)").unwrap();
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let pulse = {
        let (sys, done) = (sys.clone(), done.clone());
        std::thread::spawn(move || {
            let (mut worst, mut n) = (std::time::Duration::ZERO, 0);
            while !done.load(std::sync::atomic::Ordering::SeqCst) {
                let t = Instant::now();
                sys.conn().execute("INSERT INTO bench_pulse VALUES (1)", []).unwrap();
                worst = worst.max(t.elapsed());
                n += 1;
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            (worst, n)
        })
    };
    let t = Instant::now();
    let out = {
        let (app, who) = (app.clone(), who.clone());
        tokio::task::spawn_blocking(move || cms_harness::tools::call(&app, &who, "wrap_project", json!({ "upload": id, "note": "bench" }))).await.unwrap().unwrap()
    };
    let wrapped = t.elapsed();
    done.store(true, std::sync::atomic::Ordering::SeqCst);
    let (worst, writes) = pulse.join().unwrap();
    let t = Instant::now();
    let check = cms_harness::wrap::check(&app, &sys, &sys.read(), "").unwrap();
    let alone = t.elapsed();
    println!("{what}: wrap answered {:.2} s | longest a write waited {:.2} s ({writes} writes) | check alone {:.2} s | check in the answer: {}", wrapped.as_secs_f64(), worst.as_secs_f64(), alone.as_secs_f64(), if out["check"]["finished"] == false { "not finished" } else { "finished" });
    assert!(check.is_object() || check.is_array());
    let db: String = sys.conn().query_row("SELECT file FROM pragma_database_list WHERE name = 'main'", [], |r| r.get(0)).unwrap();
    let _ = std::fs::remove_dir_all(&app.data_dir);
    let _ = std::path::Path::new(&db).parent().map(std::fs::remove_dir_all);
}

/// What exporting and taking out a site with one file of 512 MB beside the database holds in memory: the resident
/// size of this process, looked at every 20 ms while each runs.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "a measurement, run by hand in release mode"]
async fn exporting_a_large_file() {
    let app = pooled_app();
    open_floor(&app);
    {
        let film = noise(512 << 20);
        cms_harness::changes::stage_file(&app.site().conn(), &builder(), "film.mp4", cms_harness::site::Put::Bytes(&film), "x").unwrap();
    }
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "content": "<video src=\"/film.mp4\"></video>", "note": "x" }));
    changes_publish(&app, &builder());
    let rss = || -> u64 {
        let out = std::process::Command::new("ps").args(["-o", "rss=", "-p", &std::process::id().to_string()]).output().unwrap();
        String::from_utf8_lossy(&out.stdout).trim().parse::<u64>().unwrap_or(0) << 10
    };
    let watch = |done: std::sync::Arc<std::sync::atomic::AtomicBool>| {
        std::thread::spawn(move || {
            let mut most = 0;
            while !done.load(std::sync::atomic::Ordering::SeqCst) {
                most = most.max(rss());
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            most
        })
    };
    println!("before: {} MB resident", rss() >> 20);
    for take_out in [false, true] {
        let dir = std::env::temp_dir().join(format!("hc-bench-export-{:016x}", rand::random::<u64>()));
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let peak = watch(done.clone());
        let t = Instant::now();
        match take_out {
            true => drop(cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap()),
            false => drop(cms_harness::export::export(&app, &app.site(), &dir).await.unwrap()),
        }
        let took = t.elapsed();
        done.store(true, std::sync::atomic::Ordering::SeqCst);
        println!("{}: {:.2} s, at most {} MB resident while it ran", if take_out { "take-out" } else { "export" }, took.as_secs_f64(), peak.join().unwrap() >> 20);
        let _ = std::fs::remove_dir_all(&dir);
    }
    let db: String = app.site().conn().query_row("SELECT file FROM pragma_database_list WHERE name = 'main'", [], |r| r.get(0)).unwrap();
    let _ = std::fs::remove_dir_all(&app.data_dir);
    let _ = std::path::Path::new(&db).parent().map(std::fs::remove_dir_all);
}
