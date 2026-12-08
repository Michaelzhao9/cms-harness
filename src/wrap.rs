//! Wrapping: a project that already exists is brought into a surface whole (`prepare`), every file as it came, and
//! the environment says by itself whether it fits (`check`). The front end is never changed to fit: what it needs
//! of the place it lives in is done when it is served (`pages`), and its back end grows at the addresses it calls.
//! Nothing here knows a framework: it works from what the files say, and what it cannot put inside it names
//! instead of refusing the project. One exception: where a Next.js build is (`.next/`), what it left for browsers is
//! taken from inside it (`next_served`), since Next serves that folder under another name; and its own server, where
//! the build made one (`output: "standalone"`), is kept whole as one archive of the back end, which the harness runs
//! for the pages Next made on each request where the server's environment turns that on (`node`).

use crate::canvas::{attrs, tags, Tag};
use crate::site::{self, is_script, Mode};
use crate::pages::{candidates, saved_map, script_origins};
use crate::App;
use crate::db::Connection;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::{Read, Write};

/// A wrapped project's text files may be as large as its binaries: built scripts often pass 1 MB.
const MAX_TEXT: usize = site::MAX_BINARY_BYTES;
/// Where binaries go beside the database (`blobs::on_disk`), a text file may be this large: it is read whole.
const MAX_TEXT_ON_DISK: u64 = 64 << 20;
/// And all of a project's text files together: they go into rows of the database, in one transaction.
pub const MAX_TEXTS_ON_DISK: u64 = 512 << 20;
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
/// What finding what the pages reach may cost: addresses read against a folder, and page folders handed on to a file
/// they reach. Past it nothing more is reached (held back, the person can un-hold), and the wrap says so. An ordinary
/// site (2,000 pages, 20 scripts) is far below it.
const MAX_REACH_WORK: usize = 5_000_000;

/// The longest address read for what it reaches, up to its first `?` or `#` (what follows is cut first: nothing reads
/// it): a stored path (`site::MAX_PATH`) with its escapes, a host and `..`s has room in it. A longer one reaches
/// nothing: each is copied once for every folder it is read against, so the reading's cost (`MAX_REACH_WORK` counts
/// addresses) stays bounded in bytes too.
const MAX_ADDRESS: usize = 1024;

/// The hosts this system answers on, as `host[:port]` (`ends::host_key`): the site's (`site`), where a
/// surface's files are under its folder, and the surface's own (`end`), whose root is its folder. An absolute address
/// to one of them is read as one from that root; to any other host it reaches nothing.
#[derive(Default)]
pub struct Hosts {
    pub site: Vec<String>,
    pub end: Vec<String>,
}

impl Hosts {
    /// The site's host from its address (`App::origin`) with its `www.` twin (sent on to it), and the surface `end`'s
    /// own subdomain (sent to its folder when surfaces are not on subdomains).
    pub fn of(app: &App, end: &str) -> Hosts {
        let site = crate::ends::host_key(&app.origin);
        let end = if end.is_empty() { vec![] } else { vec![crate::ends::host_key(&crate::ends::origin_of(app, end))] };
        Hosts { site: vec![format!("www.{site}"), site], end }
    }
}

/// A project ready to be staged: its files as they will be stored (paths already inside the surface's folder, each
/// as it came), what was found in them, whether it routes itself, and the files no page reaches, which are kept
/// but held back from visitors (`mark`).
pub struct Wrapped {
    pub files: Vec<(String, Brought)>,
    pub report: Value,
    pub routes_itself: bool,
    pub held_back: Vec<String>,
}

/// A file a wrap brings, as its row will hold it: in memory, or, a text where binaries go beside the database, in
/// a file of its own there until it is staged, so that no more than one text of a project is in memory at a time.
pub enum Brought {
    Here(site::Stored),
    Aside(crate::blobs::Written),
}

impl Brought {
    /// As its row will hold it; a text kept aside is read back.
    pub fn stored(&self) -> Result<std::borrow::Cow<'_, site::Stored>, String> {
        match self {
            Brought::Here(s) => Ok(std::borrow::Cow::Borrowed(s)),
            Brought::Aside(w) => w.text().map(|t| std::borrow::Cow::Owned(site::Stored::Text(t))),
        }
    }
}

fn ext(path: &str) -> &str {
    path.rsplit('/').next().and_then(|name| name.rsplit_once('.')).map_or("", |(_, e)| e)
}

/// A project's own settings: never for browsers, wherever they lie, and never what makes another file reached.
const PROJECT_FILES: [&str; 4] = ["package.json", "package-lock.json", "tsconfig.json", "jsconfig.json"];

/// A file of a project that is public only when a page reaches it: a script, data or notes (which may be server
/// code or its settings), or a kind of file closed mode does not take (`site::EXTENSIONS`, `site::BINARY_EXTENSIONS`,
/// by its name as written, so `Logo.PNG` too), which a browser asks for only when a page names it: a project's keys,
/// databases, archives, backups. Decided by the name, before the file is known as text or bytes.
fn needs_a_page(path: &str) -> bool {
    is_script(path) || matches!(ext(path), "json" | "md") || !plain_kind(path) || never_reached(path)
}

/// A kind closed mode takes, by the name as written: a page, a script, a style, data, text, a picture, a font, a video.
fn plain_kind(path: &str) -> bool {
    let e = ext(path);
    site::EXTENSIONS.contains(&e) || site::BINARY_EXTENSIONS.contains(&e)
}

/// A private key's kinds, and a store of keys or passwords: no address opens one (`never_reached`).
const KEYS: [&str; 15] = ["key", "pem", "p12", "pfx", "p8", "pk8", "der", "jks", "keystore", "ppk", "jwk", "asc", "gpg", "kdbx", "ovpn"];

/// The kinds of code a server runs. On the host a project came from, asking for one ran it; here it would be sent as
/// it is, with whatever password it holds. So no address opens one (`never_reached`): a handed-over project's server
/// code is kept and never sent. These mean nothing else, so any extension of a name counts (`config.php.txt`).
const SERVER_CODE: [&str; 29] = [
    "php", "php3", "php4", "php5", "php7", "php8", "phps", "pht", "phtml", "phar", "asp", "aspx", "ashx", "asmx", "asax", "ascx", "cshtml", "vbhtml",
    "jsp", "jspx", "jspf", "cgi", "fcgi", "cfm", "cfml", "cfc", "wsgi", "erb", "rhtml",
];

/// Server code of a kind whose name is also a language's or a country's code (`pl`, `cs`), or a short word: only the
/// last extension counts (`brochure.pl.pdf` is a PDF).
const SERVER_CODE_LAST: [&str; 18] = ["inc", "cs", "vb", "java", "pl", "pm", "py", "rb", "sh", "bash", "zsh", "ps1", "bat", "cmd", "go", "rs", "lua", "kt"];

/// What no address opens, however a page names it (the tag reader can take a page's text for an attribute, and a
/// form posts to a server's code): a project's own settings, a private key, a server's code. Held back always: only
/// an un-hold a person publishes opens one, and one with a page's kind is no page that reaches another file. A key is
/// known by any extension of its name (`server.key.bak`, `id.pem.txt`), and so is a server's code (`SERVER_CODE`)
/// unless the last is a page's or a style's, which is what a mirror makes of a page (`about.php.html`); a short kind
/// only by the last (`SERVER_CODE_LAST`).
fn never_reached(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    let last = ext(name).to_ascii_lowercase();
    PROJECT_FILES.contains(&name)
        || of_kind(name, &KEYS)
        || SERVER_CODE_LAST.contains(&last.as_str())
        || (!matches!(last.as_str(), "html" | "htm" | "css") && of_kind(name, &SERVER_CODE))
}

/// Whether any extension of the file name `name`, in lower case, is one of `kinds`.
fn of_kind(name: &str, kinds: &[&str]) -> bool {
    name.split('.').skip(1).any(|e| kinds.contains(&e.to_ascii_lowercase().as_str()))
}

/// The files that need a page (`needs_a_page`: scripts, data, notes, and the kinds closed mode does not take) that no
/// page reaches: whose path no page, style or picture names where a browser follows an address (`addresses`), nor a
/// file one of those reaches; never a key, a server's code nor a project's settings (`never_reached`). A project's server code
/// beside its pages (server.js, api/contact.js) is such a file, and so is its package.json. An address reaches only
/// the file a browser would ask for (`resolve`), whole: `index.js` on a page at the root is the root's `index.js`,
/// never `functions/index.js`, and `my-config.json` is not `config.json`. Only said: they go in like every other file.
// ponytail: a file a script names only in pieces (`./pages/${name}.js`), or one only an import map's key or a
// `.md` page links to, is listed too; read those if projects that load their own files that way turn up.
///
/// `paths` are the project's own (not inside the surface's folder); `text(i)` is the text of file `i`, `None` for
/// bytes or one that cannot be read back (which reaches nothing); each is asked for at most once. The files left,
/// by index, and whether the ceiling `budget` cut the reading short.
fn unreached(paths: &[&str], text: &mut dyn FnMut(usize) -> Option<String>, end: &str, hosts: &Hosts, budget: usize) -> (Vec<usize>, bool) {
    let base = |p: &str| p.rsplit('/').next().unwrap_or(p).to_string();
    let left = needs_a_page;
    let at: HashMap<&str, usize> = paths.iter().enumerate().map(|(i, p)| (*p, i)).collect();
    // An address can only reach a file of its own last name: the rest are not kept, nor resolved.
    let wanted: HashSet<String> = paths.iter().filter(|p| left(p)).map(|p| base(p)).collect();
    let mut written: Vec<Option<Written>> = vec![None; paths.len()];
    let mut reached: Vec<bool> = paths.iter().map(|p| !left(p)).collect();
    // The folders of the pages that reached each file: a string in a script is read against them as well as its own.
    let mut pages: Vec<BTreeSet<String>> = vec![BTreeSet::new(); paths.len()];
    let mut todo: Vec<(usize, Vec<String>)> =
        (0..paths.len()).filter(|&i| matches!(ext(paths[i]), "html" | "css" | "svg" | "xml" | "webmanifest") && !never_reached(paths[i])).map(|i| (i, vec![])).collect();
    let mut work = 0usize;
    'reach: while let Some((i, from)) = todo.pop() {
        let path = paths[i];
        let (addrs, modules, own) = written[i]
            .get_or_insert_with(|| text(i).map_or_else(|| (vec![], vec![], vec![folder(path).to_string()]), |t| addresses(path, &t, &wanted, end, hosts)))
            .clone();
        let mine = own.clone();
        // A page reads against its base and hands it on; a style, against its own folder; a script or data, against
        // its own folder and the pages' that reached it, which it hands on.
        let (bases, passed) = match ext(path) {
            "html" | "svg" | "xml" => (own.clone(), own),
            "css" => (own, vec![]),
            _ => (own.into_iter().chain(from.iter().cloned()).collect(), from),
        };
        work += addrs.len() * bases.len() + modules.len();
        if work > budget {
            break;
        }
        // What an `import` or `require(` takes is read against the script's own folder only, as a browser or Node does.
        let read = addrs.iter().flat_map(|a| bases.iter().filter_map(move |b| resolve(b, a, end, hosts)));
        for n in read.chain(modules.iter().flat_map(|a| mine.iter().filter_map(move |b| resolve(b, a, end, hosts)))) {
            let Some(&j) = at.get(n.as_str()) else { continue };
            if !left(paths[j]) || never_reached(paths[j]) {
                continue;
            }
            work += passed.len();
            if work > budget {
                break 'reach;
            }
            // Read again only against the folders it was not read against yet.
            let new: Vec<String> = passed.iter().filter(|d| pages[j].insert((*d).clone())).cloned().collect();
            if !reached[j] || !new.is_empty() {
                reached[j] = true;
                todo.push((j, new));
            }
        }
    }
    ((0..paths.len()).filter(|&i| left(paths[i]) && !reached[i]).collect(), work > budget)
}

/// The folder of the served path `path`: up to its last `/`, that included; `""` for the root.
fn folder(path: &str) -> &str {
    path.rfind('/').map_or("", |i| &path[..=i])
}

/// The project's path a browser asks for when a document whose base is the folder `base` names `addr`: `/x` from the
/// project's root (written with the surface `end` in front or not, as a build made for that address writes it), the
/// rest from `base`, `.` and `..` (escaped or not) undone, `?…` and `#…` left off, escapes undone; `None` for another
/// host (`//host/x`), anything with a scheme (`https:`, `data:`), or a `..` above the project's root, which reach no
/// file of it.
fn resolve(base: &str, addr: &str, end: &str, hosts: &Hosts) -> Option<String> {
    let addr: String = addr.trim().chars().filter(|c| !matches!(c, '\t' | '\n' | '\r')).map(|c| if c == '\\' { '/' } else { c }).collect();
    let addr = addr.split(['?', '#']).next().unwrap_or("");
    // With a host: one this system answers on is an address from its root there (`hosts`); any other, nothing.
    let web = ["http://", "https://"].iter().find_map(|s| addr.get(..s.len()).filter(|h| h.eq_ignore_ascii_case(s)).map(|_| &addr[s.len()..]));
    let (addr, on_site) = match addr.strip_prefix("//").or(web) {
        Some(rest) => {
            let (host, path) = rest.find('/').map_or((rest, "/"), |i| (&rest[..i], &rest[i..]));
            let host = crate::ends::host_key(host);
            match (hosts.site.contains(&host), hosts.end.contains(&host)) {
                (true, _) => (path, true),
                (_, true) => (path, false),
                _ => return None,
            }
        }
        None => (addr, false),
    };
    let scheme = addr.split_once(':').is_some_and(|(s, _)| s.starts_with(|c: char| c.is_ascii_alphabetic()) && s.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)));
    if scheme {
        return None;
    }
    let full = match addr.strip_prefix('/') {
        // On the site's host a surface's files are under its folder and nowhere else.
        Some(rest) if on_site && !end.is_empty() => rest.strip_prefix(end).and_then(|r| r.strip_prefix('/'))?.to_string(),
        Some(rest) if !end.is_empty() => rest.strip_prefix(end).and_then(|r| r.strip_prefix('/')).unwrap_or(rest).to_string(),
        Some(rest) => rest.to_string(),
        None => format!("{base}{addr}"),
    };
    let mut out: Vec<String> = vec![];
    let mut dots = false;
    for part in full.split('/') {
        let part = percent_encoding::percent_decode_str(part).decode_utf8_lossy();
        dots = matches!(part.as_ref(), "." | "..");
        match part.as_ref() {
            "." => {}
            ".." => {
                out.pop()?;
            }
            p => out.push(p.to_string()),
        }
    }
    // A last `.` or `..` names a folder: it keeps its `/`.
    if dots {
        out.push(String::new());
    }
    Some(out.join("/"))
}

/// The attributes whose value is an address a browser follows.
const FOLLOWED: [&str; 8] = ["src", "href", "srcset", "data", "action", "poster", "formaction", "xlink:href"];

/// What the file `path` makes a browser ask for, as written, each kept only when its last name is one of `wanted`:
/// in a page or picture, the address attributes (`FOLLOWED`), each `url(…)` of its styles and every string of its
/// scripts; in a style, its `url(…)`s; in a script, data or a manifest, its strings. Never an attribute of words
/// (`alt`, `title`, `content`), a text, nor a comment. And the folder it reads them against itself: a page's own or
/// its `<base>` (none for one on another host or longer than a path, so it reaches nothing), any other file's own.
fn addresses(path: &str, text: &str, wanted: &HashSet<String>, end: &str, hosts: &Hosts) -> Written {
    let mut out: Vec<String> = vec![];
    let mut modules: Vec<String> = vec![];
    // In a page, what an import takes is read against the page like the rest.
    let both = |(m, rest): (Vec<String>, Vec<String>)| m.into_iter().chain(rest);
    let own = folder(path).to_string();
    let mut base = Some(own);
    match ext(path) {
        "html" | "svg" | "xml" => {
            // Lowered once: a body is looked for from its tag on, not copied with the rest of the page at each tag.
            let lower = text.to_ascii_lowercase();
            let tags = tags(text);
            if let Some(a) = tags.iter().filter(|t| t.name == "base").find_map(|t| attrs(text, t).into_iter().find(|a| a.name == "href")) {
                // A base longer than any stored path is none: it would be copied to each file the page reaches.
                base = base.and_then(|own| resolve(&own, &crate::attach::unescape(&a.value), end, hosts)).map(|b| folder(&b).to_string()).filter(|b| b.len() <= site::MAX_PATH);
            }
            for tag in &tags {
                for a in attrs(text, tag) {
                    let value = crate::attach::unescape(&a.value).into_owned();
                    match a.name.as_str() {
                        "srcset" => out.extend(value.split(',').filter_map(|c| c.split_whitespace().next()).map(String::from)),
                        "style" => out.extend(urls(&value)),
                        n if FOLLOWED.contains(&n) => out.push(value),
                        n if handler(n) => out.extend(both(strings(INLINE, &value))),
                        _ => {}
                    }
                }
                let body = |close: &str| &text[tag.open_end..lower[tag.open_end..].find(close).map_or(text.len(), |e| tag.open_end + e)];
                match tag.name.as_str() {
                    "style" => out.extend(urls(body("</style"))),
                    "script" if runs(attrs(text, tag).iter().find(|x| x.name == "type").map(|x| x.value.as_str())) => out.extend(both(strings(INLINE, body("</script")))),
                    "script" => out.extend(json_strings(body("</script"))),
                    _ => {}
                }
            }
        }
        "css" => out.extend(urls(text)),
        "json" | "webmanifest" => out.extend(json_strings(text)),
        _ if is_script(path) => {
            let (m, rest) = strings(path, text);
            modules = m;
            out.extend(rest);
        }
        _ => {}
    }
    // The last name as the server reads it: after `?…`/`#…` are left off and the escapes undone.
    let last = |a: &str| {
        let a = a.split(['?', '#']).next().unwrap_or("");
        let a = percent_encoding::percent_decode_str(a.rsplit(['/', '\\']).next().unwrap_or("")).decode_utf8_lossy().into_owned();
        a.rsplit('/').next().unwrap_or("").trim().to_string()
    };
    for list in [&mut out, &mut modules] {
        // Neither `resolve` nor `last` reads past the first `?` or `#`: kept with that mark, which keeps their reading.
        for a in list.iter_mut() {
            if let Some(at) = a.find(['?', '#']) {
                a.truncate(at + 1);
                a.shrink_to_fit();
            }
        }
        list.retain(|a| a.len() <= MAX_ADDRESS && wanted.contains(&last(a)));
        list.sort();
        list.dedup();
    }
    (out, modules, base.into_iter().collect())
}

/// What a file makes a browser ask for (`addresses`): the addresses read against its folder and the pages', those an
/// `import` or `require(` takes (read against its own folder only), and the folder it reads them against itself.
type Written = (Vec<String>, Vec<String>, Vec<String>);

/// What each `url(…)` of a style names, its comments left out.
fn urls(css: &str) -> Vec<String> {
    let mut plain = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(at) = rest.find("/*") {
        plain.push_str(&rest[..at]);
        rest = rest[at + 2..].find("*/").map_or("", |end| &rest[at + 2 + end + 2..]);
    }
    plain.push_str(rest);
    let lower = plain.to_ascii_lowercase();
    // One pass: the search goes on where a name ends, so no stretch is read twice (a `url(` inside a name names
    // nothing, and a file it would have named stays held back).
    let (mut out, mut from) = (vec![], 0);
    while let Some(at) = lower[from..].find("url(") {
        let tail = plain[from + at + 4..].trim_start().trim_start_matches(['"', '\'']);
        let name = tail.split(|c: char| "\"')".contains(c) || c.is_whitespace()).next().unwrap_or("");
        out.push(name.to_string());
        from = plain.len() - tail.len() + name.len();
    }
    out
}

/// Every string of a script as it reads when run (`\/` is `/`), read by the parser that checked it on the way in.
fn strings(path: &str, js: &str) -> (Vec<String>, Vec<String>) {
    use oxc::ast::ast::{Argument, CallExpression, ExportAllDeclaration, ExportFromDeclaration, Expression, ImportDeclaration, ImportExpression, StringLiteral, TemplateLiteral};
    use oxc::ast_visit::{walk, Visit};
    /// Where each string an import takes begins, and the strings: those, and the rest.
    #[derive(Default)]
    struct Seen(HashSet<u32>, Vec<String>, Vec<String>);
    impl Seen {
        fn take(&mut self, at: u32, text: Vec<String>) {
            if self.0.contains(&at) { self.1.extend(text) } else { self.2.extend(text) }
        }
    }
    impl<'a> Visit<'a> for Seen {
        fn visit_string_literal(&mut self, it: &StringLiteral<'a>) {
            self.take(it.span.start, it.value.as_str().map(String::from).into_iter().collect());
        }
        fn visit_template_literal(&mut self, it: &TemplateLiteral<'a>) {
            self.take(it.span.start, it.quasis.iter().filter_map(|q| q.value.cooked.and_then(|c| c.as_str()).map(String::from)).collect());
            walk::walk_template_literal(self, it);
        }
        fn visit_import_declaration(&mut self, it: &ImportDeclaration<'a>) {
            self.0.insert(it.source.span.start);
            walk::walk_import_declaration(self, it);
        }
        fn visit_export_all_declaration(&mut self, it: &ExportAllDeclaration<'a>) {
            self.0.insert(it.source.span.start);
            walk::walk_export_all_declaration(self, it);
        }
        fn visit_export_from_declaration(&mut self, it: &ExportFromDeclaration<'a>) {
            self.0.insert(it.source.span.start);
            walk::walk_export_from_declaration(self, it);
        }
        fn visit_import_expression(&mut self, it: &ImportExpression<'a>) {
            match &it.source {
                Expression::StringLiteral(s) => self.0.insert(s.span.start),
                Expression::TemplateLiteral(t) => self.0.insert(t.span.start),
                _ => false,
            };
            walk::walk_import_expression(self, it);
        }
        fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
            if matches!(&it.callee, Expression::Identifier(id) if id.name == "require") {
                match it.arguments.first() {
                    Some(Argument::StringLiteral(s)) => self.0.insert(s.span.start),
                    Some(Argument::TemplateLiteral(t)) => self.0.insert(t.span.start),
                    _ => false,
                };
            }
            walk::walk_call_expression(self, it);
        }
    }
    let mut seen = Seen::default();
    if let Some(kind) = site::source_type(path) {
        let allocator = oxc::allocator::Allocator::default();
        seen.visit_program(&oxc::parser::Parser::new(&allocator, js, kind).parse().program);
    }
    (seen.1, seen.2)
}

/// Every string of a JSON text (an import map, a manifest, data a script reads), keys and values.
fn json_strings(text: &str) -> Vec<String> {
    fn walk(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::String(s) => out.push(s.clone()),
            Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            Value::Object(o) => o.iter().for_each(|(k, x)| {
                out.push(k.clone());
                walk(x, out);
            }),
            _ => {}
        }
    }
    let mut out = vec![];
    if let Ok(v) = serde_json::from_str::<Value>(text) {
        walk(&v, &mut out);
    }
    out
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

/// The two lists of routes a Next.js build keeps, read for the report (`next_report`), never stored.
const NEXT_MANIFESTS: [&str; 2] = ["app-path-routes-manifest.json", "server/pages-manifest.json"];

/// Where a name lies inside a Next.js build: the project's folder (`""` or `…/`) and the rest after `.next/`. Never
/// inside a project's packages or another dot folder.
fn in_next(name: &str) -> Option<(&str, &str)> {
    let at = name.match_indices(".next/").map(|(at, _)| at).find(|&at| at == 0 || name[..at].ends_with('/'))?;
    let project = &name[..at];
    (!junk(project.trim_end_matches('/')) || project.is_empty()).then(|| (project, &name[at + ".next/".len()..]))
}

/// Whether a name of the archive is part of a Next.js build that a wrap reads: its mark (`BUILD_ID`), its route lists
/// (`NEXT_MANIFESTS`), or what it left for browsers (`next_served`).
fn next_part(name: &str) -> bool {
    in_next(name).is_some_and(|(project, rest)| rest == "BUILD_ID" || NEXT_MANIFESTS.contains(&rest) || next_served(project, name).is_some())
}

/// The project folder of the shallowest Next.js build in the archive (`…/.next/BUILD_ID`), when there is one.
fn next_project<'a>(names: impl Iterator<Item = &'a str>) -> Option<String> {
    names.filter_map(|n| in_next(n).filter(|(_, rest)| *rest == "BUILD_ID").map(|(p, _)| p.to_string())).min_by_key(|p| p.matches('/').count())
}

/// Where a file of a Next.js project whose folder is `project` is served, as Next served it: the pages it made
/// ahead (`.next/server/app/**.html`, `.next/server/pages/**.html`) at their own addresses, its not-found page as
/// `404.html`, `.next/static` at `/_next/static/`, and `public/` at the root. Nothing else: the build's server code,
/// its caches, `standalone` (the server with its packages) and the sources stay out.
// ponytail: a page's `.rsc` (what Next's router fetches on a move within the app) is not taken, so such a move loads
// the page whole; serve `<page>.rsc` for a request with `RSC: 1` if a moving app is too slow.
fn next_served(project: &str, name: &str) -> Option<String> {
    let rest = name.strip_prefix(project)?;
    if let Some(file) = rest.strip_prefix("public/") {
        return Some(file.to_string());
    }
    let built = rest.strip_prefix(".next/")?;
    if let Some(file) = built.strip_prefix("static/") {
        return Some(format!("_next/static/{file}"));
    }
    let page = built.strip_prefix("server/app/").or_else(|| built.strip_prefix("server/pages/")).filter(|p| p.ends_with(".html"))?;
    match page {
        "_not-found.html" => Some("404.html".into()),
        "_global-error.html" => None,
        _ => Some(page.to_string()),
    }
}

/// A route of Next's as a route of `_server/routes.json` is written: `[id]` as `:id`, `[...rest]` and `[[...rest]]`
/// as a last `*`.
fn next_route(path: &str) -> String {
    let parts: Vec<String> = path
        .split('/')
        .map(|seg| match seg.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            Some(inner) if inner.trim_start_matches('[').starts_with("...") => "*".to_string(),
            Some(inner) => format!(":{inner}"),
            None => seg.to_string(),
        })
        .collect();
    parts.join("/")
}

/// What a Next.js build's route lists say (`NEXT_MANIFESTS`, as read): the pages Next made each time they were asked
/// for (none of their `.html` is among `taken`), and the addresses its server answered (an `app/**/route` or a
/// `pages/api/**`), each as a route of `_server/routes.json` is written.
fn next_report(app_routes: Option<&str>, pages: Option<&str>, taken: &HashSet<String>) -> (Vec<String>, Vec<String>) {
    let (mut per_request, mut server) = (vec![], vec![]);
    let read = |text: Option<&str>| text.and_then(|t| serde_json::from_str::<BTreeMap<String, String>>(t).ok()).unwrap_or_default();
    let html = |route: &str| if route == "/" { "index.html".to_string() } else { format!("{}.html", route.trim_start_matches('/')) };
    for (key, route) in read(app_routes) {
        if key.ends_with("/route") {
            server.push(next_route(&route));
        } else if key.ends_with("/page") && !route.starts_with("/_") && !taken.contains(&html(&route)) {
            per_request.push(route);
        }
    }
    for (route, file) in read(pages) {
        if route == "/api" || route.starts_with("/api/") {
            server.push(next_route(&route));
        } else if !route.starts_with("/_") && file.ends_with(".js") && !taken.contains(&html(&route)) {
            per_request.push(route);
        }
    }
    (per_request, server)
}

/// Why a file of the project cannot be stored at `stored` (its path inside the surface's folder), in a few words;
/// `None` when it can.
fn why_not(path: &str, stored: &str, any_extension: bool) -> Option<String> {
    if !path.bytes().all(|b| b.is_ascii_alphanumeric() || b"._/-".contains(&b)) {
        return Some("文件名里有空格、中文或别的符号（只能用字母、数字和 . _ / -）".into());
    }
    let e = ext(path);
    if !any_extension && !site::EXTENSIONS.contains(&e) && !site::BINARY_EXTENSIONS.contains(&e) {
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
    /// What follows the `${…}` a template string opens with (`` `${API}/notes/${id}` `` gives `/notes/`): (offset,
    /// the text, the offset its template string starts at). It comes after something the code puts before it.
    pieces: Vec<(usize, &'a str, usize)>,
    /// The whole address a template string puts together, by the offset of its part in `all` or `pieces`, where
    /// each `${…}` stands for a whole part of the path: `` `/api/games/${id}/join` `` gives `/api/games/:id/join`.
    shapes: HashMap<usize, String>,
}

/// The address a template's parts put together, each `${…}` written `:id`: only where each stands for a whole
/// part of the path (after a `/`, before a `/`, a `?` or the end). What follows a `?` is the query, as it comes.
fn shape(parts: &[&str]) -> Option<String> {
    let (first, rest) = parts.split_first()?;
    let mut out = first.to_string();
    for part in rest {
        if out.contains('?') {
            break;
        }
        if !out.ends_with('/') || !(part.is_empty() || part.starts_with(['/', '?'])) {
            return None;
        }
        out.push_str(":id");
        out.push_str(part);
    }
    (!rest.is_empty() && out.len() <= MAX_LITERAL && !out.contains(['\\', '\n'])).then_some(out)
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
        pieces: Vec<(usize, usize, usize)>,
        shapes: HashMap<usize, String>,
    }
    impl<'a> Visit<'a> for Seen {
        fn visit_string_literal(&mut self, it: &StringLiteral<'a>) {
            self.spans.push((it.span.start as usize + 1, (it.span.end as usize).saturating_sub(1)));
        }
        fn visit_template_literal(&mut self, it: &TemplateLiteral<'a>) {
            let parts: Vec<&str> = it.quasis.iter().map(|q| q.value.raw.as_str()).collect();
            if let Some(first) = it.quasis.first() {
                let from = it.span.start as usize + 1;
                self.spans.push((from, from + first.value.raw.len()));
                self.shapes.extend(shape(&parts).map(|s| (from, s)));
            }
            // What follows a template's opening `${…}`: the address put after a base. What follows later ones goes on
            // an address already begun.
            if let (Some(first), Some(q)) = (it.quasis.first(), it.quasis.get(1)) {
                if first.value.raw.is_empty() {
                    let from = q.span.start as usize;
                    self.pieces.push((from, from + q.value.raw.len(), it.span.start as usize + 1));
                    self.shapes.extend(shape(&parts[1..]).map(|s| (from, s)));
                }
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
    let sound = |from: usize, to: usize| from <= to && to <= js.len() && to - from <= MAX_LITERAL && js.is_char_boundary(from) && js.is_char_boundary(to);
    let all = seen
        .spans
        .into_iter()
        .filter(|(from, to)| sound(*from, *to))
        .map(|(from, to)| (from, &js[from..to]))
        .filter(|(_, text)| !text.contains(['\\', '\n']))
        .collect();
    let pieces = seen.pieces.into_iter().filter(|(from, to, _)| sound(*from, *to)).map(|(from, to, start)| (from, &js[from..to], start)).filter(|(_, text, _)| !text.contains(['\\', '\n'])).collect();
    Strings { all, imports: seen.imports, pieces, shapes: seen.shapes }
}

/// An address that is not a pattern of the app's own router (`/users/:id`, `/files/*`) and not prose.
fn plain(path: &str) -> bool {
    path.len() >= 2 && !path.starts_with("//") && !path.contains(|c: char| c.is_whitespace() || ":*<>{}()|,;".contains(c))
}

/// Addresses the environment answers itself, and functions: never moved.
fn already_here(path: &str) -> bool {
    let own_api = path.strip_prefix("/api/v1/").is_some_and(|rest| OWN_API.contains(&rest.split(['/', '?', '#']).next().unwrap_or_default()));
    own_api || ["/uploads/", "/account/", "/_hc/"].iter().any(|p| path.starts_with(p)) || crate::func::is_fn_path(path.trim_matches('/'))
}

/// What the environment's own API answers under `/api/v1/` (`api::router`): anything else a page asks there was
/// asked of its own back end, as a project wrapped as it came does (`/api/v1/rooms`).
// ponytail: a project of its own whose back end used one of these names (`/api/v1/members`) is read as asking the
// environment; its route in `_server/routes.json` still answers it.
const OWN_API: [&str; 9] = ["assistant", "content", "ends", "media", "members", "search", "site", "tools", "uploads"];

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

/// A script with the strings that begin with one of `hosts` cut down to what follows the host: `hosts` are other
/// servers the front end was written for, which this system answers in their place (`appdata::hosts`), so
/// `"https://api.example.com/v1/items"` goes out as `"/v1/items"` and the browser asks here. For the response only,
/// never in what is stored: taken out, the front end names its own server again.
// ponytail: a host handed to `new URL(path, host)` as its base is left empty, which `URL` refuses; put the
// address the page was asked at there if front ends that build their addresses that way turn up.
pub(crate) fn point_home(path: &str, js: &str, hosts: &[String]) -> String {
    if !hosts.iter().any(|h| js.contains(h.as_str())) {
        return js.to_string();
    }
    let mut out = String::with_capacity(js.len());
    let mut copied = 0;
    for (at, text) in literals(path, js).all {
        let named = hosts.iter().find(|h| text.strip_prefix(h.as_str()).is_some_and(|rest| rest.is_empty() || rest.starts_with(['/', '?', '#'])));
        if let Some(host) = named.filter(|_| at >= copied) {
            out.push_str(&js[copied..at]);
            copied = at + host.len();
        }
    }
    out.push_str(&js[copied..]);
    out
}

/// `point_home` for the scripts a page writes into itself.
pub(crate) fn point_home_page(html: &str, hosts: &[String]) -> String {
    if !hosts.iter().any(|h| html.contains(h.as_str())) {
        return html.to_string();
    }
    let mut out = String::with_capacity(html.len());
    let mut copied = 0;
    for body in inline_scripts(html) {
        // Where it lies in the page: `inline_scripts` hands out parts of `html` itself.
        let at = body.as_ptr() as usize - html.as_ptr() as usize;
        out.push_str(&html[copied..at]);
        out.push_str(&point_home(INLINE, body, hosts));
        copied = at + body.len();
    }
    out.push_str(&html[copied..]);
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

/// Reads a zip of a project already in memory and makes it ready for the surface `end` (empty: the site itself),
/// its binaries into rows as base64 (`take`).
pub fn prepare(end: &str, bytes: &[u8], hosts: &Hosts) -> Result<Wrapped, String> {
    take(end, std::io::Cursor::new(bytes), None, hosts)
}

/// Reads a zip of a project (`zip`, read as it is needed: a file on the disk is never in memory whole) and makes it
/// ready for the surface `end`: picks what to serve and leaves out what cannot be stored. What goes in goes in as it
/// came, byte for byte. With `files` (a system's `site-files`, where `blobs::on_disk`), each binary is written there as it
/// is read and comes back as a reference, on the disk before this answers; without it, each comes back as base64,
/// and today's byte limits hold.
///
/// A zip that is not to be trusted is refused whole, before anything is written, by what its central directory
/// says: more than `site::MAX_ENTRIES` entries (as its end records say, before it is parsed), a name that climbs out
/// of its folder, a link, a name twice, a text file over what is read whole, texts over `MAX_TEXTS_ON_DISK` in all,
/// sizes that add up past what a number holds, or more than the disk has room for (a text counted twice). One whose files are not as long as it says is
/// refused as it is read; what was written of it by then no row names, and goes in the next sweep after its grace.
pub fn take<R: Read + std::io::Seek>(end: &str, mut zip: R, files: Option<&std::path::Path>, hosts: &Hosts) -> Result<Wrapped, String> {
    // Where binaries go beside the database: `files` is the files brought, further down.
    let disk = files;
    let bad_zip = |e: zip::result::ZipError| format!("压缩包读不出来：{e}。请上传 zip 格式的压缩包。");
    let refused = |why: String| format!("这个压缩包没有放进来，网站上的文件一个都没动：{why}");
    // How many entries it says it has, before they are read: reading them takes memory for each.
    match declared_entries(&mut zip) {
        Some(u64::MAX) => return Err(refused("压缩包结尾的 zip64 记录不在它该在的地方，看不出里面有多少项：压缩包坏了，或者不可信。".into())),
        Some(n) if n > site::MAX_ENTRIES as u64 => return Err(refused(format!("压缩包结尾写着里面有 {n} 项，一次最多 {} 项。", site::MAX_ENTRIES))),
        _ => {}
    }
    let mut zip = zip::ZipArchive::new(zip).map_err(bad_zip)?;
    if zip.len() > site::MAX_ENTRIES {
        return Err(refused(format!("里面有 {} 项，一次最多 {} 项。", zip.len(), site::MAX_ENTRIES)));
    }
    if zip.has_duplicate_names() {
        return Err(refused("有两个文件同名。".into()));
    }
    let mut entries: Vec<(usize, String, u64)> = vec![];
    // What a Next.js build left for browsers, and its mark and route lists (`next_part`): inside a dot folder, but read.
    let mut built: Vec<(usize, String, u64)> = vec![];
    let mut seen: HashSet<String> = HashSet::new();
    // A Next.js build's own server (`output: "standalone"`), with its packages and links: kept whole (`node::pack`).
    let mut standalone: Vec<(usize, String, u64)> = vec![];
    for i in 0..zip.len() {
        let f = zip.by_index_raw(i).map_err(bad_zip)?;
        // Archives made on Windows may separate folders with a backslash.
        let name = f.name().map_err(bad_zip)?.replace('\\', "/");
        let climbs = f.enclosed_name().is_none() || name.starts_with('/') || name.split('/').any(|seg| seg == ".." || seg.contains(':'));
        if climbs {
            return Err(refused(format!("“{name}”指到压缩包外面去了。")));
        }
        if !seen.insert(name.trim_end_matches('/').to_string()) {
            return Err(refused(format!("“{name}”出现了两次。")));
        }
        // A link in what is passed over anyway (a project's node_modules/.bin) is never read.
        let next = junk(&name) && next_part(&name);
        if f.is_symlink() && (!junk(&name) || next) {
            return Err(refused(format!("“{name}”是一个链接，不是文件。")));
        }
        if !f.is_dir() && in_next(&name).is_some_and(|(_, rest)| rest.starts_with("standalone/")) {
            standalone.push((i, name.clone(), f.compressed_size()));
        }
        if !f.is_dir() && !f.is_symlink() {
            match (junk(&name), next) {
                (false, _) => entries.push((i, name, f.size())),
                (true, true) => built.push((i, name, f.size())),
                (true, false) => {}
            }
        }
    }
    let next = next_project(built.iter().map(|(_, n, _)| n.as_str()));
    if entries.is_empty() && next.is_none() {
        return Err("压缩包里没有能放进来的文件。".into());
    }
    // That build's server: its entries, as paths inside it, and where its `server.js` is (the shallowest, outside
    // its packages: a project in a folder of a larger one has it in that folder).
    let standalone: Vec<(usize, String, u64)> = match &next {
        Some(project) => standalone.into_iter().filter_map(|(i, n, size)| n.strip_prefix(project.as_str())?.strip_prefix(".next/standalone/").filter(|r| !r.is_empty()).map(|r| (i, r.to_string(), size))).collect(),
        None => vec![],
    };
    // The `.env` files Next copies beside its server: what is in them (a database's address and password) stays out
    // of the archive and the take-out; the server's environment gives it (`node::ENV`).
    let (env_files, standalone): (Vec<_>, Vec<_>) = standalone.into_iter().partition(|(_, r, _)| {
        let file = r.rsplit('/').next().unwrap_or_default();
        file == ".env" || file.starts_with(".env.")
    });
    let server_js = standalone
        .iter()
        .map(|(_, r, _)| r)
        .filter(|r| (r.as_str() == "server.js" || r.ends_with("/server.js")) && !r.split('/').any(|seg| seg == "node_modules"))
        .min_by_key(|r| r.matches('/').count())
        .cloned();
    // What its archive takes of the disk: what its entries hold packed, and a header each.
    let packed: u64 = if server_js.is_some() && files.is_some() { standalone.iter().map(|(_, _, n)| n.saturating_add(512)).fold(0u64, u64::saturating_add) } else { 0 };
    let (root, top) = match &next {
        // A Next.js build: its project folder holds what is served, from `.next` and `public` (`next_served`).
        Some(project) => (project.clone(), project.clone()),
        None => {
            let root = root_of(&entries.iter().map(|(_, n, _)| n.as_str()).collect::<Vec<_>>());
            // The project's own top folder: what lies in it beside the root is named in the report.
            let top = root.trim_end_matches('/').rsplit_once('/').map_or_else(String::new, |(parent, _)| format!("{parent}/"));
            let top = if BUILT.contains(&root.trim_end_matches('/').rsplit('/').next().unwrap_or_default()) { top } else { root.clone() };
            (root, top)
        }
    };
    // Where each file is served: inside the root, or where a Next.js build serves it. A build's pages and files come
    // first (in the order of their names: its own pages before the pages router's), so that `public/` does not take
    // their place.
    built.sort_by(|a, b| a.1.cmp(&b.1));
    let served = |name: &str| match &next {
        Some(project) => next_served(project, name),
        None => name.strip_prefix(&root).map(String::from),
    };
    let considered: Vec<&(usize, String, u64)> = match &next {
        Some(_) => built.iter().chain(entries.iter()).collect(),
        None => entries.iter().collect(),
    };
    // A build's route lists, read for the report and never stored.
    let mut manifests: HashMap<&str, String> = HashMap::new();
    if let Some(project) = &next {
        for (i, name, size) in &built {
            let Some(which) = NEXT_MANIFESTS.iter().find(|m| name.strip_prefix(project.as_str()).and_then(|r| r.strip_prefix(".next/")) == Some(m)) else { continue };
            let mut text = String::new();
            if *size <= MAX_TEXT as u64 && zip.by_index(*i).is_ok_and(|f| f.take(*size).read_to_string(&mut text).is_ok()) {
                manifests.insert(which, text);
            }
        }
    }

    let mut left: BTreeMap<String, usize> = BTreeMap::new();
    let mut skipped: Vec<Value> = vec![];
    let mut skip = |path: &str, why: String| skipped.push(json!({ "path": path, "why": why }));
    // What comes in, as its central directory says: (index, path, declared size).
    let mut wanted: Vec<(usize, String, u64)> = vec![];
    let mut taken: HashSet<String> = HashSet::new();
    for (i, name, size) in considered {
        let Some(path) = served(name) else {
            // A build's mark and route lists are read, not stored, nor named.
            if junk(name) {
                continue;
            }
            let rel = name.strip_prefix(&top).unwrap_or(name);
            let key = rel.split_once('/').map_or_else(|| rel.to_string(), |(first, _)| format!("{first}/"));
            *left.entry(key).or_default() += 1;
            continue;
        };
        let path = path.as_str();
        if !taken.insert(path.to_string()) {
            skip(path, format!("和构建出来的文件同名，用的是构建出来的那个（{name} 没有放进来）"));
            continue;
        }
        if let Some(why) = why_not(path, &stored(end, path), files.is_some()) {
            skip(path, why);
            continue;
        }
        match (site::is_binary(path), files.is_some()) {
            (false, true) if *size > MAX_TEXT_ON_DISK => return Err(refused(format!("“{path}”是文本文件，有 {} MB；文本文件一个最多 {} MB。", size >> 20, MAX_TEXT_ON_DISK >> 20))),
            (false, false) if *size > MAX_TEXT as u64 => skip(path, "太大：一个文件最多 5 MB".into()),
            // Into a row, as every release before it: left out and said, as before, with how to lift the limit.
            (true, false) if *size > site::MAX_BINARY_BYTES as u64 => skip(path, crate::blobs::closed("太大")),
            _ => wanted.push((*i, path.to_string(), *size)),
        }
    }
    // What it says it holds, added up where nothing wraps: a sum past what a number holds refuses it.
    let sum = |binary: bool| wanted.iter().filter(|(_, p, _)| site::is_binary(p) == binary).try_fold(0u64, |all, (_, _, n)| all.checked_add(*n));
    let (Some(binaries), Some(texts)) = (sum(true), sum(false)) else {
        return Err(refused("里面的文件写的长度加起来大得数不过来：压缩包坏了，或者不可信。".into()));
    };
    let mb = |n: u64| n.div_ceil(1 << 20);
    match files {
        Some(dir) => {
            if texts > MAX_TEXTS_ON_DISK {
                return Err(refused(format!("里面的文本文件（网页、脚本、样式、数据）共 {} MB，一次最多 {} MB。", mb(texts), MAX_TEXTS_ON_DISK >> 20)));
            }
            // A text takes the disk twice: kept aside until it is staged, then in its row.
            let room = crate::blobs::room(dir)?;
            if binaries.saturating_add(packed) + 2 * texts > room {
                return Err(refused(format!("里面的图片等文件共 {} MB、文本文件共 {} MB（要占两份）、项目自己的服务器 {} MB，磁盘上还能放 {} MB（要留出 2 GB）。", mb(binaries), mb(texts), mb(packed), mb(room))));
            }
        }
        None => {
            if binaries + texts > site::MAX_BUNDLE_BYTES as u64 {
                return Err(refused(crate::blobs::closed(&format!("这个项目解压后有 {} MB（图片等文件 {} MB）", mb(binaries + texts), mb(binaries)))));
            }
        }
    }

    // Each file is read once, as it is stored: no more bytes than it says it holds, and each text checked, and
    // what it asks of a back end read, while it is the only one in memory. Nothing is changed: whether the project
    // routes itself is only read.
    let base = if end.is_empty() { String::new() } else { format!("/{end}") };
    let (mut calls, mut inline, mut routes, mut home) = (0usize, 0usize, false, false);
    let limit = if files.is_some() { MAX_TEXT_ON_DISK as usize } else { MAX_TEXT };
    let mut brought: Vec<(String, Brought)> = vec![];
    let mut put: Vec<crate::blobs::Written> = vec![];
    for (i, path, size) in wanted {
        let lied = || refused(format!("“{path}”的长度和压缩包里写的 {size} 字节不一样：压缩包坏了，或者不可信。"));
        // A page is the project's own, never a template of this server's (`site::as_is`): only its path is checked.
        // So is a binary beside the database, which may be of any kind.
        let at = stored(end, &path);
        if let Err(e) = site::check_path(&at) {
            skip(&path, e);
            continue;
        }
        // A way of packing this server does not read (an encrypted file, another compression) leaves that file out.
        let mut f = match zip.by_index(i) {
            Ok(f) => f,
            Err(e) => {
                skip(&path, format!("读不出来：{e}"));
                continue;
            }
        };
        // Read at most one byte past what it says it is, as it inflates: a file that says little and inflates to
        // much costs what it says. A file whose bytes are not what its header says (their checksum) refuses the zip.
        let mut f = (&mut f).take(size + 1);
        if let (true, Some(dir)) = (site::is_binary(&path), files) {
            let mut w = crate::blobs::Writer::new(dir)?;
            std::io::copy(&mut f, &mut w).map_err(|e| refused(format!("“{path}”读不出来：{e}")))?;
            if w.size() != size {
                return Err(lied());
            }
            let written = w.finish()?;
            brought.push((at, Brought::Here(site::Stored::Blob(written.blob.clone()))));
            put.push(written);
            continue;
        }
        // Grown as it is read, never to what it says.
        let mut data = vec![];
        match f.read_to_end(&mut data) {
            Err(e) => return Err(refused(format!("“{path}”读不出来：{e}"))),
            Ok(n) if n as u64 != size => return Err(lied()),
            Ok(_) => {}
        }
        if site::is_binary(&path) {
            use base64::Engine;
            let b64 = base64::engine::general_purpose::STANDARD.encode(&data);
            match site::check_file_within(&at, &b64, limit) {
                Ok(()) => brought.push((at, Brought::Here(site::Stored::Text(b64)))),
                Err(e) => skip(&path, e),
            }
            continue;
        }
        let Ok(text) = String::from_utf8(data) else {
            skip(&path, "不是 UTF-8 文本".into());
            continue;
        };
        let (parse_as, scripts) = match path.ends_with(".html") {
            true => (INLINE, inline_scripts(&text)),
            false if is_script(&path) => (path.as_str(), vec![text.as_str()]),
            false => ("", vec![]),
        };
        inline += if parse_as == INLINE { scripts.len() } else { 0 };
        for js in scripts {
            calls += calls_in(parse_as, js);
            routes |= routes_itself(js);
        }
        home |= path == "index.html";
        if !path.ends_with(".html") {
            if let Err(e) = site::check_file_within(&at, &text, limit) {
                skip(&path, e);
                continue;
            }
        }
        match files {
            Some(dir) => {
                let mut w = crate::blobs::Writer::new(dir)?;
                w.write_all(text.as_bytes()).map_err(|e| format!("把“{path}”放到一边失败：{e}"))?;
                brought.push((at, Brought::Aside(w.finish()?)));
            }
            None => brought.push((at, Brought::Here(site::Stored::Text(text)))),
        }
    }
    // Under their names and on the disk before a row names any of them (`blobs::place`), all at once.
    if let Some(dir) = files {
        crate::blobs::place(dir, put)?;
    }
    // A project that changes the address by itself draws every address from its home page (`pages`).
    let routes_itself = routes && home;
    let files = brought;

    // Kept, and handed back on take-out, but not served: such files often hold passwords or keys.
    let inside = |p: &str| if end.is_empty() { p.to_string() } else { p.strip_prefix(&format!("{end}/")).unwrap_or(p).to_string() };
    let own: Vec<String> = files.iter().map(|(p, _)| inside(p)).collect();
    let paths: Vec<&str> = own.iter().map(String::as_str).collect();
    let (none_reach, cut) = unreached(&paths, &mut |i| match files[i].1.stored().as_deref() {
        // One that cannot be read back names nothing: what it would reach stays held back.
        Ok(site::Stored::Text(t)) if !site::is_binary(&files[i].0) => Some(t.clone()),
        _ => None,
    }, end, hosts, MAX_REACH_WORK);
    // What a Next.js build put in `static` is there for browsers: its runtime asks for chunks by names it puts
    // together, which no reading finds.
    let for_browsers = |p: &str| next.is_some() && inside(p).starts_with("_next/static/");
    let mut held_back: Vec<String> = none_reach.into_iter().map(|i| files[i].0.clone()).filter(|p| !for_browsers(p)).collect();
    held_back.sort();
    let unused: Vec<(String, &str)> = held_back
        .iter()
        .map(|p| {
            let why = if never_reached(p) {
                "密钥、服务器端的代码和项目自己的设置不对外，页面提到它也一样"
            } else if is_script(p) || matches!(ext(p), "json" | "md") {
                "没有页面用到它"
            } else {
                "浏览器一般不会来要这种文件，也没有页面提到它"
            };
            (inside(p), why)
        })
        .collect();

    let mut notes: Vec<String> = vec![];
    let has_build = next.is_some() || BUILT.contains(&root.trim_end_matches('/').rsplit('/').next().unwrap_or_default());
    let at_top = |name: &str| entries.iter().any(|(_, n, _)| n.strip_prefix(&top) == Some(name));
    if !has_build && ["next.config.js", "next.config.mjs", "next.config.ts", "next.config.cjs"].iter().any(|n| at_top(n)) {
        notes.push("这是 Next.js 项目的源码，里面没有构建结果：先在项目里运行 npm run build（next build），再把整个项目连同生成的 .next 文件夹一起打包上传（node_modules 不用带）。.next 里只取浏览器要的：预先做好的页面、_next/static 和 public，服务器端的代码不取。".into());
    } else if !has_build && at_top("package.json") {
        notes.push("项目里有 package.json，但没有找到构建结果（dist、build、out）。它如果要先构建才能在浏览器里跑，构建以后把结果再包进来。".into());
    }
    let (per_request, server_routes) = match &next {
        Some(_) => next_report(manifests.get(NEXT_MANIFESTS[0]).map(String::as_str), manifests.get(NEXT_MANIFESTS[1]).map(String::as_str), &taken),
        None => (vec![], vec![]),
    };
    if !per_request.is_empty() {
        notes.push(format!("这些页面原来是 Next 的服务器每次有人打开时现做的，构建里没有它们的 .html：{}。服务器的环境里设了 HC_NODE=<这个系统的名字> 时，这里运行项目自己的 Node 服务器（构建里的 .next/standalone，见 next.standalone）来做它们，发布以后才运行；没设、或者构建里没有它时，打开这些地址，应用自己管网址的由首页（index.html）回答，不然是 404。它们是 next.config 里 output: \"export\" 做不了的那些页面（地址里有 [参数] 又没有 generateStaticParams，或者用了 cookies、headers 这类每次请求才有的东西）。", per_request.join("、")));
    }
    // The build's own server, kept whole beside the back end: what runs those pages and the pages' server actions.
    let bundle_at = crate::node::bundle_path(end);
    let mut bundle: Option<site::Blob> = None;
    if next.is_some() {
        let action = "页面里的服务器动作（Server Actions：带 Next-Action 头的 POST）也只由它回答，它不运行时回答 405。";
        match (&server_js, disk) {
            (Some(server), Some(dir)) => {
                let entries: Vec<(usize, String)> = standalone.iter().map(|(i, r, _)| (*i, r.clone())).collect();
                let meta = crate::node::Meta { server: server.clone(), pages: per_request.clone() };
                match crate::node::pack(&mut zip, &entries, &meta, dir).and_then(|w| crate::blobs::place(dir, vec![w])) {
                    Ok(mut placed) => {
                        bundle = placed.pop();
                        notes.push(format!(
                            "项目自己的服务器（.next/standalone，{} 个文件，压缩后 {} MB）存成了后端的 {bundle_at}：跟着发布、撤回、备份和拿出去走，访客打不开它。服务器的环境里设了 HC_NODE=<这个系统的名字> 时，发布以后，第一次有人打开要它做的页面时，这里用 node 运行它（node 要装在服务器上，或者用 HC_NODE_BIN 指明）。它以 harness 自己的用户运行、没有沙箱，项目的代码在服务器上能做 harness 能做的一切：只放信得过的项目。它的环境里只有 PATH、NODE_ENV、HOSTNAME、PORT，和服务器上设的 HC_NODE_ENV_<系统名>__<变量名>（比如数据库的地址）。{action}预览里不运行它：这些页面在预览里只说发布以后才有。",
                            entries.len(),
                            bundle.as_ref().map_or(0, |b| b.size.div_ceil(1 << 20))
                        ));
                        if !env_files.is_empty() {
                            let names: Vec<&str> = env_files.iter().map(|(_, r, _)| r.as_str()).collect();
                            notes.push(format!("构建抄在服务器旁边的 {} 没有放进去：里面常有数据库的地址和密码，不放进网站的文件、也不随拿出去带走。它要用的变量，在服务器的环境里设成 HC_NODE_ENV_<系统名>__<变量名>。", names.join("、")));
                        }
                    }
                    Err(e) => notes.push(format!("项目自己的服务器（.next/standalone）没有存下来：{e}。{action}")),
                }
            }
            (Some(_), None) => notes.push(format!("构建里有项目自己的服务器（.next/standalone），没有存下来：{}{action}", crate::blobs::closed("它要和图片一样放在磁盘上"))),
            (None, _) if !per_request.is_empty() => notes.push(format!("构建里没有项目自己的服务器（.next/standalone）：要这里运行它来做每次现做的页面，在 next.config 里写 output: \"standalone\"，重新 npm run build（next build），再连同 .next 文件夹一起打包上传。{action}")),
            (None, _) => {}
        }
    }
    if !server_routes.is_empty() {
        notes.push(format!("原来由 Next 的服务器回答的地址有 {} 个（next.server_routes，已经写成 routes.json 的样子，[id] 成了 :id）：页面不改，在 _server/routes.json 里把它们一条条接住，每条写一个函数，回答的样子照前端读的字段；这些地址的原来的代码在没放进来的源码里（app/…/route.ts、pages/api/…），照着它的逻辑写。", server_routes.len()));
    }
    if !left.is_empty() {
        notes.push("没放进来的是源码或服务器端的代码：这里运行的是浏览器里的页面和 _fn 下的函数。原来由服务器做的事，用函数和集合在这里重新搭。".into());
    }
    if !unused.is_empty() {
        notes.push("unreached 里列的文件也原样存进来了，拿出去时会带上，但访客打不开：没有页面用到的脚本、数据和说明文件（比如 server.js、config.json、package.json），和浏览器一般不会来要、也没有页面提到的文件（比如 .sqlite、.yml、.zip），它们常有密码、密钥；密钥（比如 .key、.pem）和服务器端的代码（比如 .php、.py）页面提到了也不对外。哪个其实是页面要用的（脚本里拼出来的文件名这里看不出），确认里面没有不该公开的东西以后，用 set_site_settings 把它从 held_back 里去掉。".into());
    }
    if cut {
        notes.push("这个项目的页面和脚本互相用到的太多，找它们用到哪些文件时读到上限就停了：还没读到的文件也算没有页面用到（列在 unreached 里），访客打不开。哪个其实是页面要用的，确认以后用 set_site_settings 把它从 held_back 里去掉。".into());
    }
    if routes_itself && !base.is_empty() {
        notes.push("这个项目自己管网址：它里面找不到文件的地址都由它的首页（index.html）回答。".into());
    }
    let more = |n: usize| if n > MAX_LISTED { json!(n - MAX_LISTED) } else { Value::Null };
    let (left_more, skipped_more, unused_more) = (more(left.len()), more(skipped.len()), more(unused.len()));
    let left_out: Vec<Value> = left.into_iter().take(MAX_LISTED).map(|(path, n)| json!({ "path": path, "files": n })).collect();
    skipped.truncate(MAX_LISTED);
    let unused: Vec<Value> = unused.into_iter().take(MAX_LISTED).map(|(p, why)| json!({ "path": p, "public": false, "why": why })).collect();
    let mut report = json!({
        "end": end, "path": format!("{base}/"), "root": root, "files": files.len(),
        "found": { "calls": calls, "inline_scripts": inline, "routes_itself": routes_itself },
        "unreached": unused, "unreached_more": unused_more,
        "left_out": left_out, "left_out_more": left_more, "skipped": skipped, "skipped_more": skipped_more, "notes": notes,
    });
    if let Some(project) = &next {
        report["next"] = json!({ "build": format!("{project}.next/"), "per_request_pages": per_request, "server_routes": server_routes,
            "standalone": bundle.as_ref().map(|b| json!({ "file": bundle_at, "bytes": b.size, "server": server_js })) });
    }
    let mut files = files;
    if let Some(b) = bundle {
        files.push((bundle_at, Brought::Here(site::Stored::Blob(b))));
    }
    Ok(Wrapped { files, report, routes_itself, held_back })
}

/// How many entries a zip says it has, read from its end as `zip` reads it, before the archive is: the most that any
/// end record in its last 64 KiB says (`zip` tries each in turn), and, where a zip64 locator stands before one, its
/// zip64 record's count too, whatever the end record says. `None` when no end record is there (`zip` then says what
/// is wrong); `u64::MAX` when one of its fields is at its limit and its zip64 record is neither just before its
/// locator nor where the locator says, so that the count cannot be known without parsing.
fn declared_entries<R: Read + std::io::Seek>(r: &mut R) -> Option<u64> {
    use std::io::SeekFrom;
    let len = r.seek(SeekFrom::End(0)).ok()?;
    // The end record and its comment, and before it the zip64 locator (20 bytes) and record (56).
    let from = len.saturating_sub(22 + 4 + (1 << 16) + 20 + 56);
    r.seek(SeekFrom::Start(from)).ok()?;
    let mut tail = vec![];
    r.take(len - from).read_to_end(&mut tail).ok()?;
    let le = |b: &[u8], n: usize| b[..n].iter().rev().fold(0u64, |v, x| v << 8 | *x as u64);
    let mut most = None;
    for at in (0..tail.len().saturating_sub(21)).filter(|&i| tail[i..].starts_with(b"PK\x05\x06")) {
        let end = &tail[at..];
        let mut n = le(&end[8..], 2).max(le(&end[10..], 2));
        let limit = n == 0xFFFF || le(&end[12..], 4) == 0xFFFF_FFFF || le(&end[16..], 4) == 0xFFFF_FFFF;
        if at >= 20 && tail[at - 20..].starts_with(b"PK\x06\x07") {
            let loc = at - 20;
            let mut rec = [0u8; 56];
            let found = if loc >= 56 && tail[loc - 56..].starts_with(b"PK\x06\x06") {
                rec.copy_from_slice(&tail[loc - 56..loc]);
                true
            } else {
                r.seek(SeekFrom::Start(le(&tail[loc + 8..], 8))).is_ok() && r.read_exact(&mut rec).is_ok() && rec.starts_with(b"PK\x06\x06")
            };
            match found {
                true => n = n.max(le(&rec[24..], 8)).max(le(&rec[32..], 8)),
                false if limit => n = u64::MAX,
                false => {}
            }
        }
        most = most.max(Some(n));
    }
    let _ = r.seek(SeekFrom::Start(0));
    most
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
    let brought: HashSet<&str> = wrapped.files.iter().map(|(f, _)| f.as_str()).collect();
    let mut held: Vec<String> = now.as_array().into_iter().flatten().filter_map(Value::as_str).filter(|p| !brought.contains(p)).map(String::from).collect();
    held.extend(wrapped.held_back.iter().cloned());
    held.sort();
    let held = json!(held);
    if held != now && !(now.is_null() && held == json!([])) {
        save(site::HELD_BACK, &held)?;
    }
    // And each is held from its next release on, list or not, until an un-hold of it is published (`site::HOLDS`).
    // One of its files a hold keeps and this wrap no longer holds back waits to be un-held, as the list waits
    // without it; one it holds back again is no longer un-held in the drafts.
    site::hold(conn, &wrapped.held_back)?;
    let holds = site::holds(conn)?;
    let now = crate::changes::setting(conn, site::UN_HELD, true);
    let mut un = now.as_object().cloned().unwrap_or_default();
    for (f, _) in &wrapped.files {
        let Some(h) = holds.get(f) else { continue };
        if !wrapped.held_back.contains(f) {
            un.insert(f.clone(), h["id"].clone());
        } else if un.get(f) == Some(&h["id"]) {
            un.remove(f);
        }
    }
    let un = Value::Object(un);
    if un != now && !(now.is_null() && un == json!({})) {
        save(site::UN_HELD, &un)?;
    }
    // A project that brings no server of its own leaves none of the one before behind: it would answer for pages
    // and files that are no longer there.
    let bundle = crate::node::bundle_path(end);
    if !wrapped.files.iter().any(|(p, _)| *p == bundle) && site::exists(conn, Mode::Preview, &bundle) {
        crate::changes::mark_deleted_in(conn, actor, &crate::changes::Target::File(bundle), note)?;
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
    // `xhr.open("GET", ` and not `this.io.open(), `: the call is still open.
    before.ends_with(',') && tail.rfind(".open(").is_some_and(|at| !tail[at..].contains(')'))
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
    // A client's base (`axios.create({ baseURL: "/api" })`): the routes below it answer what it asks. So does a
    // template's last `${…}`, which may stand for several parts (`/api/${path}`), unless a route below takes that
    // part as one (`/api/games/:id/join`). One between fixed parts (`/api/games/:id/join`) is asked whole.
    let beneath = |path: &str| {
        let path = path.trim_end_matches('/');
        let (base, at) = match path.strip_suffix("/:id") {
            Some(base) if !base.contains("/:") => (base, Some(base.matches('/').count())),
            _ if !path.contains("/:") => (path, None),
            _ => return false,
        };
        let one = |r: &crate::appdata::Route| at.is_some_and(|i| r.path.trim_matches('/').split('/').nth(i).is_some_and(|s| s.starts_with(':')));
        let below: Vec<_> = routes.iter().filter(|r| r.path.starts_with(&format!("{base}/"))).collect();
        !below.is_empty() && !below.iter().any(|r| one(r))
    };
    let answers = |path: &str| {
        let rel = path.trim_start_matches('/');
        already_here(&format!("/{rel}"))
            || all.contains(rel)
            || candidates(rel).iter().any(|c| all.contains(c))
            || (wrapped.is_some() && candidates(rel).iter().any(|c| all.contains(&format!("{folder}{c}"))))
            || crate::func::file_of(conn, Mode::Preview, path).is_some()
            || ["GET", "POST", "PUT", "PATCH", "DELETE"].iter().any(|m| routed(path, m))
            || beneath(path)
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
                    script(&mut p, path, js, &strings, &folder, &answers, &mapped, &allowed, &all, &missing_fix);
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
            script(&mut p, path, &js, &strings, &folder, &answers, &mapped, &allowed, &all, &missing_fix);
        }
    }
    // What the files say of the back end, read as a whole (`front_end`): what is asked through a base or a helper
    // of the project's own, what a link points at, a socket, another server. Each is answered, or said here.
    let said = front_end(conn, end)?;
    let bases: Vec<&str> = said.bases.iter().filter_map(|b| b["address"].as_str()).collect();
    for a in said.asks.iter().filter(|a| a.by != "form") {
        let file = a.files.first().map_or("", String::as_str);
        let way = a.address.split('?').next().unwrap_or_default();
        let way = if way.starts_with('/') { way.to_string() } else { format!("/{folder}{}", way.trim_start_matches("./")) };
        // What it may mean: the address as written, and after each base when the code joins it to something
        // (but not to another server, where it is asked as written).
        let mut meant = vec![way.clone()];
        if a.host.is_none() && (a.joined || a.by == "client" || a.by == "helper") {
            meant.extend(bases.iter().filter(|b| !way.starts_with(**b)).map(|b| format!("{b}{way}")));
        }
        if a.by == "socketio-v2" {
            p.near("socket", file, &way, format!("页面用的是旧版 socket.io-client（2.x，Engine.IO 第 3 版）连 {way}：这里的 Socket.IO 只接 3.x、4.x 的客户端。"), "前端不改就接不住：告诉用户这个前端的实时连接用不了，其余的照常接。用户愿意升级前端里的 socket.io-client 到 4.x、重新构建以后再包进来的，再按 socketio 路由接。".into(), Some(&a.near));
            continue;
        }
        if a.by == "socketio" {
            if !socketio_route(&routes, &way) {
                p.near("socket", file, &way, format!("页面用 Socket.IO（socket.io-client）连 {way}（请求带 ?EIO=4），这里没有东西接。"), socketio_fix(&way), Some(&a.near));
            }
            continue;
        }
        if a.by == "socket" {
            if !meant.iter().any(|m| crate::appdata::find(&routes, "GET", m).is_some_and(|(r, _)| r.socket.is_some())) {
                p.near("socket", file, &way, format!("页面要开一条 WebSocket 连到 {way}，这里没有东西接。"), format!("页面不改，在 _server/routes.json 加一条 socket 路由：{{\"path\":\"{way}\",\"socket\":\"名字\",\"fn\":\"收到消息时运行的函数\"}}。函数里 req.method 是 \"MESSAGE\"，req.body 是收到的内容，返回值发回给发的人；signal(\"名字\", 数据) 发给所有连着的人。"), Some(&a.near));
            }
            continue;
        }
        // A piece that ends in `/` has something after it when it is asked.
        let answered = meant.iter().any(|m| {
            let asked = if m.ends_with('/') { format!("{m}x") } else { m.clone() };
            routed(&asked, &a.method) || answers(if m.len() > 1 { m.trim_end_matches('/') } else { m })
        });
        if answered {
            // What looked like it might be a page of the app's own, read alone, is a call that is answered.
            p.unsure.retain(|u| !(u["file"] == file && u["at"].as_str().is_some_and(|at| at == way.trim_end_matches('/') || at == way)));
            continue;
        }
        let at = match (&a.full, meant.len()) {
            (Some(full), _) => full.split('?').next().unwrap_or_default().to_string(),
            (None, n) if n > 1 => meant[1].clone(),
            _ => way.clone(),
        };
        let name = fn_name(&at, "api");
        // What may as well be a page of the app's own router (`Asked::maybe_page`) is not said to be missing.
        if !a.maybe_page {
            p.near("backend", file, at.trim_end_matches('/'), format!("页面要调用的后端地址没有东西接：{} {at}", a.method), format!("页面不改，在系统的后端接住它：_server/routes.json 加一条 {{\"method\":\"{}\",\"path\":\"{at}\",\"fn\":\"{name}\"}}（地址里变化的部分写成 :id），写 _server/_fn/{name}.js，回答的样子照 near 里前端读的字段，再写进 _server/interface.md。", a.method), Some(&a.near));
        } else {
            // Said once: what the script alone was read to say of it gives way to this, which knows the bases.
            p.seen.insert(("unsure".into(), file.into(), way.clone()));
            p.unsure.retain(|u| !(u["file"] == file && u["at"] == way.as_str()));
            p.unsure.push(json!({ "file": file, "at": way, "full": a.full.clone().unwrap_or_default(), "near": a.near, "what": "分不清：可能是要调用的后端地址，也可能是应用自己的页面地址（read_front_end 里 maybe_page 为 true 的就是这些）。看 near 里的代码：是后端地址的话，像 backend 那样补（有 full 时照 full 接）；是页面地址就不用管。" }));
        }
    }
    // Another server the front end was written for: the system answers in its place once it is told to
    // (`appdata::hosts`); the page itself may only ask this environment.
    let hosts = crate::appdata::hosts(conn, false);
    for o in &said.outside {
        let (origin, file) = (o["origin"].as_str().unwrap_or_default(), o["files"][0].as_str().unwrap_or_default());
        if !hosts.iter().any(|h| h == origin) {
            p.near(
                "outside_call",
                file,
                origin,
                format!("页面要连别的服务器 {origin}：这里的页面只能连本环境，这些请求会被浏览器拦下。"),
                format!("页面不改。{origin} 是这个前端原来的后端的话，让本系统替它回答：在 _server/server.json 的 hosts 里写上它（{{\"hosts\": [\"{origin}\"]}}），脚本发出去时这个地址就对到本系统，再照 near 里它请求的地址加路由。它是真要连的外面的服务（地图、支付、统计）的话，现在连不了：告诉用户，由函数用 services.call 去连。"),
                o["near"].as_str(),
            );
        }
    }
    // What it really asked for when someone ran it in the preview, and the drafts do not answer: no reading of its
    // code is needed to know these are asked. One the reading above has said already is not said twice.
    let seen = seen_of(sys, conn, end, false);
    for (s, _) in seen.iter().filter(|(_, answered)| !answered) {
        let said = |p: &Problems, kind: &str, at: &str| p.list.iter().any(|x| x["kind"] == kind && x["at"] == at);
        let page = if s.page.is_empty() { "预览里的页面".to_string() } else { format!("页面 {}", s.page) };
        match (outside(&s.example), s.by.as_str()) {
            (Some(origin), _) if !hosts.contains(&origin) => {
                if !said(&p, "outside_call", &origin) {
                    p.add("outside_call", &s.page, &origin, format!("预览里实际请求过：{page} 要连别的服务器 {origin}（{} {}），被浏览器拦下了。", s.method, s.example), format!("页面不改。{origin} 是这个前端原来的后端的话，在 _server/server.json 的 hosts 里写上它（{{\"hosts\": [\"{origin}\"]}}），再照它请求的地址加路由。是真要连的外面的服务的话，现在连不了：告诉用户，由函数用 services.call 去连。"));
                }
            }
            // A Socket.IO client's request (`/?EIO=4&transport=websocket`): one route takes all of them.
            (_, _) if s.example.contains("EIO=") => {
                let way = s.address.split('?').next().unwrap_or("/").to_string();
                if !said(&p, "socket", &way) && !socketio_route(&routes, &way) {
                    p.add("socket", &s.page, &way, format!("预览里实际请求过：{page} 用 Socket.IO 连 {way}（{} 次），没有东西接。", s.times), socketio_fix(&way));
                }
            }
            (origin, by) => {
                let path = origin.map_or(s.example.as_str(), |o| &s.example[o.len()..]);
                let kind = if by == "socket" { "socket" } else { "backend" };
                if said(&p, kind, path) || said(&p, kind, path.trim_end_matches('/')) {
                    continue;
                }
                let name = fn_name(&s.address, "api");
                let fix = match by {
                    "socket" => format!("页面不改，在 _server/routes.json 加一条 socket 路由：{{\"path\":\"{path}\",\"socket\":\"名字\",\"fn\":\"收到消息时运行的函数\"}}。"),
                    _ => format!("页面不改，在系统的后端接住它：_server/routes.json 加一条 {{\"method\":\"{}\",\"path\":\"{}\",\"fn\":\"{name}\"}}，写 _server/_fn/{name}.js，回答的样子照前端读的字段，再写进 _server/interface.md。", s.method, s.address),
                };
                p.add(kind, &s.page, path, format!("预览里实际请求过：{page} 发了 {} {path}（{} 次），没有东西接。", s.method, s.times), fix);
            }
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
    // Kept, but not served until an un-hold of it is published.
    let held = site::held_list(conn, Mode::Preview);
    let unreached: Vec<Value> = mine.iter().filter(|m| held.as_ref().is_none_or(|h| h.contains(m.as_str()))).take(MAX_LISTED).map(|h| json!({ "path": h, "public": false })).collect();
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
        // How many calls it was seen to make in the preview, and how many of them the drafts answer.
        "seen": seen.len(), "seen_answered": seen.iter().filter(|(_, answered)| *answered).count(),
        "not_checked": if seen.is_empty() {
            "这是不开浏览器的检查：脚本运行起来才出的错、登录以后才看得到的内容、脚本里拼出来的地址，它看不到。还没有人在后台预览里打开过这个端（seen 是 0）：请管理员在预览里把每个页面点一遍、能做的操作做一遍，页面实际发出的请求会记下来，再查一次，接不住的就会列出来。"
        } else {
            "脚本运行起来才出的错、登录以后才看得到的内容，这个检查看不到。页面发出的请求，只算到有人在预览里实际点到过的那些（seen）：没点到的页面和操作，它们的请求还没见过。"
        },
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
        let name = fn_name(&abs, "form");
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
fn script(p: &mut Problems, file: &str, js: &str, strings: &Strings, folder: &str, answers: &dyn Fn(&str) -> bool, mapped: &dyn Fn(&str) -> bool, allowed: &[String], all: &HashSet<String>, missing_fix: &dyn Fn() -> String) {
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
        // Another server: said once for the whole front end, below (`front_end`).
        if outside(text).is_some_and(|_| asked && !text.starts_with("//")) {
            continue;
        }
        let path = text.split(['?', '#']).next().unwrap_or_default();
        // A base other addresses are put after is nothing asked by itself (`front_end` reads what is put after it).
        if !plain(path) || before.ends_with("baseURL:") || before.ends_with("baseUrl:") {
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
                let name = fn_name(&abs, "api");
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
    /// How it asks: fetch, a client library or a helper of its own, a form, a link, a stream, a socket.
    by: String,
    /// The files that ask it.
    files: Vec<String>,
    /// The code around the first place it is asked, to read what it sends and what it reads of the answer.
    near: String,
    /// Whether the method is written plainly (`sure`) or guessed (`guess`).
    method_is: &'static str,
    /// The code puts something before this address (a base, a variable): what is asked for is the two together.
    joined: bool,
    /// The whole address, where the front end has one base to put before it (`bases`).
    #[serde(skip_serializing_if = "Option::is_none")]
    full: Option<String>,
    /// The other server it is asked of, when the code joins it to that server's address (`outside`).
    #[serde(skip_serializing_if = "Option::is_none")]
    host: Option<String>,
    /// What the code joins it to, by name (`API_BASE`), when it says.
    #[serde(skip)]
    after: Option<String>,
    /// It cannot be told from a page of the app's own router: a client is handed it bare (`router.get("/about")`
    /// reads the same), it is not under /api and the code joins it to nothing. The fit check lists these as
    /// `unsure`, not as addresses nothing answers; `full`, where there is one, is then a guess.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    maybe_page: bool,
}

/// The method a call names: from the call itself (`.post(`), or a `method:` written just after the address.
fn method_of(before: &str, after: &str) -> (String, &'static str) {
    let b = before.trim_end();
    for (m, w) in [("POST", ".post("), ("PUT", ".put("), ("PATCH", ".patch("), ("DELETE", ".delete("), ("GET", ".get("), ("HEAD", ".head("), ("POST", "sendBeacon(")] {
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

/// The method a helper of the project's own is given right before the address: `request("PATCH", "/notes/" + id)`.
fn method_before(before: &str) -> Option<&'static str> {
    let b = before.trim_end().strip_suffix(',')?.trim_end();
    let b = b.strip_suffix(['"', '\'', '`'])?;
    ["DELETE", "PATCH", "POST", "PUT", "GET", "HEAD"].into_iter().find(|m| b.len() > m.len() && b.is_char_boundary(b.len() - m.len()) && b[b.len() - m.len()..].eq_ignore_ascii_case(m) && b[..b.len() - m.len()].ends_with(['"', '\'', '`']))
}

/// The method written beside an address that is one key of an object (`{ path: "/articles", method: "POST" }`, as
/// generated clients write their calls): looked for a little before and after it.
fn method_beside(before: &str, after: &str) -> Option<String> {
    let tail = before.char_indices().rev().take(200).last().map_or(before, |(i, _)| &before[i..]);
    let head: String = after.chars().take(240).collect();
    [head.as_str(), tail].iter().find_map(|text| {
        let lower = text.to_ascii_lowercase();
        let rest: String = lower[lower.find("method")?..].chars().take(30).collect();
        ["delete", "patch", "post", "put", "get"].iter().find(|m| rest.contains(*m)).map(|m| m.to_ascii_uppercase())
    })
}

/// The name the code right before a string gives it: `const API_BASE =`, `apiHost:`.
fn named(before: &str) -> Option<&str> {
    let b = before.trim_end();
    let b = b.strip_suffix('=').filter(|r| !r.ends_with(['=', '!', '<', '>'])).or_else(|| b.strip_suffix(':'))?.trim_end();
    let from = b.char_indices().rev().take_while(|(_, c)| c.is_alphanumeric() || *c == '_' || *c == '$').last().map(|(i, _)| i)?;
    Some(&b[from..])
}

/// Whether a name says its string is where a server is (`API_BASE`, `apiHost`, `backendUrl`).
fn names_a_server(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    ["api", "base", "host", "server", "backend", "origin", "prefix"].iter().any(|w| n.contains(w))
}

/// Whether a name says its string is one address to ask (`loginUrl`, `uploadEndpoint`).
fn names_an_address(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    ["url", "uri", "endpoint"].iter().any(|w| n.ends_with(w))
}

/// The code before what a string is added to, when a `+` joins them: `fetch(API + "/notes")` gives `fetch(`.
fn before_joined(before: &str) -> Option<&str> {
    let b = before.trim_end().strip_suffix('+')?.trim_end();
    let cut = b.char_indices().rev().take_while(|(_, c)| c.is_alphanumeric() || "_$.".contains(*c)).last().map_or(b.len(), |(i, _)| i);
    (cut < b.len()).then(|| &b[..cut])
}

/// Whether the code right before a string is still among the arguments of the last `call` before it
/// (`"WebSocket("`): an address is often put together there from several pieces.
fn inside(before: &str, call: &str) -> bool {
    let from = before.char_indices().rev().take(300).last().map_or(0, |(i, _)| i);
    let tail = &before[from..];
    let Some(i) = tail.rfind(call) else { return false };
    let mut depth = 1;
    for c in tail[i + call.len()..].chars() {
        match c {
            '(' => depth += 1,
            ')' if depth == 1 => return false,
            ')' => depth -= 1,
            _ => {}
        }
    }
    true
}

/// How the code before a string asks a server for it; `None` when it does not.
fn asked_by(before: &str) -> Option<&'static str> {
    let b = before.trim_end();
    if b.ends_with("EventSource(") || inside(before, "EventSource(") {
        Some("stream")
    } else if b.ends_with("WebSocket(") || inside(before, "WebSocket(") {
        Some("socket")
    } else if b.ends_with("fetch(") {
        Some("fetch")
    } else if called(before) {
        Some("client")
    } else if method_before(before).is_some() {
        Some("helper")
    } else {
        None
    }
}

/// One call a script makes: its method, the address as written, how it is asked (`asked_by`), the code around it,
/// whether the method is written plainly (`sure`) or guessed, whether the code puts something before the address,
/// and the name of that something when the code names it.
type Call = (String, String, &'static str, String, &'static str, bool, Option<String>);

/// What one script says of the back end it was written for.
#[derive(Default)]
struct Reading {
    asks: Vec<Call>,
    /// Addresses it puts before others (`baseURL: "/api"`, `const API_BASE = "/api"`): each with the code around it
    /// and the name it is kept under.
    bases: Vec<(String, String, Option<String>)>,
    /// Addresses kept under a name that are not taken for a base by their look: too long (`const API =
    /// "/app/api/v2"`, listed among `asks` as a guess), or the environment's own (`"/api/v1/assistant"`). Each is a
    /// base after all where an address is joined to its name (`front_end`).
    long: Vec<(String, String, String)>,
    /// Other servers it asks, or keeps the address of to ask: (origin, the code around it, the name it is kept under).
    outside: Vec<(String, String, Option<String>)>,
    /// The version of Engine.IO the script's socket.io-client speaks, when it holds one (`engine_io`).
    engine_io: Option<u8>,
    /// The `path` options it gives a Socket.IO client, with the code around each (`socketio_paths`).
    socketio_paths: Vec<(String, String)>,
}

/// Whether a script holds socket.io-client (its Engine.IO part asks `?EIO=4&transport=…`), and which version of
/// Engine.IO it speaks: 4 for socket.io-client 3 and 4, 3 for 2.
fn engine_io(js: &str) -> Option<u8> {
    if !js.contains("transport") {
        return None;
    }
    js.match_indices("EIO").find_map(|(at, _)| {
        let rest = js[at + 3..].trim_start().strip_prefix(['=', ':'])?.trim_start();
        match rest.as_bytes().first() {
            Some(b'4') => Some(4),
            Some(b'3') => Some(3),
            _ => None,
        }
    })
}

/// The `path` a script gives a Socket.IO client among its options (`io(url, {path: "/", transports: [...]})`):
/// written beside another option only a Socket.IO client takes. Engine.IO's own default (`/engine.io`) is not one.
fn socketio_paths(js: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = vec![];
    for (at, _) in js.match_indices("path:") {
        let rest = js[at + 5..].trim_start();
        let Some(quote) = rest.chars().next().filter(|c| matches!(c, '"' | '\'' | '`')) else { continue };
        let Some(end) = rest[1..].find(quote) else { continue };
        let path = &rest[1..1 + end];
        let start = at.saturating_sub(200);
        let start = (0..=start).rev().find(|i| js.is_char_boundary(*i)).unwrap_or(0);
        let stop = (at + 300).min(js.len());
        let stop = (stop..=js.len()).find(|i| js.is_char_boundary(*i)).unwrap_or(js.len());
        let beside = &js[start..stop];
        let socket_option = ["transports:", "reconnectionAttempts:", "reconnectionDelay:", "autoConnect:"].iter().any(|k| beside.contains(k));
        if path.starts_with('/') && path != "/engine.io" && path.len() <= MAX_LITERAL && socket_option && !out.iter().any(|(p, _)| p == path) {
            out.push((path.to_string(), around(js, at, path.len() + 7).to_string()));
        }
    }
    out
}

/// The last part of a name the code reads something by: `API_BASE`, `this.baseURL` gives `baseURL`.
fn last_name(expr: &str) -> Option<String> {
    let name = expr.trim().trim_start_matches("${").trim_end_matches('}').trim().rsplit('.').next().unwrap_or_default();
    (!name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$')).then(|| name.to_string())
}

/// What a script asks of a back end. Read from its strings and the code right around each: what it fetches, what
/// it hands a client library or a helper of its own, the addresses it puts together from a base and a piece, what
/// it streams or opens a socket to, and the other servers it names.
fn read_script(path: &str, text: &str) -> Reading {
    let strings = literals(path, text);
    let mut r = Reading::default();
    // (where it starts, what it says, where the code before it ends, whether it follows a `${…}` of its template).
    let mut seen: Vec<(usize, &str, usize, bool)> = strings.all.iter().filter(|(at, _)| !strings.imports.contains(at)).map(|(at, lit)| (*at, *lit, at.saturating_sub(1), false)).collect();
    seen.extend(strings.pieces.iter().map(|(at, lit, start)| (*at, *lit, start.saturating_sub(1), true)));
    seen.sort_unstable_by_key(|s| s.0);
    for (at, lit, ctx, piece) in seen {
        if at == 0 || !text.is_char_boundary(ctx) {
            continue;
        }
        let before = &text[..ctx];
        let near = || around(text, at, lit.len()).to_string();
        let name = if piece { None } else { named(before) };
        if lit.starts_with("http://") || lit.starts_with("https://") {
            // Another server: one it asks, or whose address it keeps under a name that says so.
            let kept = name.is_some_and(|n| names_a_server(n) || names_an_address(n));
            if let Some(origin) = outside(lit).filter(|_| asked_by(before).is_some() || before_joined(before).and_then(asked_by).is_some() || kept) {
                r.outside.push((origin, near(), name.map(String::from)));
            }
            continue;
        }
        let address = lit.split('#').next().unwrap_or_default();
        let way = address.split('?').next().unwrap_or_default();
        let local = address.starts_with('/') || (!piece && (address.starts_with("./") || address.starts_with("../")));
        if !local || way.len() < 2 || address.starts_with("//") || already_here(address) || names_a_file(way) {
            // The environment's own API kept under a name (`const API = "/api/v1/assistant"`): never asked of the
            // system's back end, and what is joined to that name is asked under it.
            if let Some(name) = name.filter(|_| local && already_here(address) && !address.contains('?') && plain(way)) {
                r.long.push((way.trim_end_matches('/').to_string(), near(), name.to_string()));
            }
            continue;
        }
        let b = before.trim_end();
        let after = &text[(at + lit.len()).min(text.len())..];
        // What is asked: the whole address a template puts together, where it says one (`/api/games/:id/join`).
        let asked = strings.shapes.get(&at).map_or(address, |s| s.split('#').next().unwrap_or_default());
        // A base other addresses are put after, not something asked by itself.
        let segments = way.trim_matches('/').split('/').count();
        if b.ends_with("baseURL:") || b.ends_with("baseUrl:") || (name.is_some_and(names_a_server) && segments <= 2 && !address.contains('?') && plain(way)) {
            r.bases.push((way.trim_end_matches('/').to_string(), near(), name.map(String::from)));
            continue;
        }
        // Asked as it stands, or after something a `+` or a template puts before it.
        let (by, joined, from) = match (asked_by(before), before_joined(before)) {
            // `new EventSource(API + "/events")`: still among the call's arguments, and joined to its first one.
            (Some(by), Some(earlier)) if !piece && earlier.trim_end().ends_with('(') => (Some(by), true, earlier),
            (Some(by), _) => (Some(by), piece, before),
            (None, Some(earlier)) if !piece => (asked_by(earlier), true, earlier),
            _ => (None, false, before),
        };
        // What it is joined to, by name: the `${…}` its template opens with, or what stands before the `+`.
        let after_what = match (joined, piece) {
            (true, true) => last_name(&text[ctx + 1..at]),
            (true, false) => last_name(&before.trim_end().trim_end_matches('+')[from.len()..]),
            _ => None,
        };
        if let Some(by) = by {
            let (method, sure) = match (by, method_before(from)) {
                ("stream" | "socket", _) => ("GET".to_string(), "sure"),
                (_, Some(m)) => (m.to_string(), "sure"),
                _ => method_of(from, after),
            };
            r.asks.push((method, asked.to_string(), by, near(), sure, joined, after_what));
        } else if !piece && [" path:", " endpoint:", " uri:", "{path:", ",path:", "{endpoint:", ",endpoint:"].iter().any(|k| b.ends_with(k)) {
            // One key of an object that names its method beside it: a generated client's call.
            if let Some(method) = method_beside(before, after) {
                r.asks.push((method, asked.to_string(), "client", near(), "sure", true, None));
            }
        } else if name.is_some_and(|n| names_an_address(n) || names_a_server(n)) && plain(way) {
            r.asks.push(("GET".into(), asked.to_string(), "client", near(), "guess", false, None));
            if names_a_server(name.unwrap_or_default()) && !address.contains('?') {
                r.long.push((way.trim_end_matches('/').to_string(), near(), name.unwrap_or_default().to_string()));
            }
        }
    }
    r.engine_io = engine_io(text);
    r.socketio_paths = socketio_paths(text);
    r
}

/// Whether `_server/routes.json` has a Socket.IO route at `path` (`appdata`).
fn socketio_route(routes: &[crate::appdata::Route], path: &str) -> bool {
    routes.iter().any(|r| r.socketio.is_some() && r.path.trim_end_matches('/') == path.trim_end_matches('/'))
}

/// The name a function answering `path` is told to have: the last two words of the address that are not `api`, a
/// version, a number or a part that varies (`/api/v1/queue/cancel` gives `queue-cancel`, `/api/games/:id/join`
/// gives `games-join`), so two routes that end alike are not told to share one file; `or` where there is none.
fn fn_name(path: &str, or: &str) -> String {
    let words: Vec<&str> = path
        .split(['?', '#'])
        .next()
        .unwrap_or_default()
        .split('/')
        .filter(|w| !w.is_empty() && *w != "api" && !w.bytes().all(|b| b.is_ascii_digit()) && !w.strip_prefix('v').is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())))
        .filter(|w| w.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'))
        .collect();
    let name = words[words.len().saturating_sub(2)..].join("-");
    if name.is_empty() { or.to_string() } else { name }
}

/// How a Socket.IO client at `path` is answered without changing the page.
fn socketio_fix(path: &str) -> String {
    format!("页面不改，在 _server/routes.json 加一条 Socket.IO 路由：{{\"path\":\"{path}\",\"socketio\":\"名字\",\"fn\":\"收到事件时运行的函数\"}}（path 就是前端给 socket.io-client 的 path，没给就是 /socket.io/；同一个地址上普通的打开页面照旧）。函数里 req.event 是事件名，req.body 是第一个参数，req.args 是全部参数；socket.join(房间)、socket.leave(房间) 进出房间，socket.emit(事件, 数据) 只发给这个连接；有人连上、断开时 req.event 是 \"connect\"、\"disconnect\"；返回值是给客户端的回执（ack）。别的函数里 signal(房间, 数据, {{event: \"事件名\"}}) 发给房间里的每个连接，rooms.size(房间) 是房间里有几个连接。")
}

/// One thing a front end asked for while it ran in the admin's preview: what its code really did, whatever the
/// code reads like (`saw`).
#[derive(Clone, Debug)]
pub struct Seen {
    pub method: String,
    /// The address with what varies in it taken out (`/api/notes/:id`), or another server's with its origin.
    pub address: String,
    /// One address it was asked at, as it was asked (`/api/notes/12`): what a route is tried against.
    pub example: String,
    /// How it asked: fetch, client (XMLHttpRequest, a beacon), form, stream, socket.
    pub by: String,
    /// The page that asked, as a visitor would have its address.
    pub page: String,
    pub times: u32,
    at: std::time::SystemTime,
}

/// Most calls kept for one system, and how long one that is not asked again is kept.
const MAX_SEEN: usize = 400;
const SEEN_FOR: std::time::Duration = std::time::Duration::from_secs(7 * 24 * 3600);

/// An address with what varies in it taken out: a part that is a number, or a long run of letters and digits (an
/// id, a token), is `:id`. So one call made for many things is kept once.
fn shape_of(path: &str) -> String {
    let varies = |seg: &str| !seg.is_empty() && (seg.bytes().all(|b| b.is_ascii_digit()) || (seg.len() >= 16 && seg.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') && seg.bytes().any(|b| b.is_ascii_digit())));
    path.split('/').map(|seg| if varies(seg) { ":id" } else { seg }).collect::<Vec<_>>().join("/")
}

/// Keeps what the preview's script reports of the calls a page made (`preview.js`): a list of
/// `{ by, method, url, page }`, `url` a path of the site or another server's whole address. Only what could be a
/// call to a back end is kept: the environment's own addresses are not. At most fifty of one report, each checked,
/// since the page that sends it is the front end's own.
pub fn saw(sys: &crate::System, reported: &Value) {
    let now = std::time::SystemTime::now();
    let mut seen = sys.asked.lock().unwrap_or_else(|e| e.into_inner());
    seen.retain(|s| now.duration_since(s.at).is_ok_and(|age| age < SEEN_FOR));
    for item in reported.as_array().into_iter().flatten().take(50) {
        let text = |key: &str| item[key].as_str().map(str::trim).filter(|t| t.len() <= 500).unwrap_or_default().to_string();
        let (url, page) = (text("url"), text("page"));
        let by = match text("by").as_str() {
            "fetch" => "fetch",
            "form" => "form",
            "stream" => "stream",
            "socket" => "socket",
            _ => "client",
        };
        let method = match text("method").to_ascii_uppercase().as_str() {
            m @ ("POST" | "PUT" | "PATCH" | "DELETE" | "HEAD" | "OPTIONS") => m.to_string(),
            _ => "GET".to_string(),
        };
        let way = url.split(['?', '#']).next().unwrap_or_default();
        let (address, example) = match outside(&url) {
            Some(origin) if !url.starts_with("//") => {
                let rest = way.splitn(4, '/').nth(3).map(|r| format!("/{r}")).unwrap_or_else(|| "/".into());
                (format!("{origin}{}", shape_of(&rest)), format!("{origin}{rest}"))
            }
            None if way.starts_with('/') && !way.starts_with("//") && way.len() > 1 && !already_here(way) && !way.starts_with("/admin") => (shape_of(way), way.to_string()),
            _ => continue,
        };
        match seen.iter_mut().find(|s| s.method == method && s.address == address) {
            Some(s) => (s.times, s.at) = (s.times.saturating_add(1), now),
            None => {
                if seen.len() >= MAX_SEEN {
                    if let Some(oldest) = seen.iter().enumerate().min_by_key(|(_, s)| s.at).map(|(i, _)| i) {
                        seen.swap_remove(oldest);
                    }
                }
                seen.push(Seen { method, address, example, by: by.to_string(), page: page.split(['?', '#']).next().unwrap_or_default().to_string(), times: 1, at: now });
            }
        }
    }
}

/// Forgets what was seen of system `sys`'s front ends in the preview: when the front end has changed and what an
/// older one asked no longer counts.
pub fn forget_seen(sys: &crate::System) {
    sys.asked.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

/// What was seen of 端 `end` (every 端 when `end` is empty and the system has others; the site itself otherwise),
/// each with whether the drafts answer it now: (the call, answered). A call that a file of the project answers is
/// left out: it asked for a file, not for a back end.
fn seen_of(sys: &crate::System, conn: &Connection, end: &str, every: bool) -> Vec<(Seen, bool)> {
    let ends = crate::ends::load(conn, true);
    let routes = crate::appdata::routes(conn, false).ok().flatten().unwrap_or_default();
    let hosts = crate::appdata::hosts(conn, false);
    let seen = sys.asked.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut out = vec![];
    for s in seen {
        let from = crate::ends::of(&ends, s.page.trim_start_matches('/')).map_or("", |e| e.name.as_str());
        if !every && from != end {
            continue;
        }
        // Another server's: answered when the system says it answers for it, and a route takes the address.
        let (path, ours) = match outside(&s.example) {
            Some(origin) => (s.example[origin.len()..].to_string(), hosts.contains(&origin)),
            None => (s.example.clone(), true),
        };
        let rel = path.trim_start_matches('/');
        let file = ours && candidates(rel).iter().any(|c| site::exists(conn, Mode::Preview, c) || (!from.is_empty() && site::exists(conn, Mode::Preview, &format!("{from}/{c}"))));
        if file {
            continue;
        }
        let route = crate::appdata::find(&routes, &s.method, &path).map(|(r, _)| r);
        let answered = ours
            && match s.by.as_str() {
                "socket" => route.is_some_and(|r| r.socket.is_some()),
                _ => route.is_some() || crate::func::file_of(conn, Mode::Preview, &path).is_some(),
            };
        out.push((s, answered));
    }
    out.sort_by(|a, b| (a.1, &a.0.address, &a.0.method).cmp(&(b.1, &b.0.address, &b.0.method)));
    out
}

/// Everything the front end of an 端 (or of every 端 when `end` is empty) says of the back end it was written for.
struct FrontEnd {
    asks: Vec<Asked>,
    bases: Vec<Value>,
    outside: Vec<Value>,
}

/// What a front end names besides its asks, each with the code around it, the files it is in and the names the code
/// keeps it under: (what, near, files, names).
type Named = Vec<(String, String, Vec<String>, Vec<String>)>;
/// Takes one ask: (method, address, how, the file, the code around it, whether the method is sure, whether joined,
/// what it is joined to).
type Take<'a> = dyn FnMut(String, String, &str, &str, String, &'static str, bool, Option<String>) + 'a;

fn front_end(conn: &Connection, end: &str) -> Result<FrontEnd, String> {
    let paths: Vec<String> = conn
        .prepare("SELECT path FROM site_files WHERE draft_deleted = 0 AND coalesce(draft, published) IS NOT NULL ORDER BY path")
        .and_then(|mut s| s.query_map([], |r| r.get::<_, String>(0)).map(|rows| rows.flatten().collect()))
        .map_err(|e| format!("读取站点文件失败：{e}"))?;
    let folder = if end.is_empty() { String::new() } else { format!("{end}/") };
    let all: HashSet<&str> = paths.iter().map(String::as_str).collect();
    // A file of the project answers an address: as it is, or as the page it names, at the root or in the 端's folder.
    let is_file = |address: &str| {
        let rel = address.trim_start_matches('/');
        candidates(rel).iter().any(|c| all.contains(c.as_str()) || all.contains(format!("{folder}{c}").as_str()))
    };
    let mut asks: Vec<Asked> = vec![];
    let (mut bases, mut outside): (Named, Named) = (vec![], vec![]);
    let mut add = |method: String, address: String, by: &str, file: &str, near: String, method_is: &'static str, joined: bool, after: Option<String>| {
        match asks.iter_mut().find(|a| a.method == method && a.address == address) {
            Some(a) => {
                if !a.files.iter().any(|f| f == file) {
                    a.files.push(file.to_string());
                }
            }
            None => asks.push(Asked { method, address, by: by.to_string(), files: vec![file.to_string()], near, method_is, joined, full: None, host: None, after, maybe_page: false }),
        }
    };
    let keep = |list: &mut Named, what: String, near: String, file: &str, name: Option<String>| {
        let at = match list.iter().position(|x| x.0 == what) {
            Some(at) => at,
            None => {
                list.push((what, near, vec![], vec![]));
                list.len() - 1
            }
        };
        if !list[at].2.iter().any(|f| f == file) {
            list[at].2.push(file.to_string());
        }
        list[at].3.extend(name);
    };
    let mut long: Vec<(String, String, String, String)> = vec![];
    // Socket.IO: the Engine.IO version a script's client speaks, with its file; the paths it is given, with theirs.
    let mut engine: Option<(u8, String, String)> = None;
    let mut socketio: Vec<(String, String, String)> = vec![];
    let mut script = |js_path: &str, text: &str, file: &str, add: &mut Take| {
        let read = read_script(js_path, text);
        if let (Some(v), None) = (read.engine_io, &engine) {
            engine = Some((v, file.to_string(), around(text, text.find("EIO").unwrap_or(0), 3).to_string()));
        }
        socketio.extend(read.socketio_paths.into_iter().map(|(path, near)| (path, near, file.to_string())));
        long.extend(read.long.into_iter().map(|(way, near, name)| (way, near, name, file.to_string())));
        for (method, address, by, near, sure, joined, after) in read.asks {
            add(method, address, by, file, near, sure, joined, after);
        }
        for (base, near, name) in read.bases {
            keep(&mut bases, base, near, file, name);
        }
        for (origin, near, name) in read.outside {
            keep(&mut outside, origin, near, file, name);
        }
    };
    for path in paths.iter().filter(|p| p.starts_with(&folder) && !p.starts_with(crate::appdata::SERVER) && !crate::func::is_fn_path(p) && !site::is_binary(p)) {
        let Some(text) = crate::site::file(conn, Mode::Preview, path)? else { continue };
        if is_script(path) {
            script(path, &text, path, &mut add);
        } else if path.ends_with(".html") {
            // The scripts it writes into itself (a page wrapped as it came runs them).
            for js in inline_scripts(&text) {
                script(INLINE, js, path, &mut add);
            }
            for tag in tags(&text) {
                let a = attrs(&text, &tag);
                let attr = |name: &str| a.iter().find(|x| x.name.eq_ignore_ascii_case(name)).map(|x| x.value.trim().to_string());
                if tag.name == "form" {
                    let action = attr("action").unwrap_or_default();
                    let method = attr("method").unwrap_or_else(|| "GET".into()).to_ascii_uppercase();
                    // The fields it sends: the names of its inputs, up to the end of the form.
                    let lower = text.to_ascii_lowercase();
                    let close = lower[tag.start.min(lower.len())..].find("</form").map_or(lower.len(), |j| tag.start + j);
                    let near: String = text.get(tag.start..close).unwrap_or_default().chars().take(600).collect();
                    if action.starts_with('/') && !action.starts_with("//") && !already_here(&action) {
                        add(method, action, "form", path, near, "sure", false, None);
                    }
                    continue;
                }
                // What a tag points at that is no file of the project and no page: a download or a picture the
                // back end makes (`/api/export.csv`, `/files/report.pdf`).
                let pointed = match tag.name.as_str() {
                    "a" | "link" => attr("href"),
                    "img" | "source" | "iframe" | "video" | "audio" | "embed" => attr("src"),
                    _ => None,
                };
                let Some(address) = pointed.map(|p| p.split('#').next().unwrap_or_default().to_string()).filter(|p| p.starts_with('/') && !p.starts_with("//")) else { continue };
                let way = address.split('?').next().unwrap_or_default();
                let made = way.starts_with("/api/") || ["csv", "pdf", "zip", "json", "xml", "txt", "xlsx", "docx"].contains(&ext(way).to_ascii_lowercase().as_str());
                if made && !already_here(&address) && !is_file(way) {
                    let near: String = text.get(tag.start..).unwrap_or_default().chars().take(200).collect();
                    add("GET".into(), address, "link", path, near, "sure", false, None);
                }
            }
        }
    }
    // A socket.io-client asks `<path>?EIO=…&transport=…`, at the path it is given, else at `/socket.io/`; Engine.IO 3
    // (socket.io-client 2) is said apart (`socketio-v2`).
    if let Some((version, file, near)) = engine {
        let by = if version == 3 { "socketio-v2" } else { "socketio" };
        let paths = if socketio.is_empty() { vec![("/socket.io".to_string(), near, file)] } else { socketio };
        for (path, near, file) in paths {
            let path = if path.ends_with('/') { path } else { format!("{path}/") };
            add("GET".into(), path, by, &file, near, "sure", false, None);
        }
    }
    // A name a script keeps the folder of its own files under (`TURBOPACK_CHUNK_BASE_PATH = "/_next/"`) puts no
    // back end before an address.
    bases.retain(|(base, ..)| {
        let inside = format!("{}/", base.trim_matches('/'));
        !paths.iter().any(|p| p.starts_with(&inside) || p.starts_with(&format!("{folder}{inside}")))
    });
    // A long address kept under a name that addresses are joined to is their base, and not asked by itself.
    for (way, near, name, file) in long {
        if asks.iter().any(|a| a.joined && a.after.as_deref() == Some(name.as_str())) {
            asks.retain(|a| !(a.method_is == "guess" && !a.joined && a.address.trim_end_matches('/') == way));
            keep(&mut bases, way, near, &file, Some(name));
        }
    }
    // What an address is joined to says what is asked: the base of that name and the address, or the address at
    // the other server of that name. Where the code does not say and the front end has one base, that base.
    for a in asks.iter_mut().filter(|a| a.joined || a.by == "client" || a.by == "helper") {
        let kept_as = |list: &Named| a.after.as_ref().and_then(|n| list.iter().find(|x| x.3.contains(n))).map(|x| x.0.clone());
        if let Some(origin) = kept_as(&outside) {
            a.host = Some(origin);
        } else if let Some(base) = kept_as(&bases).or_else(|| match bases.as_slice() {
            [only] => Some(only.0.clone()),
            _ => None,
        }) {
            if !a.address.starts_with(base.as_str()) {
                a.full = Some(format!("{base}{}", a.address));
            }
        }
    }
    // What a client is handed bare may as well be a page of the app's own router: only an address under /api, or
    // one the code joins to a base or to another server, is known to be a call. Said once, here, for the reader
    // and the fit check alike.
    for a in asks.iter_mut().filter(|a| a.by == "client") {
        let way = a.address.split('?').next().unwrap_or_default();
        let way = if way.starts_with('/') { way.to_string() } else { format!("/{folder}{}", way.trim_start_matches("./")) };
        a.maybe_page = !(a.joined && (!bases.is_empty() || a.host.is_some()) || way.starts_with("/api/"));
    }
    let listed = |list: Named, key: &str| list.into_iter().map(|(what, near, files, _)| json!({ key: what, "files": files, "near": near })).collect();
    Ok(FrontEnd { asks, bases: listed(bases, "address"), outside: listed(outside, "origin") })
}

/// Everything the front end of a system (one 端, or every 端 when `end` is empty) asks of a back end. Read from its
/// drafted files: what its scripts fetch or post (straight, through a client, through a helper of their own),
/// what its forms send and its links point at, what it streams and what it opens a socket to; the bases it puts
/// before its addresses; the other servers it names. And seen (`seen`): what it really asked for while someone
/// ran it in the admin's preview, each with whether the drafts answer it now. For the AI to grow the back end at
/// exactly those addresses. Writes nothing.
pub fn read_front_end(sys: &crate::System, conn: &Connection, end: &str) -> Result<Value, String> {
    let found = front_end(conn, end)?;
    let n = found.asks.len();
    let seen: Vec<Value> = seen_of(sys, conn, end, end.is_empty())
        .into_iter()
        .map(|(s, answered)| json!({ "method": s.method, "address": s.address, "example": s.example, "by": s.by, "page": s.page, "times": s.times, "answered": answered }))
        .collect();
    Ok(json!({
        "asks": found.asks, "count": n, "bases": found.bases, "outside": found.outside, "seen": seen,
        "note": "这些是前端文件里写着要请求的地址（host 不是空的那些，是向 outside 里那台服务器请求的：在 hosts 里写上它以后，照 address 加路由）。后端照着它们在 _server/routes.json 里接住，回答的样子看 near 里前端读了哪些字段。method_is 是 guess 的，打开文件确认一下。joined 是 true 的地址前面还拼了别的东西（多半是 bases 里的前缀）：真正请求的是 前缀 + 地址，只有一个前缀时写在 full 里。joined 是 false 却有 full 的，是交给一个 client 或前端自己的 helper 的地址：它多半会被拼上那个前缀，full 是这样推出来的。maybe_page 是 true 的分不清是后端地址还是应用自己路由里的页面地址（check_end 把它们列在 unsure 里，不算缺）：看 near 里的代码定。outside 是前端里写着的别的服务器：要让本系统来回答它，在 _server/server.json 的 hosts 里写上它（{\"hosts\": [\"https://api.example.com\"]}），前端文件不用改。by 是 socket 的要一条 socket 路由。asks 是照着代码读出来的，不是运行出来的：地址全是运行时拼的、打包压缩过的代码，会有漏的。seen 是有人在后台预览里把这个前端真的跑起来时，它实际发出的请求（address 里变化的部分写成 :id，example 是其中一次的原样，answered 是草稿现在接不接得住）：这才是准的。seen 是空的，说明还没有人在预览里打开过它：请管理员在预览里把每个页面点一遍、把能做的操作做一遍，再来读一次。",
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A style of nothing but `url(` is read once: what it names is never longer than the style itself. The small
    /// one first, so that a reading that goes back to the start fails before the big one asks for gigabytes.
    #[test]
    fn a_style_of_url_openers_is_read_once() {
        for n in [1_000, 75_000] {
            let css = "url(".repeat(n);
            assert!(urls(&css).iter().map(String::len).sum::<usize>() <= css.len(), "{n} openers");
            let page = format!("<style>{css}</style>");
            let wanted = HashSet::from([css[4..].to_string()]);
            assert!(addresses("a.html", &page, &wanted, "", &Hosts::default()).0.iter().map(String::len).sum::<usize>() <= page.len(), "{n} openers in a page");
        }
        assert_eq!(urls("a { b: url( 'x.png' ) } /* url(y.png) */ c { d: URL(z.svg) } e { f: url(\"w x.png\") }"), ["x.png", "z.svg", "w"]);
    }

    /// `unreached` over texts in memory (a binary's text is not read): the paths left, and whether it was cut.
    fn reach(texts: &[(String, String)], end: &str, hosts: &Hosts, budget: usize) -> (HashSet<String>, bool) {
        let paths: Vec<&str> = texts.iter().map(|(p, _)| p.as_str()).collect();
        let (left, cut) = unreached(&paths, &mut |i| (!site::is_binary(&texts[i].0)).then(|| texts[i].1.clone()), end, hosts, budget);
        (left.into_iter().map(|i| texts[i].0.clone()).collect(), cut)
    }

    /// The files of `files` (path, text) no page reaches, sorted.
    fn held(files: &[(&str, &str)]) -> Vec<String> {
        let texts: Vec<(String, String)> = files.iter().map(|(p, t)| (p.to_string(), t.to_string())).collect();
        let mut out: Vec<String> = reach(&texts, "", &Hosts::default(), MAX_REACH_WORK).0.into_iter().collect();
        out.sort();
        out
    }

    #[test]
    fn a_page_s_index_js_is_the_one_beside_it_and_not_the_functions_code_nor_the_key_it_requires() {
        let files = [
            ("index.html", r#"<script src="index.js"></script>"#),
            ("functions/index.js", r#"const key = require("./serviceAccountKey.json");"#),
            ("functions/serviceAccountKey.json", r#"{"private_key": "x"}"#),
        ];
        assert_eq!(held(&files), ["functions/index.js", "functions/serviceAccountKey.json"]);
    }

    #[test]
    fn a_page_in_a_folder_reaches_up_with_dots() {
        assert_eq!(held(&[("docs/index.html", r#"<a href="../data.json">d</a>"#), ("data.json", "{}"), ("docs/data.json", "{}")]), ["docs/data.json"]);
    }

    #[test]
    fn an_address_from_the_root_is_read_from_the_root() {
        assert_eq!(held(&[("docs/index.html", r#"<script src="/app.js"></script>"#), ("app.js", ""), ("docs/app.js", "")]), ["docs/app.js"]);
    }

    #[test]
    fn an_address_on_another_host_reaches_nothing() {
        let page = r#"<script src="https://cdn.example.com/lib.js"></script><script src="//cdn.example.com/x.js"></script>"#;
        assert_eq!(held(&[("index.html", page), ("lib.js", ""), ("x.js", "")]), ["lib.js", "x.js"]);
    }

    #[test]
    fn a_string_in_a_reached_script_is_read_against_the_page_that_reached_it_and_the_script_itself() {
        let files = [
            ("app/index.html", r#"<script src="/js/main.js"></script>"#),
            ("js/main.js", r#"fetch("data.json"); import("./util.js");"#),
            ("app/data.json", "{}"),
            ("js/util.js", ""),
            ("data.json", "{}"),
        ];
        assert_eq!(held(&files), ["data.json"]);
    }

    #[test]
    fn the_review_s_firebase_project_holds_the_functions_code_and_its_key() {
        let files = [
            ("index.html", r#"<script src="index.js"></script><a href="https://github.com/me/proj/blob/main/README.md">code</a>"#),
            ("index.js", r#"console.log("hi")"#),
            ("functions/index.js", r#"const admin = require("firebase-admin"); admin.initializeApp({ credential: admin.credential.cert(require("./serviceAccountKey.json")) });"#),
            ("functions/serviceAccountKey.json", r#"{"type": "service_account", "private_key": "x"}"#),
            ("README.md", "# proj"),
        ];
        assert_eq!(held(&files), ["README.md", "functions/index.js", "functions/serviceAccountKey.json"]);
    }

    #[test]
    fn dots_above_the_project_s_root_reach_nothing_and_a_last_dot_is_a_folder() {
        assert_eq!(held(&[("index.html", r#"<a href="../x.json">x</a>"#), ("x.json", "{}")]), ["x.json"]);
        assert_eq!(held(&[("docs/a.html", r#"<base href="."><script src="app.js"></script>"#), ("docs/app.js", ""), ("app.js", "")]), ["app.js"]);
    }

    #[test]
    fn an_address_from_the_root_may_carry_the_surface_s_name() {
        let texts: Vec<(String, String)> = [("index.html", r#"<script src="/shop/app.js"></script><script src="/lib.js"></script>"#), ("app.js", ""), ("lib.js", ""), ("shop/app.js", "")]
            .iter()
            .map(|(p, t)| (p.to_string(), t.to_string()))
            .collect();
        let mut out: Vec<String> = reach(&texts, "shop", &Hosts::default(), MAX_REACH_WORK).0.into_iter().collect();
        out.sort();
        assert_eq!(out, ["shop/app.js"]);
    }

    /// `held` for a project wrapped into `end` of a system that answers on `mysite.com`, its `www.`, and
    /// `shop.mysite.com` for surface `shop`.
    fn held_at(end: &str, files: &[(&str, &str)]) -> Vec<String> {
        let hosts = Hosts { site: vec!["www.mysite.com".into(), "mysite.com".into()], end: if end.is_empty() { vec![] } else { vec![format!("{end}.mysite.com")] } };
        let texts: Vec<(String, String)> = files.iter().map(|(p, t)| (p.to_string(), t.to_string())).collect();
        let (out, cut) = reach(&texts, end, &hosts, MAX_REACH_WORK);
        assert!(!cut);
        let mut out: Vec<String> = out.into_iter().collect();
        out.sort();
        out
    }

    #[test]
    fn a_project_built_for_the_surface_s_folder_reaches_its_files_under_a_base_of_that_folder() {
        assert_eq!(held_at("shop", &[("index.html", r#"<base href="/shop/"><script src="app.js"></script>"#), ("app.js", ""), ("shop/app.js", "")]), ["shop/app.js"]);
    }

    #[test]
    fn an_absolute_address_on_the_site_s_own_host_reaches_its_file_and_another_host_s_does_not() {
        let page = r#"<script src="https://www.mysite.com/wp-content/x.js"></script><script src="//MySite.com:443/wp-includes/y.js"></script>
<script src="https://other.example/z.js"></script><a href="https://mysite.com.evil.example/n.json">n</a>"#;
        let files = [("index.html", page), ("wp-content/x.js", ""), ("wp-includes/y.js", ""), ("z.js", ""), ("n.json", "{}")];
        assert_eq!(held_at("", &files), ["n.json", "z.js"]);
        assert_eq!(held_at("", &[("index.html", r#"<base href="https://mysite.com/blog/"><script src="a.js"></script>"#), ("blog/a.js", ""), ("a.js", "")]), ["a.js"]);
    }

    #[test]
    fn in_a_surface_the_site_s_host_reaches_only_under_its_folder_and_its_own_host_from_its_root() {
        let page = r#"<script src="https://mysite.com/shop/app.js"></script><script src="https://mysite.com/lib.js"></script><script src="https://shop.mysite.com/s.js"></script>"#;
        assert_eq!(held_at("shop", &[("index.html", page), ("app.js", ""), ("lib.js", ""), ("s.js", "")]), ["lib.js"]);
    }

    #[test]
    fn finding_what_is_reached_stops_at_its_cost_and_says_so() {
        // 300 pages in 300 folders share one script naming 300 files: each folder is handed to each file.
        let mut files: Vec<(String, String)> = (0..300).map(|k| (format!("p{k}/index.html"), r#"<script src="/s.js"></script>"#.to_string())).collect();
        files.push(("s.js".into(), (0..300).map(|k| format!("fetch(\"/b{k}.js\");")).collect()));
        files.extend((0..300).map(|k| (format!("b{k}.js"), String::new())));
        let (open, cut) = reach(&files, "", &Hosts::default(), MAX_REACH_WORK);
        assert!(!cut && open.is_empty(), "within the limit everything is reached");
        let (held, cut) = reach(&files, "", &Hosts::default(), 500);
        assert!(cut && !held.is_empty(), "past the limit, what is left is held back and the wrap says so");
    }

    #[test]
    fn what_an_import_or_require_takes_is_read_against_the_script_s_folder_only() {
        let files = [
            ("index.html", r#"<script type="module" src="js/main.js"></script>"#),
            ("js/main.js", r#"import { API } from "./config.js"; export * from "./more.js"; const t = await import(`./lazy.js`);"#),
            ("js/config.js", r#"export const API = "/api";"#),
            ("js/more.js", ""),
            ("js/lazy.js", ""),
            ("config.js", r#"module.exports = { db: require("./secrets.json") };"#),
            ("secrets.json", r#"{"password": "x"}"#),
            ("more.js", ""),
            ("lazy.js", ""),
        ];
        assert_eq!(held(&files), ["config.js", "lazy.js", "more.js", "secrets.json"]);
    }

    #[test]
    fn a_page_under_a_base_reaches_from_that_base() {
        assert_eq!(held(&[("index.html", r#"<base href="/v2/"><script src="main.js"></script>"#), ("v2/main.js", ""), ("main.js", "")]), ["main.js"]);
        assert_eq!(held(&[("index.html", r#"<base href="https://cdn.example.com/"><script src="main.js"></script>"#), ("main.js", "")]), ["main.js"]);
    }

    #[test]
    fn a_kind_closed_mode_refuses_needs_a_page_and_no_address_opens_a_key() {
        let files = [
            ("index.html", r#"<a href="cert.pem">ours</a><script src="app.js"></script><style>.x { background: url(/bg.key) }</style><p>server.pem</p><img onclick="fetch('/click.key')"><img srcset="/s.pem 2x"><div style="background: url('st.key?v=1')"></div><link rel="stylesheet" href="a.css">"#),
            ("a.css", ".y { background: url(c.PEM) }"),
            ("app.js", r#"fetch("/data.db"); fetch("/server.key"); fetch("/SERVER.KEY"); fetch("/server%2Ekey"); import("./model.onnx"); const k = require("./id.pem");"#),
            ("site.webmanifest", r#"{"icons": [{"src": "/icon.p12"}]}"#),
            ("cert.pem", ""), ("bg.key", ""), ("server.pem", ""), ("click.key", ""), ("data.db", ""), ("server.key", ""), ("SERVER.KEY", ""), ("model.onnx", ""), ("id.pem", ""),
            ("icon.p12", ""), ("backup.tar", ""), ("Logo.PNG", ""), ("s.pem", ""), ("st.key", ""), ("c.PEM", ""),
        ];
        let all = ["Logo.PNG", "SERVER.KEY", "backup.tar", "bg.key", "c.PEM", "cert.pem", "click.key", "icon.p12", "id.pem", "s.pem", "server.key", "server.pem", "st.key"];
        assert_eq!(held(&files), all);
    }

    /// A server's code is held back however a page names it: a form posts to it, a link, a picture or a script asks
    /// for it.
    #[test]
    fn no_address_opens_a_server_s_code() {
        let files = [
            ("index.html", r#"<form action="contact.php" method="post"><input name="email"><button formaction="/cgi-bin/form.cgi">Send</button></form><a href="about.PHP">about</a><img src="captcha.php"><script src="app.js"></script>"#),
            ("app.js", r#"$.post("send.php", data); fetch("/api/run.py");"#),
            ("contact.php", ""), ("about.PHP", ""), ("captcha.php", ""), ("send.php", ""), ("api/run.py", ""), ("cgi-bin/form.cgi", ""), ("page.aspx", ""),
        ];
        assert_eq!(held(&files), ["about.PHP", "api/run.py", "captcha.php", "cgi-bin/form.cgi", "contact.php", "page.aspx", "send.php"]);
    }

    /// A key or a server's code is known by any of its extensions: a copy kept aside, a key saved as text, a store of
    /// keys or passwords; one with a page's kind reaches nothing. A server's code whose last extension is a kind a
    /// site serves is that kind: a mirrored page, a locale's script.
    #[test]
    fn a_key_or_a_server_s_code_is_known_by_any_of_its_extensions() {
        let files = [
            ("index.html", r#"<script src="app.js"></script><script src="datepicker.pl.min.js"></script><a href="AuthKey_1A2B.p8">x</a><a href="about.php.html">about</a><a href="wp-config.php.bak">old</a>"#),
            ("app.js", r#"fetch("/server.key.bak"); fetch("/backup.kdbx"); fetch("/signing.jwk");"#),
            ("about.php.html", r#"<img src="/through.db">"#), ("through.db", ""), ("datepicker.pl.min.js", ""), ("notes.txt", "x"),
            ("id.pem.txt", "-----BEGIN"), ("server.key.bak", ""), ("AuthKey_1A2B.p8", ""), ("backup.kdbx", ""), ("signing.jwk", ""), ("wp-config.php.bak", ""),
            ("id.key.svg", r#"<svg><image href="/under.db"/></svg>"#), ("under.db", ""),
        ];
        let all = ["AuthKey_1A2B.p8", "backup.kdbx", "id.key.svg", "id.pem.txt", "server.key.bak", "signing.jwk", "under.db", "wp-config.php.bak"];
        assert_eq!(held(&files), all);
    }

    /// A server's code of a kind that means nothing else is known by any extension, a page's or a style's as the last
    /// one aside (what a mirror makes of them); a short kind, which may be a language's or a country's code, only as
    /// the last one, so a page's link reaches a brochure in Polish or Czech subtitles.
    #[test]
    fn a_server_s_code_is_known_by_any_extension_only_where_its_kind_means_nothing_else() {
        let files = [
            ("index.html", r#"<a href="brochure.pl.pdf">PDF</a><video><track src="film.cs.vtt"></video><a href="about.php.html">about</a><link rel="stylesheet" href="style.php.css"><script src="app.js"></script>"#),
            ("app.js", r#"$.post("/send.py", {}); fetch("/config.php.txt");"#),
            ("brochure.pl.pdf", ""), ("film.cs.vtt", ""), ("about.php.html", ""), ("style.php.css", ""), ("send.py", ""),
            ("config.php.txt", "<?php $pw = 'x';"), ("wp-config.php.bak", ""), ("db.php.js", ""), ("shell.php.jpg", ""),
        ];
        assert_eq!(held(&files), ["config.php.txt", "db.php.js", "send.py", "shell.php.jpg", "wp-config.php.bak"]);
    }

    /// Text the tag reader takes for an attribute, where a browser reads text or a comment, opens no key.
    #[test]
    fn a_key_named_where_the_tag_reader_misreads_a_page_stays_held_back() {
        for page in ["<p title=it's>see href=server.key isn't</p>", r#"<p>{{ a</p><!-- }} old: <a href="server.key">x</a> -->"#] {
            assert_eq!(held(&[("index.html", page), ("server.key", "")]), ["server.key"], "{page}");
        }
    }

    #[test]
    fn an_address_longer_than_any_path_reaches_nothing_and_is_not_kept() {
        // A string of megabytes whose last name is a file's, in a script that 2,000 pages in folders of their own reach.
        let long = format!(r#"const a = "/{}/b.js";"#, "x".repeat(4 << 20));
        let wanted = HashSet::from(["b.js".to_string()]);
        assert!(addresses("app.js", &long, &wanted, "", &Hosts::default()).0.is_empty());
        let mut files: Vec<(String, String)> = (0..2000).map(|n| (format!("p{n}/index.html"), r#"<script src="/app.js"></script>"#.to_string())).collect();
        files.extend([("app.js".to_string(), long), ("b.js".to_string(), String::new())]);
        let (out, cut) = reach(&files, "", &Hosts::default(), MAX_REACH_WORK);
        assert_eq!((out, cut), (HashSet::from(["b.js".to_string()]), false));
        // One as long as a path may be, escaped, still reaches.
        let v = "v".repeat(site::MAX_PATH - 10);
        let page = format!(r#"<script src="/{}/b.js"></script>"#, v.replace('v', "%76"));
        assert_eq!(held(&[("index.html", &page), (&format!("{v}/b.js"), ""), ("b.js", "")]), ["b.js"]);
    }

    #[test]
    fn an_address_is_kept_up_to_its_first_query_or_fragment_mark() {
        let wanted = HashSet::from(["b.js".to_string()]);
        for mark in ['?', '#'] {
            let long = format!(r#"const a = "/b.js{mark}{}";"#, "x".repeat(4 << 20));
            assert_eq!(addresses("app.js", &long, &wanted, "", &Hosts::default()).0, [format!("/b.js{mark}")], "a tail of 4 MB after {mark}");
        }
        // The review's shape: 2,000 pages in folders of their own reach a script naming `b.js` with that tail.
        let mut files: Vec<(String, String)> = (0..2000).map(|n| (format!("p{n}/index.html"), r#"<script src="/app.js"></script>"#.to_string())).collect();
        files.extend([("app.js".to_string(), format!(r#"const a = "/b.js?{}";"#, "x".repeat(4 << 20))), ("b.js".to_string(), String::new())]);
        assert_eq!(reach(&files, "", &Hosts::default(), MAX_REACH_WORK), (HashSet::new(), false));
        // A long query still reaches its file, as it did.
        assert_eq!(held(&[("index.html", &format!(r#"<script src="/b.js?{}"></script>"#, "q".repeat(4000))), ("b.js", "")]), Vec::<String>::new());
    }

    #[test]
    fn a_base_longer_than_any_path_is_no_base_and_its_page_reaches_nothing() {
        // The review's page: a base of 2.5 MB and 2,000 scripts under it would copy that folder twice per script.
        let page = format!(r#"<base href="/{}/">{}"#, "a".repeat(2_500_000), (0..2000).map(|n| format!(r#"<script src="/b{n}.js"></script>"#)).collect::<String>());
        let wanted: HashSet<String> = (0..2000).map(|n| format!("b{n}.js")).collect();
        assert!(addresses("index.html", &page, &wanted, "", &Hosts::default()).2.is_empty());
        let mut files = vec![("index.html".to_string(), page)];
        files.extend((0..2000).map(|n| (format!("b{n}.js"), String::new())));
        let (out, cut) = reach(&files, "", &Hosts::default(), MAX_REACH_WORK);
        assert_eq!((out.len(), cut), (2000, false));
        // A base as long as a path may be is still one.
        let v = "v".repeat(site::MAX_PATH - 1);
        let page = format!(r#"<base href="/{v}/"><script src="main.js"></script>"#);
        assert_eq!(held(&[("index.html", &page), (&format!("{v}/main.js"), ""), ("main.js", "")]), ["main.js"]);
    }
}
