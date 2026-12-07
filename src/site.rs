//! Site files: the built-in website's sources. Path rules, the checks a file passes on write, the script
//! transpiler, and the page render that publish verification and the site server share.

use crate::schema::{CollectionDef, FieldType};
use base64::Engine;
use minijinja::value::{Enumerator, Kwargs, Object, ObjectRepr};
use minijinja::{Environment, ErrorKind, UndefinedBehavior};
use crate::db::{Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::sync::{mpsc, Arc, Mutex};

/// Text extensions a site file may have.
pub const EXTENSIONS: [&str; 15] = ["html", "css", "js", "mjs", "jsx", "ts", "tsx", "json", "svg", "txt", "md", "xml", "webmanifest", "map", "sql"];
/// Binary extensions a file may be written with: stored as base64, served as bytes. A file stored by a later release
/// may have any other extension (`is_binary`).
pub const BINARY_EXTENSIONS: [&str; 13] = ["png", "jpg", "jpeg", "gif", "webp", "avif", "ico", "woff", "woff2", "ttf", "otf", "mp4", "webm"];
/// Path prefixes the server's own routes use; `mcp` is reserved as a whole path.
const RESERVED: [&str; 4] = ["admin/", "api/", "uploads/", "_hc/"];
pub const MAX_PATH: usize = 200;

/// The folder at the root of every system that holds its back end (`_server/routes.json`, its migrations, …): in
/// no 端, and never sent to a visitor as a page or a file.
pub const SERVER_DIR: &str = "_server";

/// Whether a site path (no leading slash) is in `SERVER_DIR`.
pub fn is_server_path(path: &str) -> bool {
    path.strip_prefix(SERVER_DIR).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Whether the server keeps a site file for itself: its back end (`SERVER_DIR`: routes, forms, migrations, the
/// lens) and its functions' source. Never sent to a visitor, and never something a wrapped project brings or takes
/// away.
pub fn kept_by_server(path: &str) -> bool {
    is_server_path(path) || crate::func::is_fn_path(path)
}
pub const MAX_FILE_BYTES: usize = 1 << 20;
/// A binary file's decoded size: enough for fonts, images and short clips.
pub const MAX_BINARY_BYTES: usize = 5 << 20;
/// Entries in one zip: a guard on the machine (each becomes a row), not a limit on the site.
pub const MAX_ENTRIES: usize = 200_000;
/// Uncompressed total of one bundle.
pub const MAX_BUNDLE_BYTES: usize = 50 << 20;
/// The page of a folder that answers every address in it no file answers, with a 200: a project that routes
/// itself in the browser (`/shop/orders/12` is drawn by `shop/index.html`'s script) may keep a copy of its home here.
pub const FALLBACK: &str = "200.html";
/// The setting that names the 端 (`""`: the site itself) a front end was wrapped into as it came (`wrap::mark`):
/// `{"<端>": {"routes_itself": bool}}`.
pub const AS_IS: &str = "as_is";
/// The setting that lists site files kept but never served (a wrapped front end's files no page reaches, which
/// often hold passwords or keys): `["shop/config.json", …]`. Taking one off the list un-holds it (`UN_HELD`).
pub const HELD_BACK: &str = "held_back";
/// Each file a wrap held back, or the list named once, with the hold it is under: `{"<path>": {"id": n}}`, and
/// `"waits": true` while the file's live copy is from before the hold (the hold is on from the file's next release).
/// Never a draft and never in a release, so no release taken back, version restored, draft discarded or file
/// published without the list loses it: a hold is on until an un-hold of it (`UN_HELD`) is live.
pub const HOLDS: &str = "holds";
/// The setting of un-holds, `{"<path>": n}`: each opens its file's hold numbered `n` (`HOLDS`) once it is live.
/// Drafted when a file is taken off the list (`set_site_settings`), and published only by someone who can change
/// the settings.
pub const UN_HELD: &str = "un_held";
/// What a page depends on when a rule it read by asks the time: such a page is drawn every time.
pub const CLOCK: &str = "clock";
/// What a page depends on when its templates read the address's query (`request.query`): such a page is kept for
/// that query alone. One that never reads it is the same whatever the query (a link's `?utm_source=…`).
pub const QUERY: &str = "query";

fn ext(path: &str) -> &str {
    path.rsplit_once('.').map_or("", |(_, e)| e)
}

pub(crate) fn is_script(path: &str) -> bool {
    matches!(ext(path), "js" | "mjs" | "jsx" | "ts" | "tsx")
}

/// Whether a site file holds bytes rather than text: its name has an extension and it is not a text one
/// (`EXTENSIONS`). Such a file is stored as base64 in its row, or by reference (`Stored::Blob`).
pub fn is_binary(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or_default();
    matches!(name.rsplit_once('.'), Some((stem, e)) if !stem.is_empty() && !EXTENSIONS.contains(&e))
}

/// The `Content-Type` a site file is served with, by its extension in any case.
pub fn content_type(path: &str) -> &'static str {
    match ext(path).to_ascii_lowercase().as_str() {
        "html" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" | "jsx" | "ts" | "tsx" => "text/javascript; charset=utf-8",
        "json" | "map" => "application/json; charset=utf-8",
        "webmanifest" => "application/manifest+json; charset=utf-8",
        "svg" => "image/svg+xml; charset=utf-8",
        "txt" => "text/plain; charset=utf-8",
        "md" => "text/markdown; charset=utf-8",
        "xml" => "application/xml; charset=utf-8",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "pdf" => "application/pdf",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "m4a" => "audio/mp4",
        "eot" => "application/vnd.ms-fontobject",
        "wasm" => "application/wasm",
        "csv" => "text/csv; charset=utf-8",
        "zip" => "application/zip",
        "bmp" => "image/bmp",
        "tif" | "tiff" => "image/tiff",
        _ => "application/octet-stream",
    }
}

/// The bytes of a binary file's stored base64.
pub fn decode_binary(content: &str) -> Option<Vec<u8>> {
    base64::engine::general_purpose::STANDARD.decode(content).ok()
}

/// Relative, `[A-Za-z0-9._/-]` (case-sensitive), no `..`, no empty or `.` segment, at most 200 characters, not a
/// reserved route, a name with an extension. Which extensions a file may be written with is `check_file`'s: a path
/// that passes here may name a file a later release stored, which this one reads.
pub fn check_path(path: &str) -> Result<(), String> {
    let name = path.rsplit('/').next().unwrap_or_default();
    let why = if path.is_empty() {
        "不能为空".to_string()
    } else if path.len() > MAX_PATH {
        format!("最长 {MAX_PATH} 个字符，现在有 {} 个", path.len())
    } else if path.starts_with('/') {
        "必须是相对路径，不能以 / 开头".into()
    } else if !path.bytes().all(|b| b.is_ascii_alphanumeric() || b"._/-".contains(&b)) {
        "只能用字母、数字和 . _ / - 这几个符号（区分大小写）".into()
    } else if path.contains("..") {
        "不能包含 ..".into()
    } else if path.split('/').any(|s| s.is_empty() || s == ".") {
        "不能有空的路径段或只有 . 的路径段，也不能以 / 结尾".into()
    } else if path == "mcp" || RESERVED.iter().any(|r| path.starts_with(r)) {
        "admin/、api/、uploads/、_hc/ 开头的路径和 mcp 留给系统自己的页面和接口".into()
    } else if !matches!(name.rsplit_once('.'), Some((stem, e)) if !stem.is_empty() && !e.is_empty()) {
        extension_rule()
    } else {
        return Ok(());
    };
    Err(format!("站点文件路径“{path}”不合法：{why}。"))
}

/// The checks every stored file passes: its path, its size, and that it parses as what its extension says.
/// A binary file's content is its bytes in standard base64.
pub fn check_file(path: &str, content: &str) -> Result<(), String> {
    check_file_within(path, content, MAX_FILE_BYTES)
}

/// `check_file` with another ceiling for text files: a wrapped project's built scripts often pass 1 MB.
pub fn check_file_within(path: &str, content: &str, max_text: usize) -> Result<(), String> {
    check_extension(path)?;
    // A system's migrations are the only SQL among its files, and its routes are checked as they are written.
    if ext(path) == "sql" && !path.starts_with(crate::appdata::MIGRATIONS) {
        return Err(format!("“{path}”：.sql 文件只能放在 {} 下面，是系统自己数据的迁移。", crate::appdata::MIGRATIONS));
    }
    if path == crate::appdata::ROUTES {
        crate::appdata::parse_routes(content)?;
    }
    if path == crate::appforms::FORMS {
        crate::appforms::parse(content)?;
    }
    functions_only(path)?;
    if is_binary(path) {
        let bytes = decode_binary(content).ok_or_else(|| format!("站点文件“{path}”是二进制文件，内容必须是标准 base64 编码。"))?;
        if bytes.is_empty() {
            return Err(format!("站点文件“{path}”是空文件：请上传有内容的文件。"));
        }
        if bytes.len() > MAX_BINARY_BYTES {
            return Err(format!("站点文件“{path}”太大：二进制文件最多 5 MB（{MAX_BINARY_BYTES} 字节），现在有 {} 字节。", bytes.len()));
        }
        return Ok(());
    }
    if content.len() > max_text {
        return Err(format!("站点文件“{path}”太大：每个文件最多 {} MB（{max_text} 字节），现在有 {} 字节。", max_text >> 20, content.len()));
    }
    match ext(path) {
        "html" => syntax_env().template_from_named_str(path, content).map(|_| ()).map_err(|e| format!("站点文件“{path}”的模板写错了：{}", template_error(&e))),
        "json" | "webmanifest" | "map" => serde_json::from_str::<serde::de::IgnoredAny>(content)
            .map(|_| ())
            .map_err(|e| format!("站点文件“{path}”不是有效的 JSON：第 {} 行第 {} 列，{e}。", e.line(), e.column())),
        _ if is_script(path) => transpile(path, content).map(|_| ()),
        _ => Ok(()),
    }
}

/// `check_file` for a file written by hand (the canvas) or by the assistant: `check_written_within` with
/// `MAX_FILE_BYTES`.
pub fn check_written(conn: &Connection, path: &str, content: &str) -> Result<(), String> {
    check_written_within(conn, path, content, MAX_FILE_BYTES)
}

/// How a text file is checked before its draft is written, by anyone (a hand edit, the assistant, a restore, an
/// undo): `check_file_within`, except in a front end wrapped as it came (`as_is`), which is checked as the wrap
/// checked it: its pages never as templates (they are its own), and its files as big as the wrap took.
pub fn check_written_within(conn: &Connection, path: &str, content: &str, max_text: usize) -> Result<(), String> {
    if as_is(conn, Mode::Preview, path).is_none() {
        return check_file_within(path, content, max_text);
    }
    let max = max_text.max(MAX_BINARY_BYTES);
    if !path.ends_with(".html") {
        return check_file_within(path, content, max);
    }
    check_path(path)?;
    functions_only(path)?;
    match content.len() > max {
        true => Err(format!("站点文件“{path}”太大：每个文件最多 {} MB（{max} 字节），现在有 {} 字节。", max >> 20, content.len())),
        false => Ok(()),
    }
}

/// A `_fn` folder holds the server's functions alone: a page there would never be served.
fn functions_only(path: &str) -> Result<(), String> {
    match crate::func::is_fn_path(path) && !matches!(ext(path), "js" | "mjs" | "ts") {
        true => Err(format!("站点文件“{path}”不能放在 _fn 文件夹里：那里只放服务器端的函数（.js 或 .ts），页面和样式放在别处。")),
        false => Ok(()),
    }
}

/// `check_path`, and an extension a file may be written with: one of `EXTENSIONS` or `BINARY_EXTENSIONS`.
pub fn check_extension(path: &str) -> Result<(), String> {
    check_path(path)?;
    match EXTENSIONS.contains(&ext(path)) || BINARY_EXTENSIONS.contains(&ext(path)) {
        true => Ok(()),
        false => Err(format!("站点文件路径“{path}”不合法：{}。", extension_rule())),
    }
}

fn extension_rule() -> String {
    format!("扩展名必须是 {} 之一（文本），或 {} 之一（二进制，内容用 base64）", EXTENSIONS.join("、"), BINARY_EXTENSIONS.join("、"))
}

/// 1-based line and column (in characters) of a byte offset.
fn line_col(source: &str, offset: usize) -> (usize, usize) {
    let before = source.get(..offset.min(source.len())).unwrap_or(source);
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    (before.matches('\n').count() + 1, before[line_start..].chars().count() + 1)
}

fn script_error(path: &str, source: &str, errors: &[oxc::diagnostics::OxcDiagnostic]) -> String {
    let first = &errors[0];
    let at = first.labels.first().map(|l| line_col(source, l.offset() as usize));
    let at = at.map_or_else(String::new, |(l, c)| format!("第 {l} 行第 {c} 列，"));
    let more = if errors.len() > 1 { format!("（另有 {} 处错误）", errors.len() - 1) } else { String::new() };
    format!("站点文件“{path}”的脚本写错了：{at}{}{more}。", first.message)
}

/// How a script file is read: by its extension. A `.js` file may be a classic script (a vendor library);
/// everything else is a module.
pub(crate) fn source_type(path: &str) -> Option<oxc::span::SourceType> {
    // `.cjs`, `.mts`, `.cts`: kept as bytes, as a later release brings them in, never read as scripts here.
    if is_binary(path) {
        return None;
    }
    let kind = oxc::span::SourceType::from_path(path).ok()?;
    Some(if ext(path) == "js" { kind.with_unambiguous(true) } else { kind.with_module(true) })
}

/// A script as the browser runs it: TypeScript types stripped, JSX compiled for the automatic runtime
/// (imports from `react/jsx-runtime`). `.js` and `.mjs` come back unchanged once they parse.
pub fn transpile(path: &str, source: &str) -> Result<String, String> {
    use oxc::{allocator::Allocator, codegen::Codegen, diagnostics::Severity, parser::Parser, semantic::SemanticBuilder};
    use oxc::transformer::{TransformOptions, Transformer};
    let source_type = source_type(path).ok_or_else(|| format!("“{path}”不是脚本文件。"))?;
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, source_type).parse();
    if !parsed.diagnostics.is_empty() {
        return Err(script_error(path, source, &parsed.diagnostics));
    }
    if matches!(ext(path), "js" | "mjs") {
        return Ok(source.to_string());
    }
    let mut program = parsed.program;
    let scoping = SemanticBuilder::new().build(&program).semantic.into_scoping();
    let done = Transformer::new(&allocator, std::path::Path::new(path), &TransformOptions::default()).build_with_scoping(scoping, &mut program);
    let errors: Vec<_> = done.diagnostics.into_iter().filter(|d| d.severity == Severity::Error).collect();
    if !errors.is_empty() {
        return Err(script_error(path, source, &errors));
    }
    Ok(Codegen::new().build(&program).code)
}

// ---- pages ----

/// Which copy of the site a request sees: the live one, or every draft laid over it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Live,
    Preview,
}

/// Instruction budget of one page render (minijinja fuel). A page that loops over 100 records with a dozen
/// fields spends a few tens of thousands; this stops a runaway loop after well under a second.
pub const FUEL: u64 = 2_000_000;
/// Content and file lookups one render may make.
pub(crate) const MAX_ASKS: usize = 1_000;

/// Built-in templates for routes no site file serves. `_hc/` paths are reserved, so a site file cannot shadow them.
const FALLBACKS: [(&str, &str); 5] = [
    ("_hc/record.html", include_str!("web/templates/site/record.html")),
    ("_hc/account.html", include_str!("web/templates/site/account.html")),
    ("_hc/layout.html", include_str!("web/templates/site/layout.html")),
    ("_hc/home.html", include_str!("web/templates/site/home.html")),
    ("_hc/404.html", include_str!("web/templates/site/404.html")),
];

/// The environment used to check a template's syntax on write: nothing is loaded or run.
fn syntax_env() -> Environment<'static> {
    Environment::new()
}

fn template_error(e: &minijinja::Error) -> String {
    if e.kind() == ErrorKind::OutOfFuel {
        return format!("页面渲染超过了步骤上限（{FUEL} 步）：可能有死循环，或循环套得太深。");
    }
    let at = match (e.name(), e.line()) {
        (Some(n), Some(l)) => format!("{n} 第 {l} 行，"),
        (None, Some(l)) => format!("第 {l} 行，"),
        _ => String::new(),
    };
    let detail = e.detail().map_or_else(|| e.kind().to_string(), String::from);
    format!("{at}{detail}。")
}

/// How many addresses a sitemap file lists at most, as the protocol allows: past them `sitemap.xml` is an index of
/// files (`sitemap_part`).
pub const SITEMAP_MOST: usize = 50_000;

const URLSET: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n";
const URLSET_LANGS: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\" xmlns:xhtml=\"http://www.w3.org/1999/xhtml\">\n";

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The `<url>` lines of `groups` onto `out`: each page, in a site of more than one language each language's version
/// of it, listing its siblings (hreflang).
fn url_lines(out: &mut String, origin: &str, langs: Option<&crate::langs::Languages>, groups: &[LangGroup]) {
    let scheme = if origin.starts_with("https://") { "https" } else { "http" };
    let abs = |code: &str, path: &str| match langs.and_then(|l| l.get(code)).and_then(|l| l.domain.clone()) {
        Some(d) => format!("{scheme}://{d}{}", crate::routes::encode(path)),
        None => format!("{origin}{}", crate::routes::encode(path)),
    };
    for group in groups {
        for (code, path, lastmod) in group {
            out.push_str(&format!("  <url><loc>{}</loc>", xml_escape(&abs(code, path))));
            if let Some(d) = lastmod {
                out.push_str(&format!("<lastmod>{d}</lastmod>"));
            }
            if langs.is_some() {
                for (c, p, _) in group {
                    out.push_str(&format!("<xhtml:link rel=\"alternate\" hreflang=\"{c}\" href=\"{}\"/>", xml_escape(&abs(c, p))));
                }
            }
            out.push_str("</url>\n");
        }
    }
}

/// The live site's public pages for `sitemap.xml`: every published `.html` file except the ones other files extend,
/// include or import (layouts and fragments), names starting with `_`, `404.html` and the account pages, each with
/// the date of the release that last changed it; and the record pages (`Pages`). Built from the published state, so
/// it is current after each publish (the site keeps it until then: `sitemap_deps`). One file of them all while they
/// are `SITEMAP_MOST` addresses at most, as it always was; past that an index of files of a run of them each
/// (`sitemap_part`), at the site's root (`/sitemap-1.xml`, …), as the protocol wants a sitemap's addresses to be
/// below its own.
pub fn sitemap(conn: &Connection, origin: &str) -> Result<String, String> {
    let mut pages = Pages::new(conn, true)?;
    let mut out = String::from(if pages.langs.is_some() { URLSET_LANGS } else { URLSET });
    let mut listed = 0;
    while let Some(groups) = pages.next(conn)? {
        listed += groups.iter().map(Vec::len).sum::<usize>();
        if listed > SITEMAP_MOST {
            let parts = pages.units(conn)?.div_ceil(pages.per_file());
            let mut index = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<sitemapindex xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n");
            for k in 1..=parts {
                index.push_str(&format!("  <sitemap><loc>{}/sitemap-{k}.xml</loc></sitemap>\n", xml_escape(origin)));
            }
            index.push_str("</sitemapindex>\n");
            return Ok(index);
        }
        url_lines(&mut out, origin, pages.langs.as_ref(), &groups);
    }
    out.push_str("</urlset>\n");
    Ok(out)
}

/// File `k` (from 1) of the sitemap's index (`sitemap`): the pages of its own run of `Pages::per_file` units, read
/// from there. None when the sitemap is one file, or it has no file `k`.
pub fn sitemap_part(conn: &Connection, origin: &str, k: usize) -> Result<Option<String>, String> {
    let mut pages = Pages::new(conn, true)?;
    let per = pages.per_file();
    let units = pages.units(conn)?;
    if k == 0 || (k - 1) * per >= units {
        return Ok(None);
    }
    // Only a sitemap past `SITEMAP_MOST` addresses has files.
    let mut listed = 0;
    loop {
        let Some(groups) = pages.next(conn)? else { return Ok(None) };
        listed += groups.iter().map(Vec::len).sum::<usize>();
        if listed > SITEMAP_MOST {
            break;
        }
    }
    let mut pages = Pages::new(conn, true)?.between(conn, (k - 1) * per, k * per)?;
    let mut out = String::from(if pages.langs.is_some() { URLSET_LANGS } else { URLSET });
    while let Some(groups) = pages.next(conn)? {
        url_lines(&mut out, origin, pages.langs.as_ref(), &groups);
    }
    out.push_str("</urlset>\n");
    Ok(Some(out))
}

/// The number of the sitemap file at `rel` (`sitemap-<k>.xml`, `k` from 1, written as a number is).
pub fn sitemap_part_at(rel: &str) -> Option<usize> {
    let k = rel.strip_prefix("sitemap-")?.strip_suffix(".xml")?;
    k.bytes().all(|b| b.is_ascii_digit()).then(|| k.parse().ok()).flatten().filter(|_| !k.starts_with('0'))
}

/// What `sitemap` is made from, as the page cache names it (`cache`): every published page file (its address, its
/// date, what it pulls in) and every record. The settings and the address rules every kept page depends on.
pub fn sitemap_deps(conn: &Connection) -> Result<std::collections::BTreeSet<String>, String> {
    let files: Vec<String> = conn
        .prepare("SELECT path FROM site_files WHERE published IS NOT NULL AND path LIKE '%.html'")
        .and_then(|mut s| s.query_map([], |r| r.get(0))?.collect())
        .map_err(|e| format!("读取站点文件失败：{e}"))?;
    Ok(files.into_iter().map(|path| format!("f:{path}")).chain(["records".to_string()]).collect())
}

/// One page in each of its languages: (language, path, last change). In a site of one language (or listed as one,
/// `Pages::new`) a page has one, its language "".
pub type LangGroup = Vec<(String, String, Option<String>)>;

/// How many records or files a piece of `Pages` reads at most.
const PIECE: usize = 4096;

/// Every public page of the live site, a piece at a time (`next`): its page files, then each public collection's
/// record pages a piece of records at a time (`routes::public_pages_in`), so that neither is in memory whole. Each
/// place a page may come from is a unit, counted in order whether or not it gives one: the built-in welcome, each
/// published `.html` file by path, each live record of each public collection with record pages by id. A sitemap
/// file is a run of them (`sitemap_part`). The sitemap, llms.txt and an export list these.
pub struct Pages {
    /// The site's languages, when its pages are listed in each (`new`).
    pub langs: Option<crate::langs::Languages>,
    /// What other files pull in (`pulled_in`): not pages.
    used: std::collections::HashSet<String>,
    ends: Vec<crate::ends::End>,
    /// The public collections with record pages; `walked`, those whose pages are not all inside a surface only
    /// members enter, which have units.
    public: Vec<CollectionDef>,
    walked: Vec<usize>,
    at: At,
    /// The units passed, and the one to stop before.
    unit: usize,
    end: usize,
}

enum At {
    Welcome,
    /// The page files after this path (from the first: `None`). By path, not by how many came before: a file
    /// published or taken down between two pieces moves no other.
    Files(Option<String>),
    /// The records of `walked[.0]` after record `.1`.
    Records(usize, i64),
}

impl Pages {
    /// The live site's pages, from the first. `languages`: each page in each of the site's languages, where it has
    /// more than one; else each page once, at its default language's address.
    pub fn new(conn: &Connection, languages: bool) -> Result<Pages, String> {
        let ends = crate::ends::load(conn, false);
        let public: Vec<CollectionDef> = crate::routes::routable_public(conn).into_iter().map(|(d, _)| d).collect();
        let walked = (0..public.len()).filter(|&i| !crate::ends::closed(&ends, crate::routes::pattern(&public[i]).trim_start_matches('/'))).collect();
        let langs = if languages { crate::langs::load(conn, false) } else { None };
        Ok(Pages { langs, used: pulled_in(conn, Mode::Live)?, ends, public, walked, at: At::Welcome, unit: 0, end: usize::MAX })
    }

    /// How many units a sitemap file holds: as many as keep it within `SITEMAP_MOST` addresses and as many links
    /// between languages (`L` languages: each unit `L` addresses, each listing `L`).
    pub fn per_file(&self) -> usize {
        let l = self.langs.as_ref().map_or(1, |l| l.list.len().max(1));
        (SITEMAP_MOST / (l * l)).max(1)
    }

    fn files(conn: &Connection) -> Result<usize, String> {
        conn.query_row("SELECT count(*) FROM site_files WHERE published IS NOT NULL AND path LIKE '%.html'", [], |r| r.get::<_, i64>(0))
            .map(|n| n as usize)
            .map_err(|e| format!("读取站点文件失败：{e}"))
    }

    fn records(conn: &Connection, name: &str) -> Result<usize, String> {
        conn.query_row("SELECT count(*) FROM records WHERE collection = ?1 AND published IS NOT NULL", [name], |r| r.get::<_, i64>(0))
            .map(|n| n as usize)
            .map_err(|e| format!("读取记录失败：{e}"))
    }

    /// How many units there are.
    pub fn units(&self, conn: &Connection) -> Result<usize, String> {
        let mut n = 1 + Self::files(conn)?;
        for &i in &self.walked {
            n += Self::records(conn, &self.public[i].name)?;
        }
        Ok(n)
    }

    /// The pages of units `from` to before `to` only.
    pub fn between(mut self, conn: &Connection, from: usize, to: usize) -> Result<Pages, String> {
        (self.unit, self.end) = (from, to);
        if from == 0 {
            return Ok(self);
        }
        let mut rest = from - 1;
        let files = Self::files(conn)?;
        if rest < files {
            let after = match rest {
                0 => None,
                _ => Some(
                    conn.query_row("SELECT path FROM site_files WHERE published IS NOT NULL AND path LIKE '%.html' ORDER BY path LIMIT 1 OFFSET ?1", [rest as i64 - 1], |r| r.get(0))
                        .map_err(|e| format!("读取站点文件失败：{e}"))?,
                ),
            };
            self.at = At::Files(after);
            return Ok(self);
        }
        rest -= files;
        for (w, &i) in self.walked.iter().enumerate() {
            let name = &self.public[i].name;
            let n = Self::records(conn, name)?;
            if rest < n {
                let after = match rest {
                    0 => i64::MIN,
                    _ => conn
                        .query_row("SELECT id FROM records WHERE collection = ?1 AND published IS NOT NULL ORDER BY id LIMIT 1 OFFSET ?2", crate::db::params![name, rest as i64 - 1], |r| r.get(0))
                        .map_err(|e| format!("读取记录失败：{e}"))?,
                };
                self.at = At::Records(w, after);
                return Ok(self);
            }
            rest -= n;
        }
        self.at = At::Records(self.walked.len(), i64::MIN);
        Ok(self)
    }

    /// The next piece of pages: of at most `PIECE` units, and of records' text about 4 MB. A piece may have none
    /// (its units gave no page). None after the last.
    pub fn next(&mut self, conn: &Connection) -> Result<Option<Vec<LangGroup>>, String> {
        loop {
            if self.unit >= self.end {
                return Ok(None);
            }
            let room = (self.end - self.unit).min(PIECE);
            match self.at {
                At::Welcome => {
                    (self.unit, self.at) = (self.unit + 1, At::Files(None));
                    // A site without its own home page still has the built-in welcome.
                    let home = exists(conn, Mode::Live, "index.html") && !self.used.contains("index.html") && !crate::ends::closed(&self.ends, "");
                    return Ok(Some(if home { vec![] } else { vec![self.group("/", None)] }));
                }
                At::Files(ref after) => {
                    let fail = |e: crate::db::Error| format!("读取站点文件失败：{e}");
                    let paths: Vec<String> = conn
                        .prepare("SELECT path FROM site_files WHERE published IS NOT NULL AND path LIKE '%.html' AND (?2 IS NULL OR path > ?2) ORDER BY path LIMIT ?1")
                        .and_then(|mut s| s.query_map(crate::db::params![room as i64, after], |r| r.get(0))?.collect())
                        .map_err(fail)?;
                    if paths.is_empty() {
                        self.at = At::Records(0, i64::MIN);
                        continue;
                    }
                    (self.unit, self.at) = (self.unit + paths.len(), At::Files(paths.last().cloned()));
                    let mut out = vec![];
                    for path in &paths {
                        let hidden = path.split('/').any(|seg| seg.starts_with('_')) || path == "404.html" || path.rsplit('/').next() == Some(FALLBACK) || path.starts_with("account/");
                        if hidden || self.used.contains(path) {
                            continue;
                        }
                        let url = match path.strip_suffix("index.html") {
                            Some(dir) => format!("/{dir}"),
                            None => format!("/{}", path.trim_end_matches(".html")),
                        };
                        // Pages of a surface only members may enter are not public. In each language a record's page
                        // is listed as the record's: a page file at the same address is not listed again.
                        if crate::ends::closed(&self.ends, url.trim_start_matches('/')) || (self.langs.is_some() && crate::routes::is_record_page(conn, &self.public, &url)) {
                            continue;
                        }
                        let lastmod: Option<String> = conn
                            .query_row(
                                "SELECT max(r.created_at) FROM versions v JOIN releases r ON r.id = v.release_id WHERE v.target = ?1",
                                [format!("file:{path}")],
                                |r| r.get(0),
                            )
                            .map_err(fail)?;
                        out.push(self.group(&url, lastmod.map(|d| d.chars().take(10).collect())));
                    }
                    return Ok(Some(out));
                }
                At::Records(w, after) => {
                    let Some(&i) = self.walked.get(w) else {
                        self.end = self.unit;
                        return Ok(None);
                    };
                    let def = &self.public[i];
                    // Each language's address of each record, where it is in that language; with one, the default's.
                    let currents: Vec<crate::langs::Current> = match &self.langs {
                        Some(langs) => langs.list.iter().map(|l| crate::langs::Current::new(langs, &l.code, l.domain.is_some())).collect(),
                        None => vec![],
                    };
                    let asked: Vec<Option<&crate::langs::Current>> = match currents.is_empty() {
                        true => vec![None],
                        false => currents.iter().map(Some).collect(),
                    };
                    let Some((last, pages)) = crate::routes::public_pages_in(conn, def, after, room, &asked)? else {
                        self.at = At::Records(w + 1, i64::MIN);
                        continue;
                    };
                    (self.unit, self.at) = (self.unit + pages.len(), At::Records(w, last));
                    let mut out = vec![];
                    for (urls, at) in pages {
                        let g: LangGroup = urls
                            .into_iter()
                            .zip(&asked)
                            .filter_map(|(url, cur)| {
                                let url = url?;
                                let prefix = cur.map_or("", |c| c.prefix.as_str());
                                let open = !crate::ends::closed(&self.ends, url.strip_prefix(prefix).unwrap_or(&url).trim_start_matches('/'));
                                open.then(|| (cur.map_or(String::new(), |c| c.code.clone()), url, at.clone()))
                            })
                            .collect();
                        if !g.is_empty() {
                            out.push(g);
                        }
                    }
                    return Ok(Some(out));
                }
            }
        }
    }

    /// A page file's address in each language: the same path under each one's prefix (or its own domain).
    fn group(&self, path: &str, lastmod: Option<String>) -> LangGroup {
        let Some(langs) = &self.langs else { return vec![(String::new(), path.to_string(), lastmod)] };
        let mut g = vec![(langs.default_code().unwrap_or_default().to_string(), path.to_string(), lastmod.clone())];
        for l in langs.list.iter().skip(1) {
            let prefix = if l.domain.is_some() { String::new() } else { format!("/{}", l.code) };
            g.push((l.code.clone(), format!("{prefix}{path}"), lastmod.clone()));
        }
        g
    }
}

/// `llms.txt`: the live site's public pages as a plain list an AI assistant can read in one request, in the form
/// assistants look for (a title, then links). The same pages as the sitemap, each once, and current for as long.
pub fn llms(conn: &Connection, origin: &str, name: &str) -> Result<String, String> {
    let one_line = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = format!("# {}\n\n> {origin}\n\n## Pages\n\n", one_line(name));
    let mut pages = Pages::new(conn, false)?;
    while let Some(groups) = pages.next(conn)? {
        for (_, url, lastmod) in groups.iter().flatten() {
            let shown = crate::routes::decode(url).replace(['[', ']'], "");
            out.push_str(&format!("- [{}]({origin}{}){}\n", one_line(&shown), crate::routes::encode(url), lastmod.as_ref().map_or(String::new(), |d| format!(": {d}"))));
        }
    }
    out.push_str(&format!("\n## More\n\n- [Sitemap]({origin}/sitemap.xml)\n"));
    Ok(out)
}

/// Template names a source pulls in with `extends`, `include`, `import` or `from`.
pub fn referenced(src: &str) -> Vec<String> {
    let mut out = vec![];
    for word in ["extends", "include", "import", "from"] {
        let mut rest = src;
        while let Some(at) = rest.find(word) {
            rest = &rest[at + word.len()..];
            let trimmed = rest.trim_start();
            let Some(q) = trimmed.chars().next().filter(|c| *c == '"' || *c == '\'') else { continue };
            if let Some(end) = trimmed[1..].find(q) {
                out.push(trimmed[1..1 + end].to_string());
            }
        }
    }
    out
}

/// The templates other templates pull in, as `mode` sees the site: a layout, a fragment. Such a file is drawn as
/// part of each page that pulls it in, with the values it gets there. The publish check, the per-surface check
/// and the sitemap do not take it for a page of its own; nor does the site, asked for one by its own address,
/// when it cannot be drawn alone (`web::site`).
pub fn pulled_in(conn: &Connection, mode: Mode) -> Result<std::collections::HashSet<String>, String> {
    // Sixty-four sources at a time, by path: a site's pages are never all read at once.
    let sql = match mode {
        Mode::Live => "SELECT path, published FROM site_files WHERE published IS NOT NULL AND path LIKE '%.html' AND path > ?1 ORDER BY path LIMIT 64",
        Mode::Preview => "SELECT path, coalesce(draft, published) FROM site_files WHERE draft_deleted = 0 AND coalesce(draft, published) IS NOT NULL AND path LIKE '%.html' AND path > ?1 ORDER BY path LIMIT 64",
    };
    let mut out = std::collections::HashSet::new();
    let mut after = String::new();
    loop {
        let sources: Vec<(String, String)> = conn
            .prepare(sql)
            .and_then(|mut s| s.query_map([&after], |r| Ok((r.get(0)?, r.get(1)?)))?.collect())
            .map_err(|e| format!("读取站点文件失败：{e}"))?;
        let Some((last, _)) = sources.last() else { return Ok(out) };
        after = last.clone();
        out.extend(sources.iter().flat_map(|(_, json)| referenced(&serde_json::from_str::<String>(json).unwrap_or_default())));
    }
}

/// The default `robots.txt`: everything but the system's own paths, and where the sitemap is.
pub fn robots(origin: &str) -> String {
    format!("User-agent: *\nAllow: /\nDisallow: /admin\nDisallow: /api/\nDisallow: /_hc/\nDisallow: /account/\nDisallow: /mcp\n\nSitemap: {origin}/sitemap.xml\n")
}

/// A file of a front end that came in as it was is that only where the setting that says so (`setting:as_is`, and
/// `setting:ends`, which names its 端) is. A release puts a file live read the way the preview shows it, or not at
/// all: as it came and in the same 端, or as a template. A listed file the live settings would read otherwise once
/// this release is out (the draft of a setting says the one thing, and that setting is not listed) is named with the
/// settings that are missing. A file the release removes is read by nobody; what is no page is held only to the
/// first of the two (as it came by the drafts), as it always was. The settings are not added here: they are the
/// whole system's, and whoever lists one is checked for it as for any target. Asked by every release
/// (`changes::run_publish`) of what it is about to put live, and by its dry run. The same for the live pages a
/// release does not write is `read_as_before`.
pub fn as_is_along(conn: &Connection, list: &[crate::changes::Target]) -> Result<(), String> {
    use crate::changes::Target;
    let listed = |name: &str| list.contains(&Target::Setting(name.to_string()));
    let files: Vec<&str> = list.iter().filter_map(|t| if let Target::File(p) = t { Some(p.as_str()) } else { None }).collect();
    if files.is_empty() && !listed(AS_IS) && !listed(crate::ends::KEY) {
        return Ok(());
    }
    // Each setting as it is live and as the drafts have it, read once.
    let (said, said_seen) = (crate::changes::setting(conn, AS_IS, false), crate::changes::setting(conn, AS_IS, true));
    // No front end as it came, live or waiting: nothing here can be read two ways.
    let none = |all: &Value| all.as_object().is_none_or(|o| o.is_empty());
    if none(&said) && none(&said_seen) {
        return Ok(());
    }
    let (ends, ends_seen) = (crate::ends::load(conn, false), crate::ends::load(conn, true));
    // And as this release leaves them.
    let after = After { said: if listed(AS_IS) { &said_seen } else { &said }, ends: if listed(crate::ends::KEY) { &ends_seen } else { &ends } };
    let end = |all: &Value, ends: &[crate::ends::End], p: &str| wrapped_in(all, ends, p).map(|(end, _)| end);
    let at = |end: &str| if end.is_empty() { "网站本身".to_string() } else { format!("端“{end}”") };
    let mut removed: Option<std::collections::HashSet<String>> = None;
    for p in files {
        let (seen, next) = (end(&said_seen, &ends_seen, p), end(after.said, after.ends, p));
        if seen == next || (seen.is_none() && !is_page(p)) {
            continue;
        }
        if removed.is_none() {
            let going = conn.prepare("SELECT path FROM site_files WHERE draft_deleted = 1").and_then(|mut s| s.query_map([], |r| r.get(0))?.collect());
            removed = Some(going.map_err(|e| format!("读取站点文件失败：{e}"))?);
        }
        if removed.as_ref().is_some_and(|r| r.contains(p)) {
            continue;
        }
        let file = Target::File(p.to_string());
        let missing = waiting(conn, list).join("、");
        // Said only where a take-back waits (live it is as it came there, and the drafts no longer say so of that
        // 端): elsewhere dropping the drafts would drop what the person is making, a new 端 over the folder say.
        let back = match end(&said, &ends, p).is_some_and(|live| said_seen.get(&live).is_none()) {
            true => format!("要是并不想撤掉那个原样导入的前端，就丢掉 {missing} 的草稿。"),
            false => String::new(),
        };
        return Err(match (seen, next) {
            (Some(_), None) => format!("“{file}”是原样导入的前端里的页面：要和 {missing} 一起发布，不然线上会把它当模板来读。请把它们也列进 targets。"),
            (None, _) => format!("“{file}”在预览里是按模板读的页面，可线上的设置还把它所在的地方当成原样导入的前端：要和 {missing} 一起发布，不然它的模板写法会原样发给访客。请把它们也列进 targets。{back}"),
            (Some(a), Some(b)) => format!("“{file}”是原样导入的前端里的页面，预览里它属于{}：要和 {missing} 一起发布，不然线上会把它算在{}里，它里面的地址就对不上了。请把它们也列进 targets。", at(&a), at(&b)),
        });
    }
    read_as_before(conn, list, (&said, &ends[..]), (&said_seen, &ends_seen[..]), &after)
}

/// The two settings as a release leaves them: the drafts of those it lists, the live ones of the rest.
struct After<'a> {
    said: &'a Value,
    ends: &'a [crate::ends::End],
}

/// A page as the site takes one, of those a front end can be: not the server's own, nor what it keeps for itself.
fn is_page(path: &str) -> bool {
    path.ends_with(".html") && !path.starts_with("_hc/") && !kept_by_server(path)
}

/// Of the two settings, those whose draft says something else than what is live and that `list` leaves out.
fn waiting(conn: &Connection, list: &[crate::changes::Target]) -> Vec<String> {
    use crate::changes::Target;
    [AS_IS, crate::ends::KEY]
        .into_iter()
        .filter(|name| crate::changes::setting(conn, name, true) != crate::changes::setting(conn, name, false))
        .map(|name| Target::Setting(name.to_string()))
        .filter(|t| !list.contains(t))
        .map(|t| t.to_string())
        .collect()
}

/// The other half of `as_is_along`: a release of `setting:as_is` or `setting:ends` leaves every live page it does
/// not write sent as it is sent now (`now`: the two settings as they are live): as it came and in the same 端, or
/// read as a template. A page the settings alone would turn from one into the other is named and the release
/// refused. Read as a template, a page that came as it was shows whatever its `{{` happens to mean (one that does
/// not parse is stopped by `check_live`, in words that blame the page); sent as it came, a template shows its
/// source. A page the release writes or removes is the release's own say (`as_is_along` looks at the written).
fn read_as_before(conn: &Connection, list: &[crate::changes::Target], now: (&Value, &[crate::ends::End]), seen: (&Value, &[crate::ends::End]), after: &After) -> Result<(), String> {
    use crate::changes::Target;
    use std::collections::BTreeSet;
    let (said, ends) = now;
    // The 端 whose pages could be sent otherwise: said of now and not after or the other way, or there now and not
    // after or the other way. None: nothing to look at, as for every release that changes neither.
    let keys = |all: &Value| all.as_object().map(|o| o.keys().cloned().collect::<BTreeSet<_>>()).unwrap_or_default();
    let names = |ends: &[crate::ends::End]| ends.iter().map(|e| e.name.clone()).collect::<BTreeSet<_>>();
    let (by_said, by_ends) = (keys(said) != keys(after.said), names(ends) != names(after.ends));
    if !by_said && !by_ends {
        return Ok(());
    }
    let fail = |e: crate::db::Error| format!("读取站点文件失败：{e}");
    // Every live path, as `check_live` reads them on each release; a page as the site takes one (`ends_with`, not
    // `LIKE`, which is blind to case on SQLite only).
    let live: Vec<String> = conn
        .prepare("SELECT path FROM site_files WHERE published IS NOT NULL ORDER BY path")
        .and_then(|mut s| s.query_map([], |r| r.get(0))?.collect())
        .map_err(fail)?;
    let written: std::collections::HashSet<&str> = list.iter().filter_map(|t| if let Target::File(p) = t { Some(p.as_str()) } else { None }).collect();
    let end = |all: &Value, ends: &[crate::ends::End], p: &str| wrapped_in(all, ends, p).map(|(end, _)| end);
    let turned = live
        .iter()
        .filter(|p| is_page(p) && !written.contains(p.as_str()))
        .find_map(|p| Some((p, end(said, ends, p), end(after.said, after.ends, p))).filter(|(_, now, next)| now != next));
    let Some((page, now, next)) = turned else { return Ok(()) };
    // Read by all the drafts as it is read live: the setting left out is what turns it, and listing it is all it takes.
    let unlisted = waiting(conn, list);
    if !unlisted.is_empty() && end(seen.0, seen.1, page) == now {
        return Err(format!(
            "“{}”现在在线上，是按模板读的页面，这次发布没有动它，可只发布这次列出的设置，线上会把它所在的地方当成原样导入的前端，它的模板写法会原样发给访客。{} 也在等着发布，和它一起发布，这一页的读法就不变。请把它也列进 targets。",
            Target::File(page.clone()),
            unlisted.join("、")
        ));
    }
    let name = |by: bool, key: &str| by.then(|| Target::Setting(key.to_string()).to_string());
    let changed: Vec<String> = [name(by_said, AS_IS), name(by_ends, crate::ends::KEY)].into_iter().flatten().collect();
    // What goes with the pages: these, and the one of the two that still waits unlisted (an 端 deleted drafts both).
    // `setting:ends` waiting for something else (another 端 retitled) is not this page's: named only where the
    // drafts put the page in another 端 than it is live in.
    let ends_key = Target::Setting(crate::ends::KEY.to_string()).to_string();
    let moved = crate::ends::of(ends, page).map(|e| &e.name) != crate::ends::of(seen.1, page).map(|e| &e.name);
    let together = changed.iter().cloned().chain(unlisted.into_iter().filter(|u| *u != ends_key || moved)).collect::<Vec<_>>().join("、");
    let settings = changed.join("、");
    let file = Target::File(page.clone());
    let at = |end: &str| if end.is_empty() { "网站本身".to_string() } else { format!("端“{end}”") };
    let home = |ends: &[crate::ends::End]| crate::ends::of(ends, page).map_or_else(String::new, |e| e.name.clone());
    // No `；` in these: the publish page shows a refusal's parts, cut there, as problems of their own.
    Err(match (now, next) {
        (Some(_), None) if home(ends) == home(after.ends) => format!(
            "“{file}”是原样导入的前端里的页面，线上现在照原样发。这次发布之后 {settings} 不再这样说它，线上就会把它当模板来读。要撤掉这个前端，就把它的页面的删除（或换回来的模板）和 {together} 一起发布。要留着它，就把这些草稿都丢掉：{together} 的，还有这些页面的删除。"
        ),
        (Some(a), None) => format!(
            "“{file}”是原样导入的前端里的页面，线上现在属于{}，照原样发。这次发布之后它落在{}，那里没有说是原样导入的，线上就会把它当模板来读。把它的删除（或换回来的模板）和 {together} 一起发布，或者先不发布 {settings}。",
            at(&a),
            at(&home(after.ends))
        ),
        (None, _) => format!(
            "“{file}”线上现在是按模板读的页面。这次发布之后 {settings} 把它所在的地方当成原样导入的前端，它的模板写法会原样发给访客。把它的删除、或改成不用模板写法的页面，和 {together} 一起发布，或者先不发布 {settings}。"
        ),
        (Some(a), Some(b)) => format!(
            "“{file}”是原样导入的前端里的页面，线上现在属于{}。这次发布之后它属于{}，它里面的地址就对不上了。把它的删除、或改好地址的页面，和 {together} 一起发布，或者先不发布 {settings}。",
            at(&a),
            at(&b)
        ),
    })
}

/// The 端 a wrapped front end lives in as it came (`AS_IS`), when `path` (no leading slash) is in one: its name
/// (`""`: the site itself) and what was said of it. Its pages are sent as they are, never read as templates.
pub fn as_is(conn: &Connection, mode: Mode, path: &str) -> Option<(String, Value)> {
    let preview = mode == Mode::Preview;
    let all = crate::changes::setting(conn, AS_IS, preview);
    wrapped_in(&all, &crate::ends::load(conn, preview), path).map(|(end, said)| (end, said.clone()))
}

/// `as_is`, of the setting (`all`) and the 端 already read.
fn wrapped_in<'a>(all: &'a Value, ends: &[crate::ends::End], path: &str) -> Option<(String, &'a Value)> {
    let wrapped = all.as_object().filter(|o| !o.is_empty())?;
    let end = crate::ends::of(ends, path).map_or_else(String::new, |e| e.name.clone());
    wrapped.get(&end).map(|v| (end, v))
}

/// The site files held back from visitors as `mode` sees them: those the list names (`HELD_BACK`), and each a
/// hold keeps (`HOLDS`) until an un-hold of it is live (`UN_HELD`). Every way of serving a file or handing it out
/// asks this. `None` when the marks cannot be read: then every file is held back.
pub fn held_list(conn: &Connection, mode: Mode) -> Option<std::collections::BTreeSet<String>> {
    let preview = mode == Mode::Preview;
    let mut marks: HashMap<String, Value> = HashMap::new();
    let mut stmt = conn.prepare("SELECT key, published, draft, draft_deleted FROM options WHERE key IN (?1, ?2, ?3)").ok()?;
    let rows = stmt.query_map([HELD_BACK, HOLDS, UN_HELD], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<String>>(2)?, r.get::<_, bool>(3)?))).ok()?;
    for row in rows {
        let (key, published, draft, deleting) = row.ok()?;
        let doc = if !preview { published } else if deleting { None } else { draft.or(published) };
        if let Some(doc) = doc {
            marks.insert(key, serde_json::from_str(&doc).ok()?);
        }
    }
    let (none, empty) = (serde_json::Map::new(), vec![]);
    let mut held: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for p in marks.get(HELD_BACK).filter(|v| !v.is_null()).map_or(Some(&empty), Value::as_array)? {
        held.insert(p.as_str()?.to_string());
    }
    let un = marks.get(UN_HELD).filter(|v| !v.is_null()).map_or(Some(&none), Value::as_object)?;
    for (p, hold) in marks.get(HOLDS).filter(|v| !v.is_null()).map_or(Some(&none), Value::as_object)? {
        // A hold that waits is on for what the drafts would put live, not yet for the live copy.
        if (preview || hold["waits"] != true) && un.get(p) != Some(&hold["id"]) {
            held.insert(p.clone());
        }
    }
    Some(held)
}

/// Whether the site file at `path` is kept but not served (`held_list`).
pub fn held_back(conn: &Connection, mode: Mode, path: &str) -> bool {
    held_list(conn, mode).is_none_or(|l| l.contains(path))
}

/// The files held back from visitors (`held_list`) as `mode` sees them, each as it is stored (`stored`), its bytes
/// not read: for a take-out, which hands back every file that came in, these too, and copies one kept beside the
/// database a piece at a time.
pub fn held_back_files(conn: &Connection, mode: Mode) -> Result<Vec<(String, Stored)>, String> {
    let list = held_list(conn, mode).ok_or("读不出哪些站点文件不给访客（held_back）：没有拿出去。")?;
    let mut out = vec![];
    for path in list {
        let Some(stored) = stored(conn, mode, &path)? else { continue };
        out.push((path, stored));
    }
    Ok(out)
}

/// The holds (`HOLDS`) as they are; an error, and nothing written, when they cannot be read.
pub fn holds(conn: &Connection) -> Result<serde_json::Map<String, Value>, String> {
    let doc: Option<Option<String>> = conn.query_row("SELECT published FROM options WHERE key = ?1", [HOLDS], |r| r.get(0)).optional().map_err(|e| format!("读取不对外的文件失败：{e}"))?;
    match doc.flatten().map(|d| serde_json::from_str::<Value>(&d)) {
        None | Some(Ok(Value::Null)) => Ok(serde_json::Map::new()),
        Some(Ok(Value::Object(holds))) => Ok(holds),
        _ => Err("记着哪些文件不对外的那一项读不出来：什么都没有改。".into()),
    }
}

/// Writes the holds into their live copy: they are never a draft.
fn put_holds(conn: &Connection, holds: serde_json::Map<String, Value>) -> Result<(), String> {
    conn.execute(
        "INSERT INTO options(key, published) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET published = excluded.published",
        [HOLDS, &Value::Object(holds).to_string()],
    )
    .map_err(|e| format!("记下不对外的文件失败：{e}"))?;
    Ok(())
}

/// A wrap holds back `paths`: each is under a hold from here on, a new one if it has none that is on. The hold waits
/// for the file's next release, so what is live now stays as it is until something is published.
pub fn hold(conn: &Connection, paths: &[String]) -> Result<(), String> {
    let mut holds = holds(conn)?;
    let un = crate::changes::setting(conn, UN_HELD, false);
    let mut changed = false;
    for p in paths {
        let (id, un_id) = (holds.get(p).and_then(|h| h["id"].as_i64()), un.get(p).and_then(Value::as_i64));
        // On unless a live un-hold names it, waiting or not: an un-hold published before the file's first release
        // opens nothing of what a later wrap holds back.
        let on = holds.contains_key(p) && un_id != id;
        if !on {
            // Numbered past any un-hold already live, which then opens nothing of it.
            holds.insert(p.clone(), json!({ "id": id.max(un_id).unwrap_or(0) + 1, "waits": true }));
            changed = true;
        }
    }
    if changed {
        put_holds(conn, holds)?;
    }
    Ok(())
}

/// A list drafted before holds were kept (a wrap from then, still unpublished) holds its files as a wrap does now:
/// each path it names with no hold gets a hold no un-hold already names, waiting unless the live list names the path
/// (that live copy is held already). Run at start, before anything can rewrite or drop that draft, and again at each
/// release.
pub fn hold_drafted(conn: &Connection) -> Result<(), String> {
    let mut holds = holds(conn)?;
    let un = crate::changes::setting(conn, UN_HELD, false);
    let (list, live) = (crate::changes::setting(conn, HELD_BACK, true), crate::changes::setting(conn, HELD_BACK, false));
    let mut changed = false;
    for p in list.as_array().into_iter().flatten().filter_map(Value::as_str) {
        if !holds.contains_key(p) {
            let mut hold = json!({ "id": un.get(p).and_then(Value::as_i64).unwrap_or(0) + 1 });
            if !live.as_array().is_some_and(|l| l.iter().any(|x| x == p)) {
                hold["waits"] = json!(true);
            }
            holds.insert(p.into(), hold);
            changed = true;
        }
    }
    if changed {
        put_holds(conn, holds)?;
    }
    Ok(())
}

/// What a release does to the holds, in its transaction (`tx`) once it has written what it puts live: a hold that
/// waits is on once its file goes live (`live_files`); a path the list names gets a hold, and a new one when it comes
/// onto the list while un-held, so that taking the list back later leaves it held. `list_before` is the list's live
/// copy before the release, when the release changes it. Answers the files it put live or took off the list that
/// stay held back without the list, which only an un-hold opens.
pub fn holds_land(tx: &Connection, live_files: &[String], list_before: Option<Option<&str>>) -> Result<Vec<String>, String> {
    let paths = |doc: &Value| -> Vec<String> { doc.as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect() };
    let after = paths(&crate::changes::setting(tx, HELD_BACK, false));
    let before = match list_before {
        Some(doc) => paths(&doc.and_then(|d| serde_json::from_str(d).ok()).unwrap_or(Value::Null)),
        None => after.clone(),
    };
    hold_drafted(tx)?;
    let un = crate::changes::setting(tx, UN_HELD, false);
    let mut holds = holds(tx)?;
    let mut changed = false;
    for p in before.iter().chain(&after) {
        let entered = after.contains(p) && !before.contains(p);
        let Some(h) = holds.get_mut(p).and_then(Value::as_object_mut) else {
            // A list from before holds were kept: its paths get one now. One coming onto the list gets one no un-hold
            // already names.
            let id = if entered { un.get(p).and_then(Value::as_i64).unwrap_or(0) + 1 } else { 1 };
            holds.insert(p.clone(), json!({ "id": id }));
            changed = true;
            continue;
        };
        // On the list, a hold is on; coming onto it while un-held, it is a new one, waiting or not.
        if after.contains(p) {
            changed |= h.remove("waits").is_some();
        }
        if entered && un.get(p).is_some_and(|u| Some(u) == h.get("id")) {
            h.insert("id".into(), json!(h["id"].as_i64().unwrap_or(0) + 1));
            changed = true;
        }
    }
    for p in live_files {
        if let Some(h) = holds.get_mut(p).and_then(Value::as_object_mut) {
            changed |= h.remove("waits").is_some();
        }
    }
    if changed {
        put_holds(tx, holds)?;
    }
    let held = held_list(tx, Mode::Live).unwrap_or_default();
    let mut still: Vec<String> = live_files.iter().chain(before.iter()).filter(|p| !after.contains(p) && held.contains(*p)).cloned().collect();
    still.sort();
    still.dedup();
    Ok(still)
}

/// The folder under a system's own (`System::dir`) that keeps the bytes of the site files stored by reference.
pub const FILES_DIR: &str = "site-files";

/// A site file as it is stored. Text, and a binary's base64, is a JSON string in its row. A reference,
/// `{"blob":"<sha256, hex>","size":<bytes>}`, names bytes kept in the system's `site-files` folder (`blob_path`): a
/// later release stores a binary that way. Only a binary file (`is_binary`) is ever stored by reference.
#[derive(Debug, Clone, PartialEq)]
pub enum Stored {
    Text(String),
    Blob(Blob),
}

/// A reference to a site file's bytes: their SHA-256 and their length. A field a later release adds is read past,
/// so going back to this release keeps reading its rows, as long as a row stays under the 4096 bytes the sweep reads
/// a reference in (`blobs::NAMERS`): one longer is not read as naming its bytes.
#[derive(Debug, Clone, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct Blob {
    pub blob: BlobHash,
    pub size: u64,
}

/// A SHA-256 as a reference names it: 64 lowercase hex characters. One is made only through this check (`parse`,
/// `of`, or read from a row), so the name `blob_path` builds from it never leaves the folder.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Deserialize, serde::Serialize)]
#[serde(try_from = "String", into = "String")]
pub struct BlobHash(String);

impl BlobHash {
    pub fn parse(s: &str) -> Option<BlobHash> {
        let hex = s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        hex.then(|| BlobHash(s.to_string()))
    }

    /// The SHA-256 of `bytes`.
    pub fn of(bytes: &[u8]) -> BlobHash {
        use sha2::Digest;
        BlobHash(hex::encode(sha2::Sha256::digest(bytes)))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for BlobHash {
    type Error = String;
    fn try_from(s: String) -> Result<Self, String> {
        BlobHash::parse(&s).ok_or_else(|| format!("“{s}”不是一个 SHA-256"))
    }
}

impl From<BlobHash> for String {
    fn from(h: BlobHash) -> String {
        h.0
    }
}

impl std::fmt::Display for BlobHash {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl Stored {
    /// What a row holds (`published`, `draft`, a version's `doc`), read.
    pub fn parse(path: &str, json: &str) -> Result<Stored, String> {
        let corrupt = |e: String| format!("站点文件“{path}”已损坏：{e}");
        if !json.trim_start().starts_with('{') {
            return serde_json::from_str(json).map(Stored::Text).map_err(|e| corrupt(e.to_string()));
        }
        let b: Blob = serde_json::from_str(json).map_err(|e| corrupt(e.to_string()))?;
        match is_binary(path) {
            true => Ok(Stored::Blob(b)),
            false => Err(corrupt("只有二进制文件按引用存".into())),
        }
    }

    /// Its bytes: text as it is, a binary's base64 decoded, a reference's file read from `files`.
    pub fn bytes(self, path: &str, files: &std::path::Path) -> Result<Vec<u8>, String> {
        match self {
            Stored::Text(t) if is_binary(path) => decode_binary(&t).ok_or_else(|| format!("站点文件“{path}”已损坏：不是有效的 base64。")),
            Stored::Text(t) => Ok(t.into_bytes()),
            Stored::Blob(b) => {
                use std::io::Read;
                let unread = |e: std::io::Error| format!("站点文件“{path}”的内容读不出来（{FILES_DIR}/{}）：{e}", b.blob);
                let short = |len: u64| format!("站点文件“{path}”的内容不完整：应有 {} 字节，只有 {len} 字节。", b.size);
                // The length is the file's own, looked at before a byte is read: a wrong file is not read whole.
                let file = std::fs::File::open(blob_path(files, &b.blob)).map_err(unread)?;
                let len = file.metadata().map_err(unread)?.len();
                if len != b.size {
                    return Err(short(len));
                }
                let mut bytes = Vec::with_capacity(len as usize);
                file.take(len + 1).read_to_end(&mut bytes).map_err(unread)?;
                match bytes.len() as u64 == b.size {
                    true => Ok(bytes),
                    false => Err(short(bytes.len() as u64)),
                }
            }
        }
    }

    /// How many bytes it holds.
    pub fn size(&self, path: &str) -> u64 {
        match self {
            Stored::Text(t) if is_binary(path) => decode_binary(t).map_or(0, |b| b.len() as u64),
            Stored::Text(t) => t.len() as u64,
            Stored::Blob(b) => b.size,
        }
    }
}

/// What a site file is staged with (`changes::stage_file`): text, or a binary's base64, as a row holds it; a
/// binary's bytes; or bytes already put beside the database (`blobs::Writer`).
#[derive(Clone, Copy)]
pub enum Put<'a> {
    Text(&'a str),
    Bytes(&'a [u8]),
    Blob(&'a Blob),
}

impl<'a> From<&'a str> for Put<'a> {
    fn from(t: &'a str) -> Self {
        Put::Text(t)
    }
}

impl<'a> From<&'a String> for Put<'a> {
    fn from(t: &'a String) -> Self {
        Put::Text(t)
    }
}

impl<'a> From<&'a Stored> for Put<'a> {
    fn from(s: &'a Stored) -> Self {
        match s {
            Stored::Text(t) => Put::Text(t),
            Stored::Blob(b) => Put::Blob(b),
        }
    }
}

/// Where the bytes named `hash` are kept in a system's `site-files` folder: `<first two characters>/<hash>`.
pub fn blob_path(files: &std::path::Path, hash: &BlobHash) -> std::path::PathBuf {
    files.join(&hash.0[..2]).join(&hash.0)
}

/// The `site-files` folder of system `name` in the environment whose data folder is `home`: the site's in `home`,
/// another system's in its own folder (`System::dir`).
pub fn files_dir(home: &std::path::Path, name: &str) -> std::path::PathBuf {
    match name == crate::systems::SITE {
        true => home.join(FILES_DIR),
        false => home.join("systems").join(name).join(FILES_DIR),
    }
}

/// Whether two stored forms of a file (`published`, `draft`, a version's `doc`, as JSON) hold the same bytes: a
/// binary's base64 and a reference to the same bytes do.
pub fn same_content(path: &str, a: &str, b: &str) -> bool {
    let reference = |s: &str| s.trim_start().starts_with('{');
    if a == b || !(reference(a) || reference(b)) {
        return a == b;
    }
    match (Stored::parse(path, a), Stored::parse(path, b)) {
        (Ok(Stored::Blob(x)), Ok(Stored::Blob(y))) => x.blob == y.blob,
        (Ok(Stored::Blob(r)), Ok(Stored::Text(t))) | (Ok(Stored::Text(t)), Ok(Stored::Blob(r))) => {
            decode_binary(&t).is_some_and(|bytes| bytes.len() as u64 == r.size && BlobHash::of(&bytes) == r.blob)
        }
        _ => false,
    }
}

/// A site file as `mode` sees it, as it is stored; `None` when it does not exist there.
pub fn stored(conn: &Connection, mode: Mode, path: &str) -> Result<Option<Stored>, String> {
    let row: Option<(Option<String>, Option<String>, bool)> = conn
        .query_row("SELECT published, draft, draft_deleted FROM site_files WHERE path = ?1", [path], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()
        .map_err(|e| format!("读取站点文件“{path}”失败：{e}"))?;
    let Some((published, draft, deleting)) = row else { return Ok(None) };
    let json = match mode {
        Mode::Live => published,
        Mode::Preview if deleting => None,
        Mode::Preview => draft.or(published),
    };
    json.map(|j| Stored::parse(path, &j)).transpose()
}

/// A site file's bytes as `mode` sees it (`Stored::bytes`); `None` when it does not exist there. `files` is the
/// system's `site-files` folder (`System::site_files`).
pub fn bytes(conn: &Connection, files: &std::path::Path, mode: Mode, path: &str) -> Result<Option<Vec<u8>>, String> {
    stored(conn, mode, path)?.map(|s| s.bytes(path, files)).transpose()
}

/// A site file's content as `mode` sees it: its text, or a binary's base64; `None` when it does not exist there. A
/// binary stored by reference is read with `bytes`.
pub fn file(conn: &Connection, mode: Mode, path: &str) -> Result<Option<String>, String> {
    match stored(conn, mode, path)? {
        Some(Stored::Text(t)) => Ok(Some(t)),
        Some(Stored::Blob(_)) => Err(format!("站点文件“{path}”是二进制文件，存在 {FILES_DIR} 里：要按字节读。")),
        None => Ok(None),
    }
}

/// Whether a site file is there as `mode` sees it (`file`), asked without reading it.
pub fn exists(conn: &Connection, mode: Mode, path: &str) -> bool {
    let there = match mode {
        Mode::Live => "published IS NOT NULL",
        Mode::Preview => "draft_deleted = 0 AND coalesce(draft, published) IS NOT NULL",
    };
    conn.query_row(&format!("SELECT EXISTS(SELECT 1 FROM site_files WHERE path = ?1 AND {there})"), [path], |r| r.get(0)).unwrap_or(false)
}

/// A collection's definition as `mode` sees it, with what `viewer` may see of it (a read rule applies record by
/// record), or `None` when the viewer may read nothing.
pub fn visible_scope(conn: &Connection, mode: Mode, name: &str, viewer: crate::access::Viewer, member: Option<&Value>) -> Result<Option<(CollectionDef, crate::access::Scope)>, String> {
    match any_def(conn, mode, name)? {
        Some(d) => Ok(crate::access::read_scope(conn, &d, viewer, member)?.map(|scope| (d, scope))),
        None => Ok(None),
    }
}

/// A collection's definition as `mode` sees it, whoever may read it.
pub fn any_def(conn: &Connection, mode: Mode, name: &str) -> Result<Option<CollectionDef>, String> {
    if !crate::schema::valid_name(name) {
        return Ok(None);
    }
    let def = match mode {
        Mode::Live => crate::changes::live_def(conn, name).ok(),
        Mode::Preview => crate::changes::collection_view(conn, name)?.filter(|(_, st)| *st != "deleting").map(|(d, _)| d),
    };
    Ok(def)
}

/// What a render asks of the thread that holds the database connection.
enum Ask {
    File(String),
    Records { collection: String, filter: Value, sort: Option<String>, limit: i64, offset: i64, id: Option<i64> },
    Search { q: String, collection: Option<String>, limit: usize },
    Count { collection: String, filter: Value },
    /// The size of an uploaded picture, by its name under `/uploads/`.
    Image(String),
}

enum Answer {
    File(Option<String>),
    Records(Vec<Rec>),
    Count(i64),
    Size(Option<(u32, u32)>),
}

/// One field of a record for a template: (name, value, is rich text, change mark, and for a text a person may type
/// on the page, `<field>[@<language>];<what the field is called>`).
type Shown = (String, Value, bool, Option<usize>, Option<String>);

/// One record for a template.
struct Rec(Vec<Shown>);

type Line = (Ask, mpsc::Sender<Result<Answer, String>>);

/// The connection side of a render: answers file and content lookups in the render's mode, and in preview
/// knows which pending change each object belongs to.
struct Server<'c> {
    conn: &'c Connection,
    /// Where uploaded files are: `img()` reads a picture's size there.
    uploads: &'c std::path::Path,
    mode: Mode,
    page: String,
    /// Pending target → its 1-based position in `list_pending`; loaded on first need.
    order: Option<HashMap<String, usize>>,
    /// Marks of changed site files the render loaded.
    files_changed: Vec<usize>,
    asks: usize,
    /// Whose access rules apply: the page's member, else an anonymous visitor.
    viewer: crate::access::Viewer,
    /// That member as the page has them, attributes included: read rules are asked about exactly this person.
    member: Option<Value>,
    /// What the render read, for the page cache: `f:<path>`, `c:<collection>`, `records`.
    deps: std::collections::BTreeSet<String>,
    /// Hand edits (`canvas`) as this render's mode sees them, with those of the record whose own page this is
    /// (`own`) for the templates' elements; loaded on first need.
    canvas: Option<Value>,
    /// The layout of the record whose own page is drawn (`record_layout`), or null.
    own: Value,
    /// The hand edits that are live, for a preview to tell which ones wait; loaded on first need.
    canvas_live: Option<Value>,
    /// The language records are shown in, on a multilingual site.
    lang: Option<crate::langs::Current>,
}

impl Server<'_> {
    fn mark(&mut self, target: &str) -> Result<Option<usize>, String> {
        if self.mode == Mode::Live {
            return Ok(None);
        }
        if self.order.is_none() {
            let order = crate::changes::pending_order(self.conn)?;
            self.order = Some(order.into_iter().enumerate().map(|(i, t)| (t, i + 1)).collect());
        }
        Ok(self.order.as_ref().and_then(|o| o.get(target).copied()))
    }

    fn answer(&mut self, ask: Ask) -> Result<Answer, String> {
        self.asks += 1;
        if self.asks > MAX_ASKS {
            return Err(format!("一个页面最多读取 {MAX_ASKS} 次内容或文件，请减少循环里的 collection()、record() 调用。"));
        }
        match &ask {
            Ask::File(path) => self.deps.insert(format!("f:{path}")),
            Ask::Records { collection, .. } | Ask::Count { collection, .. } => self.deps.insert(format!("c:{collection}")),
            Ask::Search { .. } => self.deps.insert("records".into()),
            // An upload is named by its content: it never changes under a cached page.
            Ask::Image(_) => false,
        };
        match ask {
            Ask::File(path) => {
                if check_path(&path).is_err() || is_binary(&path) {
                    return Ok(Answer::File(None));
                }
                let Some(source) = file(self.conn, self.mode, &path)? else { return Ok(Answer::File(None)) };
                // Hand edits that wait to be published are a change the preview marks, like a changed file.
                let mark = match self.mark(&format!("setting:{}", crate::canvas::KEY))? {
                    Some(n) => Some((n, self.canvas_live.get_or_insert_with(|| crate::changes::setting(self.conn, crate::canvas::KEY, false)).clone())),
                    None => None,
                };
                let own = &self.own;
                let canvas = self.canvas.get_or_insert_with(|| {
                    let mut doc = crate::changes::setting(self.conn, crate::canvas::KEY, self.mode == Mode::Preview);
                    // An element of a template styled for this one record carries its id on this record's page.
                    for (key, el) in own["els"].as_object().into_iter().flatten().filter(|(key, _)| crate::canvas::parse_src(key).is_some()) {
                        if doc["els"].get(key).is_none() {
                            if !doc["els"].is_object() {
                                doc = json!({ "els": {} });
                            }
                            doc["els"][key] = el.clone();
                        }
                    }
                    doc
                });
                let source = crate::canvas::annotate(&path, &source, canvas, self.mode == Mode::Preview, mark.as_ref().map(|(n, live)| (*n, live)));
                let Some(n) = self.mark(&format!("file:{path}"))? else { return Ok(Answer::File(Some(source))) };
                self.files_changed.push(n);
                // A changed fragment is fenced so the finished page can show it as a region. The page itself,
                // and anything that extends another template, is a change of the whole page instead.
                if path == self.page || source.contains("extends") {
                    return Ok(Answer::File(Some(source)));
                }
                Ok(Answer::File(Some(format!("{REG_OPEN}{path}{REG_MID}{n}{REG_END_HEAD}{source}{REG_CLOSE}"))))
            }
            Ask::Records { collection, filter, sort, limit, offset, id } => self.records(&collection, &filter, sort, limit, offset, id.map(|id| vec![id])).map(Answer::Records),
            Ask::Count { collection, filter } => self.count(&collection, &filter).map(Answer::Count),
            Ask::Image(name) => Ok(Answer::Size(crate::media::size_in(self.uploads, &name).map(|(w, h, _)| (w, h)))),
            Ask::Search { q, collection, limit } => {
                let hits = crate::search::search_in(self.conn, &q, collection.as_deref(), self.viewer, limit, self.lang.as_ref())?;
                // The records as this render sees them (drafts in preview), read a collection at a time.
                let mut ids: BTreeMap<String, Vec<i64>> = BTreeMap::new();
                for hit in &hits {
                    ids.entry(hit.collection.clone()).or_default().push(hit.id);
                }
                let mut found = HashMap::new();
                for (c, ids) in ids {
                    for rec in self.records(&c, &Value::Null, None, ids.len() as i64, 0, Some(ids))? {
                        found.insert((c.clone(), rec.0[0].1.as_i64()), rec);
                    }
                }
                // In the order they were found, each with where it came from.
                let mut out = vec![];
                for hit in hits {
                    if let Some(mut rec) = found.remove(&(hit.collection.clone(), Some(hit.id))) {
                        rec.0.push(("_collection".into(), json!(hit.collection), false, None, None));
                        rec.0.push(("_snippet".into(), json!(hit.snippet), false, None, None));
                        out.push(rec);
                    }
                }
                Ok(Answer::Records(out))
            }
        }
    }

    /// What a read rule makes the page depend on beyond the collection it lists. The other collections it looked
    /// into: when they change the page is drawn again, or it would go on showing what the rule no longer lets
    /// through. And the time, when the rule asks it: such a page changes with no change in the data, so it is
    /// marked and a marked page is not kept in the page cache.
    fn rule_deps(&mut self, scope: &crate::access::Scope) {
        let crate::access::Scope::Rule(rule) = scope else { return };
        self.deps.extend(rule.reads.iter().map(|c| format!("c:{c}")));
        if rule.by_clock {
            self.deps.insert(CLOCK.into());
        }
    }

    /// How many records `collection()` would list without a limit: for page numbers. Records hidden in the page's
    /// language (a collection set to hide untranslated ones) are still counted.
    fn count(&mut self, name: &str, filter: &Value) -> Result<i64, String> {
        use crate::query::{Query, Status};
        let Some((def, scope)) = visible_scope(self.conn, self.mode, name, self.viewer, self.member.as_ref())? else { return Ok(0) };
        self.rule_deps(&scope);
        let filters = if filter.is_null() { vec![] } else { crate::query::parse_filter(&def, filter)? };
        let live = self.mode == Mode::Live;
        let status = if live { vec![] } else { vec![Status::Draft, Status::Changed, Status::Published] };
        let mut q = Query { filters, status, sort: None, limit: 1, offset: 0, owner: None, search: None, rule: None, ids: None, scan: false };
        scope.apply(&mut q);
        Ok(crate::query::run(self.conn, &def, &q, live)?.1)
    }

    /// Records of `name` this render may show; with `ids`, only those.
    fn records(&mut self, name: &str, filter: &Value, sort: Option<String>, limit: i64, offset: i64, ids: Option<Vec<i64>>) -> Result<Vec<Rec>, String> {
        use crate::query::{Query, Status};
        let Some((def, scope)) = visible_scope(self.conn, self.mode, name, self.viewer, self.member.as_ref())? else {
            // Members-only content for a visitor who is not logged in: nothing, rather than a broken page.
            return match any_def(self.conn, self.mode, name)? {
                Some(d) if matches!(d.access.read, crate::schema::Read::Members | crate::schema::Read::Owner) => Ok(vec![]),
                _ => Err(format!("集合“{name}”不存在、没有上线或不公开，网站读不到它。")),
            };
        };
        self.rule_deps(&scope);
        let filters = if filter.is_null() { vec![] } else { crate::query::parse_filter(&def, filter)? };
        let sort = sort.map(|s| match s.strip_prefix('-') {
            Some(f) => (f.to_string(), true),
            None => (s, false),
        });
        let live = self.mode == Mode::Live;
        // Preview: drafts over live copies, without records waiting to be deleted.
        let status = if live { vec![] } else { vec![Status::Draft, Status::Changed, Status::Published] };
        let mut q = Query { filters, status, sort, limit, offset, owner: None, search: None, rule: None, ids, scan: false };
        scope.apply(&mut q);
        let mut rows = crate::query::rows(self.conn, &def, &q, live)?;
        let mut out = vec![];
        let lang = self.lang.clone().filter(|l| !l.is_default());
        if let Some(l) = &lang {
            rows.retain(|row| crate::langs::visible(&def, &row.raw, &l.code, &l.default));
        }
        // Where each lives, looked up for all of them at once. In another language from the stored record, which
        // has the translations (a translated slug among them).
        let docs: Vec<(i64, &Value)> = rows.iter().map(|row| (row.id, if lang.is_some() { &row.raw } else { &row.doc })).collect();
        let urls = crate::routes::urls_for_in(self.conn, self.mode, &def, &docs, self.lang.as_ref());
        // In a preview a record's texts say which record and field they are (`finish` puts it on the element that
        // holds one), and the elements of a rich text are named like a template's, so typing on the page changes
        // the record.
        // ponytail: a page in another language shows translations, and typing there should change the translation.
        // Until it does, its texts say which language they are in (`@<code>`), which the canvas refuses in words,
        // and its rich text is drawn as written: no element of it is named, and the record's own layout, made for
        // the default language's text, is not applied.
        let typed = self.mode == Mode::Preview;
        let other = lang.as_ref().map(|l| format!("@{}", l.code)).unwrap_or_default();
        for (mut row, url) in rows.into_iter().zip(urls) {
            if let Some(l) = &lang {
                row.doc = crate::langs::localize(&def, &row.raw, &l.chain, &l.default);
            }
            let mark = self.mark(&format!("record:{}", row.id))?;
            // A changed record: only the fields that differ from the live copy are marked.
            let live_copy = match (mark, row.status) {
                (Some(_), "changed") => {
                    let doc: Option<String> = self.conn
                        .query_row("SELECT published FROM records WHERE id = ?1", [row.id], |r| r.get(0))
                        .map_err(|e| format!("读取记录 {} 失败：{e}", row.id))?;
                    doc.and_then(|d| serde_json::from_str::<Value>(&d).ok()).map(|d| match &lang {
                        Some(l) => crate::langs::localize(&def, &d, &l.chain, &l.default),
                        None => crate::schema::project(&def, &d),
                    })
                }
                _ => None,
            };
            let mut fields = vec![("id".to_string(), json!(row.id), false, None, None)];
            fields.push(("url".to_string(), json!(url), false, None, None));
            for f in &def.fields {
                let mut v = row.doc.get(&f.name).cloned().unwrap_or(Value::Null);
                let changed = live_copy.as_ref().is_none_or(|old| old.get(&f.name) != Some(&v));
                if let (FieldType::Richtext, Value::String(html)) = (&f.kind, &v) {
                    if html.contains("/_r/") {
                        self.deps.insert("records".into());
                    }
                    let shown = crate::routes::expand_refs_in(self.conn, self.mode, html, self.viewer, self.lang.as_ref());
                    // Its elements carry what the record's own layout says of them (`canvas::PAGE`), live too.
                    v = Value::String(if lang.is_none() { crate::canvas::annotate(&crate::canvas::record_path(row.id, &f.name), &shown, &row.raw[crate::canvas::PAGE], typed, None) } else { shown });
                }
                let on_page = (typed && !f.multiple && matches!(f.kind, FieldType::Text | FieldType::Richtext)).then(|| format!("{}{other};{}", f.name, f.title));
                fields.push((f.name.clone(), v, f.kind == FieldType::Richtext, mark.filter(|_| changed), on_page));
            }
            out.push(Rec(fields));
        }
        Ok(out)
    }
}

/// Markers a preview render leaves in its output for `finish` to turn into elements. Private-use characters,
/// removed from content before it reaches a template.
const VAL_OPEN: char = '\u{E000}';
const VAL_MID: char = '\u{E001}';
const VAL_CLOSE: char = '\u{E002}';
const REG_OPEN: char = '\u{E003}';
const REG_MID: char = '\u{E004}';
const REG_END_HEAD: char = '\u{E005}';
const REG_CLOSE: char = '\u{E006}';
/// What a text with nothing in it is, on its record's own page in a preview: something, so a template that draws
/// the text's element only when there is a text still draws it, and a person has a place to write. `finish`
/// takes it out again like every marker.
const EMPTY: char = '\u{E007}';

fn is_marker(c: char) -> bool {
    ('\u{E000}'..='\u{E007}').contains(&c)
}

fn strip_marker_chars(v: &mut Value) {
    match v {
        Value::String(s) if s.chars().any(is_marker) => s.retain(|c| !is_marker(c)),
        Value::Array(a) => a.iter_mut().for_each(strip_marker_chars),
        Value::Object(o) => o.values_mut().for_each(strip_marker_chars),
        _ => {}
    }
}

/// What a preview says about a field's value where a page prints it: the pending change it is part of, and, for a
/// text a person may type on the page, `<record>:<field>[@<language>]`, followed on the record's own page by
/// `;<rich or text>;<what the field is called>`.
#[derive(Debug, Clone, PartialEq)]
struct Mark {
    change: Option<usize>,
    field: Option<String>,
}

/// The value a marked field produced last, until something is printed: lets the formatter mark exactly
/// `{{ item.field }}` while comparisons and filters see the plain value.
type LastRead = Arc<Mutex<Option<(minijinja::Value, Mark)>>>;

/// A record in a template: a map whose marked fields remember being read.
#[derive(Debug)]
struct Record {
    values: BTreeMap<String, minijinja::Value>,
    marks: BTreeMap<String, Mark>,
    last: LastRead,
}

impl Object for Record {
    fn repr(self: &Arc<Self>) -> ObjectRepr {
        ObjectRepr::Map
    }

    fn get_value(self: &Arc<Self>, key: &minijinja::Value) -> Option<minijinja::Value> {
        let key = key.as_str()?;
        let v = self.values.get(key)?.clone();
        if let Some(m) = self.marks.get(key) {
            *self.last.lock().unwrap_or_else(|e| e.into_inner()) = Some((v.clone(), m.clone()));
        }
        Some(v)
    }

    fn enumerate(self: &Arc<Self>) -> Enumerator {
        Enumerator::Values(self.values.keys().map(|k| minijinja::Value::from(k.as_str())).collect())
    }
}

/// `request` as templates see it: `path`, and `query`, whose reading is noted (`QUERY`). However it is reached (by
/// name, by going through the object, by printing it), it is noted.
struct Asked {
    path: minijinja::Value,
    query: minijinja::Value,
    read: Arc<std::sync::atomic::AtomicBool>,
}

impl Asked {
    fn query(&self) -> minijinja::Value {
        self.read.store(true, std::sync::atomic::Ordering::Relaxed);
        self.query.clone()
    }
}

impl std::fmt::Debug for Asked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("request").field("path", &self.path).field("query", &self.query()).finish()
    }
}

impl Object for Asked {
    fn repr(self: &Arc<Self>) -> ObjectRepr {
        ObjectRepr::Map
    }

    fn get_value(self: &Arc<Self>, key: &minijinja::Value) -> Option<minijinja::Value> {
        match key.as_str()? {
            "path" => Some(self.path.clone()),
            "query" => Some(self.query()),
            _ => None,
        }
    }

    fn enumerate(self: &Arc<Self>) -> Enumerator {
        self.query();
        Enumerator::Str(&["path", "query"])
    }
}

fn to_template(rec: Rec, last: &LastRead, own: bool) -> minijinja::Value {
    let mut values = BTreeMap::new();
    let mut marks = BTreeMap::new();
    let id = rec.0.first().and_then(|(_, id, ..)| id.as_i64());
    for (name, mut v, rich, change, called) in rec.0 {
        strip_marker_chars(&mut v);
        // On its own page (`own`), a text with nothing in it keeps its place (`EMPTY`).
        if own && called.is_some() && (v.is_null() || v.as_str().is_some_and(|s| s.trim().is_empty())) {
            v = Value::String(EMPTY.to_string());
        }
        // Rich text was cleaned when it was written: it renders as HTML.
        let value = match (&v, rich) {
            (Value::String(s), true) => minijinja::Value::from_safe_string(s.clone()),
            _ => minijinja::Value::from_serialize(&v),
        };
        // On the record's own page it also says which kind of text it is (the pen adds into the rich one) and
        // what the field is called (an empty place shows it).
        let field = called.zip(id).map(|(called, id)| {
            let (of, title) = called.split_once(';').unwrap_or((&called, ""));
            if own { format!("{id}:{of};{};{}", if rich { "rich" } else { "text" }, title.replace(is_marker, "")) } else { format!("{id}:{of}") }
        });
        if change.is_some() || field.is_some() {
            marks.insert(name.clone(), Mark { change, field });
        }
        values.insert(name, value);
    }
    minijinja::Value::from_object(Record { values, marks, last: last.clone() })
}

/// Sends lookups to the connection thread of the render under way: each render points it at its own, and takes
/// it away again when it ends. Between renders it leads nowhere.
#[derive(Clone, Default)]
struct Asker(Arc<Mutex<Option<mpsc::Sender<Line>>>>);

impl Asker {
    fn point(&self, to: Option<mpsc::Sender<Line>>) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = to;
    }

    fn ask(&self, ask: Ask) -> Result<Answer, minijinja::Error> {
        let (tx, rx) = mpsc::channel();
        let gone = || minijinja::Error::new(ErrorKind::InvalidOperation, "渲染已中止。");
        let to = self.0.lock().unwrap_or_else(|e| e.into_inner()).clone().ok_or_else(gone)?;
        to.send((ask, tx)).map_err(|_| gone())?;
        rx.recv().map_err(|_| gone())?.map_err(|e| minijinja::Error::new(ErrorKind::InvalidOperation, e))
    }

    fn records(&self, ask: Ask) -> Result<Vec<Rec>, minijinja::Error> {
        match self.ask(ask)? {
            Answer::Records(r) => Ok(r),
            Answer::File(_) | Answer::Count(_) | Answer::Size(_) => Ok(vec![]),
        }
    }
}

/// An environment with the templates it has loaded, kept from one render of a page for the next: what its
/// functions ask goes through `asker`.
struct Kept {
    env: Environment<'static>,
    asker: Asker,
    last: LastRead,
}

/// Environments kept, by the page they rendered, with the bytes of template source each holds; and those bytes
/// in all.
type KeptAll = (HashMap<String, Vec<(Kept, usize)>>, usize);
static KEPT: std::sync::LazyLock<Mutex<KeptAll>> = std::sync::LazyLock::new(Default::default);
/// The most template source kept, and the most environments for one page (as many renders of it as run at once).
// ponytail: past the bytes everything kept is let go at once; drop the least used first if sites ever hold more
// template source than this.
const MAX_KEPT_BYTES: usize = 16 << 20;
const MAX_KEPT_EACH: usize = 8;

impl Kept {
    fn take(page: &str) -> Option<Kept> {
        let mut all = KEPT.lock().unwrap_or_else(|e| e.into_inner());
        let (kept, size) = all.0.get_mut(page)?.pop()?;
        all.1 -= size;
        Some(kept)
    }

    fn give(self, page: &str) {
        let size: usize = self.env.templates().map(|(_, t)| t.source().len()).sum();
        let mut all = KEPT.lock().unwrap_or_else(|e| e.into_inner());
        if all.1 + size > MAX_KEPT_BYTES {
            *all = Default::default();
        }
        let of_page = all.0.entry(page.to_string()).or_default();
        if of_page.len() < MAX_KEPT_EACH {
            of_page.push((self, size));
            all.1 += size;
        }
    }

    /// Forgets every template that is not, to the letter, what the site has now: asked of this render's own
    /// connection, so of the very state the page is drawn from, before the render starts (on the connection's
    /// own thread, not once a template through the render's channel). What a publish changed is read and
    /// compiled again; what it left alone is not. (A file read here that the page turns out not to use still
    /// counts among what the page depends on: too much, never too little.)
    fn refresh(&mut self, server: &mut Server) {
        let mut same = |name: &str, source: &str| FALLBACKS.iter().any(|(n, _)| *n == name) || matches!(server.answer(Ask::File(name.to_string())), Ok(Answer::File(Some(now))) if now == source);
        let stale: Vec<String> = self.env.templates().filter(|(name, t)| !same(name, t.source())).map(|(name, _)| name.to_string()).collect();
        for name in stale {
            self.env.remove_template(&name);
        }
    }
}

/// Renders on its own thread; every lookup goes to the connection thread through `to`. A live page is rendered by
/// an environment kept from its last render when there is one (`Kept`), so its templates are compiled once for
/// each version of them, not for each visitor. A preview builds its own every time: what it loads carries the
/// marks of that one render.
fn render_thread(to: mpsc::Sender<Line>, mode: Mode, page: &str, ctx: Value, kept: Option<Kept>) -> Result<(String, bool), String> {
    let kept = kept.unwrap_or_else(|| {
        let (asker, last) = (Asker::default(), LastRead::default());
        Kept { env: environment(asker.clone(), last.clone(), mode), asker, last }
    });
    kept.asker.point(Some(to));
    *kept.last.lock().unwrap_or_else(|e| e.into_inner()) = None;
    let html = draw(&kept, page, ctx);
    // The connection thread answers until nothing can ask it any more.
    kept.asker.point(None);
    if html.is_ok() && mode == Mode::Live {
        kept.give(page);
    }
    html
}

/// The environment every page is rendered in; its functions look things up through `asker`.
fn environment(asker: Asker, last: LastRead, mode: Mode) -> Environment<'static> {
    let mut env = Environment::new();
    // A page is rendered with whatever context its route has: a value it does not get renders empty.
    env.set_undefined_behavior(UndefinedBehavior::Chainable);
    env.set_fuel(Some(FUEL));
    // Output is HTML whatever the template's own extension: an included `.svg` or `.txt` escapes values too.
    env.set_auto_escape_callback(|_| minijinja::AutoEscape::Html);
    // Template text: the site's own string table for the page's language, then the built-in catalog.
    env.add_filter("t", |state: &minijinja::State, value: minijinja::Value| -> String {
        if let (Some(s), Some(table)) = (value.as_str(), state.lookup("_strings")) {
            if let Ok(t) = table.get_attr(s) {
                if let Some(t) = t.as_str() {
                    return t.to_string();
                }
            }
        }
        crate::i18n::filter(state, value)
    });
    // An uploaded image at a width that fits where it is shown: `{{ p.image|thumb(640) }}`.
    env.add_filter("thumb", |src: minijinja::Value, w: u32| -> String {
        let s = src.as_str().unwrap_or_default().to_string();
        let raster = s.split(['?', '#']).next().is_some_and(|p| {
            let p = p.to_ascii_lowercase();
            p.starts_with("/uploads/") && [".jpg", ".jpeg", ".png", ".webp"].iter().any(|e| p.ends_with(e))
        });
        if raster && !s.contains('?') { format!("{s}?w={}", crate::media::snap_width(w)) } else { s }
    });
    // An uploaded picture as a whole tag: `{{ img(p.cover, alt=p.title, sizes="50vw", class="cover") }}`. Every width
    // below the picture's own in `srcset`, its real size so the page does not jump while it loads, loaded when it
    // comes into view (`eager=true` for the first one a visitor sees). No picture, no tag.
    let a = asker.clone();
    env.add_function("img", move |src: minijinja::Value, kwargs: Kwargs| -> Result<minijinja::Value, minijinja::Error> {
        let alt = kwargs.get::<Option<String>>("alt")?.unwrap_or_default();
        let sizes = kwargs.get::<Option<String>>("sizes")?.unwrap_or_else(|| "100vw".into());
        let class = kwargs.get::<Option<String>>("class")?;
        let eager = kwargs.get::<Option<bool>>("eager")?.unwrap_or(false);
        kwargs.assert_all_used()?;
        let src = src.as_str().unwrap_or_default().trim().to_string();
        if src.is_empty() {
            return Ok(minijinja::Value::from_safe_string(String::new()));
        }
        let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;");
        let size = match src.strip_prefix("/uploads/").filter(|name| !name.contains(['?', '#'])) {
            Some(name) => match a.ask(Ask::Image(name.to_string()))? {
                Answer::Size(s) => s,
                _ => None,
            },
            None => None,
        };
        let mut tag = String::from("<img");
        let mut put = |name: &str, value: &str| tag.push_str(&format!(" {name}=\"{}\"", esc(value)));
        match size {
            Some((w, h)) => {
                // Smaller copies exist for JPEG, PNG and WebP (see `media::thumb`).
                let resizable = [".jpg", ".png", ".webp"].iter().any(|e| src.ends_with(e));
                let below: Vec<u32> = crate::media::WIDTHS.iter().copied().filter(|x| resizable && *x < w).collect();
                match below.iter().copied().find(|x| *x >= 828) {
                    Some(x) => put("src", &format!("{src}?w={x}")),
                    None => put("src", &src),
                }
                if !below.is_empty() {
                    let mut set: Vec<String> = below.iter().map(|x| format!("{src}?w={x} {x}w")).collect();
                    set.push(format!("{src} {w}w"));
                    put("srcset", &set.join(", "));
                    put("sizes", &sizes);
                }
                put("width", &w.to_string());
                put("height", &h.to_string());
            }
            None => put("src", &src),
        }
        put("alt", &alt);
        if let Some(class) = class.filter(|c| !c.is_empty()) {
            put("class", &class);
        }
        tag.push_str(if eager { " fetchpriority=\"high\" decoding=\"async\">" } else { " loading=\"lazy\" decoding=\"async\">" });
        Ok(minijinja::Value::from_safe_string(tag))
    });
    let page_lang = |state: &minijinja::State| state.lookup("lang").and_then(|l| l.as_str().map(String::from)).unwrap_or_else(|| "zh".into());
    // Given nothing (a field left empty, an attribute this member lacks) they give nothing, as the value itself
    // would without a filter; a value of the wrong type is still an error.
    env.add_filter("date", move |state: &minijinja::State, value: Option<String>| value.map(|v| crate::langs::format_date(&v, &page_lang(state))).unwrap_or_default());
    env.add_filter("number", move |state: &minijinja::State, value: Option<f64>, decimals: Option<usize>| {
        value.map(|v| crate::langs::format_number(v, &page_lang(state), decimals.unwrap_or(0))).unwrap_or_default()
    });
    env.add_filter("money", move |state: &minijinja::State, value: Option<f64>, currency: Option<String>| {
        value.map(|v| crate::langs::format_money(v, currency.as_deref().unwrap_or("CNY"), &page_lang(state))).unwrap_or_default()
    });
    let a = asker.clone();
    env.set_loader(move |name| {
        if let Some((_, source)) = FALLBACKS.iter().find(|(n, _)| *n == name) {
            return Ok(Some(source.to_string()));
        }
        match a.ask(Ask::File(name.to_string()))? {
            Answer::File(f) => Ok(f),
            Answer::Records(_) | Answer::Count(_) | Answer::Size(_) => Ok(None),
        }
    });
    let (a, l) = (asker.clone(), last.clone());
    env.add_function("collection", move |name: String, filter: Option<minijinja::Value>, sort: Option<String>, limit: Option<i64>, kwargs: Kwargs| {
        let filter = kwargs.get::<Option<minijinja::Value>>("filter")?.or(filter);
        let sort = kwargs.get::<Option<String>>("sort")?.or(sort);
        let limit = kwargs.get::<Option<i64>>("limit")?.or(limit).unwrap_or(20);
        let offset = kwargs.get::<Option<i64>>("offset")?.unwrap_or(0);
        kwargs.assert_all_used()?;
        let filter = serde_json::to_value(&filter).map_err(|e| minijinja::Error::new(ErrorKind::InvalidOperation, e.to_string()))?;
        let recs = a.records(Ask::Records { collection: name, filter, sort, limit, offset, id: None })?;
        Ok(minijinja::Value::from(recs.into_iter().map(|r| to_template(r, &l, false)).collect::<Vec<_>>()))
    });
    let a = asker.clone();
    // count("news", filter={...}): how many records collection() would list, for page numbers.
    env.add_function("count", move |name: String, kwargs: Kwargs| {
        let filter = kwargs.get::<Option<minijinja::Value>>("filter")?;
        kwargs.assert_all_used()?;
        let filter = serde_json::to_value(&filter).map_err(|e| minijinja::Error::new(ErrorKind::InvalidOperation, e.to_string()))?;
        match a.ask(Ask::Count { collection: name, filter })? {
            Answer::Count(n) => Ok(n),
            _ => Ok(0),
        }
    });
    let (a, l) = (asker.clone(), last.clone());
    env.add_function("search", move |q: String, kwargs: Kwargs| {
        let collection = kwargs.get::<Option<String>>("collection")?;
        let limit = kwargs.get::<Option<i64>>("limit")?.unwrap_or(20).clamp(1, 50) as usize;
        kwargs.assert_all_used()?;
        let recs = a.records(Ask::Search { q, collection, limit })?;
        Ok(minijinja::Value::from(recs.into_iter().map(|r| to_template(r, &l, false)).collect::<Vec<_>>()))
    });
    let (a, l) = (asker, last.clone());
    env.add_function("record", move |name: String, id: i64| {
        let recs = a.records(Ask::Records { collection: name, filter: Value::Null, sort: None, limit: 1, offset: 0, id: Some(id) })?;
        Ok(recs.into_iter().next().map_or(minijinja::Value::from(()), |r| to_template(r, &l, false)))
    });
    // A value that is nothing (a field nobody filled in) prints nothing: the engine's own word for it is "None",
    // which no page means to show.
    fn print(out: &mut minijinja::Output, state: &minijinja::State, value: &minijinja::Value) -> Result<(), minijinja::Error> {
        if value.is_none() { Ok(()) } else { minijinja::escape_formatter(out, state, value) }
    }
    if mode == Mode::Preview {
        env.set_formatter(move |out, state, value| {
            let mark = last.lock().unwrap_or_else(|e| e.into_inner()).take().filter(|(v, _)| v == value).map(|(_, m)| m);
            if let Some(m) = &mark {
                let change = m.change.map(|n| n.to_string()).unwrap_or_default();
                out.write_str(&format!("{VAL_OPEN}{change};{}{VAL_MID}", m.field.as_deref().unwrap_or_default()))?;
            }
            print(out, state, value)?;
            if mark.is_some() {
                out.write_str(&VAL_CLOSE.to_string())?;
            }
            Ok(())
        });
    } else {
        env.set_formatter(print);
    }
    env
}

/// One page out of `kept`'s environment, and whether it read the query (`QUERY`).
fn draw(kept: &Kept, page: &str, ctx: Value) -> Result<(String, bool), String> {
    let read = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let request = Asked { path: minijinja::Value::from_serialize(&ctx["request"]["path"]), query: minijinja::Value::from_serialize(&ctx["request"]["query"]), read: read.clone() };
    let ctx_value = minijinja::context! { request => minijinja::Value::from_object(request), ..minijinja::Value::from_serialize(&ctx) };
    // A record's page: the record is `item`, read like `record()` reads it (so the preview marks its changes).
    let ctx_value = match (ctx["route"]["collection"].as_str(), ctx["route"]["id"].as_i64()) {
        (Some(c), Some(id)) => {
            let recs = kept
                .asker
                .records(Ask::Records { collection: c.to_string(), filter: Value::Null, sort: None, limit: 1, offset: 0, id: Some(id) })
                .map_err(|e| template_error(&e))?;
            let item = recs.into_iter().next().map_or(minijinja::Value::from(()), |r| to_template(r, &kept.last, true));
            minijinja::context! { item => item, ..ctx_value }
        }
        _ => ctx_value,
    };
    let html = kept.env.get_template(page).and_then(|t| t.render(ctx_value)).map_err(|e| template_error(&e))?;
    Ok((html, read.load(std::sync::atomic::Ordering::Relaxed)))
}

/// A record's own layout as `mode` sees it (`canvas::PAGE` in its document): how the elements of its body, and
/// of the templates on its own page, are placed and styled for this one record. Null when it has none.
pub fn record_layout(conn: &Connection, mode: Mode, id: i64) -> Value {
    let sql = match mode {
        Mode::Live => "SELECT published FROM records WHERE id = ?1",
        Mode::Preview => "SELECT CASE WHEN draft_deleted <> 0 THEN NULL ELSE coalesce(draft, published) END FROM records WHERE id = ?1",
    };
    let doc: Option<String> = conn.query_row(sql, [id], |r| r.get(0)).optional().ok().flatten().flatten();
    doc.and_then(|d| serde_json::from_str::<Value>(&d).ok()).map_or(Value::Null, |mut d| d[crate::canvas::PAGE].take())
}

/// A rendered page. In preview, `page_changes` are the marks of changed files that shaped the whole page
/// (the page itself, its layouts, fragments that could not be shown as a region).
pub struct Rendered {
    pub html: String,
    pub page_changes: Vec<usize>,
    /// What the page read (see `cache`).
    pub deps: std::collections::BTreeSet<String>,
    /// In a preview: the record fields it printed (`<record>:<field>`, as `data-hc-field` names them), and the rich
    /// texts whose elements it drew, each once.
    pub fields: Vec<String>,
}

/// Renders the template at `page` (a site file, or a built-in `_hc/` template) with `ctx` plus the site
/// functions `collection(name, filter?, sort?, limit?, offset?)`, `record(collection, id)` and
/// `search(q, collection?, limit?)` (published records this visitor may read, each with `_collection` and `_snippet`). Lookups run on
/// `conn`, the caller's connection, so a render inside the publish transaction sees what is about to go live.
pub fn render(conn: &Connection, uploads: &std::path::Path, mode: Mode, page: &str, ctx: Value) -> Result<Rendered, String> {
    // A page of a front end wrapped as it came is its own, not a template of this server's: never evaluated, its
    // `{{ … }}` is text. Marked for the canvas like a template in the preview; live, only an element with edits that
    // are live and not yet written into it carries its id (`canvas::annotate` reads nothing else of it).
    if !page.starts_with("_hc/") && as_is(conn, mode, page).is_some() {
        let src = file(conn, mode, page)?.ok_or_else(|| format!("没有页面“{page}”。"))?;
        let preview = mode == Mode::Preview;
        let doc = crate::changes::setting(conn, crate::canvas::KEY, preview);
        let (mark, page_changes) = match preview {
            true => {
                let order = crate::changes::pending_order(conn)?;
                let at = |t: &str| order.iter().position(|o| o == t).map(|i| i + 1);
                let canvas = format!("setting:{}", crate::canvas::KEY);
                (at(&canvas).map(|n| (n, crate::changes::setting(conn, crate::canvas::KEY, false))), at(&format!("file:{page}")).into_iter().collect())
            }
            false => (None, vec![]),
        };
        let html = crate::canvas::annotate(page, &src, &doc, preview, mark.as_ref().map(|(n, live)| (*n, live)));
        // What the tag reader cannot see into is marked for the preview to say so (no template is ever this page).
        let html = if preview { crate::canvas::mark_hidden(&html) } else { html };
        return Ok(Rendered { html, page_changes, deps: [format!("f:{page}")].into(), fields: vec![] });
    }
    let member = Some(ctx["member"].clone()).filter(Value::is_object);
    let viewer = crate::access::Viewer::of(member.as_ref());
    let mut server = Server { conn, uploads, mode, page: page.to_string(), order: None, files_changed: vec![], asks: 0, viewer, member, deps: Default::default(),
        lang: serde_json::from_value(ctx["_site_lang"].clone()).ok(), canvas: None, canvas_live: None,
        own: ctx["route"]["id"].as_i64().map_or(Value::Null, |id| record_layout(conn, mode, id)) };
    let kept = (mode == Mode::Live).then(|| Kept::take(page)).flatten().map(|mut kept| {
        kept.refresh(&mut server);
        kept
    });
    let (tx, rx) = mpsc::channel::<Line>();
    // minijinja functions must be 'static, so they cannot borrow the connection: the render runs on a scoped
    // thread and asks this one, which answers until the render drops its end of the channel.
    let (html, read_query) = std::thread::scope(|s| {
        let render = s.spawn(move || render_thread(tx, mode, page, ctx, kept));
        for (ask, reply) in rx {
            let _ = reply.send(server.answer(ask));
        }
        render.join().unwrap_or_else(|_| Err("渲染页面时出现内部错误。".into()))
    })?;
    if read_query {
        server.deps.insert(QUERY.into());
    }
    if mode == Mode::Live {
        return Ok(Rendered { html, page_changes: vec![], deps: server.deps, fields: vec![] });
    }
    let (html, regions, fields) = finish(&html);
    let mut page_changes: Vec<usize> = server.files_changed.into_iter().filter(|n| !regions.contains(n)).collect();
    page_changes.sort();
    page_changes.dedup();
    Ok(Rendered { html, page_changes, deps: server.deps, fields })
}

/// Removes every marker from text where no element may go.
fn strip_markers(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut skip_to: Option<char> = None;
    for c in s.chars() {
        if let Some(end) = skip_to {
            if c == end {
                skip_to = None;
            }
            continue;
        }
        match c {
            VAL_OPEN => skip_to = Some(VAL_MID),
            REG_OPEN => skip_to = Some(REG_END_HEAD),
            c if is_marker(c) => {}
            c => out.push(c),
        }
    }
    out
}

fn find_ci(s: &str, needle: &str) -> Option<usize> {
    let lower = s.to_ascii_lowercase();
    lower.find(needle)
}

/// Turns a preview render's markers into elements where they may stand: in body text, a changed value becomes
/// `<span data-hc-change="N">` and a changed fragment `<hc-region …>`. Inside a tag, a comment, a raw-text
/// element (`script`, `style`, `title`, `textarea`) or `<head>`, and around whole documents, the markers are
/// dropped. Returns the page, the marks shown as regions, and the record fields whose values it printed, each once.
fn finish(html: &str) -> (String, Vec<usize>, Vec<String>) {
    let mut out = String::with_capacity(html.len() + 256);
    let mut regions = vec![];
    let mut fields: Vec<String> = vec![];
    let (mut values, mut fences): (Vec<bool>, Vec<bool>) = (vec![], vec![]);
    let mut in_head = false;
    // Where the start tag written last ends, while nothing but blank space came after it: a value printed there
    // may be all that element holds.
    let mut open_at: Option<usize> = None;
    let mut i = 0;
    while i < html.len() {
        let rest = &html[i..];
        let c = rest.chars().next().unwrap_or_default();
        match c {
            VAL_OPEN => {
                let Some(mid) = rest.find(VAL_MID) else { i += c.len_utf8(); continue };
                let head = &rest[c.len_utf8()..mid];
                let (n, field) = head.split_once(';').unwrap_or((head, ""));
                let of = field.split(';').next().unwrap_or_default();
                if !of.is_empty() {
                    fields.push(of.to_string());
                }
                let show = !in_head && !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit());
                // A record's text that is all its element holds (the element closes right after it): the element
                // itself says which record and field it shows, so a person can type there, and carries the change
                // mark instead of a span that would sit in the way of the typing.
                let value = &rest[mid + VAL_MID.len_utf8()..];
                let end = value.find(VAL_CLOSE);
                let whole = open_at.take().filter(|_| !in_head && !field.is_empty() && end.is_some_and(|e| value[e + VAL_CLOSE.len_utf8()..].trim_start().starts_with("</")));
                match whole {
                    Some(at) => {
                        let esc = |s: &str| s.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;");
                        let mut parts = field.splitn(3, ';');
                        let (of, kind, called) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
                        let mut add = format!(" data-hc-field=\"{}\"", esc(of));
                        // On the record's own page: which kind of text of that record this element holds.
                        if !kind.is_empty() {
                            add.push_str(&format!(" data-hc-own=\"{}\"", esc(kind)));
                        }
                        // Nothing in it yet: the preview shows what the field is called there, so the place can be
                        // seen and written in.
                        if !called.is_empty() && end.is_some_and(|e| value[..e].chars().all(|c| c.is_whitespace() || is_marker(c))) {
                            add.push_str(&format!(" data-hc-hint=\"{}\" data-hc-empty", esc(called)));
                        }
                        if show {
                            add.push_str(&format!(" data-hc-change=\"{n}\""));
                        }
                        out.insert_str(at, &add);
                        values.push(false);
                    }
                    None => {
                        if show {
                            out.push_str(&format!("<span data-hc-change=\"{n}\">"));
                        }
                        values.push(show);
                    }
                }
                i += mid + VAL_MID.len_utf8();
            }
            VAL_CLOSE => {
                if values.pop() == Some(true) {
                    out.push_str("</span>");
                }
                open_at = None;
                i += c.len_utf8();
            }
            REG_OPEN => {
                let (Some(mid), Some(head_end)) = (rest.find(REG_MID), rest.find(REG_END_HEAD)) else { i += c.len_utf8(); continue };
                let path = &rest[c.len_utf8()..mid];
                let n = &rest[mid + REG_MID.len_utf8()..head_end];
                let body_start = head_end + REG_END_HEAD.len_utf8();
                // The fragment up to its matching close.
                let mut depth = 1;
                let mut body_end = None;
                for (j, ch) in rest[body_start..].char_indices() {
                    match ch {
                        REG_OPEN => depth += 1,
                        REG_CLOSE => {
                            depth -= 1;
                            if depth == 0 {
                                body_end = Some(body_start + j);
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                let body = body_end.map(|e| rest[body_start..e].to_ascii_lowercase());
                let whole_document = body.is_none_or(|b| ["<html", "<head", "<body", "<!doctype"].iter().any(|t| b.contains(t)));
                let show = !in_head && !whole_document && n.bytes().all(|b| b.is_ascii_digit());
                if show {
                    out.push_str(&format!("<hc-region data-hc-file=\"{}\" data-hc-change=\"{n}\" style=\"display:contents\">", path.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;")));
                    regions.push(n.parse().unwrap_or_default());
                }
                fences.push(show);
                open_at = None;
                i += body_start;
            }
            REG_CLOSE => {
                if fences.pop() == Some(true) {
                    out.push_str("</hc-region>");
                }
                open_at = None;
                i += c.len_utf8();
            }
            c if is_marker(c) => i += c.len_utf8(),
            '<' if rest.starts_with("<!--") => {
                let end = rest.find("-->").map_or(rest.len(), |e| e + 3);
                out.push_str(&strip_markers(&rest[..end]));
                open_at = None;
                i += end;
            }
            '<' if rest[1..].starts_with(|ch: char| ch.is_ascii_alphabetic() || ch == '/' || ch == '!' || ch == '?') => {
                // The whole tag, quotes respected.
                let mut quote: Option<char> = None;
                let mut end = rest.len();
                for (j, ch) in rest.char_indices().skip(1) {
                    match (quote, ch) {
                        (Some(q), ch) if ch == q => quote = None,
                        (Some(_), _) => {}
                        (None, '"' | '\'') => quote = Some(ch),
                        (None, '>') => {
                            end = j + 1;
                            break;
                        }
                        _ => {}
                    }
                }
                let tag = &rest[..end];
                // An element of a record's rich text: the render printed that text, however the page printed it (a
                // value read into a variable, printed after another one, is not marked as a field's).
                let record = tag.split(" data-hc-src=\"").nth(1).and_then(|v| v.split('"').next()).and_then(crate::canvas::parse_record_src);
                if let Some((id, field, _)) = record {
                    fields.push(format!("{id}:{field}"));
                }
                out.push_str(&strip_markers(tag));
                i += end;
                let name: String = tag[1..].chars().take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '/').collect::<String>().to_ascii_lowercase();
                // An element the preview can select, that holds something.
                let holds = tag.contains(" data-hc-src=\"") && tag.ends_with('>') && !tag.ends_with("/>") && !crate::canvas::VOID.contains(&name.as_str());
                open_at = holds.then(|| out.len() - 1);
                match name.as_str() {
                    "head" => in_head = true,
                    "/head" | "body" => in_head = false,
                    "script" | "style" | "title" | "textarea" => {
                        // Raw text up to the closing tag: no elements can go there.
                        let rest = &html[i..];
                        let close = find_ci(rest, &format!("</{name}")).unwrap_or(rest.len());
                        out.push_str(&strip_markers(&rest[..close]));
                        i += close;
                    }
                    _ => {}
                }
            }
            c => {
                if !c.is_whitespace() {
                    open_at = None;
                }
                out.push(c);
                i += c.len_utf8();
            }
        }
    }
    fields.sort();
    fields.dedup();
    (out, regions, fields)
}

/// On a preview's answer that `pages` put the preview's script into (`preview_at`): only there is the script told a
/// value good once (`web::site::with_once`), never because of what a body says. It carries what that render put out,
/// the only places the canvas may write from that page (`web::canvas::on_drawn`).
#[derive(Clone)]
pub struct PreviewScript {
    /// The site files it read (`Rendered::deps`): every file whose elements it marked.
    pub files: Vec<String>,
    /// The record fields it printed (`Rendered::fields`).
    pub fields: Vec<String>,
}

/// Where the preview's own tags go into a page: right after its doctype, else at its very start (after a byte-order
/// mark and spaces). Before anything else of the page, so no script of the page runs before them and no comment or
/// text of the page holds them; the browser puts them in the head.
pub fn preview_at(html: &str) -> usize {
    let start = html.len() - html.trim_start_matches(['\u{feff}', ' ', '\t', '\n', '\r', '\x0c']).len();
    let rest = &html[start..];
    match rest.find('>') {
        Some(end) if rest.get(..9).is_some_and(|d| d.eq_ignore_ascii_case("<!doctype")) => start + end + 1,
        _ => start,
    }
}

/// Where tags injected into a page go: right after `<head>`, else after `<html>`, else after the doctype,
/// else at the start.
pub fn head_insert_at(html: &str) -> usize {
    for open in ["<head", "<html", "<!doctype"] {
        let mut from = 0;
        while let Some(at) = find_ci(&html[from..], open).map(|a| a + from) {
            let next = html[at + open.len()..].chars().next();
            if matches!(next, Some('>' | '/') | None) || next.is_some_and(char::is_whitespace) {
                if let Some(close) = html[at..].find('>') {
                    return at + close + 1;
                }
            }
            from = at + open.len();
        }
    }
    0
}

/// After a release, every live page a visitor can open renders and every live script transpiles, whether or not
/// the release touched it. Not drawn on their own: a template other templates pull in (a layout, a fragment: it is
/// drawn as part of each page that does, with the values it gets there), and a page inside a surface that is not open
/// to everyone (no visitor gets to it, and drawn without a member it fails on the very member it is for).
///
/// A file drawn by an earlier check that was kept (`Checked::keep`), none of whose counters (`cache::TRIGGERS`) has
/// moved since, is not drawn again: what it read is as it was, so it draws as it did. The rest is drawn; so a
/// release costs what it changed. What it found is kept once the release is.
pub fn check_live(conn: &Connection, problems: &mut Vec<String>) -> Result<Checked, String> {
    check_live_from(conn, problems, true)
}

/// `check_live`, every file drawn whatever was found before (`seen` false): what it is measured against.
pub fn check_live_from(conn: &Connection, problems: &mut Vec<String>, seen: bool) -> Result<Checked, String> {
    let fail = |e: crate::db::Error| format!("读取站点文件失败：{e}");
    let mut stmt = conn.prepare("SELECT path FROM site_files WHERE published IS NOT NULL ORDER BY path").map_err(fail)?;
    let paths: Vec<String> = stmt.query_map([], |r| r.get(0)).map_err(fail)?.collect::<Result<_, _>>().map_err(fail)?;
    // ponytail: every counter is read, a row for each file ever published; read only those asked if that grows slow.
    let now = counters(conn)?;
    let at = |key: &str| now.get(key).copied().unwrap_or(0);
    let of = database(conn);
    let before = match (&of, seen) {
        (Some(of), true) => CHECKED.lock().unwrap_or_else(|e| e.into_inner()).get(of).cloned().unwrap_or_default(),
        _ => HashMap::new(),
    };
    let unmoved = |path: &str| before.get(path).filter(|s| s.own == at(&format!("f:{path}")));
    // What each live page pulls in: read again only from a page that changed.
    let mut found: HashMap<String, Seen> = HashMap::new();
    let mut drew = 0;
    for path in paths.iter().filter(|p| ext(p) == "html") {
        let pulls = match unmoved(path) {
            Some(s) => s.pulls.clone(),
            None => referenced(&file(conn, Mode::Live, path)?.unwrap_or_default()),
        };
        found.insert(path.clone(), Seen { own: at(&format!("f:{path}")), pulls, ..Default::default() });
    }
    let pulled_in: std::collections::HashSet<String> = found.values().flat_map(|s| s.pulls.iter().cloned()).collect();
    let ends = crate::ends::load(conn, false);
    let record_pages = crate::routes::routable_public(conn);
    for path in paths {
        let ctx = json!({ "request": { "path": format!("/{path}"), "query": {} }, "member": null });
        let item = path == "_item.html" || path.ends_with("/_item.html");
        if !item && ext(&path) == "html" && (pulled_in.contains(&path) || crate::ends::closed(&ends, &path)) {
            continue;
        }
        if let Some(s) = unmoved(&path).filter(|s| s.drawn && s.read.iter().all(|(k, n)| at(k) == *n)) {
            found.insert(path, s.clone());
            continue;
        }
        // Whether it renders, not what it looks like: a picture's size is not looked up. A page carries on when
        // something it asks the database fails; on Postgres that failure would spoil the release this runs in, so
        // each render gets a savepoint, undone to (when dropped) if that happened. What it read comes back.
        let renders = |ctx: Value| -> Result<std::collections::BTreeSet<String>, String> {
            let alone = conn.savepoint("hc_page").map_err(fail)?;
            let rendered = render(conn, std::path::Path::new(""), Mode::Live, &path, ctx).map(|r| r.deps);
            let _ = alone.release();
            rendered
        };
        let result: Result<Vec<String>, String> = if item {
            // A detail template is never a page of its own: it is rendered as the site renders it, as the page
            // of a record a visitor may open, and not at all while there is none. Which collections it serves,
            // and their first records, are what it read too.
            // ponytail: the first record of each collection it serves; every record if one bad record matters.
            let mut read = vec!["routes".to_string(), "settings".to_string()];
            let mut result = Ok(());
            for (def, _) in record_pages.iter().filter(|(_, template)| *template == path) {
                read.push(format!("c:{}", def.name));
                let first: Option<(i64, String)> = conn
                    .query_row("SELECT id, published FROM records WHERE collection = ?1 AND published IS NOT NULL ORDER BY id LIMIT 1", [&def.name], |r| Ok((r.get(0)?, r.get(1)?)))
                    .optional()
                    .map_err(fail)?;
                // A record whose page is inside a closed surface is a member's page too.
                let open = |(id, doc): &(i64, String)| {
                    let url = crate::routes::url_for(conn, Mode::Live, def, *id, &serde_json::from_str(doc).unwrap_or(Value::Null));
                    !url.is_some_and(|u| crate::ends::closed(&ends, u.trim_start_matches('/')))
                };
                if let Some((id, _)) = first.filter(open) {
                    let mut ctx = ctx.clone();
                    ctx["route"] = json!({ "collection": def.name, "id": id });
                    result = result.and(renders(ctx).map(|deps| read.extend(deps)));
                }
            }
            result.map(|_| read)
        } else if ext(&path) == "html" {
            // The settings too: a front end taken as it came, the languages (hand edits are counted file by file,
            // below). A page that read records read their addresses (`url`), which their detail templates give
            // them (`routes`).
            renders(ctx).map(|deps| {
                let records = deps.iter().any(|k| k.starts_with("c:") || k == "records");
                deps.into_iter().chain(["settings".to_string()]).chain(records.then(|| "routes".to_string())).collect()
            })
        } else if is_script(&path) {
            let source = file(conn, Mode::Live, &path)?.unwrap_or_default();
            // A function goes live with everything it imports, each exporting what the others import from it, or
            // not at all. Which file an import finds can change when one appears (`routes` counts that).
            transpile(&path, &source).and_then(|js| match crate::func::is_fn_path(&path) {
                true => crate::func::modules(conn, Mode::Live, &path, &js).and_then(|all| {
                    crate::func::link(&path, &js, &all)?;
                    Ok(all.into_iter().map(|(file, _)| format!("f:{file}")).chain(["routes".to_string()]).collect())
                }),
                false => Ok(vec![]),
            })
        } else {
            continue;
        };
        drew += 1;
        match result {
            Err(e) => problems.push(format!("file:{path} 上线后会出错：{}", e.trim_end_matches('。'))),
            // A page that reads the time draws differently later: never taken as drawn.
            Ok(mut read) => {
                // The marks hand edits put on each template it read (`canvas::marks`), its own among them.
                let marks: Vec<String> = read.iter().filter_map(|k| k.strip_prefix("f:")).filter(|f| ext(f) == "html").map(|f| format!("canvas:{f}")).collect();
                read.extend(marks);
                let own = format!("f:{path}");
                let pulls = found.remove(&path).map(|s| s.pulls).unwrap_or_default();
                let drawn = !read.iter().any(|k| k == CLOCK);
                let mut read: Vec<(String, i64)> = read.into_iter().filter(|k| *k != own).map(|k| { let n = at(&k); (k, n) }).collect();
                read.sort();
                read.dedup();
                found.insert(path, Seen { own: at(&own), read, pulls, drawn });
            }
        }
    }
    Ok(Checked { of, found, drew })
}

/// What the publish check found of a live file, as of the counters (`cache::TRIGGERS`) it was drawn under: its own
/// (`own`), and those of everything its drawing read (`read`); the templates it pulls in; and whether it was drawn
/// (one pulled in by others, or inside a closed surface, is not; nor one that reads the time).
#[derive(Clone, Default)]
pub struct Seen {
    own: i64,
    read: Vec<(String, i64)>,
    pulls: Vec<String>,
    drawn: bool,
}

/// What the publish check found, by database file: kept only from a release that was kept, so no counter it holds
/// is one a rolled-back transaction moved to and a later one moved to again with something else. None for a
/// database in memory.
static CHECKED: std::sync::LazyLock<Mutex<HashMap<String, HashMap<String, Seen>>>> = std::sync::LazyLock::new(Default::default);

fn database(conn: &Connection) -> Option<String> {
    conn.path().filter(|p| !p.is_empty()).map(String::from)
}

/// Every counter of `cache::TRIGGERS` as `conn` sees them, as the publish check reads them. Two are not the rows'
/// own count. `settings` counts every setting that goes live, and no page's drawing reads a timer or a routine, nor
/// more of the hand edits than the marks on the files it read: so here it is a number made of every other live
/// setting (it moves when one of them does, and only then), and each file with hand edits has a number of its own,
/// `canvas:<file>` (`canvas::marks`). A release of hand edits or of a timer then draws the pages it touches, not
/// the whole site.
pub fn counters(conn: &Connection) -> Result<HashMap<String, i64>, String> {
    use std::hash::{Hash, Hasher};
    let fail = |e: crate::db::Error| format!("读取站点文件失败：{e}");
    let mut all: HashMap<String, i64> = conn.prepare("SELECT key, n FROM epochs").and_then(|mut s| s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect()).map_err(fail)?;
    let mut stmt = conn.prepare("SELECT key, CAST(published AS TEXT) FROM options WHERE published IS NOT NULL ORDER BY key").map_err(fail)?;
    let live: Vec<(String, String)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(fail)?.collect::<Result<_, _>>().map_err(fail)?;
    let mut settings = std::collections::hash_map::DefaultHasher::new();
    for (key, doc) in live {
        match key.as_str() {
            crate::canvas::KEY => all.extend(crate::canvas::marks(&serde_json::from_str(&doc).unwrap_or(Value::Null)).into_iter().map(|(file, n)| (format!("canvas:{file}"), n))),
            crate::timers::KEY | crate::routines::KEY => {}
            _ => (key, doc).hash(&mut settings),
        }
    }
    all.insert("settings".into(), settings.finish() as i64);
    Ok(all)
}

/// Forgets what the publish check found on `conn`'s database: it was swapped (a restore), or is new under an old
/// name; its counters may count from anywhere.
pub fn forget_checks(conn: &Connection) {
    if let Some(of) = database(conn) {
        CHECKED.lock().unwrap_or_else(|e| e.into_inner()).remove(&of);
    }
}

/// What one run of `check_live` found.
pub struct Checked {
    of: Option<String>,
    found: HashMap<String, Seen>,
    drew: usize,
}

impl Checked {
    /// How many files it drew (rendered or linked) rather than took as before: what a release cost it.
    pub fn drew(&self) -> usize {
        self.drew
    }

    /// Kept for the next check: once the release it checked is kept. That commit is final: a publish begins a
    /// transaction of its own, which SQLite refuses inside another.
    pub fn keep(self) {
        if let Some(of) = self.of {
            CHECKED.lock().unwrap_or_else(|e| e.into_inner()).insert(of, self.found);
        }
    }

    /// Kept from a release that was not, what read nothing it changed: what every counter was before it (`before`).
    pub fn keep_unmoved(mut self, before: &HashMap<String, i64>) {
        let was = |k: &str, n: i64| before.get(k).copied().unwrap_or(0) == n;
        self.found.retain(|path, s| was(&format!("f:{path}"), s.own) && s.read.iter().all(|(k, n)| was(k, *n)));
        self.keep();
    }
}

// ---- bundles ----

/// macOS archive metadata, dropped from bundles without comment.
pub(crate) fn is_junk(name: &str) -> bool {
    name.starts_with("__MACOSX/") || name.rsplit('/').next() == Some(".DS_Store")
}

/// The files of a zip bundle, each checked like a single write; any problem rejects the bundle, all of them
/// listed. Directory entries and macOS metadata are skipped; when the site sits in one top folder (it holds
/// `index.html` and nothing lies outside it), that folder is stripped.
pub fn read_bundle<R: std::io::Read + std::io::Seek>(zip: R) -> Result<Vec<(String, String)>, String> {
    let bad_zip = |e: zip::result::ZipError| format!("压缩包读不出来：{e}。请上传 zip 格式的压缩包。");
    let mut zip = zip::ZipArchive::new(zip).map_err(bad_zip)?;
    // Headers first: names and declared sizes, nothing decompressed yet.
    let mut entries = vec![];
    let mut declared = 0u64;
    for i in 0..zip.len() {
        let f = zip.by_index_raw(i).map_err(bad_zip)?;
        let name = f.name().map_err(bad_zip)?.into_owned();
        if f.is_dir() || is_junk(&name) {
            continue;
        }
        declared = declared.saturating_add(f.size());
        entries.push((i, name, f.size()));
    }
    if entries.len() > MAX_ENTRIES {
        return Err(format!("压缩包里有 {} 个文件，一次最多 {MAX_ENTRIES} 个。", entries.len()));
    }
    if declared > MAX_BUNDLE_BYTES as u64 {
        return Err(format!("压缩包解压后有 {} MB，一次最多 50 MB。", declared >> 20));
    }
    let top = entries.first().and_then(|(_, n, _)| n.split_once('/')).map(|(t, _)| format!("{t}/"));
    let strip = top.filter(|t| entries.iter().all(|(_, n, _)| n.starts_with(t.as_str())) && entries.iter().any(|(_, n, _)| *n == format!("{t}index.html")));

    let mut problems = vec![];
    let mut files: Vec<(String, String)> = vec![];
    let mut seen = std::collections::HashSet::new();
    let mut total = 0usize;
    for (i, name, size) in entries {
        let path = strip.as_deref().and_then(|t| name.strip_prefix(t)).unwrap_or(&name).to_string();
        if let Err(e) = check_extension(&path) {
            problems.push(e);
            continue;
        }
        let (limit, label) = if is_binary(&path) { (MAX_BINARY_BYTES, "二进制文件最多 5 MB") } else { (MAX_FILE_BYTES, "文本文件最多 1 MB") };
        if size > limit as u64 {
            problems.push(format!("“{path}”太大：{label}。"));
            continue;
        }
        // Declared sizes can lie: read at most one byte past the limit.
        let mut data = vec![];
        let read = zip.by_index(i).and_then(|f| Ok(f.take(limit as u64 + 1).read_to_end(&mut data)?));
        if let Err(e) = read {
            problems.push(format!("“{path}”读不出来：{e}。"));
            continue;
        }
        total += data.len();
        if total > MAX_BUNDLE_BYTES {
            return Err("压缩包解压后超过 50 MB，一次最多 50 MB。".into());
        }
        if data.len() > limit {
            problems.push(format!("“{path}”太大：{label}。"));
            continue;
        }
        let content = if is_binary(&path) {
            base64::engine::general_purpose::STANDARD.encode(&data)
        } else {
            let Ok(text) = String::from_utf8(data) else {
                problems.push(format!("“{path}”不是 UTF-8 文本：二进制文件请用 {} 之一作扩展名。", BINARY_EXTENSIONS.join("、")));
                continue;
            };
            text
        };
        if !seen.insert(path.clone()) {
            problems.push(format!("“{path}”在压缩包里出现了不止一次。"));
            continue;
        }
        match check_file(&path, &content) {
            Ok(()) => files.push((path, content)),
            Err(e) => problems.push(e),
        }
    }
    if problems.is_empty() {
        return Ok(files);
    }
    let n = problems.len();
    let more = if n > 20 { format!("（另有 {} 个问题未列出）", n - 20) } else { String::new() };
    problems.truncate(20);
    Err(format!("压缩包里有 {n} 个问题，什么都没有写入：{}{more}", problems.join("；")))
}
