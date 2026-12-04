//! Recognizing a site that came in as it was, on pages made to hurt it: nested a million deep, five megabytes of
//! tags that close nothing, a menu of 140,000 links, values that share megabytes of their start, an attribute
//! written twice. Each is wrapped through `wrap_project` and read back through `read_recognized`, on a
//! thread with the 2 MiB stack a tool call gets, and must end in time with the process still up. Also: writes of
//! the system do not wait for recognizing, `read_recognized` gives no more than it is asked for, and an admin of
//! one surface drafts nothing outside it. Every site here is made up by the test.

mod common;

use base64::Engine;
use cms_harness::auth::{self, Actor};
use cms_harness::Shared;
use common::*;
use serde_json::{json, Value};
use std::io::Write;
use std::time::Instant;

fn zip_of(entries: &[(String, Vec<u8>)]) -> String {
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, data) in entries {
        w.start_file(name.as_str(), opts).unwrap();
        w.write_all(data).unwrap();
    }
    base64::engine::general_purpose::STANDARD.encode(w.finish().unwrap().into_inner())
}

fn wrap_as(app: &Shared, who: &Actor, end: &str, files: &[(String, String)]) -> Result<Value, String> {
    let entries: Vec<(String, Vec<u8>)> = files.iter().map(|(p, s)| (p.clone(), s.clone().into_bytes())).collect();
    cms_harness::tools::call(app, who, "wrap_project", json!({ "end": end, "zip_base64": zip_of(&entries), "note": "把现成的网站包进来" })).map(|w| recognized(app, end, w))
}

/// `work` on a thread with the stack a tool call has (tokio's blocking threads: 2 MiB).
fn within<T: Send + 'static>(what: &str, work: impl FnOnce() -> T + Send + 'static) -> T {
    let started = Instant::now();
    let out = std::thread::Builder::new().stack_size(2 << 20).spawn(work).unwrap().join().unwrap_or_else(|e| {
        let why = e.downcast_ref::<String>().cloned().or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default();
        panic!("{what}: the work panicked after {:.1} s: {why:?}", started.elapsed().as_secs_f64())
    });
    println!("{what}: {:.1} s", started.elapsed().as_secs_f64());
    out
}

fn page(title: &str, body: &str) -> String {
    format!("<!DOCTYPE html><html><head><title>{title}</title></head><body><nav><a href=\"index.html\">Home</a></nav><main>{body}</main></body></html>")
}

/// Wrapped as the site itself into a new app, then read back: the wrap's answer and the read's. How long
/// recognizing and reading back took is printed, not asserted: a loaded machine is no failure.
fn wrap_and_read(what: &'static str, files: Vec<(String, String)>) -> (Value, Value) {
    within(what, move || {
        let app = app();
        let wrapped = wrap_as(&app, &builder(), "", &files).expect("the wrap goes in");
        let t = Instant::now();
        let read = cms_harness::tools::call(&app, &reader(), "read_recognized", json!({ "rows": 5 })).expect("what was recognized reads back");
        println!("{what}: recognizing {} ms, reading it back {:?}", wrapped["recognized"]["ms"], t.elapsed());
        (wrapped, read)
    })
}

fn deep(open: &str, n: usize) -> String {
    open.repeat(n)
}

#[test]
fn a_page_nested_a_million_deep_is_wrapped_and_read_back() {
    let mut files = vec![("index.html".to_string(), page("Home", &format!("<a href=\"deep-1.html\">{}deep</a>", deep("<b>", 1_000_000))))];
    for i in 1..=3 {
        files.push((format!("deep-{i}.html"), page(&format!("Deep {i}"), &format!("{}Page {i}", deep("<div>", 1_000_000)))));
    }
    let (wrapped, read) = wrap_and_read("a million deep", files);
    assert!(wrapped["recognized"]["error"].is_null(), "{}", wrapped["recognized"]);
    assert!(read["lists"].is_array(), "{read}");
}

/// Five megabytes of tags that close nothing open: `<b>` again and again, then `</i>` again and again.
#[test]
fn tags_that_close_nothing_are_read() {
    let page_of = |i: usize| page(&format!("Odd {i}"), &format!("{}{}", deep("<b>", 830_000), deep("</i>", 625_000)));
    let files = (1..=3).map(|i| (format!("odd-{i}.html"), page_of(i))).collect();
    let (wrapped, _) = wrap_and_read("tags that close nothing", files);
    assert!(wrapped["recognized"]["error"].is_null(), "{}", wrapped["recognized"]);
}

/// A home page whose menu holds 140,000 links (4 MB).
#[test]
fn a_menu_of_many_links_is_read() {
    let links: String = (0..140_000).map(|i| format!("<a href=\"p{i}.html\">w{i}</a>")).collect();
    let files = vec![("index.html".to_string(), format!("<!DOCTYPE html><html><body><div class=\"menu\">{links}</div></body></html>"))];
    let (wrapped, _) = wrap_and_read("a menu of 140,000 links", files);
    assert!(wrapped["recognized"]["error"].is_null(), "{}", wrapped["recognized"]);
}

/// Three pages whose one varying text shares megabytes of its start with the others'.
#[test]
fn values_that_share_megabytes_of_their_start_are_compared() {
    let half = 1_250_000;
    let texts = ["x".repeat(2 * half), format!("{}{}", "x".repeat(half), "y".repeat(half)), format!("{}{}", "x".repeat(half), "z".repeat(half))];
    let files = texts.iter().enumerate().map(|(i, t)| (format!("long-{i}.html"), page(&format!("Long {i}"), &format!("<h1>Long {i}</h1><p class=\"t\">{t}</p>")))).collect();
    let (wrapped, _) = wrap_and_read("values sharing megabytes", files);
    assert!(wrapped["recognized"]["error"].is_null(), "{}", wrapped["recognized"]);
}

/// Three pages whose titles are two megabytes of nothing but marks between words (`- - - …`): the site's name in
/// them is looked for in the last words of each.
#[test]
fn titles_of_megabytes_are_read() {
    let files = (1..=3).map(|i| (format!("marks-{i}.html"), page(&format!("{i}{}", "- ".repeat(1_000_000)), &format!("<h1>Marks {i}</h1>")))).collect();
    let (wrapped, _) = wrap_and_read("titles of megabytes", files);
    assert!(wrapped["recognized"]["error"].is_null(), "{}", wrapped["recognized"]);
}

/// Three pages with three thousand texts each that differ from page to page: three thousand candidate fields.
#[test]
fn thousands_of_varying_texts_on_a_page_are_compared() {
    let files = (1..=3)
        .map(|i| {
            let ps: String = (0..3000).map(|k| format!("<p>Text {k} on page {i}</p>")).collect();
            (format!("many-{i}.html"), page(&format!("Many {i}"), &ps))
        })
        .collect();
    let (wrapped, _) = wrap_and_read("3,000 varying texts", files);
    assert!(wrapped["recognized"]["error"].is_null(), "{}", wrapped["recognized"]);
}

/// Twelve product pages whose picture's `src` is written twice in its tag: read as a browser reads it (the first),
/// a field like any.
#[test]
fn an_attribute_written_twice_is_read_as_a_browser_reads_it() {
    let files: Vec<(String, String)> = (1..=12)
        .map(|i| (format!("item-{i}.html"), page(&format!("Item {i}"), &format!("<h1>Item {i}</h1><img class=\"cover\" src=\"img/a{i}.jpg\" alt=\"x\" src=\"img/a{i}.jpg\"><p class=\"price\">{}</p>", 100 + i))))
        .collect();
    let (wrapped, read) = wrap_and_read("an attribute twice", files);
    let fields = &wrapped["recognized"]["families"][0]["fields"];
    assert!(fields.as_array().is_some_and(|f| f.iter().any(|x| x["kind"] == "picture")), "{wrapped:#}");
    assert_eq!(read["lists"][0]["rows"][0]["values"].as_object().map(|v| v.values().any(|x| x == "img/a1.jpg")), Some(true), "{read:#}");
}

/// Pages in 200 languages, three a language, the first of them a home page of its own with a menu, and three in a
/// language written a megabyte long: recognizing keeps the languages it meets first, `MAX_LANGS` of them (so as
/// many home pages, one a language), and counts a page in any other, or in a language that is no language tag, as
/// written in none.
#[test]
fn a_site_in_hundreds_of_languages_keeps_no_more_than_its_bound() {
    let word = |mut k: usize| {
        let mut w = String::new();
        loop {
            w.push((b'a' + (k % 26) as u8) as char);
            k /= 26;
            if k == 0 {
                return w;
            }
        }
    };
    let mut files = vec![];
    for k in 0..200 {
        let lang = format!("q{}", word(k));
        for (n, name) in ["index", "one", "two"].iter().enumerate() {
            let menu = "<nav class=\"menu\"><a href=\"index.html\">Home</a><a href=\"one.html\">One</a><a href=\"two.html\">Two</a></nav>";
            files.push((format!("{lang}/{name}.html"), format!("<!DOCTYPE html><html lang=\"{lang}\"><head><title>{name} {k}</title></head><body>{menu}<main><h1>{name} {k}</h1><p class=\"text\">Text {k} {n}.</p></main></body></html>")));
        }
    }
    let long = "x".repeat(1 << 20);
    for n in 0..3 {
        files.push((format!("long-{n}.html"), format!("<!DOCTYPE html><html lang=\"{long}\"><head><title>Long {n}</title></head><body><main><h1>Long {n}</h1><p class=\"text\">Text {n}.</p></main></body></html>")));
    }
    let wrapped = wrap_as(&app(), &builder(), "", &files).unwrap();
    let families = wrapped["recognized"]["families"].as_array().unwrap_or_else(|| panic!("{}", wrapped["recognized"]));
    let langs: std::collections::BTreeSet<&str> = families.iter().map(|f| f["lang"].as_str().unwrap_or_default()).collect();
    assert!(langs.len() <= cms_harness::recognize::MAX_LANGS + 1, "{} languages, the first {:?}", langs.len(), langs.iter().take(5).collect::<Vec<_>>());
    assert!(langs.iter().all(|l| l.len() <= 8), "a language tag is a few letters; the longest kept: {:?}", langs.iter().map(|l| l.len()).max());
}

/// Twelve pages that say no language and one of their shape that says English: the English page is no row of the
/// list of pages in no language, since the languages were not over their bound and English was kept apart.
#[test]
fn a_page_in_a_language_kept_apart_is_no_row_of_a_list_in_another() {
    let item = |i: usize| page(&format!("Item {i}"), &format!("<h1>Item {i}</h1><p class=\"price\">{}</p><p class=\"text\">Text {i}.</p>", 100 + i));
    let mut files: Vec<(String, String)> = (1..=12).map(|i| (format!("item-{i}.html"), item(i))).collect();
    files.push(("en-item.html".to_string(), item(13).replace("<html>", "<html lang=\"en\">")));
    let (wrapped, read) = wrap_and_read("one page in English", files);
    assert_eq!(read["lists"][0]["pages"], 12, "{:#}", wrapped["recognized"]);
    assert!(read["other_pages"].as_array().is_some_and(|o| o.iter().any(|p| p == "en-item.html")), "{read:#}");
}

/// Pages that each have a shape of their own: their classes are words, so no two pages share a skeleton.
fn own_shapes(n: usize) -> Vec<(String, String)> {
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
    (0..n)
        .map(|i| {
            let parts: String = (0..12).map(|k| format!("<div class=\"{}-{}\"><p>Part {k}.</p></div>", word(i), word(k))).collect();
            (format!("page-{i}.html"), page(&format!("Page {i}"), &parts))
        })
        .collect()
}

/// While the pages of a wrap are being recognized, the system's other writes go on: the writer is free from the
/// moment recognizing begins until it drafts the lens.
#[test]
fn writes_do_not_wait_for_recognizing() {
    let n = 4000;
    let app = pooled_app();
    let sys = app.site();
    let files = own_shapes(n);
    let a = app.clone();
    let wrapping = std::thread::Builder::new().stack_size(2 << 20).spawn(move || {
        let t = Instant::now();
        let out = wrap_as(&a, &builder(), "", &files).unwrap();
        (out, t.elapsed())
    });
    let wrapping = wrapping.unwrap();
    let going = || !cms_harness::recognize::state(&sys, &sys.read(), "").0.is_null();
    // The writer is taken without waiting while recognizing goes on: it is free then, not held to the end.
    let mut during = false;
    while !during && !wrapping.is_finished() {
        during = going() && sys.conn_until(Some(Instant::now())).is_some() && going();
        std::thread::yield_now();
    }
    let (out, took) = wrapping.join().unwrap();
    println!("the wrap's call took {took:?}; recognizing took {} ms", out["recognized"]["ms"]);
    assert!(during, "the writer was free while recognizing: {}", out["recognized"]);
    assert_eq!(out["recognized"]["pages"], json!(n), "and the wrap's answer has what was recognized: {}", out["recognized"]);
}

/// A surface with a form in every page's header, pages outside any family, a long rich text on each row and one
/// picture every row shows: `rows` bounds each of them, and the whole answer stays under its size.
#[test]
fn read_recognized_gives_no_more_than_it_is_asked_for() {
    let mut files: Vec<(String, String)> = vec![];
    let header = "<form><input name=\"q\"></form>";
    let long: String = (0..4000).map(|k| format!("<p>Paragraph {k} of a long story.</p>")).collect();
    for i in 1..=30 {
        files.push((format!("note-{i}.html"), page(&format!("Note {i}"), &format!("{header}<h1>Note {i}</h1><img class=\"pic\" src=\"img/one.png\"><div class=\"text\"><p>Note {i} begins.</p>{long}</div>"))));
    }
    for i in 1..=40 {
        files.push((format!("single-{i}.html"), format!("<!DOCTYPE html><html><body>{header}<section class=\"s{}\"><p>Alone {i}</p></section></body></html>", "q".repeat(i))));
    }
    let app = app();
    wrap_as(&app, &builder(), "", &files).unwrap();
    let read = ok(&app, &reader(), "read_recognized", json!({ "rows": 3 }));
    let bytes = read.to_string().len();
    println!("read_recognized rows 3: {bytes} bytes");
    for (what, list) in [("lists", &read["lists"]), ("listings", &read["listings"]), ("other_pages", &read["other_pages"]), ("pictures", &read["pictures"]), ("forms", &read["forms"])] {
        assert!(list.as_array().is_some_and(|l| l.len() <= 3), "{what}: {list}");
    }
    for row in read["lists"][0]["rows"].as_array().unwrap() {
        for v in row["values"].as_object().unwrap().values() {
            assert!(v.to_string().len() <= 20_000, "a value of {} bytes", v.to_string().len());
        }
    }
    for p in read["pictures"].as_array().unwrap() {
        assert!(p["used_by"].as_array().is_some_and(|u| u.len() <= 3), "{p}");
    }
    assert!(bytes <= 150_000, "{bytes} bytes");
    assert_eq!(read["truncated"]["other_pages"], json!(40), "a cut list says how long it is: {}", read["truncated"]);
    // The next ones, from where the first answer stopped.
    let next = ok(&app, &reader(), "read_recognized", json!({ "rows": 3, "offset": 3 }));
    assert_eq!((read["other_pages"][0].as_str(), next["other_pages"][0].as_str()), (Some("single-1.html"), Some("single-4.html")), "{}", next["other_pages"]);
}

/// An admin of one surface wraps into it: the lens, which is the whole system's, is not drafted under their name.
#[test]
fn an_admin_of_one_surface_drafts_nothing_outside_it() {
    let app = app();
    ok(&app, &builder(), "set_end", json!({ "name": "shop", "title": "商店", "note": "建" }));
    let shopkeeper = auth::admin_actor("shop@test", "builder", Some(vec!["shop".into()]));
    let files: Vec<(String, String)> = (1..=4).map(|i| (format!("item-{i}.html"), page(&format!("Item {i}"), &format!("<h1>Item {i}</h1><p class=\"price\">{}</p>", 10 + i)))).collect();
    let wrapped = wrap_as(&app, &shopkeeper, "shop", &files).unwrap();
    let lens: Option<String> = app.conn().query_row("SELECT draft_actor FROM site_files WHERE path = '_server/lens.json'", [], |r| r.get(0)).ok();
    assert_eq!(lens, None, "the lens is drafted by no admin of one surface: {}", wrapped["recognized"]);
    assert!(wrapped["recognized"]["not_kept"].is_string(), "the answer says so: {}", wrapped["recognized"]);
    // What was recognized in the site itself is not theirs to read either.
    let other = cms_harness::tools::call(&app, &shopkeeper, "read_recognized", json!({ "end": "" }));
    assert!(other.is_err(), "{other:?}");
}

/// `read_recognized` checks the surface it is given as every tool does.
#[test]
fn read_recognized_refuses_a_surface_that_is_not_there() {
    let app = app();
    let e = err(&app, &reader(), "read_recognized", json!({ "end": "nope" }));
    assert!(e.contains("nope"), "{e}");
}

/// Past the 25,000 or so pages a lens can move one line each: a folder of 26,000 pages is taken out of its family
/// by one line, and the lens stays small. How long it took is printed.
#[test]
fn twenty_six_thousand_pages_are_moved_by_one_line() {
    within("26,000 pages moved by one line", || {
        let app = app();
        let n = 26_000;
        let mut files: Vec<(String, String)> = (0..n).map(|i| (format!("old/note-{i}.html"), page(&format!("Note {i}"), &format!("<h1>Note {i}</h1><p class=\"date\">2020-01-{:02}</p>", 1 + i % 28)))).collect();
        files.push(("index.html".into(), page("Home", "<p>Hello.</p>")));
        let wrapped = wrap_as(&app, &builder(), "", &files).expect("the wrap goes in");
        let held = |found: &Value| found["families"].as_array().unwrap().iter().map(|f| f["pages"].as_u64().unwrap()).max().unwrap_or(0);
        assert_eq!(held(&wrapped["recognized"]), n as u64, "one family of them all: {}", wrapped["recognized"]);
        let lens = |app: &Shared| cms_harness::site::file(&app.conn(), cms_harness::site::Mode::Preview, cms_harness::recognize::LENS).unwrap().unwrap();
        let mut l: Value = serde_json::from_str(&lens(&app)).unwrap();
        l["corrections"]["pages"] = json!({ "old/": "" });
        ok(&app, &builder(), "write_site_file", json!({ "path": cms_harness::recognize::LENS, "content": serde_json::to_string_pretty(&l).unwrap(), "note": "挪页面" }));
        let found = cms_harness::recognize::run(&app.site(), &app.conn(), &builder(), "", "再认一次").unwrap();
        assert_eq!(held(&found), 0, "none of them is in a family now: {found}");
        assert!(found["not_kept"].is_null() && found["lens"].is_string(), "the lens is drafted: {found}");
        let after = lens(&app);
        println!("lens after: {} bytes", after.len());
        assert!(after.len() < 64 << 10, "one line, however many pages: {} bytes", after.len());
    });
}
