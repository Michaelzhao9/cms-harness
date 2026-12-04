//! A handed-over site's own forms, answered. When a site is recognized, a form its pages post to an address of
//! the site that nothing answers (a script of the old server that did not come with the files) is given a back
//! end, as a builder would write it (`appdata`): a table each sending is a row of (a migration), a function that
//! keeps it and sends the visitor back to the page they sent it from, the route that runs that function at the
//! form's address with its lines in the interface description, and the table's form in the admin (`appforms`),
//! under the name the page gives the form. All are drafts, published with the rest: nothing answers a visitor
//! before. The page is never changed.
//!
//! Not drafted: a form sent elsewhere or with GET (a search), one an address of the system or the harness already
//! answers, one with a password (it would be kept where the admin lists it), one a surface's pages send (only the
//! site itself is the system's own address space), one on a database of another kind than SQLite (its table is
//! made otherwise). A file sent with a form is not kept. What was drafted is kept in the lens (`KEY`), so that
//! recognizing again drafts nothing twice and a route a person took away stays away.
//!
//! A form takes what the server takes from a visitor's own submission (`access::submit`): at most
//! `access::MAX_SUBMIT_BYTES` a sending and `access::PUBLIC_PER_HOUR` an hour from one address, refused in the same
//! words; a sending with nothing filled in keeps nothing.

use crate::appdata::{INTERFACE, MIGRATIONS, ROUTES};
use crate::appforms::FORMS;
use crate::db::Connection;
use crate::site::Mode;
use serde_json::{json, Value};
use std::collections::HashSet;

/// The lens's record of the forms given a back end: `[{ "form": "POST /send.php", "table", "name", "fields":
/// [{ "column", "label", "kind" }] }]`.
pub const KEY: &str = "inboxes";
/// Most fields of one form kept.
const MAX_FIELDS: usize = 50;
/// Most pages of one form the lens records (`pages`): one on more (a form in the layout of every page) is marked
/// `more`, and kept answered until recognizing finds it on none.
const MAX_PAGES: usize = 20;
/// The columns every table has besides the form's own.
const SENT: &str = "提交时间";
const PAGE: &str = "页面";
/// The table every form's function counts its senders in, a row a sending from an address, kept an hour.
const SENDERS: &str = "inbox_senders";

/// What recognizing drafts for a surface's forms (`plan`): the files, the lens's new entries, and why a form
/// that looked like one to answer was not given a back end (by its place among the forms).
#[derive(Default)]
pub struct Plan {
    pub files: Vec<(String, String)>,
    pub entries: Vec<Value>,
    pub why: Vec<(usize, String)>,
}

/// `name` as a table's or a column's: lower-case letters, digits and `_`, never empty or starting with a digit.
fn ident(name: &str, or: &str) -> String {
    let words: Vec<String> = name.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_ascii_lowercase).collect();
    let out: String = words.join("_").chars().take(40).collect();
    let out = out.trim_end_matches('_');
    match out.chars().next() {
        None => or.to_string(),
        Some(c) if c.is_ascii_digit() || out.starts_with("sqlite_") => format!("f_{out}"),
        Some(_) => out.to_string(),
    }
}

/// The paths of the system's drafted files under `prefix`.
fn paths(conn: &Connection, prefix: &str) -> Result<Vec<String>, String> {
    conn.prepare("SELECT path FROM site_files WHERE substr(path, 1, length(?1)) = ?1 AND draft_deleted = 0 AND coalesce(draft, published) IS NOT NULL ORDER BY path")
        .and_then(|mut s| s.query_map([prefix], |r| r.get::<_, String>(0)).map(|rows| rows.flatten().collect()))
        .map_err(|e| format!("读取站点文件失败：{e}"))
}

/// A JSON list among the system's drafted files (`[]` for none); `None` when it is there but no list.
fn list_in(conn: &Connection, path: &str) -> Result<Option<Vec<Value>>, String> {
    Ok(match crate::site::file(conn, Mode::Preview, path)? {
        None => Some(vec![]),
        Some(text) => serde_json::from_str::<Value>(&text).ok().and_then(|v| v.as_array().cloned()),
    })
}

/// What to draft for the `forms` recognizing found on surface `end` of system `system` (`recognize`'s summary),
/// the lens (`lens`) saying which were given a back end before. Reads, writes nothing.
pub fn plan(conn: &Connection, system: &str, end: &str, forms: &Value, lens: &Value) -> Result<Plan, String> {
    let mut out = Plan::default();
    let had: Vec<&str> = lens[KEY].as_array().into_iter().flatten().filter_map(|h| h["form"].as_str()).collect();
    let routes = crate::appdata::routes(conn, false).ok().flatten().unwrap_or_default();
    let mut todo = vec![];
    for (i, f) in forms.as_array().into_iter().flatten().enumerate() {
        let (action, to) = (f["action"].as_str().unwrap_or_default(), f["to"].as_str().unwrap_or_default());
        // An address as a route names one: a path, no pattern, nothing that is code or a new line in a file.
        let plain = to.starts_with('/') && to.bytes().all(|b| b.is_ascii_alphanumeric() || b"/._~%-".contains(&b));
        if f["method"] != "POST" || f["elsewhere"] == true || had.contains(&action) || !plain {
            continue;
        }
        // Answered already: by the harness (its API, accounts, uploads, a collection's own form post at `/<name>/new`,
        // the sitemap and robots.txt), a function, or a route of the system.
        let rel = to.trim_start_matches('/');
        let harness = ["api/v1/", "account/", "uploads/"].iter().any(|p| rel.starts_with(p)) || ["sitemap.xml", "robots.txt"].contains(&rel) || (to.matches('/').count() == 2 && to.ends_with("/new"));
        if crate::appdata::reserved(to) || harness || crate::func::file_of(conn, Mode::Preview, to).is_some() || crate::appdata::find(&routes, "POST", to).is_some() {
            continue;
        }
        let fields: Vec<&Value> = f["fields"].as_array().into_iter().flatten().collect();
        let why = if fields.iter().any(|x| x["type"] == "password") {
            Some("这个表单有密码框：不替它存，免得密码存在后台人人看得见的地方。要接住它，请让 AI 写它的后端。".to_string())
        } else if !end.is_empty() {
            Some("这个端的表单没有自动接上：只有网站本身的表单会自动接上。要接住它，请让 AI 写它的后端。".to_string())
        } else if crate::appdata::kind(system) != "SQLite" {
            Some(format!("这个系统的数据在 {} 上：表单没有自动接上。要接住它，请让 AI 写它的后端。", crate::appdata::kind(system)))
        } else {
            None
        };
        match why {
            Some(w) => out.why.push((i, w)),
            None => todo.push((i, f)),
        }
    }
    if todo.is_empty() {
        return Ok(out);
    }
    let (Some(mut routes), Some(mut shown)) = (list_in(conn, ROUTES)?, list_in(conn, FORMS)?) else {
        let w = format!("{ROUTES} 或 {FORMS} 不是一个 JSON 列表：表单没有自动接上。改好它们再认一次。");
        out.why.extend(todo.iter().map(|(i, _)| (*i, w.clone())));
        return Ok(out);
    };
    // The names taken: tables a migration or a form names, functions there are.
    let migrations = paths(conn, MIGRATIONS)?;
    let mut texts = String::new();
    for m in &migrations {
        texts.push_str(&crate::site::file(conn, Mode::Preview, m)?.unwrap_or_default().to_ascii_lowercase());
    }
    let functions: HashSet<String> = paths(conn, "_server/_fn/")?.into_iter().collect();
    let mut taken: HashSet<String> = shown.iter().filter_map(|s| s["table"].as_str().map(String::from)).collect();
    taken.insert(SENDERS.to_string());
    let mut described = crate::site::file(conn, Mode::Preview, INTERFACE)?.unwrap_or_else(|| "# 接口说明\n".into());
    let (mut next, width) = migrations
        .iter()
        .filter_map(|m| {
            let digits: String = m[MIGRATIONS.len()..].chars().take_while(char::is_ascii_digit).collect();
            Some((digits.parse::<u64>().ok()?, digits.len()))
        })
        .max()
        .map_or((1, 3), |(n, w)| (n + 1, w.max(3)));
    if !texts.contains(SENDERS) {
        out.files.push((
            format!("{MIGRATIONS}{next:0width$}-{}.sql", SENDERS.replace('_', "-")),
            format!("-- Written when the site was recognized: who sent a form of the site within the hour, by address as the server\n-- counts a visitor, so that one address sends at most {} an hour. A row older than an hour is deleted.\nCREATE TABLE IF NOT EXISTS {SENDERS} (\n  sent_by TEXT NOT NULL,\n  at TEXT NOT NULL DEFAULT (datetime('now'))\n);\n", crate::access::PUBLIC_PER_HOUR),
        ));
        next += 1;
    }
    for (_, f) in todo {
        let to = f["to"].as_str().unwrap_or_default();
        let stem = to.trim_end_matches('/').rsplit('/').next().unwrap_or_default();
        let stem = ident(stem.split('.').next().unwrap_or_default(), "form");
        let mut table = format!("inbox_{stem}");
        let mut k = 2;
        while taken.contains(&table) || texts.contains(&table) || functions.contains(&format!("_server/_fn/{table}.js")) {
            table = format!("inbox_{stem}_{k}");
            k += 1;
        }
        taken.insert(table.clone());
        // The form's own fields, each a column; a file is not kept.
        let mut used: HashSet<String> = ["id", "sent_at", "page"].map(String::from).into();
        let mut columns: Vec<(String, String, String, &str, bool)> = vec![];
        for x in f["fields"].as_array().into_iter().flatten().filter(|x| x["type"] != "file").take(MAX_FIELDS) {
            let name = x["name"].as_str().unwrap_or_default();
            let base = ident(name, &format!("field_{}", columns.len() + 1));
            let (mut column, mut k) = (base.clone(), 2);
            while used.contains(&column) {
                column = format!("{base}_{k}");
                k += 1;
            }
            used.insert(column.clone());
            let label = x["label"].as_str().unwrap_or(name).to_string();
            columns.push((name.to_string(), column, label, if x["type"] == "textarea" { "long_text" } else { "text" }, x["type"] != "hidden"));
        }
        if columns.is_empty() {
            continue;
        }
        let action = f["action"].as_str().unwrap_or_default();
        let name = f["name"].as_str().map(String::from).unwrap_or_else(|| stem.clone());
        let migration = format!("{MIGRATIONS}{next:0width$}-{}.sql", table.replace('_', "-"));
        next += 1;
        let defs: String = columns.iter().map(|c| format!(",\n  \"{}\" TEXT", c.1)).collect();
        out.files.push((migration, format!("-- Written when the site was recognized: what visitors send with the form at {action}, a row each.\nCREATE TABLE IF NOT EXISTS {table} (\n  id INTEGER PRIMARY KEY,\n  sent_at TEXT NOT NULL DEFAULT (datetime('now')),\n  page TEXT{defs}\n);\n")));
        let insert = format!(
            "INSERT INTO {table} (page{}) VALUES (?{})",
            columns.iter().map(|c| format!(", \"{}\"", c.1)).collect::<String>(),
            ", ?".repeat(columns.len())
        );
        let names: Vec<&str> = columns.iter().map(|c| c.0.as_str()).collect();
        // Each field's name and whether a visitor fills it in (not hidden; every one, when the form has none such).
        let visible = columns.iter().any(|c| c.4);
        let fields: Vec<(&str, bool)> = columns.iter().map(|c| (c.0.as_str(), c.4 || !visible)).collect();
        // The names, the only text from the page, go in last: nothing in them is read as a placeholder.
        let script = FUNCTION
            .replace("{ACTION}", action)
            .replace("{TABLE}", &table)
            .replace("{SENDERS}", SENDERS)
            .replace("{MAX_BYTES}", &crate::access::MAX_SUBMIT_BYTES.to_string())
            .replace("{PER_HOUR}", &crate::access::PUBLIC_PER_HOUR.to_string())
            .replace("{INSERT}", &serde_json::to_string(&insert).map_err(|e| e.to_string())?)
            .replace("{FIELDS}", &serde_json::to_string(&fields).map_err(|e| e.to_string())?);
        out.files.push((format!("_server/_fn/{table}.js"), script));
        described.push_str(&format!(
            "\n## POST {to}\n\n网站页面上的表单「{}」提交到这里，像浏览器提交表单那样（application/x-www-form-urlencoded 或 multipart/form-data），字段：{}。谁都可以提交。每次提交存成表 {table} 的一行（带提交时间和从哪个页面提交的），回答 303，回到那个页面，地址后面加 ?sent=1。和访客自己的提交一样：一次最多 {} 字节（超过回答 400），同一个地址一小时最多 {} 次（超过回答 429），什么都没填的不存（回答 400）；拒绝时回答一个说明原因的网页。没有验证码。\n",
            name.replace(['\n', '\r'], " "),
            serde_json::to_string(&names).map_err(|e| e.to_string())?,
            crate::access::MAX_SUBMIT_BYTES,
            crate::access::PUBLIC_PER_HOUR
        ));
        routes.push(json!({ "method": "POST", "path": to, "fn": table }));
        let mut fields = vec![json!({ "column": "sent_at", "label": SENT, "kind": "datetime" }), json!({ "column": "page", "label": PAGE, "kind": "text" })];
        fields.extend(columns.iter().map(|c| json!({ "column": c.1, "label": c.2, "kind": c.3 })));
        let list: Vec<&str> = ["sent_at"].into_iter().chain(columns.iter().take(4).map(|c| c.1.as_str())).collect();
        shown.push(json!({ "table": table, "title": name, "order": "id desc", "list": list, "fields": fields }));
        let mut entry = json!({ "form": action, "table": table, "name": name, "fields": fields });
        paged(&mut entry, &f["on"]);
        out.entries.push(entry);
    }
    if !out.entries.is_empty() {
        let pretty = |v: Vec<Value>| serde_json::to_string_pretty(&v).map(|t| t + "\n").map_err(|e| e.to_string());
        out.files.push((ROUTES.to_string(), pretty(routes)?));
        out.files.push((INTERFACE.to_string(), described));
        out.files.push((FORMS.to_string(), pretty(shown)?));
    }
    Ok(out)
}

/// The function a form's address runs. Only a path of this site is gone back to: what the browser says the form
/// was sent from, without its host; the home page when it says nothing usable. Refused, the visitor gets a page
/// saying why, as the server's own form posts do (`members::submit_form`), in the browser's first language.
const FUNCTION: &str = r##"// Written when the site was recognized: what is sent with the form at {ACTION} is kept as a row of {TABLE},
// and the visitor goes back to the page they sent it from. It takes what the server takes from a visitor's own
// submission: at most {MAX_BYTES} bytes a sending and {PER_HOUR} an hour from one address (counted in {SENDERS}, each
// kept an hour); a sending with nothing filled in keeps nothing.
const INSERT = {INSERT};
const MAX_BYTES = {MAX_BYTES};
const PER_HOUR = {PER_HOUR};
const SAID = {
  title: ["没有提交成功", "Not submitted"],
  back: ["返回修改", "Go back and fix it"],
  empty: ["什么都没有填写，没有提交。", "Nothing was filled in, so nothing was sent."],
  long: ["提交的内容太长了。", "The submission is too long."],
  often: ["提交太频繁：每小时最多 {PER_HOUR} 次，请过一会儿再试。", "Too many submissions: at most {PER_HOUR} an hour. Please try again later."],
};
// Each field's name, and whether a visitor fills it in.
const FIELDS = {FIELDS};

// Text's length in UTF-8 bytes, as the server measures a submission.
function bytes(text) {
  let n = 0;
  for (const c of text) {
    const p = c.codePointAt(0);
    n += p < 0x80 ? 1 : p < 0x800 ? 2 : p < 0x10000 ? 3 : 4;
  }
  return n;
}

// The page a refused sending is answered with: Chinese unless the browser's first language is another.
function refused(req, status, why) {
  const first = String(req.headers["accept-language"] || "").split(",")[0].trim().toLowerCase();
  const k = first === "" || first.startsWith("zh") ? 0 : 1;
  const html = `<!doctype html><html lang="${k ? "en" : "zh-CN"}"><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>${SAID.title[k]}</title><body style="font:16px/1.6 -apple-system,'PingFang SC',sans-serif;max-width:36rem;margin:15vh auto;padding:0 24px"><h1 style="font-size:22px">${SAID.title[k]}</h1><p>${SAID[why][k]}</p><p><a href="javascript:history.back()">${SAID.back[k]}</a></p>`;
  return reply(status, html, { headers: { "Content-Type": "text/html; charset=utf-8", "Content-Security-Policy": "default-src 'none'; style-src 'unsafe-inline'" } });
}

export default function (req) {
  const body = req.body && typeof req.body === "object" ? req.body : {};
  const values = FIELDS.map(([name]) => (body[name] == null ? null : String(body[name])));
  if (!FIELDS.some(([, asked], i) => asked && values[i] !== null && values[i].trim() !== "")) return refused(req, 400, "empty");
  const kept = {};
  FIELDS.forEach(([name], i) => {
    if (values[i] !== null) kept[name] = values[i];
  });
  // A character is at least a byte: past the size in characters, it is past it in bytes, and not counted.
  const text = JSON.stringify(kept);
  if (text.length > MAX_BYTES || bytes(text) > MAX_BYTES) return refused(req, 400, "long");
  sql.run("DELETE FROM {SENDERS} WHERE at <= datetime('now', '-1 hour')");
  if (sql.one("SELECT count(*) AS n FROM {SENDERS} WHERE sent_by = ?", [req.ip]).n >= PER_HOUR) return refused(req, 429, "often");
  let back = String(req.headers.referer || "").replace(/^[a-z][a-z0-9+.-]*:\/\/[^\/]*/i, "").split("#")[0];
  if (!/^\/(?!\/)[\x21-\x7e]*$/.test(back) || back.includes("\\")) back = "/";
  sql.run(INSERT, [back.split("?")[0], ...values]);
  sql.run("INSERT INTO {SENDERS} (sent_by) VALUES (?)", [req.ip]);
  return reply(303, "", { headers: { Location: back + (back.includes("?") ? "&" : "?") + "sent=1" } });
}
"##;

/// Each form of the lens given a back end (`KEY`) with the pages of the site it is on now (`pages`), as recognizing
/// found `forms` (each with the pages it is on, `on`): none, when no page has it any more.
pub fn found_on(lens: &mut Value, forms: &Value) {
    for h in lens[KEY].as_array_mut().into_iter().flatten() {
        let on = forms.as_array().into_iter().flatten().find(|f| f["action"] == h["form"]).map_or(json!([]), |f| f["on"].clone());
        paged(h, &on);
    }
}

/// Entry `h` of the lens given the pages its form is on (`on`): at most `MAX_PAGES`, and `more` when there are more.
fn paged(h: &mut Value, on: &Value) {
    let on = on.as_array().cloned().unwrap_or_default();
    h["pages"] = json!(on.iter().take(MAX_PAGES).collect::<Vec<_>>());
    match on.len() > MAX_PAGES {
        true => h["more"] = json!(true),
        false => drop(h.as_object_mut().and_then(|o| o.remove("more"))),
    }
}

/// The published `routes` less those of a form no published page sends any more: a form's address is answered only
/// while a page of the published site still has that form (`pages`, kept by recognizing in the lens as published),
/// so taking the page away, taking the form off it, or wrapping the site again without it closes the address with
/// that release. A route a person wrote (another function, or another address) is left as it is. Read only when
/// the routes are read again (`System::routes`), and only when a route runs a function of a form's.
pub fn open(conn: &Connection, mut routes: Vec<crate::appdata::Route>) -> Vec<crate::appdata::Route> {
    if !routes.iter().any(|r| r.func.starts_with("inbox_")) {
        return routes;
    }
    let lens: Value = crate::site::file(conn, Mode::Live, crate::recognize::LENS).ok().flatten().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
    routes.retain(|r| match lens[KEY].as_array().into_iter().flatten().find(|h| h["table"] == r.func.as_str() && h["form"] == format!("{} {}", r.method, r.path)) {
        None => true,
        // ponytail: a form on more pages than are recorded stays answered until recognizing finds it on none.
        Some(h) => h["more"] == true || h["pages"].as_array().into_iter().flatten().filter_map(Value::as_str).any(|page| sends(conn, page, &r.path)),
    });
    routes
}

/// Whether published page `page`, served to visitors (not held back), has a form that POSTs to `to` (an action of
/// nothing is the page itself), read as recognizing reads an address (`recognize::site_path`).
fn sends(conn: &Connection, page: &str, to: &str) -> bool {
    if crate::site::held_back(conn, Mode::Live, page) {
        return false;
    }
    let Ok(Some(html)) = crate::site::file(conn, Mode::Live, page) else { return false };
    crate::canvas::tags(&html).iter().filter(|t| t.name == "form").any(|t| {
        let attrs = crate::canvas::attrs(&html, t);
        let attr = |name: &str| attrs.iter().find(|a| a.name == name).map(|a| a.value.trim().to_string());
        let action = attr("action").unwrap_or_default();
        let target = if action.is_empty() { Some(page.to_string()) } else { crate::recognize::site_path("", page, &action) };
        attr("method").is_some_and(|m| m.eq_ignore_ascii_case("post")) && target.is_some_and(|p| format!("/{p}") == to)
    })
}

/// The name of the table each of `forms` (as recognizing gives them) is kept in, as `stores_into`, and the table
/// (`table`, also its function's name), from the lens.
pub fn told(forms: &mut Value, lens: &Value) {
    for f in forms.as_array_mut().into_iter().flatten() {
        if let Some(h) = lens[KEY].as_array().into_iter().flatten().find(|h| h["form"] == f["action"]) {
            f["stores_into"] = h["name"].clone();
            f["table"] = h["table"].clone();
        }
    }
}

/// The forms given a back end, as the admin shows them before they are published: each with its fields by the
/// names the page gives them (`read_recognized`'s `inboxes`).
pub fn shown(lens: &Value) -> Vec<Value> {
    lens[KEY]
        .as_array()
        .into_iter()
        .flatten()
        .map(|h| {
            let fields: Vec<Value> = h["fields"].as_array().into_iter().flatten().map(|x| json!({ "id": x["column"], "name": x["label"], "kind": x["kind"] })).collect();
            json!({ "name": h["name"], "table": h["table"], "form": h["form"], "href": format!("/admin/d/{}", h["table"].as_str().unwrap_or_default()), "fields": fields })
        })
        .collect()
}
