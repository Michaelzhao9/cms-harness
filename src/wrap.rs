//! Wrapping: a project that already exists is brought into a surface whole (`prepare`), every file as it came, and
//! the environment says by itself whether it fits (`check`). The front end is never changed to fit: what it needs
//! of the place it lives in is done when it is served (`pages`), and its back end grows at the addresses it calls.
//! Nothing here knows a framework: it works from what the files say, and what it cannot put inside it names
//! instead of refusing the project.

use crate::canvas::{attrs, tags, Tag};
use crate::site::{self, is_script, Mode};
use crate::pages::{candidates, saved_map, script_origins};
use crate::App;
use crate::db::Connection;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::io::Read;

/// A wrapped project's text files may be as large as its binaries: built scripts often pass 1 MB.
const MAX_TEXT: usize = site::MAX_BINARY_BYTES;
/// Folders a build leaves its output in.
const BUILT: [&str; 5] = ["dist", "build", "out", "_site", "www"];
/// Lines of a list in a report; a longer list says how many more there are.
const MAX_LISTED: usize = 30;
const MAX_PROBLEMS: usize = 60;
/// Pages of one surface a check renders.
// ponytail: each page is rendered once and each of its links once more; check in the background and keep the
// result per draft state if a surface ever has hundreds of pages.
const MAX_PAGES: usize = 40;
/// A string in a script longer than this is not an address.
const MAX_LITERAL: usize = 300;

/// A project ready to be staged: its files as they will be stored (paths already inside the surface's folder, each
/// as it came), what was found in them, whether it routes itself, and the files no page reaches, which are kept
/// but held back from visitors (`mark`).
pub struct Wrapped {
    pub files: Vec<(String, String)>,
    pub report: Value,
    pub routes_itself: bool,
    pub held_back: Vec<String>,
}

fn ext(path: &str) -> &str {
    path.rsplit('/').next().and_then(|name| name.rsplit_once('.')).map_or("", |(_, e)| e)
}

/// A project's own settings: never for browsers, wherever they lie, and never what makes another file reached.
const PROJECT_FILES: [&str; 4] = ["package.json", "package-lock.json", "tsconfig.json", "jsconfig.json"];

/// The scripts, data and notes (`.js`, `.json`, `.md`, …) no page seems to reach: named by no page, style or
/// picture, nor by a file one of those reaches. A project's server code beside its pages (server.js,
/// api/contact.js) is such a file, and so is its package.json. A name counts wherever it is written in the text.
/// Only said: they go in like every other file.
// ponytail: a file a script names only in pieces (`./pages/${name}.js`) is listed too; read the pieces if projects
// that load their own files that way turn up.
fn unreached(texts: &[(String, String)]) -> HashSet<String> {
    let base = |p: &str| p.rsplit('/').next().unwrap_or(p).to_string();
    let mut left: Vec<usize> = (0..texts.len()).filter(|&i| is_script(&texts[i].0) || matches!(ext(&texts[i].0), "json" | "md")).collect();
    let mut reached: Vec<usize> = (0..texts.len()).filter(|&i| matches!(ext(&texts[i].0), "html" | "css" | "svg" | "xml" | "webmanifest")).collect();
    while let Some(i) = reached.pop() {
        let text = &texts[i].1;
        left.retain(|&j| {
            let path = &texts[j].0;
            let found = !PROJECT_FILES.contains(&base(path).as_str()) && text.contains(&base(path));
            if found {
                reached.push(j);
            }
            !found
        });
    }
    left.into_iter().map(|i| texts[i].0.clone()).collect()
}

/// Not worth a line in a report: dependencies, version control, dot files (which may hold secrets).
fn junk(name: &str) -> bool {
    site::is_junk(name) || name.split('/').any(|seg| seg.starts_with('.') || seg == "node_modules")
}

/// The folder of the archive that is the thing to serve (`""` or `…/`): the output of a build when there is one
/// beside the sources, else the shallowest folder with a home page, else everything.
// ponytail: decided from folder names and where index.html lies; read package.json's build settings if projects
// with an unusual output folder turn up.
fn root_of(names: &[&str]) -> String {
    let depth = |d: &&str| d.matches('/').count();
    let mut homes: Vec<&str> = names.iter().filter_map(|n| n.strip_suffix("index.html")).filter(|d| d.is_empty() || d.ends_with('/')).collect();
    homes.sort_by_key(depth);
    if let Some(first) = homes.first() {
        let built = homes.iter().find(|d| depth(d) <= depth(first) + 1 && d.trim_end_matches('/').rsplit('/').next().is_some_and(|last| BUILT.contains(&last)));
        let level: Vec<&&str> = homes.iter().filter(|d| depth(d) == depth(first)).collect();
        return match (built, level.as_slice()) {
            (Some(d), _) => d.to_string(),
            (None, [only]) => only.to_string(),
            // Several home pages side by side: the folder that holds them all.
            (None, _) => first.trim_end_matches('/').rsplit_once('/').map_or_else(String::new, |(parent, _)| format!("{parent}/")),
        };
    }
    match names.first().and_then(|n| n.split_once('/')) {
        Some((top, _)) if names.iter().all(|n| n.starts_with(&format!("{top}/"))) => format!("{top}/"),
        _ => String::new(),
    }
}

/// Why a file of the project cannot be stored at `stored` (its path inside the surface's folder), in a few words;
/// `None` when it can.
fn why_not(path: &str, stored: &str) -> Option<String> {
    if !path.bytes().all(|b| b.is_ascii_alphanumeric() || b"._/-".contains(&b)) {
        return Some("文件名里有空格、中文或别的符号（只能用字母、数字和 . _ / -）".into());
    }
    let e = ext(path);
    if !site::EXTENSIONS.contains(&e) && !site::BINARY_EXTENSIONS.contains(&e) {
        return Some(if e.is_empty() { "没有扩展名的文件放不进来" } else { "这种文件放不进来" }.into());
    }
    if crate::func::is_fn_path(path) {
        return Some("_fn 文件夹留给这里的服务器端函数".into());
    }
    site::check_path(stored).err()
}

/// Where a file of the project is stored: inside the surface's folder.
fn stored(end: &str, path: &str) -> String {
    if end.is_empty() { path.to_string() } else { format!("{end}/{path}") }
}

/// The strings of a script: where each starts and what it says, and which of them name a module to import.
struct Strings<'a> {
    /// (offset of the first character, the text as written). Strings with an escape or over `MAX_LITERAL` are
    /// left out: they are not addresses. A template string gives its part before the first `${`.
    all: Vec<(usize, &'a str)>,
    imports: HashSet<usize>,
}

/// Reads a script with the parser that checked it on the way in, so a quote inside a regular expression, a
/// comment or another string is never taken for the edge of one.
fn literals<'a>(path: &str, js: &'a str) -> Strings<'a> {
    use oxc::ast::ast::{ExportAllDeclaration, ExportFromDeclaration, Expression, ImportDeclaration, ImportExpression, StringLiteral, TemplateLiteral};
    use oxc::ast_visit::{walk, Visit};
    #[derive(Default)]
    struct Seen {
        spans: Vec<(usize, usize)>,
        imports: HashSet<usize>,
    }
    impl<'a> Visit<'a> for Seen {
        fn visit_string_literal(&mut self, it: &StringLiteral<'a>) {
            self.spans.push((it.span.start as usize + 1, (it.span.end as usize).saturating_sub(1)));
        }
        fn visit_template_literal(&mut self, it: &TemplateLiteral<'a>) {
            if let Some(first) = it.quasis.first() {
                let from = it.span.start as usize + 1;
                self.spans.push((from, from + first.value.raw.len()));
            }
            walk::walk_template_literal(self, it);
        }
        fn visit_import_declaration(&mut self, it: &ImportDeclaration<'a>) {
            self.imports.insert(it.source.span.start as usize + 1);
            walk::walk_import_declaration(self, it);
        }
        fn visit_export_all_declaration(&mut self, it: &ExportAllDeclaration<'a>) {
            self.imports.insert(it.source.span.start as usize + 1);
            walk::walk_export_all_declaration(self, it);
        }
        fn visit_export_from_declaration(&mut self, it: &ExportFromDeclaration<'a>) {
            self.imports.insert(it.source.span.start as usize + 1);
            walk::walk_export_from_declaration(self, it);
        }
        fn visit_import_expression(&mut self, it: &ImportExpression<'a>) {
            match &it.source {
                Expression::StringLiteral(s) => self.imports.insert(s.span.start as usize + 1),
                Expression::TemplateLiteral(t) => self.imports.insert(t.span.start as usize + 1),
                _ => false,
            };
            walk::walk_import_expression(self, it);
        }
    }
    let mut seen = Seen::default();
    if let Some(kind) = site::source_type(path) {
        let allocator = oxc::allocator::Allocator::default();
        seen.visit_program(&oxc::parser::Parser::new(&allocator, js, kind).parse().program);
    }
    seen.spans.sort_unstable();
    let all = seen
        .spans
        .into_iter()
        .filter(|(from, to)| from <= to && to - from <= MAX_LITERAL && js.is_char_boundary(*from) && js.is_char_boundary(*to))
        .map(|(from, to)| (from, &js[from..to]))
        .filter(|(_, text)| !text.contains(['\\', '\n']))
        .collect();
    Strings { all, imports: seen.imports }
}

/// An address that is not a pattern of the app's own router (`/users/:id`, `/files/*`) and not prose.
fn plain(path: &str) -> bool {
    path.len() >= 2 && !path.starts_with("//") && !path.contains(|c: char| c.is_whitespace() || ":*<>{}()|,;".contains(c))
}

/// Addresses the environment answers itself, and functions: never moved.
fn already_here(path: &str) -> bool {
    ["/api/v1/", "/uploads/", "/account/", "/_hc/"].iter().any(|p| path.starts_with(p)) || crate::func::is_fn_path(path.trim_matches('/'))
}

/// Whether a string in a script is plainly asked of the project's own back end: asked for with `fetch` or
/// `XMLHttpRequest`, set as a client's base address, or under `/api` in any call. `.get("/about")` alone is not:
/// it may be a page of the app's own router.
fn strong_call(before: &str, path: &str) -> bool {
    let b = before.trim_end();
    b.ends_with("fetch(") || b.ends_with("baseURL:") || b.ends_with("baseUrl:") || opened(b) || (called(b) && (path == "/api" || path.starts_with("/api/")))
}

/// A script with the strings that are exactly the address of one of its own files (`"/assets/logo.png"`, as `moves`
/// says) moved under `base`: for the response only, when its 端 is served under a folder (`pages`), never in what is
/// stored. Every other string is left alone (only the project knows what it means), a call to its back end too.
pub(crate) fn rebase_script(path: &str, js: &str, base: &str, moves: &dyn Fn(&str) -> bool) -> String {
    let mut out = String::with_capacity(js.len() + 64);
    let mut copied = 0;
    for (at, _) in literals(path, js).all.into_iter().filter(|(_, text)| moves(text)) {
        out.push_str(&js[copied..at]);
        out.push_str(base);
        copied = at;
    }
    out.push_str(&js[copied..]);
    out
}

/// How many strings in a script are plainly asked of the project's own back end (`fetch("/api/todos")`): left as
/// they are, for the system's back end to answer at the same address (`appdata`, `read_front_end`).
fn calls_in(path: &str, js: &str) -> usize {
    let asked = |&(at, text): &(usize, &str)| {
        let path = text.split(['?', '#']).next().unwrap_or_default();
        path.starts_with('/') && plain(path) && !already_here(path) && !names_a_file(path) && strong_call(&js[..at - 1], path)
    };
    literals(path, js).all.iter().filter(|s| asked(s)).count()
}

/// Whether a script changes the address by itself and draws each address from the home page: it pushes history,
/// and does not read its place from behind a `#` (which needs no help from the server).
fn routes_itself(js: &str) -> bool {
    js.contains("pushState(") && ![".hash.slice(1)", ".hash.substr(1)", ".hash.substring(1)"].iter().any(|h| js.contains(h))
}

/// Whether a `<script>` with these attributes is run by the browser (and not data, a template or an import map).
fn runs(kind: Option<&str>) -> bool {
    matches!(kind.map(|k| k.trim().to_ascii_lowercase()).as_deref(), None | Some("" | "module" | "text/javascript" | "application/javascript"))
}

/// What a `<script>` element holds, and where its closing tag starts.
fn script_body<'a>(html: &'a str, tag: &Tag) -> (&'a str, usize) {
    let rest = &html[tag.open_end..];
    let close = rest.to_ascii_lowercase().find("</script").unwrap_or(rest.len());
    (&rest[..close], tag.open_end + close)
}

/// The name a script written into a page is read by (`literals`): a `.js`, read as a plain script or a module,
/// whichever it turns out to be.
const INLINE: &str = "inline.js";

/// The scripts a page writes into itself that the browser runs.
fn inline_scripts(html: &str) -> Vec<&str> {
    let mut out = vec![];
    for tag in tags(html).iter().filter(|t| t.name == "script") {
        let a = attrs(html, tag);
        let attr = |name: &str| a.iter().find(|x| x.name == name).map(|x| x.value.as_str());
        let body = script_body(html, tag).0;
        if attr("src").is_none() && runs(attr("type")) && !body.trim().is_empty() {
            out.push(body);
        }
    }
    out
}

/// An event handler written on a tag (`onclick`).
fn handler(name: &str) -> bool {
    name.len() > 4 && name.is_char_boundary(2) && name[..2].eq_ignore_ascii_case("on") && name[2..].bytes().all(|b| b.is_ascii_alphabetic())
}

/// What the site's policy must let run on a page of a front end wrapped as it came, as `script-src` sources: the
/// hash of each script written into it (an import map and data too: the browser asks the same of them), and of each
/// `on…` attribute's value. The page itself is never changed to fit the policy.
// ponytail: an attribute's value is hashed as written; one with character references in it (`&quot;`) is hashed
// otherwise by the browser and does not run. Decode them if wrapped pages turn up with such handlers.
pub(crate) fn inline_sources(html: &str) -> Vec<String> {
    use base64::Engine;
    use sha2::{Digest, Sha256};
    // The browser reads a page's line ends as `\n` before it hashes what it runs.
    let hash = |code: &str| format!("'sha256-{}'", base64::engine::general_purpose::STANDARD.encode(Sha256::digest(code.replace("\r\n", "\n").replace('\r', "\n"))));
    let (mut out, mut handlers) = (vec![], false);
    for tag in tags(html) {
        let a = attrs(html, &tag);
        if tag.name == "script" && !a.iter().any(|x| x.name == "src") {
            out.push(hash(script_body(html, &tag).0));
        }
        for x in a.iter().filter(|x| handler(&x.name)) {
            handlers = true;
            out.push(hash(&x.value));
        }
    }
    if handlers {
        out.push("'unsafe-hashes'".into());
    }
    out.sort();
    out.dedup();
    out
}

/// Reads a zip of a project and makes it ready for the surface `end` (empty: the site itself): picks what to serve
/// and leaves out what cannot be stored. What goes in goes in as it came, byte for byte.
pub fn prepare(end: &str, bytes: &[u8]) -> Result<Wrapped, String> {
    let bad_zip = |e: zip::result::ZipError| format!("压缩包读不出来：{e}。请上传 zip 格式的压缩包。");
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(bad_zip)?;
    let mut entries: Vec<(usize, String, u64)> = vec![];
    for i in 0..zip.len() {
        let f = zip.by_index_raw(i).map_err(bad_zip)?;
        // Archives made on Windows may separate folders with a backslash.
        let name = f.name().map_err(bad_zip)?.replace('\\', "/");
        if !f.is_dir() && !junk(&name) {
            entries.push((i, name, f.size()));
        }
    }
    if entries.is_empty() {
        return Err("压缩包里没有能放进来的文件。".into());
    }
    let root = root_of(&entries.iter().map(|(_, n, _)| n.as_str()).collect::<Vec<_>>());
    // The project's own top folder: what lies in it beside the root is named in the report.
    let top = root.trim_end_matches('/').rsplit_once('/').map_or_else(String::new, |(parent, _)| format!("{parent}/"));
    let top = if BUILT.contains(&root.trim_end_matches('/').rsplit('/').next().unwrap_or_default()) { top } else { root.clone() };

    let mut left: BTreeMap<String, usize> = BTreeMap::new();
    let mut skipped: Vec<Value> = vec![];
    let mut texts: Vec<(String, String)> = vec![];
    let mut binaries: Vec<(String, String)> = vec![];
    let mut total = 0usize;
    let mut skip = |path: &str, why: String| skipped.push(json!({ "path": path, "why": why }));
    for (i, name, size) in &entries {
        let Some(path) = name.strip_prefix(&root) else {
            let rel = name.strip_prefix(&top).unwrap_or(name);
            let key = rel.split_once('/').map_or_else(|| rel.to_string(), |(first, _)| format!("{first}/"));
            *left.entry(key).or_default() += 1;
            continue;
        };
        if let Some(why) = why_not(path, &stored(end, path)) {
            skip(path, why);
            continue;
        }
        let limit = if site::is_binary(path) { site::MAX_BINARY_BYTES } else { MAX_TEXT };
        let mut data = vec![];
        // Declared sizes can lie: read at most one byte past the limit.
        let read = if *size > limit as u64 { Ok(limit + 1) } else { zip.by_index(*i).and_then(|f| Ok(f.take(limit as u64 + 1).read_to_end(&mut data)?)) };
        match read {
            Err(e) => skip(path, format!("读不出来：{e}")),
            Ok(n) if n > limit => skip(path, "太大：一个文件最多 5 MB".into()),
            Ok(_) => {
                total += data.len();
                if total > site::MAX_BUNDLE_BYTES {
                    return Err("这个项目解压后超过 50 MB，一次最多 50 MB。".into());
                }
                if site::is_binary(path) {
                    use base64::Engine;
                    binaries.push((path.to_string(), base64::engine::general_purpose::STANDARD.encode(&data)));
                } else {
                    match String::from_utf8(data) {
                        Ok(text) => texts.push((path.to_string(), text)),
                        Err(_) => skip(path, "不是 UTF-8 文本".into()),
                    }
                }
            }
        }
    }

    let base = if end.is_empty() { String::new() } else { format!("/{end}") };
    // Nothing is changed: what the files ask of a back end, and whether the project routes itself, is only read.
    let mut unused: Vec<String> = unreached(&texts).into_iter().collect();
    unused.sort();
    let (mut calls, mut inline, mut routes) = (0usize, 0usize, false);
    for (path, text) in &texts {
        let (parse_as, scripts) = match path.ends_with(".html") {
            true => (INLINE, inline_scripts(text)),
            false if is_script(path) => (path.as_str(), vec![text.as_str()]),
            false => continue,
        };
        inline += if parse_as == INLINE { scripts.len() } else { 0 };
        for js in scripts {
            calls += calls_in(parse_as, js);
            routes |= routes_itself(js);
        }
    }
    // A project that changes the address by itself draws every address from its home page (`pages`).
    let routes_itself = routes && texts.iter().any(|(p, _)| p == "index.html");

    let mut files = vec![];
    for (path, content) in texts.into_iter().chain(binaries) {
        // A page is the project's own, never a template of this server's (`site::as_is`): only its path is checked.
        let at = stored(end, &path);
        let fits = if path.ends_with(".html") { site::check_path(&at) } else { site::check_file_within(&at, &content, MAX_TEXT) };
        match fits {
            Ok(()) => files.push((at, content)),
            Err(e) => skipped.push(json!({ "path": path, "why": e })),
        }
    }
    // Kept, and handed back on take-out, but not served: such files often hold passwords or keys.
    let held_back: Vec<String> = unused.iter().map(|p| stored(end, p)).filter(|p| files.iter().any(|(f, _)| f == p)).collect();
    if files.len() > site::MAX_FILES {
        return Err(format!("这个项目有 {} 个文件，一个环境最多 {} 个。", files.len(), site::MAX_FILES));
    }

    let mut notes: Vec<String> = vec![];
    let built = BUILT.contains(&root.trim_end_matches('/').rsplit('/').next().unwrap_or_default());
    if !built && entries.iter().any(|(_, n, _)| n.strip_prefix(&top) == Some("package.json")) {
        notes.push("项目里有 package.json，但没有找到构建结果（dist、build、out）。它如果要先构建才能在浏览器里跑，构建以后把结果再包进来。".into());
    }
    if !left.is_empty() {
        notes.push("没放进来的是源码或服务器端的代码：这里运行的是浏览器里的页面和 _fn 下的函数。原来由服务器做的事，用函数和集合在这里重新搭。".into());
    }
    if !unused.is_empty() {
        notes.push("没有页面用到的脚本、数据和说明文件（unreached 里列的，比如 server.js、config.json、package.json）也原样存进来了，拿出去时会带上，但访客打不开：它们常有密码、密钥。哪个其实是页面要用的（脚本里拼出来的文件名这里看不出），确认里面没有不该公开的东西以后，用 set_site_settings 把它从 held_back 里去掉。".into());
    }
    if routes_itself && !base.is_empty() {
        notes.push("这个项目自己管网址：它里面找不到文件的地址都由它的首页（index.html）回答。".into());
    }
    let more = |n: usize| if n > MAX_LISTED { json!(n - MAX_LISTED) } else { Value::Null };
    let (left_more, skipped_more, unused_more) = (more(left.len()), more(skipped.len()), more(unused.len()));
    let left_out: Vec<Value> = left.into_iter().take(MAX_LISTED).map(|(path, n)| json!({ "path": path, "files": n })).collect();
    skipped.truncate(MAX_LISTED);
    let unused: Vec<Value> = unused.into_iter().take(MAX_LISTED).map(|p| json!({ "path": p, "public": false })).collect();
    let report = json!({
        "end": end, "path": format!("{base}/"), "root": root, "files": files.len(),
        "found": { "calls": calls, "inline_scripts": inline, "routes_itself": routes_itself },
        "unreached": unused, "unreached_more": unused_more,
        "left_out": left_out, "left_out_more": left_more, "skipped": skipped, "skipped_more": skipped_more, "notes": notes,
    });
    Ok(Wrapped { files, report, routes_itself, held_back })
}

/// Records, as drafts like the files, what a wrap brought into `end` (`""`: the site itself): that it holds a front
/// end as it came (`site::AS_IS`), whose pages are sent as they are and whose own addresses move under its folder
/// when served there; and which of its files (`wrapped.files`) are held back from visitors (`site::HELD_BACK`).
pub fn mark(conn: &Connection, actor: &crate::auth::Actor, end: &str, wrapped: &Wrapped, note: &str) -> Result<(), String> {
    let save = |key: &str, doc: &Value| crate::changes::save_draft(conn, actor, &crate::changes::Target::Setting(key.into()), doc, note);
    let now = crate::changes::setting(conn, site::AS_IS, true);
    let mut all = if now.is_object() { now.clone() } else { json!({}) };
    all[end] = json!({ "routes_itself": wrapped.routes_itself });
    if all != now {
        save(site::AS_IS, &all)?;
    }
    // What this wrap brings decides afresh about its own files; the rest of the list stays.
    let now = crate::changes::setting(conn, site::HELD_BACK, true);
    let mut held: Vec<String> = now.as_array().into_iter().flatten().filter_map(Value::as_str).filter(|p| !wrapped.files.iter().any(|(f, _)| f == p)).map(String::from).collect();
    held.extend(wrapped.held_back.iter().cloned());
    held.sort();
    let held = json!(held);
    if held != now && !(now.is_null() && held == json!([])) {
        save(site::HELD_BACK, &held)?;
    }
    Ok(())
}

// ---- does it fit ----

struct Problems {
    list: Vec<Value>,
    /// What may be a problem or may be nothing: said, but it does not stand in the way of `ok`.
    unsure: Vec<Value>,
    seen: HashSet<(String, String, String)>,
}

impl Problems {
    /// `at` is the address or name the problem is about; `what` says it in a sentence, `fix` what to do.
    fn add(&mut self, kind: &str, file: &str, at: &str, what: String, fix: String) {
        self.near(kind, file, at, what, fix, None);
    }

    /// `add`, with the place in the file as it is written there (`near`), to find it again without reading the file.
    fn near(&mut self, kind: &str, file: &str, at: &str, what: String, fix: String, near: Option<&str>) {
        if self.seen.insert((kind.into(), file.into(), at.into())) {
            self.list.push(json!({ "kind": kind, "file": file, "at": at, "what": what, "fix": fix, "near": near }));
        }
    }
}

/// The text of a script around a string that starts at `at`, cut at character boundaries.
fn around(js: &str, at: usize, len: usize) -> &str {
    let (mut from, mut to) = (at.saturating_sub(160), (at + len + 240).min(js.len()));
    while !js.is_char_boundary(from) {
        from -= 1;
    }
    while !js.is_char_boundary(to) {
        to += 1;
    }
    &js[from..to]
}

/// `scheme://host[:port]` of an address on another site (`https://…`, `http://…`, `//…`), else `None`.
fn outside(url: &str) -> Option<String> {
    let url = url.trim();
    let (scheme, rest) = if let Some(r) = url.strip_prefix("https://") {
        ("https", r)
    } else if let Some(r) = url.strip_prefix("http://") {
        ("http", r)
    } else {
        ("https", url.strip_prefix("//")?)
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    (!host.is_empty()).then(|| format!("{scheme}://{host}"))
}

/// A relative address seen from the folder of `file`, as a site path; `None` when it climbs out of the site.
fn beside(file: &str, rel: &str) -> Option<String> {
    let mut parts: Vec<&str> = file.split('/').collect();
    parts.pop();
    for seg in rel.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            s => parts.push(s),
        }
    }
    Some(parts.join("/"))
}

/// What comes right before a string in a script says it is asked of a server.
fn called(before: &str) -> bool {
    const CALLS: [&str; 15] = ["fetch(", ".get(", ".post(", ".put(", ".patch(", ".delete(", ".head(", ".request(", "axios(", "baseURL:", "baseUrl:", "url:", "WebSocket(", "EventSource(", "sendBeacon("];
    let b = before.trim_end();
    CALLS.iter().any(|c| b.ends_with(c)) || opened(b)
}

/// `xhr.open("GET", ` right before a string.
fn opened(before: &str) -> bool {
    let tail = before.char_indices().rev().take(24).last().map_or("", |(i, _)| &before[i..]);
    before.ends_with(',') && tail.contains(".open(")
}

/// An address a browser fetches as a file: its last part ends in an extension files have.
fn names_a_file(path: &str) -> bool {
    let e = ext(path).to_ascii_lowercase();
    site::EXTENSIONS.contains(&e.as_str()) || site::BINARY_EXTENSIONS.contains(&e.as_str()) || ["pdf", "mp3", "wav", "ogg", "wasm", "eot", "csv", "zip"].contains(&e.as_str())
}

/// Everything about one surface (empty name: the site itself) that keeps it from working as it stands in the drafts,
/// each with where it is and what to do. Read from the files and the server's own render, with no browser.
pub fn check(app: &App, sys: &crate::System, conn: &Connection, end: &str) -> Result<Value, String> {
    let ends = crate::ends::load(conn, true);
    if !end.is_empty() && !ends.iter().any(|e| e.name == end) {
        let known: Vec<&str> = ends.iter().map(|e| e.name.as_str()).collect();
        return Err(format!("没有叫“{end}”的端。现有的端：{}；网站本身用空的名字。", if known.is_empty() { "只有网站本身".to_string() } else { known.join("、") }));
    }
    let fail = |e: crate::db::Error| format!("读取站点文件失败：{e}");
    let all: HashSet<String> = conn
        .prepare("SELECT path FROM site_files WHERE draft_deleted = 0 AND (draft IS NOT NULL OR published IS NOT NULL)")
        .and_then(|mut s| s.query_map([], |r| r.get(0))?.collect())
        .map_err(fail)?;
    let folder = if end.is_empty() { String::new() } else { format!("{end}/") };
    let mut mine: Vec<&String> = all.iter().filter(|p| if end.is_empty() { crate::ends::of(&ends, p).is_none() } else { p.starts_with(&folder) }).collect();
    mine.sort();
    // A front end wrapped as it came: its pages run what they write into themselves, and the addresses it names of
    // its own files are its folder's wherever it is served (`pages`).
    let wrapped = site::as_is(conn, Mode::Preview, &folder);

    // Whether something in the drafts answers an address: a file, a page, a function, the environment's own routes.
    // The system's back end, drafted: a route there answers the address the front end calls, as it calls it.
    let routes = crate::appdata::routes(conn, false).ok().flatten().unwrap_or_default();
    let routed = |path: &str, method: &str| crate::appdata::find(&routes, method, path).is_some();
    let answers = |path: &str| {
        let rel = path.trim_start_matches('/');
        ["api/v1/", "uploads/", "account/", "_hc/"].iter().any(|p| rel.starts_with(p))
            || all.contains(rel)
            || candidates(rel).iter().any(|c| all.contains(c))
            || (wrapped.is_some() && candidates(rel).iter().any(|c| all.contains(&format!("{folder}{c}"))))
            || crate::func::file_of(conn, Mode::Preview, path).is_some()
            || ["GET", "POST", "PUT", "PATCH", "DELETE"].iter().any(|m| routed(path, m))
            // A client's base (`axios.create({ baseURL: "/api" })`): the routes below it answer what it asks.
            || routes.iter().any(|r| r.path.starts_with(&format!("{}/", path.trim_end_matches('/'))))
    };
    let allowed = script_origins(conn, true);
    let map = saved_map(conn, true).unwrap_or(Value::Null);
    let mapped = |name: &str| map["imports"].as_object().is_some_and(|m| m.keys().any(|k| k == name || (k.ends_with('/') && name.starts_with(k.as_str()))));

    let mut p = Problems { list: vec![], unsure: vec![], seen: HashSet::new() };
    let mut notes: Vec<String> = vec![];
    let fn_hint = format!("{folder}_fn/");
    // A surface of functions alone (the back end of an app, a device's API) has no page at all, and so no home page to miss.
    let only_functions = !mine.is_empty() && mine.iter().all(|p| !p.ends_with(".html")) && mine.iter().any(|p| crate::func::is_fn_path(p));
    if only_functions {
        notes.push("这个端只有函数（接口），没有页面：不查首页和页面，函数用 run_function 试。".into());
    } else if !all.contains(&format!("{folder}index.html")) {
        p.add("entry", &format!("{folder}index.html"), "index.html", format!("这个端没有首页：{folder}index.html 不存在。"), "写出这个文件；首页另有名字的话，把它改名成 index.html。".into());
    }
    if all.contains(&format!("{folder}{}", site::FALLBACK)) {
        notes.push("这个端自己管网址：它里面找不到文件的地址都由它的 200.html 回答。".into());
    } else if wrapped.as_ref().is_some_and(|(_, w)| w["routes_itself"] == true) {
        notes.push("这个端自己管网址：它里面找不到文件的地址都由它的首页（index.html）回答。".into());
    }
    let missing_fix = || "把这个文件放进来（重新打包时带上，或用 write_site_file 写），或者改掉这处引用。".to_string();

    let fragments = site::pulled_in(conn, Mode::Preview)?;
    let mut pages = 0;
    // The script that routes by itself, and whether any script names the surface's own address (it was built for it).
    let (mut router, mut knows_base): (Option<&String>, bool) = (None, false);
    for path in mine.iter().copied() {
        let hidden = path.split('/').any(|seg| seg.starts_with('_')) || path.rsplit('/').next() == Some(site::FALLBACK);
        // A template other templates pull in is checked as part of them, as at publish.
        if path.ends_with(".html") && !hidden && !fragments.contains(path) {
            pages += 1;
            if pages > MAX_PAGES {
                continue;
            }
            // A folder's `index.html` answers at the folder; `reindex.html` is a page of its own.
            let dir = path.strip_suffix("index.html").filter(|d| d.is_empty() || d.ends_with('/'));
            let url = format!("/{}", dir.or(path.strip_suffix(".html")).unwrap_or(path));
            let (status, body) = crate::pages::draft(app, sys, conn, &url);
            let html = String::from_utf8_lossy(&body).into_owned();
            let seen = crate::check::inspect(app, sys, conn, &url, status, &html);
            if status == 500 {
                p.add("render", path, &url, format!("页面渲染出错：{}", seen["error"].as_str().unwrap_or_default()), "按出错原因改这个文件。页面里的 {{ }} 如果是别的框架的写法，用 {% raw %} 和 {% endraw %} 把整页包起来。".into());
                continue;
            }
            for l in seen["broken_links"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                p.add("broken_link", path, l, format!("链接指向不存在的页面：{l}"), "改成存在的页面，或者把那个页面写出来。".into());
            }
            for f in seen["missing_files"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                p.add("missing_file", path, f, format!("页面引用的文件不存在：{f}"), missing_fix());
            }
            page_source(&mut p, path, &html, &allowed, wrapped.is_some());
            // What it writes into itself is read like its script files.
            if wrapped.is_some() {
                let own = site::file(conn, Mode::Preview, path)?.unwrap_or_default();
                for js in inline_scripts(&own) {
                    if routes_itself(js) {
                        router.get_or_insert(path);
                    }
                    let strings = literals(INLINE, js);
                    knows_base |= !end.is_empty() && strings.all.iter().any(|(_, text)| text.trim_end_matches('/') == format!("/{end}"));
                    script(&mut p, path, js, &strings, &folder, &fn_hint, &answers, &mapped, &allowed, &all, &missing_fix);
                }
            }
            forms(&mut p, path, &html, &fn_hint, &answers, &|at: &str| {
                let rel = at.trim_start_matches('/');
                ["api/v1/", "account/"].iter().any(|p| rel.starts_with(p)) || crate::func::file_of(conn, Mode::Preview, at).is_some() || routed(at, "POST")
            });
        } else if path.ends_with(".css") {
            let css = site::file(conn, Mode::Preview, path)?.unwrap_or_default();
            sheet(&mut p, path, &css, &answers, &missing_fix);
        } else if is_script(path) && !crate::func::is_fn_path(path) {
            let js = site::file(conn, Mode::Preview, path)?.unwrap_or_default();
            if routes_itself(&js) {
                router.get_or_insert(path);
            }
            let strings = literals(path, &js);
            knows_base |= !end.is_empty() && strings.all.iter().any(|(_, text)| text.trim_end_matches('/') == format!("/{end}"));
            script(&mut p, path, &js, &strings, &folder, &fn_hint, &answers, &mapped, &allowed, &all, &missing_fix);
        }
    }
    // On its own domain (surfaces on subdomains) it lives at the root it was built for.
    if let (Some(file), false, false, false) = (router, knows_base, end.is_empty(), crate::ends::on_subdomains(app)) {
        p.add(
            "base",
            file,
            &format!("/{end}/"),
            format!("这个项目自己管网址，却不知道自己住在 /{end}/ 下：打开它会是空白，或者它自己的“找不到页面”。"),
            format!("前端不改。让每个端用自己的域名（设置 → 网址：每个端一个子域名），它就在自己域名的根上，不再住在 /{end}/ 下；或者把它包成网站本身（end 留空）。"),
        );
    }
    if pages > MAX_PAGES {
        notes.push(format!("这个端有 {pages} 个页面，只检查了前 {MAX_PAGES} 个。"));
    }
    // Kept, but not served until taken off `held_back`.
    let held = crate::changes::setting(conn, site::HELD_BACK, true);
    let unreached: Vec<Value> = held.as_array().into_iter().flatten().filter_map(Value::as_str).filter(|h| mine.iter().any(|m| m == h)).take(MAX_LISTED).map(|h| json!({ "path": h, "public": false })).collect();
    if !unreached.is_empty() {
        notes.push("unreached 里的文件存着、拿出去时会带上，但访客打不开（held_back）。哪个其实是页面要用的，确认里面没有密码、密钥以后，用 set_site_settings 把它从 held_back 里去掉。".into());
    }
    let more = p.list.len().saturating_sub(MAX_PROBLEMS);
    let ok = p.list.is_empty();
    p.list.truncate(MAX_PROBLEMS);
    p.unsure.truncate(MAX_LISTED);
    Ok(json!({
        "end": end, "ok": ok, "pages": pages.min(MAX_PAGES), "files": mine.len(), "problems": p.list,
        "more": if more > 0 { json!(more) } else { Value::Null }, "unsure": p.unsure, "unreached": unreached, "notes": notes,
        // How ready the surface is for its members' assistant, as the drafts stand. Never a problem: a surface
        // need not have one.
        "assistant": crate::assistant::tools::ready(conn, end, Mode::Preview),
        "not_checked": "这是不开浏览器的检查：脚本运行起来才出的错、登录以后才看得到的内容、脚本里拼出来的地址，它看不到。",
    }))
}

/// What a rendered page (at `url`, drafted) asks of the browser that the site's policy will not do, each with what
/// to do about it: for `check_page`, which looks at one page.
pub(crate) fn policy(conn: &Connection, url: &str, html: &str, allowed: &[String]) -> Vec<Value> {
    let mut p = Problems { list: vec![], unsure: vec![], seen: HashSet::new() };
    page_source(&mut p, "", html, allowed, site::as_is(conn, Mode::Preview, url.trim_start_matches('/')).is_some());
    p.list
}

/// What a page as rendered asks of the browser that the site's policy will not do. A page of a front end wrapped
/// as it came (`as_is`) runs the scripts and handlers it writes into itself, and its own `<base>`.
fn page_source(p: &mut Problems, file: &str, html: &str, allowed: &[String], as_is: bool) {
    let mut handlers: Vec<String> = vec![];
    for tag in tags(html) {
        let a = attrs(html, &tag);
        let attr = |name: &str| a.iter().find(|x| x.name.eq_ignore_ascii_case(name)).map(|x| x.value.as_str());
        handlers.extend(a.iter().filter(|x| !as_is && handler(&x.name)).map(|x| x.name.to_ascii_lowercase()));
        let far = |name: &str| attr(name).and_then(outside);
        match tag.name.as_str() {
            "script" => match far("src") {
                Some(origin) if !allowed.contains(&origin) => outside_script(p, file, &origin),
                Some(_) => {}
                None if !as_is && attr("src").is_none() && runs(attr("type")) && !script_body(html, &tag).0.trim().is_empty() => {
                    p.add("inline_script", file, "<script>", "页面里直接写着脚本：这里的页面不运行写在页面里的脚本。".into(), "把脚本移到一个 .js 文件里，用 <script src=\"…\"> 引用它。".into());
                }
                None => {}
            },
            "link" if attr("rel").is_some_and(|r| r.to_ascii_lowercase().contains("stylesheet")) => {
                if let Some(origin) = far("href") {
                    outside_style(p, file, &origin);
                }
            }
            "iframe" | "frame" | "embed" | "object" => {
                if let Some(origin) = far("src").or_else(|| far("data")) {
                    p.add("outside_frame", file, &origin, format!("页面里嵌了别的网站 {origin}：这里的页面不能嵌入别的网站。"), "现在做不到。改成一个指向它的链接，并把这件事告诉用户。".into());
                }
            }
            "video" | "audio" | "source" | "track" => {
                if let Some(origin) = far("src") {
                    p.add("outside_media", file, &origin, format!("音视频来自别的网站 {origin}：这里的页面只播放本环境里的文件。"), "把文件放进这个端（mp4、webm，一个最多 5 MB），或者改成一个指向它的链接，并告诉用户。".into());
                }
            }
            "base" if !as_is => p.add("base_tag", file, "<base>", "页面用了 <base>：这里不认它，相对地址会按页面自己的网址算。".into(), "删掉 <base>，把页面里的相对地址写成以 / 开头的完整路径。".into()),
            _ => {}
        }
    }
    if !handlers.is_empty() {
        let n = handlers.len();
        handlers.sort();
        handlers.dedup();
        p.add("inline_handler", file, &handlers.join(" "), format!("{n} 处事件写在标签里（{}）：这里不会执行。", handlers.join("、")), "在脚本文件里用 addEventListener 绑定，删掉标签里的 on… 属性。".into());
    }
}

/// Forms that send where nothing takes them. A page answers only GET: a form that posts goes to a function or to
/// the environment's own API. A form with no address is left alone: its script most often sends it.
fn forms(p: &mut Problems, file: &str, html: &str, fn_hint: &str, answers: &dyn Fn(&str) -> bool, posts: &dyn Fn(&str) -> bool) {
    for tag in tags(html).iter().filter(|t| t.name == "form") {
        let a = attrs(html, tag);
        let attr = |name: &str| a.iter().find(|x| x.name.eq_ignore_ascii_case(name)).map(|x| x.value.trim().to_string());
        let Some(action) = attr("action").filter(|s| !s.is_empty() && !s.starts_with('#')) else {
            continue;
        };
        if let Some(origin) = outside(&action) {
            p.add("form", file, &origin, format!("表单提交到别的网站 {origin}：这里的页面只能提交到本环境。"), format!("写一个 {fn_hint} 下的函数来接这个表单（要连那个网站的话由函数去连），再用 edit_site_file 把 action 换成函数的网址。"));
            continue;
        }
        let path = action.split(['?', '#']).next().unwrap_or_default();
        let Some(abs) = (if path.starts_with('/') { Some(path.to_string()) } else { beside(file, path).map(|rel| format!("/{rel}")) }) else {
            continue;
        };
        let post = attr("method").is_some_and(|m| m.eq_ignore_ascii_case("post"));
        if (post && posts(&abs)) || (!post && answers(&abs)) {
            continue;
        }
        let what = if post { format!("表单用 POST 提交到 {abs}，这里没有东西接：网站页面只接受 GET。") } else { format!("表单提交到的地址不存在：{abs}") };
        let name = abs.trim_end_matches('/').rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or("form");
        let method = if post { "POST" } else { "GET" };
        p.add("form", file, &abs, what, format!("页面不改，在系统的后端接住它：_server/routes.json 加一条 {{\"method\":\"{method}\",\"path\":\"{abs}\",\"fn\":\"{name}\"}}，写 _server/_fn/{name}.js（表单的字段在 req.body 里，用 sql(…) 读写本系统的表，表用 _server/migrations/ 建），再写进 _server/interface.md。"));
    }
}

fn outside_script(p: &mut Problems, file: &str, origin: &str) {
    p.add("outside_script", file, origin, format!("脚本来自别的网站 {origin}，还没有被允许。"), format!("用 set_site_settings 把 {origin} 加进 script_origins（草稿，发布后生效）；或者把脚本下载下来放进这个端。"));
}

fn outside_style(p: &mut Problems, file: &str, origin: &str) {
    p.add("outside_style", file, origin, format!("样式或字体来自别的网站 {origin}：这里的页面只加载本环境里的样式和字体。"), "把这个样式（和它用到的字体）用 write_site_file 放进这个端，再把引用改成本地路径，内容请用户提供；只是字体的话，也可以去掉这处引用，用系统字体（font-family: system-ui, sans-serif）。".into());
}

/// The files a stylesheet points at.
fn sheet(p: &mut Problems, file: &str, css: &str, answers: &dyn Fn(&str) -> bool, missing_fix: &dyn Fn() -> String) {
    let lower = css.to_ascii_lowercase();
    for needle in ["url(", "@import"] {
        for (i, _) in lower.match_indices(needle) {
            let rest = css[i + needle.len()..].trim_start().trim_start_matches(['"', '\'']);
            // `@import url(…)` is found again as a `url(`.
            if needle == "@import" && rest.to_ascii_lowercase().starts_with("url(") {
                continue;
            }
            let target = rest.split(|c: char| "\"')".contains(c) || c.is_whitespace() || c == ';').next().unwrap_or_default();
            if target.is_empty() || target.starts_with("data:") || target.starts_with('#') {
                continue;
            }
            if let Some(origin) = outside(target) {
                // Pictures may come from anywhere; styles and fonts may not.
                if needle == "@import" || matches!(ext(target.split(['?', '#']).next().unwrap_or_default()), "woff" | "woff2" | "ttf" | "otf" | "eot" | "css") {
                    outside_style(p, file, &origin);
                }
                continue;
            }
            let path = target.split(['?', '#']).next().unwrap_or_default();
            let found = match path.strip_prefix('/') {
                Some(_) => answers(path),
                None => beside(file, path).is_some_and(|abs| answers(&abs)),
            };
            if !found {
                p.add("missing_file", file, target, format!("样式引用的文件不存在：{target}"), missing_fix());
            }
        }
    }
}

/// What a script asks for that nothing here gives it: files, modules, a back end, another server.
#[allow(clippy::too_many_arguments)]
fn script(p: &mut Problems, file: &str, js: &str, strings: &Strings, folder: &str, fn_hint: &str, answers: &dyn Fn(&str) -> bool, mapped: &dyn Fn(&str) -> bool, allowed: &[String], all: &HashSet<String>, missing_fix: &dyn Fn() -> String) {
    for (_, name) in strings.all.iter().copied().filter(|(at, _)| strings.imports.contains(at)) {
        if name.starts_with("./") || name.starts_with("../") {
            let path = name.split(['?', '#']).next().unwrap_or_default();
            if matches!(ext(path), "css" | "scss" | "sass" | "less" | "svg" | "png" | "jpg" | "jpeg" | "gif" | "webp" | "avif") {
                p.add("not_script", file, name, format!("脚本 import \"{name}\"：浏览器不能 import 样式或图片，这是要先构建的源码。"), "先构建项目，再把构建结果包进来；或者把样式改成页面里的 <link>，图片改成它的地址。".into());
            } else if !beside(file, path).is_some_and(|abs| all.contains(&abs)) {
                p.add("missing_import", file, name, format!("脚本 import \"{name}\"，这个文件不存在。"), "写全文件名和扩展名（浏览器不会自己补 .js），或者把这个文件放进来。".into());
            }
        } else if let Some(origin) = outside(name) {
            if !allowed.contains(&origin) {
                outside_script(p, file, &origin);
            }
        } else if !name.starts_with('/') && !name.is_empty() && !mapped(name) {
            p.add("bare_import", file, name, format!("脚本 import \"{name}\"，浏览器不知道去哪里找它。"), format!("用 set_site_settings 在 import_map 里给它一个地址，比如 {{\"imports\": {{\"{name}\": \"https://esm.sh/{name}\"}}}}。"));
        }
    }
    for (at, text) in strings.all.iter().copied() {
        if strings.imports.contains(&at) && !text.starts_with('/') {
            continue;
        }
        let before = js[..at - 1].trim_end();
        let asked = called(before);
        let near = around(js, at, text.len());
        if let Some(origin) = outside(text).filter(|_| asked && !text.starts_with("//")) {
            p.near(
                "outside_call",
                file,
                &origin,
                format!("页面要连别的服务器 {origin}：这里的页面只能连本环境。"),
                format!("把那个服务器做的事搬进来：数据建成集合，逻辑写成 {fn_hint} 下的函数，再用 edit_site_file 把这处的地址换成函数的网址（find 用 near 里的原文）。搬不了的告诉用户。"),
                Some(near),
            );
            continue;
        }
        let path = text.split(['?', '#']).next().unwrap_or_default();
        if !plain(path) {
            continue;
        }
        // Seen from the site's root, or (only for what is plainly a request) from the surface's own folder.
        let abs = if path.starts_with('/') {
            path.to_string()
        } else if before.ends_with("fetch(") || opened(before) {
            format!("/{folder}{}", path.trim_start_matches("./"))
        } else {
            continue;
        };
        let abs = if abs.len() > 1 { abs.trim_end_matches('/').to_string() } else { abs };
        if answers(&abs) {
            continue;
        }
        if names_a_file(&abs) {
            p.near("missing_file", file, &abs, format!("脚本引用的文件不存在：{abs}"), missing_fix(), Some(near));
        } else if strong_call(before, path) || !path.starts_with('/') {
            let fix = if crate::func::is_fn_path(abs.trim_matches('/')) {
                format!("写出函数 {}.js 来接它：它下面的地址（比如 {abs}/12）也由这个函数接，用 req.path 和 req.method 分辨。它要存的数据建成集合。", abs.trim_matches('/'))
            } else {
                let name = abs.rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or("api");
                format!("页面不改，在系统的后端接住它：_server/routes.json 加一条把 {abs} 对到函数的路由（方法看 near 里怎么调；地址里变化的部分写成 :id），写 _server/_fn/{name}.js（用 sql(…) 读写本系统的表，表用 _server/migrations/ 建，回答的样子照 near 里前端读的字段），再写进 _server/interface.md。read_front_end 列出这个端要的全部地址。")
            };
            p.near("backend", file, &abs, format!("页面要调用的后端地址没有东西接：{abs}"), fix, Some(near));
        } else if asked && p.seen.insert(("unsure".into(), file.into(), abs.clone())) {
            p.unsure.push(json!({ "file": file, "at": abs, "near": near, "what": "分不清：可能是要调用的后端地址，也可能是应用自己的页面地址。是后端地址的话，像 backend 那样补。" }));
        }
    }
}


/// One thing a front end asks of a back end, as its own files say it.
#[derive(serde::Serialize)]
struct Asked {
    method: String,
    address: String,
    /// How it asks: fetch, a client library, a form, a stream.
    by: String,
    /// The files that ask it.
    files: Vec<String>,
    /// The code around the first place it is asked, to read what it sends and what it reads of the answer.
    near: String,
    /// Whether the method is written plainly (`sure`) or guessed (`guess`).
    method_is: &'static str,
}

/// The method a call names: from the call itself (`.post(`), or a `method:` written just after the address.
fn method_of(before: &str, after: &str) -> (String, &'static str) {
    let b = before.trim_end();
    for (m, w) in [("POST", ".post("), ("PUT", ".put("), ("PATCH", ".patch("), ("DELETE", ".delete("), ("GET", ".get("), ("HEAD", ".head(")] {
        if b.ends_with(w) {
            return (m.into(), "sure");
        }
    }
    // Only this call's own options: up to the end of its statement, never the next call's.
    let own = after.split([';', '\n']).next().unwrap_or_default();
    let head: String = own.chars().take(240).collect::<String>().to_ascii_lowercase();
    if let Some(i) = head.find("method") {
        let rest = &head[i..];
        for m in ["post", "put", "patch", "delete", "get"] {
            if rest.chars().take(30).collect::<String>().contains(m) {
                return (m.to_ascii_uppercase(), "sure");
            }
        }
    }
    if opened(b) {
        let tail: String = b.chars().rev().take(40).collect::<String>().chars().rev().collect::<String>().to_ascii_uppercase();
        for m in ["POST", "PUT", "PATCH", "DELETE", "GET"] {
            if tail.contains(&format!("\"{m}\"")) || tail.contains(&format!("'{m}'")) {
                return (m.into(), "sure");
            }
        }
    }
    ("GET".into(), "guess")
}

/// What a script asks of a back end: (method, address, how, the code around it, whether the method is sure).
fn asks_of(path: &str, text: &str) -> Vec<(String, String, &'static str, String, &'static str)> {
    let mut out = vec![];
    for (at, lit) in literals(path, text).all {
        let address = lit.split('#').next().unwrap_or_default();
        if address.is_empty() || at == 0 || already_here(address) || names_a_file(address.split('?').next().unwrap_or_default()) {
            continue;
        }
        let local = address.starts_with('/') || address.starts_with("./") || address.starts_with("../");
        let before = &text[..at - 1];
        if !local || !(called(before) || strong_call(before, address)) {
            continue;
        }
        let b = before.trim_end();
        let by = if b.ends_with("EventSource(") { "stream" } else if b.ends_with("WebSocket(") { "socket" } else if b.ends_with("fetch(") { "fetch" } else { "client" };
        let (method, sure) = method_of(before, &text[at..]);
        out.push((method, address.to_string(), by, around(text, at, address.len()).to_string(), sure));
    }
    out
}

/// Everything the front end of a system (one 端, or every 端 when `end` is empty) asks of a back end, read from its
/// drafted files: what its scripts fetch or post, what its forms send, what it streams. For the AI to grow the
/// back end at exactly those addresses. Writes nothing.
pub fn read_front_end(conn: &Connection, end: &str) -> Result<Value, String> {
    use crate::site::Mode;
    let paths: Vec<String> = conn
        .prepare("SELECT path FROM site_files WHERE draft_deleted = 0 AND coalesce(draft, published) IS NOT NULL ORDER BY path")
        .and_then(|mut s| s.query_map([], |r| r.get::<_, String>(0)).map(|rows| rows.flatten().collect()))
        .map_err(|e| format!("读取站点文件失败：{e}"))?;
    let folder = if end.is_empty() { String::new() } else { format!("{end}/") };
    let mut found: Vec<Asked> = vec![];
    let mut add = |method: String, address: String, by: &str, file: &str, near: String, method_is: &'static str| {
        match found.iter_mut().find(|a| a.method == method && a.address == address) {
            Some(a) => {
                if !a.files.iter().any(|f| f == file) {
                    a.files.push(file.to_string());
                }
            }
            None => found.push(Asked { method, address, by: by.to_string(), files: vec![file.to_string()], near, method_is }),
        }
    };
    for path in paths.iter().filter(|p| p.starts_with(&folder) && !p.starts_with(crate::appdata::SERVER) && !crate::func::is_fn_path(p)) {
        let Some(text) = crate::site::file(conn, Mode::Preview, path)? else { continue };
        if is_script(path) {
            for (method, address, by, near, sure) in asks_of(path, &text) {
                add(method, address, by, path, near, sure);
            }
        } else if path.ends_with(".html") {
            // The scripts it writes into itself (a page wrapped as it came runs them).
            for js in inline_scripts(&text) {
                for (method, address, by, near, sure) in asks_of(INLINE, js) {
                    add(method, address, by, path, near, sure);
                }
            }
            let lower = text.to_ascii_lowercase();
            let mut from = 0;
            while let Some(i) = lower[from..].find("<form") {
                let start = from + i;
                let end_tag = lower[start..].find('>').map_or(lower.len(), |j| start + j);
                let tag = &text[start..end_tag];
                let attr = |name: &str| {
                    let l = tag.to_ascii_lowercase();
                    l.find(&format!("{name}=")).map(|k| {
                        let v = &tag[k + name.len() + 1..];
                        let q = v.chars().next().unwrap_or(' ');
                        if q == '"' || q == '\'' { v[1..].split(q).next().unwrap_or_default().to_string() } else { v.split([' ', '>']).next().unwrap_or_default().to_string() }
                    })
                };
                let action = attr("action").unwrap_or_default();
                let method = attr("method").unwrap_or_else(|| "GET".into()).to_ascii_uppercase();
                // The fields it sends: the names of its inputs, up to the end of the form.
                let close = lower[end_tag..].find("</form").map_or(lower.len(), |j| end_tag + j);
                let near: String = text[start..close].chars().take(600).collect();
                if action.starts_with('/') && !already_here(&action) {
                    add(method, action, "form", path, near, "sure");
                }
                from = end_tag.max(start + 5);
            }
        }
    }
    let n = found.len();
    Ok(json!({ "asks": found, "count": n, "note": "这些是前端文件里写着要请求的地址。后端照着它们在 _server/routes.json 里接住，回答的样子看 near 里前端读了哪些字段。method_is 是 guess 的，打开文件确认一下。" }))
}
