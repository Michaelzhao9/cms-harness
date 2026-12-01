//! What a surface's assistant may call: that surface's own function files that say so, and nothing else.
//!
//! A function file declares it beside its code (`export const assistant = { read: "…", change: "…" }`), so the
//! declaration is drafted, published and restored with the function. The surface as a whole may say what it is in
//! `<surface>/_fn/_assistant.js` (`export const about = "…"`). Both are plain text for the model, in the surface's
//! own words; the kernel reads them and gives them no meaning.

use crate::db::Connection;
use crate::llm::ToolDef;
use crate::site::Mode;
use serde_json::{json, Value};

/// The longest a declaration's sentence, or a surface's `about`, may be.
const MAX_SAYS: usize = 4000;
/// A tool's name, as the model providers take one.
const MAX_NAME: usize = 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Called with GET, at once.
    Read,
    /// Called with POST and a JSON body, once the member approved it.
    Change,
}

/// One way a function is offered to the assistant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offered {
    /// What the model calls it: `read_books`, `change_books`.
    pub tool: String,
    pub kind: Kind,
    /// The function as the surface names it: its path under `_fn`, without the extension (`books`).
    pub function: String,
    /// Its address: `/shelf/_fn/books`.
    pub path: String,
    /// What whoever built the surface wrote about it.
    pub says: String,
}

/// What a surface offers its assistant, and how ready it is.
#[derive(Clone, Debug, Default)]
pub struct Listed {
    pub tools: Vec<Offered>,
    /// The surface in its own words (`_assistant.js`); empty when it says nothing.
    pub about: String,
    /// How many functions with an address the surface has, and how many of them declare something.
    pub functions: usize,
    pub declared: usize,
    /// Declarations that could not be used: (file, why).
    pub faults: Vec<(String, String)>,
}

/// The surface's function files as `mode` sees them (`surface`: `""` for the site, whose functions are those in
/// no surface's folder).
fn files(conn: &Connection, surface: &str, mode: Mode) -> Vec<String> {
    let there = match mode {
        Mode::Live => "published IS NOT NULL",
        Mode::Preview => "draft_deleted = 0 AND coalesce(draft, published) IS NOT NULL",
    };
    let Ok(mut stmt) = conn.prepare(&format!("SELECT path FROM site_files WHERE {there} ORDER BY path")) else { return vec![] };
    let all: Vec<String> = stmt.query_map([], |r| r.get(0)).map(|rows| rows.flatten().collect()).unwrap_or_default();
    let ends = crate::ends::load(conn, mode == Mode::Preview);
    all.into_iter().filter(|p| crate::func::is_fn_path(p) && crate::ends::of(&ends, p).map_or("", |e| e.name.as_str()) == surface).collect()
}

/// A function file's path without its extension, when it is a script.
fn stem(path: &str) -> Option<&str> {
    [".js", ".mjs", ".ts"].iter().find_map(|ext| path.strip_suffix(ext))
}

/// The function as the surface names it: its file's path inside the surface, without the `_fn` folder.
fn named(surface: &str, stem: &str) -> String {
    let inside = if surface.is_empty() { stem } else { stem.strip_prefix(&format!("{surface}/")).unwrap_or(stem) };
    inside.split('/').filter(|part| *part != crate::func::DIR).collect::<Vec<_>>().join("/")
}

/// One sentence of a declaration: text, or nothing.
fn sentence(v: &Value, file: &str, key: &str) -> Result<Option<String>, String> {
    match v {
        Value::Null => Ok(None),
        Value::String(s) if s.trim().is_empty() => Ok(None),
        Value::String(s) if s.chars().count() <= MAX_SAYS => Ok(Some(s.trim().to_string())),
        Value::String(_) => Err(format!("{file} 的 assistant.{key} 太长：最多 {MAX_SAYS} 个字。")),
        _ => Err(format!("{file} 的 assistant.{key} 要是一句话（文字），或者 null。")),
    }
}

/// Everything `surface` offers its assistant, read from its files as `mode` sees them: what is published for the
/// assistant itself, the drafts for whoever is building (`check_end`).
pub fn of(conn: &Connection, surface: &str, mode: Mode) -> Listed {
    let mut out = Listed::default();
    let mut taken = std::collections::HashSet::new();
    for file in files(conn, surface, mode) {
        let Some(stem) = stem(&file) else { continue };
        let Ok(Some(source)) = crate::site::file(conn, mode, &file) else { continue };
        if crate::func::is_module(&file) {
            // The surface's own word about itself: the one module the assistant reads.
            let about = format!("{}{}/_assistant", if surface.is_empty() { String::new() } else { format!("{surface}/") }, crate::func::DIR);
            if stem == about {
                match crate::func::declared(conn, mode, &file, &source, "about") {
                    Ok(Value::String(s)) if s.chars().count() <= MAX_SAYS => out.about = s.trim().to_string(),
                    Ok(Value::Null) => {}
                    Ok(_) => out.faults.push((file.clone(), format!("{file} 的 about 要是一段文字，最多 {MAX_SAYS} 个字。"))),
                    Err(e) => out.faults.push((file.clone(), e)),
                }
            }
            continue;
        }
        // A file another answers for (`api.js` beside `api/todos.js`) still has its own address.
        if crate::func::file_of(conn, mode, &format!("/{stem}")).is_none_or(|(found, _)| found != file) {
            continue;
        }
        out.functions += 1;
        let said = match crate::func::declared(conn, mode, &file, &source, "assistant") {
            Ok(Value::Null) => continue,
            Ok(v) if v.is_object() => sentence(&v["read"], &file, "read").and_then(|r| Ok((r, sentence(&v["change"], &file, "change")?))),
            Ok(_) => Err(format!("{file} 的 assistant 要是一个对象：{{ read: \"…\", change: \"…\" }}。")),
            Err(e) => Err(e),
        };
        let (read, change) = match said {
            Ok(both) => both,
            Err(e) => {
                out.faults.push((file.clone(), e));
                continue;
            }
        };
        if read.is_none() && change.is_none() {
            continue;
        }
        out.declared += 1;
        let function = named(surface, stem);
        for (kind, says) in [(Kind::Read, read), (Kind::Change, change)] {
            let Some(says) = says else { continue };
            let base: String = function.replace('/', "__").chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').take(MAX_NAME - 12).collect();
            let prefix = if kind == Kind::Read { "read" } else { "change" };
            // Two functions whose names come out the same are told apart by a number.
            let tool = (1..).map(|n| if n == 1 { format!("{prefix}_{base}") } else { format!("{prefix}_{base}_{n}") }).find(|t| !taken.contains(t)).unwrap_or_default();
            taken.insert(tool.clone());
            out.tools.push(Offered { tool, kind, function: function.clone(), path: format!("/{stem}"), says });
        }
    }
    out
}

/// The tools as the model is given them.
pub fn defs(tools: &[Offered]) -> Vec<ToolDef> {
    tools
        .iter()
        .map(|t| match t.kind {
            Kind::Read => ToolDef {
                name: t.tool.clone(),
                description: format!("读取，直接做。{}", t.says),
                input_schema: json!({ "type": "object", "properties": {
                    "query": { "type": "object", "description": "查询参数（网址 ? 后面的那些），没有就不写。", "additionalProperties": { "type": "string" } }
                } }),
            },
            Kind::Change => ToolDef {
                name: t.tool.clone(),
                description: format!("改动：先给本人看，本人同意了才真的做。{}", t.says),
                input_schema: json!({ "type": "object", "properties": {
                    "summary": { "type": "string", "description": "一句话说清这一步要做什么，给本人看，用他说话的语言。" },
                    "body": { "type": "object", "description": "这次调用的内容（POST 的 JSON）。" }
                }, "required": ["summary", "body"] }),
            },
        })
        .collect()
}

/// How ready a surface is for its assistant: how many of its functions say something for it, whether it says what
/// it is, whether its pages call the assistant's API, and the declarations that cannot be used.
pub fn ready(conn: &Connection, surface: &str, mode: Mode) -> Value {
    let listed = of(conn, surface, mode);
    let there = match mode {
        Mode::Live => "published",
        Mode::Preview => "CASE WHEN draft_deleted = 1 THEN NULL ELSE coalesce(draft, published) END",
    };
    let ends = crate::ends::load(conn, mode == Mode::Preview);
    let calls_api = conn
        .prepare(&format!("SELECT path, {there} FROM site_files"))
        .and_then(|mut s| s.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))).map(|rows| rows.flatten().collect::<Vec<_>>()))
        .unwrap_or_default()
        .into_iter()
        .filter(|(path, _)| !crate::site::is_binary(path) && !crate::func::is_fn_path(path) && crate::ends::of(&ends, path).map_or("", |e| e.name.as_str()) == surface)
        .any(|(_, text)| text.is_some_and(|t| t.contains(super::API)));
    json!({
        "functions": listed.functions, "declared": listed.declared, "about": !listed.about.is_empty(), "calls_api": calls_api,
        "faults": listed.faults.iter().map(|(file, why)| json!({ "file": file, "why": why })).collect::<Vec<_>>(),
    })
}
