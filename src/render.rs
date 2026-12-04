//! minijinja environments. The admin templates are embedded in the binary; `.html` names autoescape.

use minijinja::Environment;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::sync::LazyLock;

pub const ADMIN_CSS: &str = include_str!("web/admin.css");
pub const ADMIN_JS: &str = include_str!("web/admin.js");

/// Short content hash of the stylesheet: pages link `admin.css?v=<this>`, so the long cache never serves a stale copy.
pub static CSS_VERSION: LazyLock<String> = LazyLock::new(|| hex::encode(Sha256::digest(ADMIN_CSS))[..12].to_string());
pub static JS_VERSION: LazyLock<String> = LazyLock::new(|| hex::encode(Sha256::digest(ADMIN_JS))[..12].to_string());

static ADMIN: LazyLock<Environment<'static>> = LazyLock::new(|| {
    let mut env = Environment::new();
    for (name, source) in [
        ("login.html", include_str!("web/templates/login.html")),
        ("icons.html", include_str!("web/templates/icons.html")),
        ("chat_apps.html", include_str!("web/templates/chat_apps.html")),
        ("base.html", include_str!("web/templates/base.html")),
        ("nav.html", include_str!("web/templates/nav.html")),
        ("home.html", include_str!("web/templates/home.html")),
        ("chat.html", include_str!("web/templates/chat.html")),
        ("chat_log.html", include_str!("web/templates/chat_log.html")),
        ("collection.html", include_str!("web/templates/collection.html")),
        ("record.html", include_str!("web/templates/record.html")),
        ("rows.html", include_str!("web/templates/rows.html")),
        ("media.html", include_str!("web/templates/media.html")),
        ("pictures.html", include_str!("web/templates/pictures.html")),
        ("lists.html", include_str!("web/templates/lists.html")),
        ("lists_item.html", include_str!("web/templates/lists_item.html")),
        ("confirm.html", include_str!("web/templates/confirm.html")),
        ("publish.html", include_str!("web/templates/publish.html")),
        ("releases.html", include_str!("web/templates/releases.html")),
        ("basics.html", include_str!("web/templates/basics.html")),
        ("assistant.html", include_str!("web/templates/assistant.html")),
        ("new.html", include_str!("web/templates/new.html")),
        ("timers.html", include_str!("web/templates/timers.html")),
        ("fit.html", include_str!("web/templates/fit.html")),
        ("hand.html", include_str!("web/templates/hand.html")),
        ("toolbox.html", include_str!("web/templates/toolbox.html")),
        ("navlinks.html", include_str!("web/templates/navlinks.html")),
        ("routine_run.html", include_str!("web/templates/routine_run.html")),
        ("settings.html", include_str!("web/templates/settings.html")),
        ("members.html", include_str!("web/templates/members.html")),
        ("people.html", include_str!("web/templates/people.html")),
        ("ops.html", include_str!("web/templates/ops.html")),
    ] {
        env.add_template(name, source).expect("embedded admin template parses");
    }
    env.add_filter("t", crate::i18n::filter);
    // A reply's few marks as HTML (`reply_html` escapes everything else).
    env.add_filter("md", |text: String| minijinja::Value::from_safe_string(reply_html(&text)));
    // Who made a change, as a person reads it: an outside AI's key by its name, not "key:…".
    env.add_filter("who", |name: String| name.strip_prefix("key:").map_or_else(|| name.clone(), |k| format!("接入的 AI「{k}」")));
    env.add_global("css_v", CSS_VERSION.as_str());
    env.add_global("js_v", JS_VERSION.as_str());
    env
});

/// Renders one embedded admin template.
pub fn admin_page(name: &str, ctx: Value) -> Result<String, String> {
    ADMIN
        .get_template(name)
        .and_then(|t| t.render(ctx))
        .map_err(|e| {
            // The innermost cause says what went wrong (an include wraps the real error).
            let mut why = e.to_string();
            let mut src = std::error::Error::source(&e);
            while let Some(s) = src {
                why = format!("{why}：{s}");
                src = s.source();
            }
            format!("渲染后台页面“{name}”失败：{why}")
        })
}

/// A reply's text as HTML, for the marks a model writes without being asked: `**bold**`, `*slanted*`,
/// `` `code` ``, `[a link](https://…)`, lines that begin with `- ` or `1. ` as a list, `#` lines as a heading,
/// `> ` lines as a quotation, rows of `| a | b |` as a table, lines between ``` fences as code kept as typed,
/// `---` as a rule, a blank line between paragraphs. Everything is escaped first and only these tags are written,
/// so what a model (or a page it read) says is never markup of its own; a link goes only to a web address or to a
/// page of this site. A mark left open (a reply still being written) stays as it was typed.
pub fn reply_html(text: &str) -> String {
    fn esc(s: &str) -> String {
        minijinja::HtmlEscape(s).to_string()
    }
    /// `**bold**` and `*slanted*` in text that is already escaped (escaping leaves `*` as it is).
    fn emphasis(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(a) = rest.find("**") {
            let Some(len) = rest[a + 2..].find("**").filter(|len| *len > 0) else { break };
            out.push_str(&slanted(&rest[..a]));
            out.push_str("<strong>");
            out.push_str(&slanted(&rest[a + 2..a + 2 + len]));
            out.push_str("</strong>");
            rest = &rest[a + 4 + len..];
        }
        out.push_str(&slanted(rest));
        out
    }
    /// `*slanted*`: the stars hug the words, so `2 * 3 * 4` is left alone.
    fn slanted(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(a) = rest.find('*') {
            let after = &rest[a + 1..];
            let close = after.find('*').filter(|len| *len > 0 && !after.starts_with(char::is_whitespace) && !after[..*len].ends_with(char::is_whitespace));
            match close {
                Some(len) => {
                    out.push_str(&rest[..a]);
                    out.push_str("<em>");
                    out.push_str(&after[..len]);
                    out.push_str("</em>");
                    rest = &after[len + 1..];
                }
                None => {
                    out.push_str(&rest[..a + 1]);
                    rest = after;
                }
            }
        }
        out.push_str(rest);
        out
    }
    /// Links in text that is not code, then its emphasis. A link that goes anywhere but the web or this site is
    /// left as it was typed.
    fn linked(text: &str) -> String {
        let mut out = String::new();
        let mut rest = text;
        while let Some(a) = rest.find('[') {
            let found = rest[a + 1..].find("](").and_then(|mid| {
                let (label, tail) = (&rest[a + 1..a + 1 + mid], &rest[a + 3 + mid..]);
                let end = tail.find(')')?;
                let url = tail[..end].trim();
                let outside = url.starts_with("https://") || url.starts_with("http://");
                let ok = (outside || (url.starts_with('/') && !url.starts_with("//"))) && !label.is_empty() && !label.contains('[') && !url.contains(char::is_whitespace);
                ok.then(|| (label, url, outside, a + 3 + mid + end + 1))
            });
            match found {
                Some((label, url, outside, next)) => {
                    out.push_str(&emphasis(&esc(&rest[..a])));
                    let new_tab = if outside { " target=\"_blank\" rel=\"noopener noreferrer\"" } else { "" };
                    out.push_str(&format!("<a href=\"{}\"{new_tab}>{}</a>", esc(url), emphasis(&esc(label))));
                    rest = &rest[next..];
                }
                None => {
                    out.push_str(&emphasis(&esc(&rest[..a + 1])));
                    rest = &rest[a + 1..];
                }
            }
        }
        out.push_str(&emphasis(&esc(rest)));
        out
    }
    /// One line's marks: code first, so nothing inside it is read as a mark.
    fn inline(line: &str) -> String {
        let mut out = String::new();
        let mut rest = line;
        while let Some(a) = rest.find('`') {
            let Some(len) = rest[a + 1..].find('`') else { break };
            out.push_str(&linked(&rest[..a]));
            out.push_str(&format!("<code>{}</code>", esc(&rest[a + 1..a + 1 + len])));
            rest = &rest[a + 2 + len..];
        }
        out.push_str(&linked(rest));
        out
    }
    /// A line that is one item of a list: (ordered, its text).
    fn item(line: &str) -> Option<(bool, &str)> {
        let line = line.trim_start();
        if let Some(text) = ["- ", "* ", "• "].iter().find_map(|m| line.strip_prefix(m)) {
            return Some((false, text));
        }
        let digits = line.chars().take_while(char::is_ascii_digit).count();
        (digits > 0 && digits < 4).then(|| line[digits..].strip_prefix(". ").or_else(|| line[digits..].strip_prefix("、"))).flatten().map(|text| (true, text))
    }
    /// A line that is one row of a table: its cells, as written.
    fn row(line: &str) -> Option<Vec<&str>> {
        let inner = line.trim().strip_prefix('|')?.strip_suffix('|')?;
        Some(inner.split('|').map(str::trim).collect())
    }
    /// The rows of a table as HTML: the row above a rule of dashes is its heading.
    fn table(rows: &[Vec<&str>]) -> String {
        let rule = |r: &Vec<&str>| !r.is_empty() && r.iter().all(|c| !c.is_empty() && c.chars().all(|ch| ch == '-' || ch == ':'));
        let headed = rows.len() > 1 && rule(&rows[1]);
        let cells = |r: &Vec<&str>, tag: &str| format!("<tr>{}</tr>", r.iter().map(|c| format!("<{tag}>{}</{tag}>", inline(c))).collect::<String>());
        let head = if headed { format!("<thead>{}</thead>", cells(&rows[0], "th")) } else { String::new() };
        let body: String = rows.iter().skip(if headed { 2 } else { 0 }).filter(|r| !rule(r)).map(|r| cells(r, "td")).collect();
        format!("<div class=\"tw\"><table>{head}<tbody>{body}</tbody></table></div>")
    }
    /// What is being gathered line by line until a line of another kind ends it.
    enum Block<'a> {
        None,
        Para(Vec<String>),
        List(bool, Vec<String>),
        Quote(Vec<String>),
        Table(Vec<Vec<&'a str>>),
        Code(Vec<&'a str>),
    }
    fn close(out: &mut String, block: Block) {
        match block {
            Block::None => {}
            Block::Para(lines) => out.push_str(&format!("<p>{}</p>", lines.join("<br>"))),
            Block::List(ordered, items) => {
                let tag = if ordered { "ol" } else { "ul" };
                out.push_str(&format!("<{tag}>{}</{tag}>", items.iter().map(|i| format!("<li>{i}</li>")).collect::<String>()));
            }
            Block::Quote(lines) => out.push_str(&format!("<blockquote>{}</blockquote>", lines.join("<br>"))),
            Block::Table(rows) => out.push_str(&table(&rows)),
            Block::Code(lines) => out.push_str(&format!("<pre><code>{}</code></pre>", esc(&lines.join("\n")))),
        }
    }
    let mut out = String::new();
    let mut block = Block::None;
    for line in text.lines() {
        let trimmed = line.trim();
        // Inside a fence every line is code, until the fence closes.
        if let Block::Code(lines) = &mut block {
            if trimmed.starts_with("```") {
                close(&mut out, std::mem::replace(&mut block, Block::None));
            } else {
                lines.push(line);
            }
            continue;
        }
        let heading = trimmed.trim_start_matches('#');
        if trimmed.starts_with("```") {
            close(&mut out, std::mem::replace(&mut block, Block::Code(vec![])));
        } else if trimmed.is_empty() {
            close(&mut out, std::mem::replace(&mut block, Block::None));
        } else if let Some(cells) = row(line) {
            match &mut block {
                Block::Table(rows) => rows.push(cells),
                _ => close(&mut out, std::mem::replace(&mut block, Block::Table(vec![cells]))),
            }
        } else if let Some((ordered, text)) = item(line) {
            match &mut block {
                Block::List(o, items) if *o == ordered => items.push(inline(text)),
                _ => close(&mut out, std::mem::replace(&mut block, Block::List(ordered, vec![inline(text)]))),
            }
        } else if let Some(text) = trimmed.strip_prefix("> ").or_else(|| (trimmed == ">").then_some("")) {
            match &mut block {
                Block::Quote(lines) => lines.push(inline(text)),
                _ => close(&mut out, std::mem::replace(&mut block, Block::Quote(vec![inline(text)]))),
            }
        } else if trimmed.starts_with('#') && heading.starts_with(' ') {
            close(&mut out, std::mem::replace(&mut block, Block::None));
            out.push_str(&format!("<p class=\"h\">{}</p>", inline(heading.trim())));
        } else if trimmed.len() >= 3 && ["-", "*", "_"].iter().any(|c| trimmed.replace(c, "").is_empty()) {
            close(&mut out, std::mem::replace(&mut block, Block::None));
            out.push_str("<hr>");
        } else {
            match &mut block {
                Block::Para(lines) => lines.push(inline(line)),
                _ => close(&mut out, std::mem::replace(&mut block, Block::Para(vec![inline(line)]))),
            }
        }
    }
    close(&mut out, block);
    out
}

#[cfg(test)]
mod reply_tests {
    use super::reply_html;

    #[test]
    fn a_reply_keeps_only_the_marks_it_is_given() {
        assert_eq!(reply_html("已经加了一条草稿：\n\n- 区域：北郊\n- 配送费：6 元\n\n按你说的**没有发布**。"), "<p>已经加了一条草稿：</p><ul><li>区域：北郊</li><li>配送费：6 元</li></ul><p>按你说的<strong>没有发布</strong>。</p>");
        assert_eq!(reply_html("1. 先改 `index.html`\n2. 再发布\n接着看"), "<ol><li>先改 <code>index.html</code></li><li>再发布</li></ol><p>接着看</p>");
        assert_eq!(reply_html("## 小结\n两行\n在一段里"), "<p class=\"h\">小结</p><p>两行<br>在一段里</p>");
        // What is not one of the marks is text, whoever wrote it.
        assert_eq!(reply_html("<script>alert(1)</script> **<b>x</b>**"), "<p>&lt;script&gt;alert(1)&lt;&#x2f;script&gt; <strong>&lt;b&gt;x&lt;&#x2f;b&gt;</strong></p>");
        assert_eq!(reply_html("`**不加粗**` 2 * 3 * 4 和 a**b"), "<p><code>**不加粗**</code> 2 * 3 * 4 和 a**b</p>");
        assert_eq!(reply_html("这是*强调*，不是 * 强调 *"), "<p>这是<em>强调</em>，不是 * 强调 *</p>");
        // A reply still being written: the open mark stays as typed.
        assert_eq!(reply_html("正在**改"), "<p>正在**改</p>");
        assert_eq!(reply_html(""), "");
        // A table: the row above the rule is its heading; without a rule, every row is a row.
        assert_eq!(reply_html("现在有：\n| 区域 | 配送费 |\n|---|---|\n| 城南 | **3 元** |\n完"), "<p>现在有：</p><div class=\"tw\"><table><thead><tr><th>区域</th><th>配送费</th></tr></thead><tbody><tr><td>城南</td><td><strong>3 元</strong></td></tr></tbody></table></div><p>完</p>");
        assert_eq!(reply_html("| a | <b> |"), "<div class=\"tw\"><table><tbody><tr><td>a</td><td>&lt;b&gt;</td></tr></tbody></table></div>");
    }

    #[test]
    fn code_is_kept_as_typed_and_a_link_goes_only_where_a_link_may() {
        // Between fences nothing is a mark, and an open fence (a reply still being written) is still code.
        assert_eq!(reply_html("改成：\n```html\n<p class=\"a\">**x**</p>\n  - y\n```\n好了"), "<p>改成：</p><pre><code>&lt;p class=&quot;a&quot;&gt;**x**&lt;&#x2f;p&gt;\n  - y</code></pre><p>好了</p>");
        assert_eq!(reply_html("```\nlet a = 1;"), "<pre><code>let a = 1;</code></pre>");
        // The web in a new tab, this site in this one; anything else stays text.
        assert_eq!(reply_html("看[文档](https://example.com/a?b=1&c=2)和[订单](/admin/c/orders)"), "<p>看<a href=\"https:&#x2f;&#x2f;example.com&#x2f;a?b=1&amp;c=2\" target=\"_blank\" rel=\"noopener noreferrer\">文档</a>和<a href=\"&#x2f;admin&#x2f;c&#x2f;orders\">订单</a></p>");
        for no in ["[x](javascript:alert(1))", "[x](//evil.example/a)", "[x](data:text/html,hi)", "[x](https://a.example/ b)", "[](https://a.example)"] {
            assert!(!reply_html(no).contains("<a "), "{no}");
        }
        assert_eq!(reply_html("[x](https://a.example/\"onmouseover=\"alert(1))"), "<p><a href=\"https:&#x2f;&#x2f;a.example&#x2f;&quot;onmouseover=&quot;alert(1\" target=\"_blank\" rel=\"noopener noreferrer\">x</a>)</p>");
        // A quotation and a rule.
        assert_eq!(reply_html("> 原话\n> 第二行\n\n---\n完"), "<blockquote>原话<br>第二行</blockquote><hr><p>完</p>");
    }
}

/// A reply's marks (`reply_html`'s) turned into what reads well as plain text in a chat app that shows none, as
/// WeChat: a heading is its own line in 【】, emphasis and code marks go and their words stay, a list item gets `• `
/// or its number, a table is one line per row (`heading: value` pairs joined with `，`), a link is
/// `label（address）`, a code block keeps its lines without the fences, a rule is a blank line, and a run of blank
/// lines is one.
pub fn reply_plain(text: &str) -> String {
    /// `**bold**` and `*slanted*` without their stars, by `reply_html`'s rules.
    fn unmarked(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(a) = rest.find("**") {
            let Some(len) = rest[a + 2..].find("**").filter(|len| *len > 0) else { break };
            out.push_str(&unslanted(&rest[..a]));
            out.push_str(&unslanted(&rest[a + 2..a + 2 + len]));
            rest = &rest[a + 4 + len..];
        }
        out.push_str(&unslanted(rest));
        out
    }
    fn unslanted(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(a) = rest.find('*') {
            let after = &rest[a + 1..];
            let close = after.find('*').filter(|len| *len > 0 && !after.starts_with(char::is_whitespace) && !after[..*len].ends_with(char::is_whitespace));
            match close {
                Some(len) => {
                    out.push_str(&rest[..a]);
                    out.push_str(&after[..len]);
                    rest = &after[len + 1..];
                }
                None => {
                    out.push_str(&rest[..a + 1]);
                    rest = after;
                }
            }
        }
        out.push_str(rest);
        out
    }
    /// `[label](address)` as `label（address）`, where `reply_html` would make it a link.
    fn unlinked(text: &str) -> String {
        let mut out = String::new();
        let mut rest = text;
        while let Some(a) = rest.find('[') {
            let found = rest[a + 1..].find("](").and_then(|mid| {
                let (label, tail) = (&rest[a + 1..a + 1 + mid], &rest[a + 3 + mid..]);
                let end = tail.find(')')?;
                let url = tail[..end].trim();
                let outside = url.starts_with("https://") || url.starts_with("http://");
                let ok = (outside || (url.starts_with('/') && !url.starts_with("//"))) && !label.is_empty() && !label.contains('[') && !url.contains(char::is_whitespace);
                ok.then(|| (label, url, a + 3 + mid + end + 1))
            });
            match found {
                Some((label, url, next)) => {
                    out.push_str(&unmarked(&rest[..a]));
                    out.push_str(&format!("{}（{url}）", unmarked(label)));
                    rest = &rest[next..];
                }
                None => {
                    out.push_str(&unmarked(&rest[..a + 1]));
                    rest = &rest[a + 1..];
                }
            }
        }
        out.push_str(&unmarked(rest));
        out
    }
    /// One line's marks gone: code first, its words kept as they are.
    fn inline(line: &str) -> String {
        let mut out = String::new();
        let mut rest = line;
        while let Some(a) = rest.find('`') {
            let Some(len) = rest[a + 1..].find('`') else { break };
            out.push_str(&unlinked(&rest[..a]));
            out.push_str(&rest[a + 1..a + 1 + len]);
            rest = &rest[a + 2 + len..];
        }
        out.push_str(&unlinked(rest));
        out
    }
    fn item(line: &str) -> Option<(bool, &str)> {
        let line = line.trim_start();
        if let Some(text) = ["- ", "* ", "• "].iter().find_map(|m| line.strip_prefix(m)) {
            return Some((false, text));
        }
        let digits = line.chars().take_while(char::is_ascii_digit).count();
        (digits > 0 && digits < 4).then(|| line[digits..].strip_prefix(". ").or_else(|| line[digits..].strip_prefix("、"))).flatten().map(|text| (true, text))
    }
    fn row(line: &str) -> Option<Vec<&str>> {
        let inner = line.trim().strip_prefix('|')?.strip_suffix('|')?;
        Some(inner.split('|').map(str::trim).collect())
    }
    /// A table's rows as lines: under a heading, each cell named by its column.
    fn table(out: &mut Vec<String>, rows: &[Vec<&str>]) {
        let rule = |r: &Vec<&str>| !r.is_empty() && r.iter().all(|c| !c.is_empty() && c.chars().all(|ch| ch == '-' || ch == ':'));
        let head = (rows.len() > 1 && rule(&rows[1])).then(|| &rows[0]);
        for r in rows.iter().skip(if head.is_some() { 2 } else { 0 }).filter(|r| !rule(r)) {
            let cells: Vec<String> = match head {
                Some(h) => r.iter().enumerate().map(|(i, c)| match h.get(i).map(|h| inline(h)).filter(|h| !h.is_empty()) {
                    Some(name) => format!("{name}: {}", inline(c)),
                    None => inline(c),
                }).collect(),
                None => r.iter().map(|c| inline(c)).collect(),
            };
            out.push(cells.join("，"));
        }
    }
    let mut out: Vec<String> = vec![];
    let (mut code, mut rows, mut number): (bool, Vec<Vec<&str>>, usize) = (false, vec![], 0);
    for line in text.lines() {
        let trimmed = line.trim();
        if code {
            if trimmed.starts_with("```") {
                code = false;
            } else {
                out.push(line.to_string());
            }
            continue;
        }
        if let Some(cells) = row(line) {
            rows.push(cells);
            continue;
        }
        if !rows.is_empty() {
            table(&mut out, &std::mem::take(&mut rows));
        }
        let listed = item(line);
        number = match listed {
            Some((true, _)) => number + 1,
            _ => 0,
        };
        let heading = trimmed.trim_start_matches('#');
        if trimmed.starts_with("```") {
            code = true;
        } else if trimmed.is_empty() {
            out.push(String::new());
        } else if let Some((ordered, text)) = listed {
            out.push(if ordered { format!("{number}. {}", inline(text)) } else { format!("• {}", inline(text)) });
        } else if let Some(text) = trimmed.strip_prefix("> ").or_else(|| (trimmed == ">").then_some("")) {
            out.push(inline(text));
        } else if trimmed.starts_with('#') && heading.starts_with(' ') {
            out.push(format!("【{}】", inline(heading.trim())));
        } else if trimmed.len() >= 3 && ["-", "*", "_"].iter().any(|c| trimmed.replace(c, "").is_empty()) {
            out.push(String::new());
        } else {
            out.push(inline(line));
        }
    }
    if !rows.is_empty() {
        table(&mut out, &rows);
    }
    // One blank line at most between two, none at the ends.
    let mut kept: Vec<String> = vec![];
    for line in out {
        if !(line.trim().is_empty() && kept.last().is_none_or(|l: &String| l.trim().is_empty())) {
            kept.push(line);
        }
    }
    while kept.last().is_some_and(|l| l.trim().is_empty()) {
        kept.pop();
    }
    kept.join("\n")
}

#[cfg(test)]
mod plain_tests {
    use super::reply_plain;

    #[test]
    fn a_heading_is_its_own_line_in_brackets() {
        assert_eq!(reply_plain("## 小结\n两行"), "【小结】\n两行");
    }

    #[test]
    fn emphasis_and_code_marks_go_and_their_words_stay() {
        assert_eq!(reply_plain("按你说的**没有发布**，这是*强调*，改 `index.html`；2 * 3 * 4 和 a**b"), "按你说的没有发布，这是强调，改 index.html；2 * 3 * 4 和 a**b");
        assert_eq!(reply_plain("`**不加粗**`"), "**不加粗**", "inside code nothing is a mark");
    }

    #[test]
    fn list_items_get_a_dot_or_their_number() {
        assert_eq!(reply_plain("- 北郊\n* 城南\n• 东区"), "• 北郊\n• 城南\n• 东区");
        assert_eq!(reply_plain("1. 先改\n1. 再发布\n3、最后看"), "1. 先改\n2. 再发布\n3. 最后看");
    }

    #[test]
    fn a_table_is_one_line_per_row() {
        assert_eq!(reply_plain("| 区域 | 配送费 |\n|---|---|\n| 城南 | **3 元** |\n| 北郊 | 6 元 |"), "区域: 城南，配送费: 3 元\n区域: 北郊，配送费: 6 元");
        assert_eq!(reply_plain("| a | b |\n| c | d |"), "a，b\nc，d", "without a heading, the cells");
    }

    #[test]
    fn a_link_is_its_label_and_address() {
        assert_eq!(reply_plain("看[文档](https://example.com/a)和[订单](/shop/orders)"), "看文档（https://example.com/a）和订单（/shop/orders）");
        assert_eq!(reply_plain("[x](javascript:alert(1))"), "[x](javascript:alert(1))", "what is no link stays as typed");
    }

    #[test]
    fn a_code_block_keeps_its_lines_without_the_fences() {
        assert_eq!(reply_plain("改成：\n```js\nlet a = **1**;\n  - y\n```\n好了"), "改成：\nlet a = **1**;\n  - y\n好了");
    }

    #[test]
    fn a_rule_is_a_blank_line_and_blank_lines_run_together() {
        assert_eq!(reply_plain("上面\n---\n下面"), "上面\n\n下面");
        assert_eq!(reply_plain("一\n\n\n\n二\n\n"), "一\n\n二");
        assert_eq!(reply_plain("> 引用的话\n正文"), "引用的话\n正文");
    }

    #[test]
    fn a_mixed_reply_reads_well_as_plain_text() {
        let reply = "## 借书结果\n\n已经借好了，**还剩 1 本**。\n\n| 书名 | 还剩 |\n|---|---|\n| 三体 | 1 |\n\n接下来：\n1. 到[图书角](/shelf/)取书\n2. 一个月内还\n\n---\n有问题再问我。";
        assert_eq!(reply_plain(reply), "【借书结果】\n\n已经借好了，还剩 1 本。\n\n书名: 三体，还剩: 1\n\n接下来：\n1. 到图书角（/shelf/）取书\n2. 一个月内还\n\n有问题再问我。");
    }
}
