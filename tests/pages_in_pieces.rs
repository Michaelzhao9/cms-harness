//! The live site's pages listed a piece of records at a time: the sitemap (an index of files past 50,000 addresses),
//! llms.txt and a take-out's pages; the slugs a start fills in; the rest of a take-out (its people, members' files,
//! what waits, the pages that need the server); the backup before a move and the sweep, over what the rows name.
mod common;
use common::*;
use serde_json::json;
use std::path::Path;

/// What a thread counts while it measures (`counting`): the bytes it has allocated since it began and not freed
/// yet, wherever they are freed (a page's context is made on this thread and let go on the thread that draws the
/// page), and the most there were at once. Each allocation carries, just before it, the count it was charged to, if
/// any: another test, a thread the harness runs in the background, and what this thread held before it began are
/// not counted. SQLite's own memory is not either: it asks the system, not Rust.
struct Counting;

struct Count {
    now: std::sync::atomic::AtomicIsize,
    top: std::sync::atomic::AtomicIsize,
}

thread_local! {
    /// The count this thread charges what it allocates to while it measures.
    static CHARGED: std::cell::Cell<*const Count> = const { std::cell::Cell::new(std::ptr::null()) };
}

/// The room before an allocation for the count it was charged to: a pointer's at least, as aligned as it is.
fn head(layout: std::alloc::Layout) -> usize {
    layout.align().max(16)
}

// `realloc` and `alloc_zeroed` are GlobalAlloc's own, through these two.
unsafe impl std::alloc::GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        use std::sync::atomic::Ordering::SeqCst;
        let h = head(layout);
        let Ok(whole) = std::alloc::Layout::from_size_align(layout.size() + h, h) else { return std::ptr::null_mut() };
        let base = unsafe { std::alloc::System.alloc(whole) };
        if base.is_null() {
            return base;
        }
        let count = CHARGED.try_with(std::cell::Cell::get).unwrap_or(std::ptr::null());
        unsafe {
            let p = base.add(h);
            (p.sub(8) as *mut *const Count).write(count);
            if let Some(c) = count.as_ref() {
                let size = layout.size() as isize;
                c.top.fetch_max(c.now.fetch_add(size, SeqCst) + size, SeqCst);
            }
            p
        }
    }
    unsafe fn dealloc(&self, p: *mut u8, layout: std::alloc::Layout) {
        let h = head(layout);
        unsafe {
            if let Some(c) = (p.sub(8) as *const *const Count).read().as_ref() {
                c.now.fetch_sub(layout.size() as isize, std::sync::atomic::Ordering::SeqCst);
            }
            std::alloc::System.dealloc(p.sub(h), std::alloc::Layout::from_size_align_unchecked(layout.size() + h, h));
        }
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

/// The most bytes `f` held at once of what this thread allocated while it ran (a test's own runtime runs it here).
async fn counting<T>(f: impl std::future::Future<Output = T>) -> (T, isize) {
    let count: &'static Count = Box::leak(Box::new(Count { now: 0.into(), top: 0.into() }));
    CHARGED.with(|c| c.set(count));
    let out = f.await;
    CHARGED.with(|c| c.set(std::ptr::null()));
    (out, count.top.load(std::sync::atomic::Ordering::SeqCst))
}

fn on_disk() -> (std::path::PathBuf, cms_harness::Shared) {
    let dir = out("env");
    std::fs::create_dir_all(&dir).unwrap();
    let env = cms_harness::store::open_environment(&dir, &dir.join("harness.db")).unwrap();
    let app = cms_harness::App::new(env.ledger, env.site, dir.clone(), "http://127.0.0.1:4200".into(), "测试站".into());
    cms_harness::systems::open_all(&app).unwrap();
    (dir, app)
}

fn out(what: &str) -> std::path::PathBuf {
    common::scratch::root().join(format!("hc-pages-{what}-{:016x}", rand::random::<u64>()))
}

/// What 3518e55 (before the pages were listed in pieces) answered, kept in `tests/fixtures/pages-3518e55/`: written
/// there when `HC_WRITE_PAGES_3518E55` is set (by that version), compared otherwise.
fn same_as_3518e55(name: &str, now: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pages-3518e55").join(name);
    if writing() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, now).unwrap();
        return;
    }
    let was = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
    assert!(was == now, "{name} is not what 3518e55 answered:\n--- then\n{was}\n--- now\n{now}");
}

fn writing() -> bool {
    std::env::var_os("HC_WRITE_PAGES_3518E55").is_some()
}

/// Dates a test can compare: each release and each record a day of its own, from its number.
fn fixed_dates(app: &cms_harness::Shared) {
    app.site()
        .conn()
        .execute_batch(
            "UPDATE releases SET created_at = '2026-0' || (id % 9 + 1) || '-15T08:00:00Z';
             UPDATE records SET updated_at = '2026-03-' || printf('%02d', id % 28 + 1) || 'T08:00:00Z';",
        )
        .unwrap();
}

/// A site with most of what decides whether a page is listed: a layout other pages pull in, a name starting with
/// `_`, `404.html`, a page inside a surface only members enter, a page file at a record's
/// address, a public collection whose records are not all in every language, one whose address needs a field a
/// record lacks, one only members read, one whose pages are inside the members' surface, a draft. With languages
/// (one on a domain of its own) or not, and with a home page of its own or the built-in welcome.
fn mixed(app: &cms_harness::Shared, langs: bool, home: bool) {
    let b = builder();
    ok(app, &b, "set_member_login", json!({ "enabled": true, "note": "n" }));
    ok(app, &b, "set_end", json!({ "name": "club", "title": "Club", "enter": "members", "note": "n" }));
    if langs {
        ok(app, &b, "set_site_settings", json!({ "note": "n", "languages": { "list": [
            { "code": "zh", "name": "中文" },
            { "code": "en", "name": "English" },
            { "code": "ja", "name": "日本語", "domain": "example.jp", "fallback": ["en"] },
        ] } }));
    }
    let text = |n: &str| json!({ "name": n, "title": n, "type": "text" });
    ok(app, &b, "create_collection", json!({ "name": "news", "title": "News", "read": "public", "untranslated": "hide", "note": "n", "fields": [text("title")] }));
    ok(app, &b, "create_collection", json!({ "name": "events", "title": "Events", "read": "public", "url": "/events/{city}/{slug}", "note": "n", "fields": [text("title"), text("city")] }));
    ok(app, &b, "create_collection", json!({ "name": "secret", "title": "Secret", "read": "members", "note": "n", "fields": [text("title")] }));
    ok(app, &b, "create_collection", json!({ "name": "clubnews", "title": "Club news", "read": "public", "url": "/club/{slug}", "note": "n", "fields": [text("title")] }));
    let mut files = vec![
        ("layout.html", "<html>{% block main %}{% endblock %}</html>"),
        ("about.html", "{% extends 'layout.html' %}{% block main %}about{% endblock %}"),
        ("about-us.html", "<p>关于</p>"),
        ("blog/index.html", "<p>blog</p>"),
        ("_parts/nav.html", "<nav></nav>"),
        ("404.html", "<p>missing</p>"),
        ("news/a.html", "<p>a page file at a record's address</p>"),
        ("contact.html", "<form method=\"post\"></form>"),
        ("club/index.html", "<p>club</p>"),
        ("club/inside.html", "<p>inside</p>"),
        ("style.css", "body{}"),
        ("news/_item.html", "<h1>{{ item.title }}</h1>"),
        ("events/_item.html", "<h1>{{ item.title }}</h1>"),
        ("secret/_item.html", "<h1>{{ item.title }}</h1>"),
        ("clubnews/_item.html", "<h1>{{ item.title }}</h1>"),
    ];
    if home {
        files.push(("index.html", "{% extends 'layout.html' %}{% block main %}home{% endblock %}"));
    }
    for (path, content) in files {
        ok(app, &b, "write_site_file", json!({ "path": path, "content": content, "note": "n" }));
    }
    let add = |collection: &str, data: serde_json::Value| ok(app, &b, "create_record", json!({ "collection": collection, "note": "n", "data": data }))["id"].as_i64().unwrap();
    add("news", json!({ "title": "a" }));
    add("news", json!({ "title": "鼓手大赛" }));
    let c = add("news", json!({ "title": "c" }));
    if langs {
        ok(app, &b, "set_translation", json!({ "id": c, "lang": "en", "note": "n", "data": { "title": "C in English" } }));
    }
    add("events", json!({ "title": "fair", "city": "Paris" }));
    add("events", json!({ "title": "nowhere" }));
    add("secret", json!({ "title": "hidden" }));
    add("clubnews", json!({ "title": "insider" }));
    publish_all(app);
    add("news", json!({ "title": "draft only" }));
    fixed_dates(app);
}

/// The sitemap, llms.txt and what an export writes (its file names, what it says), as one text.
async fn listed(app: &cms_harness::Shared) -> String {
    let dir = out("export");
    let mut text = format!("== sitemap.xml\n{}\n== llms.txt\n{}\n", get_text(app, "/sitemap.xml").await, get_text(app, "/llms.txt").await);
    let s = cms_harness::export::export(app, &app.site(), &dir).await.unwrap();
    text += &format!("== export\npages {} files {}\nneed_server {:?}\nskipped {:?}\ndomains {:?}\n", s.pages, s.files, s.need_server, s.skipped, s.domains);
    let mut names = vec![];
    let mut dirs = vec![dir.clone()];
    while let Some(d) = dirs.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            match e.path().is_dir() {
                true => dirs.push(e.path()),
                false => names.push(e.path().strip_prefix(&dir).unwrap().to_string_lossy().into_owned()),
            }
        }
    }
    names.sort();
    text += &names.join("\n");
    text
}

#[tokio::test]
async fn the_pages_listed_are_what_they_were() {
    for (langs, home, name) in [(false, true, "plain.txt"), (true, true, "languages.txt"), (false, false, "welcome.txt"), (true, false, "welcome-languages.txt")] {
        let app = app();
        mixed(&app, langs, home);
        same_as_3518e55(name, &listed(&app).await);
    }
}

/// The sitemap, llms.txt and a take-out of a public collection of 3,000 records of 16 KB each (about 48 MB of
/// text), each with its page: each holds a piece of the records at a time, never the collection. (The take-out's
/// pages are drawn on the router's own threads: what is counted is its list of them.)
#[tokio::test]
async fn the_pages_are_listed_a_piece_of_records_at_a_time() {
    const MOST: isize = 16 << 20;
    let (_env, app) = on_disk();
    as_before(&app, "site");
    let b = builder();
    ok(&app, &b, "create_collection", json!({ "name": "notes", "title": "Notes", "read": "public", "fields": [{ "name": "title", "title": "标题", "type": "text" }], "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "notes/_item.html", "content": "<h1>{{ item.title|length }}</h1>", "note": "t" }));
    publish_all(&app);
    let sys = app.system("site").unwrap();
    sys.conn()
        .execute_batch(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 3000)
             INSERT INTO records(collection, published, slug) SELECT 'notes', json_object('title', printf('%.16000c', 'x') || i), 'n' || i FROM n;",
        )
        .unwrap();
    // Drawn here, not through the router: it draws the site's pages on a thread of its own, which is not counted.
    let origin = "http://127.0.0.1:4200";
    let mut held = vec![];
    for path in ["sitemap.xml", "llms.txt"] {
        let conn = sys.read();
        let (text, most) = counting(async {
            match path {
                "sitemap.xml" => cms_harness::site::sitemap(&conn, origin),
                _ => cms_harness::site::llms(&conn, origin, "测试站"),
            }
        })
        .await;
        let text = text.unwrap();
        eprintln!("{path} held {} KB at once", most >> 10);
        assert_eq!(text.lines().filter(|l| l.contains("<loc>http://127.0.0.1:4200/notes/n") || l.starts_with("- [/notes/n")).count(), 3000, "{path}");
        held.push((path, most));
    }
    let dir = out("take-out");
    let (taken, most) = counting(cms_harness::export::take_out(&app, &sys, &dir)).await;
    let taken = taken.unwrap();
    eprintln!("the take-out held {} KB at once", most >> 10);
    assert_eq!(taken.site.pages, 3000);
    assert!(std::fs::read_to_string(dir.join("site/notes/n2999.html")).unwrap().contains("<h1>16004</h1>"));
    held.push(("the take-out", most));
    assert!(held.iter().all(|(_, most)| *most < MOST), "{held:?} (bytes held at once)");
}

/// A page published or taken down while the pages are listed a piece at a time (a static export reads each piece on
/// its own): every other page is listed once, none skipped or repeated, as the pieces go on from the last page's
/// path, not from how many came before.
#[tokio::test]
async fn a_page_published_or_taken_down_between_two_pieces_moves_no_other_page() {
    let mut wrong = vec![];
    for added in [true, false] {
        let app = app();
        let site = app.site();
        let conn = site.conn();
        conn.execute_batch(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 5000)
             INSERT INTO site_files(path, published) SELECT printf('p%05d.html', i), '<p>x</p>' FROM n;",
        )
        .unwrap();
        let mut pages = cms_harness::site::Pages::new(&conn, false).unwrap();
        let (mut listed, mut pieces) = (vec![], 0);
        while let Some(groups) = pages.next(&conn).unwrap() {
            listed.extend(groups.into_iter().flatten().map(|(_, path, _)| path).filter(|p| p.starts_with("/p")));
            pieces += 1;
            // After the welcome and the first piece of files: one sorted before all of them comes, or the first goes.
            if pieces == 2 {
                conn.execute_batch(match added {
                    true => "INSERT INTO site_files(path, published) VALUES ('a.html', '<p>a</p>')",
                    false => "UPDATE site_files SET published = NULL WHERE path = 'p00001.html'",
                })
                .unwrap();
            }
        }
        let want: Vec<String> = (1..=5000).map(|i| format!("/p{i:05}")).collect();
        assert!(pieces > 2, "{pieces} pieces");
        if listed != want {
            wrong.push(format!("{}: {} listed, {} of them once", if added { "one published" } else { "one taken down" }, listed.len(), listed.iter().collect::<std::collections::BTreeSet<_>>().len()));
        }
        // A run of them from the middle, as a file of the sitemap's index reads it: from the 100th page file on.
        let mut run = vec![];
        let mut pages = cms_harness::site::Pages::new(&conn, false).unwrap().between(&conn, 101, 201).unwrap();
        while let Some(groups) = pages.next(&conn).unwrap() {
            run.extend(groups.into_iter().flatten().map(|(_, path, _)| path));
        }
        let from = if added { 100 } else { 102 };
        if run != (from..from + 100).map(|i| format!("/p{i:05}")).collect::<Vec<_>>() {
            wrong.push(format!("a run from the middle: {:?} … {:?}", run.first(), run.last()));
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}

/// Records put in without a slug are given one at a start a piece at a time: 3,000 of 16 KB each (about 48 MB of
/// text) in far less. (Bounded since 3f50bde and 4749256; this measures it.)
#[tokio::test]
async fn slugs_are_filled_in_a_piece_at_a_time() {
    const MOST: isize = 4 << 20;
    let app = app();
    ok(&app, &builder(), "create_collection", json!({ "name": "notes", "title": "Notes", "fields": [{ "name": "title", "title": "标题", "type": "text" }], "note": "t" }));
    let conn = app.conn();
    conn.execute_batch(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 3000)
         INSERT INTO records(collection, published) SELECT 'notes', json_object('title', 'n' || i || printf('%.16000c', 'x')) FROM n;",
    )
    .unwrap();
    let (done, most) = counting(async { cms_harness::routes::backfill(&conn) }).await;
    done.unwrap();
    eprintln!("the start held {} KB at once", most >> 10);
    let left: i64 = conn.query_row("SELECT count(*) FROM records WHERE collection = 'notes' AND slug IS NULL", [], |r| r.get(0)).unwrap();
    assert_eq!(left, 0);
    assert!(most < MOST, "the start held {} KB at once", most >> 10);
}

/// `records` short live records of `notes` (r1, r2, …), each with its page.
fn short_records(app: &cms_harness::Shared, records: usize) {
    app.site()
        .conn()
        .execute_batch(&format!(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {records})
             INSERT INTO records(collection, published, slug) SELECT 'notes', json_object('title', 'r' || i), 'r' || i FROM n;"
        ))
        .unwrap();
    fixed_dates(app);
}

/// A site of a home page and `records` records of `notes` with their pages, in Chinese and English or in one
/// language.
fn many(records: usize, langs: bool) -> cms_harness::Shared {
    let app = app();
    let b = builder();
    if langs {
        ok(&app, &b, "set_site_settings", json!({ "note": "n", "languages": { "list": [{ "code": "zh", "name": "中文" }, { "code": "en", "name": "English" }] } }));
    }
    ok(&app, &b, "create_collection", json!({ "name": "notes", "title": "Notes", "read": "public", "fields": [{ "name": "title", "title": "标题", "type": "text" }], "note": "t" }));
    for (path, content) in [("index.html", "<p>home</p>"), ("notes/_item.html", "<h1>{{ item.title }}</h1>")] {
        ok(&app, &b, "write_site_file", json!({ "path": path, "content": content, "note": "t" }));
    }
    publish_all(&app);
    short_records(&app, records);
    app
}

const HEAD: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n";

/// The `<url>` lines of a sitemap, from its parts when it is an index; how many parts.
async fn url_lines(app: &cms_harness::Shared, xml: &str) -> (String, usize) {
    if !xml.contains("<sitemapindex") {
        return (xml.lines().filter(|l| l.starts_with("  <url>")).map(|l| format!("{l}\n")).collect(), 0);
    }
    let parts: Vec<String> = xml.split("<loc>").skip(1).map(|s| s.split("</loc>").next().unwrap().to_string()).collect();
    let mut lines = String::new();
    for (k, loc) in parts.iter().enumerate() {
        assert_eq!(loc, &format!("http://127.0.0.1:4200/sitemap-{}.xml", k + 1));
        let (status, _, part) = get_with(app, &format!("/sitemap-{}.xml", k + 1), None).await;
        assert_eq!(status, axum::http::StatusCode::OK, "{loc}: {part}");
        assert!(part.starts_with(HEAD) && part.ends_with("</urlset>\n"), "{part}");
        let urls = part.matches("<url>").count();
        assert!((1..=50_000).contains(&urls) && part.matches("<xhtml:link").count() <= 50_000 && part.len() <= 50 << 20, "{loc}: {urls} addresses");
        lines.extend(part.lines().filter(|l| l.starts_with("  <url>")).map(|l| format!("{l}\n")));
    }
    (lines, parts.len())
}

fn sha(text: &str) -> String {
    use sha2::Digest;
    hex::encode(sha2::Sha256::digest(text.as_bytes()))
}

/// At 50,000 addresses the sitemap is the one file it was (3518e55's, by its hash); at one more it is an index of
/// files of at most 50,000 addresses each, which list together what that one file listed, in the same order. The
/// same in two languages, where each address lists its other language's too. Short records keep it quick.
#[tokio::test]
async fn past_50000_addresses_the_sitemap_is_an_index_of_files() {
    // The home page and the records; in two languages each of them twice.
    for (langs, records, name) in [(false, 49_999, "50000"), (false, 50_000, "50001"), (true, 24_999, "50000-languages"), (true, 25_000, "50002-languages")] {
        let app = many(records, langs);
        let xml = get_text(&app, "/sitemap.xml").await;
        let (lines, parts) = url_lines(&app, &xml).await;
        let addresses = if langs { 2 * (records + 1) } else { records + 1 };
        assert_eq!(lines.lines().count(), addresses, "{name}");
        same_as_3518e55(&format!("sitemap-{name}.sha256"), &format!("{}\n", sha(&lines)));
        if addresses <= 50_000 {
            same_as_3518e55(&format!("sitemap-{name}-whole.sha256"), &format!("{}\n", sha(&xml)));
        }
        if writing() {
            continue;
        }
        if addresses <= 50_000 {
            assert_eq!(parts, 0, "{name}");
            assert_eq!(get_with(&app, "/sitemap-1.xml", None).await.0, axum::http::StatusCode::NOT_FOUND, "{name}");
        } else {
            let head: String = xml.chars().take(300).collect();
            assert!(xml.starts_with(&format!("{HEAD}<sitemapindex xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n")) && xml.ends_with("</sitemapindex>\n"), "{name}: {head}");
            assert!(parts >= 2, "{name}: {xml}");
            for missing in [format!("/sitemap-{}.xml", parts + 1), "/sitemap-0.xml".into(), "/sitemap-01.xml".into()] {
                assert_eq!(get_with(&app, &missing, None).await.0, axum::http::StatusCode::NOT_FOUND, "{name} {missing}");
            }
        }
    }
}

/// A take-out of 3,000 accounts of 16 KB each, 3,000 drafts of 16 KB each, 3,000 members' files and 3,000 pages
/// that each have a form and a sign-in link: its people and members' files are written as they come, what waits is
/// counted, never all at once; the lists of the pages that need the server, and of the files that call the
/// harness, name the first 50 and count the rest.
#[tokio::test]
async fn the_rest_of_a_take_out_is_written_as_it_comes() {
    const MOST: isize = 16 << 20;
    let (_env, app) = on_disk();
    as_before(&app, "site");
    let b = builder();
    ok(&app, &b, "create_collection", json!({ "name": "notes", "title": "Notes", "read": "public", "fields": [{ "name": "title", "title": "标题", "type": "text" }], "note": "t" }));
    let page = "<h1>{{ item.title }}</h1><form method=\"post\"></form><a href=\"/account/login\">登录</a>";
    ok(&app, &b, "write_site_file", json!({ "path": "notes/_item.html", "content": page, "note": "t" }));
    publish_all(&app);
    let sys = app.system("site").unwrap();
    let theirs = sys.uploads().join(cms_harness::media::MEMBER_DIR);
    std::fs::create_dir_all(&theirs).unwrap();
    for i in 1..=3000 {
        std::fs::write(theirs.join(format!("f{i}.txt")), i.to_string()).unwrap();
    }
    sys.conn()
        .execute_batch(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 3000)
             INSERT INTO records(collection, published, slug) SELECT 'notes', json_object('title', 'r' || i), 'r' || i FROM n;
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 3000)
             INSERT INTO records(collection, draft) SELECT 'notes', json_object('title', printf('%.16000c', 'x') || i) FROM n;
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 3000)
             INSERT INTO members(email, password_hash, data) SELECT 'm' || i || '@example.com', 'h', json_object('bio', printf('%.16000c', 'x') || i) FROM n;
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 3000)
             INSERT INTO member_files(name, member_id, bytes) SELECT 'f' || i || '.txt', i, length(i) FROM n;",
        )
        .unwrap();
    let dir = out("take-out-rest");
    let (taken, most) = counting(cms_harness::export::take_out(&app, &sys, &dir)).await;
    let taken = taken.unwrap();
    eprintln!("the take-out held {} KB at once", most >> 10);
    assert_eq!((taken.site.pages, taken.people, taken.pending), (3000, 3000, 3000));
    for (name, key) in [("people.json", "people"), ("member-files.json", "files")] {
        let bytes = std::fs::read(dir.join("data").join(name)).unwrap();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v[key].as_array().map(Vec::len), Some(3000), "{name}");
        assert!(bytes == serde_json::to_vec_pretty(&v).unwrap(), "{name} is not as a pretty JSON writer writes it");
    }
    // Each that is not so, together.
    let mut wrong = vec![];
    if taken.site.need_server.len() > 50 {
        wrong.push(format!("the pages that need the server: {} named", taken.site.need_server.len()));
    }
    let interface = std::fs::read_to_string(dir.join("INTERFACE.md")).unwrap();
    let files = interface.lines().find(|l| l.starts_with("用到它的文件：") && l.contains("site/notes/r")).unwrap();
    if files.matches("site/").count() > 50 || !files.ends_with("共 3000 个") {
        wrong.push(format!("INTERFACE.md names {} files that call the harness: {}…", files.matches("site/").count(), files.chars().take(200).collect::<String>()));
    }
    if most >= MOST {
        wrong.push(format!("the take-out held {} KB at once", most >> 10));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The backup (as before a move) and the sweep of bytes nobody names, over 2,000 site files whose paths are 16 KB
/// each (about 32 MB of names): each reads what the rows name as it goes, never all at once. The backup has every
/// named file's bytes; the sweep takes away only the bytes nobody names.
#[tokio::test]
async fn a_backup_and_a_sweep_read_what_is_named_as_they_go() {
    const MOST: isize = 8 << 20;
    let (dir, app) = on_disk();
    let files = cms_harness::site::files_dir(&dir, "site");
    let put = |bytes: &str| {
        let hash = sha(bytes);
        std::fs::create_dir_all(files.join(&hash[..2])).unwrap();
        std::fs::write(files.join(&hash[..2]).join(&hash), bytes).unwrap();
        hash
    };
    let nobody = put("nobody names this");
    let conn = app.conn();
    let long = "d".repeat(16_000);
    let mut named = vec![];
    for i in 0..2000 {
        let bytes = format!("bytes {i}");
        let hash = put(&bytes);
        let doc = json!({ "blob": hash, "size": bytes.len() }).to_string();
        conn.execute("INSERT INTO site_files(path, published) VALUES (?1, ?2)", [format!("{long}/f{i}.bin"), doc]).unwrap();
        named.push(hash);
    }
    let zip = dir.join("backup.zip");
    let out = std::fs::File::create(&zip).unwrap();
    let ledger = app.ledger().conn();
    let (done, backup) = counting(async { cms_harness::backup::export(&ledger, &conn, &dir, out) }).await;
    done.unwrap();
    drop(ledger);
    let (swept, sweep) = counting(async { cms_harness::blobs::sweep_now(&conn, &files, std::time::Duration::ZERO) }).await;
    eprintln!("the backup held {} KB at once, the sweep {} KB", backup >> 10, sweep >> 10);
    assert_eq!(swept.unwrap(), 1);
    assert!(!files.join(&nobody[..2]).join(&nobody).exists() && named.iter().all(|h| files.join(&h[..2]).join(h).exists()));
    let archive = zip::ZipArchive::new(std::fs::File::open(&zip).unwrap()).unwrap();
    let packed: std::collections::HashSet<String> = archive.file_names().map(|n| n.unwrap().into_owned()).collect();
    assert!(named.iter().all(|h| packed.contains(&format!("{}/{}/{h}", cms_harness::site::FILES_DIR, &h[..2]))), "the backup lacks named bytes");
    assert!(backup < MOST && sweep < MOST, "the backup held {} KB at once, the sweep {} KB", backup >> 10, sweep >> 10);
}
