//! What recognizing a big wrapped site costs, and what it gives. Not run with the other tests. The site is the
//! generated static export of `tests/fixtures/existing/export`, made beforehand, put straight into the site's rows
//! (pages as text, binaries as references, as a whole-site hand-over leaves them; nothing here reads their bytes,
//! so none are written). Or, with OWN=<n>, n pages that each have a shape of their own: the worst case for
//! grouping, since no two pages are one family.
//!
//!   node tests/fixtures/existing/export/generate.mjs --out <out> --preset large
//!   EXPORT=<out> GOLDEN=<dir> cargo test --release --test bench_recognize -- --ignored --nocapture
//!   OWN=50000 /usr/bin/time -l cargo test --release --test bench_recognize -- --ignored --nocapture
//!
//! With GOLDEN, the lens and everything `read_recognized` gives are written there, to compare one build's
//! results with another's.
mod common;
use cms_harness::db::params;
use cms_harness::recognize;
use common::*;
use serde_json::{json, Value};
use sha2::Digest;
use std::time::Instant;

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

fn files_under(dir: &std::path::Path, root: &std::path::Path, out: &mut Vec<(String, std::path::PathBuf)>) {
    for e in std::fs::read_dir(dir).unwrap().map(Result::unwrap) {
        let p = e.path();
        if p.is_dir() {
            files_under(&p, root, out);
        } else {
            out.push((p.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"), p));
        }
    }
}

/// Everything recognized on the site, unbounded, as the first `read_recognized` wrote it: what it gives part of.
fn read_all(app: &cms_harness::Shared) -> Value {
    let mut all = recognize::read_all(&app.site().read(), "").unwrap();
    all.as_object_mut().unwrap().remove("truncated");
    for p in all["pictures"].as_array_mut().unwrap() {
        p.as_object_mut().unwrap().remove("uses");
    }
    all
}

/// Page `i` of `OWN`: classes that are words, so no two pages share a skeleton.
fn own_shape(i: usize) -> String {
    let word = |mut i: usize| {
        let mut w = String::new();
        loop {
            w.push((b'a' + (i % 26) as u8) as char);
            i /= 26;
            if i == 0 {
                return w;
            }
        }
    };
    let parts: String = (0..12).map(|k| format!("<div class=\"{}-{}\"><p>Part {k} of page {i}.</p></div>", word(i), word(k))).collect();
    format!("<!DOCTYPE html><html><head><title>Page {i}</title></head><body><nav><a href=\"index.html\">Home</a></nav><main>{parts}</main></body></html>")
}

#[test]
#[ignore = "a measurement, run by hand in release mode"]
fn what_recognizing_a_big_export_costs() {
    let mut files: Vec<(String, Option<std::path::PathBuf>)> = vec![];
    if let Some(out) = std::env::var_os("EXPORT") {
        let root = std::path::Path::new(&out).join("site");
        let mut found = vec![];
        files_under(&root, &root, &mut found);
        files.extend(found.into_iter().map(|(p, at)| (p, Some(at))));
    } else if let Some(n) = std::env::var("OWN").ok().and_then(|n| n.parse::<usize>().ok()) {
        files.extend((0..n).map(|i| (format!("page-{i}.html"), None)));
    } else {
        eprintln!("SKIPPED what_recognizing_a_big_export_costs: set EXPORT to a folder generate.mjs wrote, or OWN to a number of pages.");
        return;
    }
    let app = pooled_app();
    let sys = app.site();
    let t = Instant::now();
    let (mut pages, mut bytes) = (0, 0u64);
    {
        let conn = sys.conn();
        conn.execute_batch("BEGIN").unwrap();
        for (i, (path, at)) in files.iter().enumerate() {
            let data = match at {
                Some(at) => std::fs::read(at).unwrap(),
                None => own_shape(i).into_bytes(),
            };
            bytes += data.len() as u64;
            let stored = if cms_harness::site::is_binary(path) {
                json!({ "blob": hex::encode(sha2::Sha256::digest(&data)), "size": data.len() }).to_string()
            } else {
                pages += usize::from(path.ends_with(".html"));
                json!(String::from_utf8(data).unwrap()).to_string()
            };
            conn.execute("INSERT INTO site_files(path, draft, draft_actor, draft_note) VALUES (?1, ?2, 'builder', 'bench')", params![path, stored]).unwrap();
        }
        conn.execute_batch("COMMIT").unwrap();
    }
    println!("site: {} files, {} pages, {:.0} MB; put in rows in {:.0} ms", files.len(), pages, bytes as f64 / 1048576.0, ms(t));

    for round in ["first", "again"] {
        let t = Instant::now();
        let found = recognize::run(&sys.conn(), &builder(), "", "bench").unwrap();
        println!("{:<44} {:>9.0} ms  ({} lists, {} single pages)", format!("recognize ({round})"), ms(t), found["families"].as_array().map_or(0, Vec::len), found["single_pages"]);
    }
    for round in ["first", "again"] {
        let t = Instant::now();
        let seen = ok(&app, &reader(), "read_recognized", json!({ "rows": 5 }));
        println!("{:<44} {:>9.0} ms  ({} bytes)", format!("read_recognized rows 5 ({round})"), ms(t), seen.to_string().len());
    }
    if let Some(golden) = std::env::var_os("GOLDEN") {
        let golden = std::path::Path::new(&golden);
        std::fs::create_dir_all(golden).unwrap();
        let lens = cms_harness::site::file(&sys.conn(), cms_harness::site::Mode::Preview, recognize::LENS).unwrap().unwrap_or_default();
        std::fs::write(golden.join("lens.json"), lens).unwrap();
        std::fs::write(golden.join("read.json"), serde_json::to_string_pretty(&read_all(&app)).unwrap()).unwrap();
        println!("golden written to {}", golden.display());
    }
}
