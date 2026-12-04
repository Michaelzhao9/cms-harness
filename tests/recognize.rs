//! Recognizing a site that came in as it was: its families of pages and their fields, its pictures and its forms,
//! found by plain code right after the wrap and kept as rules in the drafted `_server/lens.json`. Every site here
//! is made up by the test.

mod common;

use base64::Engine;
use cms_harness::recognize::{self, LENS};
use cms_harness::Shared;
use common::*;
use serde_json::{json, Value};
use std::io::Write;

fn zip_of(entries: &[(String, Vec<u8>)]) -> String {
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, data) in entries {
        w.start_file(name.as_str(), opts).unwrap();
        w.write_all(data).unwrap();
    }
    base64::engine::general_purpose::STANDARD.encode(w.finish().unwrap().into_inner())
}

fn wrap(app: &Shared, files: &[(String, Vec<u8>)], replace: bool) -> Value {
    recognized(app, "", ok(app, &builder(), "wrap_project", json!({ "end": "", "zip_base64": zip_of(files), "replace": replace, "note": "把现成的网站包进来" })))
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n....";

fn layout(title: &str, here: &str, body: &str) -> String {
    let nav: String = [("index.html", "Home"), ("products.html", "Products"), ("news.html", "News"), ("about.html", "About"), ("contact.html", "Contact")]
        .iter()
        .map(|(href, words)| format!("<a{} href=\"{href}\">{words}</a>", if *href == here { " class=\"on\"" } else { "" }))
        .collect();
    format!(
        "<!DOCTYPE html>\n<html>\n<head>\n<meta charset=\"utf-8\">\n<title>{title} - Example Works</title>\n<link rel=\"stylesheet\" href=\"css/site.css\">\n</head>\n<body>\n<header><nav class=\"top\">{nav}</nav></header>\n<main>\n{body}\n</main>\n<footer><p>Example Works, 1 Sample Road</p></footer>\n</body>\n</html>\n"
    )
}

fn item(i: usize) -> String {
    item_with(i, "")
}

/// A product page, with `extra` written in after its heading.
fn item_with(i: usize, extra: &str) -> String {
    let finish = ["Oak", "Maple", "Ash"][i % 3];
    let more = if i.is_multiple_of(2) { String::new() } else { format!("<p>More about it.</p><img src=\"img/d{i}.jpg\">") };
    let body = format!(
        "<h1>Widget {i}</h1>{extra}\n<img class=\"cover\" src=\"img/w{i}.jpg\" alt=\"Widget {i}\">\n<table class=\"spec\"><tr><td>Model:</td><td>W-{i}0</td></tr><tr><td>Finish:</td><td>{finish}</td></tr><tr><td>Weight:</td><td>{}</td></tr></table>\n<p class=\"lead\">About it:</p>\n<div class=\"body\"><p>Widget {i} is made by hand.</p>{more}</div>",
        100 + i
    );
    layout(&format!("Widget {i}"), "products.html", &body)
}

/// A small made-up site: a home page, a list of 12 products and their pages, a list of 6 news pages and those, an
/// about page and a contact page with a form, a stylesheet and the pictures they name (and one nothing names).
fn site() -> Vec<(String, Vec<u8>)> {
    let mut out: Vec<(String, String)> = vec![];
    out.push(("index.html".into(), layout("Home", "index.html", "<img class=\"hero\" src=\"img/hero.jpg\"><p>Welcome to the works.</p>")));
    let cards: String = (1..=12).map(|i| format!("<li class=\"card\"><a href=\"item-{i}.html\"><img src=\"img/w{i}.jpg\"><h3>Widget {i}</h3></a></li>")).collect();
    out.push(("products.html".into(), layout("Products", "products.html", &format!("<h1>Products</h1><ul class=\"cards\">{cards}</ul>"))));
    for i in 1..=12 {
        out.push((format!("item-{i}.html"), item(i)));
    }
    let list: String = (1..=6).map(|i| format!("<li><a href=\"news-{i}.html\">Note {i}</a></li>")).collect();
    out.push(("news.html".into(), layout("News", "news.html", &format!("<h1>News</h1><ul class=\"notes\">{list}</ul>"))));
    for i in 1..=6 {
        let body = format!("<h1>Note {i}</h1><p class=\"date\">2025-0{i}-1{i}</p><div class=\"text\"><p>Something happened, number {i}.</p></div>");
        out.push((format!("news-{i}.html"), layout(&format!("Note {i}"), "news.html", &body)));
    }
    out.push(("about.html".into(), layout("About", "about.html", "<h1>About</h1><section class=\"story\"><h2>Story</h2><p>We make things.</p></section>")));
    let form = "<h1>Contact</h1><form action=\"/contact.php\" method=\"post\"><label>Name <input name=\"name\"></label><label>Email <input type=\"email\" name=\"email\"></label><textarea name=\"message\"></textarea><button type=\"submit\">Send</button></form>";
    out.push(("contact.html".into(), layout("Contact", "contact.html", form)));
    out.push(("css/site.css".into(), "body { background: url(\"../img/bg.png\") repeat; }\n".into()));
    let mut files: Vec<(String, Vec<u8>)> = out.into_iter().map(|(p, s)| (p, s.into_bytes())).collect();
    let pictures = ["hero.jpg", "bg.png", "unused.png"].map(String::from).into_iter().chain((1..=12).map(|i| format!("w{i}.jpg"))).chain((1..=12).step_by(2).map(|i| format!("d{i}.jpg")));
    files.extend(pictures.map(|p| (format!("img/{p}"), PNG.to_vec())));
    files
}

/// Every site file as stored, but the lens: path, live copy, draft, pending deletion.
fn rows(app: &Shared) -> Vec<(String, Option<String>, Option<String>, bool)> {
    let conn = app.conn();
    let mut s = conn.prepare("SELECT path, published, draft, draft_deleted FROM site_files WHERE path <> ?1 ORDER BY path").unwrap();
    s.query_map([LENS], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).unwrap().map(Result::unwrap).collect()
}

/// The lens as the drafts have it, as written.
fn lens_text(app: &Shared) -> String {
    cms_harness::site::file(&app.conn(), cms_harness::site::Mode::Preview, LENS).unwrap().expect("a lens")
}

fn lens(app: &Shared) -> Value {
    serde_json::from_str(&lens_text(app)).unwrap()
}

fn family<'a>(lens: &'a Value, name: &str) -> &'a Value {
    lens["families"].as_array().unwrap().iter().find(|f| f["name"] == name).unwrap_or_else(|| panic!("no {name}: {lens:#}"))
}

fn field<'a>(family: &'a Value, name: &str) -> &'a Value {
    family["fields"].as_array().unwrap().iter().find(|f| f["name"] == name).unwrap_or_else(|| panic!("no {name}: {family:#}"))
}

fn rerun(app: &Shared) -> Value {
    recognize::run(&app.site(), &app.conn(), &builder(), "", "再认一次").unwrap()
}

/// A person renames the products and their model field, and says the contact page is a page of its own.
fn correct(app: &Shared) {
    let mut l = lens(app);
    let products = family(&l, "Products");
    let (id, model) = (products["id"].as_str().unwrap().to_string(), field(products, "Model")["id"].as_str().unwrap().to_string());
    l["corrections"]["families"][&id] = json!({ "name": "Goods", "fields": { model: { "name": "Code" } } });
    l["corrections"]["pages"]["contact.html"] = json!("");
    ok(app, &builder(), "write_site_file", json!({ "path": LENS, "content": serde_json::to_string_pretty(&l).unwrap(), "note": "改名字" }));
}

#[test]
fn what_came_in_is_recognized_by_itself() {
    let app = app();
    let out = wrap(&app, &site(), false);
    let found = &out["recognized"];
    let fams = found["families"].as_array().unwrap_or_else(|| panic!("{out:#}"));
    let by = |name: &str| fams.iter().find(|f| f["name"] == name).unwrap_or_else(|| panic!("no {name}: {found:#}"));
    assert_eq!(by("Products")["pages"], 12, "named by the navigation link whose section holds them: {found:#}");
    assert_eq!(by("News")["pages"], 6, "{found:#}");
    assert_eq!(by("Pages")["pages"], 2, "about and contact, the pages of their own the navigation links to: {found:#}");
    assert_eq!(fams.len(), 3, "{found:#}");
    assert_eq!(found["single_pages"], 3, "home and both list pages: {found:#}");
    let names: Vec<&str> = by("Products")["fields"].as_array().unwrap().iter().filter(|f| f["named"] == true).filter_map(|f| f["name"].as_str()).collect();
    assert_eq!(names, ["Model", "Finish", "Weight", "About it"], "{found:#}");
    let kinds: Vec<&str> = by("Products")["fields"].as_array().unwrap().iter().map(|f| f["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["text", "picture", "text", "text", "number", "rich_text"], "the name (title, heading, picture's words) is one field; a finish has no page of its own, so it is no choice: {found:#}");
    assert!(by("News")["fields"].as_array().unwrap().iter().any(|f| f["kind"] == "date"), "{found:#}");
    assert_eq!(found["pictures"], json!({ "files": 21, "used": 20, "unused": 1 }), "pages, the stylesheet and lists name all but one: {found:#}");
    assert_eq!(
        found["forms"],
        json!([{ "action": "POST /contact.php", "to": "/contact.php", "method": "POST", "pages": 1, "elsewhere": false, "name": "Contact", "stores_into": "Contact", "table": "inbox_contact",
            "fields": [{ "name": "name", "type": "text", "label": "Name" }, { "name": "email", "type": "email", "label": "Email" }, { "name": "message", "type": "textarea" }] }])
    );
    assert_eq!(found["lens"], LENS);
    let l = lens(&app);
    assert_eq!(l["corrections"], json!({ "families": {}, "pages": {} }));
    assert!(family(&l, "Products")["fields"].as_array().unwrap().iter().all(|f| f["places"].as_array().unwrap().iter().all(|p| p.as_str().unwrap().starts_with("/html[1]/"))), "places are paths, not offsets");

    // A site of pages with nothing in common drafts no lens.
    let other = common::app();
    let out = wrap(&other, &[("index.html".into(), b"<h1>hi</h1>".to_vec()), ("a.html".into(), b"<p>a</p>".to_vec())], false);
    assert_eq!(out["recognized"]["families"], json!([]), "{out}");
    assert!(out["recognized"]["lens"].is_null(), "{out}");
    assert!(cms_harness::site::file(&other.conn(), cms_harness::site::Mode::Preview, LENS).unwrap().is_none());
}

/// What was recognized, read back through `read_recognized` as the assistant reads it (REST and MCP call the same
/// tool): each list's rows and their values, the pictures with the rows that show them, the forms, the pages of no
/// list. `rows` and `offset` page through them, `list` through one list's rows; a person's correction shows once
/// recognized again.
#[test]
fn what_was_recognized_reads_back_through_the_tool() {
    let app = app();
    wrap(&app, &site(), false);
    let read = |args: Value| ok(&app, &reader(), "read_recognized", args);
    let first = read(json!({ "rows": 2 }));
    let products = first["lists"].as_array().unwrap().iter().find(|l| l["name"] == "Products").unwrap_or_else(|| panic!("{first:#}")).clone();
    let id = products["id"].as_str().unwrap().to_string();
    let field_id = |pick: &dyn Fn(&Value) -> bool| products["fields"].as_array().unwrap().iter().find(|f| pick(f)).unwrap_or_else(|| panic!("{products:#}"))["id"].as_str().unwrap().to_string();
    let (model, cover) = (field_id(&|f| f["name"] == "Model"), field_id(&|f| f["kind"] == "picture"));
    let rows = products["rows"].as_array().unwrap();
    assert_eq!(rows.iter().map(|r| r["page"].as_str().unwrap()).collect::<Vec<_>>(), ["item-1.html", "item-2.html"], "in the order a person counts");
    assert_eq!((&rows[0]["values"][&model], &rows[0]["values"][&cover]), (&json!("W-10"), &json!("img/w1.jpg")), "{products:#}");
    assert_eq!(first["truncated"][format!("{id}.rows")], 12, "{}", first["truncated"]);
    assert_eq!((first["other_pages"].as_array().unwrap().len(), &first["truncated"]["other_pages"]), (2, &json!(3)), "{first:#}");
    assert_eq!(first["forms"][0]["action"], "POST /contact.php");
    assert_eq!(first["picture_count"], 21);

    // One list, read on from where it stopped.
    let next = read(json!({ "rows": 2, "list": id, "offset": 10 }));
    let pages: Vec<&str> = next["lists"][0]["rows"].as_array().unwrap().iter().map(|r| r["page"].as_str().unwrap()).collect();
    assert_eq!(pages, ["item-11.html", "item-12.html"]);
    assert!(err(&app, &reader(), "read_recognized", json!({ "list": "nope" })).contains("nope"));

    // Every picture, with the rows that show it and the pages and stylesheets that name it.
    let all = read(json!({ "rows": 200 }));
    let picture = |path: &str| all["pictures"].as_array().unwrap().iter().find(|p| p["path"] == path).cloned().unwrap_or_else(|| panic!("no {path}: {all:#}"));
    let w1 = picture("img/w1.jpg");
    assert_eq!(w1["used_by"], json!([{ "list": id, "page": "item-1.html", "field": cover }]), "{w1:#}");
    assert_eq!(w1["pages"], json!(["item-1.html", "products.html"]));
    assert_eq!(picture("img/bg.png")["stylesheets"], json!(["css/site.css"]));
    assert_eq!(picture("img/unused.png")["on_pages"], 0);

    // A person's word shows once the site is recognized again.
    correct(&app);
    rerun(&app);
    let after = read(json!({ "rows": 1 }));
    let goods = after["lists"].as_array().unwrap().iter().find(|l| l["id"] == id.as_str()).unwrap_or_else(|| panic!("{after:#}"));
    assert_eq!(goods["name"], "Goods");
    assert!(goods["fields"].as_array().unwrap().iter().any(|f| f["id"] == model.as_str() && f["name"] == "Code"), "{goods:#}");
}

/// What was recognized is not worked out again to be read: a read after recognizing reads the pages for the print
/// and those of the rows it gives, and no other; a picture given new bytes or a publish leaves nothing to work out
/// again; and every way the drafts change what was seen is seen at the next read: a page written, deleted, its
/// deletion discarded, a version restored, a release undone, a new surface. (The print reads every page until the
/// counter of what the drafts change is in; then a read reads the pages of its rows alone.)
#[test]
fn what_was_recognized_is_read_without_reading_the_site_again_until_it_changes() {
    let app = app();
    wrap(&app, &site(), false);
    // What a read gives, and how many pages it read for it.
    let read = |args: Value| {
        let before = recognize::pages_read();
        let out = ok(&app, &reader(), "read_recognized", args);
        let pages = recognize::pages_read() - before;
        (out, pages)
    };
    let print = site().iter().filter(|(p, _)| p.ends_with(".html")).count() as u64;
    let given = |out: &Value| print + out["lists"].as_array().unwrap().iter().map(|l| l["rows"].as_array().map_or(0, Vec::len) as u64).sum::<u64>();
    let (first, pages) = read(json!({ "rows": 2 }));
    assert_eq!(pages, given(&first), "the first read after recognizing reads the pages of the print and its rows, no more");
    let (again, pages) = read(json!({ "rows": 2 }));
    assert_eq!((pages, &again), (given(&again), &first));

    // New bytes for a picture, at its path: nothing seen changes.
    cms_harness::changes::stage_bytes(&app.conn(), &builder(), "img/w1.jpg", b"\x89PNG\r\n\x1a\nnew", "换图").unwrap();
    let (after, pages) = read(json!({ "rows": 2 }));
    assert_eq!((pages, &after["lists"]), (given(&after), &first["lists"]), "a picture's bytes are not what was seen");

    // A publish leaves the drafts as they were: nothing seen changes.
    ok(&app, &builder(), "publish", json!({ "note": "发" }));
    let (after, pages) = read(json!({ "rows": 2 }));
    assert_eq!((pages, &after["lists"]), (given(&after), &first["lists"]), "published as it was");

    // Each change is seen at the next read: the products' count, and what the first product is called.
    let products = first["lists"].as_array().unwrap().iter().find(|l| l["name"] == "Products").unwrap()["id"].as_str().unwrap().to_string();
    let title_field = first["lists"].as_array().unwrap().iter().find(|l| l["id"] == products.as_str()).unwrap()["fields"].as_array().unwrap().iter().find(|f| f["role"] == "title").unwrap_or_else(|| panic!("{first:#}"))["id"].as_str().unwrap().to_string();
    let seen = |what: &str| {
        let out = ok(&app, &reader(), "read_recognized", json!({ "list": products, "rows": 50 }));
        let list = &out["lists"][0];
        let one = list["rows"].as_array().unwrap().iter().find(|r| r["page"] == "item-1.html").map(|r| r["values"][&title_field].clone());
        (list["pages"].as_u64().unwrap(), one.unwrap_or(Value::Null), what.to_string())
    };
    let title = |t: &str| item(1).replace("Widget 1", t);
    assert_eq!(seen("as wrapped"), (12, json!("Widget 1"), "as wrapped".into()));
    ok(&app, &builder(), "delete_site_file", json!({ "path": "item-1.html", "note": "删" }));
    assert_eq!(seen("deleted").0, 11);
    ok(&app, &builder(), "discard_draft", json!({ "target": "file:item-1.html" }));
    assert_eq!(seen("deletion discarded"), (12, json!("Widget 1"), "deletion discarded".into()));
    ok(&app, &builder(), "write_site_file", json!({ "path": "item-1.html", "content": title("Gadget One"), "note": "改" }));
    assert_eq!(seen("written"), (12, json!("Gadget One"), "written".into()));
    let one = ok(&app, &builder(), "publish", json!({ "note": "再发" }))["release_id"].as_i64().unwrap();
    assert_eq!(seen("published"), (12, json!("Gadget One"), "published".into()));
    ok(&app, &builder(), "write_site_file", json!({ "path": "item-1.html", "content": title("Gadget Two"), "note": "再改" }));
    let two = ok(&app, &builder(), "publish", json!({ "note": "又发" }))["release_id"].as_i64().unwrap();
    assert_eq!(seen("published again"), (12, json!("Gadget Two"), "published again".into()));
    let versions = ok(&app, &reader(), "list_versions", json!({ "target": "file:item-1.html" }));
    let first_version = versions.as_array().unwrap().iter().find(|v| v["release_id"] == one).unwrap_or_else(|| panic!("{versions:#}"))["id"].clone();
    ok(&app, &builder(), "restore_version", json!({ "target": "file:item-1.html", "version_id": first_version, "note": "恢复" }));
    assert_eq!(seen("version restored"), (12, json!("Gadget One"), "version restored".into()));
    ok(&app, &builder(), "discard_draft", json!({ "target": "file:item-1.html" }));
    assert_eq!(seen("restore discarded"), (12, json!("Gadget Two"), "restore discarded".into()));
    ok(&app, &builder(), "undo_release", json!({ "release_id": two, "note": "撤" }));
    assert_eq!(seen("release undone"), (12, json!("Gadget One"), "release undone".into()));
    // Pages in a folder a new surface takes are its, no longer the site's.
    let pictures = |out: &Value| out["picture_count"].as_u64().unwrap();
    let before = pictures(&read(json!({ "rows": 0 })).0);
    ok(&app, &builder(), "set_end", json!({ "name": "img", "title": "图", "note": "新端" }));
    assert!(pictures(&read(json!({ "rows": 0 })).0) < before, "the pictures in img/ are the new surface's");
}

/// What the last recognizing found is kept in the database: a server started again on it (here: another data
/// folder on the same database, as after a restore) shows it on the fit page and in `read_recognized`.
#[tokio::test]
async fn what_the_last_recognizing_found_is_there_after_a_restart() {
    let db = temp_dir().join("harness.db");
    let open = |dir: &std::path::Path| cms_harness::App::new(ledger_in(dir), cms_harness::store::setup(cms_harness::db::Connection::open(&db).unwrap()).unwrap(), dir.to_path_buf(), "http://127.0.0.1:4200".into(), "测试站".into());
    let first = open(&temp_dir());
    let wrapped = wrap(&first, &site(), false);
    assert_eq!(wrapped["recognized"]["lens"], LENS, "{}", wrapped["recognized"]);
    let again = open(&temp_dir());
    let seen = ok(&again, &reader(), "read_recognized", json!({ "rows": 0 }));
    assert_eq!((&seen["recognizing"], &seen["last_run"]["lens"], &seen["last_run"]["pages"]), (&Value::Null, &json!(LENS), &wrapped["recognized"]["pages"]), "{}", seen["last_run"]);
    let s = admin_session(&again, "builder").await;
    let (_, _, page) = get_with(&again, "/admin/env/fit?end=", Some(&s.0)).await;
    assert!(page.contains("认出来的规则记在") && page.contains("Products"), "{page}");

    // A server that stopped while recognizing: begun and never ended, said as such.
    again.conn().execute("UPDATE recognize_runs SET outcome = '{\"begun\":true}'", []).unwrap();
    let seen = ok(&again, &reader(), "read_recognized", json!({ "rows": 0 }));
    assert!(seen["last_error"].as_str().is_some_and(|e| e.contains("服务器中途停了")), "{seen:#}");
    let (_, _, page) = get_with(&again, "/admin/env/fit?end=", Some(&s.0)).await;
    assert!(page.contains("服务器中途停了"), "{page}");
}

#[test]
fn recognizing_changes_no_byte_of_the_site() {
    let app = app();
    let files = site();
    wrap(&app, &files, false);
    // Every file is stored as it came, the lens beside them.
    let conn = app.conn();
    for (path, bytes) in &files {
        let stored = cms_harness::site::file(&conn, cms_harness::site::Mode::Preview, path).unwrap().unwrap();
        let stored = if cms_harness::site::is_binary(path) { cms_harness::site::decode_binary(&stored).unwrap() } else { stored.into_bytes() };
        assert_eq!(&stored, bytes, "{path}");
    }
    drop(conn);
    let before = rows(&app);
    let more: Vec<&str> = before.iter().map(|r| r.0.as_str()).filter(|p| !files.iter().any(|f| f.0 == *p)).collect();
    assert_eq!(more, ["_server/_fn/inbox_contact.js", "_server/forms.json", "_server/interface.md", "_server/migrations/001-inbox-senders.sql", "_server/migrations/002-inbox-contact.sql", "_server/routes.json"], "the contact form's back end, drafted");
    rerun(&app);
    correct(&app);
    rerun(&app);
    assert_eq!(rows(&app), before, "recognizing again, corrected, wrote nothing but the lens, and drafted no back end twice");
}

#[test]
fn the_lens_keeps_rules_so_an_edited_page_still_resolves_and_a_correction_still_applies() {
    let app = app();
    wrap(&app, &site(), false);
    correct(&app);
    rerun(&app);
    let l = lens(&app);
    let goods = family(&l, "Goods");
    assert_eq!(goods["named_by"], "person");
    let code = field(goods, "Code")["id"].as_str().unwrap().to_string();

    // Tags are added above the heading and above the table: no place moves.
    for (find, replace) in [("<h1>Widget 3</h1>", "<div class=\"badge\"><span>New</span></div><p>Just in.</p><h1>Widget 3</h1>"), ("<table class=\"spec\">", "<ul class=\"tags\"><li>new</li><li>oak</li></ul><table class=\"spec\">")] {
        ok(&app, &builder(), "edit_site_file", json!({ "path": "item-3.html", "find": find, "replace": replace, "note": "加标签" }));
    }
    let html = cms_harness::site::file(&app.conn(), cms_harness::site::Mode::Preview, "item-3.html").unwrap().unwrap();
    let fam = recognize::family_of(&l, "", "item-3.html", &html).expect("still one of its family");
    assert_eq!(fam["id"], goods["id"]);
    let found = recognize::fields_in(fam, &html);
    for f in fam["fields"].as_array().unwrap() {
        assert!(found.iter().any(|(id, ..)| f["id"] == id.as_str()), "{} resolves: {found:?}", f["id"]);
    }
    let value = |place: &str| found.iter().find(|(_, p, ..)| p == place).map(|(_, _, v, r)| (v.clone(), html[r.0..r.1].to_string())).unwrap();
    assert_eq!(value(&code), ("W-30".to_string(), "W-30".to_string()), "worked out from the page as it is now");
    assert_eq!(value("/html[1]/body[1]/main[1]/h1[1]/#1").1, "Widget 3");
    assert_eq!(value("/html[1]/body[1]/main[1]/img.cover[1]@src").1, "img/w3.jpg");
    assert!(value("/html[1]/body[1]/main[1]/div.body[1]").1.starts_with("<p>Widget 3 is made by hand.</p>"));

    // Recognized again after the edit: the same family, the same fields, the correction where it was.
    rerun(&app);
    let after = lens(&app);
    let goods = family(&after, "Goods");
    assert_eq!(goods["id"], family(&l, "Goods")["id"]);
    assert_eq!(field(goods, "Code")["id"], code);
    assert_eq!(after["corrections"], l["corrections"]);
    assert!(!after.to_string().contains("badge") && !after.to_string().contains("tags"), "what one page added is not a field");
}

#[test]
fn recognizing_twice_or_wrapping_again_gives_the_same_lens_and_keeps_every_correction() {
    let app = app();
    let files = site();
    wrap(&app, &files, false);
    let first = lens_text(&app);
    rerun(&app);
    assert_eq!(lens_text(&app), first);

    correct(&app);
    rerun(&app);
    let corrected = lens_text(&app);
    assert!(corrected.contains("\"Goods\"") && corrected.contains("\"Code\""));
    assert!(!family(&lens(&app), "Goods")["fields"].to_string().contains("contact"));
    rerun(&app);
    assert_eq!(lens_text(&app), corrected);

    let out = wrap(&app, &files, true);
    assert_eq!(out["deleted"], 0, "the lens is not part of what came in: {out}");
    assert_eq!(lens_text(&app), corrected, "{out}");
    assert_eq!(out["recognized"]["single_pages"], 5);

    // A lens a person broke is never written over.
    cms_harness::changes::stage_file(&app.conn(), &builder(), LENS, "{ not json", "坏了").unwrap();
    let out = wrap(&app, &files, true);
    assert!(out["recognized"]["error"].as_str().unwrap().contains(LENS), "{out}");
    assert_eq!(lens_text(&app), "{ not json");
}

/// A made-up site of 2,000 pages about the size of a real one (6 KB a page): 1,200 products in three shapes,
/// 500 category lists, 200 news pages, 100 pages of their own.
fn big_site() -> Vec<(String, String)> {
    let menu: String = (0..30).map(|i| format!("<li><a href=\"section-{i}.html\">Section {i}</a></li>")).collect();
    let foot: String = (0..20).map(|i| format!("<a href=\"page-{i}.html\">Link {i}</a> ")).collect();
    let page = |title: &str, body: &str| {
        format!("<!DOCTYPE html><html><head><title>{title} - Example</title><meta name=\"description\" content=\"{title}\"></head><body><div class=\"head\"><ul class=\"menu\">{menu}</ul></div><div class=\"main\">{body}</div><div class=\"foot\"><p>{foot}</p><p>Example address line</p></div></body></html>")
    };
    let words = "Plain words that say what this thing is and why someone would want it. ".repeat(48);
    let mut out = vec![];
    for i in 0..1200 {
        let extra = match i % 3 {
            0 => String::new(),
            1 => format!("<img src=\"img/x{i}.jpg\">"),
            _ => "<p>And more.</p><ul><li>one</li><li>two</li></ul>".into(),
        };
        let body = format!("<h1>Product {i}</h1><img class=\"photo\" src=\"img/p{i}.jpg\"><dl class=\"spec\"><dt>Size:</dt><dd>{}</dd><dt>Colour:</dt><dd>{}</dd></dl><div class=\"text\"><p>{words}</p>{extra}</div>", i % 40, ["red", "blue", "green", "black"][i % 4]);
        out.push((format!("product-{i}.html"), page(&format!("Product {i}"), &body)));
    }
    for i in 0..500 {
        let cards: String = (0..12).map(|k| format!("<div class=\"card\"><a href=\"product-{}.html\"><img src=\"img/p{}.jpg\"><span>Product {}</span></a></div>", (i * 12 + k) % 1200, (i * 12 + k) % 1200, (i * 12 + k) % 1200)).collect();
        out.push((format!("section-{i}.html"), page(&format!("Section {i}"), &format!("<h2>Section {i}</h2><div class=\"cards\">{cards}</div><div class=\"pager\"><a href=\"section-{}.html\">Next</a></div>", (i + 1) % 500))));
    }
    for i in 0..200 {
        out.push((format!("news-{i}.html"), page(&format!("Story {i}"), &format!("<h1>Story {i}</h1><span class=\"date\">2024-{:02}-{:02}</span><article><p>{words}</p></article>", i % 12 + 1, i % 28 + 1))));
    }
    for i in 0..100 {
        // Each one its own shape: sections no other page has.
        let own: String = (0..8).map(|k| format!("<section class=\"own-{}{}\"><h3>Part {k}</h3><p>{}</p></section>", (b'a' + (i % 26) as u8) as char, (b'a' + (i / 26 * 8 + k) as u8 % 26) as char, &words[..400])).collect();
        out.push((format!("page-{i}.html"), page(&format!("Page {i}"), &own)));
    }
    out
}

#[test]
fn two_thousand_pages_are_recognized() {
    let pages = big_site();
    assert_eq!(pages.len(), 2000);
    let bytes: usize = pages.iter().map(|(_, s)| s.len()).sum();
    assert!(bytes > 10_000_000, "{bytes}");
    let started = std::time::Instant::now();
    let (lens, summary) = recognize::recognize("", &pages, &Value::Null);
    let took = started.elapsed();
    eprintln!("2,000 pages, {} MB: {took:?}", bytes / 1_000_000);
    let sizes: Vec<u64> = summary["families"].as_array().unwrap().iter().map(|f| f["pages"].as_u64().unwrap()).collect();
    assert_eq!(&sizes[..2], [1200, 200], "{summary:#}");
    assert_eq!(summary["listing_pages"], 500, "the section pages list products: {summary:#}");
    assert!(summary["single_pages"].as_u64().unwrap() >= 90, "{summary:#}");
    let products = &lens["families"].as_array().unwrap().iter().find(|f| f["address"] == "product-#.html").unwrap()["fields"];
    let names: Vec<&str> = products.as_array().unwrap().iter().filter_map(|f| f["name"].as_str()).collect();
    assert!(names.contains(&"Size") && names.contains(&"Colour"), "{products:#}");
}

/// A multipart POST with the session cookie: `(name, Some(filename), bytes)` for a file, `(name, None, text)` else.
/// Gives the status and where it sends the browser, else what it answers.
async fn post_multipart(app: &Shared, path: &str, cookie: &str, parts: &[(&str, Option<&str>, &[u8])]) -> (axum::http::StatusCode, String) {
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    let mut body = vec![];
    for (name, file, bytes) in parts {
        let disposition = match file {
            Some(f) => format!("form-data; name=\"{name}\"; filename=\"{f}\"\r\nContent-Type: application/octet-stream"),
            None => format!("form-data; name=\"{name}\""),
        };
        body.extend(format!("--XB\r\nContent-Disposition: {disposition}\r\n\r\n").as_bytes());
        body.extend(*bytes);
        body.extend(b"\r\n");
    }
    body.extend(b"--XB--\r\n");
    let req = axum::http::Request::post(path).header("content-type", "multipart/form-data; boundary=XB").header("cookie", cookie);
    let resp = cms_harness::api::router(app.clone()).oneshot(req.body(axum::body::Body::from(body)).unwrap()).await.unwrap();
    let status = resp.status();
    if let Some(to) = resp.headers().get("location") {
        return (status, to.to_str().unwrap().to_string());
    }
    (status, String::from_utf8_lossy(&resp.into_body().collect().await.unwrap().to_bytes()).into_owned())
}

/// The fit page a wrap of the site answered; when the wrap waited less than the whole recognizing (a loaded
/// machine), it says so and links to the fit page, which shows how it ended once it has.
async fn finished_page(app: &Shared, cookie: &str, page: String) -> String {
    if !page.contains("Still recognizing") {
        return page;
    }
    assert!(page.contains("/admin/env/fit?end="), "{page}");
    recognize::settled(&app.site(), "");
    get_with(app, "/admin/env/fit?end=", Some(cookie)).await.2
}

#[tokio::test]
async fn the_fit_page_shows_what_was_recognized_in_the_admins_language() {
    let app = app();
    let s = admin_session(&app, "builder").await;
    post_form(&app, "/admin/settings/appearance", Some(&s), &[("lang", "en")]).await;
    let zip = base64::engine::general_purpose::STANDARD.decode(zip_of(&site())).unwrap();
    let (status, page) = post_multipart(&app, "/admin/env/wrap", &s.0, &[("csrf", None, s.1.as_bytes()), ("end", None, b""), ("file", Some("site.zip"), &zip)]).await;
    assert_eq!(status, axum::http::StatusCode::OK, "{page}");
    let page = finished_page(&app, &s.0, page).await.replace("&#x2f;", "/");
    for words in ["What was recognized", "Products", "12 pages", "Title · Image · Model · Finish · Weight · About it", "News", "Pages of their own", "21 image(s)", "POST /contact.php", "name · email · message", "_server/lens.json"] {
        assert!(page.contains(words), "{words}: {page}");
    }
    let left: Vec<&str> = page.split(['<', '>', '"']).filter(|piece| piece.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))).filter(|p| !p.contains("测试站") && !p.contains("语言") && *p != "中文").collect();
    assert_eq!(left, Vec::<&str>::new(), "the fit page still shows Chinese");

    // A correction of a list that is not there any more is kept, and the page says so.
    let mut l = lens(&app);
    l["corrections"]["families"]["gone-1"] = json!({ "name": "Gone" });
    ok(&app, &builder(), "write_site_file", json!({ "path": LENS, "content": serde_json::to_string_pretty(&l).unwrap(), "note": "改名字" }));
    let (_, again) = post_multipart(&app, "/admin/env/wrap", &s.0, &[("csrf", None, s.1.as_bytes()), ("end", None, b""), ("file", Some("site.zip"), &zip)]).await;
    let again = finished_page(&app, &s.0, again).await;
    assert!(again.contains("What was corrected before does not match what was recognized this time in 1 place(s)"), "{again}");
    assert_eq!(lens(&app)["corrections"]["families"]["gone-1"]["name"], "Gone");
}

#[test]
fn a_family_keeps_its_id_and_its_corrections_when_its_pages_change_a_little() {
    let app = app();
    wrap(&app, &site(), false);
    correct(&app);
    rerun(&app);
    let before = lens(&app);
    let id = family(&before, "Goods")["id"].clone();

    // Every product page gains a box: the skeleton is not the one that was kept, but most of it.
    let files: Vec<(String, Vec<u8>)> = site()
        .into_iter()
        .map(|(p, b)| match p.strip_prefix("item-").and_then(|n| n.strip_suffix(".html")).and_then(|n| n.parse().ok()) {
            Some(i) => (p, item_with(i, "<aside class=\"stock\"><p>In stock</p></aside>").into_bytes()),
            None => (p, b),
        })
        .collect();
    let out = wrap(&app, &files, true);
    let after = lens(&app);
    let goods = family(&after, "Goods");
    assert_eq!(goods["id"], id, "{out:#}");
    assert_ne!(goods["signature"], family(&before, "Goods")["signature"], "the rule is recognized afresh");
    assert_eq!(field(goods, "Code")["id"], field(family(&before, "Goods"), "Code")["id"]);
    assert_eq!(after["corrections"], before["corrections"]);
}

#[test]
fn a_lens_is_published_and_checked_like_any_back_end_file() {
    let app = app();
    let files = site();
    wrap(&app, &files, false);
    let check = ok(&app, &reader(), "check_end", json!({ "end": "" }));
    assert!(!check.to_string().contains("lens"), "{check:#}");
    publish_all(&app);
    let status = |app: &Shared| {
        let all = ok(app, &reader(), "list_site_files", json!({}))["items"].clone();
        all.as_array().unwrap().iter().find(|f| f["path"] == LENS).map(|f| f["status"].as_str().unwrap().to_string())
    };
    assert_eq!(status(&app).as_deref(), Some("published"));
    let live = lens_text(&app);
    rerun(&app);
    assert_eq!(status(&app).as_deref(), Some("published"), "the same lens leaves nothing to publish");
    let out = wrap(&app, &files, true);
    assert_eq!(status(&app).as_deref(), Some("published"), "{out}");
    assert_eq!(lens_text(&app), live);
}

/// Every file under `dir`, by its path from there.
fn files_under(dir: &std::path::Path) -> Vec<(String, Vec<u8>)> {
    let mut out = vec![];
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                todo.push(p);
            } else {
                out.push((p.strip_prefix(dir).unwrap().to_string_lossy().replace('\\', "/"), std::fs::read(&p).unwrap()));
            }
        }
    }
    out.sort();
    out
}

/// All that `read_recognized` gives of the site itself, read on (`offset`, and `list` for a list's rows) until
/// every list is whole.
fn read_whole(app: &Shared) -> Value {
    let call = |args: Value| ok(app, &reader(), "read_recognized", args);
    let mut seen = call(json!({ "rows": 200 }));
    let ids: Vec<String> = seen["lists"].as_array().unwrap().iter().map(|l| l["id"].as_str().unwrap().to_string()).collect();
    for (k, id) in ids.iter().enumerate() {
        let mut rows: Vec<Value> = vec![];
        loop {
            let got = call(json!({ "rows": 200, "list": id, "offset": rows.len() }))["lists"][0]["rows"].as_array().cloned().unwrap_or_default();
            if got.is_empty() {
                break;
            }
            rows.extend(got);
        }
        seen["lists"][k]["rows"] = json!(rows);
    }
    for name in ["listings", "other_pages", "pictures", "forms"] {
        let mut all = seen[name].as_array().cloned().unwrap_or_default();
        loop {
            let got = call(json!({ "rows": 200, "offset": all.len() }))[name].as_array().cloned().unwrap_or_default();
            if got.is_empty() {
                break;
            }
            all.extend(got);
        }
        seen[name] = json!(all);
    }
    seen
}

fn sha256(bytes: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// The generated static export of `tests/fixtures/existing/export` (its small preset): handed over with nothing
/// said, what is recognized is checked against what its `EXPECTED-ADMIN.json` asks wherever stage 1 answers it
/// (the lists of one language, their fields and rows, the pictures and where they are used, the forms).
#[test]
fn a_generated_static_export_is_recognized_as_its_expected_admin_says() {
    const TEST: &str = "a_generated_static_export_is_recognized_as_its_expected_admin_says";
    let (version, numbers) = node();
    if numbers.first().copied().unwrap_or(0) < 22 {
        return tell(&format!("SKIPPED: {TEST}: no `node` 22 or later on this machine, so the export was not generated."));
    }
    let out = common::scratch::root().join(format!("hc-recognize-export-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&out);
    let made = std::process::Command::new("node").arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/existing/export/generate.mjs")).arg("--out").arg(&out).output().unwrap();
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    tell(&format!("RAN with node {version}: {TEST}"));
    let expected: Value = serde_json::from_slice(&std::fs::read(out.join("EXPECTED-ADMIN.json")).unwrap()).unwrap();
    let files = files_under(&out.join("site"));
    std::fs::remove_dir_all(&out).unwrap();
    let sha_of: std::collections::HashMap<&str, String> = files.iter().map(|(p, b)| (p.as_str(), sha256(b))).collect();

    let app = app();
    wrap(&app, &files, false);
    let all_rows = |app: &Shared| -> Vec<(String, Option<String>, Option<String>, bool)> {
        let conn = app.conn();
        let mut s = conn.prepare("SELECT path, published, draft, draft_deleted FROM site_files ORDER BY path").unwrap();
        s.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).unwrap().map(Result::unwrap).collect()
    };
    let before = all_rows(&app);
    let seen = read_whole(&app);
    assert_eq!(all_rows(&app), before, "reading what was recognized writes nothing, the lens included");
    assert_eq!(seen["lens"], LENS);

    let list_with = |field: &str| -> &Value {
        seen["lists"].as_array().unwrap().iter().find(|l| l["fields"].as_array().unwrap().iter().any(|f| f["name"] == field)).unwrap_or_else(|| panic!("no list with {field}: {seen:#}"))
    };
    let field_id = |list: &Value, name: &str| -> String { list["fields"].as_array().unwrap().iter().find(|f| f["name"] == name).unwrap_or_else(|| panic!("no {name}: {list:#}"))["id"].as_str().unwrap().to_string() };
    let row_where = |list: &Value, field: &str, value: &str| -> Value {
        let id = field_id(list, field);
        list["rows"].as_array().unwrap().iter().find(|r| r["values"][&id] == value).cloned().unwrap_or_else(|| panic!("no row where {field} is {value}: {list:#}"))
    };
    let shas = |v: &Value| -> Vec<String> { v.as_array().unwrap().iter().map(|p| sha_of[p.as_str().unwrap()].clone()).collect() };
    let want = |list: usize| &expected["lists"][list];

    // Products, in Chinese: one row a page, each field named by the words before it on the page.
    let products = list_with("型号");
    assert_eq!(products["pages"], want(0)["rows"], "{products:#}");
    let kind = |list: &Value, name: &str| list["fields"].as_array().unwrap().iter().find(|f| f["name"] == name).unwrap()["kind"].clone();
    assert_eq!(kind(products, "型号"), "text");
    assert_eq!(kind(products, "尺寸"), "text");
    assert_eq!(kind(products, "分类"), "choice");
    assert_eq!(kind(products, "图片"), "pictures");
    assert_eq!(kind(products, "内容"), "rich_text");
    for sample in want(0)["samples"].as_array().unwrap() {
        let model = sample["where"]["Model"].as_str().unwrap();
        let row = row_where(products, "型号", model);
        let value = |name: &str| row["values"][&field_id(products, name)].clone();
        let v = &sample["values"];
        assert_eq!(value("标题"), v["Title"]["zh"], "{model}");
        assert_eq!(value("分类"), v["Category"]["zh"], "{model}");
        assert_eq!(value("材质"), v["Clay"]["zh"], "{model}");
        assert_eq!(value("釉色"), v["Glaze"]["zh"], "{model}");
        assert_eq!(json!(shas(&value("图片"))), v["Pictures"], "{model}: the pictures in page order");
        assert!(value("内容").as_str().unwrap().starts_with("<p>"), "{model}");
    }
    // The same in English, its own list until the two languages are paired.
    let english = list_with("Model");
    assert_eq!(english["pages"], want(0)["rows"]);
    let row = row_where(english, "Model", want(0)["samples"][0]["where"]["Model"].as_str().unwrap());
    assert_eq!(row["values"][&field_id(english, "标题")], want(0)["samples"][0]["values"]["Title"]["en"]);

    // News: a date written after its label, one picture.
    let news = list_with("发布日期");
    assert_eq!(news["pages"], want(1)["rows"]);
    assert_eq!(news["name"], "新闻动态", "named by the navigation link whose section holds it");
    assert_eq!(kind(news, "发布日期"), "date");
    for sample in want(1)["samples"].as_array().unwrap() {
        let row = row_where(news, "发布日期", sample["values"]["Date"].as_str().unwrap());
        assert_eq!(row["values"][&field_id(news, "标题")], sample["values"]["Title"]["zh"]);
        assert_eq!(json!([sha_of[row["values"][&field_id(news, "图片")].as_str().unwrap()]]), sample["values"]["Pictures"]);
    }
    // The category pages list the products: they are no list of their own.
    assert!(seen["listings"].as_array().unwrap().iter().any(|l| l["lists"] == products["id"]), "{:#}", seen["listings"]);

    // Every picture file once, each item picture used by the row of the page that shows it.
    let pictures = seen["pictures"].as_array().unwrap();
    assert_eq!(json!(pictures.len()), seen["picture_count"], "read on, every picture is given");
    let also: Vec<&str> = expected["pictures"]["may_also_show"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    let distinct: std::collections::HashSet<&String> = pictures.iter().map(|p| &sha_of[p["path"].as_str().unwrap()]).filter(|s| !also.contains(&s.as_str())).collect();
    assert_eq!(json!(distinct.len()), expected["pictures"]["count"]);
    for sample in expected["pictures"]["samples"].as_array().unwrap() {
        let pic = pictures.iter().find(|p| sha_of[p["path"].as_str().unwrap()] == sample["sha256"].as_str().unwrap()).unwrap_or_else(|| panic!("{sample}"));
        if let Some(model) = sample["used_by"]["where"]["Model"].as_str() {
            let page = row_where(products, "型号", model)["page"].clone();
            assert!(pic["used_by"].as_array().unwrap().iter().any(|u| u["list"] == products["id"] && u["page"] == page), "{pic:#}");
        }
    }

    // The forms, each with every field any page's copy sends.
    for form in expected["forms"].as_array().unwrap() {
        let got = seen["forms"].as_array().unwrap().iter().find(|f| f["action"] == form["action"]).unwrap_or_else(|| panic!("{form}: {:#}", seen["forms"]));
        let names: Vec<&Value> = got["fields"].as_array().unwrap().iter().map(|f| &f["name"]).collect();
        for want in form["fields"].as_array().unwrap() {
            assert!(names.contains(&want), "{}: {want} in {names:?}", form["action"]);
        }
    }
    for pattern in expected["must_not_show"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        assert!(!seen.to_string().contains(pattern), "{pattern}");
    }
}

const JPEG: &[u8] = b"\xFF\xD8\xFF\xE0\x00\x10JFIF\x00new picture";

fn unescaped(page: &str) -> String {
    page.replace("&#x2f;", "/").replace("&quot;", "\"").replace("&#x27;", "'").replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">")
}

/// The picture of `seen` (read_recognized) at `path`.
fn picture<'a>(seen: &'a Value, path: &str) -> &'a Value {
    seen["pictures"].as_array().unwrap().iter().find(|p| p["path"] == path).unwrap_or_else(|| panic!("no {path}: {:#}", seen["pictures"]))
}

/// 网站图片: the pictures of a site that came in as it was, grouped by where they show, their bytes read however
/// they are kept (a row's base64, or a reference written by hand as a later release leaves it). 换一张 drafts new
/// bytes at the same path and nothing else, in the site's own `_` folders too; 只换这一处 drafts a new file beside
/// it and that one `<img>`; a picture of another format, a place that shows another picture, or an SVG (text) is
/// refused with what went wrong, nothing drafted.
#[tokio::test]
async fn site_pictures_are_grouped_and_replaced_everywhere_or_in_one_place() {
    let app = app();
    wrap(&app, &site(), false);
    let sys = app.site();
    let kept = [PNG, &[7u8; 3000][..]].concat();
    let hash = sha256(&kept);
    let at = cms_harness::site::blob_path(&sys.site_files(), &cms_harness::site::BlobHash::parse(&hash).unwrap());
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::write(&at, &kept).unwrap();
    let reference = json!({ "blob": hash, "size": kept.len() }).to_string();
    sys.conn().execute("INSERT INTO site_files(path, published) VALUES ('img/kept.png', ?1)", [&reference]).unwrap();
    let s = admin_session(&app, "builder").await;
    let screen = |at: &'static str| {
        let (app, cookie) = (app.clone(), s.0.clone());
        async move {
            let (status, _, page) = get_with(&app, at, Some(&cookie)).await;
            assert_eq!(status, axum::http::StatusCode::OK, "{page}");
            unescaped(&page)
        }
    };
    let page = screen("/admin/pictures").await;
    for words in ["网站图片", "Products · ", "页面上的", "样式表", "没用到的", "w1.jpg", "换一张", "只换这一处", "/_hc/preview/"] {
        assert!(page.contains(words), "{words}: {page}");
    }
    let unused = screen("/admin/pictures?group=unused").await;
    assert!(unused.contains("kept.png") && unused.contains("unused.png") && unused.contains("3 KB"), "{unused}");

    // 换一张, on a row's base64 and on a reference: every place shows the new bytes; no other file changes.
    let before = rows(&app);
    let send = |path: &'static str, form: Vec<(&'static str, Option<&'static str>, Vec<u8>)>| {
        let (app, s) = (app.clone(), s.clone());
        async move {
            let mut parts: Vec<(&str, Option<&str>, &[u8])> = vec![("csrf", None, s.1.as_bytes()), ("back", None, b"/admin/pictures?group=pages")];
            parts.extend(form.iter().map(|(k, f, v)| (*k, *f, v.as_slice())));
            post_multipart(&app, path, &s.0, &parts).await
        }
    };
    let replace = |path: &'static str, bytes: &[u8]| send("/admin/pictures/replace", vec![("path", None, path.as_bytes().to_vec()), ("file", Some("new"), bytes.to_vec())]);
    assert_eq!(replace("img/w1.jpg", JPEG).await, (axum::http::StatusCode::SEE_OTHER, "/admin/pictures?group=pages&done=1".to_string()));
    assert_eq!(replace("img/kept.png", PNG).await.1, "/admin/pictures?group=pages&done=1");
    let after = rows(&app);
    let changed: Vec<&str> = after.iter().filter(|r| !before.contains(r)).map(|r| r.0.as_str()).collect();
    assert_eq!(changed, ["img/kept.png", "img/w1.jpg"]);
    let seen = ok(&app, &reader(), "read_recognized", json!({ "rows": 100 }));
    for (path, bytes) in [("img/w1.jpg", JPEG), ("img/kept.png", PNG)] {
        assert_eq!((&picture(&seen, path)["sha256"], &picture(&seen, path)["size"]), (&json!(sha256(bytes)), &json!(bytes.len())), "{path}");
    }
    let live: String = sys.conn().query_row("SELECT published FROM site_files WHERE path = 'img/kept.png'", [], |r| r.get(0)).unwrap();
    assert_eq!(live, reference, "what is live stays as it is until published");
    // Not a JPEG for a .jpg: back to the screen with what went wrong, nothing drafted.
    let (status, to) = replace("img/w2.jpg", PNG).await;
    assert_eq!(status, axum::http::StatusCode::SEE_OTHER);
    assert!(to.starts_with("/admin/pictures?group=pages&error=") && to.contains("&said="), "{to}");
    let (_, _, told) = get_with(&app, &to, Some(&s.0)).await;
    assert!(told.contains("要换成同一种格式的图片：这张是 .jpg。"), "{told}");
    assert_eq!(rows(&app), after);

    // 只换这一处: one product page's picture only; the products list still shows the old one.
    let page = screen("/admin/pictures").await;
    // The first place on item-3.html in the form of img/w3.jpg.
    let form = page.split("action=\"/admin/pictures/one\"").find(|f| f.split("</form>").next().unwrap().contains("name=\"path\" value=\"img/w3.jpg\""));
    let at = form.and_then(|f| f.split("value=\"").filter_map(|v| v.split('"').next()).find(|v| v.starts_with("item-3.html "))).unwrap_or_else(|| panic!("{page}")).to_string();
    let one = |path: &'static str, at: String| send("/admin/pictures/one", vec![("path", None, path.as_bytes().to_vec()), ("end", None, vec![]), ("at", None, at.into_bytes()), ("file", Some("new.jpg"), JPEG.to_vec())]);
    // A place that shows another picture is not this picture's to change.
    let (_, to) = one("img/w2.jpg", at.clone()).await;
    assert!(to.contains("&error="), "{to}");
    assert_eq!(rows(&app), after);
    assert_eq!(one("img/w3.jpg", at).await.1, "/admin/pictures?group=pages&done=1");
    let now = rows(&app);
    let changed: Vec<&str> = now.iter().filter(|r| !after.contains(r)).map(|r| r.0.as_str()).collect();
    assert_eq!(changed, ["img/w3-2.jpg", "item-3.html"]);
    let item3 = now.iter().find(|r| r.0 == "item-3.html").unwrap().2.clone().unwrap();
    assert!(item3.contains("src=\\\"img/w3-2.jpg\\\"") && !item3.contains("img/w3.jpg"), "{item3}");
    let seen = ok(&app, &reader(), "read_recognized", json!({ "rows": 100 }));
    assert_eq!(picture(&seen, "img/w3-2.jpg")["pages"], json!(["item-3.html"]));
    assert_eq!(picture(&seen, "img/w3.jpg")["pages"], json!(["products.html"]), "the list still shows the old one");

    // A picture in a folder whose name starts with `_` (`_next/`, as a static export writes it) is the site's own and
    // replaced like any; an SVG is text: listed, said not to be replaceable here, refused when sent anyway.
    let b64 = base64::engine::general_purpose::STANDARD.encode(PNG);
    for (path, stored) in [("_next/static/a.png", json!(b64)), ("img/logo.svg", json!("<svg xmlns=\"http://www.w3.org/2000/svg\"/>"))] {
        sys.conn().execute("INSERT INTO site_files(path, published) VALUES (?1, ?2)", [path, &stored.to_string()]).unwrap();
    }
    assert_eq!(replace("_next/static/a.png", PNG).await.1, "/admin/pictures?group=pages&done=1");
    let (_, to) = replace("img/logo.svg", PNG).await;
    let (_, _, told) = get_with(&app, &to, Some(&s.0)).await;
    assert!(told.contains("（.svg）现在不能在这里换。"), "{told}");
    let unused = screen("/admin/pictures?group=unused").await;
    assert!(unused.contains("logo.svg") && unused.contains("这种图片现在不能在这里换。"), "{unused}");

    // In English, nothing of the screen is left in Chinese but the system's own name.
    post_form(&app, "/admin/settings/appearance", Some(&s), &[("lang", "en")]).await;
    for at in ["/admin/pictures", "/admin/pictures?group=css"] {
        let page = screen(at).await;
        let left: Vec<&str> = page.split(['<', '>', '"']).filter(|piece| piece.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))).filter(|p| !p.contains("测试站") && !p.contains("语言") && *p != "中文").collect();
        assert_eq!(left, Vec::<&str>::new(), "{at} still shows Chinese");
    }
}

/// A picture replaced is a draft: what waits to be published shows it as it is live beside how it will be, and
/// discards it alone. The new file 只换这一处 made is not discarded while the page's draft still shows it: that
/// change goes first.
#[tokio::test]
async fn a_replaced_picture_waits_to_be_published_old_beside_new_and_is_discarded_alone() {
    let app = app();
    wrap(&app, &site(), false);
    publish_all(&app);
    let s = admin_session(&app, "builder").await;
    let send = |path: &'static str, form: Vec<(&'static str, Option<&'static str>, Vec<u8>)>| {
        let (app, s) = (app.clone(), s.clone());
        async move {
            let mut parts: Vec<(&str, Option<&str>, &[u8])> = vec![("csrf", None, s.1.as_bytes()), ("back", None, b"/admin/pictures")];
            parts.extend(form.iter().map(|(k, f, v)| (*k, *f, v.as_slice())));
            post_multipart(&app, path, &s.0, &parts).await
        }
    };
    for path in ["img/w1.jpg", "img/w2.jpg"] {
        let (_, to) = send("/admin/pictures/replace", vec![("path", None, path.as_bytes().to_vec()), ("file", Some("new"), JPEG.to_vec())]).await;
        assert_eq!(to, "/admin/pictures?done=1");
    }
    let (_, _, page) = get_with(&app, "/admin/pictures", Some(&s.0)).await;
    let page = unescaped(&page);
    let form = page.split("action=\"/admin/pictures/one\"").find(|f| f.split("</form>").next().unwrap().contains("name=\"path\" value=\"img/w3.jpg\""));
    let at = form.and_then(|f| f.split("value=\"").filter_map(|v| v.split('"').next()).find(|v| v.starts_with("item-3.html "))).unwrap_or_else(|| panic!("{page}")).to_string();
    let (_, to) = send("/admin/pictures/one", vec![("path", None, b"img/w3.jpg".to_vec()), ("end", None, vec![]), ("at", None, at.into_bytes()), ("file", Some("new.jpg"), JPEG.to_vec())]).await;
    assert_eq!(to, "/admin/pictures?done=1");

    // Old beside new: each picture's two addresses give the live bytes and the draft's; a new file has no old one.
    let (status, _, review) = get_with(&app, "/admin/publish", Some(&s.0)).await;
    assert_eq!(status, axum::http::StatusCode::OK, "{review}");
    let review = unescaped(&review);
    let shown: Vec<&str> = review.split("src=\"").skip(1).filter_map(|v| v.split('"').next()).filter(|v| v.starts_with("/admin/publish/picture?")).collect();
    let of = |file: &str, live: bool| shown.iter().find(|u| u.contains(&format!("path=img%2F{file}")) && u.contains("live=1") == live).map(|u| u.to_string());
    for file in ["w1.jpg", "w2.jpg"] {
        let (old, new) = (of(file, true).unwrap_or_else(|| panic!("{file}: {shown:?}")), of(file, false).unwrap_or_else(|| panic!("{file}: {shown:?}")));
        assert_eq!(get_with(&app, &old, Some(&s.0)).await.2, String::from_utf8_lossy(PNG), "{old}");
        assert_eq!(get_with(&app, &new, Some(&s.0)).await.2, String::from_utf8_lossy(JPEG), "{new}");
    }
    assert!(of("w3-2.jpg", false).is_some() && of("w3-2.jpg", true).is_none(), "{shown:?}");
    // Not a picture, or not a site's: nothing is served.
    assert_eq!(get_with(&app, "/admin/publish/picture?path=item-3.html", Some(&s.0)).await.0, axum::http::StatusCode::NOT_FOUND);
    assert!(!get_with(&app, "/admin/publish/picture?path=img%2Fw1.jpg&live=1", None).await.0.is_success(), "not without signing in");

    // Discarded one at a time from there.
    let discard = |target: &'static str| {
        let (app, s) = (app.clone(), s.clone());
        async move { post_form(&app, "/admin/publish/discard", Some(&s), &[("discard", target)]).await }
    };
    let pending = || ok(&app, &builder(), "list_pending", json!({}))["items"].as_array().unwrap().iter().map(|p| p["target"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    let all = pending();
    assert_eq!(all, ["file:img/w1.jpg", "file:img/w2.jpg", "file:img/w3-2.jpg", "file:item-3.html"]);
    let (status, _, told) = discard("file:img/w3-2.jpg").await;
    assert!(!status.is_redirection() && unescaped(&told).contains("item-3.html"), "{status}: {told}");
    assert_eq!(pending(), all, "nothing discarded while the page's draft shows the new file");
    for (target, left) in [("file:item-3.html", 3), ("file:img/w3-2.jpg", 2), ("file:img/w1.jpg", 1)] {
        let (status, headers, page) = discard(target).await;
        assert_eq!((status, headers.get("location").map(|l| l.to_str().unwrap().to_string())), (axum::http::StatusCode::SEE_OTHER, Some("/admin/publish".to_string())), "{target}: {page}");
        assert_eq!(pending().len(), left, "{target}");
    }
    assert_eq!(pending(), ["file:img/w2.jpg"]);
    let live: Option<String> = app.site().conn().query_row("SELECT draft FROM site_files WHERE path = 'img/w1.jpg'", [], |r| r.get(0)).unwrap();
    assert_eq!(live, None, "the draft is gone; what is live stays");
    post_form(&app, "/admin/settings/appearance", Some(&s), &[("lang", "en")]).await;
    let review = get_with(&app, "/admin/publish", Some(&s.0)).await.2;
    assert!(review.contains("Once published") && review.contains("Discard this") && !review.contains("发布以后") && !review.contains("丢弃这处"), "{review}");
}

/// A page's text as the drafts have it.
fn draft_of(app: &Shared, path: &str) -> String {
    cms_harness::site::file(&app.conn(), cms_harness::site::Mode::Preview, path).unwrap().unwrap_or_else(|| panic!("no {path}"))
}

/// 网页内容: a recognized list's rows, and a row's form; what is saved is written into that page exactly where the
/// list reads it, through the canvas's functions, its copies with it (a title in the window's title gets the
/// site's name again), as a draft and nothing else. A value changed meanwhile, or a label that no longer stands
/// before its value, is refused; a value whose row moved down a place is found by its label. A page in no list has
/// a form of each text, picture and link of its own, under its headings.
#[tokio::test]
async fn a_recognized_page_is_edited_in_a_form_and_written_back_exactly() {
    let app = app();
    wrap(&app, &site(), false);
    publish_all(&app);
    let s = admin_session(&app, "builder").await;
    let l = lens(&app);
    let products = family(&l, "Products");
    let id_of = |name: &str| field(products, name)["id"].as_str().unwrap().to_string();
    let title = products["fields"].as_array().unwrap().iter().find(|f| f["role"] == "title").unwrap()["id"].as_str().unwrap().to_string();
    let model = id_of("Model");
    let screen = |at: String| {
        let (app, cookie) = (app.clone(), s.0.clone());
        async move {
            let (status, _, page) = get_with(&app, &at, Some(&cookie)).await;
            assert_eq!(status, axum::http::StatusCode::OK, "{at}: {page}");
            unescaped(&page)
        }
    };

    // The list: its rows, each with its title and a way to its form.
    let list = screen("/admin/lists".into()).await;
    for words in ["Products", "Widget 1", "Widget 12", "W-10", "/admin/lists/item?page=item-3.html"] {
        assert!(list.contains(words), "{words}: {list}");
    }
    let form = screen("/admin/lists/item?page=item-3.html".into()).await;
    for words in ["Widget 3", "Model", "W-30", "Finish", "/_hc/preview/", "换一张", &format!("name=\"v:{title}\""), "也会改"] {
        assert!(form.contains(words), "{words}: {form}");
    }
    // The body's own picture shows in its frame, a page of its own where the site's addresses lead nowhere.
    let shown = form.split("src=\"/_hc/preview/").any(|s| s.split('"').next().is_some_and(|a| a.ends_with("/img/d3.jpg")));
    assert!(shown && !form.contains("src=\"img/d3.jpg\""), "{form}");

    // Saved: the title where the page shows it (its heading, its window's title before the site's name, its
    // picture's words) and the model in its cell; not the body, which says the name in a sentence of its own.
    let before = draft_of(&app, "item-3.html");
    let others = rows(&app).into_iter().filter(|r| r.0 != "item-3.html").collect::<Vec<_>>();
    let save = |fields: Vec<(String, String)>| {
        let (app, s) = (app.clone(), s.clone());
        async move {
            let mut all: Vec<(&str, &str)> = vec![("end", ""), ("page", "item-3.html")];
            all.extend(fields.iter().map(|(k, v)| (k.as_str(), v.as_str())));
            post_form(&app, "/admin/lists/item", Some(&s), &all).await
        }
    };
    let edit = |id: &str, was: &str, new: &str| vec![(format!("v:{id}"), new.to_string()), (format!("was:{id}"), was.to_string())];
    let (status, headers, page) = save([edit(&title, "Widget 3", "Gadget 3"), edit(&model, "W-30", "G-30")].concat()).await;
    assert_eq!(status, axum::http::StatusCode::SEE_OTHER, "{page}");
    assert_eq!(headers.get("location").unwrap(), "/admin/lists/item?page=item-3.html&saved=1");
    let want = before
        .replace("<title>Widget 3 - Example Works</title>", "<title>Gadget 3 - Example Works</title>")
        .replace("<h1>Widget 3</h1>", "<h1>Gadget 3</h1>")
        // As the canvas writes a picture's words: first among its attributes.
        .replace("<img class=\"cover\" src=\"img/w3.jpg\" alt=\"Widget 3\">", "<img alt=\"Gadget 3\" class=\"cover\" src=\"img/w3.jpg\">")
        .replace("<td>W-30</td>", "<td>G-30</td>");
    assert_eq!(draft_of(&app, "item-3.html"), want);
    assert!(want.contains("<p>Widget 3 is made by hand.</p>"));
    assert_eq!(rows(&app).into_iter().filter(|r| r.0 != "item-3.html").collect::<Vec<_>>(), others, "no other file is written");
    let pending: Vec<String> = ok(&app, &builder(), "list_pending", json!({}))["items"].as_array().unwrap().iter().map(|p| p["target"].as_str().unwrap().to_string()).collect();
    assert_eq!(pending, ["file:item-3.html"], "a draft until published");

    // What the form showed is no longer there: refused, nothing written.
    let now = draft_of(&app, "item-3.html");
    let (status, headers, _) = save(edit(&model, "W-30", "X-30")).await;
    assert_eq!(status, axum::http::StatusCode::SEE_OTHER);
    assert!(headers.get("location").unwrap().to_str().unwrap().contains("&error="), "{headers:?}");
    assert_eq!(draft_of(&app, "item-3.html"), now);
    // Template code typed in is text, written so; where the canvas takes no braces (a picture's words, which the
    // title has a copy in) nothing is written at all.
    let (_, headers, _) = save(edit(&title, "Gadget 3", "{{ 7*7 }}")).await;
    assert!(headers.get("location").unwrap().to_str().unwrap().contains("&error="), "{headers:?}");
    assert_eq!(draft_of(&app, "item-3.html"), now);
    save(edit(&id_of("Finish"), "Oak", "{{ 7*7 }}")).await;
    let typed = draft_of(&app, "item-3.html");
    assert!(typed.contains("<td>&#123;&#123; 7*7 &#125;&#125;</td>") && !typed.contains("{{"), "{typed}");

    // A row put in above the model's: the model is found by its label, one row down, and written there.
    let shifted = now.replace("<table class=\"spec\">", "<table class=\"spec\"><tr><td>Size:</td><td>L</td></tr>");
    ok(&app, &builder(), "write_site_file", json!({ "path": "item-3.html", "content": shifted, "note": "加一行" }));
    let form = screen("/admin/lists/item?page=item-3.html".into()).await;
    assert!(form.contains(&format!("name=\"was:{model}\" value=\"G-30\"")), "{form}");
    let (_, headers, _) = save(edit(&model, "G-30", "H-30")).await;
    assert_eq!(headers.get("location").unwrap(), "/admin/lists/item?page=item-3.html&saved=1");
    assert_eq!(draft_of(&app, "item-3.html"), shifted.replace("<td>G-30</td>", "<td>H-30</td>"));
    // Its label gone: refused, nothing written.
    let renamed = draft_of(&app, "item-3.html").replace("<td>Model:</td>", "<td>Type:</td>");
    ok(&app, &builder(), "write_site_file", json!({ "path": "item-3.html", "content": renamed, "note": "改标签" }));
    let (_, headers, _) = save(edit(&model, "H-30", "J-30")).await;
    let to = headers.get("location").unwrap().to_str().unwrap().to_string();
    assert!(to.contains("&error="), "{to}");
    assert!(get_with(&app, &to, Some(&s.0)).await.2.contains("「Model」"), "says which label");
    assert_eq!(draft_of(&app, "item-3.html"), renamed);

    // A page in no list: its own texts, pictures and links, under its headings; not the menu or the foot.
    let home = screen("/admin/lists/item?page=index.html".into()).await;
    assert!(home.contains("Welcome to the works.") && home.contains("img/hero.jpg"), "{home}");
    assert!(!home.contains("1 Sample Road") && !home.contains("value=\"Contact\""), "{home}");
    let text = home.split("name=\"v:").map(|x| x.split('"').next().unwrap()).find(|id| home.contains(&format!("name=\"was:{id}\" value=\"Welcome to the works.\""))).unwrap_or_else(|| panic!("{home}")).to_string();
    let before = draft_of(&app, "index.html");
    let (v, was) = (format!("v:{text}"), format!("was:{text}"));
    let (_, headers, _) = post_form(&app, "/admin/lists/item", Some(&s), &[("end", ""), ("page", "index.html"), (&v, "Welcome to the shop."), (&was, "Welcome to the works.")]).await;
    assert_eq!(headers.get("location").unwrap(), "/admin/lists/item?page=index.html&saved=1");
    assert_eq!(draft_of(&app, "index.html"), before.replace("<p>Welcome to the works.</p>", "<p>Welcome to the shop.</p>"));

    // Only who may change the site's pages.
    let editor = admin_session(&app, "editor").await;
    let (status, _, _) = post_form(&app, "/admin/lists/item", Some(&editor), &[("end", ""), ("page", "index.html")]).await;
    assert_eq!(status, axum::http::StatusCode::FORBIDDEN);

    // In English, nothing of the screens is left in Chinese but the system's own name.
    post_form(&app, "/admin/settings/appearance", Some(&s), &[("lang", "en")]).await;
    for at in ["/admin/lists", "/admin/lists/item?page=item-3.html", "/admin/lists/item?page=index.html"] {
        let page = screen(at.into()).await;
        let left: Vec<&str> = page.split(['<', '>', '"']).filter(|piece| piece.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))).filter(|p| !p.contains("测试站") && !p.contains("语言") && *p != "中文").collect();
        assert_eq!(left, Vec::<&str>::new(), "{at} still shows Chinese");
    }
}

const CHROME: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0 Safari/537.36";

/// A visitor's browser at address `ip` asks `method` `path`, sending `form` (urlencoded) from the contact page.
async fn visit(app: &Shared, ip: [u8; 4], method: &str, path: &str, form: &str) -> (axum::http::StatusCode, axum::http::HeaderMap) {
    use axum::http::header;
    use tower::ServiceExt;
    let mut req = axum::http::Request::builder()
        .method(method)
        .uri(path)
        .header(header::USER_AGENT, CHROME)
        .header(header::REFERER, "https://shop.example/contact.html?from=menu#top")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(axum::body::Body::from(form.to_string()))
        .unwrap();
    req.extensions_mut().insert(axum::extract::ConnectInfo(std::net::SocketAddr::from((ip, 4000))));
    let resp = cms_harness::api::router(app.clone()).oneshot(req).await.unwrap();
    (resp.status(), resp.headers().clone())
}

/// The owner's measure: a site's files handed over, its own form shows in the admin by itself and, once published,
/// what a visitor sends with it is a row there, with no change to its page. The address it posts to is answered by
/// a back end recognizing drafts (a route, a function, a table and its form in the admin), so the shield lets that
/// one address through; an address nothing answers is refused, and its sender shut out, as before.
#[tokio::test]
async fn a_site_s_own_form_is_answered_and_what_it_sends_is_a_row_in_the_admin() {
    const ODD: &str = "x\"); sql.run(\"DROP TABLE inbox_send\"); (\"";
    let app = app();
    let page = |body: &str| format!("<!DOCTYPE html><html><head><title>T</title></head><body>{body}</body></html>");
    let contact = page(&format!(
        "<h2>留言</h2><form action=\"send.php\" method=\"post\"><input type=\"hidden\" name=\"lang\" value=\"zh\"><p><label>姓名 *</label><input name=\"name\"></p><p><label>附件</label><input type=\"file\" name=\"doc\"></p><p><label>留言内容：</label><textarea name=\"message\"></textarea></p><input type=\"hidden\" name='{ODD}'><button>提交</button></form>"
    ));
    let login = page("<form action=\"/login.php\" method=\"post\"><input name=\"user\"><input type=\"password\" name=\"pass\"><button>登录</button></form>");
    let index = page("<form action=\"/index.html\"><input name=\"q\"></form><a href=\"contact.html\">留言</a> <a href=\"login.html\">登录</a>");
    let files: Vec<(String, Vec<u8>)> = [("index.html", index), ("contact.html", contact.clone()), ("login.html", login)].into_iter().map(|(p, s)| (p.to_string(), s.into_bytes())).collect();
    let out = wrap(&app, &files, false);
    let forms = out["recognized"]["forms"].as_array().unwrap_or_else(|| panic!("{out:#}")).clone();
    let form = |action: &str| forms.iter().find(|f| f["action"] == action).unwrap_or_else(|| panic!("no {action}: {forms:#?}")).clone();
    let send = form("POST /send.php");
    assert_eq!((send["name"].as_str(), send["stores_into"].as_str()), (Some("留言"), Some("留言")), "named by the heading before it: {send:#}");
    let login = form("POST /login.php");
    assert!(login["stores_into"].is_null() && login["not_stored"].as_str().is_some_and(|w| w.contains("密码")), "a form with a password is not kept in a table: {login:#}");
    assert!(form("GET /index.html")["stores_into"].is_null());

    // Drafted, nothing live: the back end that answers the form; its page as it came.
    let pending: Vec<String> = ok(&app, &builder(), "list_pending", json!({}))["items"].as_array().unwrap().iter().map(|p| p["target"].as_str().unwrap().to_string()).collect();
    for f in ["_server/routes.json", "_server/forms.json", "_server/_fn/inbox_send.js", "_server/migrations/001-inbox-senders.sql", "_server/migrations/002-inbox-send.sql"] {
        assert!(pending.contains(&format!("file:{f}")), "{f}: {pending:?}");
    }
    assert_eq!(draft_of(&app, "contact.html"), contact);
    let routes: Value = serde_json::from_str(&draft_of(&app, "_server/routes.json")).unwrap();
    assert_eq!(routes, json!([{ "method": "POST", "path": "/send.php", "fn": "inbox_send" }]));
    let js = draft_of(&app, "_server/_fn/inbox_send.js");
    assert!(js.contains(&serde_json::to_string(ODD).unwrap()) && !js.contains("sql.run(\"DROP"), "a field's name is data in the function, never code: {js}");
    let problems = ok(&app, &builder(), "check_end", json!({ "end": "" }))["problems"].clone();
    let at: Vec<&str> = problems.as_array().unwrap().iter().filter(|p| p["kind"] == "form").filter_map(|p| p["at"].as_str()).collect();
    assert_eq!(at, ["/login.php"], "the form recognizing answers is no problem any more: {problems:#}");

    // The admin shows it before anything is published: its fields under the names the page writes.
    let seen = ok(&app, &builder(), "read_recognized", json!({ "end": "" }));
    let inbox = &seen["inboxes"][0];
    assert_eq!(inbox["name"], "留言", "{seen:#}");
    let names: Vec<&str> = inbox["fields"].as_array().unwrap().iter().filter_map(|f| f["name"].as_str()).collect();
    assert_eq!(names, ["提交时间", "页面", "lang", "姓名", "留言内容", ODD], "no file is kept: {inbox:#}");
    assert_eq!(seen["forms"].as_array().unwrap().iter().find(|f| f["action"] == "POST /send.php").unwrap()["stores_into"], "留言");
    let s = admin_session(&app, "builder").await;
    let fit = get_with(&app, "/admin/env/fit?end=", Some(&s.0)).await.2;
    assert!(fit.contains("提交的内容存进「留言」：发布以后开始收"), "{fit}");

    // Nothing answers visitors until published: the address is refused, and its sender shut out.
    assert_eq!(visit(&app, [203, 0, 113, 1], "POST", "/send.php", "name=a").await.0, axum::http::StatusCode::FORBIDDEN);
    assert_eq!(visit(&app, [203, 0, 113, 1], "GET", "/contact.html", "").await.0, axum::http::StatusCode::FORBIDDEN);

    publish_all(&app);
    let sent = format!("lang=zh&name=%E6%9E%97%E6%99%93&message=hello+there&doc=a.txt&{}=v", ODD.replace(' ', "+").replace('"', "%22").replace('(', "%28").replace(')', "%29").replace(';', "%3B"));
    let (status, headers) = visit(&app, [203, 0, 113, 2], "POST", "/send.php", &sent).await;
    assert_eq!(status, axum::http::StatusCode::SEE_OTHER, "{headers:?}");
    assert_eq!(headers["location"], "/contact.html?from=menu&sent=1", "back to the page it was sent from");
    let rows = get_with(&app, "/admin/d/inbox_send", Some(&s.0)).await.2;
    assert!(rows.contains("林晓") && rows.contains("hello there"), "{rows}");
    let fit = get_with(&app, "/admin/env/fit?end=", Some(&s.0)).await.2;
    assert!(fit.contains("href=\"/admin/d/inbox_send\""), "the admin's data lists it");
    assert!(fit.contains("提交的内容存进「留言」</a>") && !fit.contains("发布以后开始收"), "published, it is said to keep what is sent: {fit}");
    let en = |zh: &str| cms_harness::i18n::tr(cms_harness::i18n::Lang::En, zh).into_owned();
    assert_eq!(en("提交的内容存进「Contact」"), "What is sent with it is kept in “Contact”");
    assert_eq!(en("提交的内容存进「Contact」：发布以后开始收"), "What is sent with it is kept in “Contact”, once published");

    // An address the system does not itself name is still a probe: one no route answers, and one only a pattern does.
    assert_eq!(visit(&app, [203, 0, 113, 3], "POST", "/login.php", "user=a&pass=b").await.0, axum::http::StatusCode::FORBIDDEN);
    assert_eq!(visit(&app, [203, 0, 113, 3], "GET", "/index.html", "").await.0, axum::http::StatusCode::FORBIDDEN, "shut out");
    let mut routes: Value = serde_json::from_str(&draft_of(&app, "_server/routes.json")).unwrap();
    routes.as_array_mut().unwrap().push(json!({ "method": "POST", "path": "/api/*", "fn": "inbox_send" }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "_server/routes.json", "content": routes.to_string(), "note": "加一条" }));
    let described = draft_of(&app, "_server/interface.md") + "\n## POST /api/*\n\n留言的另一个地址。\n";
    ok(&app, &builder(), "write_site_file", json!({ "path": "_server/interface.md", "content": described, "note": "加一条" }));
    publish_all(&app);
    assert_eq!(visit(&app, [203, 0, 113, 4], "POST", "/api/x.php", "name=b").await.0, axum::http::StatusCode::FORBIDDEN);
    assert_eq!(visit(&app, [203, 0, 113, 4], "GET", "/index.html", "").await.0, axum::http::StatusCode::FORBIDDEN, "shut out");
    assert_eq!(visit(&app, [203, 0, 113, 5], "POST", "/send.php", "name=c").await.0, axum::http::StatusCode::SEE_OTHER);
}

/// The pair: a route answers a handed-over form's `/send.php`, and the project's own `send.php`, carried in where
/// every kind comes in, stays held back as server code. The address is the route's; the file is never sent.
#[tokio::test]
async fn a_route_answers_a_form_s_send_php_while_the_file_send_php_stays_held_back() {
    let app = pooled_app();
    open_floor(&app);
    let page = |body: &str| format!("<!DOCTYPE html><html><head><title>T</title></head><body>{body}</body></html>");
    let files = vec![
        ("index.html".to_string(), page("<a href=\"contact.html\">Contact</a>").into_bytes()),
        ("contact.html".to_string(), page("<h2>Contact</h2><form action=\"send.php\" method=\"post\"><input name=\"name\"><button>Send</button></form>").into_bytes()),
        ("send.php".to_string(), b"<?php $pw = 'hunter2'; mail('owner', $_POST['name']); ?>".to_vec()),
    ];
    let out = wrap(&app, &files, false);
    assert!(out["unreached"].as_array().is_some_and(|u| u.iter().any(|u| u["path"] == "send.php")), "{out:#}");
    publish_all(&app);
    assert!(cms_harness::site::held_back(&app.site().read(), cms_harness::site::Mode::Live, "send.php"));
    assert_eq!(visit(&app, [203, 0, 113, 1], "POST", "/send.php", "name=a").await.0, axum::http::StatusCode::SEE_OTHER, "the route answers");
    let (status, _, body) = get_with(&app, "/send.php", None).await;
    assert!(status != axum::http::StatusCode::OK && !body.contains("hunter2"), "the file is not sent: {status} {body}");
}

/// A person moves pages by a folder or an address pattern in one line of the lens, as many as it takes: a page's
/// own line wins, then the longest folder or pattern; a `*` never takes a `/`.
#[test]
fn pages_are_moved_by_a_folder_or_a_pattern_in_one_line() {
    let app = app();
    let mut files = site();
    // Three notes in a folder of their own, shaped as the others.
    for i in 1..=3 {
        let body = format!("<h1>Old note {i}</h1><p class=\"date\">2020-0{i}-1{i}</p><div class=\"text\"><p>Long ago, number {i}.</p></div>");
        files.push((format!("old/note-{i}.html"), layout(&format!("Old note {i}"), "news.html", &body).into_bytes()));
    }
    wrap(&app, &files, false);
    let l = lens(&app);
    let products = family(&l, "Products")["id"].as_str().unwrap().to_string();
    let news = family(&l, "News")["id"].as_str().unwrap().to_string();
    let members = |l: &Value, id: &str, path: &str| {
        let html = cms_harness::site::file(&app.conn(), cms_harness::site::Mode::Preview, path).unwrap().unwrap();
        recognize::family_of(l, "", path, &html).is_some_and(|f| f["id"] == id)
    };
    assert!(members(&l, &news, "old/note-2.html"), "a note wherever it is");

    let mut l = lens(&app);
    l["corrections"]["pages"] = json!({ "item-1*.html": "", "item-10.html": products, "old/": "", "o*/note-3.html": news, "*note-2.html": news });
    ok(&app, &builder(), "write_site_file", json!({ "path": LENS, "content": serde_json::to_string_pretty(&l).unwrap(), "note": "挪页面" }));
    let found = rerun(&app);
    let l = lens(&app);
    let pages = |name: &str| found["families"].as_array().unwrap().iter().find(|f| f["name"] == name).map(|f| f["pages"].clone());
    // item-1, -11 and -12 are out, item-10's own line keeps it in; the old notes' folder is out but for note-3,
    // which a longer line takes; `*note-2.html` takes no page in a folder.
    assert_eq!(pages("Products"), Some(json!(9)), "{found:#}");
    assert!(!members(&l, &products, "item-11.html") && members(&l, &products, "item-10.html") && members(&l, &products, "item-2.html"));
    assert!(!members(&l, &news, "old/note-1.html") && !members(&l, &news, "old/note-2.html") && members(&l, &news, "old/note-3.html"));
    assert_eq!(pages("News"), Some(json!(7)), "{found:#}");
}

/// 网站图片 of a surface is offered where its people look: under the surface in the nav, and on its fit page, not
/// only at an address with `?end=`.
#[tokio::test]
async fn a_surface_s_pictures_are_offered_under_the_surface() {
    let app = app();
    ok(&app, &builder(), "set_end", json!({ "name": "shop", "title": "商店", "note": "建" }));
    let files: Vec<(String, Vec<u8>)> = (1..=4)
        .map(|i| (format!("item-{i}.html"), format!("<!DOCTYPE html><html><head><title>Item {i}</title></head><body><h1>Item {i}</h1><img src=\"p{i}.jpg\"></body></html>").into_bytes()))
        .chain((1..=4).map(|i| (format!("p{i}.jpg"), PNG.to_vec())))
        .collect();
    recognized(&app, "shop", ok(&app, &builder(), "wrap_project", json!({ "end": "shop", "zip_base64": zip_of(&files), "note": "包进来" })));
    let s = admin_session(&app, "builder").await;
    let link = "href=\"/admin/pictures?end=shop\"";
    let home = get_with(&app, "/admin", Some(&s.0)).await.2;
    assert!(home.contains(link), "{home}");
    let pictures = get_with(&app, "/admin/pictures?end=shop", Some(&s.0)).await.2;
    assert!(pictures.contains(&format!("{link} aria-current=\"page\"")) && pictures.contains("p3.jpg"), "{pictures}");
    assert!(get_with(&app, "/admin/env/fit?end=shop", Some(&s.0)).await.2.contains(link), "on its fit page too");
}

/// A small site whose contact page posts a form to `send.php` (with `extra` in it), wrapped and published.
fn contact_site(app: &Shared, extra: &str) -> Vec<(String, Vec<u8>)> {
    let page = |body: &str| format!("<!DOCTYPE html><html><head><title>T</title></head><body>{body}</body></html>");
    let contact = page(&format!("<h2>Contact</h2><form action=\"send.php\" method=\"post\"><p><label>Name</label><input name=\"name\"></p><p><label>Message</label><textarea name=\"message\"></textarea></p>{extra}<button>Send</button></form>"));
    let files = vec![("index.html".to_string(), page("<a href=\"contact.html\">Contact</a>").into_bytes()), ("contact.html".to_string(), contact.into_bytes())];
    wrap(app, &files, false);
    publish_all(app);
    files
}

/// A form posted from `ip` as a browser whose first language is `lang` sends it: the status and the page.
async fn sent(app: &Shared, ip: [u8; 4], lang: &str, form: &str) -> (axum::http::StatusCode, String) {
    use axum::http::header;
    use tower::ServiceExt;
    let mut req = axum::http::Request::post("/send.php")
        .header(header::USER_AGENT, CHROME)
        .header(header::ACCEPT_LANGUAGE, lang)
        .header(header::REFERER, "https://shop.example/contact.html")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(axum::body::Body::from(form.to_string()))
        .unwrap();
    req.extensions_mut().insert(axum::extract::ConnectInfo(std::net::SocketAddr::from((ip, 4000))));
    let resp = cms_harness::api::router(app.clone()).oneshot(req).await.unwrap();
    let status = resp.status();
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    (status, String::from_utf8_lossy(&body).into_owned())
}

/// How many rows the form's table has, live.
fn kept(app: &Shared) -> i64 {
    let rows = ok(app, &builder(), "app_data", json!({ "sql": "SELECT count(*) AS n FROM inbox_send" }));
    rows[0]["n"].as_i64().unwrap_or_else(|| panic!("{rows}"))
}

/// What a handed-over site's form takes is what the server takes from a visitor's own submission (`access`): at
/// most 64 KiB a sending and 20 an hour from one address, refused with a page that says so in the same words; a
/// sending with nothing filled in keeps nothing. A field named like a placeholder of the function is only a name.
#[tokio::test]
async fn a_site_s_form_takes_what_a_visitor_s_own_submission_takes() {
    let app = app();
    contact_site(&app, "<input type=\"hidden\" name=\"lang\" value=\"zh\"><input name=\"a{INSERT}b{FIELDS}\">");
    let ip = |n: u8| [203, 0, 113, n];
    let (s, page) = sent(&app, ip(1), "zh-CN,zh", &format!("name=a&message={}", "x".repeat(64 * 1024))).await;
    assert!(s == axum::http::StatusCode::BAD_REQUEST && page.contains("提交的内容太长了。"), "{s} {page}");
    let (s, page) = sent(&app, ip(1), "en-US,en", &format!("name=a&message={}", "字".repeat(22 * 1024))).await;
    assert!(s == axum::http::StatusCode::BAD_REQUEST && page.contains("The submission is too long."), "counted in bytes: {s} {page}");
    let (s, page) = sent(&app, ip(1), "zh-CN", &format!("name={}", "x".repeat(5 << 20))).await;
    assert!(s == axum::http::StatusCode::BAD_REQUEST && page.contains("提交的内容太长了。"), "5 MiB, refused in its time: {s} {}", &page[..page.len().min(300)]);
    // Nothing a visitor fills in: a hidden field's value is not something sent.
    for empty in ["", "name=&message=", "lang=zh&name=+++&message=%0A"] {
        let (s, page) = sent(&app, ip(2), "zh-CN", empty).await;
        assert!(s == axum::http::StatusCode::BAD_REQUEST && page.contains("什么都没有填写"), "{empty:?}: {s} {page}");
    }
    assert_eq!(kept(&app), 0);
    // A sending just under the size is kept; the odd name is a field like any other.
    let (s, page) = sent(&app, ip(3), "zh-CN", &format!("name=a&a%7BINSERT%7Db%7BFIELDS%7D=odd&message={}", "x".repeat(60 * 1024))).await;
    assert_eq!(s, axum::http::StatusCode::SEE_OTHER, "{page}");
    let odd = ok(&app, &builder(), "app_data", json!({ "sql": "SELECT a_insert_b_fields AS v FROM inbox_send" }));
    assert_eq!(odd, json!([{ "v": "odd" }]));
    // 20 an hour from one address, counted as a visitor's submissions are; the next refused as they are.
    for i in 1..20 {
        assert_eq!(sent(&app, ip(3), "zh-CN", &format!("name=n{i}")).await.0, axum::http::StatusCode::SEE_OTHER, "sending {i}");
    }
    let (s, page) = sent(&app, ip(3), "zh-CN", "name=late").await;
    assert!(s == axum::http::StatusCode::TOO_MANY_REQUESTS && page.contains("提交太频繁：每小时最多 20 次，请过一会儿再试。"), "{s} {page}");
    let (s, page) = sent(&app, ip(3), "en", "name=late").await;
    assert!(s == axum::http::StatusCode::TOO_MANY_REQUESTS && page.contains("at most 20 an hour"), "{s} {page}");
    assert_eq!(sent(&app, ip(4), "zh-CN", "name=other").await.0, axum::http::StatusCode::SEE_OTHER, "another address");
    assert_eq!(kept(&app), 21);
}

/// The rows a function keeps are listed with a short cut of each value, once: a page of 20 rows stays small
/// whatever was sent, and the whole value is on the row's own page.
#[tokio::test]
async fn a_list_of_rows_shows_a_short_cut_of_each_value_once() {
    let app = app();
    contact_site(&app, "");
    let value = "abcdefghij".repeat(6 * 1024);
    for n in 1..=20 {
        assert_eq!(sent(&app, [203, 0, 113, n], "zh-CN", &format!("name={value}&message=hi")).await.0, axum::http::StatusCode::SEE_OTHER, "row {n}");
    }
    let s = admin_session(&app, "builder").await;
    let list = get_with(&app, "/admin/d/inbox_send", Some(&s.0)).await.2;
    assert!(list.len() < 64 * 1024, "20 rows of 60 KiB: {} bytes", list.len());
    assert_eq!(list.matches(&format!("{}…", "abcdefghij".repeat(8))).count(), 20, "80 characters a cell, once");
    let row = get_with(&app, "/admin/d/inbox_send/1", Some(&s.0)).await.2;
    assert!(row.contains(&value) && row.len() < 300 * 1024, "the whole value on its own page: {} bytes", row.len());
}

/// A form's address is answered only while a page of the published site still has that form: taking the page
/// away, taking the form off it, or wrapping the site again without it closes the address with that release, the
/// address is a probe again, and the fit page no longer says what is sent is kept. The form back, it is open again.
#[tokio::test]
async fn a_form_s_address_closes_when_no_published_page_has_the_form() {
    let app = app();
    let files = contact_site(&app, "");
    let s = admin_session(&app, "builder").await;
    let ip = |n: u8| [203, 0, 113, n];
    let kept_said = "提交的内容存进「Contact」</a>";
    assert_eq!(sent(&app, ip(1), "zh-CN", "name=a").await.0, axum::http::StatusCode::SEE_OTHER);
    assert!(get_with(&app, "/admin/env/fit?end=", Some(&s.0)).await.2.contains(kept_said));

    // The page taken away and published.
    ok(&app, &builder(), "delete_site_file", json!({ "path": "contact.html", "note": "删" }));
    publish_all(&app);
    assert_eq!(sent(&app, ip(2), "zh-CN", "name=b").await.0, axum::http::StatusCode::FORBIDDEN, "no page sends it");
    assert!(!get_with(&app, "/admin/env/fit?end=", Some(&s.0)).await.2.contains(kept_said));

    // Wrapped again with it: open again.
    wrap(&app, &files, true);
    publish_all(&app);
    assert_eq!(sent(&app, ip(3), "zh-CN", "name=c").await.0, axum::http::StatusCode::SEE_OTHER, "the page is back");

    // The form taken off its page.
    let bare = "<!DOCTYPE html><html><head><title>T</title></head><body><h2>Contact</h2><p>Write to us.</p></body></html>";
    ok(&app, &builder(), "write_site_file", json!({ "path": "contact.html", "content": bare, "note": "去掉表单" }));
    publish_all(&app);
    assert_eq!(sent(&app, ip(4), "zh-CN", "name=d").await.0, axum::http::StatusCode::FORBIDDEN, "the page no longer has the form");

    // Wrapped again, replacing the project, without the page.
    wrap(&app, &files, true);
    publish_all(&app);
    assert_eq!(sent(&app, ip(5), "zh-CN", "name=e").await.0, axum::http::StatusCode::SEE_OTHER);
    wrap(&app, &files[..1], true);
    publish_all(&app);
    assert_eq!(sent(&app, ip(6), "zh-CN", "name=f").await.0, axum::http::StatusCode::FORBIDDEN, "wrapped again without it");
    assert!(!get_with(&app, "/admin/env/fit?end=", Some(&s.0)).await.2.contains(kept_said));
    assert_eq!(kept(&app), 3);
}

/// A form whose back end cannot be drafted (here the interface text would pass what one file may hold) is said so
/// on the form, and recognizing does not fail for it; a form sent to an address the harness answers itself
/// (uploads, a collection's own form post, the sitemap, robots.txt) is given none.
#[test]
fn a_back_end_that_cannot_be_drafted_is_said_on_its_form() {
    let app = app();
    let page = |body: &str| format!("<!DOCTYPE html><html><head><title>T</title></head><body>{body}</body></html>");
    let form = |to: &str| format!("<form action=\"{to}\" method=\"post\"><input name=\"name\"><button>Send</button></form>");
    let body: String = ["send.php", "/uploads/send", "/news/new", "/sitemap.xml", "/robots.txt"].iter().map(|to| form(to)).collect();
    let described = format!("# 接口说明\n\n{}\n", "说明".repeat(174_700));
    ok(&app, &builder(), "write_site_file", json!({ "path": "_server/interface.md", "content": described, "note": "长的说明" }));
    let out = wrap(&app, &[("index.html".to_string(), page(&body).into_bytes())], false);
    let forms = out["recognized"]["forms"].as_array().unwrap_or_else(|| panic!("{out:#}")).clone();
    let of = |action: &str| forms.iter().find(|f| f["action"] == action).unwrap_or_else(|| panic!("no {action}: {forms:#?}")).clone();
    let send = of("POST /send.php");
    assert!(send["stores_into"].is_null() && send["not_stored"].as_str().is_some_and(|w| w.starts_with("表单没有自动接上：")), "{send:#}");
    for action in ["POST /uploads/send", "POST /news/new", "POST /sitemap.xml", "POST /robots.txt"] {
        let f = of(action);
        assert!(f["stores_into"].is_null() && f["not_stored"].is_null(), "{f:#}");
    }
    assert!(!ok(&app, &builder(), "list_pending", json!({})).to_string().contains("inbox_"), "nothing of a back end drafted");
}

/// A form is read where the door is kept open as recognizing reads it, however its address is written on the
/// page; one in the layout of many pages is recorded on a few of them, marked so, and kept open.
#[tokio::test]
async fn a_form_written_any_way_keeps_its_address_open() {
    let page = |body: &str| format!("<!DOCTYPE html><html><head><title>T</title></head><body>{body}</body></html>");
    for (at, form) in [
        ("contact.html", "<FORM METHOD=POST ACTION=send.php><INPUT NAME=name></FORM>"),
        ("contact.html", "<form method=\"post\" action=\"/send.php\"><input name=\"name\"></form>"),
        ("contact.html", "<form method=\"post\" action=\"./send.php\"><input name=\"name\"></form>"),
        ("contact.html", "<form method=\"post\" action=\"send.php?x=1#top\"><input name=\"name\"></form>"),
        ("sub/contact.html", "<form method=\"post\" action=\"../send.php\"><input name=\"name\"></form>"),
    ] {
        let app = app();
        wrap(&app, &[("index.html".to_string(), page("<p>Home</p>").into_bytes()), (at.to_string(), page(form).into_bytes())], false);
        publish_all(&app);
        assert_eq!(sent(&app, [203, 0, 113, 1], "zh-CN", "name=a").await.0, axum::http::StatusCode::SEE_OTHER, "{at}: {form}");
    }
    let app = app();
    let files: Vec<(String, Vec<u8>)> = (0..30).map(|i| (format!("p{i}.html"), page(&format!("<h1>Page {i}</h1><form method=\"post\" action=\"/send.php\"><input name=\"name\"></form>")).into_bytes())).collect();
    wrap(&app, &files, false);
    publish_all(&app);
    let l = lens(&app);
    let h = &l["inboxes"][0];
    assert_eq!((h["pages"].as_array().map(Vec::len), &h["more"]), (Some(20), &json!(true)), "{h:#}");
    assert_eq!(sent(&app, [203, 0, 113, 2], "zh-CN", "name=a").await.0, axum::http::StatusCode::SEE_OTHER);
}
