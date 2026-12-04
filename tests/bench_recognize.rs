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
//! results with another's. With END=<name>, the site goes into a surface of that name; with ROOT=1, every address a
//! page names is written from the root (`/assets/…`), as build tools write them; with MOVE=<from>=<to>, a folder
//! is renamed in every path and every text (`MOVE=assets/=_astro/`); with GROW=1, every page then gets 30 more
//! elements in its frame and is recognized again, to count the lists that keep their id. With ALL=1 (or GOLDEN or
//! GROW), everything recognized is read once more, unbounded, and its lists printed: that costs more memory than
//! recognizing, so the most memory the process held (`/usr/bin/time -l`) is the figure of a run without it. Each
//! recognizing and reading is printed with the most heap it held above what was held before it.
mod common;
use cms_harness::db::params;
use cms_harness::recognize;
use common::*;
use serde_json::{json, Value};
use sha2::Digest;
use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::Instant;

/// The test's heap, counted: the bytes it holds now, and the most it held since `PEAK` was last set back.
struct Counting;
static NOW: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

fn more(n: usize) {
    let now = NOW.fetch_add(n, Relaxed) + n;
    PEAK.fetch_max(now, Relaxed);
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(l) };
        if !p.is_null() {
            more(l.size());
        }
        p
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc_zeroed(l) };
        if !p.is_null() {
            more(l.size());
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) };
        NOW.fetch_sub(l.size(), Relaxed);
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        let q = unsafe { System.realloc(p, l, new) };
        if !q.is_null() {
            if new >= l.size() {
                more(new - l.size());
            } else {
                NOW.fetch_sub(l.size() - new, Relaxed);
            }
        }
        q
    }
}

#[global_allocator]
static HEAP: Counting = Counting;

/// `f`'s result, and the most heap it held above what was held before it (in MB).
fn peak<T>(f: impl FnOnce() -> T) -> (T, f64) {
    let base = NOW.load(Relaxed);
    PEAK.store(base, Relaxed);
    let out = f();
    (out, PEAK.load(Relaxed).saturating_sub(base) as f64 / 1048576.0)
}

/// `address` on the page at `from` as a path from the site's root, `None` when it leaves the site.
fn rooted(from: &str, address: &str) -> Option<String> {
    if address.is_empty() || address.starts_with(['/', '#', '?']) || address.contains(':') {
        return None;
    }
    let mut parts: Vec<&str> = from.split('/').collect();
    parts.pop();
    for seg in address.split('/') {
        match seg {
            "." => {}
            ".." => {
                parts.pop()?;
            }
            s => parts.push(s),
        }
    }
    Some(format!("/{}", parts.join("/")))
}

/// `html` (the page at `from`) with each `href="…"` and `src="…"` that stays in the site written from the root.
fn from_root(from: &str, html: &str) -> String {
    let mut out = String::with_capacity(html.len() + html.len() / 10);
    let mut rest = html;
    while let Some(at) = ["href=\"", "src=\""].iter().filter_map(|k| rest.find(k).map(|i| i + k.len())).min() {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = rest.find('"').unwrap_or(rest.len());
        out.push_str(&rooted(from, &rest[..end]).unwrap_or_else(|| rest[..end].to_string()));
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

/// The memory the process holds now, as the system counts it (its resident set, read with `ps`), in MB: the
/// database's own caches included, which the heap counts leave out.
fn resident() -> f64 {
    let out = std::process::Command::new("ps").args(["-o", "rss=", "-p", &std::process::id().to_string()]).output();
    out.ok().and_then(|o| String::from_utf8(o.stdout).ok()?.trim().parse::<f64>().ok()).map_or(0.0, |kb| kb / 1024.0)
}

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

/// The machine's load averages over 1, 5 and 15 minutes, as printed beside each figure.
fn load() -> String {
    let out = std::fs::read_to_string("/proc/loadavg").ok().or_else(|| std::process::Command::new("sysctl").args(["-n", "vm.loadavg"]).output().ok().and_then(|o| String::from_utf8(o.stdout).ok()));
    out.map(|l| l.trim().trim_matches(['{', '}']).split_whitespace().take(3).collect::<Vec<_>>().join(" ")).unwrap_or_default()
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
fn read_all(app: &cms_harness::Shared, end: &str) -> Value {
    let mut all = recognize::read_all(&app.site(), &app.site().read(), end).unwrap();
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
    let end = std::env::var("END").unwrap_or_default();
    if !end.is_empty() {
        ok(&app, &builder(), "set_end", json!({ "name": end, "title": end, "note": "bench" }));
    }
    let moved = std::env::var("MOVE").ok().and_then(|m| m.split_once('=').map(|(a, b)| (a.to_string(), b.to_string())));
    let root = std::env::var("ROOT").is_ok_and(|r| r == "1");
    let t = Instant::now();
    let (mut pages, mut bytes) = (0, 0u64);
    {
        let conn = sys.conn();
        conn.execute_batch("BEGIN").unwrap();
        for (i, (path, at)) in files.iter().enumerate() {
            let mut data = match at {
                Some(at) => std::fs::read(at).unwrap(),
                None => own_shape(i).into_bytes(),
            };
            let mut path = path.clone();
            if !cms_harness::site::is_binary(&path) {
                let mut text = String::from_utf8(data).unwrap();
                if root && path.ends_with(".html") {
                    text = from_root(&path, &text);
                }
                if let Some((a, b)) = &moved {
                    text = text.replace(a.as_str(), b);
                }
                data = text.into_bytes();
            }
            if let Some((a, b)) = &moved {
                path = path.replace(a.as_str(), b);
            }
            if !end.is_empty() {
                path = format!("{end}/{path}");
            }
            bytes += data.len() as u64;
            let stored = if cms_harness::site::is_binary(&path) {
                json!({ "blob": hex::encode(sha2::Sha256::digest(&data)), "size": data.len() }).to_string()
            } else {
                pages += usize::from(path.ends_with(".html"));
                json!(String::from_utf8(data).unwrap()).to_string()
            };
            conn.execute("INSERT INTO site_files(path, draft, draft_actor, draft_note) VALUES (?1, ?2, 'builder', 'bench')", params![path, stored]).unwrap();
        }
        conn.execute_batch("COMMIT").unwrap();
    }
    let count = files.len();
    // The list of what was put in is the bench's, not recognizing's: what the process holds from here is the server's.
    drop(files);
    println!("site: {} files, {} pages, {:.0} MB; put in rows in {:.0} ms; process holds {:.0} MB", count, pages, bytes as f64 / 1048576.0, ms(t), resident());

    for round in ["first", "again"] {
        let t = Instant::now();
        let (found, mb) = peak(|| recognize::run(&sys, &sys.conn(), &builder(), &end, "bench").unwrap());
        println!("{:<44} {:>9.0} ms  {:>6.0} MB at most  ({} lists, {} single pages; process holds {:.0} MB)", format!("recognize ({round})"), ms(t), mb, found["families"].as_array().map_or(0, Vec::len), found["single_pages"], resident());
        if round == "first" {
            println!("  found: pictures {}, error {}", found["pictures"], found["error"]);
        }
    }
    let read = |what: &str| {
        let t = Instant::now();
        let (seen, mb) = peak(|| ok(&app, &reader(), "read_recognized", json!({ "rows": 5, "end": end })));
        println!("{:<44} {:>9.0} ms  {:>6.0} MB at most  ({} bytes; process holds {:.0} MB; load {})", format!("read_recognized rows 5 ({what})"), ms(t), mb, seen.to_string().len(), resident(), load());
    };
    read("first");
    read("again");
    // What each read costs after a picture is given new bytes, and after one page is written.
    let first_of = |like: &str| -> String { sys.conn().query_row("SELECT path FROM site_files WHERE path LIKE ?1 AND path NOT LIKE '\\_%' ESCAPE '\\' ORDER BY path LIMIT 1", [like], |r| r.get(0)).unwrap() };
    let picture = first_of("%.jpg");
    cms_harness::changes::stage_bytes(&sys.conn(), &builder(), &picture, b"\xff\xd8\xff\xe0 new bytes", "bench").unwrap();
    read("after a picture's new bytes");
    let page = first_of("%.html");
    let text = cms_harness::site::file(&sys.conn(), cms_harness::site::Mode::Preview, &page).unwrap().unwrap_or_default();
    cms_harness::changes::stage_file(&sys.conn(), &builder(), &page, &text.replacen("</body>", "<!-- edited --></body>", 1), "bench").unwrap();
    read("after one page written");
    read("again after it");
    let lens_text = cms_harness::site::file(&sys.conn(), cms_harness::site::Mode::Preview, recognize::LENS).unwrap().unwrap_or_default();
    let lens: Value = serde_json::from_str(&lens_text).unwrap_or_default();
    println!("lens: {} bytes, {} families", lens_text.len(), lens["families"].as_array().map_or(0, Vec::len));
    // Everything, unbounded, as no tool gives it: only when asked, as it costs more than recognizing (`ALL=1`).
    if !std::env::var("ALL").is_ok_and(|a| a == "1") && std::env::var_os("GOLDEN").is_none() && !std::env::var("GROW").is_ok_and(|g| g == "1") {
        return;
    }
    let all = recognize::read_all(&sys, &sys.conn(), &end).unwrap();
    for l in all["lists"].as_array().into_iter().flatten() {
        let fields: Vec<String> = l["fields"].as_array().into_iter().flatten().map(|f| format!("{}:{}", f["name"].as_str().unwrap_or("-"), f["kind"].as_str().unwrap_or("-"))).collect();
        println!("  list {} ({} pages): {}", l["name"].as_str().unwrap_or("-"), l["pages"], fields.join(", "));
    }
    let pictures = all["pictures"].as_array().cloned().unwrap_or_default();
    let used = pictures.iter().filter(|p| p["on_pages"].as_u64().unwrap_or(0) > 0 || p["stylesheets"].as_array().is_some_and(|s| !s.is_empty())).count();
    let used_by: usize = pictures.iter().map(|p| p["used_by"].as_array().map_or(0, Vec::len)).sum();
    let listing_pages: u64 = all["listings"].as_array().into_iter().flatten().filter_map(|l| l["pages"].as_u64()).sum();
    let elsewhere = all["forms"].as_array().into_iter().flatten().filter(|f| f["elsewhere"] == true).count();
    println!(
        "  pictures {} (used {}, shown by rows {}), listing pages {}, other pages {}, forms {} ({} elsewhere)",
        pictures.len(),
        used,
        used_by,
        listing_pages,
        all["other_pages"].as_array().map_or(0, Vec::len),
        all["forms"].as_array().map_or(0, Vec::len),
        elsewhere
    );
    if std::env::var("GROW").is_ok_and(|g| g == "1") {
        let family_of = |all: &Value| -> HashMap<String, String> {
            let mut of: HashMap<String, String> = all["other_pages"].as_array().into_iter().flatten().filter_map(|p| Some((p.as_str()?.to_string(), String::new()))).collect();
            for l in all["lists"].as_array().into_iter().flatten() {
                for r in l["rows"].as_array().into_iter().flatten() {
                    of.insert(r["page"].as_str().unwrap_or_default().to_string(), l["id"].as_str().unwrap_or_default().to_string());
                }
            }
            of
        };
        let was = family_of(&all);
        let ids: Vec<String> = lens["families"].as_array().into_iter().flatten().filter(|f| f["listing_of"].is_null()).filter_map(|f| f["id"].as_str().map(String::from)).collect();
        let frame: String = (0..30).map(|k| format!("<span class=\"grown-{}{}\"></span>", (b'a' + (k / 26) as u8) as char, (b'a' + (k % 26) as u8) as char)).collect();
        let conn = sys.conn();
        conn.execute_batch("BEGIN").unwrap();
        let paths: Vec<String> = conn.prepare("SELECT path FROM site_files WHERE path LIKE '%.html'").unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
        for p in paths {
            let text = cms_harness::site::file(&conn, cms_harness::site::Mode::Preview, &p).unwrap().unwrap_or_default();
            let Some(at) = text.find("<body").and_then(|i| text[i..].find('>').map(|j| i + j + 1)) else { continue };
            let grown = format!("{}<div class=\"grown\">{frame}</div>{}", &text[..at], &text[at..]);
            conn.execute("UPDATE site_files SET draft = ?2 WHERE path = ?1", params![p, json!(grown).to_string()]).unwrap();
        }
        conn.execute_batch("COMMIT").unwrap();
        drop(conn);
        recognize::run(&sys, &sys.conn(), &builder(), &end, "bench").unwrap();
        let after: Value = serde_json::from_str(&cms_harness::site::file(&sys.conn(), cms_harness::site::Mode::Preview, recognize::LENS).unwrap().unwrap_or_default()).unwrap_or_default();
        let kept = after["families"].as_array().into_iter().flatten().filter(|f| f["id"].as_str().is_some_and(|id| ids.iter().any(|x| x == id))).count();
        println!("after the frame grew by 30 elements: {kept} of {} lists kept their id", ids.len());
        // A page is in the same family when its family before and after are each other's main match.
        let now_all = recognize::read_all(&sys, &sys.conn(), &end).unwrap();
        let now = family_of(&now_all);
        let mut pairs: HashMap<(&str, &str), usize> = HashMap::new();
        for (p, b) in &was {
            *pairs.entry((b.as_str(), now.get(p).map_or("?", String::as_str))).or_default() += 1;
        }
        let best = |of_b: bool, key: &str| pairs.iter().filter(|((b, a), _)| if of_b { *b == key } else { *a == key }).max_by_key(|(k, n)| (**n, std::cmp::Reverse(**k))).map(|(k, _)| *k);
        let same: usize = pairs.iter().filter(|((b, a), _)| best(true, b) == Some((b, a)) && best(false, a) == Some((b, a))).map(|(_, n)| n).sum();
        println!("  pages whose family changed: {} of {}", was.len() - same, was.len());
        for l in now_all["lists"].as_array().into_iter().flatten() {
            println!("  list {} {} ({} pages)", l["id"].as_str().unwrap_or_default(), l["name"].as_str().unwrap_or_default(), l["pages"]);
        }
    }
    if let Some(golden) = std::env::var_os("GOLDEN") {
        let golden = std::path::Path::new(&golden);
        std::fs::create_dir_all(golden).unwrap();
        let lens = cms_harness::site::file(&sys.conn(), cms_harness::site::Mode::Preview, recognize::LENS).unwrap().unwrap_or_default();
        std::fs::write(golden.join("lens.json"), lens).unwrap();
        std::fs::write(golden.join("read.json"), serde_json::to_string_pretty(&read_all(&app, &end)).unwrap()).unwrap();
        println!("golden written to {}", golden.display());
    }
}
