//! What recognizing gives on sites written the ways the stage 1 review found it reading wrongly: addresses from
//! a surface's root and without an extension, pictures in a folder whose name starts with `_`, the same links on
//! every page, page types that share a large frame or differ only by a class of their own, a frame that grows, a
//! lens that would be over a megabyte, values with or without pages of their own, the bytes of a listed picture.
//! Every site here is made up by the test.

mod common;

use base64::Engine;
use cms_harness::recognize::{self, LENS};
use cms_harness::Shared;
use common::*;
use serde_json::{json, Value};
use sha2::Digest;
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

/// `files` wrapped into surface `end` of the site, made first when it is not the site itself.
fn wrap_into(app: &Shared, end: &str, files: &[(String, String)]) -> Value {
    if !end.is_empty() && ok(app, &reader(), "list_ends", json!({})).as_array().unwrap().iter().all(|e| e["name"] != end) {
        ok(app, &builder(), "set_end", json!({ "name": end, "title": end, "note": "建" }));
    }
    let entries: Vec<(String, Vec<u8>)> = files.iter().map(|(p, s)| (p.clone(), if p.ends_with(".png") || p.ends_with(".jpg") { PNG.to_vec() } else { s.clone().into_bytes() })).collect();
    recognized(app, end, ok(app, &builder(), "wrap_project", json!({ "end": end, "zip_base64": zip_of(&entries), "replace": false, "note": "包进来" })))
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n....";

fn read(app: &Shared, end: &str) -> Value {
    ok(app, &reader(), "read_recognized", json!({ "end": end, "rows": 200 }))
}

fn lens(app: &Shared) -> Value {
    serde_json::from_str(&cms_harness::site::file(&app.conn(), cms_harness::site::Mode::Preview, LENS).unwrap().expect("a lens")).unwrap()
}

fn put_lens(app: &Shared, l: &Value) {
    ok(app, &builder(), "write_site_file", json!({ "path": LENS, "content": serde_json::to_string_pretty(l).unwrap(), "note": "改" }));
}

fn list<'a>(seen: &'a Value, name: &str) -> &'a Value {
    seen["lists"].as_array().unwrap().iter().find(|l| l["name"] == name).unwrap_or_else(|| panic!("no list {name}: {seen:#}"))
}

fn picture<'a>(seen: &'a Value, path: &str) -> &'a Value {
    seen["pictures"].as_array().unwrap().iter().find(|p| p["path"] == path).unwrap_or_else(|| panic!("no picture {path}: {}", seen["pictures"]))
}

/// A page of the made-up shop: its navigation, stylesheet and pictures named by `link` (how the site writes the
/// address of `path`, e.g. from its root and without `.html`).
fn shop_page(link: &dyn Fn(&str) -> String, title: &str, body: &str) -> String {
    let nav: String = [("index.html", "Home"), ("products.html", "Products"), ("news.html", "News"), ("about.html", "About")].iter().map(|(p, w)| format!("<a href=\"{}\">{w}</a>", link(p))).collect();
    format!(
        "<!DOCTYPE html><html><head><title>{title}</title><link rel=\"stylesheet\" href=\"{}\"></head><body><header><nav class=\"top\">{nav}</nav></header><main>{body}</main><footer><p>Example Shop</p></footer></body></html>",
        link("css/site.css")
    )
}

/// The made-up shop, its addresses written by `link`, its pictures in folder `pics`: a home page, 12 products and
/// their list, 6 news pages and theirs, an about page with a form, a stylesheet with a picture.
fn shop(link: &dyn Fn(&str) -> String, pics: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = vec![];
    out.push(("index.html".into(), shop_page(link, "Home", &format!("<img class=\"hero\" src=\"{}\"><p>Welcome.</p>", link(&format!("{pics}/hero.jpg"))))));
    let cards: String = (1..=12).map(|i| format!("<li class=\"card\"><a href=\"{}\"><img src=\"{}\"><h3>Widget {i}</h3></a></li>", link(&format!("item-{i}.html")), link(&format!("{pics}/w{i}.jpg")))).collect();
    out.push(("products.html".into(), shop_page(link, "Products", &format!("<h1>Products</h1><ul class=\"cards\">{cards}</ul>"))));
    for i in 1..=12 {
        let body = format!("<h1>Widget {i}</h1><img class=\"cover\" src=\"{}\"><p class=\"price\">{}</p><div class=\"body\"><p>Widget {i} is made by hand.</p></div>", link(&format!("{pics}/w{i}.jpg")), 100 + i);
        out.push((format!("item-{i}.html"), shop_page(link, &format!("Widget {i}"), &body)));
    }
    let notes: String = (1..=6).map(|i| format!("<li><a href=\"{}\">Note {i}</a></li>", link(&format!("news-{i}.html")))).collect();
    out.push(("news.html".into(), shop_page(link, "News", &format!("<h1>News</h1><ul class=\"notes\">{notes}</ul>"))));
    for i in 1..=6 {
        let body = format!("<h1>Note {i}</h1><p class=\"date\">2025-0{i}-1{i}</p><div class=\"text\"><p>Something happened, number {i}.</p></div>");
        out.push((format!("news-{i}.html"), shop_page(link, &format!("Note {i}"), &body)));
    }
    let form = "<form action=\"/contact.php\" method=\"post\"><input name=\"name\"><textarea name=\"message\"></textarea><button>Send</button></form>";
    out.push(("about.html".into(), shop_page(link, "About", &format!("<h1>About</h1><p>We sell things.</p>{form}"))));
    out.push(("css/site.css".into(), format!("body {{ background: url({}) }}", link(&format!("{pics}/bg.png")))));
    for p in ["hero.jpg", "bg.png", "unused.png"].map(String::from).into_iter().chain((1..=12).map(|i| format!("w{i}.jpg"))) {
        out.push((format!("{pics}/{p}"), String::new()));
    }
    out
}

/// How a build tool writes an address: from the root, a page without `.html`, the home page as `/`.
fn from_root(path: &str) -> String {
    match path {
        "index.html" => "/".into(),
        p if p.ends_with(".html") => format!("/{}", p.trim_end_matches(".html")),
        p => format!("/{p}"),
    }
}

/// Finding 5: in a surface, an address from the root is under the surface's folder, as serving reads it, and a
/// page's address needs no `.html`. Pictures, the rows that show them, the links between pages (the navigation
/// naming the lists, the list pages) and forms are found as in the site itself.
#[test]
fn addresses_from_a_surfaces_root_and_without_an_extension_are_read_as_serving_reads_them() {
    for end in ["", "shop"] {
        let app = app();
        let wrapped = wrap_into(&app, end, &shop(&from_root, "img"));
        assert!(wrapped["recognized"]["error"].is_null(), "{}", wrapped["recognized"]);
        let seen = read(&app, end);
        let at = |p: &str| if end.is_empty() { p.to_string() } else { format!("{end}/{p}") };
        let products = list(&seen, "Products");
        assert_eq!(products["pages"], 12, "named by its navigation link, so the links between pages are read: {end:?} {seen:#}");
        assert_eq!(list(&seen, "News")["pages"], 6, "{end:?} {seen:#}");
        let w3 = picture(&seen, &at("img/w3.jpg"));
        assert_eq!(w3["used_by"].as_array().map(|u| u.iter().map(|x| x["page"].as_str().unwrap()).collect::<Vec<_>>()), Some(vec![at("item-3.html").as_str()]), "{end:?} {w3}");
        assert_eq!(w3["on_pages"], 2, "the product and the list: {end:?} {w3}");
        assert_eq!(picture(&seen, &at("img/bg.png"))["stylesheets"], json!([at("css/site.css")]), "{end:?}");
        assert_eq!(picture(&seen, &at("img/unused.png"))["on_pages"], 0, "{end:?}");
        assert_eq!(seen["forms"][0]["to"], "/contact.php", "the back end answers it: {end:?} {}", seen["forms"]);
        assert_eq!(seen["forms"][0]["elsewhere"], false, "{end:?}");
    }
}

/// Finding 11: a build's pictures in `_astro/` (or `_next/`, `_nuxt/`) are served, so they are listed and found in
/// the rows; only what serving never answers (the back end's files, functions) is left out.
#[test]
fn pictures_in_a_folder_whose_name_starts_with_an_underscore_are_listed() {
    let app = app();
    let mut files = shop(&|p: &str| p.to_string(), "_astro");
    files.push(("_next/static/media/logo.png".into(), String::new()));
    files[0].1 = files[0].1.replace("<p>Welcome.</p>", "<p>Welcome.</p><img src=\"_next/static/media/logo.png\">");
    wrap_into(&app, "", &files);
    let seen = read(&app, "");
    let w3 = picture(&seen, "_astro/w3.jpg");
    assert_eq!(w3["used_by"][0]["page"], "item-3.html", "{w3}");
    assert_eq!(picture(&seen, "_next/static/media/logo.png")["on_pages"], 1);
    assert_eq!(seen["picture_count"], 16, "{}", seen["pictures"]);
    let cover = list(&seen, "Products")["fields"].as_array().unwrap().iter().find(|f| f["kind"] == "picture").cloned().unwrap();
    assert_eq!(list(&seen, "Products")["rows"][0]["values"][cover["id"].as_str().unwrap()], "_astro/w1.jpg");
}

/// News pages that each say "hot products" with links to the same four products.
fn with_hot_box(files: &mut [(String, String)], related: bool) {
    for (path, text) in files.iter_mut() {
        if let Some(n) = path.strip_prefix("news-").and_then(|r| r.strip_suffix(".html")).and_then(|n| n.parse::<usize>().ok()) {
            let picked: Vec<usize> = if related { (0..3).map(|k| (n * 3 + k) % 12 + 1).collect() } else { vec![1, 2, 3, 4] };
            let links: String = picked.iter().map(|i| format!("<li><a href=\"item-{i}.html\">Widget {i}</a></li>")).collect();
            *text = text.replace("</main>", &format!("<aside class=\"hot\"><ul>{links}</ul></aside></main>"));
        }
    }
}

/// Finding 6: the same few links on every page of a family (a "hot products" box) do not make it a list page of
/// another, and a person can say a family is no list page when the links do differ.
#[test]
fn the_same_links_on_every_page_make_no_list_page_and_a_person_can_undo_one() {
    let app = app();
    let mut files = shop(&|p: &str| p.to_string(), "img");
    with_hot_box(&mut files, false);
    wrap_into(&app, "", &files);
    let seen = read(&app, "");
    let news = list(&seen, "News");
    assert_eq!(news["pages"], 6, "{seen:#}");
    assert!(news["fields"].as_array().unwrap().iter().any(|f| f["kind"] == "date"), "{news:#}");

    // Three different products on each: the recognizer takes the news for list pages; a person says they are not.
    let other = app_with(&{
        let mut f = shop(&|p: &str| p.to_string(), "img");
        with_hot_box(&mut f, true);
        f
    });
    let mut l = lens(&other);
    let called = l["families"].as_array().unwrap().iter().find(|f| f["listing_of"].is_string() && f["address"] == "news-#.html").cloned().unwrap_or_else(|| panic!("taken for list pages: {l:#}"));
    l["corrections"]["families"][called["id"].as_str().unwrap()] = json!({ "listing_of": false });
    put_lens(&other, &l);
    recognize::run(&other.site(), &other.conn(), &builder(), "", "不是列表页").unwrap();
    let news = list(&read(&other, ""), "News").clone();
    assert_eq!(news["pages"], 6);
    assert!(news["fields"].as_array().unwrap().iter().any(|f| f["kind"] == "date"), "{news:#}");
}

fn app_with(files: &[(String, String)]) -> Shared {
    let app = app();
    wrap_into(&app, "", files);
    app
}

/// A frame of 40 elements every page has.
fn frame(body: &str) -> String {
    let parts: String = (0..36).map(|k| format!("<div class=\"f-{}{}\"><span>x</span></div>", (b'a' + (k / 6) as u8) as char, (b'a' + (k % 6) as u8) as char)).collect();
    format!("<!DOCTYPE html><html><head><title>t</title></head><body><header>{parts}</header><main>{body}</main><footer><p>f</p></footer></body></html>")
}

fn product(i: usize, extra: &str) -> String {
    frame(&format!("<article class=\"product\"><h1>Teapot {i}</h1><p class=\"price\">{}</p><p class=\"sku\">T-{i}</p><div class=\"desc\"><p>Teapot {i} holds tea.</p></div>{extra}</article>", 20 + i))
}

fn note(i: usize) -> String {
    frame(&format!("<article class=\"note\"><h1>Note {i}</h1><p class=\"date\">2025-03-{:02}</p><div class=\"text\"><p>Note {i} says something.</p></div></article>", i % 28 + 1))
}

/// An optional block of four elements, fewer than a product's own six: a block larger than what a page type has of
/// its own splits it (`SAME`), and a person puts the pages back together.
const OPTIONAL: &str = "<section class=\"more\"><h2>More</h2><ul class=\"specs\"><li>a</li></ul></section>";

/// A page of one of two types made of the same parts, as a generated export's product and news pages are: the news
/// page (`goods` false) has the product page's parts less its parameters, its thumbnails and its form, plus a date.
fn kin(i: usize, goods: bool) -> String {
    let (date, thumbs, params, ask) = if goods {
        ("", "<ul class=\"thumbs\"><li><img src=\"t.png\"></li></ul>", format!("<ul class=\"params\"><li><span>Size</span> {i} cm</li></ul>"), "<div class=\"ask\"><h2>Ask</h2><form class=\"inquiry\"><p><label>Name</label><input name=\"n\"><textarea name=\"m\"></textarea><button>Send</button></p></form></div>")
    } else {
        ("<p class=\"date\">2025-03-01</p>", "", String::new(), "")
    };
    frame(&format!("<article class=\"item\"><div class=\"crumb\"><a href=\"index.html\">Home</a></div><h1 class=\"title\">Thing {i}</h1>{date}<div class=\"gallery\"><div class=\"big\"><img src=\"b.png\"></div>{thumbs}</div>{params}<div class=\"content\"><p>Thing {i} is told of.</p></div>{ask}</article>"))
}

fn families_of(app: &Shared) -> Vec<(String, u64)> {
    let seen = read(app, "");
    let mut out: Vec<(String, u64)> = seen["lists"].as_array().unwrap().iter().map(|l| (l["address"].as_str().unwrap().to_string(), l["pages"].as_u64().unwrap())).collect();
    out.sort();
    out
}

/// Finding 8: two page types that share a large frame stay two lists, also when one is made of the other's parts
/// less a block plus one; one type whose pages differ by an optional block smaller than its own part stays one; a
/// class each page has for itself (`p-teapot`, `post-12`) splits nothing.
#[test]
fn page_types_are_told_apart_by_their_own_parts_not_by_their_frame() {
    let home = ("index.html".to_string(), frame("<section class=\"welcome\"><p>Hello</p></section>"));
    let mut two: Vec<(String, String)> = vec![home.clone()];
    two.extend((1..=30).map(|i| (format!("product-{i}.html"), product(i, ""))));
    two.extend((1..=20).map(|i| (format!("note-{i}.html"), note(i))));
    assert_eq!(families_of(&app_with(&two)), [("note-#.html".to_string(), 20), ("product-#.html".to_string(), 30)], "two types");

    let mut kins: Vec<(String, String)> = vec![home.clone()];
    kins.extend((1..=30).map(|i| (format!("goods-{i}.html"), kin(i, true))));
    kins.extend((1..=10).map(|i| (format!("story-{i}.html"), kin(i, false))));
    assert_eq!(families_of(&app_with(&kins)), [("goods-#.html".to_string(), 30), ("story-#.html".to_string(), 10)], "two types of one kit of parts");

    let mut twin: Vec<(String, String)> = vec![home.clone()];
    twin.extend((1..=30).map(|i| (format!("product-{i}.html"), product(i, if i % 2 == 0 { OPTIONAL } else { "" }))));
    assert_eq!(families_of(&app_with(&twin)), [("product-#.html".to_string(), 30)], "one type with an optional block");

    let mut own: Vec<(String, String)> = vec![home];
    let slugs = ["teapot", "cup", "bowl", "plate", "vase", "jug", "mug", "tray"];
    own.extend(slugs.iter().enumerate().map(|(i, s)| (format!("{s}.html"), product(i, "").replace("<body>", &format!("<body class=\"p-{s}\">")))));
    own.extend((1..=150).map(|i| (format!("post-{i}.html"), note(i).replace("<article class=\"note\">", &format!("<article class=\"note post-{i}\">")))));
    let found = families_of(&app_with(&own));
    let mut sizes: Vec<u64> = found.iter().map(|(_, n)| *n).collect();
    sizes.sort_unstable_by(|a, b| b.cmp(a));
    assert_eq!(sizes, [150, 8], "{found:?}");
}

/// Finding 9: a person's correction is never dropped or left unapplied without a word. A list keeps its id (and so
/// its corrections) when its frame grows by more than a fifth; a correction of a list that is gone is kept and
/// shown; a page a person put into a list that is gone stays in the list it is found in.
#[test]
fn a_persons_corrections_follow_their_list_or_are_shown_when_it_is_gone() {
    let app = app();
    let files = shop(&|p: &str| p.to_string(), "img");
    wrap_into(&app, "", &files);
    let mut l = lens(&app);
    let products = l["families"].as_array().unwrap().iter().find(|f| f["name"] == "Products").unwrap().clone();
    let id = products["id"].as_str().unwrap().to_string();
    let price = products["fields"].as_array().unwrap().iter().find(|f| f["kind"] == "number").unwrap()["id"].as_str().unwrap().to_string();
    l["corrections"]["families"][&id] = json!({ "name": "Goods", "fields": { price.clone(): { "name": "Cost" } } });
    l["corrections"]["families"]["gone-1234"] = json!({ "name": "Old list" });
    l["corrections"]["pages"]["item-5.html"] = json!("gone-5678");
    put_lens(&app, &l);

    // Every page's frame grows by 30 elements: more than a fifth of what it was.
    let grown: String = (0..30).map(|k| format!("<span class=\"grown-{}{}\">.</span>", (b'a' + (k / 26) as u8) as char, (b'a' + (k % 26) as u8) as char)).collect();
    let more: Vec<(String, String)> = files.iter().map(|(p, s)| (p.clone(), if p.ends_with(".html") { s.replace("<header>", &format!("<header><div class=\"grown\">{grown}</div>")) } else { s.clone() })).collect();
    let wrapped = wrap_into(&app, "", &more);
    let after = lens(&app);
    let goods = after["families"].as_array().unwrap().iter().find(|f| f["id"] == id.as_str()).unwrap_or_else(|| panic!("the list keeps its id: {after:#}"));
    assert_eq!(goods["name"], "Goods", "{goods:#}");
    let seen = read(&app, "");
    let goods = list(&seen, "Goods");
    assert!(goods["fields"].as_array().unwrap().iter().any(|f| f["name"] == "Cost"), "{goods:#}");
    assert!(goods["rows"].as_array().unwrap().iter().any(|r| r["page"] == "item-5.html"), "a page put into a list that is gone stays where it is found: {goods:#}");
    let orphaned = &seen["orphaned"];
    assert!(orphaned.to_string().contains("gone-1234") && orphaned.to_string().contains("Old list"), "{orphaned}");
    assert!(orphaned.to_string().contains("item-5.html"), "{orphaned}");
    assert!(wrapped["recognized"]["orphaned"].to_string().contains("gone-1234"), "{}", wrapped["recognized"]);
    assert_eq!(after["corrections"]["families"]["gone-1234"]["name"], "Old list", "kept in the lens");
}

/// Finding 10: a lens over a megabyte (here 60 page types of 3,000 elements each) is no error: the lists,
/// pictures and forms come back, and the answer says why the lens was not kept; so does `read_recognized` after
/// it (`last_run`), whether or not the wrap waited for it.
#[test]
fn a_lens_over_a_megabyte_still_gives_the_pictures_and_forms() {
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
    let mut files: Vec<(String, String)> = vec![("index.html".into(), "<!DOCTYPE html><html><body><img src=\"logo.png\"><form action=\"/ask.php\" method=\"post\"><input name=\"q\"></form></body></html>".into())];
    files.push(("logo.png".into(), String::new()));
    for t in 0..60 {
        let skeleton: String = (0..3000).map(|k| format!("<i class=\"{}-{}\"></i>", word(t), word(k))).collect();
        for i in 0..3 {
            files.push((format!("{}-{i}.html", word(t)), format!("<!DOCTYPE html><html><body><img src=\"logo.png\"><h1>{} {i}</h1>{skeleton}</body></html>", word(t))));
        }
    }
    let app = app();
    let wrapped = wrap_into(&app, "", &files);
    let found = &wrapped["recognized"];
    assert!(found["error"].is_null(), "{found}");
    assert!(found["not_kept"].as_str().is_some_and(|s| s.contains("1 MB") || s.contains("1MB")), "{found}");
    assert_eq!(found["pictures"]["files"], 1, "{found}");
    assert_eq!(found["forms"][0]["to"], "/ask.php", "{found}");
    assert!(found["families"].as_array().is_some_and(|f| f.len() >= 60), "{}", found["families"].as_array().map_or(0, Vec::len));
    // Whoever did not wait for the wrap reads it afterwards: the lens is not drafted, and why.
    let seen = ok(&app, &reader(), "read_recognized", json!({ "rows": 1 }));
    assert_eq!((&seen["recognizing"], &seen["last_run"]["not_kept"]), (&Value::Null, &found["not_kept"]), "{}", seen["last_run"]);
    assert!(cms_harness::site::file(&app.conn(), cms_harness::site::Mode::Preview, LENS).unwrap().is_none(), "a lens over 1 MB is not kept");
}

/// The choice rule: a field is a fixed choice only when the site shows its values as a closed set, each value with
/// a page of its own; a few values that repeat with no such page are text, the values seen kept as suggestions.
#[test]
fn a_field_is_a_choice_only_when_each_value_has_a_page_of_its_own() {
    let woods = ["Oak", "Maple", "Ash"];
    let rooms = ["Kitchen", "Hall"];
    let mut files: Vec<(String, String)> = vec![];
    let page = |body: &str| format!("<!DOCTYPE html><html><body><nav class=\"top\"><a href=\"index.html\">Home</a><a href=\"kitchen.html\">Kitchen</a><a href=\"hall.html\">Hall</a></nav><main>{body}</main></body></html>");
    files.push(("index.html".into(), page("<p>Hi</p>")));
    for room in rooms {
        let cards: String = (1..=12).filter(|i| rooms[i % 2] == room).map(|i| format!("<li><a href=\"item-{i}.html\">Chair {i}</a></li>")).collect();
        files.push((format!("{}.html", room.to_lowercase()), page(&format!("<h1>{room}</h1><ul class=\"cards\">{cards}</ul>"))));
    }
    for i in 1..=12 {
        let body = format!(
            "<h1>Chair {i}</h1><div class=\"room\"><a href=\"{}.html\">{}</a></div><table class=\"spec\"><tr><td>Wood:</td><td>{}</td></tr></table><div class=\"price\">{}</div>",
            rooms[i % 2].to_lowercase(),
            rooms[i % 2],
            woods[i % 3],
            50 + i
        );
        files.push((format!("item-{i}.html"), page(&body)));
    }
    let app = app_with(&files);
    let l = lens(&app);
    let chairs = l["families"].as_array().unwrap().iter().find(|f| f["address"] == "item-#.html").unwrap_or_else(|| panic!("{l:#}"));
    let field = |name: &str| chairs["fields"].as_array().unwrap().iter().find(|f| f["name"] == name || f["role"] == name).cloned().unwrap_or_else(|| panic!("no {name}: {chairs:#}"));
    let wood = field("Wood");
    assert_eq!(wood["kind"], "text", "{wood:#}");
    assert_eq!(wood["values"], json!(["Ash", "Maple", "Oak"]), "{wood:#}");
    let room = field("category");
    assert_eq!(room["kind"], "choice", "{room:#}");
    assert_eq!(room["values"], json!(["Hall", "Kitchen"]), "{room:#}");
}

/// Each picture `read_recognized` lists carries the SHA-256 and size of its bytes, whether they are kept in its row
/// or by reference.
#[test]
fn each_listed_picture_says_the_hash_and_size_of_its_bytes() {
    let app = app();
    wrap_into(&app, "", &shop(&|p: &str| p.to_string(), "img"));
    let sys = app.site();
    let other: Vec<u8> = (0..3000).map(|i| (i % 251) as u8).collect();
    let hash = hex::encode(sha2::Sha256::digest(&other));
    let at = cms_harness::site::blob_path(&sys.site_files(), &cms_harness::site::BlobHash::parse(&hash).unwrap());
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::write(&at, &other).unwrap();
    sys.conn().execute("UPDATE site_files SET draft = ?1 WHERE path = 'img/w2.jpg'", [json!({ "blob": hash, "size": other.len() }).to_string()]).unwrap();
    let seen = read(&app, "");
    let w1 = picture(&seen, "img/w1.jpg");
    assert_eq!((w1["sha256"].as_str(), w1["size"].as_u64()), (Some(hex::encode(sha2::Sha256::digest(PNG)).as_str()), Some(PNG.len() as u64)), "{w1}");
    let w2 = picture(&seen, "img/w2.jpg");
    assert_eq!((w2["sha256"].as_str(), w2["size"].as_u64()), (Some(hash.as_str()), Some(3000)), "{w2}");
}

/// A page of a made-up site in two languages, Chinese at the root and English under `en/`: its navigation and
/// footer in `lang`, `title` as written.
fn two_page(lang: &str, title: &str, body: &str) -> String {
    let (home, things, about, contact, site) = if lang == "en" { ("Home", "Things", "About us", "Contact", "Fieldstone Pottery") } else { ("首页", "器物", "关于我们", "联系我们", "田石陶坊") };
    format!(
        "<!DOCTYPE html><html lang=\"{lang}\"><head><title>{title}</title></head><body><header><ul class=\"nav\"><li><a href=\"index.html\">{home}</a></li><li><a href=\"things.html\">{things}</a></li><li><a href=\"about.html\">{about}</a></li><li><a href=\"contact.html\">{contact}</a></li></ul></header><main>{body}</main><footer><p>{site}</p></footer></body></html>"
    )
}

/// The two-language site: a home page, 8 things and their list (in the navigation), 12 posts at addresses of no
/// common word and the 3 pages that list them (not in the navigation, each headed "Journal"), an about page and a
/// contact page with a form; every title but the home page's ends with the site's name.
fn two_languages() -> Vec<(String, String)> {
    let mut out = vec![];
    for lang in ["zh", "en"] {
        let en = lang == "en";
        let (dir, up, site) = if en { ("en/", "../", "Fieldstone Pottery") } else { ("", "", "田石陶坊") };
        let t = |s: &str| format!("{s} - {site}");
        let (thing, things, journal, about, contact) = if en { ("Thing", "Things", "Journal", "About us", "Contact") } else { ("器物", "器物", "手记", "关于我们", "联系我们") };
        out.push((format!("{dir}index.html"), two_page(lang, site, "<section class=\"hello\"><p>Welcome</p></section>")));
        let cards: String = (1..=8).map(|i| format!("<li><a href=\"thing-{i}.html\">{thing} {i}</a></li>")).collect();
        out.push((format!("{dir}things.html"), two_page(lang, &t(things), &format!("<h1 class=\"title\">{things}</h1><ul class=\"cards\">{cards}</ul>"))));
        for i in 1..=8 {
            let body = format!("<div class=\"thing\"><img class=\"cover\" src=\"{up}img/t{i}.png\"><p class=\"price\">{}</p><div class=\"about\"><p>{thing} {i} is thrown by hand.</p></div></div>", 40 + i);
            out.push((format!("{dir}thing-{i}.html"), two_page(lang, &t(&format!("{thing} {i}")), &body)));
        }
        let slugs = ["spring-firing", "glaze-notes", "wood-ash", "new-kiln", "clay-trip", "open-day", "summer-sale", "slip-work", "tea-bowls", "kiln-repair", "first-snow", "year-end"];
        for (k, slug) in slugs.iter().enumerate() {
            let body = format!("<article class=\"post\"><h2 class=\"ph\">Post {k}</h2><p class=\"when\">2024-0{}-1{}</p><div class=\"words\"><p>Post {k} tells of {slug}.</p></div></article>", k % 9 + 1, k % 9);
            out.push((format!("{dir}{slug}.html"), two_page(lang, &t(&format!("Post {k}")), &body)));
        }
        for n in 0..3 {
            let items: String = slugs[n * 4..n * 4 + 4].iter().map(|s| format!("<li><a href=\"{s}.html\">{s}</a></li>")).collect();
            out.push((format!("{dir}journal-{}.html", n + 1), two_page(lang, &t(journal), &format!("<h1 class=\"title\">{journal}</h1><ul class=\"posts\">{items}</ul>"))));
        }
        out.push((format!("{dir}about.html"), two_page(lang, &t(about), &format!("<h1 class=\"title\">{about}</h1><div class=\"content\"><p>We make pots.</p><p>Since 1990.</p></div>"))));
        let form = "<form class=\"ask\" action=\"/ask.php\" method=\"post\"><p><label>Name</label><input name=\"n\"></p><textarea name=\"m\"></textarea><button>Send</button></form>";
        out.push((format!("{dir}contact.html"), two_page(lang, &t(contact), &format!("<h1 class=\"title\">{contact}</h1><div class=\"content\"><p>Write to us.</p></div>{form}"))));
    }
    out.extend((1..=8).map(|i| (format!("img/t{i}.png"), String::new())));
    out
}

/// A list is named in its pages' own language, by the site's words: its navigation link, else the heading of the
/// pages that list it; the pages of their own the navigation links to (about, contact) are one list, named for
/// what they are; and a title is shown without the site's name that most titles end with.
#[test]
fn lists_are_named_in_the_sites_language_and_titles_lose_the_sites_name() {
    let app = app();
    wrap_into(&app, "", &two_languages());
    let seen = read(&app, "");
    let names = |lang: &str| -> Vec<String> {
        let mut n: Vec<String> = seen["lists"].as_array().unwrap().iter().filter(|l| l["lang"] == lang).map(|l| l["name"].as_str().unwrap().to_string()).collect();
        n.sort();
        n
    };
    assert_eq!(names("en"), ["Journal", "Pages", "Things"], "{seen:#}");
    assert_eq!(names("zh"), ["器物", "手记", "页面"], "{seen:#}");
    let of = |lang: &str, name: &str| seen["lists"].as_array().unwrap().iter().find(|l| l["lang"] == lang && l["name"] == name).unwrap_or_else(|| panic!("no {lang} {name}: {seen:#}")).clone();
    let pages = of("en", "Pages");
    let rows: Vec<&str> = pages["rows"].as_array().unwrap().iter().map(|r| r["page"].as_str().unwrap()).collect();
    assert_eq!(rows, ["en/about.html", "en/contact.html"], "{pages:#}");
    let title_of = |list: &Value, page: &str| -> Value {
        let id = list["fields"].as_array().unwrap().iter().find(|f| f["role"] == "title").unwrap_or_else(|| panic!("no title: {list:#}"))["id"].as_str().unwrap().to_string();
        list["rows"].as_array().unwrap().iter().find(|r| r["page"] == page).unwrap_or_else(|| panic!("no {page}: {list:#}"))["values"][&id].clone()
    };
    assert_eq!(title_of(&pages, "en/about.html"), "About us");
    assert_eq!(title_of(&of("en", "Things"), "en/thing-3.html"), "Thing 3", "the site's name is taken off");
    assert_eq!(title_of(&of("zh", "器物"), "thing-3.html"), "器物 3");
    assert_eq!(of("zh", "页面")["pages"], 2);
}

/// An English shop of teapots, about and contact pages, every title ending with `end`; each teapot's title also
/// says its section (` - Teapots`).
fn teapots(end: &str) -> Vec<(String, String)> {
    let page = |title: &str, body: &str| format!("<!DOCTYPE html><html lang=\"en\"><head><title>{title}</title></head><body><nav><a href=\"index.html\">Home</a><a href=\"teapots.html\">Teapots</a><a href=\"about.html\">About</a><a href=\"contact.html\">Contact</a></nav><main>{body}</main></body></html>");
    let mut out = vec![("index.html".to_string(), page(&format!("Home{end}"), "<h2>Welcome</h2>"))];
    let list: String = (1..=9).map(|i| format!("<a href=\"teapot-{i}.html\">Teapot {i}</a>")).collect();
    out.push(("teapots.html".into(), page(&format!("Teapots{end}"), &list)));
    for i in 1..=9 {
        out.push((format!("teapot-{i}.html"), page(&format!("Kyusu {i} - Teapots{end}"), &format!("<div class=\"spec\"><p class=\"price\">{}</p><p class=\"about\">Thrown on the wheel, number {i}.</p></div>", 20 + i))));
    }
    out.push(("about.html".into(), page(&format!("About us{end}"), "<h1 class=\"title\">About us</h1><div class=\"content\"><p>We make teapots.</p></div>")));
    out.push(("contact.html".into(), page(&format!("Contact{end}"), "<h1 class=\"title\">Contact</h1><div class=\"content\"><p>Write to us.</p></div>")));
    out
}

/// The site's name is the end the titles of every kind of page share: the words of a section that most titles end
/// with stay, and so do the words one list's titles end with on a site that names itself nowhere.
#[test]
fn the_sites_name_is_the_end_every_kind_of_page_shares() {
    for (end, kyusu) in [(" - Clay Hall", "Kyusu 3 - Teapots"), ("", "Kyusu 3 - Teapots")] {
        let app = app();
        wrap_into(&app, "", &teapots(end));
        let seen = read(&app, "");
        let title_of = |name: &str, page: &str| -> Value {
            let list = list(&seen, name);
            let id = list["fields"].as_array().unwrap().iter().find(|f| f["role"] == "title").unwrap_or_else(|| panic!("no title: {list:#}"))["id"].as_str().unwrap().to_string();
            list["rows"].as_array().unwrap().iter().find(|r| r["page"] == page).unwrap_or_else(|| panic!("no {page}: {list:#}"))["values"][&id].clone()
        };
        assert_eq!(title_of("Teapots", "teapot-3.html"), kyusu, "ending {end:?}");
        assert_eq!(title_of("Pages", "about.html"), "About us", "ending {end:?}");
    }
}

/// A person moves pages a list holds wrongly into a list of their own (`made`): it is there under the id they gave,
/// with the pages they put in it and its fields, and stays when the site is recognized again. A list they made
/// whose pages are all gone is kept and shown.
#[test]
fn a_person_can_move_pages_out_into_a_list_of_their_own() {
    let app = app();
    wrap_into(&app, "", &shop(&|p: &str| p.to_string(), "img"));
    let products_id = list(&read(&app, ""), "Products")["id"].as_str().unwrap().to_string();
    let mut l = lens(&app);
    // An id that comes before every id the recognizer gives: a list a person made never takes a page by likeness.
    l["corrections"]["families"]["0gifts"] = json!({ "name": "Gifts", "made": true });
    l["corrections"]["families"]["nothing"] = json!({ "name": "Nothing", "made": true });
    for p in ["item-1.html", "item-2.html", "item-3.html"] {
        l["corrections"]["pages"][p] = json!("0gifts");
    }
    put_lens(&app, &l);
    for _ in 0..2 {
        recognize::run(&app.site(), &app.conn(), &builder(), "", "再认一次").unwrap();
        let seen = read(&app, "");
        let gifts = list(&seen, "Gifts");
        assert_eq!(gifts["id"], "0gifts", "{gifts:#}");
        let rows: Vec<&str> = gifts["rows"].as_array().unwrap().iter().map(|r| r["page"].as_str().unwrap()).collect();
        assert_eq!(rows, ["item-1.html", "item-2.html", "item-3.html"]);
        assert!(gifts["fields"].as_array().unwrap().iter().any(|f| f["kind"] == "number"), "its fields are found: {gifts:#}");
        let products = list(&seen, "Products");
        assert_eq!((products["id"].as_str().unwrap(), products["pages"].as_u64().unwrap()), (products_id.as_str(), 9));
        assert!(seen["orphaned"].as_array().unwrap().iter().any(|o| o["family"] == "nothing" && o["name"] == "Nothing"), "{}", seen["orphaned"]);
        assert!(!seen["orphaned"].as_array().unwrap().iter().any(|o| o["family"] == "0gifts"), "{}", seen["orphaned"]);
    }
}
