//! Server functions: the back end the harness writes. A site file under a `_fn/` folder (`_fn/add.js`,
//! `teacher/_fn/grade.js`) is a script the server runs when its address (`/_fn/add`, `/teacher/_fn/grade`) is
//! asked for. Being a site file it is a draft until published, shows up in the publish review and can be restored
//! like any other.
//!
//! ```js
//! import { price } from "./_lib.js";       // another file under a `_fn` folder, never anything else
//! export default function (req) {          // req: method, path, query, body, member, headers, cookies, files, raw, ip, timer
//!   const id = db.create("orders", { item: req.body.item, code: crypto.random(8) });
//!   members.set(req.member.id, { buyer: true });   // an attribute rules, doors and pages read
//!   members.create({ email, password, name });     // an account handed out (a staff screen); also setPassword, setStatus
//!   signal("orders", { id });              // to the system's streams (`appdata`), once the run is kept
//!   socket.join(req.body.room);            // on a Socket.IO connection (`web::socketio`): rooms, emit; rooms.size
//!   return { id };                          // or reply(403, { error: "…" }), reply(200, text, { headers })
//! }
//! ```
//!
//! What keeps it in its box:
//! - The script runs in QuickJS on a thread of its own and has no file, network, process or timer. The only thing
//!   it can do to the outside is ask this thread, by message: to read or write records, to send a notification,
//!   or for one of the few `crypto` helpers. What it imports is read here before the run and handed over; the
//!   engine has no loader.
//! - Time, memory and stack are capped, and so is the number of data calls. The time counts the SQL the data
//!   calls run, and starts once the run has the writer.
//! - One run is one transaction: an exception, a cut-off, or an answer of 400 and up, and nothing it wrote is kept.
//! - Every record it writes passes the same checks as any other write and goes into history under `fn:<file>`.
//!
//! A function is trusted code: a builder (or the model) wrote it and a person published it. So it reads and writes
//! any collection, whatever the collection's own access rules say: it is where rules too involved for an
//! expression are written. A surface only members may enter covers its functions too.

use crate::schema::{fill_defaults, normalize, project, CollectionDef};
use crate::site::Mode;
use crate::{access, changes, query};
use crate::db::{params, Connection, OptionalExtension};
use crate::heap::{Arena, Heap};
use rquickjs::{Context, Ctx, Function, Module, Persistent, Promise, Runtime, WriteOptions};
use std::cell::UnsafeCell;
use std::rc::Rc;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS fn_log(id INTEGER PRIMARY KEY, at TEXT NOT NULL DEFAULT (datetime('now')), path TEXT NOT NULL,
  method TEXT NOT NULL, status INTEGER NOT NULL, ms INTEGER NOT NULL, error TEXT, logs TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS own_commits(id TEXT PRIMARY KEY, at TEXT NOT NULL DEFAULT (datetime('now')));
CREATE TABLE IF NOT EXISTS runs_to_check(id TEXT PRIMARY KEY, at TEXT NOT NULL DEFAULT (datetime('now')), method TEXT NOT NULL,
  path TEXT NOT NULL, ticket TEXT, state TEXT NOT NULL);
";

/// The folder functions live in, at the site's root or inside any folder.
pub const DIR: &str = "_fn";
/// One run may take this long, the data calls it makes included.
pub const TIME: Duration = Duration::from_millis(500);
pub(crate) const MEMORY: usize = 32 * 1024 * 1024;
pub(crate) const STACK: usize = 512 * 1024;
/// Data calls one run may make.
pub const MAX_CALLS: u32 = 200;
/// How many messages one run may send to the builder's Notifications destinations.
pub(crate) const MAX_NOTIFY: u32 = 5;
/// How many requests one run may send to the services a builder registered (Outside services).
pub(crate) const MAX_SERVICE_CALLS: u32 = 5;
/// The body a member's assistant may send a function (`assistant`): what a model writes is small.
pub const MAX_BODY: usize = 64 * 1024;
/// The request body a function takes unless its system says otherwise (`appdata::max_body`), and the most a system
/// may say. A body is held in memory while its run goes, so the ceiling is the server's, not the back end's.
pub const BODY: usize = 20 * 1024 * 1024;
pub const MAX_SET_BODY: usize = 512 * 1024 * 1024;
/// The most of an uploaded file `files.text` reads as text.
pub(crate) const MAX_FILE_TEXT: usize = 4 * 1024 * 1024;
pub(crate) const MAX_REPLY: usize = 16 * 1024 * 1024;
pub(crate) const MAX_LOG_LINES: usize = 50;
/// Runs kept in the log.
pub(crate) const LOG_ROWS: i64 = 500;

/// What the visitor sees when a function fails: the script's own words are for the log.
pub const FAILED: &str = "这个功能出错了，请稍后再试。";
/// What a visitor is told when what the run wrote may have been kept or not (`appdata::NotKept::Unknown`).
pub const UNSURE: &str = "这次提交有没有存下来，现在还不确定：请先看一下结果，不要马上再提交一次。";

/// What one function may import, all told: this many files and this much source.
pub(crate) const MAX_MODULES: usize = 30;
pub(crate) const MAX_MODULE_BYTES: usize = 1024 * 1024;

/// How far above an address a function is looked for.
pub(crate) const MAX_DEPTH: usize = 8;

/// Whether a site path (no leading slash) is inside a functions folder.
pub fn is_fn_path(rel: &str) -> bool {
    rel.split('/').any(|seg| seg == DIR)
}

/// Whether a file in a functions folder is a module: its own name, or a folder between `_fn` and it, starts with
/// `_` (`_fn/_lib.js`, `shop/_fn/_shared/money.js`). A module has no address; other function files import it.
pub fn is_module(rel: &str) -> bool {
    rel.split('/').skip_while(|seg| *seg != DIR).skip(1).any(|seg| seg.starts_with('_') && seg != DIR)
}

/// The script behind an address: `/teacher/_fn/grade` is `teacher/_fn/grade.js` (or `.ts`). `None` when the
/// address names no function, names a module, or names a file (`…/grade.js`): the source is never an address.
pub fn file_of(conn: &Connection, mode: Mode, path: &str) -> Option<(String, String)> {
    find(conn, mode, path, false)
}

/// The files that could answer the address `rel`, each without its extension: the one at the address, then the
/// nearest above it. `_fn/api.js` answers `/_fn/api/todos/12` too, and reads the rest from `req.path`: a back end
/// with addresses of its own shape moves in without renaming them.
fn stems(rel: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(rel), |at| at.rsplit_once('/').map(|(up, _)| up)).take(MAX_DEPTH).take_while(|at| at.rsplit('/').next() != Some(DIR))
}

/// `file_of`; with `private`, a module is found too: what the environment calls by itself need not have an address.
pub fn find(conn: &Connection, mode: Mode, path: &str, private: bool) -> Option<(String, String)> {
    let rel = path.trim_matches('/');
    if !is_fn_path(rel) || rel.rsplit('/').next().is_none_or(|last| last.contains('.') || last == DIR) {
        return None;
    }
    stems(rel).filter(|at| private || !is_module(at)).find_map(|at| {
        ["js", "mjs", "ts"].iter().find_map(|ext| {
            let name = format!("{at}.{ext}");
            crate::site::check_path(&name).ok()?;
            crate::site::file(conn, mode, &name).ok().flatten().map(|src| (name, src))
        })
    })
}

/// A script as the engine takes it: TypeScript is turned into JavaScript the way the site's own scripts are.
fn ready(name: &str, source: &str) -> Result<String, String> {
    if name.ends_with(".ts") { crate::site::transpile(name, source) } else { Ok(source.to_string()) }
}

/// What a script imports from, as written: `import … from "…"` and `export … from "…"`. (An `import("…")` worked
/// out while the script runs is not among them: `imports_late`.)
fn imports(name: &str, js: &str) -> Vec<String> {
    use oxc::ast::ast::Statement;
    // Most functions import nothing: those are not read a second time to find that out.
    if !js.contains("import") && !js.contains("from") {
        return vec![];
    }
    let Some(kind) = crate::site::source_type(name) else { return vec![] };
    let allocator = oxc::allocator::Allocator::default();
    let parsed = oxc::parser::Parser::new(&allocator, js, kind).parse();
    let from = |s: &Statement| {
        let source = match s {
            Statement::ImportDeclaration(d) => &d.source,
            Statement::ExportAllDeclaration(d) => &d.source,
            Statement::ExportFromDeclaration(d) => &d.source,
            _ => return None,
        };
        Some(source.value.display().to_string())
    };
    parsed.program.body.iter().filter_map(from).collect()
}

/// Whether a script imports while it runs (`import("…")`). The engine is handed what the `import … from` lines
/// name and has no loader, so such an import never finds its file.
fn imports_late(name: &str, js: &str) -> bool {
    use oxc::ast_visit::Visit;
    struct Seen(bool);
    impl<'a> Visit<'a> for Seen {
        fn visit_import_expression(&mut self, _: &oxc::ast::ast::ImportExpression<'a>) {
            self.0 = true;
        }
    }
    let Some(kind) = crate::site::source_type(name).filter(|_| js.contains("import")) else { return false };
    let allocator = oxc::allocator::Allocator::default();
    let mut seen = Seen(false);
    seen.visit_program(&oxc::parser::Parser::new(&allocator, js, kind).parse().program);
    seen.0
}

/// A function file made ready to run: the script as the engine takes it, what it imports, and the engine's own
/// compiled form of it (`declare`), made by the first run that loads it.
#[derive(Clone)]
struct Prepared {
    js: Arc<str>,
    imports: Arc<[String]>,
    code: Arc<std::sync::OnceLock<Vec<u8>>>,
}

impl Prepared {
    /// A script that is not kept (`compute`, a declaration's asker): compiled each time it runs.
    fn once(js: String) -> Prepared {
        Prepared { js: js.into(), imports: Arc::default(), code: Arc::default() }
    }
}

/// The most source kept made ready, all files together. What the engine compiles of it is about as large again.
const MAX_PREPARED_BYTES: usize = 16 * 1024 * 1024;

/// `ready` and `imports` of a function file, worked out once for each content it has had: a function called again
/// and again is not turned into JavaScript and read for its imports on every call. Kept under the file's name and
/// its very content, and the content is read from the database for every run as before: what is published next is
/// other content, so nothing kept can stand in for it.
// ponytail: emptied whole once it holds `MAX_PREPARED_BYTES`; an LRU if a site ever has more function source than that.
fn prepared(name: &str, source: &str) -> Result<Prepared, String> {
    use sha2::{Digest, Sha256};
    /// By the hash of name and content, and the bytes of script held in all.
    type Kept = (std::collections::HashMap<[u8; 32], Prepared>, usize);
    static KEPT: std::sync::LazyLock<std::sync::Mutex<Kept>> = std::sync::LazyLock::new(Default::default);
    let key: [u8; 32] = Sha256::new().chain_update(name).chain_update([0]).chain_update(source).finalize().into();
    if let Some(hit) = KEPT.lock().unwrap_or_else(|e| e.into_inner()).0.get(&key) {
        return Ok(hit.clone());
    }
    let js = ready(name, source)?;
    let made = Prepared { imports: imports(name, &js).into(), js: js.into(), code: Arc::default() };
    let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    if kept.1 + made.js.len() > MAX_PREPARED_BYTES {
        *kept = Default::default();
    }
    if kept.0.insert(key, made.clone()).is_none() {
        kept.1 += made.js.len();
    }
    Ok(made)
}

/// The site file an import names, read against the file that imports it; or why it may not be imported. Only a
/// leading `./` and `../` are worked out, exactly as the engine does when it looks the name up: the two must agree.
fn resolve(from: &str, spec: &str) -> Result<String, String> {
    let refuse = || format!("函数文件“{from}”不能引入“{spec}”：只能引入 _fn 文件夹里的函数文件（.js、.mjs、.ts），用相对路径并写出扩展名，比如 \"./_lib.js\" 或 \"../_shared/money.js\"。");
    if !spec.starts_with("./") && !spec.starts_with("../") {
        return Err(refuse());
    }
    let mut dir: Vec<&str> = from.split('/').collect();
    dir.pop();
    let mut rest = spec;
    loop {
        if let Some(r) = rest.strip_prefix("./") {
            rest = r;
        } else if let Some(r) = rest.strip_prefix("../") {
            dir.pop().ok_or_else(refuse)?;
            rest = r;
        } else {
            break;
        }
    }
    dir.push(rest);
    let to = dir.join("/");
    let script = to.rsplit_once('.').is_some_and(|(_, ext)| matches!(ext, "js" | "mjs" | "ts"));
    if script && is_fn_path(&to) && crate::site::check_path(&to).is_ok() { Ok(to) } else { Err(refuse()) }
}

struct Gather<'a> {
    conn: &'a Connection,
    mode: Mode,
    /// The function, then the chain of imports that led to the file being read.
    trail: Vec<String>,
    out: Vec<(String, Prepared)>,
    bytes: usize,
    /// A file (its path and content) as it is about to be written: read in place of the stored one.
    new: Option<(&'a str, &'a str)>,
}

impl Gather<'_> {
    /// Reads what the file at the end of the trail imports (`imports`, as written in it), and what those import.
    fn walk(&mut self, imports: &[String]) -> Result<(), String> {
        let from = self.trail.last().cloned().unwrap_or_default();
        for spec in imports {
            let to = resolve(&from, spec)?;
            if self.out.iter().any(|(name, _)| *name == to) {
                continue;
            }
            // The engine takes a module only after everything it imports, so a ring can never be loaded.
            if self.trail.contains(&to) {
                return Err(format!("函数文件“{from}”引入“{spec}”绕成了一圈（{} → {to}）：把两边都要用的部分放到另一个文件里。", self.trail.join(" → ")));
            }
            let source = match self.new {
                Some((path, content)) if path == to => content.to_string(),
                _ => crate::site::file(self.conn, self.mode, &to)?.ok_or_else(|| match self.mode {
                    Mode::Preview => format!("函数文件“{from}”引入了“{spec}”，但草稿里没有 {to} 这个文件：先用 write_site_file 写出它。"),
                    Mode::Live => format!("函数文件“{from}”引入了“{spec}”，但 {to} 还没有发布：把它一起发布。"),
                })?,
            };
            let made = prepared(&to, &source)?;
            self.bytes += made.js.len();
            if self.trail.len() + self.out.len() > MAX_MODULES || self.bytes > MAX_MODULE_BYTES {
                return Err(format!("函数文件“{}”引入的文件太多：一次运行最多引入 {MAX_MODULES} 个文件、共 {} MB 源码。", self.trail[0], MAX_MODULE_BYTES >> 20));
            }
            self.trail.push(to.clone());
            self.walk(&made.imports)?;
            self.trail.pop();
            self.out.push((to, made));
        }
        Ok(())
    }
}

/// Everything the function file `name` (as the engine takes it: `js`) imports, directly or through what it
/// imports, each file before whatever imports it. Read here, before the run, because the script's thread has no
/// way to the database: `mode` says whether from the drafts or from what is published.
pub fn modules(conn: &Connection, mode: Mode, name: &str, js: &str) -> Result<Vec<(String, String)>, String> {
    modules_with(conn, mode, name, js, None)
}

/// `modules`, with one file (`new`: its path and content) read as it is about to be written.
fn modules_with(conn: &Connection, mode: Mode, name: &str, js: &str, new: Option<(&str, &str)>) -> Result<Vec<(String, String)>, String> {
    gather(conn, mode, name, &imports(name, js), new)
}

/// `modules_with` for a file whose imports (as written in it) are already known.
fn gather(conn: &Connection, mode: Mode, name: &str, imports: &[String], new: Option<(&str, &str)>) -> Result<Vec<(String, String)>, String> {
    Ok(gather_made(conn, mode, name, imports, new)?.into_iter().map(|(file, made)| (file, made.js.to_string())).collect())
}

/// `gather`, each file as it is made ready to run.
fn gather_made(conn: &Connection, mode: Mode, name: &str, imports: &[String], new: Option<(&str, &str)>) -> Result<Vec<(String, Prepared)>, String> {
    let mut all = Gather { conn, mode, trail: vec![name.to_string()], out: vec![], bytes: 0, new };
    all.walk(imports)?;
    Ok(all.out)
}

/// Whether the function file `name` and what it imports (`modules`) fit together: every name one of them imports
/// is a name the other exports. The engine is asked, as for a run, and runs none of it: it links everything
/// before it runs anything, and the first thing it is given to run throws.
pub fn link(name: &str, js: &str, modules: &[(String, String)]) -> Result<(), String> {
    // A file that imports nothing has nothing to fit.
    if modules.is_empty() {
        return Ok(());
    }
    let fit = || -> Result<(), String> {
        let rt = Runtime::new().map_err(|e| e.to_string())?;
        rt.set_memory_limit(MEMORY);
        rt.set_max_stack_size(STACK);
        // None of the scripts is meant to run: were that ever wrong, it would not run on for ever.
        let deadline = Instant::now() + TIME;
        rt.set_interrupt_handler(Some(Box::new(move || Instant::now() > deadline)));
        let ctx = Context::full(&rt).map_err(|e| e.to_string())?;
        ctx.with(|ctx| {
            let inner = || -> rquickjs::Result<()> {
                for (file, js) in modules {
                    Module::declare(ctx.clone(), file.as_str(), js.as_str())?;
                }
                Module::declare(ctx.clone(), name, js)?;
                Module::declare(ctx.clone(), "hc:stop", "throw 0")?;
                // Only linking fails this call: what a script throws goes to the promise it returns.
                Module::declare(ctx.clone(), "hc:link", format!("import 'hc:stop'; import '{name}';"))?.eval().map(drop)
            };
            inner().map_err(|e| explain(&ctx, e))
        })
    };
    let fitted = std::thread::scope(|s| match std::thread::Builder::new().name("hc-fn-link".into()).stack_size(4 * STACK).spawn_scoped(s, fit) {
        Ok(thread) => thread.join().unwrap_or_else(|_| Err("运行环境意外结束了。".into())),
        Err(e) => Err(format!("启动运行环境失败：{e}")),
    });
    fitted.map_err(|said| {
        // "Could not find export 'tax' in module '_fn/_lib/tax.js'"
        let mut quoted = said.lines().next().unwrap_or_default().split('\'');
        match (quoted.next(), quoted.next(), quoted.nth(1)) {
            (Some(head), Some(export), Some(module)) if head.starts_with("Could not find export") => {
                format!("函数文件“{name}”装不起来：有一处要从 {module} 引入 {export}，可 {module} 没有导出（export）{export}。")
            }
            _ => format!("函数文件“{name}”装不起来：{said}"),
        }
    })
}

/// The function files in the drafts, other than `path`, whose imports reach `path`: (file, its script as the
/// engine takes it). One that does not load as things are was broken before, and is left out.
// ponytail: reads every draft function file on each write of one; keep who imports whom if there are ever hundreds.
fn importers(conn: &Connection, path: &str) -> Result<Vec<(String, String)>, String> {
    let files: Vec<String> = conn
        .prepare("SELECT path FROM site_files WHERE draft_deleted = 0 AND (draft IS NOT NULL OR published IS NOT NULL) ORDER BY path")
        .and_then(|mut s| s.query_map([], |r| r.get(0))?.collect())
        .map_err(|e| format!("读取站点文件失败：{e}"))?;
    let mut out = vec![];
    for file in files.into_iter().filter(|f| f != path && is_fn_path(f)) {
        let Some(js) = crate::site::file(conn, Mode::Preview, &file)?.and_then(|source| ready(&file, &source).ok()) else { continue };
        if modules(conn, Mode::Preview, &file, &js).is_ok_and(|all| all.iter().any(|(name, _)| name == path)) {
            out.push((file, js));
        }
    }
    Ok(out)
}

/// A function file about to be stored as a draft: it imports at its top only, what it imports is there in the
/// drafts, and with it as it will be, it and every function file that imports it still fit together.
pub fn check_imports(conn: &Connection, path: &str, content: &str) -> Result<(), String> {
    if !is_fn_path(path) {
        return Ok(());
    }
    let js = ready(path, content)?;
    if imports_late(path, &js) {
        return Err(format!("函数文件“{path}”里用了 import(…)：函数只支持写在文件开头的 import … from \"./_lib.js\"（引入 _fn 文件夹里的函数文件），运行时再 import(…) 是找不到文件的。"));
    }
    let new = Some((path, content));
    link(path, &js, &modules_with(conn, Mode::Preview, path, &js, new)?)?;
    for (file, js) in importers(conn, path)? {
        modules_with(conn, Mode::Preview, &file, &js, new)
            .and_then(|all| link(&file, &js, &all))
            .map_err(|e| format!("没有写入：{path} 这样改了以后，引入它的函数就用不了了。{e}先改引入它的函数（要换一个名字，就让 {path} 先同时导出新旧两个名字），再来改它。"))?;
    }
    Ok(())
}

/// A function file about to be deleted: no function file in the drafts still imports it.
pub fn check_unused(conn: &Connection, path: &str) -> Result<(), String> {
    let by = if is_fn_path(path) { importers(conn, path)? } else { vec![] };
    match by.first() {
        Some((file, _)) => Err(format!("没有删除：函数文件“{file}”还在引入 {path}，删掉它 {file} 就装不起来了。先改掉 {file} 里的 import，或者把它也删掉。")),
        None => Ok(()),
    }
}

/// One request to a function.
#[derive(Default, Clone)]
pub struct Call {
    /// How long the run may take, when its route says (`appdata::Route::time`); `TIME` otherwise.
    pub time: Option<Duration>,
    pub method: String,
    /// The address as asked for: `/teacher/_fn/grade`.
    pub path: String,
    pub query: Vec<(String, String)>,
    /// The parsed body: JSON as it is, a form as an object of text, nothing as null.
    pub body: Value,
    /// The logged-in member (`id`, `email`, `name`), if any.
    pub member: Option<Value>,
    /// The request's headers by lower-cased name, without those `hidden_header` hides.
    pub headers: serde_json::Map<String, Value>,
    /// The request's cookies by name, without the harness's own (`harness_cookie`): `req.cookies`.
    pub cookies: serde_json::Map<String, Value>,
    /// The files of a multipart request: `req.files`, read with `files.text` and kept with `files.save`.
    pub files: Vec<Upload>,
    /// The body as text, exactly as it arrived: what another service signed. Empty when it is not UTF-8 text, or
    /// a form with files: `bytes` has it then.
    pub raw: String,
    /// The body as it arrived, byte for byte: `req.bytes()`.
    pub bytes: Arc<[u8]>,
    /// The visitor's address, as the shield reads it.
    pub ip: String,
    /// `{name, due}` when it is the environment calling, on a timer: there is no visitor and no request then.
    pub timer: Option<Value>,
    /// The member's own assistant is calling for them (`assistant`): `req.assistant` is true, and what the run
    /// writes is marked so in its history. Never read from a request: only the kernel sets it.
    pub assistant: bool,
    /// What a route's pattern took from the address (`appdata::find`): `req.params`.
    pub params: serde_json::Map<String, Value>,
    /// What came back for one of the function's waits (`relay`): `req.wait`. The environment calling.
    pub wait: Option<Value>,
    /// How a member's assistant's turn ended, that a function asked for (`relay`): `req.turn`. The environment calling.
    pub turn: Option<Value>,
    /// Asked from the frame of an admin's preview: a trial like any other, but what it signals is heard by the
    /// streams and sockets open in a preview of the same system (`listen_preview`), so the front end's live
    /// updates are seen to work before anything is published. Never read from a request: only the kernel sets it.
    pub frame: bool,
    /// At the writer, a run that finds what it read of its own database changed by another run before it wrote
    /// (`appdata::Own::stale`) is stopped, to be run again from the start (`Again::AtWriter`): its caller does so,
    /// once (`calls::run_live`). Never read from a request.
    pub rerun: bool,
    /// The batch of runs it is in at the writer, sharing one commit (`System::join`). Never read from a request.
    pub batch: Option<Batch>,
    /// Why this is a second run of the same request, said first in its log (`calls::run_live`).
    pub second: Option<&'static str>,
    /// An event on a Socket.IO connection (`web::socketio`): `{event, args, socket: {id, rooms}}`, which the script
    /// reads as `req.event`, `req.args` and `req.socket`, and `socket.join` acts for. Never read from a request.
    pub socket: Option<Value>,
}

/// A run's batch (`Call::batch`): when the batch began, and whether runs before this one are in it. Such a run is
/// stopped, undone and run again alone (`Again::Alone`) when it is still going `systems::BUDGET` after the batch
/// began, at its next data call or by the script's clock, and at a data call that may hold the writer for long
/// or that keeps something outside the batch (`ALONE`). Its signals wait for the batch's commit (`Outcome::signals`).
#[derive(Clone, Copy, Debug)]
pub struct Batch {
    pub began: Instant,
    pub joined: bool,
}

/// What a run that joined a batch may not do there (`Batch`): its own database (what it keeps there is committed
/// before the batch is, and could rest on what the batch then loses), a service (sent out before the commit), and
/// a password's Argon2 (slow on purpose, the writer held all along).
const ALONE: [&str; 5] = ["sql", "service", "member_login", "create_member", "set_member_password"];

/// The data calls that write a record: at the first, a run asks whether the system's content lives in its own
/// database (`owncoll::moved`), where its records go too, in its batch's transaction there (`push_run`).
const RECORDS: [&str; 3] = ["create", "update", "delete"];

/// What the log says of a run whose own database kept what it wrote there when the harness's commit after it failed.
pub(crate) const OWN_KEPT: &str = "这次运行写进系统自己数据库的改动已经存下了，没有撤回；其余的改动没有存下";

/// What a run stopped in its batch (`Again::Alone`) says before it is run again alone.
pub(crate) const CUT: &str = "这次运行和别的运行同在一批里一起提交，超过了一批能等的时间（或者要做一批里不能做的事），先撤回，再单独重跑。";

/// One file of a multipart request (`req.files`): the field it came in, the name and type the sender gave, and
/// its bytes, held here: the script sees a handle (its place in `req.files`) and asks for them (`files.text`).
#[derive(Clone, Debug)]
pub struct Upload {
    pub field: String,
    pub name: String,
    pub kind: String,
    pub bytes: Arc<[u8]>,
}

/// Whether a header is hidden from a script: an `Authorization` that carries one of the harness's API keys. Every
/// other header is the request's own and shown as sent; the `Cookie` header without the harness's own cookies
/// (`cookie_header`).
pub fn hidden_header(name: &str, value: &str) -> bool {
    name == "authorization" && value.trim().split_once(' ').is_some_and(|(scheme, key)| scheme.eq_ignore_ascii_case("bearer") && key.trim().starts_with("hc_"))
}

/// A `Cookie` header as a script sees it: the harness's own cookies (`harness_cookie`) taken out, the rest as sent.
pub fn cookie_header(header: &str) -> String {
    header.split(';').map(str::trim).filter(|c| !c.is_empty() && !harness_cookie(c.split('=').next().unwrap_or_default())).collect::<Vec<_>>().join("; ")
}

/// Whether a cookie is the harness's own (its sessions, its shield, its language: `hc_…`, in any case and under the
/// `__Host-` and `__Secure-` prefixes): never shown to a script, never set by one.
pub fn harness_cookie(name: &str) -> bool {
    let name = name.trim().to_ascii_lowercase();
    let bare = name.strip_prefix("__host-").or_else(|| name.strip_prefix("__secure-")).unwrap_or(&name);
    bare.starts_with("hc_") || bare.starts_with("hc-")
}

/// A request's cookies as a script sees them: by name, the harness's own left out.
pub fn cookies_of(header: &str) -> serde_json::Map<String, Value> {
    header.split(';').filter_map(|c| c.split_once('=')).map(|(k, v)| (k.trim(), v.trim().trim_matches('"'))).filter(|(k, _)| !k.is_empty() && !harness_cookie(k)).map(|(k, v)| (k.to_string(), json!(v))).collect()
}

/// The marker under which an answer that is more than JSON (`reply(…, { headers })`, bytes) reaches the web layer:
/// `{ "__hc_http": { "headers": {…}, "body": … } }`. Checked by `http_reply` before the run is kept.
pub static HTTP: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| format!("__hc_http_{}", hex::encode(rand::random::<[u8; 16]>())));

/// The headers `reply` may not set: how the answer is framed on the connection, which is the server's to say (a
/// wrong one breaks the answer, or the next one on the same connection). Any other header is the back end's.
const FRAMING: [&str; 8] = ["content-length", "transfer-encoding", "connection", "keep-alive", "upgrade", "te", "trailer", "proxy-connection"];

/// An answer as the web layer sends it (`http_reply`): its headers and its bytes.
#[derive(Debug, PartialEq, Eq)]
pub struct Http {
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// What an answer marked `HTTP` sends; `None` for an answer that is JSON alone. What `reply` may not set is said:
/// how the answer is framed (`FRAMING`), a name or value no header can have, a cookie of the harness's own
/// (`harness_cookie`: its sessions, devices, shield pass, language and picked system, which it trusts).
pub fn http_reply(answer: &Value) -> Option<Result<Http, String>> {
    let inner = answer.as_object().filter(|o| o.len() == 1)?.get(HTTP.as_str())?;
    let read = || -> Result<Http, String> {
        let mut headers: Vec<(String, String)> = vec![];
        let given = match &inner["headers"] {
            Value::Null => serde_json::Map::new(),
            Value::Object(o) => o.clone(),
            _ => return Err("reply 的第三个参数是 { headers: { \"Content-Type\": \"text/plain\" } }。".into()),
        };
        for (name, value) in given {
            let name = name.to_ascii_lowercase();
            if FRAMING.contains(&name.as_str()) {
                return Err(format!("reply 不能设 {name}：回答怎么在连接上分段是服务器的事。"));
            }
            if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b)) {
                return Err(format!("“{name}”不是一个能用的头名字。"));
            }
            let values: Vec<String> = match value {
                Value::Array(a) if name == "set-cookie" => a.iter().map(|v| v.as_str().map(String::from).unwrap_or_else(|| v.to_string())).collect(),
                Value::String(v) => vec![v],
                other => vec![other.to_string()],
            };
            if name == "set-cookie" && values.is_empty() {
                continue;
            }
            for v in values {
                if v.chars().any(|c| (c.is_control() && c != '\t') || c == '\u{7f}') {
                    return Err(format!("reply 的 {name} 里不能有换行或控制字符。"));
                }
                if name == "set-cookie" {
                    let cookie = v.split(';').next().and_then(|c| c.split_once('=')).map(|(k, _)| k.trim()).unwrap_or_default();
                    if cookie.is_empty() || !cookie.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b)) {
                        return Err(format!("Set-Cookie 要写成 名字=值; 属性…，收到的是“{v}”。"));
                    }
                    if harness_cookie(cookie) {
                        return Err(format!("不能设 {cookie} 这个 cookie：hc_ 开头的是 harness 自己的。给它起个自己的名字。"));
                    }
                }
                headers.push((name.clone(), v));
            }
        }
        let typed = headers.iter().find(|(n, _)| n == "content-type").map(|(_, v)| v.to_ascii_lowercase());
        let body = match (&inner["body"], &typed) {
            (Value::String(encoded), _) if inner["bin"] == true => {
                use base64::Engine;
                let b = base64::engine::general_purpose::STANDARD.decode(encoded).map_err(|e| format!("reply 的字节读不出来：{e}"))?;
                if typed.is_none() {
                    headers.push(("content-type".into(), "application/octet-stream".into()));
                }
                b
            }
            // Text said to be other than JSON is sent as it is.
            (Value::String(text), Some(t)) if !t.contains("json") => text.clone().into_bytes(),
            (body, _) => {
                if typed.is_none() {
                    headers.push(("content-type".into(), "application/json; charset=utf-8".into()));
                }
                body.to_string().into_bytes()
            }
        };
        Ok(Http { headers, body })
    };
    Some(read())
}

/// One thing a kept run signalled: `signal(name, data, { event, id, to })`.
#[derive(Clone, Debug, PartialEq)]
pub struct Signal {
    /// The signal: what a stream or a socket route names.
    pub name: String,
    pub data: Value,
    /// What a stream calls the event (`event:` of server-sent events): a front end that listens for a named event
    /// (`source.addEventListener("note", …)`) hears only those.
    pub event: Option<String>,
    /// The event's id on a stream (`id:`), which a browser sends back as `Last-Event-ID` when it connects again.
    pub id: Option<String>,
    /// The members it is for, by id: only connections that are theirs get it. Everyone listening, when none.
    pub to: Option<Vec<i64>>,
}

/// What a kept run signalled (`signal(…)`), by system, to the streams and sockets that listen (`appdata` routes).
type Signals = std::collections::HashMap<std::path::PathBuf, tokio::sync::broadcast::Sender<Signal>>;
static SIGNALS: std::sync::LazyLock<std::sync::Mutex<Signals>> = std::sync::LazyLock::new(Default::default);

/// Signals a run may send, and how large each may be.
pub(crate) const MAX_SIGNALS: usize = 20;
pub(crate) const MAX_SIGNAL_BYTES: usize = 16 * 1024;

/// Where the signals of `sys` are sent and heard: those of kept runs, or (`preview`) those of the trial runs an
/// admin's preview frame asks for, which are a place of their own that no visitor's connection listens at.
pub(crate) fn signals_of(sys: &crate::System, preview: bool) -> std::path::PathBuf {
    let live = crate::appdata::path(&sys.home, &sys.name);
    if preview { live.join("preview") } else { live }
}

/// Listens to the signals of `sys`: every one a kept run sends from now on.
pub fn listen(sys: &crate::System) -> tokio::sync::broadcast::Receiver<Signal> {
    listen_at(signals_of(sys, false))
}

/// Listens to what the trial runs of the previews of `sys` signal (`Call::frame`), from now on.
pub fn listen_preview(sys: &crate::System) -> tokio::sync::broadcast::Receiver<Signal> {
    listen_at(signals_of(sys, true))
}

fn listen_at(key: std::path::PathBuf) -> tokio::sync::broadcast::Receiver<Signal> {
    SIGNALS.lock().unwrap_or_else(|e| e.into_inner()).entry(key).or_insert_with(|| tokio::sync::broadcast::channel(256).0).subscribe()
}

/// The name of what a run did for its Socket.IO connection (`socket.join`, `leave`, `emit`): sent with its signals,
/// so it is done only if the run is kept, and in its place among them. No signal a script sends is called so.
pub(crate) const IO: &str = "#io";

/// The Socket.IO connections open on each system (live, or a preview's: `signals_of`), by their id, each with the
/// rooms it is in.
type Rooms = std::collections::HashMap<std::path::PathBuf, std::collections::HashMap<String, std::collections::BTreeSet<String>>>;
static ROOMS: std::sync::LazyLock<std::sync::Mutex<Rooms>> = std::sync::LazyLock::new(Default::default);

fn rooms<T>(sys: &crate::System, preview: bool, f: impl FnOnce(&mut std::collections::HashMap<String, std::collections::BTreeSet<String>>) -> T) -> T {
    let key = signals_of(sys, preview);
    let mut all = ROOMS.lock().unwrap_or_else(|e| e.into_inner());
    let open = all.entry(key.clone()).or_default();
    let out = f(open);
    if open.is_empty() {
        all.remove(&key);
    }
    out
}

/// A Socket.IO connection of `sys` is connected, in no room yet.
pub(crate) fn socket_open(sys: &crate::System, preview: bool, id: &str) {
    rooms(sys, preview, |open| drop(open.insert(id.to_string(), Default::default())));
}

/// A Socket.IO connection of `sys` is gone: the rooms it was in.
pub(crate) fn socket_close(sys: &crate::System, preview: bool, id: &str) -> Vec<String> {
    rooms(sys, preview, |open| open.remove(id).unwrap_or_default().into_iter().collect())
}

/// The rooms a Socket.IO connection of `sys` is in.
pub(crate) fn socket_rooms(sys: &crate::System, preview: bool, id: &str) -> Vec<String> {
    rooms(sys, preview, |open| open.get(id).map(|r| r.iter().cloned().collect()).unwrap_or_default())
}

/// Whether a Socket.IO connection of `sys` is in `room`.
pub(crate) fn socket_in(sys: &crate::System, preview: bool, id: &str, room: &str) -> bool {
    rooms(sys, preview, |open| open.get(id).is_some_and(|r| r.contains(room)))
}

/// How many Socket.IO connections of `sys` are in `room`.
// ponytail: counts every open connection of the system; an index by room if a system holds thousands at once.
fn room_size(sys: &crate::System, preview: bool, room: &str) -> usize {
    rooms(sys, preview, |open| open.values().filter(|r| r.contains(room)).count())
}

/// Sends what a kept run signalled to whoever listens to `sys`; or, of a trial run asked from a preview's frame
/// (`preview`), to the previews of `sys`. What it did for its Socket.IO connection is done first, in its order: a
/// room it joined hears what it signalled after.
pub(crate) fn send_signals(sys: &crate::System, sent: Vec<Signal>, preview: bool) {
    if sent.iter().any(|s| s.name == IO) {
        rooms(sys, preview, |open| {
            for s in sent.iter().filter(|s| s.name == IO) {
                let (Some(id), Some(room)) = (s.data["socket"].as_str(), s.data["room"].as_str()) else { continue };
                // One that is gone by now joins nothing.
                let Some(its) = open.get_mut(id) else { continue };
                match s.data["op"].as_str() {
                    Some("join") => drop(its.insert(room.to_string())),
                    Some("leave") => drop(its.remove(room)),
                    _ => {}
                }
            }
        });
    }
    let key = signals_of(sys, preview);
    let mut all = SIGNALS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(to) = all.get(&key) {
        if to.receiver_count() == 0 {
            all.remove(&key);
            return;
        }
        for s in sent {
            let _ = to.send(s);
        }
    }
}

/// How one run ended.
#[derive(Default)]
pub struct Outcome {
    pub status: u16,
    pub body: Value,
    /// What the script wrote with `console.log`.
    pub logs: Vec<String>,
    /// Why it failed, in the script's own words: for the builder, never for the visitor.
    pub error: Option<String>,
    pub ms: u64,
    /// It asked to write (or to tell someone): on a reader, where it was stopped there and then.
    pub wrote: bool,
    /// It is to be run again on the other connection, having done nothing yet.
    pub again: Again,
    /// Its own database got the commit and did not say whether it kept it: the visitor is told so (`UNSURE`), and
    /// `record` notes it for `appdata::settle` to find out. The commit's id, and its ticket (`Driver::ticket`).
    pub unsure: Option<(String, Option<String>)>,
    /// What it wrote went to its own database and whether that kept it could not be found out
    /// (`owncoll::moved::NotPushed`): the visitor is told so (`UNSURE`); the catch-up brings in what was kept.
    pub unknown: bool,
    /// Its line in the function log is written already, in the run's own commit (`record` writes no other).
    pub logged: bool,
    /// What it kept in its own database is committed: its batch is committed at once, after it (`Joined::finish`).
    pub kept_own: bool,
    /// Its records went into its batch's transaction in its own database (`owncoll::moved::Pushed::keep`): a batch
    /// whose commit there is not known is not known for it; for a run of the batch that wrote nothing there, it is
    /// not kept (its writes here were undone with the batch) and may be done again.
    pub there: bool,
    /// It did what a run in a batch may not (`ALONE`): it joins none until a run of it does not.
    pub alone: bool,
    /// What it signalled, in a batch: handed to the batch as the run ends (`Joined::finish`), and sent when it is
    /// committed, after what the runs that ended before it there signalled.
    pub signals: Vec<Signal>,
}

impl Outcome {
    /// It has a line for the function log that is not written yet (`record` writes it): it failed, or it logged.
    pub fn unrecorded(&self) -> bool {
        !self.logged && (self.error.is_some() || !self.logs.is_empty())
    }

    /// It may leave its batch open for another run and wait for the commit (`Joined::finish`): it kept nothing in
    /// its own database and did nothing a batch may not, so a run again after a later run undid the batch does
    /// nothing twice.
    pub fn may_wait(&self) -> bool {
        !self.kept_own && !self.alone
    }

    /// It failed after all, once what the script answered was read: its answer goes. What it did stays (`wrote`,
    /// `again`, `alone`): a run that used its own database and then failed at its commit there still may not wait
    /// in a batch, and is still learnt as one that writes.
    fn fail(&mut self, error: String) {
        (self.status, self.body, self.error) = (500, Value::Null, Some(error));
    }
}

/// Why a run stopped at once, to be run again elsewhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Again {
    #[default]
    No,
    /// On a reader it asked to write before it called any service: run it again at the writer.
    AtWriter,
    /// At the writer it asked to call a service before it wrote anything: run it again on a reader (`run_reading`
    /// with `at_once`), so that no one's writes wait while it waits for the service.
    OnReader,
    /// In a batch it went past the batch's time or asked for what a batch may not do (`Batch`): undone, to be run
    /// again alone.
    Alone,
}

/// Where a run on a reader gets the writer when it goes on to write after calling a service: the writer, or
/// `Some(None)` when the connection it is on is the writer already; given a time, waited for until then at most,
/// and `None` when it did not come by then.
pub type Upgrade<'a> = dyn Fn(Option<Instant>) -> Option<Option<crate::Writer<'a>>> + 'a;

/// What a run on a reader needs of the server it runs on.
pub struct OnReader<'a> {
    pub writer: &'a Upgrade<'a>,
    /// It moves to the writer at its first write even before it calls a service: it is not to be run again.
    pub at_once: bool,
    /// How many of the server's runs wait for a service now, and how many may: each holds a reader meanwhile, and
    /// the pages need the rest.
    pub waiting: &'a AtomicUsize,
    pub most: usize,
}

/// A place among the runs waiting for a service, given back when dropped.
struct Waiting<'a>(&'a AtomicUsize);

impl<'a> Waiting<'a> {
    fn take(on: &OnReader<'a>) -> Option<Waiting<'a>> {
        let had = on.waiting.fetch_add(1, Ordering::SeqCst);
        let held = Waiting(on.waiting);
        (had < on.most).then_some(held)
    }
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A run's clock: the time it has, which waiting for another service pushes on, since waiting is not running.
#[derive(Clone)]
struct Clock {
    started: Instant,
    limit: Arc<AtomicU64>,
    /// When a run that joined a batch is to stop, to be run again alone (`Batch`): asked between the script's
    /// steps and at its data calls, never of a statement (one stopped part-way would undo the whole batch).
    cut: Option<Instant>,
    /// The engine stopped the script between two steps for `cut` (`stops`). The script may have taken that stop as
    /// a value (`new Promise`, `Promise.try` and a thenable's `then` turn it into a rejection, which `.catch` can
    /// answer): the run is undone and run again alone whatever it answered.
    stopped_at_cut: Arc<AtomicBool>,
}

impl Clock {
    fn new(limit: Duration) -> Clock {
        Clock { started: Instant::now(), limit: Arc::new(AtomicU64::new(limit.as_millis() as u64)), cut: None, stopped_at_cut: Arc::default() }
    }

    fn cut(&self) -> bool {
        self.cut.is_some_and(|at| Instant::now() > at)
    }

    /// For the engine, between two steps of the script: is it to stop now?
    fn stops(&self) -> bool {
        if self.over() {
            return true;
        }
        let cut = self.cut();
        if cut {
            self.stopped_at_cut.store(true, Ordering::Relaxed);
        }
        cut
    }

    fn deadline(&self) -> Instant {
        self.started + Duration::from_millis(self.limit.load(Ordering::Relaxed))
    }

    fn over(&self) -> bool {
        Instant::now() > self.deadline()
    }

    fn wait(&self, waited: Duration) {
        self.limit.fetch_add(waited.as_millis() as u64, Ordering::Relaxed);
    }

    /// Its time is up now: the server ended the run (`halt`).
    fn end(&self) {
        self.limit.store(0, Ordering::Relaxed);
    }
}

/// What a script asks that changes something: what a run on a reader may not do.
const WRITES: [&str; 15] = ["create", "update", "delete", "set_member", "create_member", "set_member_password", "set_member_status", "delete_member", "member_login", "member_logout", "notify", "wait_set", "wait_stop", "ask", "secret_set"];
/// What `relay` answers: what a function keeps going between its runs.
const RELAY: [&str; 7] = ["wait_set", "wait_stop", "wait_get", "ask", "secret_get", "secret_set", "member_stamp"];

/// What a script asks of the server while it runs.
enum Ask {
    /// A data call: its name and its arguments as JSON. Answered with `{"ok": …}` or `{"error": "…"}`.
    Data(String, String),
    /// A line it logged; the answer is not read.
    Log(String),
}

/// Who answers what a script asks (`engine`): the server's side of the run, on the run's own thread.
type Host<'a> = dyn FnMut(Ask) -> String + 'a;

/// What a script is told when it asks after its run has ended.
const ENDED: &str = r#"{"error":"这次运行已经结束。"}"#;

thread_local! {
    /// The host of the run under way on this thread, while it runs (`Hosting`): what the script's `__host` and
    /// `__log` ask.
    static HOST: std::cell::Cell<Option<std::ptr::NonNull<Host<'static>>>> = const { std::cell::Cell::new(None) };
    /// The engine this thread keeps between its runs (`engine`).
    static ENGINE: std::cell::RefCell<Option<Engine>> = const { std::cell::RefCell::new(None) };
    /// Engines made on this thread get a new context for every run, never memory put back (`engine_plain`).
    static PLAIN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Where a context keeps the seed of its `Math.random`, counted from the context: looked for once in the program
/// (`Seed::find`). `None` when it was not found.
static SEED_AT: std::sync::OnceLock<Option<usize>> = std::sync::OnceLock::new();

/// What a thread keeps of the engine between runs: QuickJS's runtime, with a context ready for the next run and the
/// one the last run used, still to be cleared (`tidy`).
///
/// An engine is made on memory of its own (`heap`), with one context for all its runs: once the context has the
/// language and the prelude, every byte the engine holds is kept, and after each run every byte is put back
/// (`Image`). A run then starts in the same box as the first did, whatever the one before it changed or left, at
/// the cost of a copy; letting a context go, collecting it and making another costs twenty times that. Where the
/// memory cannot be kept (`Engine::kept` says when), the engine is QuickJS's on the program's memory and each run
/// has a context of its own in it, made new.
// One kept engine a thread that ran a function, for as long as the thread lives (the runtime's blocking threads let
// an idle thread go after ten seconds): about 1.3 MB each. Cap them if a server keeps hundreds of threads.
struct Engine {
    /// `__host` and `__log`, held here as well as by the context's globals. Each has a Rust closure the engine
    /// drops when nothing holds the function; a script may take them off its globals, and memory put back would
    /// then point at a closure that is gone. Before the runtime in this struct: they go before it does.
    _pins: Vec<Persistent<Function<'static>>>,
    rt: Runtime,
    ready: Option<Context>,
    spent: Option<Context>,
    /// What it holds, with a ready context and no other, when last measured; and the runs since.
    held: usize,
    runs: u32,
    kept: Option<Image>,
}

/// An engine's memory as it was kept, and where its context has the seed of `Math.random`: a context takes the
/// seed from the clock when it is made, so one put back would give every run the same numbers.
struct Image {
    heap: Rc<UnsafeCell<Heap>>,
    seed: *mut u64,
}

/// The most a kept engine may hold between runs, a ready context and nothing else in it: one that holds more is
/// let go, and a new one made. (An engine whose memory is put back holds what it held when it was made.)
const KEPT_ENGINE: usize = 4 * 1024 * 1024;

impl Engine {
    fn new() -> Result<Engine, String> {
        if !PLAIN.get() {
            if let Some(engine) = Engine::kept() {
                return Ok(engine);
            }
        }
        let rt = Runtime::new().map_err(|e| e.to_string())?;
        rt.set_max_stack_size(STACK);
        Ok(Engine { _pins: Vec::new(), rt, ready: None, spent: None, held: 0, runs: 0, kept: None })
    }

    /// An engine on memory of its own, its context made and all of it kept. `None` when it cannot be: no memory
    /// for it, the seed not found where it is looked for (`Seed`), or something the engine holds at that moment
    /// that is not kept (a large block).
    fn kept() -> Option<Engine> {
        let heap = Heap::shared();
        let rt = Runtime::new_with_alloc(Arena(heap.clone())).ok()?;
        rt.set_max_stack_size(STACK);
        let ctx = Context::full(&rt).ok()?;
        let pins = ctx
            .with(|ctx| -> rquickjs::Result<Vec<_>> {
                prelude(&ctx)?;
                ["__host", "__log"].into_iter().map(|name| Ok(Persistent::save(&ctx, ctx.globals().get::<_, Function>(name)?))).collect()
            })
            .ok()?;
        // What making it left behind is no part of what every run starts with.
        rt.run_gc();
        if rt.is_job_pending() {
            return None;
        }
        let seed = Seed::of(&ctx, &heap)?;
        let held = rt.memory_usage().malloc_size.max(0) as usize;
        // SAFETY: the heap is this engine's alone and the engine is not at work: nothing else reads or writes it.
        unsafe { (*heap.get()).keep() }.then_some(Engine { _pins: pins, rt, ready: Some(ctx), spent: None, held, runs: 0, kept: Some(Image { heap, seed }) })
    }

    /// The last run's context cleared, and the next run's made ready. For an engine on the program's memory, what
    /// it holds then is measured now and again every so many runs (measuring walks all of it); `false` when that
    /// is more than it may keep, or no context could be made.
    fn tidy(&mut self) -> bool {
        if let Some(kept) = &self.kept {
            if let Some(ctx) = self.spent.take() {
                // SAFETY: the run is over and nothing of it is held anywhere: every value of it went when `engine`
                // came back from the context, and `ctx` and the pins are the ones the kept memory was kept with.
                // The seed is a word of that memory (`Seed::of`), written after it is put back.
                unsafe {
                    (*kept.heap.get()).restore();
                    *kept.seed = rand::random::<u64>() | 1;
                }
                self.ready = Some(ctx);
            }
            return self.ready.is_some();
        }
        if self.spent.take().is_some() {
            // A context's own objects point at each other: only a collection frees them. What is let go may have
            // asked to be told (`FinalizationRegistry`): a job that would run in the next run, so the engine with
            // it is let go too.
            self.rt.run_gc();
            if self.rt.is_job_pending() {
                return false;
            }
        }
        if self.ready.is_none() {
            // Nothing of any run is in it: the language and the prelude, the same for every run.
            self.ready = Context::full(&self.rt).ok().filter(|ctx| ctx.with(|ctx| prelude(&ctx)).is_ok());
        }
        if self.runs.is_multiple_of(32) {
            self.held = self.rt.memory_usage().malloc_size.max(0) as usize;
        }
        self.ready.is_some() && self.held < KEPT_ENGINE
    }
}

/// Finding the seed of a context's `Math.random` in the engine's memory. The engine has no call that sets it, and
/// what a context is made of is the engine's own business; but a call of `Math.random` changes that word, and it
/// is where every context has it.
struct Seed;

impl Seed {
    /// Where `ctx` has its seed: `None` when it is not where `find` found it for the program, or setting it does
    /// not set what `Math.random` gives next.
    fn of(ctx: &Context, heap: &Rc<UnsafeCell<Heap>>) -> Option<*mut u64> {
        let base = ctx.as_raw().as_ptr() as usize;
        ctx.with(|ctx| {
            let random: Function = ctx.globals().get::<_, rquickjs::Object>("Math").ok()?.get("random").ok()?;
            let now: Function = ctx.globals().get::<_, rquickjs::Object>("Date").ok()?.get("now").ok()?;
            let at = (*SEED_AT.get_or_init(|| Seed::find(&random, &now, heap).and_then(|word| word.checked_sub(base))))?;
            // SAFETY: nothing else uses the heap while this runs.
            if !unsafe { &*heap.get() }.holds(base + at) {
                return None;
            }
            let word = (base + at) as *mut u64;
            // SAFETY: eight bytes in use in the engine's memory (`holds`), which is a word of the context's that
            // `find` saw `Math.random` alone change; put back as it was before this ends.
            let was = unsafe { *word };
            let next = |seed: u64| {
                unsafe { *word = seed };
                random.call::<(), f64>(()).ok()
            };
            let follows = next(11)? == next(11)? && next(11)? != next(12)?;
            unsafe { *word = was };
            follows.then_some(word)
        })
    }

    /// The one word in the engine's memory that a call of `Math.random` changes and a call of something else does
    /// not (any call counts down to the next look at the clock, in a word of its own).
    fn find(random: &Function, now: &Function, heap: &Rc<UnsafeCell<Heap>>) -> Option<usize> {
        // SAFETY: nothing else uses the heap while this runs; the calls below take and give no memory.
        let heap = unsafe { &*heap.get() };
        random.call::<(), f64>(()).ok()?;
        now.call::<(), f64>(()).ok()?;
        let before = heap.bytes();
        now.call::<(), f64>(()).ok()?;
        let any = heap.words_changed(&before)?;
        let before = heap.bytes();
        random.call::<(), f64>(()).ok()?;
        let mut words = heap.words_changed(&before)?;
        words.retain(|word| !any.contains(word));
        (words.len() == 1).then(|| words[0])
    }
}

/// What every run's context has before its script: `__host` and `__log`, which ask the run's host (`ask`), and the
/// prelude on them.
fn prelude(ctx: &Ctx<'_>) -> rquickjs::Result<()> {
    // The engine gives `DOMException` to the first context of a runtime alone (its `atob` adds it once for each
    // runtime), so a thread's first run had a global its later runs had not. No run has it: a run's globals are the
    // ones README.md names, the same every time and the same as a take-out's back end gives.
    ctx.globals().remove("DOMException")?;
    ctx.globals().set("__host", Function::new(ctx.clone(), |op: String, args: String| ask(Ask::Data(op, args)))?)?;
    ctx.globals().set("__log", Function::new(ctx.clone(), |line: String| drop(ask(Ask::Log(line))))?)?;
    declare(ctx, "hc:prelude", &PRELUDE_MADE)?.eval()?.1.finish::<()>()
}

/// How many runs the engine this thread keeps has had: 0 when it keeps none. What shows a test that one run's
/// engine is the next one's.
#[doc(hidden)]
pub fn engine_runs() -> u32 {
    ENGINE.with(|e| e.borrow().as_ref().map_or(0, |engine| engine.runs))
}

/// From now on this thread's engines get a new context for every run (`on`), or memory put back where they can;
/// the engine it keeps is let go. For a test of both.
#[doc(hidden)]
pub fn engine_plain(on: bool) {
    PLAIN.set(on);
    ENGINE.with(|e| *e.borrow_mut() = None);
}

/// Whether the engine this thread keeps is one whose memory is put back after each run.
#[doc(hidden)]
pub fn engine_kept() -> bool {
    ENGINE.with(|e| e.borrow().as_ref().is_some_and(|engine| engine.kept.is_some()))
}

/// Lets go of what this thread's last run left in its engine and makes the next run's context ready, in an engine
/// made now where the thread keeps none: called while the thread holds no connection (once its run is answered,
/// and before it takes a connection for one), so that making and clearing a run's box is no part of the time a
/// reader or the writer is held. A run that finds it not done does it first.
pub fn tidy() {
    ENGINE.with(|e| {
        let mut kept = e.borrow_mut();
        if kept.as_mut().is_some_and(|engine| !engine.tidy()) {
            *kept = None;
        }
        if kept.is_none() {
            *kept = Engine::new().ok().and_then(|mut made| made.tidy().then_some(made));
        }
    });
}

/// A run's host made the one this thread's script asks, for as long as this lives; the one before it (a run that
/// started another on the same thread) is the host again afterwards.
struct Hosting<'a> {
    before: Option<std::ptr::NonNull<Host<'static>>>,
    _host: std::marker::PhantomData<&'a mut Host<'a>>,
}

impl<'a> Hosting<'a> {
    fn new(host: &'a mut Host<'_>) -> Hosting<'a> {
        let at: std::ptr::NonNull<Host<'_>> = std::ptr::NonNull::from(host);
        // SAFETY: only the lifetime is erased. The pointer is reachable through `HOST` only while this lives, which
        // the borrow of `host` outlasts, and only on this thread; `drop` takes it out again.
        let at = unsafe { std::mem::transmute::<std::ptr::NonNull<Host<'_>>, std::ptr::NonNull<Host<'static>>>(at) };
        Hosting { before: HOST.with(|h| h.replace(Some(at))), _host: std::marker::PhantomData }
    }
}

impl Drop for Hosting<'_> {
    fn drop(&mut self) {
        HOST.with(|h| h.set(self.before));
    }
}

/// Asks this thread's run host. Taken out while it answers: an answer runs no script, and were one ever to, the
/// script would find no host rather than a second way into this one.
fn ask(what: Ask) -> String {
    let Some(mut at) = HOST.with(|h| h.take()) else { return ENDED.into() };
    // SAFETY: `Hosting` put it there from a live `&mut` on this very thread, and takes it out before that ends.
    let said = unsafe { at.as_mut() }(what);
    HOST.with(|h| h.set(Some(at)));
    said
}

/// The server ends a run from its side (`why`): the script is cut off at its next step, and whatever it asks
/// meanwhile is refused.
fn halt(stopped: &mut Option<String>, clock: &Clock, why: String) -> String {
    clock.end();
    stopped.get_or_insert(why);
    ENDED.into()
}

/// What a script sees besides the language itself.
const PRELUDE: &str = r#"
globalThis.__call = (op, args) => { const r = JSON.parse(__host(op, JSON.stringify(args))); if (r.error) throw new Error(r.error); return r.ok; };
globalThis.db = Object.freeze({
  query: (collection, options) => __call('query', [collection, options || {}]),
  aggregate: (collection, options) => __call('aggregate', [collection, options || {}]),
  get: (collection, id) => __call('get', [collection, id]),
  create: (collection, data, opts) => __call('create', [collection, data, opts ?? null]),
  update: (collection, id, data, opts) => __call('update', [collection, id, data, opts ?? null]),
  delete: (collection, id) => __call('delete', [collection, id]),
});
globalThis.members = Object.freeze({
  get: (id) => __call('member', [id]),
  set: (id, data) => __call('set_member', [id, data]),
  create: (data) => __call('create_member', [data]),
  setPassword: (id, password) => __call('set_member_password', [id, password]),
  setStatus: (id, status) => __call('set_member_status', [id, status]),
  delete: (id) => __call('delete_member', [id]),
  stamp: (id) => __call('member_stamp', [id]),
  login: (account, password) => __call('member_login', [account, password]),
  logout: (token) => __call('member_logout', [token ?? null]),
  session: (token) => __call('member_session', [token ?? null]),
  list: (options) => __call('member_list', [options ?? {}]),
});
globalThis.signal = (name, data, options) => __call('signal', [String(name), data === undefined ? null : data, options ?? null]);
globalThis.socket = Object.freeze({
  join: (room) => __call('socket', ['join', String(room)]),
  leave: (room) => __call('socket', ['leave', String(room)]),
  emit: (event, ...args) => __call('socket', ['emit', String(event), args]),
});
globalThis.rooms = Object.freeze({ size: (room) => __call('rooms', [String(room)]) });
globalThis.files = Object.freeze({
  text: (file) => __call('file', ['text', file?.handle ?? file]),
  save: (file) => __call('file', ['save', file?.handle ?? file]),
});
globalThis.waits = Object.freeze({
  set: (key, spec) => __call('wait_set', [key, spec]),
  stop: (key) => __call('wait_stop', [key]),
  get: (key) => __call('wait_get', [key]),
});
// `ai`, not `assistant`: a file says `export const assistant = …` for the assistant's own tools.
globalThis.ai = Object.freeze({
  say: (member, options) => __call('ask', ['say', member, options ?? {}]),
  decide: (member, options) => __call('ask', ['decide', member, options ?? {}]),
  stop: (member, options) => __call('ask', ['stop', member, options ?? {}]),
  reset: (member, options) => __call('ask', ['reset', member, options ?? {}]),
});
globalThis.secrets = Object.freeze({
  get: (name) => __call('secret_get', [name]),
  set: (name, value) => __call('secret_set', [name, value ?? null]),
});
globalThis.qr = Object.freeze({ svg: (text) => __call('crypto', ['qr', String(text)]) });
globalThis.crypto = Object.freeze({
  randomUUID: () => __call('crypto', ['uuid']),
  random: (n) => __call('crypto', ['random', n]),
  sha256: (text) => __call('crypto', ['sha256', text]),
  hmac: (key, text) => __call('crypto', ['hmac', key, text]),
  equal: (a, b) => __call('crypto', ['equal', a, b]),
});
globalThis.services = Object.freeze({
  call: (name, path, options) => __call('service', [name, path, options ?? {}]),
  hmac: (name, text, options) => __call('service_crypto', ['hmac', name, text, options ?? {}]),
  sign: (name, text, options) => __call('service_crypto', ['sign', name, text, options ?? {}]),
  verify: (name, text, signature, options) => __call('service_crypto', ['verify', name, text, signature, options ?? {}]),
});
{
  const abc = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
  const b64 = (u) => {
    const out = [];
    for (let i = 0; i < u.length; i += 3) {
      const n = (u[i] << 16) | ((u[i + 1] ?? 0) << 8) | (u[i + 2] ?? 0);
      out.push(abc[n >> 18 & 63] + abc[n >> 12 & 63] + (i + 1 < u.length ? abc[n >> 6 & 63] : '=') + (i + 2 < u.length ? abc[n & 63] : '='));
    }
    return out.join('');
  };
  // What reply() made is known by identity, not by its shape: data a visitor sent and a function hands back as it
  // is can never pass for a reply with headers of its own.
  const made = new WeakSet();
  globalThis.reply = (status, body, options) => {
    let bin = false;
    if (body instanceof ArrayBuffer) body = new Uint8Array(body);
    if (ArrayBuffer.isView(body)) { body = b64(new Uint8Array(body.buffer, body.byteOffset, body.byteLength)); bin = true; }
    const r = { status, body, headers: options?.headers ?? null, bin };
    made.add(r);
    return r;
  };
  globalThis.__isReply = (r) => made.has(r);
}
globalThis.sql = Object.freeze(Object.assign((text, params) => __call('sql', [String(text), params ?? [], 'all']), {
  one: (text, params) => __call('sql', [String(text), params ?? [], 'one']),
  run: (text, params) => __call('sql', [String(text), params ?? [], 'run']),
  many: (text, rows) => __call('sql', [String(text), rows ?? [], 'many']),
}));
globalThis.notify = (text) => __call('notify', [String(text)]);
{
  const line = (...parts) => __log(parts.map(p => typeof p === 'string' ? p : JSON.stringify(p)).join(' '));
  globalThis.console = Object.freeze({ log: line, info: line, warn: line, error: line });
}
{
  const abc = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
  const at = new Uint8Array(128);
  for (let i = 0; i < 64; i++) at[abc.charCodeAt(i)] = i;
  const unb64 = (s) => {
    const n = s.length, pad = n && s[n - 1] === '=' ? (s[n - 2] === '=' ? 2 : 1) : 0;
    const out = new Uint8Array(n / 4 * 3 - pad);
    for (let i = 0, j = 0; i < n; i += 4) {
      const v = (at[s.charCodeAt(i)] << 18) | (at[s.charCodeAt(i + 1)] << 12) | (at[s.charCodeAt(i + 2)] << 6) | at[s.charCodeAt(i + 3)];
      if (j < out.length) out[j++] = v >> 16 & 255;
      if (j < out.length) out[j++] = v >> 8 & 255;
      if (j < out.length) out[j++] = v & 255;
    }
    return out;
  };
  globalThis.__run = async (handler, req) => {
    if (req && typeof req === 'object') req.bytes = () => unb64(__call('request_bytes', []));
    const r = await handler(req);
    // The run's answer, always in this envelope: a reply() as such, anything else as a plain value.
    return JSON.stringify(r && typeof r === 'object' && __isReply(r)
      ? { reply: { status: r.status, body: r.body ?? null, headers: r.headers, bin: r.bin } }
      : { value: r ?? null });
  };
}
"#;

/// Why a run that went past `TIME` failed.
fn too_long() -> String {
    too_long_at(TIME)
}

/// Why a run that went past its limit failed.
fn too_long_at(limit: Duration) -> String {
    format!("运行超过了时间上限（{} 毫秒），已经中止。", limit.as_millis())
}

/// An engine error as words: the exception the script threw, or what the engine says.
fn explain(ctx: &Ctx<'_>, e: rquickjs::Error) -> String {
    let said = if matches!(e, rquickjs::Error::Exception) {
        let thrown = ctx.catch();
        match thrown.get::<rquickjs::Exception>() {
            Ok(ex) => format!("{}\n{}", ex.message().unwrap_or_default(), ex.stack().unwrap_or_default()).trim().to_string(),
            Err(_) => ctx.json_stringify(thrown).ok().flatten().and_then(|s| s.to_string().ok()).unwrap_or_default(),
        }
    } else {
        e.to_string()
    };
    if said.contains("interrupted") {
        too_long()
    } else if said.contains("out of memory") || said.is_empty() || said == "null" {
        format!("用掉的内存超过了上限（{} MB），已经中止。", MEMORY / 1024 / 1024)
    } else if matches!(e, rquickjs::Error::WouldBlock) {
        "函数返回了一个不会完成的 Promise。".into()
    } else {
        said.chars().take(2000).collect()
    }
}

/// `file` declared in `ctx` as a module: from what the engine made of it the first time (its bytecode), or from
/// its script, keeping what is made for the next time. Loading the bytecode is the work of compiling it, done once.
fn declare<'js>(ctx: &Ctx<'js>, file: &str, made: &Prepared) -> rquickjs::Result<Module<'js>> {
    if let Some(code) = made.code.get() {
        // SAFETY: the bytes are what `write` made of this very script in this very program, never anything that
        // came from outside it.
        return unsafe { Module::load(ctx.clone(), code) };
    }
    let module = Module::declare(ctx.clone(), file, &*made.js)?;
    if let Ok(code) = module.write(WriteOptions::default()) {
        let _ = made.code.set(code);
    }
    Ok(module)
}

/// `PRELUDE` as a module, compiled by the first run of the program and loaded by every one.
static PRELUDE_MADE: std::sync::LazyLock<Prepared> = std::sync::LazyLock::new(|| Prepared::once(PRELUDE.into()));

/// Builds the box, runs the function in it on this thread and gives back its answer as JSON; `host` answers what
/// the script asks meanwhile. The engine (QuickJS's runtime, with its limits) is this thread's own, kept from the
/// run before (`Engine`); the box is a context in it with globals and modules of the run's own: the engine's one
/// context with all its memory put back as it was before any run, or a context made new and never used again once
/// the run ends. An engine whose memory is put back is kept whatever the run did. One with a context made new for
/// each run is kept only when this run ended well and left nothing behind: no job still waiting (a promise it
/// did not wait for would go on in the next run), and its memory back near where it began (`Engine::tidy`).
fn engine(name: &str, main: &Prepared, modules: &[(String, Prepared)], req: &str, clock: &Clock, memory: usize, host: &mut Host<'_>) -> Result<String, String> {
    let kept = ENGINE.with(|e| e.borrow_mut().take()).and_then(|mut kept| kept.tidy().then_some(kept));
    let mut engine = match kept {
        Some(kept) => kept,
        None => {
            let mut made = Engine::new()?;
            made.tidy();
            made
        }
    };
    let ctx = engine.ready.take().ok_or("启动运行环境失败。")?;
    engine.runs += 1;
    let rt = &engine.rt;
    // The run's room, over what the engine holds already.
    rt.set_memory_limit(engine.held + memory);
    if let Some(kept) = &engine.kept {
        // The limit above counts what is in use. What was in use and is not any more stays with the engine until
        // the memory is put back, for blocks of the same size only: chunks up to four times the limit, and past
        // them blocks of their own for a script that goes from size to size (`Heap::bound`).
        // SAFETY: the engine is not at work.
        unsafe { (*kept.heap.get()).bound(4 * (engine.held + memory)) };
        // The memory comes back with the threshold it was kept with, a little over what the engine holds: a run
        // that makes much would stop to look for circles each time what it holds grew by half, all the way up (an
        // engine whose contexts are made new keeps the highest threshold any run of its reached). Nothing a run
        // leaves outlives it here, so circles are looked for once half the run's room is in use, not before.
        rt.set_gc_threshold(engine.held + memory / 2);
    }
    let ticking = clock.clone();
    rt.set_interrupt_handler(Some(Box::new(move || ticking.stops())));
    let hosting = Hosting::new(host);
    let out = {
        ctx.with(|ctx| {
            let inner = || -> rquickjs::Result<String> {
                // What the function imports is handed over by name, each before its importers; the engine has no
                // loader of its own, so a name not among these is found nowhere.
                for (file, made) in modules {
                    declare(&ctx, file, made)?;
                }
                let (module, loaded) = declare(&ctx, name, main)?.eval()?;
                loaded.finish::<rquickjs::Value>()?;
                let handler: rquickjs::Value = module.get("default")?;
                if !handler.is_function() {
                    return Err(rquickjs::Exception::throw_type(&ctx, "函数文件要有默认导出：export default function (req) { … }"));
                }
                let start: Function = ctx.globals().get("__run")?;
                // Reading the request in is not the script running: a large body takes a while.
                let reading = Instant::now();
                let req = ctx.json_parse(req)?;
                clock.wait(reading.elapsed());
                let promise: Promise = start.call((handler, req))?;
                promise.finish::<String>()
            };
            inner().map_err(|e| explain(&ctx, e))
        })
    };
    drop(hosting);
    rt.set_interrupt_handler(None);
    // Memory put back holds nothing of the run, however it ended: a job left waiting, what it took and did not give
    // back, a script stopped half way are all in bytes that are written over. (A panic in the host does not come
    // by here: the engine goes with it.)
    if engine.kept.is_some() || (out.is_ok() && !rt.is_job_pending()) {
        engine.spent = Some(ctx);
        ENGINE.with(|e| *e.borrow_mut() = Some(engine));
    }
    out
}

/// The definition a function works against: what is live, or in a trial run what the drafts say.
fn def_of(conn: &Connection, name: &str, dry: bool) -> Result<CollectionDef, String> {
    if dry { changes::effective_def(conn, name) } else { changes::live_def(conn, name) }
}

fn db(e: crate::db::Error) -> String {
    format!("读取数据库失败：{e}")
}

fn id_of(v: &Value) -> Result<i64, String> {
    v.as_i64().ok_or_else(|| format!("记录的编号要是整数，收到的是 {v}。"))
}

/// A live record as a data call finds it.
struct Live {
    text: String,
    draft: Option<String>,
    version: i64,
    updated_at: String,
}

/// A live record of `def`: its live copy, its draft, its version and when it last changed.
fn stored(conn: &Connection, def: &CollectionDef, id: i64) -> Result<Option<Live>, String> {
    conn.query_row(
        "SELECT published, draft, version, updated_at FROM records WHERE id = ?1 AND collection = ?2 AND published IS NOT NULL",
        params![id, def.name],
        |r| Ok(Live { text: r.get(0)?, draft: r.get(1)?, version: r.get(2)?, updated_at: r.get(3)? }),
    )
    .optional()
    .map_err(db)
}

/// A record of `def` as the drafts have it (its draft, else its live copy), for a trial run's `get`.
fn drafted(conn: &Connection, def: &CollectionDef, id: i64) -> Result<Option<Live>, String> {
    conn.query_row(
        "SELECT coalesce(draft, published), draft, version, updated_at FROM records WHERE id = ?1 AND collection = ?2 AND coalesce(draft, published) IS NOT NULL AND draft_deleted = 0",
        params![id, def.name],
        |r| Ok(Live { text: r.get(0)?, draft: r.get(1)?, version: r.get(2)?, updated_at: r.get(3)? }),
    )
    .optional()
    .map_err(db)
}

/// The arguments of `members.create(data)` and `members.setPassword(id, password)` with the password replaced by
/// its hash, as `data_call` takes them: `[data, hash]` and `[id, hash]`. Whatever else the script put second is
/// dropped: a hash never comes from the script.
fn hashed(op: &str, args: Value) -> Result<Value, String> {
    let password = if op == "create_member" { &args[0]["password"] } else { &args[1] };
    let hash = crate::members::password_to_set(password.as_str().ok_or("密码要是一段文字。")?)?;
    Ok(json!([args[0], hash]))
}

/// One data call from the script. Writes are live at once, checked like any write, and recorded under `actor`.
/// `timer`: the environment called it, not someone on the site. A trial run (`dry`) reads the drafts, as the
/// site will be once they are published.
#[allow(clippy::too_many_arguments)]
/// `accounts`: whose accounts the function's surface takes (`ends::accounts_at`): the only ones it can make, read
/// or change; any other is nobody to it. `mark`: what is added to the note of each write (an assistant's call).
/// `defs`: the definitions this run has read so far, by collection (nothing a run does changes one).
fn data_call(conn: &Connection, sys: &crate::System, op: &str, args: &Value, dry: bool, actor: &str, owner: Option<i64>, timer: bool, accounts: &str, mark: &str, defs: &mut std::collections::HashMap<String, CollectionDef>) -> Result<Value, String> {
    // Members are not a collection. Who a member is stays theirs; the attributes a builder gave them are what a
    // function may set, under the checks of the admin's `set_member_data`.
    // Handing accounts out is a function's to do as well (a staff screen): making one, a new password for someone
    // who forgot theirs, turning one off and on again. Who may ask for that is the function's to decide.
    // The password of both comes hashed already (`hashed`), in the place the script put the password.
    // Signing in and out, for a back end whose front end asks it to (`members.login`): the site's own login's
    // limits, and the accounts the function's surface takes.
    if op == "member_login" {
        let text = |i: usize, what: &str| args[i].as_str().filter(|s| !s.is_empty()).ok_or_else(|| format!("members.login(账号, 密码)：{what}要是一段文字。"));
        let (account, password) = (text(0, "账号")?, text(1, "密码")?);
        let (token, m) = crate::members::login_for_function(conn, account, password, args[2].as_str().unwrap_or_default(), accounts)?;
        return Ok(json!({ "token": token, "member": crate::members::member_json(&m) }));
    }
    if op == "member_logout" {
        if let Some(token) = args[0].as_str() {
            crate::members::logout(conn, token);
        }
        return Ok(Value::Null);
    }
    if op == "member_session" {
        let found = args[0].as_str().and_then(|t| crate::members::from_token(conn, t)).and_then(|m| m.on(accounts));
        return Ok(found.map_or(Value::Null, |m| crate::members::member_json(&m)));
    }
    if op == "member_list" {
        let o = &args[0];
        return crate::members::list_people(conn, accounts, o["tag"].as_str(), o["status"].as_str(), o["q"].as_str(), o["limit"].as_i64().unwrap_or(50), o["offset"].as_i64().unwrap_or(0));
    }
    if op == "create_member" {
        let id = crate::members::create(conn, &args[0], args[1].as_str().unwrap_or_default(), accounts)?;
        return Ok(crate::members::by_id(conn, id).map_or(Value::Null, |m| crate::members::member_json(&m)));
    }
    if matches!(op, "member" | "set_member" | "set_member_password" | "set_member_status" | "delete_member") {
        let id = args[0].as_i64().ok_or_else(|| format!("会员的编号要是整数，收到的是 {}。", args[0]))?;
        // Another surface's account is nobody here, said as one that is not there at all.
        if crate::members::any_by_id(conn, id).is_none_or(|m| m["end"] != accounts) {
            return match op {
                "member" => Ok(Value::Null),
                _ => Err(format!("没有编号为 {id} 的用户。")),
            };
        }
        match op {
            "set_member" => {
                crate::members::set_data(conn, id, &args[1])?;
            }
            "set_member_password" => crate::members::set_password(conn, id, args[1].as_str().unwrap_or_default())?,
            // For good: the answer is who went.
            "delete_member" => return crate::members::delete(conn, id),
            "set_member_status" => {
                crate::members::set_status(conn, id, args[1].as_str().ok_or("status 只能是 active 或 disabled。")?)?;
                // A disabled member is not found by `members.get`: this answer is how the function sees them.
                return Ok(crate::members::any_by_id(conn, id).unwrap_or(Value::Null));
            }
            _ => {}
        }
        return Ok(crate::members::by_id(conn, id).map_or(Value::Null, |m| crate::members::member_json(&m)));
    }
    let collection = args[0].as_str().ok_or("第一个参数是集合的名字。")?;
    let def: &CollectionDef = match defs.entry(collection.to_string()) {
        std::collections::hash_map::Entry::Occupied(known) => known.into_mut(),
        std::collections::hash_map::Entry::Vacant(new) => new.insert(def_of(conn, collection, dry)?),
    };
    match op {
        "query" => {
            let o = &args[1];
            let q = query::Query {
                filters: o.get("filter").filter(|f| !f.is_null()).map(|f| query::parse_filter(def, f)).transpose()?.unwrap_or_default(),
                status: vec![],
                sort: o["sort"].as_str().map(|s| match s.strip_prefix('-') {
                    Some(f) => (f.to_string(), true),
                    None => (s.to_string(), false),
                }),
                limit: o["limit"].as_i64().unwrap_or(20),
                offset: o["offset"].as_i64().unwrap_or(0),
                owner: o["owner"].as_i64(),
                search: o["search"].as_str().map(String::from),
                rule: None,
                ids: None,
                scan: false,
            };
            let item = query::Row::item;
            // `total: false`: no count, only whether more come after this page.
            if o["total"] == json!(false) {
                let (rows, more) = query::page(conn, def, &q, !dry)?;
                return Ok(json!({ "items": rows.into_iter().map(item).collect::<Vec<_>>(), "more": more }));
            }
            let (rows, total) = query::run(conn, def, &q, !dry)?;
            let more = q.offset + (rows.len() as i64) < total;
            Ok(json!({ "items": rows.into_iter().map(item).collect::<Vec<_>>(), "total": total, "more": more }))
        }
        "aggregate" => {
            let o = &args[1];
            let names = |key: &str| o[key].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect::<Vec<_>>();
            let q = query::Query {
                filters: o.get("filter").filter(|f| !f.is_null()).map(|f| query::parse_filter(def, f)).transpose()?.unwrap_or_default(),
                status: vec![],
                sort: None,
                limit: 1,
                offset: 0,
                owner: o["owner"].as_i64(),
                search: o["search"].as_str().map(String::from),
                rule: None,
                ids: None,
                scan: false,
            };
            let size = |k: &str| o[k].as_u64().map(|n| n as usize);
            let t = query::Totals { group_by: o["group_by"].as_str().map(String::from), sum: names("sum"), avg: names("avg"), min: names("min"), max: names("max"), group_limit: size("group_limit"), group_offset: size("group_offset") };
            query::totals(conn, def, &q, !dry, &t)
        }
        "get" => Ok(match if dry { drafted(conn, def, id_of(&args[1])?)? } else { stored(conn, def, id_of(&args[1])?)? } {
            Some(live) => {
                let mut item = project(def, &serde_json::from_str(&live.text).unwrap_or(Value::Null));
                item["id"] = args[1].clone();
                item["_version"] = json!(live.version);
                item["_updated_at"] = json!(query::iso(&live.updated_at));
                item
            }
            None => Value::Null,
        }),
        "create" => {
            // `{owner: id}`: the records are that member's, as if they had added them (a note to them, their copy).
            let owner = match &args[2]["owner"] {
                Value::Null => owner,
                v => {
                    let id = v.as_i64().ok_or_else(|| format!("owner 是会员的编号，一个整数，收到的是 {v}。"))?;
                    crate::members::by_id(conn, id).ok_or_else(|| format!("没有编号为 {id} 的会员。"))?;
                    Some(id)
                }
            };
            let many = args[1].as_array();
            // A list is many records in one data call, all of them or none, each checked as if the ones before it
            // were written: the checks of them all first, then the writes together. The first refused is named.
            let list = many.map_or(std::slice::from_ref(&args[1]), Vec::as_slice);
            if def.single && (list.len() > 1 || changes::record_count(conn, collection)? > 0) {
                return Err(format!("集合“{collection}”是单例集合，只能有一条记录：已经有了就用 db.update 改它。"));
            }
            let (mut docs, mut refused) = (Vec::with_capacity(list.len()), None);
            for data in list {
                let doc = normalize(def, &json!({}), data).and_then(|d| fill_defaults(def, d)).map(|d| access::clean(def, d));
                match doc.and_then(|doc| crate::media::check_fields(sys, def, data).map(|()| doc)) {
                    Ok(doc) => docs.push(doc),
                    Err(e) => {
                        refused = Some((docs.len(), e));
                        break;
                    }
                }
            }
            if let Some((i, e)) = access::check_new(conn, def, &docs)?.or(refused) {
                return Err(if many.is_some() { format!("第 {} 条：{e}", i + 1) } else { e });
            }
            if many.is_none() {
                return access::insert_live(conn, def, &docs, owner, !timer, actor, &format!("函数写入{mark}")).map(|ids| json!(ids[0]));
            }
            // The savepoint around a data call is kept whatever the call answers: a list's writes need one of their own.
            let all = conn.savepoint("hc_fn_many").map_err(db)?;
            let ids = access::insert_live(conn, def, &docs, owner, !timer, actor, &format!("函数写入{mark}"))?;
            all.release().map_err(db)?;
            Ok(json!(ids))
        }
        "update" => {
            let id = id_of(&args[1])?;
            let Live { text, draft, .. } = stored(conn, def, id)?.ok_or_else(|| format!("集合“{collection}”里没有线上的记录 {id}。"))?;
            let old: Value = serde_json::from_str(&text).map_err(|e| format!("记录 {id} 的内容已损坏：{e}"))?;
            let doc = access::clean(def, normalize(def, &old, &args[2])?);
            crate::media::check_fields(sys, def, &args[2])?;
            // `db.update(collection, id, data, { version })`: refused when the record moved on since that version.
            access::write_live(conn, def, id, &text, draft.as_deref(), &args[2], &doc, args[3]["version"].as_i64(), actor, &format!("函数修改{mark}")).map_err(|(_, e)| e)?;
            Ok(json!(id))
        }
        "delete" => {
            let id = id_of(&args[1])?;
            let Live { text, .. } = stored(conn, def, id)?.ok_or_else(|| format!("集合“{collection}”里没有线上的记录 {id}。"))?;
            access::remove_live(conn, def, id, &text, actor, &format!("函数删除{mark}")).map_err(|(_, e)| e)?;
            Ok(json!(id))
        }
        other => Err(format!("没有叫 db.{other} 的操作。")),
    }
}

/// `crypto.*`: the few things a script cannot do well by itself. Text is read as UTF-8, digests come back as
/// lower-case hex, and random bytes are the operating system's.
fn crypto(args: &Value) -> Result<Value, String> {
    use rand::RngCore;
    use sha2::{Digest, Sha256};
    let op = args[0].as_str().unwrap_or_default();
    // Not coerced: `undefined` taken for the text "undefined" would compare equal to another missing value.
    let text = |i: usize| args[i].as_str().map(str::as_bytes).ok_or_else(|| format!("crypto.{op} 的参数要是字符串，收到的是 {}。", args[i]));
    let random = |n: usize| {
        let mut bytes = vec![0u8; n];
        rand::rngs::OsRng.fill_bytes(&mut bytes);
        bytes
    };
    Ok(json!(match op {
        "uuid" => {
            let mut b = random(16);
            (b[6], b[8]) = (b[6] & 0x0f | 0x40, b[8] & 0x3f | 0x80);
            let h = hex::encode(b);
            format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
        }
        "random" => match args[1].as_u64() {
            Some(n @ 1..=64) => hex::encode(random(n as usize)),
            _ => return Err(format!("crypto.random(n) 的 n 是要几个字节：1 到 64 的整数，收到的是 {}。", args[1])),
        },
        "sha256" => hex::encode(Sha256::digest(text(1)?)),
        "qr" => crate::channels::qr_svg(args[1].as_str().unwrap_or_default())?,
        "hmac" => hex::encode(crate::hooks::hmac(text(1)?, text(2)?)),
        // Their digests are compared, every byte of them: the time taken says nothing of where two texts differ.
        "equal" => {
            let (a, b) = (Sha256::digest(text(1)?), Sha256::digest(text(2)?));
            return Ok(json!(a.iter().zip(&b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0));
        }
        other => return Err(format!("没有叫 crypto.{other} 的操作。")),
    }))
}

/// Runs the function in `source` (the site file `name`) for one request. `dry`: a trial run against the drafts'
/// definitions that keeps nothing it writes. `uploads`: where uploaded files are, for the media fields it writes.
/// A live run that asks to call a service before it has written anything stops there (`Again::OnReader`): the
/// writer is not held while a service is waited for. A trial run (`dry`) sends nothing to a service and signs
/// nothing for real: a draft reaches nothing outside before a person publishes it.
pub fn run(conn: &Connection, sys: &crate::System, name: &str, source: &str, call: &Call, dry: bool) -> Outcome {
    let mode = if dry { Mode::Preview } else { Mode::Live };
    run_as(conn, sys, load(conn, mode, name, source), call, if dry { How::Draft } else { How::Live }, None, None, None)
}

/// A live `run`, or with `on` a `run_reading`, that writes `then` in the run's own commit when it ends well at the
/// writer (what a timer's run comes to).
pub(crate) fn run_then(conn: &Connection, sys: &crate::System, name: &str, source: &str, call: &Call, on: Option<&OnReader<'_>>, then: Then) -> Outcome {
    run_as(conn, sys, load(conn, Mode::Live, name, source), call, How::Live, on, None, then)
}

/// What the caller of a run writes in the run's own commit when it ends well at the writer, given how it ended:
/// one flush for the two. Not asked of a run that only read on a reader, nor of one that failed.
pub type Then<'a> = Option<&'a dyn Fn(&Connection, &Outcome) -> crate::db::Result<()>>;

/// Several trial runs as one (`trial_requests`): what one writes the next one reads, in the environment's data
/// (the caller's savepoint, undone when it is done) and in the system's own when that is a SQLite file (this copy
/// of it, thrown away with the chain). On a server each run starts from the live data again: what the one before
/// wrote there was undone, its locks with it (`appdata::Own::finish`). Nothing of it is kept.
#[derive(Default)]
pub(crate) struct Chain {
    app: std::cell::RefCell<Option<crate::appdata::Draft>>,
    /// A run of it used its system's own database on a server.
    apart: std::cell::Cell<bool>,
}

/// A live run that keeps nothing: the published function against the live data, as it would go at this moment,
/// with everything it writes undone and nothing sent to an outside service (as in a trial run). What a member's
/// assistant shows that member before they approve a change. Unlike a trial run (`run` with `dry`) it reads no
/// draft: a member is never shown what is not published.
pub fn rehearse(conn: &Connection, sys: &crate::System, found: Result<Arc<Loaded>, String>, call: &Call) -> Outcome {
    run_as(conn, sys, found, call, How::Rehearse, None, None, None)
}

/// How a run goes about it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum How {
    /// What is published, kept.
    Live,
    /// A trial against the drafts: nothing kept, nothing sent outside.
    Draft,
    /// What is published, with nothing kept and nothing sent outside (`rehearse`).
    Rehearse,
}

/// `run` on a reader, beside other runs: a run that only reads needs no turn at the writer. One that asks to write
/// is stopped there, having written nothing (`Again::AtWriter`): it is to be run again at the writer. Unless it has
/// called a service by then (it is not run again: the service would be asked twice), or `at_once`: then it moves
/// to the writer, takes its turn there, and goes on, reading and writing there from then on.
pub fn run_reading(conn: &Connection, sys: &crate::System, name: &str, source: &str, call: &Call, on: &OnReader<'_>) -> Outcome {
    run_as(conn, sys, load(conn, Mode::Live, name, source), call, How::Live, Some(on), None, None)
}

/// A run of a function already loaded (`live`, `load`): `run`, or with `reading`, `run_reading`.
pub fn run_found(conn: &Connection, sys: &crate::System, found: Result<Arc<Loaded>, String>, call: &Call, dry: bool, reading: Option<&OnReader<'_>>) -> Outcome {
    run_as(conn, sys, found, call, if dry { How::Draft } else { How::Live }, reading, None, None)
}

/// A function file as a run takes it: made ready with everything it imports (each before whatever imports it), and
/// the limits its system sets (`appdata::run_limits`). Read as `mode` sees them.
pub struct Loaded {
    pub name: String,
    main: Prepared,
    modules: Vec<(String, Prepared)>,
    time: Option<Duration>,
    calls: Option<u32>,
}

/// The function file `name` (its content `source`) loaded as a run takes it.
pub fn load(conn: &Connection, mode: Mode, name: &str, source: &str) -> Result<Arc<Loaded>, String> {
    let (time, calls) = crate::appdata::run_limits(conn, mode == Mode::Live);
    let main = prepared(name, source)?;
    let modules = gather_made(conn, mode, name, &main.imports, None)?;
    Ok(Arc::new(Loaded { name: name.to_string(), main, modules, time, calls }))
}

/// The live functions of one system as `live` last loaded them, by address; its live 端 as a call's door last read
/// them (`Look::ends`); the largest request body its functions take (`appdata::max_body`) as last read; and how
/// many of its runs hold one of the server's threads now (`calls::run_live`).
#[derive(Default)]
pub struct Kept {
    found: std::sync::Mutex<std::collections::HashMap<(String, bool), Found>>,
    ends: std::sync::Mutex<Option<(EndsFrom, Arc<Vec<crate::ends::End>>)>>,
    pub max_body: crate::cache::Recent<usize>,
    pub running: AtomicUsize,
}

/// What an address was found to be: the counters it was read under (`epochs`, keys and their sum), and the
/// function, if any, with what loading it said.
#[derive(Clone)]
struct Found {
    keys: Vec<String>,
    sum: i64,
    loaded: Option<Result<Arc<Loaded>, String>>,
}

/// Addresses kept for one system: past this many, what was learnt is learnt again.
const MAX_KEPT: usize = 10_000;

impl Kept {
    /// Forgets every function and the 端 (after a restore swaps the database under it: its counters may count from
    /// anywhere).
    pub fn clear(&self) {
        self.found.lock().unwrap_or_else(|e| e.into_inner()).clear();
        *self.ends.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

/// What the live 端 are read from (`ends::load`): the counter of the published settings, which moves whenever one
/// of them is published, the 端 among them (`cache::TRIGGERS`); and the two site settings it reads besides, which no
/// counter counts, compared as they are: whether the system has one list of people (`accounts`), and that list.
#[derive(Clone, PartialEq)]
struct EndsFrom(i64, Option<String>, Option<String>);

/// One look, in the view a call reads in, at what its door and its function were read from (`calls::admit`): the
/// counters of the function kept for its address, and what the live 端 are read from (`EndsFrom`). One small
/// question for both, in place of reading the 端 and their people again and asking the function's counters apart.
pub struct Look {
    /// The function kept for the address.
    held: Option<Found>,
    /// The sum of those counters now, and what the 端 are read from now; `None` when the look failed, and then
    /// each is read again.
    now: Option<(i64, EndsFrom)>,
}

/// `Look` at what a call to the live function at `path` meets first.
pub fn look(conn: &Connection, kept: &Kept, path: &str) -> Look {
    let held = kept.found.lock().unwrap_or_else(|e| e.into_inner()).get(&(path.to_string(), false)).cloned();
    let keys: &[String] = held.as_ref().map_or(&[], |h| &h.keys);
    let sql = format!(
        "SELECT (SELECT total(n) FROM epochs WHERE key IN ({})), (SELECT total(n) FROM epochs WHERE key = 'settings'),
         (SELECT value FROM site_settings WHERE key = 'accounts'), (SELECT value FROM site_settings WHERE key = 'people')",
        vec!["?"; keys.len()].join(",")
    );
    let now = conn
        .query_row(&sql, crate::db::params_from_iter(keys), |r| Ok((r.get::<_, f64>(0)? as i64, EndsFrom(r.get::<_, f64>(1)? as i64, r.get(2)?, r.get(3)?))))
        .ok();
    Look { held, now }
}

impl Look {
    /// The live 端 (`ends::load`): those kept, while what they were read from is what the look found; else read
    /// again, after the look, and kept under it, so never kept under a look newer than they are.
    pub fn ends(&self, conn: &Connection, kept: &Kept) -> Arc<Vec<crate::ends::End>> {
        let Some((_, from)) = &self.now else { return Arc::new(crate::ends::load(conn, false)) };
        if let Some((was, ends)) = &*kept.ends.lock().unwrap_or_else(|e| e.into_inner()) {
            if was == from {
                return ends.clone();
            }
        }
        let ends = Arc::new(crate::ends::load(conn, false));
        *kept.ends.lock().unwrap_or_else(|e| e.into_inner()) = Some((from.clone(), ends.clone()));
        ends
    }

    /// The function at `path`, as `live` finds it: the one kept, while its counters sum to what they did.
    pub fn live(self, conn: &Connection, kept: &Kept, path: &str) -> Option<Result<Arc<Loaded>, String>> {
        match (self.held, self.now) {
            (Some(held), Some((now, _))) if held.sum == now => held.loaded,
            (_, Some(_)) => found_live(conn, kept, path, false),
            (_, None) => live(conn, kept, path, false),
        }
    }
}

/// The sum of the counters `keys` (`cache::TRIGGERS`): each moves on whenever the published state it counts changes,
/// in the same transaction, and never back, so the sum moves when any of them does.
fn counted(conn: &Connection, keys: &[String]) -> Result<i64, String> {
    let marks = vec!["?"; keys.len()].join(",");
    conn.query_row(&format!("SELECT total(n) FROM epochs WHERE key IN ({marks})"), crate::db::params_from_iter(keys), |r| r.get::<_, f64>(0))
        .map(|n| n as i64)
        .map_err(db)
}

/// The published function that answers `path` (`find`), loaded as a run takes it (`load`): `None` when none does.
/// Kept for the system (`kept`) until something it was read from is published again: which file answers (any
/// function file published or taken down moves `routes`), its content and what it imports (`f:` each), and the
/// system's settings (`appdata::SETTINGS`). So a run that finds it kept asks the database one small question in
/// place of reading every file again. Asked on the connection the run is on, in the view it reads in.
pub fn live(conn: &Connection, kept: &Kept, path: &str, private: bool) -> Option<Result<Arc<Loaded>, String>> {
    let at = (path.to_string(), private);
    let held = kept.found.lock().unwrap_or_else(|e| e.into_inner()).get(&at).map(|f| (f.keys.clone(), f.sum, f.loaded.clone()));
    if let Some((keys, sum, loaded)) = held {
        if counted(conn, &keys).is_ok_and(|now| now == sum) {
            return loaded;
        }
    }
    found_live(conn, kept, path, private)
}

/// `live` when what it kept is not to be had: the function found and loaded, and kept.
fn found_live(conn: &Connection, kept: &Kept, path: &str, private: bool) -> Option<Result<Arc<Loaded>, String>> {
    let at = (path.to_string(), private);
    // The counters and the files are read in one view, so what is kept is never newer than the counters it is kept
    // under.
    let view = if conn.in_transaction() { None } else { conn.savepoint("hc_fn_look").ok() };
    let loaded = find(conn, Mode::Live, path, private).map(|(name, source)| load(conn, Mode::Live, &name, &source));
    let mut keys = vec!["routes".to_string(), format!("f:{}", crate::appdata::SETTINGS)];
    if let Some(Ok(l)) = &loaded {
        keys.extend(std::iter::once(&l.name).chain(l.modules.iter().map(|(file, _)| file)).map(|file| format!("f:{file}")));
    }
    // What failed to load is not kept: the reason is read again each time, as it may lie in a draft being fixed.
    if let (Some(Ok(_)) | None, Ok(sum)) = (&loaded, counted(conn, &keys)) {
        let mut found = kept.found.lock().unwrap_or_else(|e| e.into_inner());
        if found.len() >= MAX_KEPT {
            found.clear();
        }
        found.insert(at, Found { keys, sum, loaded: loaded.clone() });
    }
    drop(view);
    loaded
}

#[allow(clippy::too_many_arguments)]
fn run_as(conn: &Connection, sys: &crate::System, loaded: Result<Arc<Loaded>, String>, call: &Call, how: How, reading: Option<&OnReader<'_>>, chain: Option<&Chain>, then: Then) -> Outcome {
    // `dry`: the drafts are what it reads. `trial`: nothing it does counts.
    let (dry, trial) = (how == How::Draft, how != How::Live);
    let loaded = match loaded {
        Ok(l) => l,
        Err(e) => return Outcome { status: 500, error: Some(e), ..Default::default() },
    };
    let name = loaded.name.as_str();
    // What the run writes is kept or undone as one; a write that fails undoes only itself, so the script can carry on.
    // With no transaction around it the run is one of its own, and on SQLite that takes the write lock before the
    // script starts, while waiting for another process that is writing is still possible: SQLite refuses at once
    // a run that has read and then wants to write while one is (`Connection::wait_for_writers`). The clock starts
    // after: waiting is not running.
    let whole = conn.savepoint("hc_fn");
    // The system's own limits (`appdata::run_limits`); a route's time is that route's.
    let limit = call.time.or(loaded.time).unwrap_or(TIME);
    let most_calls = loaded.calls.unwrap_or(MAX_CALLS);
    let clock = Clock { cut: call.batch.filter(|b| b.joined).map(|b| b.began + crate::systems::BUDGET), ..Clock::new(limit) };
    let started = clock.started;
    let failed = |error: String, logs: Vec<String>| Outcome { status: 500, logs, error: Some(error), ms: started.elapsed().as_millis() as u64, ..Default::default() };
    let whole = match whole {
        Ok(s) => s,
        Err(e) => return failed(db(e), vec![]),
    };
    let query: serde_json::Map<String, Value> = call.query.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
    // Writing the request out for the script is not the script running either (`engine` reads it in likewise).
    let writing = Instant::now();
    let files: Vec<Value> = call.files.iter().enumerate().map(|(i, f)| json!({ "field": f.field, "name": f.name, "type": f.kind, "size": f.bytes.len(), "handle": i })).collect();
    let mut req = json!({ "method": call.method, "path": call.path, "query": query, "body": call.body, "member": call.member, "headers": call.headers, "cookies": call.cookies, "files": files, "raw": call.raw, "ip": call.ip, "timer": call.timer, "assistant": call.assistant, "params": call.params, "wait": call.wait, "turn": call.turn });
    if let Some(on) = &call.socket {
        for key in ["event", "args", "socket"] {
            req[key] = on[key].clone();
        }
    }
    let req = req.to_string();
    clock.wait(writing.elapsed());
    let owner = call.member.as_ref().and_then(|m| m["id"].as_i64());
    let actor = format!("fn:{}", name.rsplit_once('.').map_or(name, |(stem, _)| stem));
    // What an assistant's call writes says so in its history: whose assistant, and that they approved it.
    let mark = match (call.assistant, owner) {
        (true, Some(id)) => format!("（会员 #{id} 的助理代办，本人同意）"),
        _ => String::new(),
    };

    // The system's own database (`appdata::Own`): a connection of the run's own, taken at its first `sql` and held
    // to its end, what the run writes there kept or undone with the rest of it. A preview's trial uses the drafts'
    // version of it (`appdata::draft`); in a chain of trials, the one the run before this one wrote to.
    // At the writer the write lock is taken first unless the run may be run again (`Call::rerun`) should what it read
    // change under it.
    // On a reader the run is not run again once it may move to the writer itself (`at_once`).
    let mut own = crate::appdata::Own::new(sys, name, dry, chain.and_then(|c| c.app.borrow_mut().take()), reading.map_or(!call.rerun, |on| on.at_once));
    // Room for what the request brought, several times over (as text, parsed, as bytes), besides the run's own.
    let memory = MEMORY + 6 * (call.bytes.len() + call.files.iter().map(|f| f.bytes.len()).sum::<usize>());
    // The writer a run on a reader moves to, and its part of the run there: declared first, dropped last.
    let writer: std::cell::OnceCell<Option<crate::Writer<'_>>> = std::cell::OnceCell::new();
    let mut moved: Option<crate::db::Savepoint<'_>> = None;
    // Where its keys open: the data folder's own key.
    let data_dir = sys.home.as_path();
    let accounts_of: std::cell::OnceCell<String> = std::cell::OnceCell::new();
    // The definitions it has read, as the connection it is on has them (`data_call`).
    let mut defs = std::collections::HashMap::new();
    let (mut logs, mut calls, mut told, mut wrote, mut asked, mut again) = (call.second.map(String::from).into_iter().collect::<Vec<_>>(), 0, 0, false, 0, Again::No);
    // It did what a run in a batch may not (`ALONE`).
    let mut alone = false;
    // Whether the system's content lives in its own database, asked at its first write of a record. Not known is
    // taken as yes: its records are looked for in the outbox at its end, and there are none.
    let content_moved = std::cell::OnceCell::new();
    let not_in_batch = |op: &str| ALONE.contains(&op);
    // What it signalled, sent once it is kept; and the wrong passwords its logins met, counted again if it is not.
    let mut signals: Vec<Signal> = vec![];
    let mut refused_logins: Vec<(String, String)> = vec![];
    // Why the server ended the run itself (`halt`), when it did.
    let mut stopped: Option<String> = None;
    let result = {
        let mut host = |ask: Ask| -> String {
            match ask {
                Ask::Log(line) => {
                    if logs.len() < MAX_LOG_LINES {
                        logs.push(line.chars().take(500).collect());
                    }
                    String::new()
                }
                // A run the server has ended is told nothing more.
                Ask::Data(..) if stopped.is_some() => ENDED.into(),
                // In a batch past its time, or asking what a batch may not do: undone, run again alone.
                Ask::Data(op, _) if clock.cut() || (clock.cut.is_some() && not_in_batch(op.as_str())) => {
                    alone |= not_in_batch(op.as_str());
                    again = Again::Alone;
                    halt(&mut stopped, &clock, CUT.to_string())
                }
                Ask::Data(op, args) => {
                    alone |= not_in_batch(op.as_str());
                    let moved_here = (RECORDS.contains(&op.as_str()) || op == "sql") && *content_moved.get_or_init(|| crate::owncoll::moved::is_moved(conn).unwrap_or(true));
                    if op == "sql" && moved_here {
                        own.watch_log();
                    }
                    // The system's own database needs no turn at the writer: each run has a connection of its own
                    // there (`appdata::Own`). A run that holds a write there and then moves to the writer may meet a
                    // run at the writer that waits for that write: the one at the writer gives up when its time is up.
                    // Where the system's content is there too, data.db takes in what `sql` writes (`moved::take_in`),
                    // at the writer: a run that is not run again goes there before its `sql`, the rest once it wrote.
                    if WRITES.contains(&op.as_str()) || (op == "sql" && moved_here && own.locks_first()) {
                        if let (Some(on), None) = (reading, writer.get()) {
                            if asked == 0 && !on.at_once {
                                wrote = true;
                                again = Again::AtWriter;
                                return halt(&mut stopped, &clock, "这次运行要写数据，换到写入的连接上重新运行。".to_string());
                            }
                            // Waiting for its turn at the writer is not running, as before a run starts. Its own
                            // database's locks are let go of first, when it has written nothing there; when it has
                            // (or the database cannot say), a run at the writer may be waiting for that write: then
                            // it waits no longer than its time, and the wait is on its clock.
                            let holds = own.pause();
                            let waited = Instant::now();
                            let Some(got) = (on.writer)(holds.then(|| clock.deadline())) else {
                                return halt(&mut stopped, &clock, too_long());
                            };
                            let taken = match writer.get_or_init(|| got) {
                                Some(w) => w.savepoint("hc_fn").map(Some),
                                // The connection it is on is the writer. A deadline left on it from before a wait
                                // for a service is past by now, and is not what this wait is counted by.
                                None => conn.stop_at(None).map(|()| None),
                            };
                            if !holds {
                                clock.wait(waited.elapsed());
                            }
                            match taken {
                                Ok(s) => moved = s,
                                Err(e) => return halt(&mut stopped, &clock, db(e)),
                            }
                            // The writer may have had a definition published since the reader's snapshot.
                            defs.clear();
                        }
                        wrote = true;
                    }
                    // Where it reads and writes: the writer, once it has moved there.
                    let at: &Connection = writer.get().and_then(Option::as_deref).unwrap_or(conn);
                    // What its `sql` wrote there since, before anything else: its `db` calls read those rows.
                    if op != "sql" && content_moved.get() == Some(&true) && !at.read_only() {
                        if let Some(app) = own.taken() {
                            // It changed a collection's rows: a run that writes (`calls::learn`), whatever `ahead`
                            // says at its end, which this clears.
                            wrote = true;
                            if let Err(e) = crate::owncoll::moved::take_in(at, app, clock.deadline()) {
                                if e.settle {
                                    sys.catch_up_soon();
                                }
                                return halt(&mut stopped, &clock, e.said);
                            }
                        }
                    }
                    let inside = at.in_transaction();
                    // `crypto` reads and writes nothing, and a service's requests have a limit of their own.
                    calls += u32::from(op != "crypto" && op != "service");
                    let out = if calls > most_calls {
                        Err(format!("这次运行读写数据超过了 {most_calls} 次：把查询合并，或者在 {} 的 run.calls 里把上限调大。", crate::appdata::SETTINGS))
                    } else if op == "sql" {
                        let out = own.sql(at, &args, clock.deadline());
                        // It read its own tables without their write lock, and another run wrote them before it came
                        // to write: run again from the start, the lock taken first, where nothing was sent outside.
                        if own.stale() && asked == 0 && reading.map_or(call.rerun, |on| !on.at_once) {
                            wrote = true;
                            again = Again::AtWriter;
                            return halt(&mut stopped, &clock, "这次运行读过的数据被别的运行改了，换到写入的连接上重新运行。".to_string());
                        }
                        // It changed a collection's rows there: data.db is to take them in, at the writer (above). On
                        // a reader it moves there; either way it is a run that writes, as the server learns
                        // (`calls::learn`). At the writer that is asked once, at the end (below): on a server the
                        // log there is read then, not after every statement (`Own::ahead`).
                        if moved_here && at.read_only() && own.ahead() {
                            wrote = true;
                            if writer.get().is_none() && asked == 0 && reading.is_some_and(|on| !on.at_once) {
                                again = Again::AtWriter;
                                return halt(&mut stopped, &clock, "这次运行写了系统自己的数据库，换到写入的连接上重新运行。".to_string());
                            }
                        }
                        out
                    } else if op == "signal" {
                        let a: Value = serde_json::from_str(&args).unwrap_or_default();
                        let name = a[0].as_str().unwrap_or_default().to_string();
                        if !crate::appdata::signal_name(&name) {
                            Err("signal 的名字只用字母、数字和 - _ . :，最长 64 个字符。".to_string())
                        } else if signals.len() >= MAX_SIGNALS {
                            Err(format!("一次运行最多发 {MAX_SIGNALS} 个 signal。"))
                        } else if a[1].to_string().len() > MAX_SIGNAL_BYTES {
                            Err(format!("signal 带的内容最多 {} KB：带上编号，让前端再来取。", MAX_SIGNAL_BYTES / 1024))
                        } else {
                            if trial && logs.len() < MAX_LOG_LINES {
                                logs.push(format!("signal {name}（试运行，不会真的发）"));
                            }
                            // What it is called on a stream, and whom it is for: a member's id, or several.
                            let word = |key: &str| a[2][key].as_str().map(str::trim).filter(|s| !s.is_empty() && s.len() <= 200 && !s.contains(['\r', '\n'])).map(String::from);
                            let to = match &a[2]["to"] {
                                Value::Null => None,
                                Value::Array(ids) => Some(ids.iter().filter_map(Value::as_i64).collect()),
                                one => Some(one.as_i64().into_iter().collect()),
                            };
                            signals.push(Signal { name, data: a[1].clone(), event: word("event"), id: word("id"), to });
                            Ok(Value::Null)
                        }
                    } else if op == "socket" {
                        let a: Value = serde_json::from_str(&args).unwrap_or_default();
                        let (what, name) = (a[0].as_str().unwrap_or_default(), a[1].as_str().unwrap_or_default());
                        match call.socket.as_ref().and_then(|on| on["socket"]["id"].as_str()) {
                            None => Err("socket.join、socket.leave、socket.emit 只能用在 socketio 路由的函数里：它们是对这次运行所在的 Socket.IO 连接做的。".to_string()),
                            Some(_) if signals.len() >= MAX_SIGNALS => Err(format!("一次运行最多发 {MAX_SIGNALS} 个 signal（socket.join、leave、emit 也算）。")),
                            Some(_) if what != "emit" && !crate::appdata::signal_name(name) => Err("房间的名字只用字母、数字和 - _ . :，最长 64 个字符：signal(房间, …) 用这个名字发给房间里的人。".to_string()),
                            Some(_) if what == "emit" && (name.is_empty() || name.len() > 200) => Err("socket.emit 的第一个参数是事件名。".to_string()),
                            Some(_) if a[2].to_string().len() > MAX_SIGNAL_BYTES => Err(format!("socket.emit 带的内容最多 {} KB。", MAX_SIGNAL_BYTES / 1024)),
                            Some(id) => {
                                if trial && logs.len() < MAX_LOG_LINES {
                                    logs.push(format!("socket.{what} {name}（试运行）"));
                                }
                                let data = match what {
                                    "emit" => json!({ "op": what, "socket": id, "event": name, "args": a[2] }),
                                    _ => json!({ "op": what, "socket": id, "room": name }),
                                };
                                signals.push(Signal { name: IO.into(), data, event: None, id: None, to: None });
                                Ok(Value::Null)
                            }
                        }
                    } else if op == "rooms" {
                        let a: Value = serde_json::from_str(&args).unwrap_or_default();
                        let room = a[0].as_str().unwrap_or_default();
                        let mut n = room_size(sys, trial, room);
                        // This run's own connection is counted as this run left it, though that is done only once it is kept.
                        if let Some(me) = call.socket.as_ref().and_then(|on| on["socket"]["id"].as_str()) {
                            let was = socket_in(sys, trial, me, room);
                            let mine = |s: &&Signal| s.name == IO && s.data["socket"] == me && s.data["room"] == room;
                            let now = signals.iter().rev().find(mine).map_or(was, |s| s.data["op"] == "join");
                            n = n + usize::from(now) - usize::from(was);
                        }
                        Ok(json!(n))
                    } else if op == "request_bytes" {
                        use base64::Engine;
                        Ok(json!(base64::engine::general_purpose::STANDARD.encode(&call.bytes)))
                    } else if op == "file" {
                        let a: Value = serde_json::from_str(&args).unwrap_or_default();
                        match a[1].as_u64().and_then(|i| call.files.get(i as usize)) {
                            None => Err("files.text 和 files.save 要的是 req.files 里的一个文件。".to_string()),
                            Some(f) if a[0] == "text" => match std::str::from_utf8(&f.bytes) {
                                _ if f.bytes.len() > MAX_FILE_TEXT => Err(format!("files.text 最多读 {} MB。", MAX_FILE_TEXT >> 20)),
                                Ok(text) => Ok(json!(text)),
                                Err(_) => Err(format!("“{}”不是 UTF-8 文字。", f.name)),
                            },
                            // A trial keeps nothing, files included.
                            Some(f) if trial => {
                                if logs.len() < MAX_LOG_LINES {
                                    logs.push(format!("files.save {}（试运行，没有真的存）", f.name));
                                }
                                Ok(json!({ "path": null }))
                            }
                            Some(f) => crate::media::store_file(sys, &f.name, &f.bytes).map(|path| crate::media::stored(sys, path)),
                        }
                    } else if op == "notify" {
                        // Written down inside the savepoint: a run that does not count tells nobody.
                        told += 1;
                        let text = serde_json::from_str::<Value>(&args).ok().and_then(|a| a[0].as_str().map(String::from)).unwrap_or_default();
                        if told > MAX_NOTIFY {
                            Err(format!("一次运行最多发 {MAX_NOTIFY} 条通知。"))
                        } else {
                            // Written down by the run's clock as it is now: a wait since the last data call (for a
                            // service, on this very connection where there are no readers) moved it on, and by the
                            // deadline left from before that wait nothing more would be written here, quietly.
                            let _ = at.stop_at(Some(clock.deadline()));
                            crate::hooks::fire(at, "notify", &text, json!({ "function": call.path }));
                            if trial && logs.len() < MAX_LOG_LINES {
                                logs.push(format!("notify（试运行，不会真的发）：{}", text.chars().take(400).collect::<String>()));
                            }
                            Ok(Value::Null)
                        }
                    } else if op == "service" {
                        // No run waits for its own database's locks while it waits for the service: they are let
                        // go of, unless it wrote there, which the database itself is asked.
                        own.pause();
                        if wrote || own.wrote() {
                            Err("这次运行已经写过数据，写过以后不能再调外部服务：先调外部服务，再写数据。".to_string())
                        } else if reading.is_none() && !trial {
                            again = Again::OnReader;
                            return halt(&mut stopped, &clock, "这次运行要调外部服务，换到只读的连接上重新运行。".to_string());
                        } else if asked >= MAX_SERVICE_CALLS {
                            Err(format!("一次运行最多调 {MAX_SERVICE_CALLS} 次外部服务。"))
                        } else {
                            asked += 1;
                            // Not run again from here on: what it reads next it reads with the write lock taken.
                            own.lock_first();
                            let waited = Instant::now();
                            let a: Value = serde_json::from_str(&args).unwrap_or_default();
                            // Reading the service is SQL on the run's clock, which a wait before may have moved on.
                            let _ = at.stop_at(Some(clock.deadline()));
                            let out = match (trial, reading) {
                                // A trial: everything is checked, nothing is sent.
                                (true, _) | (_, None) => crate::services::call(at, data_dir, &a, false),
                                (false, Some(on)) => match Waiting::take(on) {
                                    Some(held) => {
                                        let out = crate::services::call(at, data_dir, &a, true);
                                        drop(held);
                                        out
                                    }
                                    None => Err(format!("外部服务这会儿太忙：同时在等回答的已经有 {} 个，请稍后再试。", on.most)),
                                },
                            };
                            clock.wait(waited.elapsed());
                            if logs.len() < MAX_LOG_LINES {
                                let said = match &out {
                                    Ok(v) => v["status"].to_string(),
                                    Err(e) => e.chars().take(200).collect(),
                                };
                                let method = a[2]["method"].as_str().map_or_else(|| if a[2]["json"].is_null() && a[2]["form"].is_null() && a[2]["body"].is_null() { "GET".into() } else { "POST".into() }, str::to_ascii_uppercase);
                                let path: String = a[1].as_str().unwrap_or_default().chars().take(200).collect();
                                let tried = if trial { "（试运行，没有真的发）" } else { "" };
                                logs.push(format!("services.call {} {method} {path} → {said}（{} 毫秒）{tried}", a[0].as_str().unwrap_or_default(), waited.elapsed().as_millis()));
                            }
                            out
                        }
                    } else {
                        serde_json::from_str::<Value>(&args).map_err(|e| e.to_string()).and_then(|a| {
                            if op == "crypto" {
                                return crypto(&a);
                            }
                            if RELAY.contains(&op.as_str()) {
                                at.stop_at(Some(clock.deadline())).map_err(db)?;
                                return crate::relay::op(at, data_dir, &call.path, &op, &a);
                            }
                            if op == "service_crypto" {
                                at.stop_at(Some(clock.deadline())).map_err(db)?;
                                // A trial signs nothing for real: a signature is as good as the key to whoever gets it.
                                return match a[0].as_str() {
                                    Some("hmac") => crate::services::hmac(at, data_dir, &a, !trial),
                                    Some("sign") => crate::services::sign(at, data_dir, &a, !trial),
                                    Some("verify") => crate::services::verify(at, &a),
                                    _ => Err("services 只有 call、hmac、sign、verify。".into()),
                                };
                            }
                            // A password a function sets is hashed here, before any SQL: Argon2 is slow on purpose,
                            // and that time is not the script running.
                            // A login is counted against the visitor's address, as the site's own is.
                            let a = if op == "member_login" { json!([a[0], a[1], call.ip]) } else { a };
                            let a = if matches!(op.as_str(), "create_member" | "set_member_password") {
                                let waited = Instant::now();
                                let a = hashed(&op, a)?;
                                clock.wait(waited.elapsed());
                                a
                            } else {
                                a
                            };
                            // The SQL it runs is on the run's clock too: a statement still going then is stopped.
                            // Not a login's: checking a password is Argon2, slow on purpose, and that time is not the
                            // script running (its few statements are small).
                            let login = op == "member_login";
                            at.stop_at(if login { None } else { Some(clock.deadline()) }).map_err(db)?;
                            let began = Instant::now();
                            // The system's own back end answers no one 端: the accounts are those of whoever calls it.
                            let path = call.path.trim_start_matches('/');
                            // Worked out once: nothing a run does changes where its accounts are.
                            let accounts = accounts_of.get_or_init(|| match call.member.as_ref().and_then(|m| m["end"].as_str()) {
                                Some(own) if path.starts_with(&format!("{}/", crate::appdata::SERVER)) => own.to_string(),
                                _ => crate::ends::accounts_at(at, path, dry),
                            });
                            let env = call.timer.is_some() || call.wait.is_some() || call.turn.is_some();
                            let out = data_call(at, sys, &op, &a, dry, &actor, owner, env, accounts, &mark, &mut defs);
                            if login {
                                clock.wait(began.elapsed());
                            }
                            if let (true, Err(e)) = (login, &out) {
                                if e == crate::members::BAD_LOGIN || e == crate::members::DISABLED {
                                    refused_logins.push((a[0].as_str().unwrap_or_default().to_string(), accounts.clone()));
                                }
                            }
                            out
                        })
                    };
                    // A call made past the limit, or stopped at it: the run is over, as when the script's own clock
                    // stops it. The script is not told, so it cannot carry on as if all were well.
                    if clock.over() {
                        return halt(&mut stopped, &clock, too_long());
                    }
                    // A statement that failed so badly that SQLite undid the whole transaction (a full disk) ends the
                    // run: nothing after it would be part of the run.
                    if inside && !at.in_transaction() {
                        return halt(&mut stopped, &clock, format!("数据库出错，这次运行的改动都撤回了：{}", out.err().unwrap_or_default()));
                    }
                    let reply = match out {
                        Ok(v) => json!({ "ok": v }),
                        Err(e) => json!({ "error": e }),
                    };
                    reply.to_string()
                }
            }
        };
        engine(name, &loaded.main, &loaded.modules, &req, &clock, memory, &mut host)
    };
    // What the server ended the run for, whatever the script made of being cut off. The engine looks at the clock
    // between steps of the script, not inside one: a run whose last step (a huge BigInt written out) ended past the
    // limit ran out of time all the same.
    let result = match stopped {
        Some(why) => Err(why),
        // Stopped by the script's clock in its batch (`Batch`), whatever the script made of it. A run that ended
        // past the batch's time without being stopped ran whole, and stands.
        None if clock.stopped_at_cut.load(Ordering::Relaxed) => {
            again = Again::Alone;
            Err(CUT.to_string())
        }
        None if clock.over() => Err(too_long()),
        None => result,
    };
    // What comes after (the commit, the log) is not on the clock.
    let _ = conn.stop_at(None);
    if let Some(w) = writer.get().and_then(Option::as_deref) {
        let _ = w.stop_at(None);
    }
    let mut out = match result {
        // Said with the limit this run had.
        Err(e) if e == too_long() => failed(too_long_at(limit), logs),
        Err(e) => failed(e, logs),
        Ok(text) if text.len() > MAX_REPLY => failed(format!("返回的内容太大：最多 {} KB。", MAX_REPLY / 1024), logs),
        // The engine wrote the answer as JSON, so all that keeps it from being read is how deep it goes. Answered
        // as nothing at all, the visitor would get `null` and what the run wrote would be kept.
        Ok(text) => match serde_json::from_str::<Value>(&text) {
            Err(e) => failed(format!("返回的内容读不出来（嵌套太深？最多 128 层）：{e}"), logs),
            Ok(v) => {
                let (status, body) = match &v["reply"] {
                    Value::Object(r) => {
                        let status = r.get("status").and_then(Value::as_u64).filter(|s| (200..600).contains(s)).unwrap_or(200) as u16;
                        let bin = r.get("bin") == Some(&Value::Bool(true));
                        let (headers, body) = (r.get("headers").cloned().unwrap_or(Value::Null), r.get("body").cloned().unwrap_or(Value::Null));
                        match headers.is_null() && !bin {
                            true => (status, body),
                            false => (status, Value::Object([(HTTP.clone(), json!({ "headers": headers, "body": body, "bin": bin }))].into_iter().collect())),
                        }
                    }
                    _ => (200, v["value"].clone()),
                };
                // What it asks the answer to carry is checked now, while what the run wrote can still be undone.
                match http_reply(&body) {
                    Some(Err(e)) => failed(e, logs),
                    _ => Outcome { status, body, logs, ..Default::default() },
                }
            }
        },
    };
    // At the writer, whether its `sql` changed a collection's rows (asked after every statement on a reader, above).
    if content_moved.get() == Some(&true) && own.ahead() {
        wrote = true;
    }
    (out.wrote, out.again, out.alone) = (wrote, again, alone);
    // Kept only when the run ended well and is not a trial.
    let keep = !trial && out.error.is_none() && out.status < 400;
    // What it wrote to its own database cannot be kept (a conflict with another run, a statement that ended its
    // transaction): neither can the rest.
    if let (Some(e), Again::No) = (own.ended(), again) {
        out.fail(e.to_string());
    }
    // A run that wrote to a moved system's own database: the collection rows its `sql` changed since its last data
    // call come into data.db, and data.db's records go there, in the run's own transaction there, before it commits
    // (`owncoll::moved::take_in`): one commit there, and nothing that can refuse between it and data.db's. Refused,
    // nothing of the run is kept. One that did not write there has its records pushed as before (`push`).
    if keep && again == Again::No && out.error.is_none() && content_moved.get() == Some(&true) {
        let at: &Connection = writer.get().and_then(Option::as_deref).unwrap_or(conn);
        let due = !at.read_only() && (own.ahead() || own.wrote() && crate::owncoll::moved::outbox(at).unwrap_or(true));
        if let Some(app) = own.writing().filter(|_| due) {
            if let Err(e) = crate::owncoll::moved::take_in(at, app, clock.deadline()) {
                if e.settle {
                    sys.catch_up_soon();
                }
                out.fail(e.said);
            }
        }
    }
    let keep = keep && out.error.is_none();
    // The system's own database first, the harness's after: the first is the one that can refuse (a server gone, a
    // constraint checked at the end), and then nothing of the run is kept. The harness's commit that follows is a
    // savepoint's release on a file of its own, and fails only when that file does: then the run is said to have
    // failed, and what it wrote to its own database is kept, and said to be (a test shows it).
    let chained = chain.is_some() && out.error.is_none() && out.status < 400;
    if let Some(c) = chain {
        c.apart.set(c.apart.get() || own.tried_on_server());
    }
    // A run with the harness's data to keep as well says which it is in its own database's commit, and its half
    // here says the commit's name: one without the other is found later (`appdata::settle`). Not on SQLite, which
    // is not looked at: nothing would read or remove the row.
    let both = (wrote && !trial && crate::appdata::kind(&sys.name) != "SQLite").then(|| format!("{} {}", call.method, call.path));
    let own_id = own.commit_id().to_string();
    let (ended, draft) = own.finish(if dry { chained } else { keep && again == Again::No }, both.as_deref());
    let own_kept = match ended {
        Ok(kept) => kept,
        Err(e) if keep => {
            whole.rollback();
            drop(moved.take());
            let mut unsure = None;
            let said = match e {
                crate::appdata::NotKept::Refused(e) => format!("系统自己的数据库没有确认提交，这次运行的其余改动都撤回了：{e}"),
                crate::appdata::NotKept::Unknown(e, ticket) => {
                    // For whoever looks into it later: which run, and when. The harness asks again soon.
                    eprintln!("{} system {} function {name} ({} {}): its own database got the commit and did not say whether it kept it: {e}", crate::appdata::utc_now(), sys.name, call.method, call.path);
                    sys.settle_soon();
                    unsure = Some((own_id, ticket));
                    format!("提交时和系统自己的数据库断了线，它有没有存下这次运行写进去的改动，现在不知道；其余的改动都撤回了。harness 连得上它以后会查清楚，结果记在函数日志和后台的运维页上。再做一次之前先看一下系统自己的数据，免得同一件事做两次：{e}")
                }
            };
            out.fail(said);
            out.unsure = unsure;
            out.ms = started.elapsed().as_millis() as u64;
            return out;
        }
        Err(_) => false,
    };
    if let Some(c) = chain {
        *c.app.borrow_mut() = draft;
    }
    // In a chain a run that ended well leaves what it wrote for the next one: the chain's own savepoint undoes it.
    let keep = keep || (chain.is_some() && out.error.is_none() && out.status < 400);
    if !keep {
        drop(moved.take());
        whole.rollback();
        // Nothing of a trial is kept, and what it signalled goes to no visitor. Asked from a preview's frame, a run
        // that ended well is heard in the previews: there the page's live updates are tried with the rest of it.
        if trial && call.frame && chain.is_none() && again == Again::No && out.error.is_none() && out.status < 400 && !signals.is_empty() {
            send_signals(sys, std::mem::take(&mut signals), true);
        }
        // A wrong password is counted whatever the run answered: undone with the rest, a function that answers a
        // failed login with 401 would never lock anyone out.
        // A run that is to be run again counts them then, once.
        if !trial && again == Again::No {
            let at: &Connection = writer.get().and_then(Option::as_deref).unwrap_or(conn);
            for (account, accounts) in refused_logins {
                let _ = crate::members::count_failed_login(at, &account, &call.ip, &accounts);
            }
        }
    } else {
        let at: &Connection = writer.get().and_then(Option::as_deref).unwrap_or(conn);
        let noted = match (&both, own_kept) {
            (Some(_), true) => at.execute("INSERT INTO own_commits(id) VALUES (?1)", [&own_id]).map(drop),
            _ => Ok(()),
        };
        // Its line in the function log, when it wrote one, in the same commit: one flush, not three. A run that
        // stayed on a reader has nothing to write it in: it is written after, at the writer (`record`).
        // The line, and what a timer's run came to, each in a savepoint of its own: one that cannot be written does
        // not undo a run that ended well. It is written after, as for a run on a reader (`record`, the timer's).
        let aside = |name, write: &dyn Fn() -> crate::db::Result<()>| {
            let kept = at.savepoint(name).and_then(|s| write().and_then(|()| s.release()));
            if let Err(e) = &kept {
                eprintln!("{} system {} function {} {}: {name} not written with the run, written after: {e}", crate::appdata::utc_now(), sys.name, call.method, call.path);
            }
            kept.is_ok()
        };
        let log_here = !trial && again == Again::No && !out.logs.is_empty() && !at.read_only();
        if log_here {
            out.ms = started.elapsed().as_millis() as u64;
        }
        let log_here = log_here && aside("hc_fn_line", &|| log_line(at, call, &out));
        if let Some(then) = then.filter(|_| !trial && again == Again::No && !at.read_only()) {
            aside("hc_then", &|| then(at, &out));
        }
        // A system whose content lives in its own database: the run's records go there first, its own database
        // committing before this file does (`owncoll::moved`): in a batch, in the batch's transaction there, which
        // its commit commits first (`push_run`); kept there only if the run is kept here. Refused, nothing of the
        // run is kept here. Not asked again of a run at the writer that found it not moved at its first write of a
        // record: inside the one transaction its writes commit in, no other connection can have moved it since.
        let not_moved = reading.is_none() && content_moved.get() == Some(&false);
        let mut pushed = None;
        if !trial && again == Again::No && !at.read_only() && !not_moved {
            let deadline = own_kept.then(|| clock.deadline());
            let done = match call.batch {
                Some(_) => crate::owncoll::moved::push_run(sys, at, deadline, call.second.is_some()).map(|p| pushed = p),
                None => crate::owncoll::moved::push(at, None, deadline),
            };
            if let Err(e) = done {
                drop(moved.take());
                whole.rollback();
                out.fail(match own_kept {
                    true => format!("{}。{OWN_KEPT}", e.said),
                    false => e.said.clone(),
                });
                out.unknown = e.unknown;
                // In a batch the writer's transaction is still open: then it is settled in the background, once the
                // batch has let the writer go (`System::catch_up_soon`).
                if e.settle {
                    match at.in_transaction() {
                        true => sys.catch_up_soon(),
                        false => crate::owncoll::moved::settle(at),
                    }
                }
                out.ms = started.elapsed().as_millis() as u64;
                return out;
            }
        }
        let done = noted.and_then(|()| match moved.take() {
            // The reader wrote nothing: ending its view is all there is to do there.
            Some(there) => {
                whole.rollback();
                there.release()
            }
            None => whole.release(),
        });
        match done {
            Err(e) if own_kept => out.fail(format!("{}。{OWN_KEPT}", db(e))),
            Err(e) => out.fail(db(e)),
            Ok(()) => {
                if let Some(pushed) = pushed {
                    out.there = pushed.keep();
                }
                (out.logged, out.kept_own) = (log_here, own_kept);
                // In a batch they wait for its commit (`Joined::finish`).
                if again == Again::No && !signals.is_empty() && !trial {
                    match call.batch {
                        Some(_) => out.signals = signals,
                        None => send_signals(sys, signals, false),
                    }
                }
            }
        }
    }
    out.ms = started.elapsed().as_millis() as u64;
    out
}

/// How long `compute` may take over a whole batch.
const COMPUTE_TIME: Duration = Duration::from_secs(5);

/// `change_records`' script: a function of one record, run over each of `records` in the sandbox, with nothing to
/// read or write. What it gave for each, in their order: the fields to change, or null to leave that one alone.
pub fn compute(script: &str, records: &[Value]) -> Result<Vec<Value>, String> {
    let source = format!(
        "const __f = (\n{script}\n);\nexport default function (records) {{\n  if (typeof __f !== 'function') throw new TypeError('script 要写成一个函数：r => ({{ 字段: 新值 }})');\n  return records.map(r => __f(r) ?? null);\n}}"
    );
    let clock = Clock::new(COMPUTE_TIME);
    let req = Value::Array(records.to_vec()).to_string();
    let slow = || format!("script 算完这些记录超过了 {} 秒：缩小范围分几次做，或者把它写得简单些。", COMPUTE_TIME.as_secs());
    let mut refuse = |ask: Ask| match ask {
        Ask::Data(..) => json!({ "error": "script 只能按记录本身算出新的值，不能读写数据、发通知或用 crypto。" }).to_string(),
        Ask::Log(_) => String::new(),
    };
    let text = engine("script.js", &Prepared::once(source), &[], &req, &clock, MEMORY, &mut refuse).map_err(|e| if e == too_long() { slow() } else { format!("script 出错了：{e}") })?;
    // `__run` hands back its envelope: the results are its plain value.
    match serde_json::from_str::<Value>(&text).map(|v| v["value"].clone()) {
        Ok(Value::Array(out)) if out.len() == records.len() => Ok(out),
        _ => Err("script 没有给每条记录一个结果。".into()),
    }
}

/// A function file as the engine takes it, with everything it imports, each file before whatever imports it and
/// the file itself last: (file, script). What the file is, whole, as `mode` sees it.
pub fn whole(conn: &Connection, mode: Mode, name: &str, source: &str) -> Result<Vec<(String, String)>, String> {
    Ok(whole_made(conn, mode, name, source)?.into_iter().map(|(file, made)| (file, made.js.to_string())).collect())
}

/// `whole`, each file as it is made ready to run.
fn whole_made(conn: &Connection, mode: Mode, name: &str, source: &str) -> Result<Vec<(String, Prepared)>, String> {
    let made = prepared(name, source)?;
    let mut modules = gather_made(conn, mode, name, &made.imports, None)?;
    modules.push((name.to_string(), made));
    Ok(modules)
}

/// What the function file `name` exports as `export` (`export const assistant = {…}`), as JSON; null when it
/// exports no such thing. The file is loaded in the sandbox as for a run, with what it imports (`mode`: from the
/// drafts or from what is published), and its handler is not called. Nothing is read or written meanwhile: a data
/// call made while the file loads is refused.
pub fn declared(conn: &Connection, mode: Mode, name: &str, source: &str, export: &str) -> Result<Value, String> {
    use sha2::{Digest, Sha256};
    let modules = whole_made(conn, mode, name, source)?;
    // Worked out once for each content the file and what it imports have had: a surface's declarations are asked
    // for at every turn of every member's assistant, and they change only when something is published.
    // ponytail: emptied whole at `MAX_DECLARED`; an LRU if a site ever has more declarations than that.
    const MAX_DECLARED: usize = 2000;
    type Kept = std::collections::HashMap<[u8; 32], Result<Value, String>>;
    static KEPT: std::sync::LazyLock<std::sync::Mutex<Kept>> = std::sync::LazyLock::new(Default::default);
    let mut hash = Sha256::new().chain_update(export).chain_update([0]);
    for (file, made) in &modules {
        hash = hash.chain_update(file).chain_update([0]).chain_update(&*made.js).chain_update([0]);
    }
    let key: [u8; 32] = hash.finalize().into();
    if let Some(hit) = KEPT.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return hit.clone();
    }
    let out = evaluate(name, modules, export);
    let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    if kept.len() >= MAX_DECLARED {
        kept.clear();
    }
    kept.insert(key, out.clone());
    out
}

/// `declared`, once the file and what it imports are in hand (the file itself last among `modules`).
fn evaluate(name: &str, modules: Vec<(String, Prepared)>, export: &str) -> Result<Value, String> {
    // A file of its own beside the function, so that `./` in it means the function's folder.
    let (dir, file) = name.rsplit_once('/').map_or(("", name), |(dir, file)| (dir, file));
    let asker = format!("{dir}{}__hc_declared.js", if dir.is_empty() { "" } else { "/" });
    let source = format!("import * as m from \"./{file}\";\nexport default function () {{ return m[{}] ?? null; }}", json!(export));
    let clock = Clock::new(TIME);
    let mut refuse = |ask: Ask| match ask {
        Ask::Data(..) => json!({ "error": "读函数文件的声明时不能读写数据：把这些放进函数里面。" }).to_string(),
        Ask::Log(_) => String::new(),
    };
    let text = engine(&asker, &Prepared::once(source), &modules, "null", &clock, MEMORY, &mut refuse)?;
    // `__run` hands back its envelope: the declaration is its plain value.
    serde_json::from_str::<Value>(&text).map(|v| v["value"].clone()).map_err(|e| format!("声明读不出来：{e}"))
}

/// Writes a run down when there is something to see: it failed, or the script logged.
pub fn record(conn: &Connection, call: &Call, out: &Outcome) {
    if !out.unrecorded() && out.unsure.is_none() {
        return;
    }
    // One commit: the line, the oldest taken away past `LOG_ROWS`, and a run whose outcome is not known.
    let Ok(whole) = conn.savepoint("hc_fn_log") else { return };
    // Kept until a person has seen it, and asked after till then (`appdata::settle`): without a ticket there is
    // nothing to ask by.
    if let Some((id, ticket)) = &out.unsure {
        let state = if ticket.is_some() { "asking" } else { "unknown" };
        if let Err(e) = conn.execute("INSERT OR IGNORE INTO runs_to_check(id, method, path, ticket, state) VALUES (?1, ?2, ?3, ?4, ?5)", params![id, call.method, call.path, ticket, state]) {
            // Nothing will ask after it: said where whoever looks into it finds it, with what it is asked after by.
            eprintln!(
                "{} the run {} {} whose own database's commit got no answer could not be written down to be asked after ({e}): run {id}, ticket {}",
                crate::appdata::utc_now(),
                call.method,
                call.path,
                ticket.as_deref().unwrap_or("none")
            );
        }
    }
    // A run to check is kept even when its line could not be written.
    if !out.unrecorded() || log_line(conn, call, out).is_ok() || out.unsure.is_some() {
        let _ = whole.release();
    }
}

/// Writes the run's line in the function log, the oldest taken away past `LOG_ROWS`.
fn log_line(conn: &Connection, call: &Call, out: &Outcome) -> crate::db::Result<()> {
    conn.execute(
        "INSERT INTO fn_log(path, method, status, ms, error, logs) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![call.path, call.method, out.status, out.ms as i64, out.error, json!(out.logs).to_string()],
    )?;
    conn.execute("DELETE FROM fn_log WHERE id <= (SELECT max(id) FROM fn_log) - ?1", [LOG_ROWS]).map(drop)
}

/// `function_log`: the newest runs that failed or logged, of one function or of all.
pub fn log(conn: &Connection, path: Option<&str>, limit: i64) -> Result<Value, String> {
    let mut st = conn.prepare("SELECT at, path, method, status, ms, error, logs FROM fn_log WHERE (?1 IS NULL OR path = ?1) ORDER BY id DESC LIMIT ?2").map_err(db)?;
    let rows = st
        .query_map(params![path, limit.clamp(1, 100)], |r| {
            Ok(json!({ "at": r.get::<_, String>(0)?, "path": r.get::<_, String>(1)?, "method": r.get::<_, String>(2)?, "status": r.get::<_, i64>(3)?, "ms": r.get::<_, i64>(4)?,
                "error": r.get::<_, Option<String>>(5)?, "logs": serde_json::from_str::<Value>(&r.get::<_, String>(6)?).unwrap_or(Value::Null) }))
        })
        .map_err(db)?;
    Ok(Value::Array(rows.collect::<Result<_, _>>().map_err(db)?))
}

/// A file sent with a trial request, as a form's file field would send it (`req.files`).
#[derive(Clone, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct TrialFile {
    /// The form field it is sent in: "file".
    pub(crate) field: String,
    /// Its file name: "a.png".
    pub(crate) name: String,
    /// Its content type; worked out from the name when left out.
    #[serde(rename = "type")]
    pub(crate) kind: Option<String>,
    /// Its content, as text.
    pub(crate) text: Option<String>,
    /// Its content in base64, for a file that is not text (a picture).
    pub(crate) base64: Option<String>,
}

/// What a trial run is given (the `run_function` tool's arguments, and each of `try_requests`').
#[derive(Clone, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RunFunction {
    /// The address as a visitor asks for it: a route of _server/routes.json ("/api/notes/5", with "?a=1" if it
    /// has a query), or a function's own address ("/_fn/add" for the file _fn/add.js).
    pub(crate) path: String,
    /// GET (default), POST, …; MESSAGE for a message arriving on a socket route, or an event on a socketio route
    /// (with `event` and `args`).
    pub(crate) method: Option<String>,
    /// With MESSAGE on a socketio route: the event's name, as the front end's `socket.emit(event, …args)` sends it
    /// (req.event); "connect" and "disconnect" as the connection opens and ends.
    pub(crate) event: Option<String>,
    /// With MESSAGE on a socketio route: the event's arguments (req.args; req.body is the first).
    pub(crate) args: Option<Vec<Value>>,
    /// The query string as an object: {"page": "2"}.
    pub(crate) query: Option<Value>,
    /// The request body, as the function gets it in req.body.
    pub(crate) body: Option<Value>,
    /// Run as this member (req.member); leave out for a visitor.
    pub(crate) member_id: Option<i64>,
    /// Run as a member who need not exist (req.member), with any attributes: {"email": "t@example.com",
    /// "kind": "teacher"}. For trying things before anyone has signed up. With the `id` of a member who does
    /// exist, what is stored about them is filled in under what you give. Give this or member_id, not both.
    pub(crate) member: Option<Value>,
    /// Request headers, as the function gets them in req.headers: {"x-signature": "sha256=…"}. Names are
    /// lower-cased; the cookie header, the harness's API keys and forwarding headers are left out, as they are live.
    pub(crate) headers: Option<Value>,
    /// The request's cookies, as the function gets them in req.cookies: {"sid": "…"}. The harness's own (hc_…)
    /// are left out, as they are live.
    pub(crate) cookies: Option<Value>,
    /// The request body as text, exactly as it would arrive (req.raw): for a function that checks a signature
    /// over it. Without `body`, req.body is this text read as JSON.
    pub(crate) raw: Option<String>,
    /// true: run it the way a timer would call it (req.method "TIMER", req.timer {name, due}, no member, no
    /// request). The path may then be a file that has no address, like "/_fn/_jobs/sweep".
    pub(crate) timer: Option<bool>,
    /// What a route's pattern would take from the address (req.params), when `path` is a function's own
    /// address: {"id": "5"}. With a route's address they are read from the address itself.
    pub(crate) params: Option<Value>,
    /// Files sent with the request, as a form with file fields sends them (req.files): [{"field": "file",
    /// "name": "a.txt", "text": "…"}], or "base64" for one that is not text. The other fields of the form go in `body`.
    pub(crate) files: Option<Vec<TrialFile>>,
}

/// `try_requests`' arguments.
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct TryRequests {
    /// The requests, in order: each as `run_function` takes one.
    pub(crate) requests: Vec<RunFunction>,
}

/// The most requests one `try_requests` runs.
pub(crate) const MAX_CHAIN: usize = 12;

/// What a trial request is run by: the function file and its source, what the route took from the address, how
/// long the route lets it run, and the route as written when it came by one.
struct Asked {
    name: String,
    source: String,
    params: serde_json::Map<String, Value>,
    time: Option<Duration>,
    route: Option<String>,
    /// The route is a Socket.IO server: what it is called.
    socketio: Option<String>,
}

/// Where a trial request goes, as it would live: a route of the drafted `_server/routes.json` first (by method
/// and address; an address written with one of the system's `hosts` is that address here), else a function's own
/// address. `Err` with the answer to give when nothing is run: no such address, or a route that is a stream or
/// a socket and is not asked the way it runs.
fn asked(conn: &Connection, method: &str, path: &str, eio: bool, timer: bool) -> Result<Asked, Value> {
    let stop = |status: u16, why: String| json!({ "path": path, "status": status, "dry_run": true, "error": why });
    let routes = crate::appdata::routes(conn, false).ok().flatten().unwrap_or_default();
    if !timer {
        // A socket's messages are tried with MESSAGE; any method finds the route to say so. A socketio route is found
        // by its path (Engine.IO's requests are at it or under it), with MESSAGE, or with `EIO=` in the address.
        let socketio = routes.iter().filter(|r| r.socketio.is_some()).find(|r| crate::appdata::socketio_at(r, path)).map(|r| (r, Default::default()));
        let found = crate::appdata::find(&routes, method, path).or_else(|| if method == "MESSAGE" { crate::appdata::find(&routes, "GET", path) } else { None });
        // A WebSocket route at the address is what a MESSAGE is for, though a socketio route at `/` takes every path.
        let websocket = found.as_ref().is_some_and(|(r, _)| r.socket.is_some());
        let found = match (method == "MESSAGE" && !websocket) || eio { true => socketio.or(found), false => found };
        if let Some((route, params)) = found {
            let written = format!("{} {}", route.method, route.path);
            if let Some(name) = route.socketio.as_ref().filter(|_| method != "MESSAGE") {
                let does = match route.func.is_empty() {
                    true => "它没有函数：只把 signal 发给连着的人和房间。".to_string(),
                    false => format!("用 method: \"MESSAGE\"、event 写事件名、args 写参数（req.body 是第一个）来试它的函数（{}）收到这个事件时做什么；event 写 \"connect\"、\"disconnect\" 试连上和断开。", route.func),
                };
                return Err(json!({ "path": path, "route": format!("{} (socketio)", route.path), "status": 200, "dry_run": true, "socketio": name, "note": format!("这是一个 Socket.IO 服务（Engine.IO 4）：{does}") }));
            }
            if let Some(signal) = &route.stream {
                return Err(json!({ "path": path, "route": written, "status": 200, "dry_run": true, "stream": signal,
                    "note": format!("这是一个事件流：线上连着它的人会收到函数里 signal(\"{signal}\", …) 发的每一条。试运行不连它；要看它会发什么，试运行那个发信号的函数，记录（logs）里会写出每一条 signal。") }));
            }
            if route.socket.is_some() && method != "MESSAGE" {
                let does = match route.func.is_empty() {
                    true => "它没有函数：收到的消息不处理，只把 signal 发给连着的人。".to_string(),
                    false => format!("用 method: \"MESSAGE\"、body 写一条消息来试它的函数（{}）收到这条消息时做什么。", route.func),
                };
                return Err(json!({ "path": path, "route": written, "status": 200, "dry_run": true, "socket": route.socket, "note": format!("这是一个 WebSocket：{does}") }));
            }
            let Some(func) = crate::appdata::function_of(route) else {
                return Err(stop(404, format!("路由 {written} 没有写函数（fn）。")));
            };
            return match find(conn, Mode::Preview, &func, true) {
                Some((name, source)) => Ok(Asked { name, source, params, time: route.time, route: Some(written), socketio: route.socketio.clone() }),
                None => Err(stop(404, format!("路由 {written} 指的函数 {} 还不在草稿里：用 write_site_file 写出 {}.js。", route.func, func.trim_start_matches('/')))),
            };
        }
    }
    if let Some((name, source)) = find(conn, Mode::Preview, path, timer) {
        return Ok(Asked { name, source, params: Default::default(), time: None, route: None, socketio: None });
    }
    let rel = path.trim_matches('/');
    let last = rel.rsplit('/').next().unwrap_or_default();
    let why = match find(conn, Mode::Preview, path, true) {
        Some((file, _)) => format!("{file} 是模块（它的名字或所在的文件夹以 _ 开头），没有网址，访客调不到：别的函数可以 import 它，定时任务可以调用它（加 timer: true 来试）。"),
        // Not a function's own address: an address a route would answer, and none does.
        None if !is_fn_path(rel) || last == DIR => {
            let have: Vec<String> = routes.iter().take(40).map(|r| format!("{} {}", r.method, r.path)).collect();
            match have.is_empty() {
                true => format!("草稿里没有接 {method} {path} 的东西：_server/routes.json 还没有路由，这个地址也不是函数自己的网址（_fn/add.js 的网址是 /_fn/add）。先在 _server/routes.json 里写上这条路由和它的函数。"),
                false => format!("草稿的 _server/routes.json 里没有接 {method} {path} 的路由。现有的路由：{}。方法和地址都要对上（:id 这样的一段对上任何一段）。", have.join("、")),
            }
        }
        None if last.contains('.') => format!("网址的最后一段“{last}”里有点，会被当成文件名，这样的网址永远不是函数：函数的网址不带扩展名，函数文件的名字里除了扩展名也不要有点。"),
        None => format!("草稿里没有接这个网址的函数：找过 {}（.mjs、.ts 也算），都不在草稿里。先用 write_site_file 写出其中一个。", stems(rel).map(|at| format!("{at}.js")).collect::<Vec<_>>().join("、")),
    };
    Err(stop(404, why))
}

/// A trial's answer as the tool shows it: what a visitor would get (status, the headers the function set, the
/// body), then what the builder is told (logs, the error, how long it took).
fn shown(path: &str, asked: &Asked, out: Outcome) -> Value {
    // An answer with headers of its own, or bytes: shown as what it sends, not as how it is carried inside.
    let inner = out.body.as_object().filter(|o| o.len() == 1).and_then(|o| o.get(HTTP.as_str())).cloned();
    let mut answer = json!({ "path": path, "file": asked.name, "status": out.status, "body": out.body, "logs": out.logs, "error": out.error, "ms": out.ms, "dry_run": true });
    if let Some(route) = &asked.route {
        answer["route"] = json!(route);
    }
    if let Some(inner) = inner {
        answer["headers"] = inner["headers"].clone();
        answer["body"] = inner["body"].clone();
        if inner["bin"] == true {
            answer["note"] = json!("body 是字节（这里显示成 base64）。");
        }
    }
    // Checking a password is slow on purpose and is not the function's own time, nor is waiting for a service.
    if out.ms > asked.time.unwrap_or(TIME).as_millis() as u64 && out.error.is_none() {
        answer["time_note"] = json!("ms 是整个过程的用时，其中核对密码（members.login 故意慢）和等外部服务的时间不算在函数的时限里：没有超时。");
    }
    answer
}

/// One trial request made ready and run: `chain` when it is one of several.
fn tried(conn: &Connection, sys: &crate::System, a: RunFunction, chain: Option<&Chain>) -> Result<Value, String> {
    let RunFunction { path, method, event, args, query, body, member_id, member: as_member, headers, cookies, raw, timer, params, files } = a;
    let timer = timer.unwrap_or(false);
    // An address written whole, with one of the servers the system answers for, is that address here.
    let hosts = crate::appdata::hosts(conn, false);
    let path = hosts.iter().find_map(|h| path.strip_prefix(h.as_str())).filter(|rest| rest.starts_with('/')).map(String::from).unwrap_or(path);
    if !path.starts_with('/') {
        return Err("path 是访客请求的地址，以 / 开头：路由的地址（/api/notes/5），或者函数自己的网址（_fn/add.js 是 /_fn/add）。".into());
    }
    // The query may come with the address, as a visitor writes it.
    let (path, in_address) = match path.split_once('?') {
        Some((before, q)) => (before.to_string(), pairs(q)),
        None => (path, vec![]),
    };
    let path = path.as_str();
    let method = method.as_deref().unwrap_or("GET").to_ascii_uppercase();
    let eio = in_address.iter().any(|(k, _)| k == "EIO");
    let found = match asked(conn, &method, path, eio, timer) {
        Ok(found) => found,
        Err(answer) => return Ok(answer),
    };
    let run_it = |call: &Call| run_as(conn, sys, load(conn, Mode::Preview, &found.name, &found.source), call, How::Draft, None, chain, None);
    // As a timer calls it: the environment itself, with no visitor, no request and no door.
    if timer {
        if member_id.is_some() || as_member.is_some() {
            return Err("timer: true 是环境自己在调用，没有会员：不要再给 member 或 member_id。".into());
        }
        let sent: Vec<&str> = [("method", method != "GET"), ("query", query.is_some()), ("body", body.is_some()), ("headers", headers.is_some()), ("cookies", cookies.is_some()), ("raw", raw.is_some()), ("params", params.is_some()), ("files", files.is_some()), ("event", event.is_some()), ("args", args.is_some())].iter().filter(|(_, given)| *given).map(|(n, _)| *n).collect();
        if !sent.is_empty() {
            return Err(format!("timer: true 是环境自己在调用，没有请求，函数只会收到 req.timer：不要再给 {}。", sent.join("、")));
        }
        let call = Call { method: "TIMER".into(), path: path.to_string(), timer: Some(crate::timers::stamp(conn, "run_function", None)), ..Default::default() };
        return Ok(shown(path, &found, run_it(&call)));
    }
    let member = match (member_id, as_member) {
        (Some(_), Some(_)) => return Err("member 和 member_id 只给一个：member_id 是已有的会员，member 是一个假想的会员。".into()),
        (Some(id), None) => Some(crate::members::by_id(conn, id).map(|m| crate::members::member_json(&m)).ok_or_else(|| format!("没有编号为 {id} 的会员（或者已停用）：用 list_members 看有哪些；还没有会员时改用 member 给一个假想的会员。"))?),
        (None, Some(m)) if m.is_object() => Some(crate::members::tried(conn, &m)),
        (None, Some(_)) => return Err("member 是一个对象，写上这个会员的属性，比如 {\"email\": \"t@example.com\", \"kind\": \"teacher\"}。".into()),
        (None, None) => None,
    };
    // The door of the surface the function is in answers first, as it will when live.
    let refused = match crate::ends::door(conn, &crate::ends::load(conn, true), path.trim_start_matches('/'), member.as_ref()) {
        crate::ends::Door::Open => None,
        crate::ends::Door::Login => Some((401, "请先登录。")),
        crate::ends::Door::Refused => Some((403, "你的账号不能用这个功能。")),
    };
    if let Some((status, say)) = refused {
        return Ok(json!({ "path": path, "file": found.name, "status": status, "body": { "error": say }, "logs": [], "error": null, "dry_run": true, "door": "这是端的门的回答，函数没有运行。" }));
    }
    let text = |v: &Value| v.as_str().map_or_else(|| v.to_string(), String::from);
    let mut query: Vec<(String, String)> = query.as_ref().and_then(Value::as_object).map(|o| o.iter().map(|(k, v)| (k.clone(), text(v))).collect()).unwrap_or_default();
    query.extend(in_address.into_iter().filter(|(k, _)| !query.iter().any(|(have, _)| have == k)).collect::<Vec<_>>());
    let headers = match headers {
        None => Default::default(),
        Some(Value::Object(o)) => o.iter().map(|(k, v)| (k.to_ascii_lowercase(), text(v))).filter(|(k, v)| !hidden_header(k, v)).map(|(k, v)| (k, json!(v))).collect(),
        Some(_) => return Err("headers 是一个对象，写上请求头，比如 {\"x-signature\": \"sha256=…\"}。".into()),
    };
    let cookies = match cookies {
        None => Default::default(),
        Some(Value::Object(o)) => o.iter().filter(|(k, _)| !harness_cookie(k)).map(|(k, v)| (k.clone(), json!(text(v)))).collect(),
        Some(_) => return Err("cookies 是一个对象，比如 {\"sid\": \"…\"}。".into()),
    };
    // What the route took from the address; given by hand only where there is no route to take it.
    let params = match (found.route.is_some(), params) {
        (true, _) | (false, None) => found.params.clone(),
        (false, Some(Value::Object(o))) => o.iter().map(|(k, v)| (k.clone(), json!(text(v)))).collect(),
        (false, Some(_)) => return Err("params 是一个对象，比如 {\"id\": \"5\"}。".into()),
    };
    let mut uploads = vec![];
    for f in files.unwrap_or_default() {
        let bytes: Vec<u8> = match (&f.text, &f.base64) {
            (Some(t), None) => t.as_bytes().to_vec(),
            (None, Some(b)) => base64::Engine::decode(&base64::engine::general_purpose::STANDARD, b.trim()).map_err(|_| format!("文件“{}”的 base64 读不出来。", f.name))?,
            _ => return Err(format!("文件“{}”要给内容：text（文字）或 base64（别的文件），只给一个。", f.name)),
        };
        let kind = f.kind.clone().unwrap_or_else(|| crate::site::content_type(&f.name).to_string());
        uploads.push(Upload { field: f.field, name: f.name, kind, bytes: bytes.into() });
    }
    // One of the two is enough: a body is sent as its JSON, and a raw text is read as JSON when it is JSON.
    let raw = raw.or_else(|| body.as_ref().filter(|b| !b.is_null()).map(Value::to_string)).unwrap_or_default();
    if raw.len() + uploads.iter().map(|u| u.bytes.len()).sum::<usize>() > BODY {
        return Err(format!("请求的内容太大：线上默认最多收 {} MB。", BODY >> 20));
    }
    let body = body.unwrap_or_else(|| if raw.is_empty() { Value::Null } else { serde_json::from_str(&raw).unwrap_or_else(|_| json!(raw)) });
    // A form with files has no text of its own, as when live.
    let raw = if uploads.is_empty() { raw } else { String::new() };
    let bytes = raw.as_bytes().into();
    // An event on a Socket.IO connection, as `web::socketio` makes it: its arguments, the first as the body.
    let socket = match (&found.socketio, method.as_str()) {
        (Some(_), "MESSAGE") => {
            let Some(event) = event.filter(|e| !e.is_empty()) else {
                return Err("试 socketio 路由的函数要写 event：前端 socket.emit 的事件名（连上时是 \"connect\"，断开时是 \"disconnect\"）。".into());
            };
            let args = args.unwrap_or_else(|| if body.is_null() { vec![] } else { vec![body.clone()] });
            Some(json!({ "event": event, "args": args, "socket": { "id": "trial", "rooms": [] } }))
        }
        _ if event.is_some() || args.is_some() => return Err("event 和 args 只用在 socketio 路由上，method 写 MESSAGE。".into()),
        _ => None,
    };
    let body = match &socket {
        Some(on) => on["args"][0].clone(),
        None => body,
    };
    let call = Call { time: found.time, method, path: path.to_string(), query, body, member, headers, cookies, raw, bytes, files: uploads, params, ip: "127.0.0.1".into(), socket, ..Default::default() };
    Ok(shown(path, &found, run_it(&call)))
}

/// `run_function`: a trial run of the draft at `path`. Nothing it writes is kept.
pub(crate) fn trial(conn: &Connection, sys: &crate::System, a: RunFunction) -> Result<Value, String> {
    tried(conn, sys, a, None)
}

/// `${2.body.note.id}` in a later request of a chain: the answer the n-th request got, by where in it.
fn referred(text: &str, answers: &[Value]) -> Result<Value, String> {
    let find = |inner: &str| -> Result<Value, String> {
        let (n, at) = inner.split_once('.').unwrap_or((inner, ""));
        let n: usize = n.trim().parse().map_err(|_| format!("${{{inner}}} 要以第几个请求开头，比如 ${{1.body.id}}。"))?;
        let answer = answers.get(n.wrapping_sub(1)).ok_or_else(|| format!("${{{inner}}}：这时只跑过 {} 个请求，只能引用它前面的。", answers.len()))?;
        let mut v = answer;
        for part in at.split('.').filter(|p| !p.is_empty()) {
            v = match v {
                Value::Array(a) => part.parse::<usize>().ok().and_then(|i| a.get(i)),
                // Headers are found whatever their case.
                Value::Object(o) => o.get(part).or_else(|| o.iter().find(|(k, _)| k.eq_ignore_ascii_case(part)).map(|(_, v)| v)),
                _ => None,
            }
            .ok_or_else(|| format!("${{{inner}}}：第 {n} 个请求的回答里没有“{part}”。它回答的是：{}", answer.to_string().chars().take(400).collect::<String>()))?;
        }
        Ok(v.clone())
    };
    // The whole of a text: the value itself, a number staying a number.
    if let Some(inner) = text.strip_prefix("${").and_then(|t| t.strip_suffix('}')).filter(|i| !i.contains("${")) {
        return find(inner);
    }
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("${") {
        let Some(end) = rest[at..].find('}') else { break };
        out.push_str(&rest[..at]);
        let v = find(&rest[at + 2..at + end])?;
        out.push_str(&v.as_str().map_or_else(|| v.to_string(), String::from));
        rest = &rest[at + end + 1..];
    }
    out.push_str(rest);
    Ok(json!(out))
}

/// Every text of a request with what it refers to put in (`referred`).
fn filled(v: &Value, answers: &[Value]) -> Result<Value, String> {
    Ok(match v {
        Value::String(t) if t.contains("${") => referred(t, answers)?,
        Value::Array(a) => Value::Array(a.iter().map(|x| filled(x, answers)).collect::<Result<_, _>>()?),
        Value::Object(o) => Value::Object(o.iter().map(|(k, x)| filled(x, answers).map(|x| (k.clone(), x))).collect::<Result<_, _>>()?),
        other => other.clone(),
    })
}

/// `try_requests`: several trial requests as one visit. What one writes the next one reads (a note made by the
/// first can be read by the second, a login's token used by the third), except in a system's own database on a
/// server (`Chain`), which the answer then says; the cookies an answer sets are sent with the requests after it,
/// and a later request can use an earlier answer (`${1.body.user.token}`). Nothing of it is kept: the whole visit
/// is undone at its end.
pub(crate) fn trial_requests(conn: &Connection, sys: &crate::System, a: TryRequests) -> Result<Value, String> {
    if a.requests.is_empty() || a.requests.len() > MAX_CHAIN {
        return Err(format!("requests 里放 1 到 {MAX_CHAIN} 个请求。"));
    }
    let whole = conn.savepoint("hc_try").map_err(db)?;
    let chain = Chain::default();
    let mut answers: Vec<Value> = vec![];
    let mut jar: serde_json::Map<String, Value> = Default::default();
    let mut failed = None;
    for (i, request) in a.requests.into_iter().enumerate() {
        // What it refers to is put in, then it is read as any request is.
        let ready = serde_json::to_value(RequestAsWritten::from(&request)).map_err(|e| e.to_string()).and_then(|v| filled(&v, &answers)).and_then(|v| serde_json::from_value::<RunFunction>(v).map_err(|e| format!("第 {} 个请求填好以后不成样子：{e}", i + 1)));
        let mut request = match ready {
            Ok(r) => r,
            Err(e) => {
                failed = Some(format!("第 {} 个请求：{e}", i + 1));
                break;
            }
        };
        // The cookies the answers so far have set go with it, under the ones it names itself.
        let mut cookies = jar.clone();
        if let Some(Value::Object(own)) = &request.cookies {
            cookies.extend(own.clone());
        }
        if !cookies.is_empty() {
            request.cookies = Some(Value::Object(cookies));
        }
        let answer = match tried(conn, sys, request, Some(&chain)) {
            Ok(a) => a,
            Err(e) => {
                failed = Some(format!("第 {} 个请求：{e}", i + 1));
                break;
            }
        };
        // `Set-Cookie: sid=abc; Path=/`: kept for the next ones; one that is taken back is taken out.
        let set = match &answer["headers"] {
            Value::Object(h) => h.iter().filter(|(k, _)| k.eq_ignore_ascii_case("set-cookie")).flat_map(|(_, v)| match v {
                Value::Array(a) => a.iter().filter_map(|x| x.as_str().map(String::from)).collect::<Vec<_>>(),
                other => other.as_str().map(String::from).into_iter().collect(),
            }).collect::<Vec<_>>(),
            _ => vec![],
        };
        for cookie in set {
            let Some((name, value)) = cookie.split(';').next().and_then(|c| c.split_once('=')) else { continue };
            let gone = cookie.to_ascii_lowercase().contains("max-age=0") || cookie.to_ascii_lowercase().contains("expires=thu, 01 jan 1970");
            match gone || value.trim().is_empty() {
                true => drop(jar.remove(name.trim())),
                false => drop(jar.insert(name.trim().to_string(), json!(value.trim().trim_matches('"')))),
            }
        }
        answers.push(answer);
    }
    let apart = chain.apart.get();
    drop(chain);
    whole.rollback();
    let note = match apart {
        false => "这些请求是连着试的：前一个写下的后一个读得到，最后全部不算数，线上什么都没变。".to_string(),
        true => format!(
            "这些请求是连着试的，最后全部不算数，线上什么都没变。这个系统自己的数据在 {} 里，试运行就在线上的数据库上做、每一步做完就撤回：前一个请求写进系统自己数据库的，后一个读不到，每一个都从线上的数据读起；写进记录（集合）的，后一个读得到。",
            crate::appdata::kind(&sys.name)
        ),
    };
    let mut out = json!({ "answers": answers, "dry_run": true, "note": note });
    if let Some(e) = failed {
        out["stopped"] = json!(e);
    }
    Ok(out)
}

/// A request as it was written, to be filled (`filled`) and read again: `RunFunction`, whose every field is what
/// the caller sent.
#[derive(serde::Serialize)]
struct RequestAsWritten {
    path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    method: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    query: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    body: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    member_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    member: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    headers: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cookies: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    raw: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    timer: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    params: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    files: Option<Value>,
}

impl From<&RunFunction> for RequestAsWritten {
    fn from(r: &RunFunction) -> Self {
        let files = r.files.as_ref().map(|fs| Value::Array(fs.iter().map(|f| json!({ "field": f.field, "name": f.name, "type": f.kind, "text": f.text, "base64": f.base64 })).collect()));
        // What was not given is left out again, so that it reads back as it was.
        let files = files.map(|mut v| {
            for f in v.as_array_mut().into_iter().flatten() {
                if let Some(o) = f.as_object_mut() {
                    o.retain(|_, x| !x.is_null());
                }
            }
            v
        });
        RequestAsWritten { path: r.path.clone(), method: r.method.clone(), query: r.query.clone(), body: r.body.clone(), member_id: r.member_id, member: r.member.clone(), headers: r.headers.clone(), cookies: r.cookies.clone(), raw: r.raw.clone(), timer: r.timer, params: r.params.clone(), files }
    }
}

/// `a=1&b=%E5%B0%8F` as pairs of text.
pub(crate) fn pairs(text: &str) -> Vec<(String, String)> {
    let decode = |s: &str| percent_encoding::percent_decode_str(&s.replace('+', " ")).decode_utf8_lossy().into_owned();
    text.split('&').filter(|p| !p.is_empty()).map(|p| p.split_once('=').unwrap_or((p, ""))).map(|(k, v)| (decode(k), decode(v))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A run that wrote and used its own database (`alone`), failed once its answer was read, at each place that does
    /// so (its own transaction ended; its own database refused the commit, or did not say whether it kept it; kept
    /// there and the harness's half refused): it still says what it did, so it never waits in a batch.
    #[test]
    fn a_run_that_failed_after_its_answer_still_says_what_it_did() {
        for why in ["its own transaction ended", "refused", "not known whether kept", OWN_KEPT] {
            let mut out = Outcome { status: 200, body: json!({ "ok": true }), wrote: true, alone: true, ..Default::default() };
            out.fail(why.to_string());
            assert_eq!((out.status, &out.body, out.error.as_deref()), (500, &Value::Null, Some(why)));
            assert_eq!((out.wrote, out.alone, out.may_wait()), (true, true, false), "{why}");
        }
    }

    /// A thread's engine makes a new context for each run. Its first has the globals of every later one: the
    /// engine gave `DOMException` to the first context of a runtime alone, and no run has it.
    #[test]
    fn a_thread_s_first_run_has_the_globals_of_its_later_ones() {
        let rt = Runtime::new().unwrap();
        let globals = || -> Vec<String> {
            let ctx = Context::full(&rt).unwrap();
            ctx.with(|ctx| {
                prelude(&ctx).unwrap();
                ctx.eval("Object.getOwnPropertyNames(globalThis).sort()").unwrap()
            })
        };
        let (first, later) = (globals(), globals());
        assert_eq!(first, later);
        assert!(!first.iter().any(|name| name == "DOMException"), "README.md names a run's globals, and this is not one");
    }
}
