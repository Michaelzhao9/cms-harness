//! The live site of one system as static files, for any static host or CDN: every public page (page files and record pages),
//! every other published site file (scripts transpiled, as the site serves them), the uploads, `sitemap.xml`,
//! `robots.txt` and a `404.html`. Pages are fetched through the server's own router, so what is written is exactly
//! what a visitor gets. Forms, sign-in and the API still need the server; pages that use them are listed.

use crate::Shared;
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
        write(&page_file(dir, to), &body)?;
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
    // The site's own 404 page, for hosts that serve 404.html.
    if site {
        let (_, body) = get(app, "/__export_missing__").await?;
        for root in &roots {
            write(&root.join("404.html"), &body)?;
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
    pub tables: usize,
    pub routes: usize,
}

/// System `sys` taken out of the harness into `dir`, to live on its own: its front end as served (`site/`, the pages
/// rendered as visitors get them, its files and uploads), its own data (`data/app.db`, the tables its back end made),
/// what its front end asks of a back end (`INTERFACE.md`, from `_server/interface.md`) and a `README.md` saying all
/// this. Nothing of the harness goes with it: no ledger, no accounts of the back office, no keys, no `_server/` code.
/// Whoever takes it gives it a back end of their own that answers what `INTERFACE.md` lists.
pub async fn take_out(app: &Shared, sys: &crate::System, dir: &Path) -> Result<TakenOut, String> {
    if dir.exists() && std::fs::read_dir(dir).map(|mut d| d.next().is_some()).unwrap_or(false) {
        return Err(format!("{} 不是空的：拿出去的东西要放进一个空文件夹。", dir.display()));
    }
    let site = export(app, sys, &dir.join("site")).await?;
    let data = dir.join("data");
    std::fs::create_dir_all(&data).map_err(|e| format!("建不了 {}：{e}", data.display()))?;
    let (interface, routes, tables) = {
        let conn = sys.conn();
        let interface = crate::site::file(&conn, crate::site::Mode::Live, crate::appdata::INTERFACE)?.unwrap_or_default();
        let routes = crate::appdata::routes(&conn, true)?.unwrap_or_default();
        let held = sys.app(&conn)?;
        let app_db = held.as_ref().ok_or("系统自己的数据现在开不了。")?;
        crate::appdata::copy(&sys.home, &sys.name, &data.join("app.db"))?;
        let tables = crate::appdata::describe(app_db)?["tables"].as_array().map_or(0, Vec::len);
        (interface, routes, tables)
    };
    let listed: String = routes.iter().map(|r| format!("- {} {}\n", r.method, r.path)).collect();
    let interface_text = if interface.trim().is_empty() { format!("# 接口\n\n这个系统没有写接口说明。它的前端请求这些地址：\n\n{listed}") } else { interface };
    std::fs::write(dir.join("INTERFACE.md"), interface_text).map_err(|e| e.to_string())?;
    let readme = format!(
        "# {name}\n\n从 harness 里拿出来的系统，可以完全独立运行。\n\n- `site/`：前端，就是访客看到的样子（页面、文件、上传的图片），放到任何能放网站的地方就能打开。\n- `data/app.db`：这个系统自己的数据（{tables} 张表），一个 SQLite 文件。\n- `INTERFACE.md`：前端要向后端请求的地址（{n} 个）。要让登录、提交、查询这些功能继续工作，照着它给前端配一个后端，用 `data/app.db` 里的数据回答。\n\n里面没有 harness 的东西：没有后台账号、没有密钥、没有 harness 的代码。\n",
        name = sys.name,
        n = routes.len()
    );
    std::fs::write(dir.join("README.md"), readme).map_err(|e| e.to_string())?;
    Ok(TakenOut { site, tables, routes: routes.len() })
}
