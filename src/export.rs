//! The live site of one system as static files, for any static host or CDN: every public page (page files and record pages),
//! every other published site file (scripts transpiled, as the site serves them), the uploads, `sitemap.xml`,
//! `robots.txt` and a `404.html`. Pages are fetched through the server's own router, so what is written is exactly
//! what a visitor gets. Forms, sign-in and the API still need the server; pages that use them are listed.

use crate::Shared;
use serde_json::{json, Value};
use axum::http::{Request, StatusCode};
use std::path::{Path, PathBuf};
use tower::ServiceExt;

pub struct Summary {
    pub pages: usize,
    pub files: usize,
    pub uploads: usize,
    /// Pages with a form or sign-in link: on a static host they need the server for that part.
    pub need_server: Vec<String>,
}

/// Where a page's file goes: `/` and `/dir/` as `index.html`, `/about` as `about.html` (static hosts serve both
/// without the extension).
fn page_file(dir: &Path, path: &str) -> PathBuf {
    let rel = path.trim_start_matches('/');
    if rel.is_empty() || rel.ends_with('/') {
        dir.join(rel).join("index.html")
    } else {
        dir.join(format!("{rel}.html"))
    }
}

/// A page without the shield's trap link (`shield::TRAP`): on a host of its own nothing answers it.
fn untrapped(page: &str) -> std::borrow::Cow<'_, str> {
    let open = format!("<a href=\"{}", crate::shield::TRAP);
    match page.find(&open).and_then(|i| page[i..].find("</a>").map(|j| (i, i + j + "</a>".len()))) {
        Some((from, to)) => format!("{}{}", &page[..from], &page[to..]).into(),
        None => page.into(),
    }
}

async fn get(app: &Shared, path: &str) -> Result<(StatusCode, Vec<u8>), String> {
    get_on(app, path, None).await
}

async fn get_on(app: &Shared, path: &str, host: Option<&str>) -> Result<(StatusCode, Vec<u8>), String> {
    let uri = crate::routes::encode(path);
    let mut req = Request::get(uri.as_str());
    if let Some(h) = host {
        req = req.header(axum::http::header::HOST, h);
    }
    let req = req.body(axum::body::Body::empty()).map_err(|e| e.to_string())?;
    // The router never fails: its error type is Infallible.
    let resp = match crate::api::router(app.clone()).oneshot(req).await {
        Ok(r) => r,
        Err(never) => match never {},
    };
    let status = resp.status();
    let body = axum::body::to_bytes(resp.into_body(), 64 << 20).await.map_err(|e| format!("读取 {path} 失败：{e}"))?;
    Ok((status, body.to_vec()))
}

fn write(to: &Path, bytes: &[u8]) -> Result<(), String> {
    // Every file goes inside the folder asked for: an address with a `..` in it never climbs out.
    if to.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return Err(format!("不写到输出文件夹外面：{}", to.display()));
    }
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建目录 {} 失败：{e}", parent.display()))?;
    }
    std::fs::write(to, bytes).map_err(|e| format!("写入 {} 失败：{e}", to.display()))
}

/// Writes system `sys`'s live site into `dir`. A system other than `site` is answered at its 端 alone: what of it
/// is in no 端 has no address, and the site's own files (`sitemap.xml`, `robots.txt`, the not-found page) are
/// `site`'s.
pub async fn export(app: &Shared, sys: &crate::System, dir: &Path) -> Result<Summary, String> {
    let site = sys.name == crate::systems::SITE;
    let (pages, files, domains) = {
        let conn = sys.conn();
        let ends: Vec<String> = crate::ends::load(&conn, false).into_iter().map(|e| e.name).collect();
        let answered = |path: &str| site || ends.iter().any(|e| path.trim_start_matches('/').split('/').next() == Some(e.as_str()));
        // (path to fetch, host to send, path to write under `dir`)
        let mut pages: Vec<(String, Option<String>, String)> = vec![];
        let mut domains = vec![];
        match crate::langs::load(&conn, false) {
            None => pages.extend(crate::site::public_paths(&conn)?.into_iter().filter(|(p, _)| answered(p)).map(|(p, _)| (p.clone(), None, p))),
            Some(langs) => {
                for group in crate::site::language_groups(&conn, &langs)? {
                    for (code, path, _) in group.into_iter().filter(|(_, p, _)| answered(p)) {
                        match langs.get(&code).and_then(|l| l.domain.clone()) {
                            Some(d) => {
                                if !domains.contains(&d) {
                                    domains.push(d.clone());
                                }
                                pages.push((path.clone(), Some(d.clone()), format!("/{d}{path}")))
                            }
                            None => pages.push((path.clone(), None, path)),
                        }
                    }
                }
            }
        }
        let files: Vec<String> = conn
            .prepare("SELECT path FROM site_files WHERE published IS NOT NULL AND path NOT LIKE '%.html' ORDER BY path")
            .and_then(|mut s| s.query_map([], |r| r.get(0))?.collect::<crate::db::Result<Vec<String>>>())
            .map_err(|e| format!("读取站点文件失败：{e}"))?
            .into_iter()
            .filter(|p| answered(p))
            .collect();
        (pages, files, domains)
    };
    let mut summary = Summary { pages: 0, files: 0, uploads: 0, need_server: vec![] };
    for (path, host, to) in &pages {
        let (status, body) = get_on(app, path, host.as_deref()).await?;
        if status != StatusCode::OK {
            continue;
        }
        let text = String::from_utf8_lossy(&body);
        if text.contains("<form") || text.contains("/account/") {
            summary.need_server.push(to.clone());
        }
        write(&page_file(dir, to), untrapped(&text).as_bytes())?;
        summary.pages += 1;
    }
    // A language on its own domain is a site of its own (`<dir>/<domain>/`): it gets the shared files too.
    let roots: Vec<PathBuf> = std::iter::once(dir.to_path_buf()).chain(domains.iter().map(|d| dir.join(d))).collect();
    let own: &[&str] = if site { &["/sitemap.xml", "/robots.txt"] } else { &[] };
    for path in files.iter().map(|p| format!("/{p}")).chain(own.iter().map(|p| p.to_string())) {
        let (status, body) = get(app, &path).await?;
        if status == StatusCode::OK {
            for root in &roots {
                write(&root.join(path.trim_start_matches('/')), &body)?;
            }
            summary.files += 1;
        }
    }
    // Files held back from visitors (no page reaches them; `site::held_back`) answer 404 through the router, but a
    // take-out hands back every file that came in: these are copied from storage as they are.
    let held = { crate::site::held_back_files(&sys.conn(), crate::site::Mode::Live)? };
    for (path, bytes) in held {
        for root in &roots {
            write(&root.join(path.trim_start_matches('/')), &bytes)?;
        }
        summary.files += 1;
    }
    // The site's own 404 page, for hosts that serve 404.html.
    if site {
        let (_, body) = get(app, "/__export_missing__").await?;
        let page = untrapped(&String::from_utf8_lossy(&body)).into_owned();
        for root in &roots {
            write(&root.join("404.html"), page.as_bytes())?;
        }
    }
    // At the address its pages name them by (`System::upload_url`).
    let under = sys.upload_url().trim_start_matches('/').to_string();
    if let Ok(entries) = std::fs::read_dir(sys.uploads()) {
        for e in entries.flatten() {
            if e.path().is_file() {
                for root in &roots {
                    std::fs::create_dir_all(root.join(&under)).map_err(|err| format!("复制上传文件失败：{err}"))?;
                    std::fs::copy(e.path(), root.join(&under).join(e.file_name())).map_err(|err| format!("复制上传文件失败：{err}"))?;
                }
                summary.uploads += 1;
            }
        }
    }
    Ok(summary)
}


/// What `take_out` wrote.
pub struct TakenOut {
    pub site: Summary,
    /// Tables of its own data (`data/app.db`).
    pub tables: usize,
    /// Collections, each a file in `data/collections/`.
    pub collections: usize,
    /// Accounts in `data/people.json`.
    pub people: usize,
    /// Addresses of its own back end that `INTERFACE.md` lists.
    pub calls: usize,
    /// Addresses its front end calls that the harness answered: each needs a replacement.
    pub harness: usize,
}

/// One address the front end calls, for `INTERFACE.md`.
struct Call {
    /// Empty when only the address is known (found in the front end as it went out).
    method: String,
    address: String,
    files: Vec<String>,
    /// The code around the first place it is called: what it sends, what it reads of the answer.
    near: String,
    /// What answered it in the harness.
    answer: String,
}

/// System `sys` taken out of the harness into `dir`, to live on its own: its front end as served (`site/`), its
/// data (`data/app.db`, the tables its back end made; `data/collections/`, its collections; `data/people.json`,
/// its accounts with their password hashes), what its front end asks of a back end (`INTERFACE.md`, from what the
/// pages call, its routes and `_server/interface.md`, the addresses only the harness answered marked as such) and
/// a `README.md` saying all this. Nothing of the harness goes with it: no ledger, no accounts of the back office,
/// no keys, no function code. Whoever takes it gives it a back end of their own that answers what `INTERFACE.md` lists.
pub async fn take_out(app: &Shared, sys: &crate::System, dir: &Path) -> Result<TakenOut, String> {
    if dir.exists() && std::fs::read_dir(dir).map(|mut d| d.next().is_some()).unwrap_or(false) {
        return Err(format!("{} 不是空的：拿出去的东西要放进一个空文件夹。", dir.display()));
    }
    let site = export(app, sys, &dir.join("site")).await?;
    let data = dir.join("data");
    std::fs::create_dir_all(&data).map_err(|e| format!("建不了 {}：{e}", data.display()))?;
    let conn = sys.conn();
    let tables = {
        let held = sys.app(&conn)?;
        let app_db = held.as_ref().ok_or("系统自己的数据现在开不了。")?;
        crate::appdata::copy(&sys.home, &sys.name, &data.join("app.db"))?;
        // The record of which migrations were applied is the harness's own bookkeeping: it stays behind.
        crate::appdata::without_record(&data.join("app.db"))?;
        crate::appdata::describe(app_db)?["tables"].as_array().map_or(0, Vec::len)
    };
    let defs = crate::changes::live_defs(&conn)?;
    for (name, def) in &defs {
        let fail = |e: crate::db::Error| format!("读取集合 {name} 失败：{e}");
        let mut st = conn.prepare("SELECT id, published FROM records WHERE collection = ?1 AND published IS NOT NULL ORDER BY id").map_err(fail)?;
        let records: Vec<Value> = st
            .query_map([name], |r| {
                let mut doc: Value = serde_json::from_str(&r.get::<_, String>(1)?).unwrap_or_else(|_| json!({}));
                doc["id"] = json!(r.get::<_, i64>(0)?);
                Ok(doc)
            })
            .map_err(fail)?
            .collect::<Result<_, _>>()
            .map_err(fail)?;
        write(&data.join("collections").join(format!("{name}.json")), &pretty(&json!({ "definition": def, "records": records })))?;
    }
    let people = people(&conn)?;
    write(&data.join("people.json"), &pretty(&people))?;

    let names: Vec<String> = defs.iter().map(|(n, _)| n.clone()).collect();
    let routes = crate::appdata::routes(&conn, true)?.unwrap_or_default();
    let mut harness = harness_calls(&dir.join("site"), &names);
    let mut own: Vec<Call> = vec![];
    // ponytail: wrap's reader reads the drafted files, not the live ones; the same unless a change is waiting to be
    // published. Give it a mode if a system is ever taken out mid-change.
    for a in crate::wrap::read_front_end(sys, &conn, "")?["asks"].as_array().into_iter().flatten() {
        let method = a["method"].as_str().unwrap_or("GET");
        // The whole address where the front end puts a base before it (`wrap::read_front_end`).
        let path = a["full"].as_str().or(a["address"].as_str()).unwrap_or_default().split(['?', '#']).next().unwrap_or_default();
        let address = if path.starts_with('/') { path.to_string() } else { format!("/{}", path.trim_start_matches("./")) };
        let files: Vec<String> = a["files"].as_array().into_iter().flatten().filter_map(Value::as_str).map(|f| format!("site/{f}")).collect();
        let near = a["near"].as_str().unwrap_or_default().to_string();
        if let Some(what) = harness_service(&address, &names) {
            for f in &files {
                add(&mut harness, method, &address, &what, f, &near);
            }
            continue;
        }
        let answer = match crate::appdata::find(&routes, method, &address) {
            Some((r, _)) => format!("原来由 `_server/routes.json` 的 `{} {}` 接住，交给函数 `{}`。", r.method, r.path, r.func),
            None => "原来就没有东西接它：`_server/routes.json` 里没有这个地址。".into(),
        };
        let guess = if a["method_is"] == "guess" { "方法是猜的，打开文件确认一下。" } else { "" };
        own.push(Call { method: method.into(), address, files, near, answer: format!("{answer}{guess}") });
    }
    let unasked: Vec<&crate::appdata::Route> =
        routes.iter().filter(|r| !own.iter().any(|c| crate::appdata::find(std::slice::from_ref(*r), &c.method, &c.address).is_some())).collect();
    let written = crate::site::file(&conn, crate::site::Mode::Live, crate::appdata::INTERFACE)?.unwrap_or_default();
    drop(conn);

    let entry = |c: &Call, tail: &str| {
        let head = if c.method.is_empty() { c.address.clone() } else { format!("{} {}", c.method, c.address) };
        let files: Vec<String> = c.files.iter().map(|f| format!("`{f}`")).collect();
        format!("### `{head}`{tail}\n\n{}\n\n用到它的文件：{}\n\n前端里调用它的地方：\n\n~~~~\n{}\n~~~~\n\n", c.answer, files.join("、"), c.near.trim())
    };
    let mut doc = format!("# 接口：{}\n\n前端（`site/` 里的页面和脚本）会请求下面这些地址。给它配一个后端，就是让这些地址照样回答。\n\n", sys.name);
    doc += &format!("## 要换掉的 harness 服务（{} 个）\n\n这些地址原来由 harness 自己回答，拿出去以后没有了：每一个都要你的后端接住，或者把前端里的调用改掉。\n\n", harness.len());
    doc.extend(harness.iter().map(|c| entry(c, " — harness 服务，需要替换")));
    doc += &format!("## 这个系统自己的后端地址（{} 个）\n\n前端文件里写着要请求的地址。回答的样子看调用处读了哪些字段。\n\n", own.len());
    doc.extend(own.iter().map(|c| entry(c, "")));
    if !unasked.is_empty() {
        doc += "## 后端有、前端里没找到调用的地址\n\n可能是脚本拼出来的地址，也可能已经没人用了。\n\n";
        doc.extend(unasked.iter().map(|r| format!("- `{} {}`：函数 `{}`\n", r.method, r.path, r.func)));
        doc += "\n";
    }
    if !written.trim().is_empty() {
        doc += &format!("## 原来写的接口说明\n\n{}\n", written.trim());
    }
    write(&dir.join("INTERFACE.md"), doc.as_bytes())?;
    let readme = format!(
        "# {name}\n\n从 harness 里拿出来的系统，可以完全独立运行。\n\n\
- `site/`：前端，就是访客看到的样子（页面、文件、上传的图片），放到任何能放网站的地方就能打开。\n\
- `data/app.db`：这个系统自己的数据表（{tables} 张），一个 SQLite 文件。\n\
- `data/collections/`：这个系统的集合（{collections} 个），每个一个 JSON 文件：`definition` 是字段的定义，`records` 是线上的每一条记录（`id` 是它原来的编号）。\n\
- `data/people.json`：这个系统的人员（{people} 个账号），说明见下面。\n\
- `INTERFACE.md`：前端要向后端请求的地址。标着“harness 服务，需要替换”的 {harness} 个原来由 harness 回答，拿出去以后要你的后端接住；另外 {own} 个是这个系统自己的后端地址。\n\n\
## 人员\n\n`people.json` 里 `tags` 是这个系统可以给人的标签（角色），`people` 是每个账号：\n\n\
- `id`：原来的编号，集合记录里指向某个人的字段存的就是它。\n\
- `account`：登录用的账号（邮箱，或者一个名字），`name`：显示的名字。\n\
- `tags`：这个人带的标签；`attributes`：给这个人记的其他属性。\n\
- `status`：`active` 能登录，`disabled` 停用了不能登录。`created`：建账号的时间，`last_login`：最近一次登录。\n\
- `end`：账号属于哪个端，空的是整个系统的。\n\
- `password_hash`：密码的 Argon2id 哈希，标准的 PHC 写法（`$argon2id$v=19$m=…,t=…,p=…$盐$哈希`）。原来的密码照样能登录：登录时用任何 Argon2 库拿用户输入的密码去验证它（Node 的 `argon2.verify(hash, password)`，Python argon2-cffi 的 `PasswordHasher().verify(hash, password)`，Rust 的 `argon2` crate 的 `verify_password`）。\n\n\
里面没有 harness 的东西：没有后台账号、没有登录会话、没有密钥、没有 harness 的代码，也没有这个系统函数的代码。\n",
        name = sys.name,
        collections = defs.len(),
        people = people["people"].as_array().map_or(0, Vec::len),
        harness = harness.len(),
        own = own.len(),
    );
    write(&dir.join("README.md"), readme.as_bytes())?;
    Ok(TakenOut { site, tables, collections: defs.len(), people: people["people"].as_array().map_or(0, Vec::len), calls: own.len() + unasked.len(), harness: harness.len() })
}

fn pretty(v: &Value) -> Vec<u8> {
    serde_json::to_vec_pretty(v).unwrap_or_default()
}

/// The accounts of the system on `conn`, each with its password hash as stored (a standard Argon2id PHC string), and
/// the tags it can give them.
fn people(conn: &crate::db::Connection) -> Result<Value, String> {
    let fail = |e: crate::db::Error| format!("读取人员失败：{e}");
    let mut st = conn.prepare("SELECT id, email, name, status, created_at, last_login, data, surface, password_hash FROM members ORDER BY id").map_err(fail)?;
    let people: Vec<Value> = st
        .query_map([], |r| {
            let mut data: Value = serde_json::from_str(&r.get::<_, String>(6)?).unwrap_or_else(|_| json!({}));
            let tags = crate::members::tags_of(&data);
            if let Some(o) = data.as_object_mut() {
                o.remove(crate::members::TAGS);
            }
            Ok(json!({
                "id": r.get::<_, i64>(0)?, "account": r.get::<_, String>(1)?, "name": r.get::<_, String>(2)?, "tags": tags, "attributes": data,
                "status": r.get::<_, String>(3)?, "created": r.get::<_, String>(4)?, "last_login": r.get::<_, Option<String>>(5)?,
                "end": r.get::<_, String>(7)?, "password_hash": r.get::<_, String>(8)?,
            }))
        })
        .map_err(fail)?
        .collect::<Result<_, _>>()
        .map_err(fail)?;
    let mut tags: Vec<String> = vec![];
    let all = match crate::ends::people(conn) {
        Some(p) => p.tags,
        None => crate::ends::load(conn, false).into_iter().flat_map(|e| e.tags).collect(),
    };
    for t in all {
        if !tags.contains(&t) {
            tags.push(t);
        }
    }
    Ok(json!({ "tags": tags, "people": people }))
}

/// What the harness did at `address` (a path), when only the harness answers it: what someone taking the system out
/// must replace. `collections`: the system's, whose forms post to `/<collection>/new`.
fn harness_service(address: &str, collections: &[String]) -> Option<String> {
    let seg: Vec<&str> = address.split('/').filter(|s| !s.is_empty()).collect();
    let data = |c: &str| format!("数据在 `data/collections/{c}.json`。");
    Some(match seg.as_slice() {
        ["api", "v1", "members", "login" | "signup"] => "会员登录 / 注册。`POST` JSON `{email, password}`（注册多一个 `name`）→ `{ok: true, member: {id, email, name, end, …属性}}`，同时种下会话 cookie `hc_member`；不对时是 `{ok: false, error}`，状态码 400/401/429。账号和密码哈希在 `data/people.json`。".into(),
        ["api", "v1", "members", "logout"] => "会员退出。`POST`（`{everywhere: true}` 退出所有设备）→ `{ok: true}`，清掉 cookie `hc_member`。".into(),
        ["api", "v1", "members", "password"] => "会员改密码。`POST` JSON `{password: 原密码, new_password}` → `{ok: true}`；原密码不对是 401。".into(),
        ["api", "v1", "members", "me"] => "现在登录的是谁。`GET` → `{ok: true, member: {id, email, name, end, …属性} 或 null}`，凭 cookie `hc_member`。".into(),
        ["api", "v1", "members", "upload"] => "登录的会员上传一个文件。`POST` multipart，字段名 `file` → 文件的地址。".into(),
        ["api", "v1", "members", ..] => "harness 的会员接口。账号在 `data/people.json`。".into(),
        ["api", "v1", "content", c, rest @ ..] => {
            let how = match rest {
                [] => format!("集合 `{c}` 的记录。`GET` → `{{items: [...], more, cursor}}`（参数 `limit`、`cursor`、字段过滤）；`POST` JSON 一条新记录 → `{{id}}`。"),
                ["changes", ..] => format!("集合 `{c}` 有什么变了（`GET`，或者 `changes/stream` 一直推送）。"),
                _ => format!("集合 `{c}` 的一条记录。`GET` 读、`PATCH` JSON 改、`DELETE` 删。"),
            };
            format!("{how}{}", data(c))
        }
        ["api", "v1", "search", ..] => "搜索线上的记录。`GET ?q=…&collection=…&limit=…` → `{items: [...]}`。数据在 `data/collections/`。".into(),
        ["api", "v1", "media", ..] => "上传图片或文件。`POST` multipart，字段名 `file` → 文件的地址。".into(),
        ["api", "v1", "assistant", ..] => "harness 给会员的 AI 助手。".into(),
        ["api", "v1", ..] => "harness 自己的接口。".into(),
        ["account", which, ..] => format!("harness 的会员页面 `/account/{which}`（登录、注册、退出）：`GET` 是页面，`POST` 表单字段 `email`、`password`（注册多一个 `name`），成功后跳回原来的页面，种下 cookie `hc_member`。账号在 `data/people.json`。"),
        ["_hc", ..] => "harness 内部用的地址。".into(),
        [c, "new"] if collections.iter().any(|x| x == c) => format!("harness 接收的表单：`POST` 表单字段，在集合 `{c}` 里加一条记录，然后跳回 `next`（没有就回首页）并带上 `?sent=1`。{}", data(c)),
        _ if crate::func::is_fn_path(address.trim_matches('/')) => format!("这个系统在 harness 里的函数（`{address}`），在 harness 的运行时里跑，拿出去就没有了。照着调用处发了什么、读了什么，写你自己的接口。"),
        _ => return None,
    })
}

/// Adds a place `file` calls harness `address` at, once per address.
fn add(found: &mut Vec<Call>, method: &str, address: &str, what: &str, file: &str, near: &str) {
    match found.iter_mut().find(|c| c.address == address) {
        Some(c) => {
            if !c.files.iter().any(|f| f == file) {
                c.files.push(file.to_string());
            }
            if c.method.is_empty() {
                c.method = method.to_string();
            }
        }
        None => found.push(Call { method: method.into(), address: address.into(), files: vec![file.into()], near: near.into(), answer: what.into() }),
    }
}

/// Every address in the front end as it went out (`site`: rendered pages and served scripts) that only the harness
/// answers. Read as text: an address a script puts together from pieces is found by its first piece.
fn harness_calls(site: &Path, collections: &[String]) -> Vec<Call> {
    let mut found: Vec<Call> = vec![];
    for file in files_in(site) {
        let rel = file.strip_prefix(site).unwrap_or(&file).to_string_lossy().replace('\\', "/");
        if !matches!(rel.rsplit('.').next(), Some("html" | "js" | "mjs")) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&file) else { continue };
        let folder = rel.rsplit_once('/').map_or("", |(d, _)| d);
        let edge = |c: char| c.is_whitespace() || "\"'`()<>,;=${}[]|\\^*".contains(c);
        let mut start = 0;
        for (i, c) in text.char_indices().chain([(text.len(), ' ')]) {
            if !edge(c) {
                continue;
            }
            let token = text[start..i].split(['?', '#']).next().unwrap_or_default();
            let at = start;
            start = i + c.len_utf8();
            let token = token.strip_prefix("./").unwrap_or(token);
            let path = if token.starts_with('/') {
                token.to_string()
            } else if token.starts_with("_fn/") {
                if folder.is_empty() { format!("/{token}") } else { format!("/{folder}/{token}") }
            } else {
                continue;
            };
            let path = if path.len() > 1 { path.trim_end_matches('/').to_string() } else { path };
            if let Some(what) = harness_service(&path, collections) {
                add(&mut found, "", &path, &what, &format!("site/{rel}"), around(&text, at));
            }
        }
    }
    found
}

/// The text around offset `at`, cut at character boundaries.
fn around(text: &str, at: usize) -> &str {
    let (mut from, mut to) = (at.saturating_sub(160), (at + 240).min(text.len()));
    while !text.is_char_boundary(from) {
        from -= 1;
    }
    while !text.is_char_boundary(to) {
        to += 1;
    }
    &text[from..to]
}

fn files_in(dir: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(files_in(&p));
        } else {
            out.push(p);
        }
    }
    out.sort();
    out
}
