//! `check_page`: what is wrong with a draft page, as the preview would render it. The builder (the chat, or an
//! agent over MCP) writes a page and then looks at it here, instead of waiting for a person to notice.
//!
//! Read from the server's own render, with no browser: the render error if there is one, links and files that
//! lead nowhere, and the handful of omissions a careful builder would fix.

use crate::canvas::{attrs, tags, Tag};
use crate::App;
use crate::db::Connection;
use serde_json::{json, Value};

/// Addresses looked up for one page; a page with more is checked up to here and says so.
// ponytail: each internal link is rendered once to see whether it exists; cache per publish if this is ever slow.
const MAX_TARGETS: usize = 60;

/// Text with tags taken out and whitespace collapsed, cut to `max` characters.
fn text(html: &str, max: usize) -> String {
    let mut out = String::new();
    let mut inside = false;
    for c in html.chars() {
        match c {
            '<' => inside = true,
            '>' if inside => {
                inside = false;
                out.push(' ');
            }
            _ if !inside => out.push(c),
            _ => {}
        }
    }
    let joined = out.split_whitespace().collect::<Vec<_>>().join(" ");
    let entity = joined.replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#x2f;", "/").replace("&#39;", "'");
    if entity.chars().count() > max {
        format!("{}…", entity.chars().take(max).collect::<String>())
    } else {
        entity
    }
}

/// What an element holds: from its start tag to its closing tag.
fn inner<'a>(html: &'a str, tag: &Tag) -> &'a str {
    let rest = &html[tag.open_end..];
    let close = format!("</{}", tag.name);
    let end = rest.to_ascii_lowercase().find(&close).unwrap_or(rest.len());
    &rest[..end]
}

/// Where an `href` or `src` leads on this site (`/about`), or `None` for another site, an anchor, `mailto:`.
fn target(page: &str, raw: &str) -> Option<String> {
    // As the browser reads the attribute: a template writes `/` as `&#x2f;`.
    let raw = raw.replace("&#x2f;", "/").replace("&#x2F;", "/").replace("&#47;", "/").replace("&amp;", "&");
    let raw = raw.trim();
    let path = raw.split(['#', '?']).next().unwrap_or_default();
    if path.is_empty() || path.starts_with("//") || path.split('/').next().is_some_and(|first| first.contains(':')) {
        return None;
    }
    let joined = if path.starts_with('/') {
        path.to_string()
    } else {
        // Beside the page: `about` on `/shop/index` is `/shop/about`.
        format!("{}/{}", page.rsplit_once('/').map_or("", |(dir, _)| dir), path)
    };
    // As the browser walks it: `.` stays, `..` goes up, and never above the site.
    let mut parts: Vec<&str> = vec![];
    for part in joined.split('/').skip(1) {
        match part {
            "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    let abs = format!("/{}", parts.join("/"));
    // The server's own pages and the preview's helpers are not the site's.
    (!["/_hc/", "/admin", "/api/", "/mcp"].iter().any(|p| abs.starts_with(p))).then_some(abs)
}

/// Whether an address answers in the drafts.
fn exists(app: &App, sys: &crate::System, conn: &Connection, path: &str) -> bool {
    match path.strip_prefix("/uploads/") {
        // A member's file is kept apart from the media library's.
        Some(name) if name.starts_with("m/") => crate::media::read_member_file(sys, conn, &name[2..]).is_some(),
        Some(name) => crate::media::read(sys, name).is_some(),
        None => crate::pages::draft_status(app, sys, conn, path) != 404,
    }
}

pub fn page(app: &App, sys: &crate::System, conn: &Connection, path: &str, member: Option<&Value>) -> Result<Value, String> {
    if !path.starts_with('/') || path.len() > 300 {
        return Err("path 是页面的网址，以 / 开头：比如 / 是首页，/about 是 about.html。".into());
    }
    if member.is_some_and(|m| !m.is_object()) {
        return Err("member 是一个对象，写上这个会员的属性，比如 {\"name\": \"王老师\", \"kind\": \"teacher\"}。".into());
    }
    // As a browser asks: the page is found by the path, and the query is the template's to read.
    let (at, query) = path.split_once('?').unwrap_or((path, ""));
    // One person for the template, for the rules its lists pass and for the door.
    let member = member.map(|m| crate::members::tried(conn, m));
    let (status, body) = crate::pages::draft_as(app, sys, conn, at, &crate::func::pairs(query), member.clone());
    let mut out = inspect(app, sys, conn, at, status, &String::from_utf8_lossy(&body));
    out["path"] = json!(path);
    // What the surface this page is in will say to this visitor or member once it is live.
    out["door"] = json!(match crate::ends::door(conn, &crate::ends::load(conn, true), at.trim_start_matches('/'), member.as_ref()) {
        crate::ends::Door::Open => "open",
        crate::ends::Door::Login => "login",
        crate::ends::Door::Refused => "refused",
    });
    Ok(out)
}

/// What `page` says of a page already rendered (`status`, `html`): for a caller that needs the render itself too.
pub fn inspect(app: &App, sys: &crate::System, conn: &Connection, path: &str, status: u16, html: &str) -> Value {
    if status == 500 {
        return json!({ "path": path, "status": 500, "ok": false, "error": text(html, 800) });
    }
    if status == 404 {
        // Its file may be there and still be no page: a fragment that cannot be drawn without its page.
        let fragment = crate::site::pulled_in(conn, crate::site::Mode::Preview).is_ok_and(|pulled| crate::pages::candidates(path.trim_start_matches('/')).iter().any(|file| pulled.contains(file)));
        let error = if fragment { "这个网址的文件是别的模板 include 或 extends 进去的片段，单独画不出来，所以它不是页面：去检查用到它的那个页面。" } else { "草稿里没有这个页面：检查网址，或者先用 write_site_file 写出它的文件。" };
        return json!({ "path": path, "status": 404, "ok": false, "error": error });
    }
    if (300..400).contains(&status) {
        return json!({ "path": path, "status": status, "ok": true, "note": "这个网址会跳转到别处。" });
    }

    let all = tags(html);
    let attr = |tag: &Tag, name: &str| attrs(html, tag).into_iter().find(|a| a.name.eq_ignore_ascii_case(name)).map(|a| a.value);
    let named = |name: &'static str| all.iter().filter(move |t| t.name == name);

    let title = named("title").next().map(|t| text(inner(html, t), 120)).unwrap_or_default();
    let headings: Vec<String> = all.iter().filter(|t| matches!(t.name.as_str(), "h1" | "h2" | "h3")).map(|t| format!("{} {}", t.name, text(inner(html, t), 80))).collect();
    let h1 = named("h1").count();
    let images_without_alt = named("img").filter(|t| attr(t, "alt").is_none()).count();
    // An upload wider than a card, put on the page whole: every visitor downloads all of it.
    let images_sent_whole = named("img")
        .filter(|t| attr(t, "srcset").is_none())
        .filter_map(|t| attr(t, "src"))
        .filter(|src| src.strip_prefix(sys.upload_url().as_str()).and_then(|name| crate::media::info(sys, name)).is_some_and(|(w, _, _)| w > 828))
        .count();

    let (mut links, mut files): (Vec<String>, Vec<String>) = (vec![], vec![]);
    // A page may name the same address a hundred thousand times (a menu): each is kept once, without a scan.
    let mut seen: std::collections::HashSet<(bool, String)> = std::collections::HashSet::new();
    for t in &all {
        let (list, raw) = match t.name.as_str() {
            "a" => (&mut links, attr(t, "href")),
            "link" => (&mut files, attr(t, "href")),
            "img" | "script" | "source" | "video" | "audio" | "iframe" => (&mut files, attr(t, "src")),
            _ => continue,
        };
        if let Some(to) = raw.and_then(|r| target(path, &r)) {
            if seen.insert((t.name == "a", to.clone())) {
                list.push(to);
            }
        }
    }
    let mut warnings: Vec<String> = vec![];
    if links.len() + files.len() > MAX_TARGETS {
        warnings.push(format!("这一页的链接和文件有 {} 个，只检查了前 {MAX_TARGETS} 个。", links.len() + files.len()));
        files.truncate(MAX_TARGETS);
        links.truncate(MAX_TARGETS - files.len());
    }
    let broken: Vec<String> = links.into_iter().filter(|l| !exists(app, sys, conn, l)).collect();
    let missing: Vec<String> = files.into_iter().filter(|f| !exists(app, sys, conn, f)).collect();

    if title.is_empty() {
        warnings.push("页面没有 <title>：浏览器标签和搜索结果里会没有名字。".into());
    }
    if !named("meta").any(|t| attr(t, "name").is_some_and(|n| n.eq_ignore_ascii_case("viewport"))) {
        warnings.push("没有 <meta name=\"viewport\">：手机上会按电脑的宽度缩小显示。".into());
    }
    if !named("html").any(|t| attr(t, "lang").is_some_and(|l| !l.is_empty())) {
        warnings.push("<html> 没有 lang 属性：读屏软件和翻译工具不知道页面是什么语言。".into());
    }
    match h1 {
        0 => warnings.push("页面没有 h1 标题。".into()),
        1 => {}
        n => warnings.push(format!("页面有 {n} 个 h1：一个页面一个主标题。")),
    }
    if images_without_alt > 0 {
        warnings.push(format!("{images_without_alt} 张图片没有 alt：有内容的图写上说明，纯装饰的写 alt=\"\"。"));
    }
    if images_sent_whole > 0 {
        warnings.push(format!("{images_sent_whole} 张上传的图片是整张原图直接放上去的：改用 {{{{ img(图片, alt=…) }}}}，或者只要网址时用 {{{{ 图片|thumb(640) }}}}，访客才不用下载整张大图。"));
    }
    // Script the page carries inside itself, and what it loads from sites not allowed, never runs on the live site.
    let will_not_work = crate::wrap::policy(conn, path, html, &crate::pages::script_origins(conn, true));
    let mut out = json!({
        "path": path, "status": status, "ok": broken.is_empty() && missing.is_empty() && will_not_work.is_empty(),
        "title": title, "headings": headings, "broken_links": broken, "missing_files": missing, "will_not_work": will_not_work,
        "images_without_alt": images_without_alt, "warnings": warnings, "bytes": html.len(),
    });
    // A page of a front end taken in as it came is not this environment's to tidy: how it is written is said to
    // be its own, so that nobody mends a file that was to stay byte for byte.
    if crate::site::as_is(conn, crate::site::Mode::Preview, path.trim_start_matches('/')).is_some() {
        out["warnings"] = json!([]);
        out["as_is"] = json!("这一页属于原样包进来的前端（wrap_project）：它照原样发出去，页面里直接写的脚本照常执行。它怎么写（viewport、lang、h1、alt）是它自己的事，不要为这些去改它的文件；要管的只有 broken_links、missing_files 和 will_not_work。");
    }
    out
}
