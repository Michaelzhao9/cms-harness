//! Hand edits on the preview ("canvas"): what an admin changes by pointing at the page instead of asking the chat.
//!
//! Every element of a site template is known by where it starts in its file: `<path>#<n>`, the n-th start tag
//! (`src`). A preview render marks each one with `data-hc-src`, so a click names its source. Style edits are kept
//! apart from the site files, in the drafted option `setting:canvas`, and reach the page as one stylesheet; the
//! elements they apply to carry `data-hc="<id>"` in preview and live renders alike. An element in a shared
//! template (a layout, an include, a record page's template) is the same element on every page that uses it.
//!
//! Each edit remembers a fingerprint of its element (tag and the text right after it). When the file changes
//! above it and its position moves, the edit follows the one element with the same fingerprint, and applies to
//! nothing when there is none, rather than to a wrong element.

use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

/// The drafted option holding every hand edit.
pub const KEY: &str = "canvas";

/// Where a record keeps its own layout, in its own document: the same shape as the hand edits of the site, for
/// the elements of its rich text (`record_path`) and for the templates' elements on its own page. Not a field
/// (no field's name begins with `_`): it is a draft, published, versioned and restored with the record, kept
/// through every write (`schema::normalize`) and left out of what a reader gets (`schema::project`).
pub const PAGE: &str = "_page";

/// Width tiers, with the media query each one's edits sit under (`all` has none).
pub const TIERS: [(&str, &str); 4] = [
    ("all", ""),
    ("desktop", "(min-width: 1024px)"),
    ("tablet", "(min-width: 600px) and (max-width: 1023.98px)"),
    ("mobile", "(max-width: 599.98px)"),
];

/// Tags that are not drawn, or whose content is not markup: counted, never marked.
const UNMARKED: [&str; 12] = ["html", "head", "body", "meta", "link", "title", "script", "style", "base", "noscript", "br", "wbr"];
/// Elements whose content is raw text up to their closing tag.
const RAW: [&str; 4] = ["script", "style", "textarea", "title"];

/// One start tag of a template source.
#[derive(Debug, Clone, PartialEq)]
pub struct Tag {
    /// 1-based position among the file's start tags.
    pub n: usize,
    pub name: String,
    /// Byte offset of `<`.
    pub start: usize,
    /// Byte offset right after the tag name, where attributes may be inserted.
    pub name_end: usize,
    /// Byte offset right after `>`.
    pub open_end: usize,
}

/// The start tags of an HTML template, skipping template blocks (`{{ }}`, `{% %}`, `{# #}`, `{% raw %}`),
/// comments and raw-text elements.
pub fn tags(src: &str) -> Vec<Tag> {
    let b = src.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    let ahead = &mut Ahead::default();
    while i < b.len() {
        let rest = &src[i..];
        if let Some(len) = skip_block(src, i, src.len(), ahead) {
            i += len;
        } else if b[i] == b'<' && b.get(i + 1).is_some_and(u8::is_ascii_alphabetic) {
            let name_len = tag_name_len(rest);
            let name = rest[1..1 + name_len].to_ascii_lowercase();
            let open_end = i + tag_end(src, i, ahead);
            out.push(Tag { n: out.len() + 1, name: name.clone(), start: i, name_end: i + 1 + name_len, open_end });
            i = open_end;
            if RAW.contains(&name.as_str()) {
                i += raw_len(&src[i..], &name);
            }
        } else {
            i += rest.chars().next().map_or(1, char::len_utf8);
        }
    }
    out
}

/// Length of a template block (`{{ }}`, `{% %}`, `{# #}`, a whole `{% raw %}…{% endraw %}`) or an HTML comment
/// at the start of `s`. A comment that never ends runs to the end, as a browser reads it; a template block that
/// never closes is no block (no template has one; a page wrapped as it came may write `{{` as text), nor is one with
/// another `{{` or `{%` in it (no template that compiles has one; such a page may write `{{` and, further on, a
/// block of its own).
///
/// The block begins at `at` in `src` and ends by `end`; `ahead` is the scan's own, so each close and opener it looks
/// for is found once however many blocks look for it.
fn skip_block(src: &str, at: usize, end: usize, ahead: &mut Ahead) -> Option<usize> {
    // Every block begins with `{` or `<`: any other byte, the readers ask here at each one, is answered at once.
    if !matches!(src.as_bytes().get(at), Some(b'{' | b'<')) {
        return None;
    }
    let s = &src[at..end];
    if s.starts_with("{%") && s[2..].trim_start_matches('-').trim_start().starts_with("raw") {
        let e = ahead.next(src, ENDRAW, at, end)?;
        return ahead.next(src, CLOSE_TAG, e, end).map(|c| c + 2 - at);
    }
    let (k, _) = [(CLOSE_VALUE, "{{"), (CLOSE_TAG, "{%"), (CLOSE_NOTE, "{#"), (CLOSE_COMMENT, "<!--")].into_iter().find(|(_, o)| s.starts_with(o))?;
    let between = |ahead: &mut Ahead, c: usize| [OPEN_VALUE, OPEN_TAG].into_iter().any(|o| ahead.next(src, o, at + 2, end).is_some_and(|q| q + 2 <= c));
    match ahead.next(src, k, at + 2, end) {
        Some(c) if (k == CLOSE_VALUE || k == CLOSE_TAG) && between(ahead, c) => None,
        Some(c) => Some(c - at + AHEAD[k].len()),
        None => (k == CLOSE_COMMENT).then_some(s.len()),
    }
}

/// What `skip_block` looks for, by number.
const AHEAD: [&str; 7] = ["}}", "%}", "#}", "-->", "endraw", "{{", "{%"];
const CLOSE_VALUE: usize = 0;
const CLOSE_TAG: usize = 1;
const CLOSE_NOTE: usize = 2;
const CLOSE_COMMENT: usize = 3;
const ENDRAW: usize = 4;
const OPEN_VALUE: usize = 5;
const OPEN_TAG: usize = 6;

/// Where the next of each thing `skip_block` looks for is, as one scan of a source goes forward: for each, the
/// first one found after where it was last looked for, or none up to the end looked to. A file of openers that never
/// close (`{#` again and again, `{{` again and again before one `}}`) is then read once, not once for each opener.
#[derive(Default)]
struct Ahead {
    /// (looked from, looked to, found at)
    found: [(usize, usize, Option<usize>); 7],
}

impl Ahead {
    /// The first `AHEAD[k]` in `src[from..end]`, as an offset in `src`.
    fn next(&mut self, src: &str, k: usize, from: usize, end: usize) -> Option<usize> {
        let (f, e, at) = self.found[k];
        if e == end && f <= from && at.is_none_or(|a| from <= a) {
            return at;
        }
        let at = src.get(from..end).and_then(|s| s.find(AHEAD[k])).map(|i| from + i);
        self.found[k] = (from, end, at);
        at
    }
}

/// A page wrapped as it came, for the preview, with each stretch the tag reader takes for a template block though
/// elements are written in it (a `{{` written as text, and a `}}` further on with no opener between) between
/// `<!--hc:hides-->` and `<!--/hc:hides-->`: what is in it has no marks, and the preview says why it cannot be
/// selected instead of taking it for something the page's script drew. A stretch ending inside a tag ends after it.
pub fn mark_hidden(src: &str) -> String {
    let b = src.as_bytes();
    let starts_tag = |s: &str, at: usize| s.as_bytes()[at] == b'<' && s.as_bytes().get(at + 1).is_some_and(|c| c.is_ascii_alphabetic() || *c == b'/');
    let mut out = String::new();
    let (mut from, mut i) = (0, 0);
    let ahead = &mut Ahead::default();
    while i < src.len() {
        let rest = &src[i..];
        if let Some(len) = skip_block(src, i, src.len(), ahead) {
            let block = &rest[..len];
            let lts: Vec<usize> = (0..len).filter(|&k| starts_tag(block, k)).collect();
            if block.starts_with('{') && !lts.is_empty() {
                // Its end inside a tag, when a tag begins in it after its last `>`.
                let last = *lts.last().unwrap_or(&0);
                let end = match block[last..].contains('>') {
                    true => i + len,
                    false => (i + last + tag_end(src, i + last, ahead)).max(i + len),
                };
                out.push_str(&src[from..i]);
                out.push_str("<!--hc:hides-->");
                out.push_str(&src[i..end]);
                out.push_str("<!--/hc:hides-->");
                (from, i) = (end, end);
                continue;
            }
            i += len;
        } else if b[i] == b'<' && b.get(i + 1).is_some_and(u8::is_ascii_alphabetic) {
            let name = rest[1..1 + tag_name_len(rest)].to_ascii_lowercase();
            i += tag_end(src, i, ahead);
            if RAW.contains(&name.as_str()) {
                i += raw_len(&src[i..], &name);
            }
        } else {
            i += rest.chars().next().map_or(1, char::len_utf8);
        }
    }
    out.push_str(&src[from..]);
    out
}

/// Length of the tag name after `<`: up to whitespace, `/` or `>`. A name built by the template (`<h{{ n }}>`)
/// runs on through the block.
fn tag_name_len(s: &str) -> usize {
    s[1..].find(|c: char| c.is_whitespace() || c == '/' || c == '>').unwrap_or(s.len() - 1)
}

/// Length of raw text (inside `name`) up to its closing tag.
fn raw_len(s: &str, name: &str) -> usize {
    let mut from = 0;
    while let Some(k) = s[from..].find("</").map(|k| from + k) {
        if s.as_bytes()[k + 2..].get(..name.len()).is_some_and(|n| n.eq_ignore_ascii_case(name.as_bytes())) {
            return k;
        }
        from = k + 2;
    }
    s.len()
}

/// Length of the start tag at `at` in `src`, up to and including `>`. Template blocks are skipped whole, inside
/// quotes too (a `{{ "a > b" }}` in an attribute), then quotes are respected. A block that would run on into the
/// next tag (`<img title="{{ x" src="a.png"><p>}} words`, as a page that came in as it was may write) is no block:
/// its `{{` is a character of the tag.
fn tag_end(src: &str, at: usize, ahead: &mut Ahead) -> usize {
    let s = &src[at..];
    let mut quote: Option<char> = None;
    let mut j = 1;
    // Where the next tag after this one's `<` begins, looked for once and only when a block is met.
    let mut next_tag: Option<usize> = None;
    while j < s.len() {
        let rest = &s[j..];
        if rest.starts_with("{{") || rest.starts_with("{%") || rest.starts_with("{#") {
            let next = *next_tag.get_or_insert_with(|| {
                let b = s.as_bytes();
                (1..b.len()).find(|&k| b[k] == b'<' && b.get(k + 1).is_some_and(|c| c.is_ascii_alphabetic() || *c == b'/' || *c == b'!')).unwrap_or(s.len())
            });
            let len = skip_block(src, at + j, src.len(), ahead).filter(|len| j + len <= next).unwrap_or(1);
            j += len;
            continue;
        }
        let c = rest.chars().next().unwrap_or(' ');
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '>') => return j + 1,
            _ => {}
        }
        j += c.len_utf8();
    }
    s.len()
}

/// One attribute of a start tag: its name (lower case), its value as written (quotes removed), and the byte
/// range it covers in the source, from the space before it.
#[derive(Debug, PartialEq)]
pub struct Attr {
    pub name: String,
    pub value: String,
    pub range: (usize, usize),
}

/// The attributes of `tag`. Template blocks between attributes are skipped; inside a value they are part of it.
pub fn attrs(src: &str, tag: &Tag) -> Vec<Attr> {
    // A tag the file ends inside has no `>` to leave out.
    let head = &src[..tag.open_end];
    let end = tag.open_end - if head.ends_with("/>") { 2 } else if head.ends_with('>') { 1 } else { 0 };
    // A space can be wider than a byte (a full-width one, a non-breaking one pasted in): stepped over whole.
    let wide = |at: usize| src[at..].chars().next().map_or(1, char::len_utf8);
    let mut out = vec![];
    let mut i = tag.name_end;
    let ahead = &mut Ahead::default();
    while i < end {
        let from = i;
        while i < end && src[i..].starts_with(|c: char| c.is_whitespace() || c == '/') {
            i += wide(i);
        }
        if i >= end {
            break;
        }
        if let Some(len) = skip_block(src, i, end, ahead) {
            i += len;
            continue;
        }
        let name_len = src[i..end].find(|c: char| c.is_whitespace() || c == '=' || c == '/' || c == '{').unwrap_or(end - i).max(1);
        let name = src[i..i + name_len].to_ascii_lowercase();
        i += name_len;
        let mut value = String::new();
        let mut j = i;
        while j < end && src[j..].starts_with(char::is_whitespace) {
            j += wide(j);
        }
        if src[j..].starts_with('=') {
            j += 1;
            while j < end && src[j..].starts_with(char::is_whitespace) {
                j += wide(j);
            }
            let v = &src[j..end];
            let len = match v.chars().next() {
                Some(q @ ('"' | '\'')) => {
                    // Up to the closing quote, template blocks skipped.
                    let mut k = 1;
                    while k < v.len() && !v[k..].starts_with(q) {
                        k += skip_block(src, j + k, end, ahead).unwrap_or_else(|| v[k..].chars().next().map_or(1, char::len_utf8));
                    }
                    value = v[1..k.min(v.len())].to_string();
                    (k + 1).min(v.len())
                }
                _ => {
                    let k = v.find(char::is_whitespace).unwrap_or(v.len());
                    value = v[..k].to_string();
                    k
                }
            };
            i = j + len;
        }
        out.push(Attr { name, value, range: (from, i) });
    }
    out
}

/// What identifies an element besides its position: its tag, its id and classes, and the first literal text
/// after it.
pub fn fingerprint(src: &str, tag: &Tag) -> String {
    let after = &src[tag.open_end..];
    let text: String = after.chars().take_while(|c| *c != '<' && *c != '{').collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ");
    let who: String = attrs(src, tag)
        .into_iter()
        .filter(|a| a.name == "id" || a.name == "class")
        .map(|a| format!("{}={}", a.name, a.value.split_whitespace().collect::<Vec<_>>().join(" ")))
        .collect::<Vec<_>>()
        .join(" ");
    format!("{}|{}|{}", tag.name, who, text.chars().take(32).collect::<String>())
}

/// The short id of an edited element, used in `data-hc` and the stylesheet.
pub fn id(key: &str) -> String {
    hex::encode(&Sha256::digest(key.as_bytes())[..5])
}

/// `s` written as an attribute's value in double quotes.
pub fn attr(s: &str) -> String {
    s.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;")
}

// ---- elements a page's own script draws ----
//
// What a page's script draws (an app mounted on `<div id="app">`) has no place in a template file. Such an element
// is known by its nearest template element (its anchor, `<path>#<n>`, or the page's `<body>` when the script draws
// straight into it) and a CSS selector from there made of what the page itself wrote: `<path>#<n> <sub>`. Its
// edits are kept, follow their anchor and are written at publish like any other; their rules are the anchor's
// with the selector after it. Nothing ties them to how the script is written, so any way of drawing a page works.

/// The longest selector of a drawn element, and the most steps, classes and attributes it may have.
const SUB_LEN: usize = 600;
const SUB_STEPS: usize = 24;

/// Splits an edit's key into its template element's key and, for an element the page's script draws inside it,
/// the selector from there.
pub fn split_key(key: &str) -> (&str, Option<&str>) {
    match key.split_once(' ') {
        Some((base, sub)) => (base, Some(sub)),
        None => (key, None),
    }
}

/// The key `key` has once its template element is at position `n` of `path`: a drawn element keeps its selector.
fn rekey(key: &str, path: &str, n: usize) -> String {
    match split_key(key).1 {
        Some(sub) => format!("{path}#{n} {sub}"),
        None => format!("{path}#{n}"),
    }
}

/// Checks the selector of an element a page's script draws. It comes from the preview frame, which runs the
/// site's own scripts, and ends up in the live site's stylesheet: only one spelling of a few kinds of token is
/// taken, so nothing in it can end its rule, open another, or close the `<style>` it stands in. Steps are a tag,
/// then an `#id`, `.class`es, `[data-*]`/`[aria-*]` attributes with a quoted value, and `:nth-of-type(n)`, joined
/// by ` ` or ` > `; the first may follow `> ` (a child of the anchor).
pub fn check_sub(sub: &str) -> Result<(), String> {
    let bad = || format!("“{}”不是画板认得的元素写法：请刷新预览再选。", sub.chars().take(60).collect::<String>());
    if sub.is_empty() || sub.len() > SUB_LEN {
        return Err(bad());
    }
    let mut rest = sub.strip_prefix("> ").unwrap_or(sub);
    for _ in 0..SUB_STEPS {
        rest = step(rest).ok_or_else(bad)?;
        if rest.is_empty() {
            return Ok(());
        }
        rest = rest.strip_prefix(" > ").or_else(|| rest.strip_prefix(' ')).ok_or_else(bad)?;
    }
    Err(bad())
}

/// The tag of the element a selector names (its last step's).
pub fn sub_tag(sub: &str) -> &str {
    let last = sub.rsplit([' ', '>']).next().unwrap_or_default();
    &last[..last.find(|c: char| !(c.is_ascii_alphanumeric() || c == '-')).unwrap_or(last.len())]
}

/// Length of a CSS identifier written plainly (no escapes) at the start of `s`.
fn ident(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let start = |c: u8| c.is_ascii_alphabetic() || c == b'_';
    let ok = match b.first()? {
        b'-' => b.get(1).is_some_and(|c| start(*c) || *c == b'-'),
        c => start(*c),
    };
    let len = s.find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_')).unwrap_or(s.len());
    (ok && len <= 100).then_some(len)
}

/// One step of a selector at the start of `s`; what follows it.
fn step(s: &str) -> Option<&str> {
    let lower = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    let tag = s.find(|c: char| !lower(c)).unwrap_or(s.len());
    if tag == 0 || !s.as_bytes()[0].is_ascii_lowercase() {
        return None;
    }
    let mut s = &s[tag..];
    if let Some(r) = s.strip_prefix('#') {
        s = &r[ident(r)?..];
    }
    for _ in 0..=8 {
        let Some(r) = s.strip_prefix('.') else { break };
        s = &r[ident(r)?..];
    }
    for _ in 0..=4 {
        let Some(r) = s.strip_prefix('[') else { break };
        let len = r.find(|c: char| !lower(c)).unwrap_or(r.len());
        let name = &r[..len];
        let known = name.strip_prefix("data-").is_some_and(|n| !n.is_empty()) || name.strip_prefix("aria-").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_lowercase()));
        if !known {
            return None;
        }
        let r = &r[len..];
        s = match r.strip_prefix("=\"") {
            Some(v) => {
                // Quoted, with `\"` and `\\` the only escapes; nothing that could end the string or the `<style>`.
                let b = v.as_bytes();
                let mut i = 0;
                while *b.get(i)? != b'"' {
                    i += if b[i] == b'\\' { matches!(b.get(i + 1)?, b'"' | b'\\').then_some(2)? } else { 1 };
                }
                let value = &v[..i];
                if value.chars().count() > 80 || value.chars().any(|c| c.is_control() || "<>{}".contains(c)) {
                    return None;
                }
                v[i + 1..].strip_prefix(']')?
            }
            None => r.strip_prefix(']')?,
        };
    }
    if let Some(r) = s.strip_prefix(":nth-of-type(") {
        let (digits, after) = r.split_once(')')?;
        digits.parse::<u32>().ok().filter(|n| (1..=9999).contains(n) && n.to_string() == digits)?;
        s = after;
    }
    // Whatever comes next is a combinator or the end.
    (s.is_empty() || s.starts_with(' ')).then_some(s)
}

/// Splits `src` (`<path>#<n>`, or `<path>#<n> <sub>` for an element the page's script draws in it) into the template
/// element's parts.
pub fn parse_src(src: &str) -> Option<(&str, usize)> {
    let (src, sub) = split_key(src);
    if sub.is_some_and(|s| check_sub(s).is_err()) {
        return None;
    }
    let (path, digits) = src.rsplit_once('#')?;
    let n: usize = digits.parse().ok().filter(|n| *n > 0)?;
    // One spelling per element: no signs or leading zeros.
    if n.to_string() != digits {
        return None;
    }
    crate::site::check_path(path).ok()?;
    Some((path, n))
}

/// The name the rich text of a record's field goes by where a template has its path, so that its elements are
/// named like a template's: `_hc/r/<record>/<field>.html#<n>`. `_hc/` is reserved, so no site file has such a name.
pub fn record_path(id: i64, field: &str) -> String {
    format!("_hc/r/{id}/{field}.html")
}

/// The elements of a source that a page draws and the canvas can name: its start tags but for those that are
/// not drawn (`UNMARKED`) or whose name the template builds.
pub fn elements(src: &str) -> Vec<Tag> {
    tags(src).into_iter().filter(|t| !UNMARKED.contains(&t.name.as_str()) && !t.name.contains('{')).collect()
}

/// The record and field a `record_path` names.
pub fn record_of(path: &str) -> Option<(i64, &str)> {
    let (digits, field) = path.strip_prefix("_hc/r/")?.strip_suffix(".html")?.split_once('/')?;
    let id: i64 = digits.parse().ok().filter(|id: &i64| *id > 0 && id.to_string() == digits)?;
    crate::schema::valid_name(field).then_some((id, field))
}

/// A `src` that names an element of a record's rich text: (record, field, position).
pub fn parse_record_src(src: &str) -> Option<(i64, &str, usize)> {
    let (src, sub) = split_key(src);
    if sub.is_some_and(|s| check_sub(s).is_err()) {
        return None;
    }
    let (path, digits) = src.rsplit_once('#')?;
    let n: usize = digits.parse().ok().filter(|n: &usize| *n > 0 && n.to_string() == digits)?;
    record_of(path).map(|(id, field)| (id, field, n))
}

/// The key of an edit, whichever kind of source its element is in: (path, position).
fn parse_key(key: &str) -> Option<(&str, usize)> {
    parse_src(key).or_else(|| {
        let (path, _) = split_key(key).0.rsplit_once('#')?;
        parse_record_src(key).map(|(_, _, n)| (path, n))
    })
}

/// The edits of the element at `base` (`<path>#<n>`) and of the elements its page's script draws inside it.
fn group<'a>(doc: &'a Value, base: &'a str) -> impl Iterator<Item = (&'a String, &'a Value)> {
    doc["els"].as_object().into_iter().flatten().filter(move |(k, _)| split_key(k).0 == base)
}

/// After the element at position `n` of `path`, with the `held` start tags it holds, was copied to position `to`
/// (`restructure`, once `shift` made room): the copy is styled like the original, element by element.
pub fn copy_edits(doc: &Value, path: &str, n: usize, to: usize, held: usize, src: &str) -> Value {
    let mut doc = doc.clone();
    let tags = tags(src);
    let Some(els) = doc["els"].as_object().cloned() else { return doc };
    for (key, mut el) in els {
        let Some(m) = parse_key(&key).filter(|(p, m)| *p == path && (n..n + held).contains(m)).map(|(_, m)| m) else { continue };
        let Some(tag) = tags.get(to + m - n - 1) else { continue };
        el["fp"] = json!(fingerprint(src, tag));
        doc["els"][rekey(&key, path, to + m - n)] = el;
    }
    doc
}

/// Where each of `doc`'s edits for the file at `path` lands in `src` now: position → the key of the element there
/// (`<path>#<n>`, also for the edits of what its page's script draws inside it). An edit whose element moved
/// follows its fingerprint when exactly one element has it.
pub fn resolve(doc: &Value, path: &str, src: &str, tags: &[Tag]) -> HashMap<usize, String> {
    let mut out = HashMap::new();
    let Some(els) = doc["els"].as_object() else { return out };
    for (key, el) in els {
        let Some((p, n)) = parse_key(key) else { continue };
        if p != path {
            continue;
        }
        let fp = el["fp"].as_str().unwrap_or_default();
        let at = tags.get(n - 1).filter(|t| fingerprint(src, t) == fp).map(|t| t.n).or_else(|| {
            let same: Vec<usize> = tags.iter().filter(|t| fingerprint(src, t) == fp).map(|t| t.n).collect();
            (same.len() == 1).then(|| same[0])
        });
        if let Some(n) = at {
            out.insert(n, split_key(key).0.to_string());
        }
    }
    out
}

/// What a live `annotate` reads of the hand edits `doc`, as one number for each file that has any: which of its
/// elements have edits, and the fingerprint each one follows (`resolve`). Two documents that give a file the same
/// number mark it the same, whatever else differs in them (the looks themselves reach a page as a stylesheet, not
/// through its template); so a page drawn under one draws the same under the other (`site::counters`).
pub fn marks(doc: &Value) -> HashMap<String, i64> {
    use std::hash::{Hash, Hasher};
    let mut files: HashMap<&str, Vec<(&str, &str)>> = HashMap::new();
    for (key, el) in doc["els"].as_object().into_iter().flatten() {
        if let Some((path, _)) = parse_key(key) {
            files.entry(path).or_default().push((key, el["fp"].as_str().unwrap_or_default()));
        }
    }
    let number = |mut els: Vec<(&str, &str)>| {
        els.sort_unstable();
        let mut h = std::collections::hash_map::DefaultHasher::new();
        els.hash(&mut h);
        h.finish() as i64
    };
    files.into_iter().map(|(path, els)| (path.to_string(), number(els))).collect()
}

/// A site template as a render loads it: in preview every drawn element names its source (`data-hc-src`); in
/// both modes an element with hand edits carries its id (`data-hc`). With `mark` (the number of the pending
/// change that the hand edits are, and the edits that are live), an element whose edits wait to be published is
/// marked as that change (`data-hc-change`), like any other change the preview shows.
pub fn annotate(path: &str, src: &str, doc: &Value, preview: bool, mark: Option<(usize, &Value)>) -> String {
    if !path.ends_with(".html") {
        return src.to_string();
    }
    // A live render of a file nobody edited by hand (nearly every one): nothing to mark, so nothing to scan.
    let prefix = format!("{path}#");
    if !preview && !doc["els"].as_object().is_some_and(|els| els.keys().any(|k| k.starts_with(&prefix))) {
        return src.to_string();
    }
    let tags = tags(src);
    let edited = resolve(doc, path, src, &tags);
    if !preview && edited.is_empty() {
        return src.to_string();
    }
    let mut out = String::with_capacity(src.len() + tags.len() * 24);
    let mut from = 0;
    for t in &tags {
        // The body is not drawn, but a page's script may draw straight into it: it is the anchor of what is drawn
        // there (`data-hc-body`).
        let body = t.name == "body";
        if (UNMARKED.contains(&t.name.as_str()) && !body) || t.name.contains('{') {
            continue;
        }
        let mut add = String::new();
        if preview {
            add.push_str(&format!(" data-hc-{}=\"{}#{}\"", if body { "body" } else { "src" }, attr(path), t.n));
        }
        if let Some(base) = edited.get(&t.n) {
            add.push_str(&format!(" data-hc=\"{}\"", id(base)));
            let changed = |live: &Value| group(doc, base).any(|(k, el)| live["els"][k] != *el) || group(live, base).any(|(k, _)| doc["els"].get(k).is_none());
            if let Some((n, _)) = mark.filter(|(_, live)| changed(live)) {
                add.push_str(&format!(" data-hc-change=\"{n}\""));
            }
        }
        if add.is_empty() {
            continue;
        }
        out.push_str(&src[from..t.name_end]);
        out.push_str(&add);
        from = t.name_end;
    }
    out.push_str(&src[from..]);
    out
}

// ---- styles ----

/// Shadow presets: the only shadows an edit may set.
pub const SHADOWS: [&str; 4] = ["none", "0 1px 3px rgba(16,16,24,.12)", "0 8px 24px -8px rgba(16,16,24,.25)", "0 24px 48px -16px rgba(16,16,24,.35)"];

fn number_in(v: &str, unit: &str, lo: f64, hi: f64) -> Option<String> {
    let n: f64 = v.strip_suffix(unit)?.parse().ok()?;
    (n.is_finite() && (lo..=hi).contains(&n)).then(|| format!("{}{unit}", (n * 100.0).round() / 100.0))
}

fn color(v: &str) -> Option<String> {
    let v = v.trim().to_ascii_lowercase();
    if v == "transparent" {
        return Some(v);
    }
    let hex = v.strip_prefix('#')?;
    ([3, 4, 6, 8].contains(&hex.len()) && hex.bytes().all(|b| b.is_ascii_hexdigit())).then_some(v)
}

/// The type a hand edit may set: stacks of faces every device has, by what they look like.
pub const FONTS: [&str; 5] = [
    "system-ui,-apple-system,'Segoe UI','PingFang SC','Microsoft YaHei',sans-serif",
    "Georgia,'Songti SC','Noto Serif CJK SC','Times New Roman',serif",
    "ui-rounded,'SF Pro Rounded','Hiragino Maru Gothic ProN','Yuanti SC',system-ui,sans-serif",
    "'Kaiti SC',STKaiti,KaiTi,'Noto Serif CJK SC',serif",
    "ui-monospace,'SF Mono',Menlo,Consolas,monospace",
];

/// What each of `FONTS` is called.
pub const FONT_NAMES: [&str; 5] = ["黑体（无衬线）", "宋体（衬线）", "圆体", "楷体", "等宽"];

/// Gradients offered ready-made: each is a `background-image` a hand edit may set.
pub const GRADIENTS: [&str; 6] = [
    "linear-gradient(135deg,#ff9a8b,#ff6a88)",
    "linear-gradient(135deg,#f6d365,#fda085)",
    "linear-gradient(135deg,#84fab0,#8fd3f4)",
    "linear-gradient(135deg,#a18cd1,#fbc2eb)",
    "linear-gradient(135deg,#4facfe,#00f2fe)",
    "linear-gradient(160deg,#1d1d1f,#434347)",
];

/// What a `filter` may be made of, with the unit and the range of each.
const FILTERS: [(&str, &str, f64, f64); 7] = [
    ("brightness", "", 0.0, 3.0),
    ("contrast", "", 0.0, 3.0),
    ("saturate", "", 0.0, 3.0),
    ("grayscale", "", 0.0, 1.0),
    ("sepia", "", 0.0, 1.0),
    ("hue-rotate", "deg", -360.0, 360.0),
    ("blur", "px", 0.0, 40.0),
];

/// A `filter`: each of `FILTERS` once at most, in any order, written back in the order given.
fn filter(v: &str) -> Option<String> {
    if v == "none" {
        return Some(v.into());
    }
    let mut out: Vec<String> = vec![];
    let mut seen = vec![];
    for part in v.split_whitespace() {
        let (name, arg) = part.strip_suffix(')')?.split_once('(')?;
        let (_, unit, lo, hi) = FILTERS.iter().find(|(n, ..)| *n == name)?;
        if seen.contains(&name) {
            return None;
        }
        seen.push(name);
        out.push(format!("{name}({})", number_in(arg, unit, *lo, *hi)?));
    }
    (!out.is_empty()).then(|| out.join(" "))
}

/// A background picture made of colours alone: `none`, or a straight gradient through two to four of them.
fn gradient(v: &str) -> Option<String> {
    if v == "none" {
        return Some(v.into());
    }
    let inside = v.strip_prefix("linear-gradient(")?.strip_suffix(')')?;
    let mut parts = inside.split(',').map(str::trim);
    let angle = number_in(parts.next()?, "deg", -360.0, 360.0)?;
    let stops: Vec<String> = parts.map(color).collect::<Option<_>>()?;
    (2..=4).contains(&stops.len()).then(|| format!("linear-gradient({angle},{})", stops.join(",")))
}

/// Two numbers with one unit each, as `translate` and `object-position` take them.
fn pair(v: &str, unit: &str, lo: f64, hi: f64) -> Option<String> {
    let (x, y) = v.split_once(' ')?;
    Some(format!("{} {}", number_in(x, unit, lo, hi)?, number_in(y.trim(), unit, lo, hi)?))
}

/// A shape's proportions: `auto`, or width to height.
fn ratio(v: &str) -> Option<String> {
    if v == "auto" {
        return Some(v.into());
    }
    let (w, h) = v.split_once('/')?;
    let n = |t: &str| t.trim().parse::<f64>().ok().filter(|n| n.is_finite() && (0.01..=1000.0).contains(n)).map(|n| (n * 100.0).round() / 100.0);
    Some(format!("{} / {}", n(w)?, n(h)?))
}

/// The CSS properties a hand edit may set.
/// Position and size (`translate`, `width`, `height`), stacking (`z-index`) and hiding (`display: none`) are
/// edits of one width tier in practice; the admin sends them for the tier being looked at.
pub const PROPS: [&str; 34] = [
    "color", "background-color", "border-color", "font-size", "font-weight", "font-style", "text-decoration-line", "text-align",
    "line-height", "letter-spacing", "border-radius", "border-width", "padding", "opacity", "box-shadow",
    "translate", "width", "height", "z-index", "display",
    "font-family", "border-style", "padding-block", "padding-inline", "margin-top", "margin-bottom", "gap", "rotate", "overflow",
    "background-image", "object-fit", "object-position", "aspect-ratio", "filter",
];

/// What people call each of `PROPS`.
const PROP_NAMES: [(&str, &str); 34] = [
    ("color", "文字颜色"), ("background-color", "背景颜色"), ("border-color", "边框颜色"), ("font-size", "字号"), ("font-weight", "粗细"), ("font-style", "斜体"),
    ("text-decoration-line", "下划线"), ("text-align", "对齐"), ("line-height", "行高"), ("letter-spacing", "字距"), ("border-radius", "圆角"), ("border-width", "边框"),
    ("padding", "内边距"), ("opacity", "不透明度"), ("box-shadow", "阴影"), ("translate", "位置"), ("width", "宽"), ("height", "高"), ("z-index", "层级"), ("display", "隐藏"),
    ("font-family", "字体"), ("border-style", "线型"), ("padding-block", "上下内边距"), ("padding-inline", "左右内边距"), ("margin-top", "上外边距"), ("margin-bottom", "下外边距"),
    ("gap", "间隔"), ("rotate", "旋转"), ("overflow", "裁掉超出的"), ("background-image", "渐变"), ("object-fit", "图片填充"), ("object-position", "图片焦点"),
    ("aspect-ratio", "比例"), ("filter", "滤镜"),
];

/// What people call a property a hand edit set: its name where it has one.
pub fn prop_name(prop: &str) -> &str {
    PROP_NAMES.iter().find(|(p, _)| *p == prop).map_or(prop, |(_, name)| name)
}

/// A value as people read it: a typeface by its name, not by the list of faces it stands for.
pub fn value_name<'a>(prop: &str, value: &'a str) -> &'a str {
    match prop {
        "font-family" => FONTS.iter().position(|f| *f == value).map_or(value, |i| FONT_NAMES[i]),
        _ => value,
    }
}

/// Each value a hand edit sets, checked against what that property may hold. The page
/// is a site visitor's too: nothing but these values reaches its stylesheet.
pub fn check(prop: &str, value: &str) -> Result<String, String> {
    let v = value.trim();
    let one_of = |list: &[&str]| list.contains(&v).then(|| v.to_string());
    let ok = match prop {
        "color" | "background-color" | "border-color" => color(v),
        "font-size" => number_in(v, "px", 6.0, 400.0),
        "font-weight" => v.parse::<u16>().ok().filter(|w| (100..=900).contains(w) && w % 100 == 0).map(|w| w.to_string()),
        "font-style" => one_of(&["normal", "italic"]),
        "font-family" => one_of(&FONTS),
        "text-decoration-line" => one_of(&["none", "underline", "line-through"]),
        "text-align" => one_of(&["left", "center", "right", "justify"]),
        "line-height" => v.parse::<f64>().ok().filter(|n| (0.5..=4.0).contains(n)).map(|n| format!("{}", (n * 100.0).round() / 100.0)),
        "letter-spacing" => number_in(v, "em", -0.2, 1.0),
        "border-radius" => number_in(v, "px", 0.0, 999.0),
        "border-width" => number_in(v, "px", 0.0, 20.0),
        // A border is solid unless said otherwise (`rule`): solid is said by clearing this.
        "border-style" => one_of(&["dashed", "dotted"]),
        "padding" | "padding-block" | "padding-inline" | "gap" => number_in(v, "px", 0.0, 400.0),
        "margin-top" | "margin-bottom" => number_in(v, "px", -400.0, 800.0),
        "opacity" => v.parse::<f64>().ok().filter(|n| (0.0..=1.0).contains(n)).map(|n| format!("{}", (n * 100.0).round() / 100.0)),
        "box-shadow" => one_of(&SHADOWS),
        "translate" => pair(v, "px", -5000.0, 5000.0),
        "rotate" => number_in(v, "deg", -360.0, 360.0),
        "width" => number_in(v, "px", 1.0, 5000.0),
        // A height may be left to the content, or to the proportions the element is given (`aspect-ratio`).
        "height" => if v == "auto" { Some(v.into()) } else { number_in(v, "px", 1.0, 5000.0) },
        "z-index" => v.parse::<i32>().ok().filter(|n| (-50..=50).contains(n)).map(|n| n.to_string()),
        "display" => one_of(&["none"]),
        "overflow" => one_of(&["hidden", "visible"]),
        "background-image" => gradient(v),
        "object-fit" => one_of(&["cover", "contain", "fill"]),
        "object-position" => pair(v, "%", 0.0, 100.0),
        "aspect-ratio" => ratio(v),
        "filter" => filter(v),
        _ => return Err(format!("不能在画板上改“{prop}”。")),
    };
    ok.ok_or_else(|| format!("“{prop}”不能设成“{value}”。"))
}

/// Checks a page address an edit may be limited to.
/// One spelling per page: `/about/` is `/about`.
fn page_key(page: &str) -> &str {
    match page.trim_end_matches('/') {
        "" => "/",
        p => p,
    }
}

fn check_page(page: &str) -> Result<(), String> {
    (page.starts_with('/') && page.len() <= 500 && !page.chars().any(char::is_control)).then_some(()).ok_or_else(|| format!("“{page}”不是这个网站的页面地址。"))
}

/// The styles of one element by width: for every page (`page` None) or for one page only.
fn styles<'a>(el: &'a Value, page: Option<&str>) -> &'a Value {
    match page {
        Some(p) => &el["pages"][page_key(p)],
        None => &el["style"],
    }
}

/// Sets (`Some`) or clears (`None`) one property of the element at `key` for `tier`, on every page using it
/// or (`page`) on that page only, with `fp` as its fingerprint. Returns the new document.
pub fn set_style(doc: &Value, key: &str, fp: &str, page: Option<&str>, tier: &str, prop: &str, value: Option<&str>) -> Result<Value, String> {
    if !TIERS.iter().any(|(t, _)| *t == tier) {
        return Err(format!("宽度只能是 all、desktop、tablet 或 mobile，不是“{tier}”。"));
    }
    if !PROPS.contains(&prop) {
        return Err(format!("不能在画板上改“{prop}”。"));
    }
    if let Some(p) = page {
        check_page(p)?;
    }
    let value = value.map(|v| check(prop, v)).transpose()?;
    let mut doc = if doc.is_object() { doc.clone() } else { json!({}) };
    if !doc["els"].is_object() {
        doc["els"] = json!({});
    }
    let Some(els) = doc["els"].as_object_mut() else { unreachable!() };
    let el = els.entry(key.to_string()).or_insert_with(|| json!({}));
    if !el.is_object() {
        *el = json!({});
    }
    el["fp"] = json!(fp);
    let ptr = match page {
        Some(p) => format!("/pages/{}/{tier}", page_key(p).replace('~', "~0").replace('/', "~1")),
        None => format!("/style/{tier}"),
    };
    // Make the path, then set or clear the property.
    let mut at = &mut *el;
    for part in ptr.trim_start_matches('/').split('/') {
        let part = part.replace("~1", "/").replace("~0", "~");
        if !at.is_object() {
            *at = json!({});
        }
        at = at.as_object_mut().map(|m| m.entry(part).or_insert_with(|| json!({}))).unwrap_or_else(|| unreachable!());
    }
    if !at.is_object() {
        *at = json!({});
    }
    match value {
        Some(v) => at[prop] = json!(v),
        None => {
            at.as_object_mut().map(|m| m.remove(prop));
        }
    }
    // Drop what became empty.
    let prune = |m: &mut Value| {
        if let Some(o) = m.as_object_mut() {
            o.retain(|_, t| t.as_object().is_some_and(|t| !t.is_empty()));
        }
    };
    prune(&mut el["style"]);
    if let Some(pages) = el["pages"].as_object_mut() {
        pages.values_mut().for_each(prune);
        pages.retain(|_, t| t.as_object().is_some_and(|t| !t.is_empty()));
    }
    let empty = |v: &Value| v.as_object().is_none_or(|o| o.is_empty());
    if empty(&el["pages"]) {
        el.as_object_mut().map(|o| o.remove("pages"));
    }
    if empty(&el["style"]) && el.get("pages").is_none() {
        els.remove(key);
    } else if el.get("style").is_none() {
        el["style"] = json!({});
    }
    Ok(doc)
}

/// Type larger than this, set for every width in a record's own layout, grows with the screen up to its size.
const FLUID_ABOVE: f64 = 24.0;
/// The width at which such type reaches the size it was given.
const FLUID_FULL_AT: f64 = 600.0;

/// A size of type set for every width, as a narrow screen gets it: large type made while looking at a desktop
/// scales down with the screen (the whole of it from `FLUID_FULL_AT` px up), so a heading does not fill a phone.
/// Text of reading size stays as set.
fn fluid(value: String) -> String {
    match value.strip_suffix("px").and_then(|n| n.parse::<f64>().ok()).filter(|n| *n > FLUID_ABOVE) {
        Some(n) => format!("min({value},{}vw)", (n / FLUID_FULL_AT * 10000.0).round() / 100.0),
        None => value,
    }
}

/// The rule of one element's properties, or `None` when none of them is valid. `scaled`: the size of its type is
/// `fluid`.
fn rule(key: &str, props: &Map<String, Value>, scaled: bool) -> Option<String> {
    let value = |p: &str, v: String| if scaled && p == "font-size" { fluid(v) } else { v };
    let decls: Vec<String> = props.iter().filter_map(|(p, v)| v.as_str().and_then(|v| check(p, v).ok()).map(|v| format!("{p}:{} !important", value(p, v)))).collect();
    if decls.is_empty() {
        return None;
    }
    let mut extra = String::new();
    if props.contains_key("border-width") && !props.contains_key("border-style") {
        extra.push_str(";border-style:solid !important");
    }
    if props.contains_key("width") || props.contains_key("height") {
        extra.push_str(";box-sizing:border-box !important;max-width:none !important");
    }
    let sel = match split_key(key) {
        (base, None) => format!("[data-hc=\"{}\"]", id(base)),
        // What the page's script draws inside it; a selector that is not one the canvas makes is never written.
        (base, Some(sub)) => format!("[data-hc=\"{}\"] {sub}", id(base)),
    };
    if split_key(key).1.is_some_and(|sub| check_sub(sub).is_err()) {
        return None;
    }
    let mut out = format!("{sel}{{{}{extra}}}", decls.join(";"));
    // A stacking order needs a position; at zero specificity, so a sticky or fixed one the page gives it wins.
    if props.contains_key("z-index") {
        out = format!(":where({sel}){{position:relative}}{out}");
    }
    Some(out)
}

/// The stylesheet of every hand edit that applies on the page at `page` (its address), or `None` when there
/// are none. Edits for that page only come after the ones for every page, so they win.
pub fn css(doc: &Value, page: &str) -> Option<String> {
    sheet(doc, page, false)
}

/// The stylesheet of a record's own layout (`PAGE`), for that record's page. It is made on one page, most often
/// at the width of a desktop, and a phone must still be able to read it with nobody having laid the page out
/// for a phone: where things are placed and how large they are drawn is kept by width already (what was done at
/// one width is not done at another, where the content is in reading order), and large type set for every width
/// scales with the screen (`fluid`).
pub fn page_css(doc: &Value) -> Option<String> {
    sheet(doc, "", true)
}

/// In the order a publish writes them into the page (`region`): every page's edits, then this page's own; in each,
/// a template's elements, then what is drawn inside them by kind, then one drawn element alone.
fn sheet(doc: &Value, page: &str, own: bool) -> Option<String> {
    let els: &Map<String, Value> = doc["els"].as_object()?;
    let mut out = String::new();
    for scope in [None, Some(page)] {
        let mut rules = vec![];
        for (key, el) in els {
            let rank = match split_key(key).1 {
                None => 0,
                Some(sub) if !sub.contains(":nth-of-type(") => 1,
                Some(_) => 2,
            };
            for (tier, media) in TIERS {
                if let Some(r) = styles(el, scope)[tier].as_object().and_then(|props| rule(key, props, own && tier == "all")) {
                    rules.push((rank, if media.is_empty() { r } else { format!("@media {media}{{{r}}}") }));
                }
            }
        }
        rules.sort_by_key(|(rank, _)| *rank);
        out.extend(rules.into_iter().map(|(_, r)| r));
    }
    (!out.is_empty()).then_some(out)
}

/// Where the canvas stylesheet goes: right before `</head>`, after the page's own styles; else where injected
/// tags go.
fn head_end(html: &str) -> usize {
    html.to_ascii_lowercase().find("</head>").unwrap_or_else(|| crate::site::head_insert_at(html))
}

/// Where the preview's sheet of hand edits goes in a finished page: after the head's own styles (`head_end`), and
/// after what earlier publishes wrote into its files, which may stand in its body: its rules weigh what those weigh,
/// so an edit made since wins over what was written for the same element.
pub fn sheet_at(html: &str) -> usize {
    let head = head_end(html);
    html.rfind(EDITS_CLOSE).map(|at| at + EDITS_CLOSE.len()).filter(|at| *at > head).unwrap_or(head)
}

// ---- text ----

/// Replaces the text inside the element at position `n` of `src` with `text`. Only an element whose content
/// is plain text in the file (no tags but `<br>`, no template blocks) can be edited this way: anything else
/// comes from data or markup the page builds.
/// Returns the new source and how the positions after it move (line breaks are `<br>` tags), as `restructure`
/// does: (the first position that moves or, when breaks went, the first of those, shift).
pub fn set_text(src: &str, n: usize, text: &str) -> Result<(String, usize, isize), String> {
    set_text_of(src, n, text, true)
}

/// `set_text` in a source that is a template (`template`), or in a record's rich text, where `{`, `}` and `%` are
/// characters like any other.
pub fn set_text_of(src: &str, n: usize, text: &str, template: bool) -> Result<(String, usize, isize), String> {
    let code: &[char] = if template { &['<', '>', '{', '}', '%'] } else { &['<', '>'] };
    let all = tags(src);
    let tag = all.get(n.wrapping_sub(1)).ok_or("这个元素已经不在文件里了：请刷新预览。")?;
    if UNMARKED.contains(&tag.name.as_str()) || RAW.contains(&tag.name.as_str()) || VOID.contains(&tag.name.as_str()) || tag.name.contains('{') {
        return Err("这个元素的文字不能在画板上改。".into());
    }
    let (_, end) = element_range(src, tag).ok_or("找不到这个元素的结尾：它的文字不能在画板上改。")?;
    let close = src[..end].rfind("</").filter(|c| *c >= tag.open_end).ok_or("找不到这个元素的结尾：它的文字不能在画板上改。")?;
    let inner = &src[tag.open_end..close];
    let brs = all.iter().filter(|t| t.start >= tag.open_end && t.start < close).count();
    let plain = inner.replace("<br>", "").replace("<br/>", "").replace("<br />", "");
    // Plain text only: anything that could be markup or template code is left to the chat.
    if plain.contains(code) || all.iter().any(|t| t.start >= tag.open_end && t.start < close && t.name != "br") {
        return Err("这段文字来自数据或模板代码，不能在画板上直接改：请在对话里说，或去内容里改。".into());
    }
    if text.chars().count() > 5000 {
        return Err("文字太长了（最多 5000 字）。".into());
    }
    let text = text.replace("\r\n", "\n");
    let escaped = escape_text(&text);
    let breaks = text.matches('\n').count();
    // Breaks that went are the last of them: `shift` drops those positions and moves what follows, not the
    // elements after the text.
    Ok((format!("{}{}{}", &src[..tag.open_end], escaped, &src[close..]), n + 1 + brs.min(breaks), breaks as isize - brs as isize))
}

/// Replaces the words inside the element at `n` of `src`, which holds inline elements (bold, links, …), piece by
/// piece: `pieces` are its text pieces in order, as the browser holds them (one per run of text between tags).
/// The tags stay exactly as written; only plain text between them changes, and only when the file has as many
/// pieces as the browser sent. Anything that is template code is left to the chat.
pub fn set_pieces(src: &str, n: usize, pieces: &[String]) -> Result<String, String> {
    set_pieces_of(src, n, pieces, true)
}

/// `set_pieces` in a template (`template`), or in a record's rich text (see `set_text_of`).
pub fn set_pieces_of(src: &str, n: usize, pieces: &[String], template: bool) -> Result<String, String> {
    let all = tags(src);
    let tag = all.get(n.wrapping_sub(1)).ok_or("这个元素已经不在文件里了：请刷新预览。")?;
    if UNMARKED.contains(&tag.name.as_str()) || RAW.contains(&tag.name.as_str()) || VOID.contains(&tag.name.as_str()) || tag.name.contains('{') {
        return Err("这个元素的文字不能在画板上改。".into());
    }
    let (_, end) = element_range(src, tag).ok_or("找不到这个元素的结尾：它的文字不能在画板上改。")?;
    let close = src[..end].rfind("</").filter(|c| *c >= tag.open_end).ok_or("找不到这个元素的结尾：它的文字不能在画板上改。")?;
    let inner = &src[tag.open_end..close];
    // The runs of text between the tags inside (opening or closing), where they are in the file.
    let mut split: Vec<(usize, usize)> = vec![];
    let mut i = tag.open_end;
    while i < close {
        if src[i..].starts_with('<') {
            i = src[i..close].find('>').map_or(close, |g| i + g + 1);
        } else {
            let next = src[i..close].find('<').map_or(close, |c| i + c);
            split.push((i, next));
            i = next;
        }
    }
    if template && inner.contains(['{', '}', '%']) {
        return Err("这段文字来自数据或模板代码，不能在画板上直接改：请在对话里说，或去内容里改。".into());
    }
    if split.len() != pieces.len() {
        return Err("这段文字的格式和文件里的不一样了：请刷新预览再改。".into());
    }
    if pieces.iter().map(|p| p.chars().count()).sum::<usize>() > 5000 {
        return Err("文字太长了（最多 5000 字）。".into());
    }
    let mut out = String::with_capacity(src.len());
    let mut last = 0;
    for ((a, b), piece) in split.iter().zip(pieces) {
        out.push_str(&src[last..*a]);
        // Whitespace the file keeps between tags stays as written when the browser shows it as it is.
        let was = &src[*a..*b];
        let typed = escape_text(&piece.replace('\n', " "));
        out.push_str(if html_text(was) == *piece { was } else { &typed });
        last = *b;
    }
    out.push_str(&src[last..]);
    Ok(out)
}

/// The notes a file's draft is written with by hand on the canvas, and by publishing when it writes the looks made
/// there into the file (`changes::bake_canvas`). A wrap that would change or remove a file last written so asks
/// first (`tools::files::made_by_hand`).
pub const HAND_NOTE: &str = "在画板上手动调整";
pub const UNDO_NOTE: &str = "撤销改动";
pub const REDO_NOTE: &str = "重做撤销的改动";
pub const PAGE_NOTE: &str = "手动新建网页";
pub const BAKED_NOTE: &str = "把手动调整写进网页文件";
pub const BY_HAND: [&str; 5] = [HAND_NOTE, UNDO_NOTE, REDO_NOTE, PAGE_NOTE, BAKED_NOTE];

/// Whether `shown`, the words an element showed when a person began typing in it, are the words the element at
/// `tag` of `src` holds now: an edit is written only into an element that shows what the person saw.
pub fn shows_in(src: &str, tag: &Tag, shown: &str) -> bool {
    let inner = element_range(src, tag).and_then(|(_, end)| src[..end].rfind("</").filter(|c| *c >= tag.open_end)).map_or("", |close| &src[tag.open_end..close]);
    shows(inner, shown)
}

/// Whether the markup `html` shows the words `shown`, as the browser reads it: its tags taken out (a `<br>` a line
/// break), its entities read, its spaces as laid out. An entity this does not know (`&copy;`) is any one character.
pub fn shows(html: &str, shown: &str) -> bool {
    let mut words: Vec<Option<char>> = vec![];
    let mut i = 0;
    let ahead = &mut Ahead::default();
    while i < html.len() {
        let rest = &html[i..];
        if rest.starts_with("<!--") {
            i += rest.find("-->").map_or(rest.len(), |e| e + 3);
            continue;
        }
        if rest.starts_with('<') && rest[1..].starts_with(|c: char| c.is_ascii_alphabetic() || c == '/') {
            if rest[1..1 + tag_name_len(rest)].eq_ignore_ascii_case("br") {
                words.push(Some('\n'));
            }
            i += tag_end(html, i, ahead);
            continue;
        }
        let entity = rest.strip_prefix('&').and_then(|t| t.bytes().take(12).position(|b| b == b';').map(|e| &t[..e]));
        if let Some(name) = entity.filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'#')) {
            words.push(match name {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some('\u{a0}'),
                n => n.strip_prefix("#x").or_else(|| n.strip_prefix("#X")).map(|h| u32::from_str_radix(h, 16).ok()).or_else(|| n.strip_prefix('#').map(|d| d.parse().ok())).map(|c| c.and_then(char::from_u32)).unwrap_or(None),
            });
            i += name.len() + 2;
            continue;
        }
        let c = rest.chars().next().unwrap_or_default();
        words.push(Some(c));
        i += c.len_utf8();
    }
    let shown: Vec<Option<char>> = shown.chars().map(Some).collect();
    let (a, b) = (laid_out(&words), laid_out(&shown));
    a.len() == b.len() && a.iter().zip(&b).all(|(x, y)| x.is_none() || x == y)
}

/// Words with their runs of space as one space and none at the ends, as a browser lays text out.
fn laid_out(words: &[Option<char>]) -> Vec<Option<char>> {
    let mut out = vec![];
    for w in words {
        match w {
            Some(c) if c.is_whitespace() => {
                if out.last().is_some_and(|l: &Option<char>| *l != Some(' ')) {
                    out.push(Some(' '));
                }
            }
            w => out.push(*w),
        }
    }
    if out.last() == Some(&Some(' ')) {
        out.pop();
    }
    out
}

/// Whether two texts are the same words, spaced as a browser lays them out.
pub fn same_words(a: &str, b: &str) -> bool {
    a.split_whitespace().eq(b.split_whitespace())
}

/// Text in the file as the browser reads it: its few entities turned back into characters.
fn html_text(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&nbsp;", "\u{a0}").replace("&amp;", "&")
}

/// Text a person typed, as it is written into a template: nothing in it is markup or template code, and a line
/// break is a `<br>`.
pub fn escape_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('{', "&#123;")
        .replace('}', "&#125;")
        .replace('%', "&#37;")
        .replace('\n', "<br>")
}

/// What people call an element: its tag and the first words written in it (as its fingerprint keeps them).
pub fn label(src: &str, tag: &Tag) -> Value {
    let text = fingerprint(src, tag).rsplit('|').next().unwrap_or_default().to_string();
    json!({ "tag": tag.name, "text": text })
}

// ---- text a page's script draws ----

/// How a text is written in a file: as markup text, or inside a string of a script (by its quote: `'`, `"`, `` ` ``).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Spot {
    Markup,
    Quoted(u8),
}

/// The texts a file writes out, as byte ranges without the whitespace around them: in markup (`markup`) the text
/// between its tags and the strings of its `<script>`s; in any other text file its strings. A string is cut where
/// markup inside it (`"<td>已付</td>"`) or a template's `${…}` stands. Nothing here knows how a script draws: a text
/// a page shows and its files write once, as text, is that text wherever the script puts it.
pub fn texts(path: &str, src: &str) -> Vec<(usize, usize, Spot)> {
    let mut out = vec![];
    if !markup(path) {
        script_texts(src, 0, &mut out);
        return out;
    }
    let b = src.as_bytes();
    let (mut i, mut from) = (0, 0);
    let ahead = &mut Ahead::default();
    while i < b.len() {
        let rest = &src[i..];
        if let Some(len) = skip_block(src, i, src.len(), ahead) {
            push_text(src, from, i, Spot::Markup, &mut out);
            i += len;
            from = i;
        } else if b[i] == b'<' && b.get(i + 1).is_some_and(|c| c.is_ascii_alphabetic() || *c == b'/' || *c == b'!') {
            push_text(src, from, i, Spot::Markup, &mut out);
            let name = rest[1..1 + tag_name_len(rest)].to_ascii_lowercase();
            i += tag_end(src, i, ahead);
            if RAW.contains(&name.as_str()) {
                let len = raw_len(&src[i..], &name);
                match name.as_str() {
                    "script" => script_texts(&src[i..i + len], i, &mut out),
                    "style" => {}
                    _ => push_text(src, i, i + len, Spot::Markup, &mut out),
                }
                i += len;
            }
            from = i;
        } else {
            i += rest.chars().next().map_or(1, char::len_utf8);
        }
    }
    push_text(src, from, b.len(), Spot::Markup, &mut out);
    out
}

/// Whether the file at `path` is markup, read as a page is (its texts between tags, not its attributes): a page, or
/// a picture or document of tags a template includes (`{% include "icon.svg" %}`).
fn markup(path: &str) -> bool {
    [".html", ".htm", ".svg", ".xml"].iter().any(|e| path.ends_with(e))
}

/// `src[a..b]` without the whitespace around it, when anything is left.
fn push_text(src: &str, a: usize, b: usize, spot: Spot, out: &mut Vec<(usize, usize, Spot)>) {
    let s = &src[a..b];
    let t = s.trim_start();
    let a = a + s.len() - t.len();
    let t = t.trim_end();
    if !t.is_empty() {
        out.push((a, a + t.len(), spot));
    }
}

/// The text of a string (`js[a..b]`, quoted with `q`; `at` is where `js` stands in its file), cut at markup in it.
fn push_quoted(js: &str, at: usize, a: usize, b: usize, q: u8, out: &mut Vec<(usize, usize, Spot)>) {
    let mut here = vec![];
    let (mut i, mut from) = (a, a);
    while i < b {
        let rest = &js[i..b];
        if rest.starts_with('<') && rest[1..].starts_with(|c: char| c.is_ascii_alphabetic() || c == '/') {
            push_text(js, from, i, Spot::Quoted(q), &mut here);
            i = rest.find('>').map_or(b, |g| i + g + 1);
            from = i;
        } else {
            i += rest.chars().next().map_or(1, char::len_utf8);
        }
    }
    push_text(js, from, b, Spot::Quoted(q), &mut here);
    out.extend(here.into_iter().map(|(x, y, spot)| (x + at, y + at, spot)));
}

/// The strings of a script (or of anything written like one: JSON, CSS), skipping its comments and regular
/// expressions; `at` is where it stands in its file.
fn script_texts(js: &str, at: usize, out: &mut Vec<(usize, usize, Spot)>) {
    let b = js.as_bytes();
    // `true`: in the text of a template literal; `false`: in code inside its `${ }`, with the braces opened there.
    let mut stack: Vec<(bool, usize)> = vec![];
    // The last thing of the code before a `/`: after a value it divides, else it begins a regular expression.
    let mut prev = b'(';
    let (mut i, mut chunk) = (0, 0);
    while i < b.len() {
        let c = b[i];
        if let Some((true, _)) = stack.last() {
            match c {
                b'\\' => i += 2,
                b'`' => {
                    push_quoted(js, at, chunk, i, b'`', out);
                    stack.pop();
                    prev = b')';
                    i += 1;
                }
                b'$' if b.get(i + 1) == Some(&b'{') => {
                    push_quoted(js, at, chunk, i, b'`', out);
                    stack.push((false, 0));
                    prev = b'(';
                    i += 2;
                }
                _ => i += 1,
            }
            continue;
        }
        match c {
            b'/' if b.get(i + 1) == Some(&b'/') => i = js[i..].find('\n').map_or(b.len(), |n| i + n),
            b'/' if b.get(i + 1) == Some(&b'*') => i = js[i + 2..].find("*/").map_or(b.len(), |n| i + n + 4),
            b'/' if b"(,=:[!&|?{};+-*%<>~^".contains(&prev) => {
                i = regex_end(b, i);
                prev = b')';
            }
            b'\'' | b'"' => {
                let mut j = i + 1;
                while j < b.len() && b[j] != c && b[j] != b'\n' {
                    j += if b[j] == b'\\' { 2 } else { 1 };
                }
                let j = j.min(b.len());
                push_quoted(js, at, i + 1, j, c, out);
                i = j + 1;
                prev = b')';
            }
            b'`' => {
                stack.push((true, 0));
                i += 1;
                chunk = i;
            }
            b'{' | b'}' => {
                match (c, stack.last_mut()) {
                    (b'{', Some((false, d))) => *d += 1,
                    (b'}', Some((false, 0))) => {
                        stack.pop();
                        chunk = i + 1;
                    }
                    (b'}', Some((false, d))) => *d -= 1,
                    _ => {}
                }
                prev = c;
                i += 1;
            }
            c if c.is_ascii_whitespace() => i += 1,
            _ => {
                prev = c;
                i += 1;
            }
        }
    }
}

/// Where the regular expression whose `/` is at `i` ends; right after `i` when it is no regular expression after all.
fn regex_end(b: &[u8], i: usize) -> usize {
    let (mut j, mut class) = (i + 1, false);
    while j < b.len() {
        match b[j] {
            b'\\' => j += 1,
            b'[' => class = true,
            b']' => class = false,
            b'/' if !class => return j + 1,
            b'\n' => return i + 1,
            _ => {}
        }
        j += 1;
    }
    i + 1
}

/// Why a text a page shows is not changed where it is written.
#[derive(Debug, PartialEq)]
pub enum NotFound {
    /// No file writes it as a text: it comes from data, or the script puts it together.
    Nowhere,
    /// Written as a text in this many places: which one is meant cannot be told, and one may be a value the
    /// programs compare (a status).
    Many(usize),
    /// Written once, in a file of the server's (`_fn/`, `_server/`): a value its programs use, not a word on a page.
    Server(String),
    /// A value the code uses, not words a page shows: an address, a path or file name, a selector, a type of
    /// content, or a string the script compares (`=== "已付"`, `case "已付":`) or names a key with.
    Code,
}

/// Whether the file at `path` is part of the site's server, in any end's folder: a function (`func::is_fn_path`),
/// or the server's settings, routes and migrations (`_server/`). Its words are values its programs use.
pub fn server_file(path: &str) -> bool {
    crate::func::is_fn_path(path) || path.split('/').any(|seg| seg == "_server")
}

/// Whether the file at `path` is a page template the canvas changes: an `.html` file that is not the server's.
pub fn page_template(path: &str) -> bool {
    path.ends_with(".html") && !server_file(path)
}

/// Whether a drawn element's selector names its kind by tags alone (`> div`, `ul > li`): nothing that the page's
/// script wrote for it.
pub fn bare_kind(sub: &str) -> bool {
    !sub.contains(['.', '#', '[', ':'])
}

/// Whether `text` is plainly something code uses rather than words shown to people: an address (also a host with a
/// path or a port, `localhost`, an IP address, a lower-case domain), a path, a file name, a CSS class or an attribute
/// selector, a type of content, a language tag (`zh-CN`), a request method, a query (`SELECT …`), `use strict`.
/// Words with spaces in them (`Tel: 010-1234`, `See https://x.com for more`), Chinese, a capitalised name
/// (`Node.js`, `.NET`) are words. A guard against mistakes, not a boundary: the preview looks at the page again after
/// an edit, and every publish renders every page, for what this lets through.
fn plainly_code(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let query = ["select ", "insert into ", "update ", "delete from ", "with "].iter().any(|k| lower.starts_with(k)) && [" from ", " set ", " values", " where ", " as ("].iter().any(|k| lower.contains(k));
    if text == "use strict" || query {
        return true;
    }
    if text.contains(char::is_whitespace) {
        return false;
    }
    if lower.contains("://") || ["mailto:", "tel:", "data:", "javascript:", "blob:"].iter().any(|s| lower.starts_with(s)) {
        return true;
    }
    if !text.is_ascii() {
        return false;
    }
    let alnum = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    // A host, without the path or the port after it.
    let host = text.split(['/', ':']).next().unwrap_or_default();
    let labels: Vec<&str> = host.split('.').collect();
    let domain = labels.len() > 1 && labels.iter().all(|l| alnum(l)) && labels[labels.len() - 1].chars().all(|c| c.is_ascii_alphabetic());
    let ip = labels.len() == 4 && labels.iter().all(|l| !l.is_empty() && l.len() <= 3 && l.chars().all(|c| c.is_ascii_digit()));
    let after_host = &text[host.len()..];
    let port = after_host.strip_prefix(':').is_some_and(|r| r.split('/').next().is_some_and(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit())));
    let addressed = (domain || ip || host == "localhost") && (port || after_host.starts_with('/'));
    let plain_domain = domain && text == lower;
    let file = text.rsplit_once('.').is_some_and(|(name, ext)| {
        !name.is_empty() && !name.starts_with(|c: char| c.is_ascii_uppercase()) && name.chars().all(|c| c.is_ascii_alphanumeric() || "_-./".contains(c)) && (2..=5).contains(&ext.len()) && ext.chars().all(|c| c.is_ascii_lowercase())
    });
    let class = text.strip_prefix('.').is_some_and(|r| r.starts_with(|c: char| c.is_ascii_lowercase()));
    let attribute = text.ends_with(']') && text.find('[').is_some_and(|i| text[i..].contains('=') || ["[data-", "[aria-"].iter().any(|p| text[i..].starts_with(p)));
    // A unit after a slash (`/mo`, `/yr`) is words.
    let unit = text.strip_prefix('/').is_some_and(|r| (1..=3).contains(&r.len()) && r.chars().all(|c| c.is_ascii_lowercase()));
    let path = (text.starts_with('/') && !unit) || text.starts_with("./") || text.starts_with("../");
    let tag = text.split_once('-').is_some_and(|(lang, rest)| (2..=3).contains(&lang.len()) && lang.chars().all(|c| c.is_ascii_lowercase()) && rest.len() == 2 && rest.chars().all(|c| c.is_ascii_uppercase()));
    let method = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"].contains(&text);
    path || class || attribute || ["application/", "text/", "image/", "audio/", "video/", "font/", "multipart/"].iter().any(|m| lower.starts_with(m)) || file || addressed || ip || plain_domain || tag || method
}

/// Whether the string around `js[a..b]` (quoted with `q`, all of it) is a value of the script's code, whatever a page
/// shows: one it compares with (`==`, `!=`, `case`), looks for or up (`.includes(…)`, `.has(…)`, `.get(…)`,
/// `.startsWith(…)`, `x["…"]`, `"…" in x`, the first of `.replace(…)`), names a key of an object with, or hands to
/// the page as a name (an event, a tag, a class, a stored item, an attribute, a selector, a style's value). Not every
/// such value is seen here (one in a list the script looks in); the preview looks at the page again after an edit.
fn compared(js: &str, a: usize, b: usize, q: u8) -> bool {
    const NAMES: [&str; 31] = [
        "includes(", "indexOf(", "lastIndexOf(", "has(", "get(", "startsWith(", "endsWith(", "replace(", "replaceAll(", "split(", "search(", "match(", "getItem(",
        "setItem(", "removeItem(", "getAttribute(", "setAttribute(", "hasAttribute(", "removeAttribute(", "querySelector(", "querySelectorAll(", "getElementById(",
        "closest(", "matches(", "addEventListener(", "removeEventListener(", "createElement(", "classList.add(", "classList.remove(", "classList.toggle(",
        "classList.contains(",
    ];
    let before = js[..a].trim_end();
    let after = js[b..].trim_start();
    let (Some(before), Some(after)) = (before.strip_suffix(q as char), after.strip_prefix(q as char)) else { return false };
    let (before, after) = (before.trim_end(), after.trim_start());
    let ident = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let word_case = before.strip_suffix("case").is_some_and(|r| !r.ends_with(ident));
    let looked_for = NAMES.iter().any(|f| before.ends_with(&format!(".{f}")));
    let member = before.strip_suffix('[').is_some_and(|r| r.trim_end().ends_with(|c: char| ident(c) || c == ')' || c == ']')) && after.starts_with(']');
    let keyword_in = after.strip_prefix("in").is_some_and(|r| r.starts_with(char::is_whitespace));
    let style = before.strip_suffix('=').is_some_and(|r| !r.ends_with(['=', '!', '<', '>']) && r.trim_end().rsplit_once(".style.").is_some_and(|(_, p)| !p.is_empty() && p.chars().all(ident)));
    before.ends_with("==") || before.ends_with("!=") || word_case || looked_for || member || keyword_in || style || after.starts_with("==") || after.starts_with("!=")
        || (after.starts_with(':') && !after.starts_with("::") && before.ends_with(['{', ',']))
}

/// Text with every run of whitespace as one space and none at its ends, as a page shows it.
fn squash(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Where the text `was` (as the page showed it) is written in `files` (path, source), when that is one place in a
/// file the browser loads: (which file, the text's byte range, how it is written).
pub fn find_text(files: &[(String, String)], was: &str) -> Result<(usize, usize, usize, Spot), NotFound> {
    let want = squash(was);
    if want.is_empty() {
        return Err(NotFound::Nowhere);
    }
    if plainly_code(&want) {
        return Err(NotFound::Code);
    }
    let mut found = vec![];
    for (i, (path, src)) in files.iter().enumerate() {
        for (a, b, spot) in texts(path, src) {
            let raw = &src[a..b];
            let shown = if spot == Spot::Markup { html_text(raw) } else { unescape_js(raw) };
            if squash(&shown) == want {
                found.push((i, a, b, spot));
            }
        }
    }
    match found.as_slice() {
        [] => Err(NotFound::Nowhere),
        [(i, ..)] if server_file(&files[*i].0) => Err(NotFound::Server(files[*i].0.clone())),
        [(i, a, b, Spot::Quoted(q))] if compared(&files[*i].1, *a, *b, *q) => Err(NotFound::Code),
        [one] => Ok(*one),
        many => Err(NotFound::Many(many.len())),
    }
}

/// A script string's text as the page gets it: `\'`, `\"`, `\n`, `\u4e2d`, `\u{1F600}`, `\xA0` and the like read.
fn unescape_js(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    let hex = |chars: &mut std::iter::Peekable<std::str::Chars>, n: usize| -> Option<u32> {
        let s: String = (0..n).map_while(|_| chars.next_if(char::is_ascii_hexdigit)).collect();
        (s.len() == n).then(|| u32::from_str_radix(&s, 16).ok()).flatten()
    };
    let mut high = None;
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let code = match chars.next() {
            Some('n') => Some('\n' as u32),
            Some('t') => Some('\t' as u32),
            Some('r') => Some('\r' as u32),
            Some('0') => Some(0),
            Some('x') => hex(&mut chars, 2),
            Some('u') if chars.next_if_eq(&'{').is_some() => {
                let s: String = std::iter::from_fn(|| chars.next_if(char::is_ascii_hexdigit)).collect();
                chars.next_if_eq(&'}').and_then(|_| u32::from_str_radix(&s, 16).ok())
            }
            Some('u') => hex(&mut chars, 4),
            Some('\n') => continue,
            Some(other) => Some(other as u32),
            None => None,
        };
        match code {
            Some(lo @ 0xDC00..=0xDFFF) if high.is_some() => {
                let hi: u32 = high.take().unwrap_or_default();
                out.extend(char::from_u32(0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00)));
            }
            Some(hi @ 0xD800..=0xDBFF) => high = Some(hi),
            Some(c) => out.extend(char::from_u32(c)),
            None => out.push('\\'),
        }
    }
    out
}

/// The files the page drawn from the template at `path` is made of and runs, among `files` (path, source): that
/// template, the templates it pulls in (`extends`, `include`, `import`), the scripts any of them loads (`<script
/// src>`, a `modulepreload` link, also where the template writes the address), and the modules those import, also
/// when they are loaded as needed (`import("./Orders.js")`, a build's chunks), each in turn. `folder`: the 端's
/// folder of a front end wrapped as it came (`site::as_is`) that the page is in, else empty. Such a front end names
/// its own files from the root it was built for (`/app.js`), which is that folder wherever it is served
/// (`pages::Under`).
pub fn page_files(files: Vec<(String, String)>, path: &str, folder: &str) -> Vec<(String, String)> {
    let by: HashMap<&str, &str> = files.iter().map(|(p, s)| (p.as_str(), s.as_str())).collect();
    let from = base_of(&by, path, folder);
    let mut seen = std::collections::BTreeSet::new();
    let mut todo = vec![path.to_string()];
    while let Some(f) = todo.pop() {
        let Some(src) = by.get(f.as_str()) else { continue };
        if !seen.insert(f.clone()) {
            continue;
        }
        let here = from.clone().unwrap_or_else(|| Some(f.clone()));
        todo.extend(loads(&by, &f, src, here.as_deref(), folder));
    }
    files.into_iter().filter(|(p, _)| seen.contains(p)).collect()
}

/// How many pages (as `pages_using` counts them) load the file at `file` as `page_files` follows it: a script or
/// a module several pages run, where words changed change on each of them. `folder_of` gives the folder (`page_files`)
/// of the front end a file is in. Each file is read once.
pub fn pages_loading(files: &[(String, String)], file: &str, folder_of: &dyn Fn(&str) -> String) -> usize {
    let by: HashMap<&str, &str> = files.iter().map(|(p, s)| (p.as_str(), s.as_str())).collect();
    let mut back: HashMap<String, Vec<&str>> = HashMap::new();
    for (f, src) in files {
        let folder = folder_of(f);
        let here = match f.ends_with(".html") {
            true => base_of(&by, f, &folder).unwrap_or_else(|| Some(f.clone())),
            false => None,
        };
        for to in loads(&by, f, src, here.as_deref(), &folder) {
            back.entry(to).or_default().push(f);
        }
    }
    let used: std::collections::HashSet<String> = files.iter().filter(|(p, _)| p.ends_with(".html")).flat_map(|(_, s)| crate::site::referenced(s)).collect();
    let mut seen = std::collections::HashSet::new();
    let mut todo = vec![file];
    while let Some(f) = todo.pop() {
        if seen.insert(f) {
            todo.extend(back.get(f).into_iter().flatten().copied());
        }
    }
    seen.iter().filter(|p| p.ends_with(".html") && (!used.contains(**p) || p.ends_with("_item.html"))).count()
}

/// `r` as written in the file at `from`: from the site's root (`/x`, or a template's name), or from where that file
/// is (`near`, or `./`, `../`). In a front end in `folder` (`page_files`), an address from the root is its own file
/// there, when it has one.
fn address(by: &HashMap<&str, &str>, folder: &str, from: &str, r: &str, near: bool) -> Option<String> {
    if r.contains("://") || r.starts_with("//") || r.contains(['{', ':']) {
        return None;
    }
    let r = r.split(['?', '#']).next().unwrap_or_default();
    let (joined, rooted) = match r.strip_prefix('/') {
        Some(root) => (root.to_string(), true),
        None if near || r.starts_with("./") || r.starts_with("../") => (format!("{}{r}", from.rfind('/').map_or("", |s| &from[..=s])), false),
        None => (r.to_string(), false),
    };
    let mut parts: Vec<&str> = vec![];
    for part in joined.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    let at = parts.join("/");
    Some(match format!("{folder}/{at}") {
        own if rooted && !folder.is_empty() && by.contains_key(own.as_str()) => own,
        _ => at,
    })
}

/// Where the page at `path` sends its relative addresses, when a `<base href>` in any template of it (a layout's
/// head) moves them: elsewhere on the site (`Some(Some)`), or off it (`Some(None)`).
fn base_of(by: &HashMap<&str, &str>, path: &str, folder: &str) -> Option<Option<String>> {
    let mut base: Option<Option<String>> = None;
    let mut todo = vec![path.to_string()];
    let mut seen = std::collections::BTreeSet::new();
    while let Some(f) = todo.pop() {
        let Some(src) = by.get(f.as_str()).filter(|_| f.ends_with(".html") && seen.insert(f.clone())) else { continue };
        if let Some(b) = tags(src).into_iter().find(|t| t.name == "base").and_then(|t| attrs(src, &t).into_iter().find(|a| a.name == "href")).map(|a| a.value) {
            base.get_or_insert(match b.strip_prefix('/') {
                _ if b.contains("://") || b.starts_with("//") => None,
                Some(root) => Some(root.to_string()),
                None => Some(format!("{}{b}", path.rfind('/').map_or("", |s| &path[..=s]))),
            });
        }
        todo.extend(crate::site::referenced(src).iter().filter_map(|r| address(by, folder, &f, r, false)));
    }
    base
}

/// What the file `f` (its source `src`) pulls in and loads, as `page_files` follows it. A page's `<script src>` and
/// preloads that are not from the root go from `from` (`None`: off the site).
fn loads(by: &HashMap<&str, &str>, f: &str, src: &str, from: Option<&str>, folder: &str) -> Vec<String> {
    let mut out: Vec<String> = crate::site::referenced(src).iter().filter_map(|r| address(by, folder, f, r, false)).collect();
    out.extend(dynamic_imports(src).iter().filter_map(|(r, near)| address(by, folder, f, r, *near)));
    if !f.ends_with(".html") {
        return out;
    }
    for t in tags(src) {
        let all = attrs(src, &t);
        let wanted = match t.name.as_str() {
            "script" => "src",
            "link" if all.iter().any(|a| a.name == "rel" && a.value.split_whitespace().any(|v| v.eq_ignore_ascii_case("modulepreload") || v.eq_ignore_ascii_case("preload"))) => "href",
            _ => continue,
        };
        for a in all.iter().filter(|a| a.name == wanted) {
            let near = |r: &String| if r.starts_with('/') { address(by, folder, f, r, true) } else { from.and_then(|from| address(by, folder, from, r, true)) };
            out.extend(written_in(&a.value).iter().filter_map(near));
        }
    }
    out
}

/// The files a script loads as it needs them, the address written out: `import("…")` (also after a comment),
/// `new Worker("…")`, `new SharedWorker("…")`, and `new URL("…", import.meta.url)`, which is beside the script
/// (`true`). Not followed: a bare name the page's import map turns into an address, an address in a variable or put
/// together (`import(`./${name}.js`)`).
fn dynamic_imports(src: &str) -> Vec<(String, bool)> {
    fn skip(mut s: &str) -> &str {
        loop {
            s = s.trim_start();
            if let Some(r) = s.strip_prefix("/*") {
                s = r.find("*/").map_or("", |e| &r[e + 2..]);
            } else if let Some(r) = s.strip_prefix("//") {
                s = r.find('\n').map_or("", |e| &r[e..]);
            } else {
                return s;
            }
        }
    }
    let mut out = vec![];
    for word in ["import", "new Worker", "new SharedWorker", "new URL"] {
        for (at, w) in src.match_indices(word) {
            if src[..at].ends_with(|c: char| c.is_alphanumeric() || "_$.".contains(c)) {
                continue;
            }
            let Some(rest) = skip(&src[at + w.len()..]).strip_prefix('(') else { continue };
            let rest = skip(rest);
            let Some(q) = rest.chars().next().filter(|c| "\"'`".contains(*c)) else { continue };
            let Some(end) = rest[1..].find(q) else { continue };
            let address = rest[1..1 + end].to_string();
            if word != "new URL" {
                out.push((address, false));
            } else if skip(&rest[end + 2..]).strip_prefix(',').map(skip).is_some_and(|r| r.starts_with("import.meta.url")) {
                out.push((address, true));
            }
        }
    }
    out
}

/// The addresses an attribute names: itself, or where the template writes it (`{{ asset('app.js') }}`,
/// `{{ base }}/app.js`), the names quoted in what it writes and what it writes around that.
fn written_in(value: &str) -> Vec<String> {
    if !value.contains("{{") {
        return vec![value.to_string()];
    }
    let mut out = vec![];
    let mut around = String::new();
    let mut rest = value;
    while let Some(at) = rest.find("{{") {
        around.push_str(&rest[..at]);
        let end = rest[at..].find("}}").map_or(rest.len(), |e| at + e + 2);
        let mut code = &rest[at..end];
        while let Some(q) = code.find(['"', '\'']) {
            let after = &code[q + 1..];
            let Some(e) = after.find(code.as_bytes()[q] as char) else { break };
            out.push(after[..e].to_string());
            code = &after[e + 1..];
        }
        rest = &rest[end..];
    }
    around.push_str(rest);
    if !around.trim().is_empty() {
        out.push(around.trim().to_string());
    }
    out
}

/// Which of `files` the template engine reads as templates: the pages it draws as templates (`.html`, where `page`
/// says so: not a page wrapped as it came), and every file one of them pulls in with `{% include %}`, `{% import %}`,
/// `{% from %}` or `{% extends %}`, whatever its name (`<script>{% include "js/inline.js" %}</script>`), each in turn.
/// A page wrapped as it came is one too when a template pulls it in: the engine reads what it is given.
pub fn templated(files: &[(String, String)], page: &dyn Fn(&str) -> bool) -> std::collections::HashSet<String> {
    let by: HashMap<&str, &str> = files.iter().map(|(p, s)| (p.as_str(), s.as_str())).collect();
    let mut out: std::collections::HashSet<String> = files.iter().filter(|(p, _)| p.ends_with(".html") && page(p)).map(|(p, _)| p.clone()).collect();
    let mut todo: Vec<String> = out.iter().cloned().collect();
    while let Some(f) = todo.pop() {
        let Some(src) = by.get(f.as_str()) else { continue };
        let mut rest = *src;
        while let Some(at) = rest.find("{%") {
            rest = &rest[at + 2..];
            let end = rest.find("%}").unwrap_or(rest.len());
            let mut block = rest[..end].trim_start_matches(['-', '+']).trim_start();
            rest = &rest[end..];
            if !["include", "import", "from", "extends"].iter().any(|w| block.starts_with(w)) {
                continue;
            }
            while let Some(q) = block.find(['"', '\'']) {
                let after = &block[q + 1..];
                let Some(e) = after.find(block.as_bytes()[q] as char) else { break };
                let name = after[..e].trim_start_matches('/').to_string();
                if out.insert(name.clone()) {
                    todo.push(name);
                }
                block = &after[e + 1..];
            }
        }
    }
    out
}

/// `src` with the text at `a..b` (written as `spot` says) replaced by `text`, written the way that place needs.
/// `template`: `src` is a template, where a script's strings are read for its marks too.
pub fn put_text(src: &str, a: usize, b: usize, spot: Spot, text: &str, template: bool) -> Result<String, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("文字不能是空的：要它不出现，就在这个宽度隐藏它。".into());
    }
    if text.chars().count() > 500 {
        return Err("文字太长了（最多 500 字）。".into());
    }
    if text.chars().any(char::is_control) {
        return Err("这里只能写一行字。".into());
    }
    let written = match spot {
        Spot::Markup => escape_text(text),
        Spot::Quoted(q) => {
            // The script may put the string into the page as markup: nothing in it may be read as markup.
            if text.contains(['<', '>', '&']) {
                return Err("写在脚本里的字不能有 < > & 这几个符号：请在对话里说。".into());
            }
            // A script in a template is the template's text: `{{`, `{%` or `{#` there would be read as its code.
            if template && text.contains(['{', '}', '%']) {
                return Err("这段文字来自数据或模板代码，不能在画板上直接改：请在对话里说，或去内容里改。".into());
            }
            let q = q as char;
            let out = text.replace('\\', "\\\\").replace(q, &format!("\\{q}"));
            if q == '`' { out.replace("${", "\\${") } else { out }
        }
    };
    Ok(format!("{}{written}{}", &src[..a], &src[b..]))
}

// ---- links ----

/// An address a hand edit may point a link at: a page of this site, a place on the page, a web address, an
/// email or a phone number. Nothing in it can end the attribute or start template code.
pub fn check_link(href: &str) -> Result<&str, String> {
    let h = href.trim();
    let kind = (h.starts_with('/') && !h.starts_with("//")) || h.starts_with('#') || ["https://", "http://", "mailto:", "tel:"].iter().any(|p| h.starts_with(p));
    let clean = !h.is_empty() && h.len() <= 500 && !h.chars().any(|c| c.is_control() || c.is_whitespace() || "\"'<>{}`\\".contains(c));
    (kind && clean).then_some(h).ok_or_else(|| format!("“{href}”不能当链接：写这个网站的页面地址（/about）、页面上的位置（#top）、完整的网址（https://…）、mailto: 或 tel:。"))
}

/// Points the link (`<a>`) at position `n` to `href`. Returns the new source and what it pointed at.
pub fn set_link(src: &str, n: usize, href: &str) -> Result<(String, String), String> {
    let href = check_link(href)?;
    let all = tags(src);
    let tag = all.get(n.wrapping_sub(1)).ok_or("这个元素已经不在文件里了：请刷新预览。")?;
    if tag.name != "a" {
        return Err("只有链接（和按钮样子的链接）能改去向。".into());
    }
    let old = attrs(src, tag).into_iter().find(|a| a.name == "href");
    if old.as_ref().is_some_and(|a| a.value.contains(['{', '}'])) {
        return Err("这个链接的去向来自数据或模板代码，不能在画板上直接改：请在对话里说。".into());
    }
    let mut out = format!("{} href=\"{href}\"", &src[..tag.name_end]);
    match &old {
        Some(a) => {
            out.push_str(&src[tag.name_end..a.range.0]);
            out.push_str(&src[a.range.1..]);
        }
        None => out.push_str(&src[tag.name_end..]),
    }
    Ok((out, old.map(|a| a.value).unwrap_or_default()))
}

/// Where the link at position `n` points now, when it is one whose address is written in the file.
pub fn link_of(src: &str, tag: &Tag) -> Option<String> {
    (tag.name == "a").then(|| attrs(src, tag).into_iter().find(|a| a.name == "href").map(|a| a.value).unwrap_or_default()).filter(|v| !v.contains(['{', '}']))
}

// ---- elements ----

/// Elements that have no content and no closing tag.
pub(crate) const VOID: [&str; 14] = ["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track", "wbr", "param"];

/// Byte range of the whole element that `tag` opens, up to its matching closing tag; template blocks and
/// comments inside are skipped when matching.
pub fn element_range(src: &str, tag: &Tag) -> Option<(usize, usize)> {
    if VOID.contains(&tag.name.as_str()) || src[..tag.open_end].ends_with("/>") {
        return Some((tag.start, tag.open_end));
    }
    if tag.name.contains('{') {
        return None;
    }
    // The same scan as `tags`: start tags are jumped whole (attributes can hold `</div>`), raw text and
    // template blocks are skipped, and only real closing tags count.
    let b = src.as_bytes();
    let mut depth = 1;
    let mut i = tag.open_end;
    if RAW.contains(&tag.name.as_str()) {
        i += raw_len(&src[i..], &tag.name);
    }
    let ahead = &mut Ahead::default();
    while i < b.len() {
        let rest = &src[i..];
        if let Some(len) = skip_block(src, i, src.len(), ahead) {
            i += len;
        } else if rest.starts_with("</") {
            let len = rest.find('>')? + 1;
            let name = rest[2..len - 1].trim().to_ascii_lowercase();
            if name == tag.name {
                depth -= 1;
                if depth == 0 {
                    return Some((tag.start, i + len));
                }
            }
            i += len;
        } else if b[i] == b'<' && b.get(i + 1).is_some_and(u8::is_ascii_alphabetic) {
            let name = rest[1..1 + tag_name_len(rest)].to_ascii_lowercase();
            let len = tag_end(src, i, ahead);
            if name == tag.name && !rest[..len].ends_with("/>") {
                depth += 1;
            }
            i += len;
            if RAW.contains(&name.as_str()) {
                i += raw_len(&src[i..], &name);
            }
        } else {
            i += rest.chars().next().map_or(1, char::len_utf8);
        }
    }
    None
}

/// Removes (`copy` false) or duplicates right after itself (`copy` true) the element at position `n`; a copy looks
/// as its original under ids of its own (`own_looks`). Returns the new source, and how the positions after it move:
/// (first moved position, shift).
pub fn restructure(src: &str, n: usize, copy: bool) -> Result<(String, usize, isize), String> {
    let all = tags(src);
    let tag = all.get(n.wrapping_sub(1)).ok_or("这个元素已经不在文件里了：请刷新预览。")?;
    if UNMARKED.contains(&tag.name.as_str()) {
        return Err("这个元素不能复制或删除。".into());
    }
    let (start, end) = element_range(src, tag).ok_or("找不到这个元素的结尾：它不能复制或删除。")?;
    let inside = all.iter().filter(|t| t.start >= start && t.start < end).count();
    if copy {
        let out = format!("{}{}{}", &src[..end], &src[start..end], &src[end..]);
        Ok((own_looks(&out, n + inside, inside), n + inside, inside as isize))
    } else {
        Ok((format!("{}{}", &src[..start], &src[end..]), n, -(inside as isize)))
    }
}

/// The copy made at positions `from..from + count` of `src`, with an id of its own wherever it repeats a
/// `data-hc-style` id and what earlier publishes wrote for that id written for the new one too: it looks as its
/// original does, and a publish of its own edits leaves the original as it is.
fn own_looks(src: &str, from: usize, count: usize) -> String {
    let all = tags(src);
    let taken: std::collections::HashSet<String> = all.iter().flat_map(|t| attrs(src, t)).filter(|a| a.name == STYLED).map(|a| a.value).collect();
    // (where the attribute stands, the id, the copy's own)
    let mut fresh: Vec<((usize, usize), String, String)> = vec![];
    for tag in all.iter().skip(from.saturating_sub(1)).take(count) {
        // Only an id this program wrote: one written some other way is left as it is, as `bake` leaves it.
        let Some(a) = attrs(src, tag).into_iter().find(|a| a.name == STYLED && !a.value.is_empty() && a.value.bytes().all(|b| b.is_ascii_hexdigit())) else { continue };
        let new = (1..).map(|i| id(&format!("{}~{i}", a.value))).find(|c| !taken.contains(c) && !fresh.iter().any(|f| &f.2 == c)).expect("an id is free");
        fresh.push((a.range, a.value, new));
    }
    if fresh.is_empty() {
        return src.to_string();
    }
    let mut out = src.to_string();
    for ((a, b), _, new) in fresh.iter().rev() {
        out.replace_range(*a..*b, &format!(" {STYLED}=\"{new}\""));
    }
    let (mut w, _) = written(&out);
    // Every copy of an id takes its rules: a file copied before may hold one id on several elements.
    let again: Vec<_> = w
        .iter()
        .flat_map(|((page, el, tier), props)| {
            let (base, sub) = split_key(el);
            fresh.iter().filter(move |f| f.1 == base).map(move |(.., new)| ((page.clone(), sub.map_or(new.clone(), |sub| format!("{new} {sub}")), tier.clone()), props.clone()))
        })
        .collect();
    if again.is_empty() {
        return out;
    }
    w.extend(again);
    put_written(&out, &w, true)
}

/// Moves the element at position `n` before the element just before it (`earlier`) or after the one just after
/// it: the two trade places. Only elements written side by side can: with template code or text between them,
/// or at the edge of what holds them, nothing moves. Returns the new source and what traded places, for `trade`:
/// the position the first of the two started at, and how many start tags each held.
pub fn swap(src: &str, n: usize, earlier: bool) -> Result<(String, [usize; 3]), String> {
    let all = tags(src);
    let tag = all.get(n.wrapping_sub(1)).ok_or("这个元素已经不在文件里了：请刷新预览。")?;
    if UNMARKED.contains(&tag.name.as_str()) {
        return Err("这个元素不能移动。".into());
    }
    let (start, end) = element_range(src, tag).ok_or("找不到这个元素的结尾：它不能移动。")?;
    let edge = || if earlier { "它已经在最前面了。" } else { "它已经在最后面了。" }.to_string();
    // The neighbour: the element that ends right before this one starts, or starts right after it ends.
    let (a, b) = if earlier {
        let prev = all.iter().filter_map(|t| element_range(src, t)).filter(|(_, e)| *e <= start).max_by_key(|(s, e)| (*e, std::cmp::Reverse(*s))).ok_or_else(edge)?;
        (prev, (start, end))
    } else {
        let next = all.iter().find(|t| t.start >= end).and_then(|t| element_range(src, t)).ok_or_else(edge)?;
        ((start, end), next)
    };
    let between = &src[a.1..b.0];
    if between.contains('<') {
        return Err(edge());
    }
    if !between.trim().is_empty() {
        return Err("它和旁边的元素之间隔着文字或模板代码，不能在画板上换位置：请在对话里说。".into());
    }
    let held = |r: (usize, usize)| all.iter().filter(|t| t.start >= r.0 && t.start < r.1).count();
    let at = all.iter().find(|t| t.start == a.0).map_or(n, |t| t.n);
    Ok((format!("{}{}{between}{}{}", &src[..a.0], &src[b.0..b.1], &src[a.0..a.1], &src[b.1..]), [at, held(a), held(b)]))
}

/// Moves the edits of the file at `path` after two elements side by side traded places (`swap`): the first
/// started at position `at` and held `a` start tags, the second held `b`. Each edit goes with its own element,
/// by where it was: two blocks that look alike are not told apart by their fingerprints.
pub fn trade(doc: &Value, path: &str, at: usize, a: usize, b: usize) -> Value {
    let mut doc = doc.clone();
    let Some(els) = doc["els"].as_object() else { return doc };
    let mut out = Map::new();
    for (key, el) in els {
        let to = match parse_key(key).filter(|(p, _)| *p == path).map(|(_, n)| n) {
            Some(n) if (at..at + a).contains(&n) => rekey(key, path, n + b),
            Some(n) if (at + a..at + a + b).contains(&n) => rekey(key, path, n - a),
            _ => key.clone(),
        };
        out.insert(to, el.clone());
    }
    doc["els"] = Value::Object(out);
    doc
}

/// Moves the edits of the file at `path` after a restructure: positions from `from` on shift by `by`; with a
/// negative shift, edits of the removed elements (`from` up to `from - by`) are dropped.
pub fn shift(doc: &Value, path: &str, from: usize, by: isize) -> Value {
    let mut doc = doc.clone();
    let Some(els) = doc["els"].as_object() else { return doc };
    let mut out = Map::new();
    for (key, el) in els {
        let moved = parse_key(key).filter(|(p, n)| *p == path && *n >= from).map(|(_, n)| n);
        match moved {
            Some(n) if by < 0 && n < from + by.unsigned_abs() => {}
            Some(n) => {
                out.insert(rekey(key, path, (n as isize + by) as usize), el.clone());
            }
            None => {
                out.insert(key.clone(), el.clone());
            }
        }
    }
    doc["els"] = Value::Object(out);
    doc
}

/// What the pen adds, by kind: plain markup with its own look, so it shows on any site, in Chinese and in
/// English. Each is one element; a block (a section, columns, a card) holds a few of its own, each of which is
/// selected and changed like any other once it is on the page.
const NEW: [(&str, &str, &str); 18] = [
    ("text", "<p style=\"margin:0;width:fit-content\">双击改文字</p>", "<p style=\"margin:0;width:fit-content\">Double-click to edit</p>"),
    ("heading", "<h2 style=\"margin:0;width:fit-content;font-size:36px;line-height:1.2\">标题</h2>", "<h2 style=\"margin:0;width:fit-content;font-size:36px;line-height:1.2\">Heading</h2>"),
    ("subheading", "<h3 style=\"margin:0;width:fit-content;font-size:22px;line-height:1.3\">小标题</h3>", "<h3 style=\"margin:0;width:fit-content;font-size:22px;line-height:1.3\">Subheading</h3>"),
    (
        "quote",
        "<blockquote style=\"margin:0;width:fit-content;padding:4px 0 4px 16px;border-left:3px solid currentColor;font-size:18px\">一句值得引用的话。</blockquote>",
        "<blockquote style=\"margin:0;width:fit-content;padding:4px 0 4px 16px;border-left:3px solid currentColor;font-size:18px\">A line worth quoting.</blockquote>",
    ),
    (
        "list",
        "<ul style=\"margin:0;width:fit-content;padding-left:1.3em\"><li>第一项</li><li>第二项</li><li>第三项</li></ul>",
        "<ul style=\"margin:0;width:fit-content;padding-left:1.3em\"><li>First</li><li>Second</li><li>Third</li></ul>",
    ),
    ("link", "<a href=\"#\" style=\"color:inherit;text-decoration:underline\">链接</a>", "<a href=\"#\" style=\"color:inherit;text-decoration:underline\">Link</a>"),
    (
        "button",
        "<a href=\"#\" style=\"display:inline-block;padding:12px 24px;border-radius:999px;background:#1d1d1f;color:#fff;text-decoration:none\">按钮</a>",
        "<a href=\"#\" style=\"display:inline-block;padding:12px 24px;border-radius:999px;background:#1d1d1f;color:#fff;text-decoration:none\">Button</a>",
    ),
    ("rect", "<div style=\"width:160px;height:100px;border-radius:8px;background:#e5e5ea\"></div>", ""),
    ("circle", "<div style=\"width:100px;height:100px;border-radius:50%;background:#e5e5ea\"></div>", ""),
    ("triangle", "<div style=\"width:110px;height:100px;background:#e5e5ea;clip-path:polygon(50% 0,100% 100%,0 100%)\"></div>", ""),
    (
        "star",
        "<div style=\"width:100px;height:100px;background:#f5b700;clip-path:polygon(50% 0,61% 35%,98% 35%,68% 57%,79% 91%,50% 70%,21% 91%,32% 57%,2% 35%,39% 35%)\"></div>",
        "",
    ),
    ("line", "<hr style=\"width:200px;margin:0;border:0;border-top:2px solid #1d1d1f\">", ""),
    ("divider", "<hr style=\"width:100%;margin:24px 0;border:0;border-top:1px solid #d2d2d7\">", ""),
    ("spacer", "<div style=\"height:48px\" aria-hidden=\"true\"></div>", ""),
    (
        "section",
        "<section style=\"padding:64px 24px\"><h2 style=\"margin:0 0 12px;font-size:32px;line-height:1.2\">新的一节</h2><p style=\"margin:0\">在这里写这一节的内容。</p></section>",
        "<section style=\"padding:64px 24px\"><h2 style=\"margin:0 0 12px;font-size:32px;line-height:1.2\">A new section</h2><p style=\"margin:0\">Write this section here.</p></section>",
    ),
    (
        "columns2",
        "<div style=\"display:grid;grid-template-columns:repeat(auto-fit,minmax(220px,1fr));gap:24px\"><div><h3 style=\"margin:0 0 8px\">左栏</h3><p style=\"margin:0\">这一栏的内容。</p></div><div><h3 style=\"margin:0 0 8px\">右栏</h3><p style=\"margin:0\">这一栏的内容。</p></div></div>",
        "<div style=\"display:grid;grid-template-columns:repeat(auto-fit,minmax(220px,1fr));gap:24px\"><div><h3 style=\"margin:0 0 8px\">Left</h3><p style=\"margin:0\">What this column says.</p></div><div><h3 style=\"margin:0 0 8px\">Right</h3><p style=\"margin:0\">What this column says.</p></div></div>",
    ),
    (
        "columns3",
        "<div style=\"display:grid;grid-template-columns:repeat(auto-fit,minmax(180px,1fr));gap:24px\"><div><h3 style=\"margin:0 0 8px\">第一栏</h3><p style=\"margin:0\">这一栏的内容。</p></div><div><h3 style=\"margin:0 0 8px\">第二栏</h3><p style=\"margin:0\">这一栏的内容。</p></div><div><h3 style=\"margin:0 0 8px\">第三栏</h3><p style=\"margin:0\">这一栏的内容。</p></div></div>",
        "<div style=\"display:grid;grid-template-columns:repeat(auto-fit,minmax(180px,1fr));gap:24px\"><div><h3 style=\"margin:0 0 8px\">One</h3><p style=\"margin:0\">What this column says.</p></div><div><h3 style=\"margin:0 0 8px\">Two</h3><p style=\"margin:0\">What this column says.</p></div><div><h3 style=\"margin:0 0 8px\">Three</h3><p style=\"margin:0\">What this column says.</p></div></div>",
    ),
    (
        "card",
        "<div style=\"width:280px;padding:24px;border-radius:16px;background:#fff;color:#1d1d1f;box-shadow:0 8px 24px -8px rgba(16,16,24,.25)\"><h3 style=\"margin:0 0 8px\">卡片标题</h3><p style=\"margin:0;color:#6e6e73\">卡片里的说明文字。</p></div>",
        "<div style=\"width:280px;padding:24px;border-radius:16px;background:#fff;color:#1d1d1f;box-shadow:0 8px 24px -8px rgba(16,16,24,.25)\"><h3 style=\"margin:0 0 8px\">Card title</h3><p style=\"margin:0;color:#6e6e73\">What the card says.</p></div>",
    ),
];

/// The kinds the pen adds to a template.
pub fn kinds() -> impl Iterator<Item = &'static str> {
    NEW.iter().map(|(kind, ..)| *kind)
}

/// What the pen adds: one element each, plain markup with its own look, so it shows on any site.
pub fn new_element(kind: &str, en: bool) -> Option<&'static str> {
    let (_, zh, english) = NEW.iter().find(|(k, ..)| *k == kind)?;
    Some(if en && !english.is_empty() { english } else { zh })
}

/// The most markup that is put into a page as it was written (`embed`).
pub const MAX_EMBED: usize = 20_000;

/// Markup someone wrote, or copied from where a video, a map or a form is offered, as the one element the pen
/// adds: what is one element already goes in as it is, anything else inside a block of its own. It is the
/// writing of a site file by someone who may write them, and is checked as a file is when it is published.
pub fn embed(markup: &str) -> Result<String, String> {
    let markup = markup.trim();
    if markup.is_empty() {
        return Err("还没有写要放进去的代码。".into());
    }
    if markup.len() > MAX_EMBED {
        return Err(format!("这段代码太长了：最多 {MAX_EMBED} 个字节。更大的写成站点文件。"));
    }
    let all = tags(markup);
    let whole = all.first().filter(|t| t.start == 0 && !UNMARKED.contains(&t.name.as_str())).and_then(|t| element_range(markup, t)).is_some_and(|(_, end)| end == markup.len());
    // What was pasted is markup, not template code: a pair of characters that would open one of the template's
    // marks (two braces in a script, say) is split, which changes nothing a browser reads.
    let markup = inert(markup);
    Ok(if whole { markup } else { format!("<div>{markup}</div>") })
}

/// The look an element starts with: properties and their values.
pub type Look = &'static [(&'static str, &'static str)];

/// What the pen adds inside a record's rich text: the element alone, since rich text keeps no style of its own,
/// and the look it starts with, which goes into the record's own layout (`PAGE`) for every width.
pub fn new_body_element(kind: &str, en: bool) -> Option<(&'static str, Look)> {
    const BOX: [(&str, &str); 4] = [("width", "160px"), ("height", "100px"), ("border-radius", "8px"), ("background-color", "#e5e5ea")];
    const ROUND: [(&str, &str); 4] = [("width", "100px"), ("height", "100px"), ("border-radius", "999px"), ("background-color", "#e5e5ea")];
    const LINE: [(&str, &str); 3] = [("width", "200px"), ("border-width", "1px"), ("border-color", "#1d1d1f")];
    const BUTTON: [(&str, &str); 5] = [("padding", "12px"), ("border-radius", "999px"), ("background-color", "#1d1d1f"), ("color", "#ffffff"), ("text-decoration-line", "none")];
    const GAP: [(&str, &str); 1] = [("height", "48px")];
    Some(match kind {
        "text" if en => ("<p>Double-click to edit</p>", &[]),
        "heading" if en => ("<h2>Heading</h2>", &[]),
        "subheading" if en => ("<h3>Subheading</h3>", &[]),
        "quote" if en => ("<blockquote>A line worth quoting.</blockquote>", &[]),
        "list" if en => ("<ul><li>First</li><li>Second</li><li>Third</li></ul>", &[]),
        "link" if en => ("<p><a href=\"#\">Link</a></p>", &[]),
        "button" if en => ("<a href=\"#\">Button</a>", &BUTTON),
        "text" => ("<p>双击改文字</p>", &[]),
        "heading" => ("<h2>标题</h2>", &[]),
        "subheading" => ("<h3>小标题</h3>", &[]),
        "quote" => ("<blockquote>一句值得引用的话。</blockquote>", &[]),
        "list" => ("<ul><li>第一项</li><li>第二项</li><li>第三项</li></ul>", &[]),
        "link" => ("<p><a href=\"#\">链接</a></p>", &[]),
        "rect" => ("<div></div>", &BOX),
        "circle" => ("<div></div>", &ROUND),
        "line" => ("<hr>", &LINE),
        "divider" => ("<hr>", &[]),
        "spacer" => ("<div></div>", &GAP),
        "button" => ("<a href=\"#\">按钮</a>", &BUTTON),
        _ => return None,
    })
}

/// The markup of an image added inside a record's rich text, and the width it starts with.
pub fn body_image(url: &str) -> Result<(String, Look), String> {
    Ok((format!("<img src=\"{}\" alt=\"\">", upload_url(url)?), &[("width", "240px")]))
}

/// An uploaded file's address, the only image source the canvas writes into a template.
fn upload_url(url: &str) -> Result<&str, String> {
    // Another system than the first keeps its uploads under `/uploads/~<name>/`.
    let ok = url.starts_with("/uploads/") && !url.contains("..") && url.bytes().all(|b| b.is_ascii_alphanumeric() || b"/._-~".contains(&b));
    ok.then_some(url).ok_or_else(|| format!("“{url}”不是上传的文件。"))
}

/// The markup of an image added with the pen.
pub fn image_element(url: &str) -> Result<String, String> {
    Ok(format!("<img src=\"{}\" alt=\"\" style=\"width:240px;height:auto\">", upload_url(url)?))
}

/// Whether a template expression is one address written out, with or without filters (`{{ '/uploads/a.png'|thumb(640) }}`):
/// the same picture wherever the template is drawn.
fn written_address(value: &str) -> bool {
    let Some(inner) = value.trim().strip_prefix("{{").and_then(|v| v.strip_suffix("}}")) else { return false };
    let inner = inner.trim();
    let Some(quote) = inner.chars().next().filter(|c| *c == '\'' || *c == '"') else { return false };
    let Some(end) = inner[1..].find(quote) else { return false };
    let rest = inner[end + 2..].trim();
    !inner[1..=end].contains(['{', '}']) && (rest.is_empty() || rest.starts_with('|')) && !rest.contains(['{', '}'])
}

/// Points the `<img>` at position `n` to the uploaded file `url` (dropping its `srcset`, which would win).
pub fn replace_image(src: &str, n: usize, url: &str) -> Result<String, String> {
    point_image(src, n, upload_url(url)?)
}

/// Points the `<img>` at position `n` to `address`, written into the attribute as it is (so never with `"`, `<`
/// or `>`), dropping its `srcset`, which would win: a picture of the site's own files, as a page that came in as
/// it was names it.
pub fn point_image(src: &str, n: usize, address: &str) -> Result<String, String> {
    if address.is_empty() || address.contains(['"', '<', '>']) {
        return Err(format!("“{address}”不能写进图片的地址。"));
    }
    let url = address;
    let all = tags(src);
    let tag = all.get(n.wrapping_sub(1)).ok_or("这个元素已经不在文件里了：请刷新预览。")?;
    if tag.name != "img" {
        return Err("只有图片能换图片。".into());
    }
    // One written in the file is one picture. One that comes from data is a different picture for every record:
    // it is changed where it is kept.
    if attrs(src, tag).iter().any(|a| a.name == "src" && a.value.contains(['{', '}']) && !written_address(&a.value)) {
        return Err("这张图片来自数据（每条内容各有一张），不能在画板上直接换：到那条内容里换它的图片，或者在对话里说。".into());
    }
    // The tag rewritten without its src and srcset attributes (each with the space before it).
    let mut out = String::from(&src[..tag.name_end]);
    out.push_str(&format!(" src=\"{url}\""));
    let mut from = tag.name_end;
    for a in attrs(src, tag).into_iter().filter(|a| a.name == "src" || a.name == "srcset") {
        out.push_str(&src[from..a.range.0]);
        from = a.range.1;
    }
    out.push_str(&src[from..]);
    Ok(out)
}

/// Elements that can hold what the pen adds.
const CONTAINERS: [&str; 13] = ["body", "main", "section", "article", "header", "footer", "aside", "nav", "div", "li", "form", "figure", "td"];

/// Adds a `kind` element as the last child of the element at position `n` (or of its nearest container that
/// is), with English placeholder text when `en`. Returns the new source and the new element's position.
pub fn add(src: &str, n: usize, kind: &str, en: bool) -> Result<(String, usize), String> {
    add_markup(src, n, new_element(kind, en).ok_or_else(|| format!("不能添加“{kind}”。"))?).map(|(new, n, _)| (new, n))
}

/// Where a place `at` in a template is shown once: itself, or, inside a `{% for %}` (the template draws what is
/// there once for each item), right after the `{% endfor %}` of the outermost loop around it. Some when it moved.
/// A loop that never closes is left as it is (the template does not compile).
pub fn out_of_loops(src: &str, at: usize) -> Option<usize> {
    let mut ahead = Ahead::default();
    let mut open = vec![];
    let mut i = 0;
    while let Some(o) = src.get(i..).and_then(|s| s.find('{')).map(|o| i + o) {
        let Some(len) = skip_block(src, o, src.len(), &mut ahead) else {
            i = o + 1;
            continue;
        };
        let word = src[o..o + len].strip_prefix("{%").map(|s| s.trim_start_matches('-').trim_start()).map(|s| s.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').next().unwrap_or_default());
        match word {
            Some("for") => open.push(o),
            Some("endfor") => {
                if let Some(start) = open.pop() {
                    if open.is_empty() && start < at && at <= o {
                        return Some(o + len);
                    }
                }
            }
            _ => {}
        }
        i = o + len;
    }
    None
}

/// Adds `markup` (one element) where `add` would, out of any loop around that place (`out_of_loops`): one thing
/// placed is one thing shown. Returns the new source, the new element's position and whether it left a loop.
pub fn add_markup(src: &str, n: usize, markup: &str) -> Result<(String, usize, bool), String> {
    let all = tags(src);
    let tag = all.get(n.wrapping_sub(1)).ok_or("这个元素已经不在文件里了：请刷新预览。")?;
    // The clicked element if it can hold children, else the innermost container around it in this file; with
    // none (a page that fills a layout's block), right after the clicked element.
    let container = all
        .iter()
        .rev()
        .filter(|t| CONTAINERS.contains(&t.name.as_str()) && t.start <= tag.start)
        .find(|t| element_range(src, t).is_some_and(|(_, end)| end >= tag.open_end));
    let at = match container {
        Some(c) => {
            let (_, end) = element_range(src, c).ok_or("找不到这个区块的结尾：这里放不了新元素。")?;
            src[..end].rfind("</").unwrap_or(end)
        }
        None => element_range(src, tag).ok_or("这里放不了新元素：请点在一个区块里面。")?.1,
    };
    Ok(put_at(src, &all, at, markup))
}

/// `markup` put in at `at`, or after the loops around it: the new source, the new element's position, and whether
/// it left a loop.
fn put_at(src: &str, all: &[Tag], at: usize, markup: &str) -> (String, usize, bool) {
    let moved = out_of_loops(src, at);
    let at = moved.unwrap_or(at);
    let new_n = all.iter().filter(|t| t.start < at).count() + 1;
    (format!("{}{markup}{}", &src[..at], &src[at..]), new_n, moved.is_some())
}

/// Adds `markup` (one element) right after the element at position `n`, as its next neighbour: what is added
/// to the flow of a page (a section, a divider, columns) goes after the block that was pointed at, and after the
/// loops around it. Returns what `add_markup` does.
pub fn add_after(src: &str, n: usize, markup: &str) -> Result<(String, usize, bool), String> {
    let all = tags(src);
    let tag = all.get(n.wrapping_sub(1)).ok_or("这个元素已经不在文件里了：请刷新预览。")?;
    let (_, at) = element_range(src, tag).ok_or("找不到这个元素的结尾：这里放不了新元素。")?;
    Ok(put_at(src, &all, at, markup))
}

/// What an image says to someone who cannot see it, when it is written in the file (not taken from data).
pub fn alt_of(src: &str, tag: &Tag) -> Option<String> {
    (tag.name == "img").then(|| attrs(src, tag).into_iter().find(|a| a.name == "alt").map(|a| unescape_attr(&a.value)).unwrap_or_default()).filter(|v| !v.contains(['{', '}']))
}

/// Where the image at `tag` comes from, when that is an uploaded file written in the file.
pub fn image_of(src: &str, tag: &Tag) -> Option<String> {
    (tag.name == "img").then(|| attrs(src, tag).into_iter().find(|a| a.name == "src").map(|a| a.value)).flatten().filter(|v| upload_url(v.split('?').next().unwrap_or_default()).is_ok())
}

/// Sets what the `<img>` at position `n` says to someone who cannot see it. Returns the new source and what it
/// said before.
pub fn set_alt(src: &str, n: usize, alt: &str) -> Result<(String, String), String> {
    let alt = alt.trim();
    if alt.chars().count() > 300 || alt.chars().any(|c| c.is_control() || c == '{' || c == '}') {
        return Err("图片的说明最多 300 个字，不能换行，也不能有花括号。".into());
    }
    let all = tags(src);
    let tag = all.get(n.wrapping_sub(1)).ok_or("这个元素已经不在文件里了：请刷新预览。")?;
    if tag.name != "img" {
        return Err("只有图片有说明文字。".into());
    }
    let old = attrs(src, tag).into_iter().find(|a| a.name == "alt");
    if old.as_ref().is_some_and(|a| a.value.contains(['{', '}'])) {
        return Err("这张图片的说明来自数据或模板代码，不能在画板上直接改：请在对话里说。".into());
    }
    let mut out = format!("{} alt=\"{}\"", &src[..tag.name_end], attr(alt));
    match &old {
        Some(a) => {
            out.push_str(&src[tag.name_end..a.range.0]);
            out.push_str(&src[a.range.1..]);
        }
        None => out.push_str(&src[tag.name_end..]),
    }
    Ok((out, old.map(|a| unescape_attr(&a.value)).unwrap_or_default()))
}

/// An attribute's value as it was typed (`attr` turned back).
fn unescape_attr(value: &str) -> String {
    value.replace("&quot;", "\"").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

// ---- pages ----

/// The blocks a template fills: (name, where what it puts there begins, what it puts there), in the order written.
fn blocks(src: &str) -> Vec<(String, usize, String)> {
    let mut out = vec![];
    let mut rest = src;
    while let Some(at) = rest.find("{%") {
        let after = rest[at + 2..].trim_start_matches('-').trim_start();
        let Some(close) = after.find("%}") else { break };
        let tail = &after[close + 2..];
        if let Some(name) = after[..close].trim_end_matches('-').trim().strip_prefix("block ") {
            let end = tail.find("endblock").map_or(tail.len(), |e| tail[..e].rfind("{%").unwrap_or(e));
            out.push((name.trim().to_string(), src.len() - tail.len(), tail[..end].to_string()));
        }
        rest = tail;
    }
    out
}

/// Blocks that are parts of a page's head, not of what it shows.
const HEAD_BLOCKS: [&str; 8] = ["title", "style", "styles", "head", "meta", "script", "scripts", "description"];

/// The block a template that extends a layout puts its content in: the one with the most in it that is not a part
/// of the head.
fn main_block(src: &str) -> Option<(String, usize)> {
    blocks(src).into_iter().filter(|(n, _, _)| !HEAD_BLOCKS.contains(&n.as_str())).max_by_key(|(_, _, c)| c.len()).map(|(n, at, _)| (n, at))
}

/// The elements written right inside `from..to` of `src` (not inside one another): (tag, start, end).
fn children<'a>(src: &str, all: &'a [Tag], from: usize, to: usize) -> Vec<(&'a Tag, usize, usize)> {
    let mut out = vec![];
    let mut at = from;
    for t in all.iter().filter(|t| t.start >= from && t.start < to) {
        if t.start < at {
            continue;
        }
        let (s, e) = element_range(src, t).unwrap_or((t.start, t.open_end));
        out.push((t, s, e));
        at = e.max(t.open_end);
    }
    out
}

/// The inside of the element `tag` opens: (where it begins, where its closing tag begins).
fn inner(src: &str, tag: &Tag) -> Option<(usize, usize)> {
    let (_, end) = element_range(src, tag)?;
    src[..end].rfind("</").filter(|c| *c >= tag.open_end).map(|c| (tag.open_end, c))
}

/// A whole page (`sample`, one that stands alone) made into a new one in its look: the same head, header,
/// navigation and footer, its `<title>` the new title, and `body` where its own content was: inside its `<main>`
/// when it has one, else in place of what stands between its header and its footer. `None` when it has no body to
/// tell those apart in.
fn framed(sample: &str, title: &str, body: &str) -> Option<String> {
    let all = tags(sample);
    let (from, to, put) = match all.iter().find(|t| t.name == "main") {
        Some(main) => {
            let (a, b) = inner(sample, main)?;
            (a, b, format!("\n{body}\n"))
        }
        None => {
            // What wraps the whole page (a `<div id="app">`) is gone into until its header and footer show.
            const ASIDE: [&str; 6] = ["script", "style", "link", "noscript", "template", "meta"];
            let (mut a, mut b) = inner(sample, all.iter().find(|t| t.name == "body")?)?;
            loop {
                let kids: Vec<_> = children(sample, &all, a, b).into_iter().filter(|(t, _, _)| !ASIDE.contains(&t.name.as_str())).collect();
                match kids.as_slice() {
                    [(t, s, e)] if all.iter().any(|o| o.start > *s && o.start < *e && ["header", "nav", "footer"].contains(&o.name.as_str())) => (a, b) = inner(sample, t)?,
                    _ => {
                        let first = kids.iter().position(|(t, _, _)| !["header", "nav"].contains(&t.name.as_str()))?;
                        let last = kids.iter().rposition(|(t, _, _)| t.name != "footer")?;
                        if last < first {
                            // Nothing but a header and a footer: the content goes between them.
                            let at = kids.get(first).map_or(b, |k| k.1);
                            break (at, at, format!("<main>\n{body}\n</main>\n"));
                        }
                        break (kids[first].1, kids[last].2, format!("<main>\n{body}\n</main>"));
                    }
                }
            }
        }
    };
    let mut out = format!("{}{put}{}", &sample[..from], &sample[to..]);
    // Its title, in the head before any of that.
    if let Some((a, b)) = all.iter().find(|t| t.name == "title").and_then(|t| inner(sample, t)).filter(|(_, b)| *b <= from) {
        out = format!("{}{title}{}", &out[..a], &out[b..]);
    }
    Some(out)
}

/// A page a person adds by hand, made like `sample` (a page the site already has): it extends the same layout,
/// fills the block that page fills, and titles itself the way that page does. A sample that stands alone lends its
/// whole frame (`framed`). With no sample to go by, a whole plain page. `title` and `hint` are text, not markup.
pub fn page_like(sample: Option<&str>, title: &str, hint: &str) -> String {
    let (title, hint) = (escape_text(title), escape_text(hint));
    let body = format!("<section>\n<h1>{title}</h1>\n<p>{hint}</p>\n</section>");
    let layout = sample.and_then(|s| s.trim_start().starts_with("{%").then(|| crate::site::referenced(s)).and_then(|r| r.into_iter().next()).filter(|_| s.contains("extends")));
    let (Some(sample), Some(layout)) = (sample, layout) else {
        if let Some(page) = sample.and_then(|s| framed(s, &title, &body)) {
            return page;
        }
        return format!("<!doctype html>\n<html>\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<title>{title}</title>\n</head>\n<body>\n<main>\n{body}\n</main>\n</body>\n</html>\n");
    };
    let blocks = blocks(sample);
    let main = main_block(sample).map_or_else(|| "main".to_string(), |(n, _)| n);
    let main = main.as_str();
    let mut out = format!("{{% extends \"{layout}\" %}}\n");
    if let Some((_, _, was)) = blocks.iter().find(|(n, _, _)| n == "title") {
        // "About · " keeps its separator: the layout writes the site's name after it.
        let sep: String = was.trim_end().chars().rev().take_while(|c| "·-|—–:".contains(*c)).collect();
        let tail = if sep.is_empty() { String::new() } else { format!(" {sep} ") };
        out.push_str(&format!("{{% block title %}}{title}{tail}{{% endblock %}}\n"));
    }
    out.push_str(&format!("{{% block {main} %}}\n{body}\n{{% endblock %}}\n"));
    out
}

/// The address a page file answers at: `about.html` at `/about`, `shop/index.html` at `/shop/`.
pub fn address_of(file: &str) -> String {
    let stem = file.strip_suffix(".html").unwrap_or(file);
    match stem.strip_suffix("index") {
        Some(dir) if dir.is_empty() || dir.ends_with('/') => format!("/{dir}"),
        _ => format!("/{stem}"),
    }
}

/// The link a new navigation link is made as a copy of: the last one inside the first `<nav>` of `src` whose
/// text and address are written in the file (one that comes from data cannot be renamed and pointed elsewhere).
pub fn nav_link(src: &str) -> Option<usize> {
    nav_links(src).into_iter().rfind(|(_, text, href)| text.is_some() && href.is_some()).map(|(n, _, _)| n)
}

/// The links written inside the first `<nav>` of `src`, in order: (position, its text when that is plain text
/// written in the file, where it points when that is written in the file). `None` for what comes from data or
/// template code, which a person changes in the chat instead.
pub fn nav_links(src: &str) -> Vec<(usize, Option<String>, Option<String>)> {
    let all = tags(src);
    let Some((nav, end)) = all.iter().find(|t| t.name == "nav").and_then(|t| element_range(src, t).map(|(_, end)| (t, end))) else { return vec![] };
    all.iter()
        .filter(|t| t.name == "a" && t.start > nav.start && t.start < end)
        .map(|t| {
            let text = element_range(src, t).and_then(|(_, e)| src[..e].rfind("</").filter(|c| *c >= t.open_end).map(|c| &src[t.open_end..c])).filter(|inner| !inner.contains(['<', '{'])).map(unescape_text);
            (t.n, text, link_of(src, t))
        })
        .collect()
}

/// `escape_text` undone, for showing text written in a template back to the person who may retype it.
fn unescape_text(text: &str) -> String {
    text.trim().replace("&lt;", "<").replace("&gt;", ">").replace("&#123;", "{").replace("&#125;", "}").replace("&#37;", "%").replace("&amp;", "&")
}

/// Follows the edits of the file at `path` into its new source `new`: an edit stays where its element still
/// is, moves to the one element with its fingerprint, or is lost. Returns the document with moved edits
/// re-keyed (lost ones dropped) and the keys of the lost ones.
pub fn remap(doc: &Value, path: &str, old: &str, new: &str) -> (Value, Vec<String>) {
    let mut doc = doc.clone();
    let Some(els) = doc["els"].as_object() else { return (doc, vec![]) };
    let (before, after) = (tags(old), tags(new));
    let prints = |src: &str, list: &[Tag]| list.iter().map(|t| fingerprint(src, t)).collect::<Vec<_>>();
    let (fp_old, fp_new) = (prints(old, &before), prints(new, &after));
    let mut out = Map::new();
    let mut lost = vec![];
    for (key, el) in els {
        match parse_key(key) {
            Some((p, n)) if p == path => {
                // The element is the k-th one with its fingerprint. It is found again when the new source has
                // exactly one such element, or as many as before (then the k-th); otherwise it is ambiguous.
                let fp = el["fp"].as_str().unwrap_or_default();
                let was: Vec<usize> = fp_old.iter().enumerate().filter(|(_, f)| *f == fp).map(|(i, _)| i + 1).collect();
                let now: Vec<usize> = fp_new.iter().enumerate().filter(|(_, f)| *f == fp).map(|(i, _)| i + 1).collect();
                let found = match (was.iter().position(|m| *m == n), now.len()) {
                    // Several looked alike and one is left (a copy was taken back): the one still in its place
                    // is it, and the edits of the others go with them rather than onto it.
                    (_, 1) if was.len() > 1 => (now[0] == n).then_some(n),
                    (_, 1) => Some(now[0]),
                    (Some(k), c) if c == was.len() => Some(now[k]),
                    _ => None,
                };
                match found {
                    Some(m) => {
                        out.insert(rekey(key, path, m), el.clone());
                    }
                    None => lost.push(key.clone()),
                }
            }
            _ => {
                out.insert(key.clone(), el.clone());
            }
        }
    }
    doc["els"] = Value::Object(out);
    (doc, lost)
}

/// The hand edits of one file, for the AI to see: element, what it is (tag and its first text), styles by width.
pub fn edits_of(doc: &Value, path: &str) -> Vec<Value> {
    doc["els"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(k, _)| parse_key(k).is_some_and(|(p, _)| p == path))
        .map(|(k, el)| {
            let mut out = json!({ "element": k, "is": el["fp"], "style": el["style"] });
            if let Some(sub) = split_key(k).1 {
                // Not in the file: what the page's script draws inside that element, matched by this selector.
                out["drawn_by_script"] = json!(sub);
            }
            out
        })
        .collect()
}

/// The value one edit has now, for undo: `None` when it is not set.
pub fn current(doc: &Value, key: &str, page: Option<&str>, tier: &str, prop: &str) -> Option<String> {
    styles(&doc["els"][key], page)[tier][prop].as_str().map(String::from)
}

/// The widths (other than `all`) at which the element at `key` has edits of its own, on every page or on `page`.
pub fn tiers_of(doc: &Value, key: &str, page: &str) -> Vec<String> {
    let el = &doc["els"][key];
    TIERS
        .iter()
        .filter(|(t, _)| *t != "all")
        .filter(|(t, _)| [None, Some(page)].iter().any(|s| styles(el, *s)[*t].as_object().is_some_and(|m| !m.is_empty())))
        .map(|(t, _)| t.to_string())
        .collect()
}

/// Removes every edit the element at `key` has for `tier` (on every page and on each one), so it looks the
/// way the wider widths make it.
pub fn reset_tier(doc: &Value, key: &str, tier: &str) -> Value {
    let mut doc = doc.clone();
    let el = &mut doc["els"][key];
    if let Some(m) = el["style"].as_object_mut() {
        m.remove(tier);
    }
    if let Some(pages) = el["pages"].as_object_mut() {
        for p in pages.values_mut() {
            p.as_object_mut().map(|m| m.remove(tier));
        }
        pages.retain(|_, t| t.as_object().is_some_and(|t| !t.is_empty()));
    }
    let empty = |v: &Value| v.as_object().is_none_or(|o| o.is_empty());
    if empty(&el["style"]) && empty(&el["pages"]) {
        doc["els"].as_object_mut().map(|m| m.remove(key));
    }
    doc
}

/// How many pages show the file at `path`: the page files that are it or pull it in (through `extends`,
/// `include` or `import`), counting layouts and fragments only through the pages that use them. Record
/// page templates (`_item.html`) count once per collection using them.
pub fn pages_using(files: &[(String, String)], path: &str) -> usize {
    let refs: HashMap<&str, Vec<String>> = files.iter().map(|(p, s)| (p.as_str(), crate::site::referenced(s))).collect();
    let used: std::collections::HashSet<&str> = refs.values().flatten().map(String::as_str).collect();
    let reaches = |from: &str| {
        let mut seen = std::collections::HashSet::new();
        let mut todo = vec![from.to_string()];
        while let Some(f) = todo.pop() {
            if f == path {
                return true;
            }
            if seen.insert(f.clone()) {
                todo.extend(refs.get(f.as_str()).into_iter().flatten().cloned());
            }
        }
        false
    };
    files.iter().filter(|(p, _)| p.ends_with(".html") && (!used.contains(p.as_str()) || p.ends_with("_item.html")) && reaches(p)).count()
}

// ---- written into the files at publish ----

/// Where a file keeps the hand edits written into it at publish (`bake`), between these two comments: one
/// stylesheet for every page, and one for each page an edit was made for alone (drawn there only, by
/// `request.path`). Ordinary markup of the file: a system taken out carries it, and the AI reads and changes it.
const EDITS_OPEN: &str = "<!-- hc:edits -->";
const EDITS_CLOSE: &str = "<!-- /hc:edits -->";
/// The attribute an element written into carries; its rules name it by it.
pub const STYLED: &str = "data-hc-style";

/// What was written into a file: (page, "" for every page; element, as its id, with the selector of what its
/// page's script draws inside it after a space; width) → properties.
type Written = std::collections::BTreeMap<(String, String, String), Map<String, Value>>;

/// One element's properties for one width, as the file keeps them: the preview's rule (`rule`) under the attribute
/// the file keeps, so it weighs what the preview showed against the page's own styles, and important, so it wins
/// over those of the same weight or less (a library's `.text-white{color:#fff!important}`).
fn written_rule(el: &str, tier: &str, props: &Map<String, Value>) -> Option<String> {
    let mut decls: Vec<String> = props.iter().filter_map(|(p, v)| v.as_str().and_then(|v| check(p, v).ok()).map(|v| format!("{p}:{v} !important"))).collect();
    if decls.is_empty() {
        return None;
    }
    if props.contains_key("border-width") && !props.contains_key("border-style") {
        decls.push("border-style:solid !important".into());
    }
    if props.contains_key("width") || props.contains_key("height") {
        decls.push("box-sizing:border-box !important;max-width:none !important".into());
    }
    let sel = match split_key(el) {
        (id, None) => format!("[{STYLED}=\"{id}\"]"),
        (id, Some(sub)) => format!("[{STYLED}=\"{id}\"] {sub}"),
    };
    let mut rule = format!("{sel}{{{}}}", decls.join(";"));
    // A stacking order needs a position: at no weight, so a sticky or fixed one the page gives it wins.
    if props.contains_key("z-index") {
        rule = format!(":where({sel}){{position:relative}}{rule}");
    }
    let media = TIERS.iter().find(|(t, _)| *t == tier)?.1;
    Some(if media.is_empty() { rule } else { format!("@media {media}{{{rule}}}") })
}

/// A line `written_rule` wrote, read back: (element, width, properties).
fn read_rule(line: &str) -> Option<(String, String, Map<String, Value>)> {
    let (tier, rule) = match line.strip_prefix("@media ") {
        Some(rest) => {
            let (media, rule) = rest.split_once('{')?;
            (TIERS.iter().find(|(_, m)| *m == media)?.0, rule.strip_suffix('}')?)
        }
        None => ("all", line),
    };
    // A selector holds no `{` (`check_sub`): the first `{` ends it. Earlier versions wrote it inside `:where(…)`.
    let rule = match rule.split_once("{position:relative}") {
        Some((_, rest)) if rule.starts_with(":where(") => rest,
        _ => rule,
    };
    let (sel, decls) = match rule.strip_prefix(":where(") {
        Some(old) => old.split_once("){")?,
        None => rule.split_once('{')?,
    };
    let (id, sub) = sel.strip_prefix("[data-hc-style=\"")?.split_once("\"]")?;
    let el = match sub.strip_prefix(' ') {
        Some(sub) if check_sub(sub).is_ok() => format!("{id} {sub}"),
        None if sub.is_empty() => id.to_string(),
        _ => return None,
    };
    let mut props = Map::new();
    for decl in decls.strip_suffix('}')?.split(';') {
        let Some((p, v)) = decl.split_once(':') else { continue };
        if let (true, Ok(v)) = (PROPS.contains(&p), check(p, v.trim_end_matches(" !important"))) {
            props.insert(p.to_string(), json!(v));
        }
    }
    Some((el, tier.to_string(), props))
}

/// What was written into `src` at earlier publishes, and where it stands.
fn written(src: &str) -> (Written, Option<(usize, usize)>) {
    let mut out = Written::new();
    let Some((a, b)) = src.find(EDITS_OPEN).and_then(|a| src[a..].find(EDITS_CLOSE).map(|e| (a, a + e + EDITS_CLOSE.len()))) else { return (out, None) };
    let mut rest = &src[a..b];
    while let Some(at) = rest.find("<style data-hc-edits") {
        rest = &rest[at + "<style data-hc-edits".len()..];
        let Some(gt) = rest.find('>') else { break };
        let page = rest[..gt].trim().strip_prefix("=\"").and_then(|p| p.strip_suffix('"')).map_or(String::new(), |p| p.replace("&lt;", "<").replace("&quot;", "\"").replace("&amp;", "&"));
        let end = rest.find("</style>").unwrap_or(rest.len()).max(gt + 1);
        for (id, tier, props) in rest[gt + 1..end].lines().filter_map(|l| read_rule(l.trim())) {
            out.entry((page.clone(), id, tier)).or_default().extend(props);
        }
        rest = &rest[end..];
    }
    (out, Some((a, b)))
}

/// A page address that can stand in a template as it is: `/`, letters, digits and `._~-%/`.
fn plain_page(page: &str) -> bool {
    page.starts_with('/') && page.chars().all(|c| c.is_ascii_alphanumeric() || "/._~-%".contains(c))
}

/// Text put into a template with every pair of characters that would open one of its marks split apart (a closing
/// pair alone is plain text to it).
fn inert(text: &str) -> String {
    let mut out = text.to_string();
    for (pair, split) in [("{{", "{ {"), ("{%", "{ %"), ("{#", "{ #")] {
        while out.contains(pair) {
            out = out.replace(pair, split);
        }
    }
    out
}

/// The markup of what is written into a file: nothing when nothing is. Edits for one page alone are drawn by the
/// template (`template`); a file that is no template (a page wrapped as it came) is one page, and takes none.
fn region(w: &Written, template: bool) -> String {
    let mut pages: std::collections::BTreeMap<&str, Vec<(u8, String)>> = Default::default();
    for ((page, el, tier), props) in w {
        if let Some(rule) = written_rule(el, tier, props) {
            // As the preview orders them (`sheet`): what is drawn inside an element comes after it, and one element
            // alone (`:nth-of-type`) after every one of its kind.
            let rank = match split_key(el).1 {
                None => 0,
                Some(sub) if !sub.contains(":nth-of-type(") => 1,
                Some(_) => 2,
            };
            pages.entry(page.as_str()).or_default().push((rank, rule));
        }
    }
    for rules in pages.values_mut() {
        rules.sort_by_key(|(rank, _)| *rank);
    }
    let pages: std::collections::BTreeMap<&str, Vec<String>> = pages.into_iter().map(|(p, rules)| (p, rules.into_iter().map(|(_, r)| r).collect())).collect();
    if pages.is_empty() {
        return String::new();
    }
    let mut out = EDITS_OPEN.to_string();
    for (page, rules) in pages {
        // What is written here becomes part of a template: a page's address is only ever plain path characters, and
        // nothing in the styles can open or close the template's own marks. An address that is anything else is
        // not written at all (its edits stay a draft overlay).
        if !page.is_empty() && (!template || !plain_page(page)) {
            continue;
        }
        let named = if page.is_empty() { String::new() } else { format!("=\"{}\"", attr(page)) };
        let sheet = inert(&format!("<style data-hc-edits{named}>\n{}\n</style>", rules.join("\n")));
        if page.is_empty() {
            out.push_str(&sheet);
            continue;
        }
        let quoted = |p: &str| serde_json::to_string(p).unwrap_or_default();
        let at = match page {
            "/" => format!("request.path == {}", quoted(page)),
            _ => format!("request.path == {} or request.path == {}", quoted(page), quoted(&format!("{page}/"))),
        };
        out.push_str(&format!("{{% if {at} %}}{sheet}{{% endif %}}"));
    }
    out.push_str(EDITS_CLOSE);
    out
}

/// Where a file that has none yet takes what is written into it: before `</head>`; in a template that extends a
/// layout, at the start of its content block; else at the start of its body, or of the file.
fn edits_at(src: &str) -> usize {
    let lower = src.to_ascii_lowercase();
    if let Some(at) = lower.find("</head>") {
        return at;
    }
    if src.trim_start().starts_with("{%") && src.contains("extends") {
        if let Some((_, at)) = main_block(src) {
            return at;
        }
    }
    if let Some(body) = tags(src).into_iter().find(|t| t.name == "body") {
        return body.open_end;
    }
    match lower.trim_start().starts_with("<!doctype") {
        true => lower.find('>').map_or(0, |g| g + 1),
        false => 0,
    }
}

/// `src` with what is written into it replaced by `w` (`template`: see `region`).
fn put_written(src: &str, w: &Written, template: bool) -> String {
    let new = region(w, template);
    match written(src).1 {
        Some((a, b)) => format!("{}{new}{}", &src[..a], &src[b..]),
        None if new.is_empty() => src.to_string(),
        None => {
            let at = edits_at(src);
            format!("{}{new}{}", &src[..at], &src[at..])
        }
    }
}

/// The hand edits of the file at `path` (in `doc`), written into its source `src`, so that the page carries them by
/// itself: each element edited carries `data-hc-style`, and its styles become rules of the file's own, over what
/// earlier publishes wrote there. `None` when none of them is on an element of the file any more. `template`: the file
/// is a template, which can draw an edit for one page alone (`region`).
pub fn bake(doc: &Value, path: &str, src: &str, template: bool) -> Option<String> {
    let all = tags(src);
    let mut edited: Vec<(usize, String)> = resolve(doc, path, src, &all).into_iter().collect();
    if edited.is_empty() {
        return None;
    }
    edited.sort();
    let (mut w, _) = written(src);
    let mut marks = vec![];
    // An element's key is its place in the file when it was edited: after an element went in above it, another one
    // may be marked under the same id already. A new mark takes an id no element carries.
    let mut taken: std::collections::HashSet<String> = all.iter().flat_map(|t| attrs(src, t)).filter(|a| a.name == STYLED).map(|a| a.value).collect();
    for (n, key) in edited {
        let tag = &all[n - 1];
        let id = match attrs(src, tag).into_iter().find(|a| a.name == STYLED) {
            Some(a) if !a.value.is_empty() && a.value.bytes().all(|b| b.is_ascii_hexdigit()) => a.value,
            // Written by someone else in some other way: left alone.
            Some(_) => continue,
            None => {
                let fresh = (0..).map(|i| if i == 0 { id(&key) } else { id(&format!("{key}~{i}")) }).find(|c| !taken.contains(c)).expect("an id is free");
                taken.insert(fresh.clone());
                marks.push((tag.name_end, fresh.clone()));
                fresh
            }
        };
        // Its own edits and those of what its page's script draws inside it.
        for (k, el) in group(doc, &key) {
            let sel = match split_key(k).1 {
                Some(sub) if check_sub(sub).is_ok() => format!("{id} {sub}"),
                Some(_) => continue,
                None => id.clone(),
            };
            let scopes = std::iter::once((String::new(), &el["style"])).chain(el["pages"].as_object().into_iter().flatten().map(|(p, s)| (page_key(p).to_string(), s)));
            for (page, style) in scopes {
                for (tier, props) in style.as_object().into_iter().flatten() {
                    if let Some(props) = props.as_object() {
                        w.entry((page.clone(), sel.clone(), tier.clone())).or_default().extend(props.clone());
                    }
                }
            }
        }
    }
    let mut out = src.to_string();
    for (at, id) in marks.into_iter().rev() {
        out.insert_str(at, &format!(" {STYLED}=\"{id}\""));
    }
    Some(put_written(&out, &w, template))
}

/// How what was written into a file names the element `tag`, or (`sub`) what its page's script draws inside it.
fn written_as(src: &str, tag: &Tag, sub: Option<&str>) -> Option<String> {
    let id = attrs(src, tag).into_iter().find(|a| a.name == STYLED)?.value;
    Some(match sub {
        Some(sub) => format!("{id} {sub}"),
        None => id,
    })
}

/// Takes `prop` for `tier` (on every page, or on `page` alone) out of what an earlier publish wrote into `src` for
/// the element `tag` (or, `sub`, what its page's script draws inside it), so it looks as its page makes it again:
/// the new source and the value it had. `None` when nothing of the kind is written there.
pub fn unbake(src: &str, tag: &Tag, sub: Option<&str>, page: Option<&str>, tier: &str, prop: &str) -> Option<(String, String)> {
    let id = written_as(src, tag, sub)?;
    let (mut w, _) = written(src);
    let k = (page.map_or(String::new(), |p| page_key(p).to_string()), id, tier.to_string());
    let props = w.get_mut(&k)?;
    let was = props.remove(prop)?.as_str().unwrap_or_default().to_string();
    if props.is_empty() {
        w.remove(&k);
    }
    Some((put_written(src, &w, true), was))
}

/// The widths (other than `all`) for which an earlier publish wrote looks into `src` for the element `tag` (or, `sub`,
/// what its page's script draws inside it), on every page or on `page`.
pub fn written_tiers(src: &str, tag: &Tag, sub: Option<&str>, page: &str) -> Vec<String> {
    let Some(id) = written_as(src, tag, sub) else { return vec![] };
    let w = written(src).0;
    TIERS
        .iter()
        .filter(|(t, _)| *t != "all")
        .filter(|(t, _)| ["", page_key(page)].iter().any(|p| w.contains_key(&(p.to_string(), id.clone(), t.to_string()))))
        .map(|(t, _)| t.to_string())
        .collect()
}

/// Takes everything an earlier publish wrote into `src` for the element `tag` (or, `sub`, what its page's script
/// draws inside it) at width `tier` (on every page and on each one) out of it, as `reset_tier` does with the edits
/// that wait. `None` when nothing is written there.
pub fn unbake_tier(src: &str, tag: &Tag, sub: Option<&str>, tier: &str) -> Option<String> {
    let id = written_as(src, tag, sub)?;
    let mut w = written(src).0;
    let before = w.len();
    w.retain(|(_, i, t), _| !(*i == id && t == tier));
    (w.len() < before).then(|| put_written(src, &w, true))
}

/// The files the hand edits in `doc` are on, each once.
pub fn edited_files(doc: &Value) -> Vec<String> {
    let mut out: Vec<String> = doc["els"].as_object().into_iter().flatten().filter_map(|(k, _)| parse_src(k).map(|(p, _)| p.to_string())).collect();
    out.sort();
    out.dedup();
    out
}

/// `doc` without the edits of the file at `path`.
pub fn without_file(doc: &Value, path: &str) -> Value {
    let mut doc = doc.clone();
    if let Some(els) = doc["els"].as_object_mut() {
        els.retain(|k, _| parse_src(k).is_none_or(|(p, _)| p != path));
    }
    doc
}

#[cfg(test)]
mod template_marks {
    use super::*;

    #[test]
    fn what_is_written_into_a_template_cannot_open_its_marks() {
        assert!(plain_page("/news/12") && plain_page("/"));
        assert!(!plain_page("/x{{ 7*7 }}") && !plain_page("/a\"b") && !plain_page("x"));
        let t = inert("a {{ b }} {% if c %} {# d #} }}");
        assert!(!t.contains("{{") && !t.contains("{%") && !t.contains("{#"), "{t}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = "<!doctype html><html><head><title>t</title><style>a<b{}</style></head><body>\n<h1 class=\"{{ c }}\">春季 新品</h1>{% if x %}<p>{{ \"<i>\" }}</p>{% endif %}<script>let a = '<div>';</script><a href=\"/\">去</a></body></html>";

    /// What a live `annotate` reads of the hand edits is all `marks` numbers: a look changed moves no number; a new
    /// element, another fingerprint, an element a script draws inside one (it is its template element's) move
    /// their file's and no other's; a record's own text is a file of its own; a key that names nothing is nobody's.
    #[test]
    fn marks_number_a_file_by_its_edited_elements_and_their_fingerprints() {
        let doc = |els: Value| json!({ "els": els, "pages": { "/a": { "a.html#1": { "all": { "color": "red" } } } } });
        let one = marks(&doc(json!({ "a.html#1": { "fp": "h1||A", "all": { "color": "red" } }, "b.html#2": { "fp": "p||B" } })));
        assert_eq!(one.len(), 2, "{one:?}");
        let look = marks(&json!({ "els": { "a.html#1": { "fp": "h1||A", "all": { "color": "blue" }, "mobile": { "display": "none" } }, "b.html#2": { "fp": "p||B" } } }));
        assert_eq!(look, one, "another look, and nothing for one page alone");
        let fp = marks(&doc(json!({ "a.html#1": { "fp": "h1||other", "all": { "color": "red" } }, "b.html#2": { "fp": "p||B" } })));
        assert!(fp["a.html"] != one["a.html"] && fp["b.html"] == one["b.html"], "another fingerprint: {fp:?}");
        let more = marks(&doc(json!({ "a.html#1": { "fp": "h1||A" }, "a.html#1 > span.x": { "fp": "h1||A" }, "b.html#2": { "fp": "p||B" } })));
        assert!(more["a.html"] != one["a.html"] && more["b.html"] == one["b.html"], "an element a script draws: {more:?}");
        let other = marks(&doc(json!({ "a.html#1": { "fp": "h1||A" }, "b.html#2": { "fp": "p||B" }, "_hc/r/7/body.html#1": { "fp": "p||C" }, "a.html#0": {}, "a.html#1 >> ??": {}, "nothing": {} })));
        assert_eq!(other.len(), 3, "{other:?}");
        assert!(other["a.html"] == one["a.html"] && other.contains_key("_hc/r/7/body.html"), "{other:?}");
        assert!(marks(&json!({})).is_empty() && marks(&json!({ "els": [] })).is_empty());
    }

    #[test]
    fn a_stretch_read_as_a_template_block_is_marked_in_a_page_that_came_in() {
        // A stray `{{` and a `}}` further on, in text and inside a later tag; a block with no tag in it is not marked.
        let src = "<p>Write {{ now</p><h2>Hidden</h2><p>and }} here</p><b>{{ x }}</b>";
        assert_eq!(mark_hidden(src), "<p>Write <!--hc:hides-->{{ now</p><h2>Hidden</h2><p>and }}<!--/hc:hides--> here</p><b>{{ x }}</b>");
        let src = "<p>{% a</p><i>x</i><a title=\"%}\" href=\"/\">y</a>";
        assert_eq!(mark_hidden(src), "<p><!--hc:hides-->{% a</p><i>x</i><a title=\"%}\" href=\"/\"><!--/hc:hides-->y</a>");
        let names = |s: &str| tags(s).into_iter().map(|t| t.name).collect::<Vec<_>>();
        assert_eq!((names(&mark_hidden(src)), names(src)), (vec!["p".to_string()], vec!["p".to_string()]), "the reader reads it as before");
        let plain = "<p>{{ x }}</p><script>let a = '{{';</script><p>}}</p>";
        assert_eq!(mark_hidden(plain), plain);
    }

    #[test]
    fn an_element_shows_the_words_a_browser_shows() {
        assert!(shows("  A &amp; B<br>c&nbsp;d <b>bold</b>&#20013;&#x4e2d; ", "A & B\nc\u{a0}d bold中中"));
        assert!(shows("&copy; 2024 <!-- note --><span class=\"x > y\">Shop</span>", "© 2024 Shop"));
        assert!(shows("", "") && shows("<p></p>", " "));
        assert!(!shows("Old words", "New words") && !shows("Old", "Old words") && !shows("&copy;", ""));
        assert!(!shows("A <b>B</b>", "AB") && shows("A<b>B</b>", "AB"));
        let src = "<div><h1>Fresh &amp; new</h1><p>Other</p></div>";
        let all = tags(src);
        assert!(shows_in(src, &all[1], "Fresh & new") && !shows_in(src, &all[2], "Fresh & new"));
        assert!(same_words(" a\n b ", "a b") && !same_words("a", "a b"));
    }

    #[test]
    fn tags_skip_template_and_raw_text() {
        let names: Vec<String> = tags(PAGE).into_iter().map(|t| t.name).collect();
        assert_eq!(names, ["html", "head", "title", "style", "body", "h1", "p", "script", "a"]);
        // A block with an opener in it is no block: a stray `{{` in text does not run on to a later block's end. In a
        // template an opener in a block can only be in a string, and that block is still skipped.
        let names = |src: &str| tags(src).into_iter().map(|t| t.name).collect::<Vec<_>>();
        assert_eq!(names("<p>Write {{ now</p><a title=\"{{ a }}\">x</a>"), ["p", "a"]);
        assert_eq!(names("<p>{{ \"{{<b>\" ~ x }}</p><i>{% set y = \"{%<u>\" %}</i>"), ["p", "i"]);
    }

    #[test]
    fn a_block_begun_in_a_tag_does_not_run_on_into_the_next_tag() {
        let src = "<img title=\"{{ x\" src=\"a.png\"><p>}} words</p>";
        let all = tags(src);
        assert_eq!(all.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["img", "p"]);
        assert_eq!(&src[all[0].start..all[0].open_end], "<img title=\"{{ x\" src=\"a.png\">");
        let names: Vec<String> = attrs(src, &all[0]).into_iter().map(|a| a.name).collect();
        assert_eq!(names, ["title", "src"]);
        // A block wholly in the tag is still skipped whole, a `>` in it too.
        let src = "<a title={{ \"a > b\" }} href=\"/x\">x</a><p>y</p>";
        assert_eq!(tags(src).iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["a", "p"]);
        assert_eq!(&src[..tags(src)[0].open_end], "<a title={{ \"a > b\" }} href=\"/x\">");
    }

    #[test]
    fn annotate_marks_drawn_elements_and_edited_ones() {
        let out = annotate("index.html", PAGE, &json!({}), true, None);
        assert!(out.contains("<h1 data-hc-src=\"index.html#6\" class=\"{{ c }}\">"));
        assert!(out.contains("<a data-hc-src=\"index.html#9\" href"));
        assert!(!out.contains("<body data-hc-src") && out.contains("<body data-hc-body=\"index.html#5\">"));
        assert_eq!(annotate("index.html", PAGE, &json!({}), false, None), PAGE);

        let doc = set_style(&json!({}), "index.html#6", &fingerprint(PAGE, &tags(PAGE)[5]), None, "all", "color", Some("#FFF")).unwrap();
        let live = annotate("index.html", PAGE, &doc, false, None);
        assert!(live.contains(&format!("<h1 data-hc=\"{}\" class", id("index.html#6"))));
        assert_eq!(css(&doc, "/").unwrap(), format!("[data-hc=\"{}\"]{{color:#fff !important}}", id("index.html#6")));
    }

    #[test]
    fn an_edit_follows_its_element_or_applies_to_nothing() {
        let doc = set_style(&json!({}), "index.html#6", &fingerprint(PAGE, &tags(PAGE)[5]), None, "mobile", "font-size", Some("20px")).unwrap();
        let moved = PAGE.replace("<body>", "<body><nav>x</nav>");
        let src = tags(&moved);
        assert_eq!(resolve(&doc, "index.html", &moved, &src).get(&7).map(String::as_str), Some("index.html#6"));
        let gone = PAGE.replace("春季 新品", "冬季");
        assert!(resolve(&doc, "index.html", &gone, &tags(&gone)).is_empty());
        assert!(css(&doc, "/").unwrap().starts_with("@media (max-width: 599.98px){"));
    }

    #[test]
    fn values_are_checked() {
        assert!(check("color", "red;}body{display:none").is_err());
        assert!(check("position", "fixed").is_err());
        assert_eq!(check("font-size", "54px").unwrap(), "54px");
        assert!(check("font-size", "5000px").is_err());
        assert!(check("box-shadow", "0 0 0 red").is_err());
        let doc = set_style(&json!({}), "a.html#1", "p||", None, "all", "color", Some("#123")).unwrap();
        let cleared = set_style(&doc, "a.html#1", "p||", None, "all", "color", None).unwrap();
        assert_eq!(cleared, json!({ "els": {} }));
        assert!(set_style(&doc, "a.html#1", "p||", None, "all", "position", None).is_err());
    }

    #[test]
    fn a_copy_looks_as_its_original_under_ids_of_its_own() {
        let src = "<!doctype html><html><head><title>t</title></head><body><div class=\"k\"><h3>甲</h3></div><p>乙</p></body></html>";
        let fp = |src: &str, n: usize| fingerprint(src, &tags(src)[n - 1]);
        // Published moved: the div, and the heading in it on one page alone.
        let doc = set_style(&json!({}), "a.html#5", &fp(src, 5), None, "all", "translate", Some("40px 10px")).unwrap();
        let doc = set_style(&doc, "a.html#6", &fp(src, 6), Some("/about/"), "all", "color", Some("#ff0000")).unwrap();
        let published = bake(&doc, "a.html", src, true).unwrap();
        let (div, h3) = (id("a.html#5"), id("a.html#6"));
        let mark = |s: &str, n: usize| attrs(s, &tags(s)[n - 1]).into_iter().find(|a| a.name == STYLED).map(|a| a.value).unwrap();
        let n = tags(&published).iter().position(|t| t.name == "div").unwrap() + 1;
        let (copied, from, by) = restructure(&published, n, true).unwrap();
        assert_eq!((from, by), (n + 2, 2));
        // The original keeps its ids; the copy's are its own, and what was written for the original's is written
        // for them too.
        assert_eq!((mark(&copied, n), mark(&copied, n + 1)), (div.clone(), h3.clone()));
        let (div2, h32) = (mark(&copied, from), mark(&copied, from + 1));
        assert!(div2 != div && h32 != h3 && div2 != h32, "{copied}");
        let w = written(&copied).0;
        let at = |page: &str, el: &str| w.get(&(page.to_string(), el.to_string(), "all".to_string())).cloned();
        assert!(at("", &div).is_some() && at("", &div2) == at("", &div));
        assert!(at("/about", &h3).is_some() && at("/about", &h32) == at("/about", &h3));
        assert!(crate::site::check_file("a.html", &copied).is_ok());
        // The copy moved and published: its rule changes, the original's stays.
        let doc = set_style(&json!({}), &format!("a.html#{from}"), &fp(&copied, from), None, "all", "translate", Some("0px 120px")).unwrap();
        let out = bake(&doc, "a.html", &copied, true).unwrap();
        let w = written(&out).0;
        let translate = |el: &str| w[&(String::new(), el.to_string(), "all".to_string())]["translate"].clone();
        assert_eq!((translate(&div), translate(&div2)), (json!("40px 10px"), json!("0px 120px")));
        // A file copied before ids were the copy's own has two elements with one id: copied together, each gets an
        // id of its own and each the look.
        let twice = published.replacen("<h3 data-hc-style", &format!("<h3 data-hc-style=\"{h3}\">甲</h3><h3 data-hc-style"), 1);
        let n = tags(&twice).iter().position(|t| t.name == "div").unwrap() + 1;
        let (copied, from, _) = restructure(&twice, n, true).unwrap();
        let (a, b) = (mark(&copied, from + 1), mark(&copied, from + 2));
        let w = written(&copied).0;
        let at = |el: &str| w.get(&("/about".to_string(), el.to_string(), "all".to_string())).cloned();
        assert!(a != b && a != h3 && b != h3 && at(&a).is_some() && at(&a) == at(&h3) && at(&b) == at(&h3), "{copied}");
        // A copy with nothing written for it is the bytes again.
        let (plain, ..) = restructure(src, 5, true).unwrap();
        assert!(plain.contains("<div class=\"k\"><h3>甲</h3></div><div class=\"k\"><h3>甲</h3></div>"), "{plain}");
    }

    #[test]
    fn elements_are_removed_and_copied_whole() {
        let src = "<div><section><div>a{% if x %}</div>{% endif %}<img src=\"x\"><div>b</div></div></section><p>c</p></div>";
        let (copied, from, by) = restructure(src, 2, true).unwrap();
        assert_eq!(copied, "<div><section><div>a{% if x %}</div>{% endif %}<img src=\"x\"><div>b</div></div></section><section><div>a{% if x %}</div>{% endif %}<img src=\"x\"><div>b</div></div></section><p>c</p></div>");
        assert_eq!((from, by), (2 + 4, 4));
        let (removed, from, by) = restructure(src, 2, false).unwrap();
        assert_eq!(removed, "<div><p>c</p></div>");
        assert_eq!((from, by), (2, -4));
        let (no_img, ..) = restructure(src, 4, false).unwrap();
        assert!(no_img.contains("{% endif %}<div>b</div>"));

        let doc = set_style(&json!({}), "a.html#3", "div||a", None, "all", "color", Some("#000")).unwrap();
        let doc = set_style(&doc, "a.html#7", "p||c", None, "all", "color", Some("#111")).unwrap();
        let doc = set_style(&doc, "b.html#7", "p||c", None, "all", "color", Some("#222")).unwrap();
        let after = shift(&doc, "a.html", 2, -4);
        let keys: Vec<&String> = after["els"].as_object().unwrap().keys().collect();
        assert_eq!(keys, ["a.html#3", "b.html#7"].map(String::from).iter().collect::<Vec<_>>());
        assert_eq!(after["els"]["a.html#3"]["style"]["all"]["color"], "#111");
    }

    #[test]
    fn the_pen_adds_into_the_nearest_container() {
        let src = "<body><section><h2>甲</h2></section><p>乙</p></body>";
        let (out, n) = add(src, 3, "rect", false).unwrap();
        assert!(out.starts_with("<body><section><h2>甲</h2><div style="), "{out}");
        assert_eq!(n, 4);
        assert_eq!(tags(&out)[n - 1].name, "div");
        let (out, n) = add(src, 4, "text", false).unwrap();
        assert!(out.ends_with("<p>乙</p><p style=\"margin:0;width:fit-content\">双击改文字</p></body>"), "{out}");
        assert_eq!(n, 5);
        assert!(add(src, 2, "script", false).is_err());
        // A page that only fills a layout's block: after the clicked element.
        let block = "{% extends 'l.html' %}{% block main %}<h1>甲</h1><p>乙</p>{% endblock %}";
        let (out, n) = add(block, 1, "line", false).unwrap();
        assert!(out.contains("<h1>甲</h1><hr style="), "{out}");
        assert_eq!(n, 2);
    }

    #[test]
    fn edits_can_be_for_one_page_or_one_width() {
        let doc = set_style(&json!({}), "l.html#3", "h1||甲", None, "all", "color", Some("#111")).unwrap();
        let doc = set_style(&doc, "l.html#3", "h1||甲", Some("/about"), "all", "color", Some("#222")).unwrap();
        let doc = set_style(&doc, "l.html#3", "h1||甲", Some("/about"), "mobile", "display", Some("none")).unwrap();
        let about = css(&doc, "/about").unwrap();
        assert!(about.find("#111").unwrap() < about.find("#222").unwrap(), "{about}");
        assert!(!css(&doc, "/").unwrap().contains("#222"));
        assert_eq!(current(&doc, "l.html#3", Some("/about"), "all", "color").as_deref(), Some("#222"));
        assert_eq!(tiers_of(&doc, "l.html#3", "/about"), ["mobile"]);
        assert!(tiers_of(&doc, "l.html#3", "/").is_empty());
        let reset = reset_tier(&doc, "l.html#3", "mobile");
        assert!(tiers_of(&reset, "l.html#3", "/about").is_empty());
        let cleared = set_style(&reset, "l.html#3", "h1||甲", Some("/about"), "all", "color", None).unwrap();
        assert!(cleared["els"]["l.html#3"].get("pages").is_none(), "{cleared}");
        assert!(set_style(&doc, "l.html#3", "h1||甲", Some("about"), "all", "color", Some("#000")).is_err());

        let files = [
            ("layout.html".to_string(), "<body>{% block m %}{% endblock %}</body>".to_string()),
            ("a.html".to_string(), "{% extends 'layout.html' %}".to_string()),
            ("b.html".to_string(), "{% extends \"layout.html\" %}{% include 'part.html' %}".to_string()),
            ("part.html".to_string(), "<p>x</p>".to_string()),
        ];
        assert_eq!(pages_using(&files, "layout.html"), 2);
        assert_eq!(pages_using(&files, "part.html"), 1);
        assert_eq!(pages_using(&files, "a.html"), 1);
    }

    #[test]
    fn a_rewrite_keeps_moves_or_loses_edits() {
        let src = "<body><h1>甲</h1><p>乙</p></body>";
        let doc = set_style(&json!({}), "a.html#2", "h1||甲", None, "all", "color", Some("#111")).unwrap();
        let doc = set_style(&doc, "a.html#3", "p||乙", None, "all", "color", Some("#222")).unwrap();
        let (moved, lost) = remap(&doc, "a.html", src, &src.replace("<body>", "<body><nav>x</nav>"));
        assert!(lost.is_empty());
        assert_eq!(moved["els"]["a.html#3"]["fp"], "h1||甲");
        assert_eq!(moved["els"]["a.html#4"]["fp"], "p||乙");
        let (kept, lost) = remap(&doc, "a.html", src, &src.replace("乙", "丙"));
        assert_eq!(lost, ["a.html#3"]);
        assert!(kept["els"].get("a.html#3").is_none() && kept["els"].get("a.html#2").is_some());
        assert_eq!(edits_of(&doc, "a.html").len(), 2);
    }

    #[test]
    fn images_are_uploads_only() {
        let src = "<div><img class=\"a\" srcset='x 1x, y 2x' src=\"{{ '/uploads/old.png'|thumb(640) }}\" alt=\"封面\"><p>x</p></div>";
        let out = replace_image(src, 2, "/uploads/2026/a-b_c.webp").unwrap();
        assert_eq!(out, "<div><img src=\"/uploads/2026/a-b_c.webp\" class=\"a\" alt=\"封面\"><p>x</p></div>");
        // Another system's uploads are under its name.
        assert!(replace_image(src, 2, "/uploads/~shop/a.png").is_ok());
        // A picture each record brings its own of is not made one picture for all of them.
        let each = src.replace("{{ '/uploads/old.png'|thumb(640) }}", "{{ item.cover }}");
        assert!(replace_image(&each, 2, "/uploads/a.png").is_err());
        assert!(replace_image(src, 3, "/uploads/a.png").is_err());
        assert!(replace_image(src, 2, "https://evil.example/a.png").is_err());
        assert!(replace_image(src, 2, "/uploads/a\" onerror=\"x").is_err());
        assert!(image_element("/uploads/../a.png").is_err());
        let (added, n, _) = add_markup(src, 1, &image_element("/uploads/a.png").unwrap()).unwrap();
        assert!(added.ends_with("<p>x</p><img src=\"/uploads/a.png\" alt=\"\" style=\"width:240px;height:auto\"></div>"));
        assert_eq!(n, 4);
    }

    #[test]
    fn what_the_pen_places_in_a_loop_is_placed_once_after_it() {
        let src = "<section><h2>People</h2>{% for p in people %}<div class=\"card\"><h3>{{ p.name }}</h3>{% for t in p.tags %}<i>{{ t }}</i>{% endfor %}</div>{% else %}<p>none</p>{% endfor %}<p>end</p></section>";
        let after_loop = src.find("{% endfor %}<p>end").unwrap() + "{% endfor %}".len();
        // Into the card (in the loop), into the inner loop, after the h3, in the else: after the outer loop, once.
        for n in [3, 4, 5] {
            let (new, at, moved) = add_markup(src, n, "<hr>").unwrap();
            assert!(moved, "{n}");
            assert_eq!(&new[after_loop..after_loop + 4], "<hr>", "{n}: {new}");
            assert_eq!(tags(&new)[at - 1].name, "hr");
        }
        let (new, _, moved) = add_after(src, 4, "<hr>").unwrap();
        assert!(moved && new[after_loop..].starts_with("<hr><p>end"), "{new}");
        // Outside any loop, a place is kept.
        let (new, _, moved) = add_markup(src, 2, "<hr>").unwrap();
        assert!(!moved && new.contains("<p>end</p><hr></section>"), "{new}");
        assert_eq!(out_of_loops(src, src.find("<h2>").unwrap()), None);
        // A loop in a raw block or a note is no loop; one written with whitespace control is.
        let quoted = "{% raw %}{% for x in y %}{% endraw %}<div><p>a</p></div>{# {% for %} #}";
        assert!(!add_markup(quoted, 1, "<hr>").unwrap().2);
        let trimmed = "{%- for x in y -%}<div><p>a</p></div>{%- endfor -%}<p>b</p>";
        let (new, _, moved) = add_markup(trimmed, 2, "<hr>").unwrap();
        assert!(moved && new.ends_with("{%- endfor -%}<hr><p>b</p>"), "{new}");
    }

    #[test]
    fn positions_and_sizes_are_checked() {
        assert_eq!(check("translate", "12.345px -8px").unwrap(), "12.35px -8px");
        assert!(check("translate", "12px").is_err());
        assert!(check("translate", "1px 9999px").is_err());
        assert!(check("display", "block").is_err());
        let doc = set_style(&json!({}), "a.html#1", "p||", None, "desktop", "z-index", Some("2")).unwrap();
        assert!(css(&doc, "/").unwrap().contains(":where([data-hc=") && css(&doc, "/").unwrap().contains("z-index:2 !important}"));
    }

    #[test]
    fn text_edits_only_touch_plain_text() {
        let (out, from, by) = set_text(PAGE, 6, "夏季<新品>\n第二行").unwrap();
        assert!(out.contains(">夏季&lt;新品&gt;<br>第二行</h1>"));
        assert_eq!((from, by), (7, 1));
        assert!(set_text(PAGE, 7, "x").is_err());
        assert!(set_text(PAGE, 8, "x").is_err());
        assert!(set_text(PAGE, 99, "x").is_err());
        // Template code typed as text stays text.
        let (out, ..) = set_text("<p>a</p>", 1, "{{ x }} {% if %}").unwrap();
        assert_eq!(out, "<p>&#123;&#123; x &#125;&#125; &#123;&#37; if &#37;&#125;</p>");
        // An expression in an attribute holding `>` does not end the tag early.
        let src = "<a href=\"/n\" aria-label=\"{{ \"Next >\" }}\">Go</a>";
        assert_eq!(tags(src)[0].open_end, src.find(">Go").unwrap() + 1);
        assert!(set_text(src, 1, "\" ~ x }}").unwrap().0.contains(">&quot;") || set_text(src, 1, "\" ~ x }}").unwrap().0.contains(">\" ~ x &#125;&#125;</a>"));
        // `</s` is not the end of `<s>`'s sibling `<span>`.
        assert!(set_text("<s>old</span></s>", 1, "x").is_err());
    }

    #[test]
    fn markup_in_attributes_and_raw_text_does_not_confuse_the_scanner() {
        let src = "<section><div class=\"x\"><a title=\"</div>\">a</a></div><p>keep</p></section>";
        let (out, ..) = restructure(src, 2, false).unwrap();
        assert_eq!(out, "<section><p>keep</p></section>");
        let src = "<div><textarea></div></textarea></div><p>k</p>";
        assert_eq!(restructure(src, 1, false).unwrap().0, "<p>k</p>");
        // Image attributes with src-like text in their values.
        let src = "<img alt=\"a src=b\" src=\"x.png\"><img alt=\"the src is here\" src='y.png'>";
        assert_eq!(replace_image(src, 1, "/uploads/n.png").unwrap(), "<img src=\"/uploads/n.png\" alt=\"a src=b\"><img alt=\"the src is here\" src='y.png'>");
        assert!(replace_image(src, 2, "/uploads/n.png").unwrap().ends_with("<img src=\"/uploads/n.png\" alt=\"the src is here\">"));
        // Tag names run to whitespace; one built by the template is never marked.
        let src = "<x-foo_bar>a</x-foo_bar><h{{ level }}>b</h{{ level }}>";
        let out = annotate("a.html", src, &json!({}), true, None);
        assert!(out.starts_with("<x-foo_bar data-hc-src=\"a.html#1\">"), "{out}");
        assert!(out.contains("<h{{ level }}>b"), "{out}");
    }

    #[test]
    fn same_looking_elements_are_told_apart_or_lost() {
        let old = "<body><div class=\"a\"></div><div class=\"b\"></div></body>";
        let doc = set_style(&json!({}), "a.html#3", &fingerprint(old, &tags(old)[2]), None, "all", "display", Some("none")).unwrap();
        // Another block added first: the edit stays on div.b.
        let new = "<body><div class=\"new\"></div><div class=\"a\"></div><div class=\"b\"></div></body>";
        let (moved, lost) = remap(&doc, "a.html", old, new);
        assert!(lost.is_empty() && moved["els"].get("a.html#4").is_some(), "{moved}");
        // Two identical blocks where there was one: ambiguous, so lost rather than guessed.
        let twin = "<body><div class=\"a\"></div><div class=\"b\"></div><div class=\"b\"></div><div class=\"b\"></div></body>";
        let old2 = "<body><div class=\"a\"></div><div class=\"b\"></div><div class=\"b\"></div></body>";
        let doc2 = set_style(&json!({}), "a.html#3", &fingerprint(old2, &tags(old2)[2]), None, "all", "color", Some("#000")).unwrap();
        assert_eq!(remap(&doc2, "a.html", old2, twin).1, ["a.html#3"]);
        assert!(parse_src("a.html#03").is_none() && parse_src("a.html#+3").is_none());
        let page = set_style(&json!({}), "a.html#3", "p||", Some("/about/"), "all", "color", Some("#000")).unwrap();
        assert!(css(&page, "/about").unwrap().contains("#000"));
        assert!(css(&set_style(&json!({}), "a.html#1", "p||", None, "all", "z-index", Some("2")).unwrap(), "/").unwrap().starts_with(":where("));
    }
}

#[cfg(test)]
mod pieces_tests {
    use super::*;

    #[test]
    fn the_words_between_the_tags_change_and_the_tags_stay() {
        let src = "<p class=\"lead\">我们是 <strong>星河</strong>，做打击乐 <a href=\"/about\">二十年</a>了</p>";
        let n = tags(src).iter().position(|t| t.name == "p").unwrap() + 1;
        let pieces: Vec<String> = ["我们是 ", "星河乐器", "，专做打击乐 ", "三十年", "了"].iter().map(|s| s.to_string()).collect();
        assert_eq!(set_pieces(src, n, &pieces).unwrap(), "<p class=\"lead\">我们是 <strong>星河乐器</strong>，专做打击乐 <a href=\"/about\">三十年</a>了</p>");
        // What a person types is text, never markup; a piece too many or too few is refused.
        let sly: Vec<String> = ["<b>x</b> ", "星河", "，", "二十年", "{{ x }}"].iter().map(|s| s.to_string()).collect();
        assert_eq!(set_pieces(src, n, &sly).unwrap(), "<p class=\"lead\">&lt;b&gt;x&lt;/b&gt; <strong>星河</strong>，<a href=\"/about\">二十年</a>&#123;&#123; x &#125;&#125;</p>");
        assert!(set_pieces(src, n, &pieces[..4]).is_err());
        // Template code inside is the chat's to change.
        let data = "<p>你好 <strong>{{ member.name }}</strong></p>";
        assert!(set_pieces(data, 1, &["你好 ".into(), "x".into()]).is_err());
        // An entity the browser shows as a character is kept as written when that piece did not change.
        let amp = "<p>A &amp; B <em>c</em></p>";
        assert_eq!(set_pieces(amp, 1, &["A & B ".into(), "d".into()]).unwrap(), "<p>A &amp; B <em>d</em></p>");
    }
}

#[cfg(test)]
mod written_tests {
    use super::*;

    #[test]
    fn a_new_page_takes_the_frame_of_a_page_that_stands_alone() {
        let home = "<!doctype html><html><head><title>首页 · 星河</title><link rel=\"stylesheet\" href=\"site.css\"></head><body><header><nav><a href=\"/\">首页</a></nav></header><div class=\"hero\">大图</div><section>{% for n in collection('news') %}{{ n.title }}{% endfor %}</section><footer>版权</footer><script src=\"app.js\"></script></body></html>";
        let page = page_like(Some(home), "关于", "写点什么");
        assert!(page.contains("<title>关于</title><link rel=\"stylesheet\" href=\"site.css\">"), "{page}");
        assert!(page.contains("<header><nav><a href=\"/\">首页</a></nav></header><main>\n<section>\n<h1>关于</h1>\n<p>写点什么</p>\n</section>\n</main><footer>版权</footer><script src=\"app.js\"></script>"), "{page}");
        assert!(!page.contains("大图") && !page.contains("collection"), "{page}");
        // A page with a `<main>` keeps all but what is in it; one wrapped whole in a block is gone into.
        let main = "<html><head><title>t</title></head><body><header>头</header><main><p>旧</p></main><footer>脚</footer></body></html>";
        assert!(page_like(Some(main), "新", "").contains("<header>头</header><main>\n<section>\n<h1>新</h1>\n<p></p>\n</section>\n</main><footer>脚</footer>"));
        let app = "<html><body><div id=\"app\"><header>头</header><p>旧</p><footer>脚</footer></div></body></html>";
        let out = page_like(Some(app), "新", "");
        assert!(out.contains("<div id=\"app\"><header>头</header><main>") && out.contains("</main><footer>脚</footer></div>") && !out.contains("旧"), "{out}");
        // Nothing to go by: a plain page.
        assert!(page_like(Some("<p>只有一段</p>"), "新", "").starts_with("<!doctype html>"));
    }

    #[test]
    fn edits_are_written_into_the_file_and_taken_out_again() {
        let src = "<!doctype html><html><head><title>t</title></head><body><h1 class=\"a\">甲</h1><p>乙</p></body></html>";
        let fp = |src: &str, n: usize| fingerprint(src, &tags(src)[n - 1]);
        let doc = set_style(&json!({}), "a.html#5", &fp(src, 5), None, "all", "color", Some("#ff0000")).unwrap();
        let doc = set_style(&doc, "a.html#5", &fp(src, 5), None, "mobile", "font-size", Some("20px")).unwrap();
        let doc = set_style(&doc, "a.html#6", &fp(src, 6), Some("/about/"), "all", "z-index", Some("2")).unwrap();
        let out = bake(&doc, "a.html", src, true).unwrap();
        let (h1, p) = (id("a.html#5"), id("a.html#6"));
        assert!(out.contains(&format!("<h1 data-hc-style=\"{h1}\" class=\"a\">甲</h1><p data-hc-style=\"{p}\">乙</p>")), "{out}");
        let sheet = format!(
            "<!-- hc:edits --><style data-hc-edits>\n[data-hc-style=\"{h1}\"]{{color:#ff0000 !important}}\n@media (max-width: 599.98px){{[data-hc-style=\"{h1}\"]{{font-size:20px !important}}}}\n</style>\
             {{% if request.path == \"/about\" or request.path == \"/about/\" %}}<style data-hc-edits=\"/about\">\n:where([data-hc-style=\"{p}\"]){{position:relative}}[data-hc-style=\"{p}\"]{{z-index:2 !important}}\n</style>{{% endif %}}<!-- /hc:edits --></head>"
        );
        assert!(out.contains(&sheet), "{out}");
        // What earlier versions wrote (at no weight, `:where`) is read as the same edits.
        let legacy = out.replace(&sheet, &format!(
            "<!-- hc:edits --><style data-hc-edits>\n:where([data-hc-style=\"{h1}\"]){{color:#ff0000 !important}}\n@media (max-width: 599.98px){{:where([data-hc-style=\"{h1}\"]){{font-size:20px !important}}}}\n</style>\
             {{% if request.path == \"/about\" or request.path == \"/about/\" %}}<style data-hc-edits=\"/about\">\n:where([data-hc-style=\"{p}\"]){{z-index:2 !important;position:relative}}\n</style>{{% endif %}}<!-- /hc:edits --></head>"
        ));
        assert!(legacy != out && written(&legacy).0 == written(&out).0);
        assert!(crate::site::check_file("a.html", &out).is_ok());
        // A file that is no template (a page wrapped as it came) is its one page: no template code goes in, so an
        // edit for one address alone is not written.
        let plain = bake(&doc, "a.html", src, false).unwrap();
        assert!(plain.contains(&format!("[data-hc-style=\"{h1}\"]{{color:#ff0000 !important}}")) && !plain.contains("{%") && !plain.contains("z-index"), "{plain}");
        // An edit is not on any element of the file: nothing to write.
        assert!(bake(&doc, "b.html", src, true).is_none());

        // Edited again after that publish: the same element, the same rules, the newer value.
        let n = tags(&out).iter().position(|t| t.name == "h1").unwrap() + 1;
        let again = set_style(&json!({}), &format!("a.html#{n}"), &fp(&out, n), None, "all", "color", Some("#00ff00")).unwrap();
        let out = bake(&again, "a.html", &out, true).unwrap();
        assert!(out.contains(&format!("[data-hc-style=\"{h1}\"]{{color:#00ff00 !important}}")) && !out.contains("#ff0000"), "{out}");
        assert_eq!(out.matches("data-hc-style=\"").count(), 2 + 4, "two elements, three rules, one with the position its stacking needs");
        let tag = tags(&out)[n - 1].clone();
        assert_eq!(written_tiers(&out, &tag, None, "/"), ["mobile"]);

        // Taken out: one property, a whole width, the rest; with nothing left, nothing of it is in the file.
        // Each time on the element as the new source has it: what is written sits before it.
        let h1_of = |src: &str| tags(src).into_iter().find(|t| t.name == "h1").unwrap();
        let (out, was) = unbake(&out, &tag, None, None, "all", "color").unwrap();
        assert_eq!(was, "#00ff00");
        assert!(unbake(&out, &h1_of(&out), None, None, "all", "color").is_none());
        let out = unbake_tier(&out, &h1_of(&out), None, "mobile").unwrap();
        assert!(written_tiers(&out, &h1_of(&out), None, "/").is_empty() && out.contains("hc:edits"), "{out}");
        let p_tag = tags(&out).into_iter().find(|t| t.name == "p").unwrap();
        let (out, _) = unbake(&out, &p_tag, None, Some("/about"), "all", "z-index").unwrap();
        assert!(!out.contains("hc:edits") && out.contains("</title></head>"), "{out}");
    }

    #[test]
    fn a_template_that_extends_takes_them_in_its_content_block() {
        let src = "{% extends 'l.html' %}{% block title %}T{% endblock %}{% block main %}<p>甲</p>{% endblock %}";
        let doc = set_style(&json!({}), "a.html#1", &fingerprint(src, &tags(src)[0]), None, "all", "color", Some("#111")).unwrap();
        let out = bake(&doc, "a.html", src, true).unwrap();
        assert!(out.contains("{% block title %}T{% endblock %}{% block main %}<!-- hc:edits --><style data-hc-edits>"), "{out}");
        assert!(crate::site::check_file("a.html", &out).is_ok());
        assert_eq!(edited_files(&doc), ["a.html"]);
        assert!(without_file(&doc, "a.html")["els"].as_object().unwrap().is_empty());
        // In the finished page they stand in the body: the preview's sheet of edits made since goes after them.
        let page = "<html><head><title>T</title></head><body><!-- hc:edits --><style data-hc-edits></style><!-- /hc:edits --><p>甲</p></body></html>";
        assert_eq!(&page[sheet_at(page)..], "<p>甲</p></body></html>");
        let plain = "<html><head></head><body></body></html>";
        assert_eq!(&plain[sheet_at(plain)..], "</head><body></body></html>");
    }
}

#[cfg(test)]
mod drawn_tests {
    use super::*;

    #[test]
    fn a_page_wrapped_as_it_came_is_template_text_only_where_a_template_pulls_it_in() {
        let files = |list: &[(&str, &str)]| list.iter().map(|(p, s)| (p.to_string(), s.to_string())).collect::<Vec<_>>();
        let site = files(&[
            ("index.html", "<body>{% include 'shop/part.html' %}</body>"),
            ("shop/index.html", "<body>{% include 'shop/note.html' %} {{ as text }}</body>"),
            ("shop/part.html", "<p>{% include 'shop/deeper.html' %}</p>"),
            ("shop/deeper.html", "<b>x</b>"),
            ("shop/note.html", "<i>y</i>"),
        ]);
        let wrapped = |p: &str| p.starts_with("shop/");
        let t = templated(&site, &|p| !wrapped(p));
        // Pulled in by the site's own template: read as one there, with what it pulls in in turn.
        assert!(t.contains("index.html") && t.contains("shop/part.html") && t.contains("shop/deeper.html"), "{t:?}");
        // A page that came in, and what only it names: never read as templates.
        assert!(!t.contains("shop/index.html") && !t.contains("shop/note.html"), "{t:?}");
        assert_eq!(templated(&site, &|_| true).len(), 5);
    }

    #[test]
    fn a_drawn_element_is_named_by_one_spelling_of_a_few_tokens() {
        for ok in [
            "td",
            "> div > span",
            "aside.side > nav > a.nav-item",
            "table.orders tr:nth-of-type(3) > td:nth-of-type(2)",
            "button#save.btn.btn-primary",
            "div[data-view=\"orders\"] > span[aria-label=\"关 \\\"闭\\\\\"]",
            "x-card._a.-b",
            "a[data-on]",
        ] {
            assert!(check_sub(ok).is_ok(), "{ok}");
            assert!(parse_src(&format!("index.html#3 {ok}")) == Some(("index.html", 3)), "{ok}");
        }
        for bad in [
            "",
            " td",
            "td ",
            "td  span",
            "td>span",
            "td >span",
            "> > td",
            "TD",
            "*",
            "td,body",
            "td{color:red}",
            "td}body{display:none",
            "td;color:red",
            "td:hover",
            "td::before",
            "td:nth-of-type(0)",
            "td:nth-of-type(01)",
            "td:nth-of-type(2n)",
            "td.2col",
            "td.a\\:b",
            "td#",
            "td[onclick]",
            "td[style=\"x\"]",
            "td[data-x='a']",
            "td[data-x=\"a\"b\"]",
            "td[data-x=\"a\\b\"]",
            "td[data-x=\"</style><script>\"]",
            "td[data-x=\"{{ 7*7 }}\"]",
            "td[data-x=\"a\nb\"]",
            "td[data-x=\"a\"",
            "td:nth-of-type(2)x",
            "td\u{a0}span",
        ] {
            assert!(check_sub(bad).is_err(), "{bad:?}");
            assert!(parse_src(&format!("index.html#3 {bad}")).is_none() || bad.is_empty(), "{bad:?}");
        }
        assert!(check_sub(&vec!["div"; SUB_STEPS + 1].join(" > ")).is_err());
        assert!(check_sub(&vec!["div"; SUB_STEPS].join(" > ")).is_ok());
        assert!(check_sub(&format!("div.{}", "a".repeat(SUB_LEN))).is_err());
        assert_eq!(sub_tag("aside.side > nav > a.nav-item:nth-of-type(2)"), "a");
        assert_eq!(sub_tag("td"), "td");
    }

    const APP: &str = "<!doctype html><html><head><title>t</title></head><body><header><h1>后台</h1></header><div id=\"app\"></div><script src=\"/app.js\"></script></body></html>";

    #[test]
    fn edits_of_drawn_elements_mark_their_anchor_and_reach_its_sheet() {
        let fp = fingerprint(APP, &tags(APP)[6]);
        assert!(fp.starts_with("div|id=app"), "{fp}");
        let doc = set_style(&json!({}), "index.html#7 table.orders td", &fp, None, "all", "color", Some("#123456")).unwrap();
        let doc = set_style(&doc, "index.html#7 table.orders tr:nth-of-type(2) > td:nth-of-type(1)", &fp, None, "mobile", "display", Some("none")).unwrap();
        let id = id("index.html#7");
        // Only drawn edits: the anchor carries the id, in the preview and live.
        let live = annotate("index.html", APP, &doc, false, None);
        assert!(live.contains(&format!("<div data-hc=\"{id}\" id=\"app\">")), "{live}");
        let preview = annotate("index.html", APP, &doc, true, Some((4, &json!({}))));
        assert!(preview.contains(&format!("<div data-hc-src=\"index.html#7\" data-hc=\"{id}\" data-hc-change=\"4\" id=\"app\">")), "{preview}");
        assert!(preview.contains("<body data-hc-body=\"index.html#4\">"), "{preview}");
        // Unchanged since the live one: not marked.
        assert!(!annotate("index.html", APP, &doc, true, Some((4, &doc))).contains("data-hc-change"));
        let sheet = css(&doc, "/").unwrap();
        assert!(sheet.contains(&format!("[data-hc=\"{id}\"] table.orders td{{color:#123456 !important}}")), "{sheet}");
        assert!(sheet.contains(&format!("@media (max-width: 599.98px){{[data-hc=\"{id}\"] table.orders tr:nth-of-type(2) > td:nth-of-type(1){{display:none !important}}}}")), "{sheet}");
        // A key that was not made here never reaches a sheet.
        let mut sly = doc.clone();
        sly["els"]["index.html#7 td}body{display:none"] = json!({ "fp": fp, "style": { "all": { "color": "#000" } } });
        assert!(!css(&sly, "/").unwrap().contains("body{"));
        assert_eq!(edits_of(&doc, "index.html")[0]["drawn_by_script"], "table.orders td");
        assert_eq!(edited_files(&doc), ["index.html"]);
        assert!(without_file(&doc, "index.html")["els"].as_object().unwrap().is_empty());
    }

    #[test]
    fn edits_of_drawn_elements_follow_their_anchor() {
        let fp = fingerprint(APP, &tags(APP)[6]);
        let doc = set_style(&json!({}), "index.html#7 td", &fp, None, "all", "color", Some("#111")).unwrap();
        let doc = set_style(&doc, "index.html#7", &fp, None, "all", "padding", Some("8px")).unwrap();
        // Something went in above the anchor: its edits and its drawn ones move with it.
        let moved = APP.replace("<header>", "<nav>x</nav><header>");
        let (after, lost) = remap(&doc, "index.html", APP, &moved);
        assert!(lost.is_empty());
        assert!(after["els"].get("index.html#8 td").is_some() && after["els"].get("index.html#8").is_some(), "{after}");
        assert_eq!(resolve(&after, "index.html", &moved, &tags(&moved)).get(&8).map(String::as_str), Some("index.html#8"));
        let shifted = shift(&doc, "index.html", 5, 2);
        assert!(shifted["els"].get("index.html#9 td").is_some(), "{shifted}");
        let dropped = shift(&doc, "index.html", 7, -1);
        assert!(dropped["els"].as_object().unwrap().is_empty(), "{dropped}");
        let traded = trade(&doc, "index.html", 5, 2, 1);
        assert!(traded["els"].get("index.html#5 td").is_some(), "{traded}");
        let copied = copy_edits(&doc, "index.html", 7, 8, 1, &APP.replace("</div>", "</div><div id=\"app\"></div>"));
        assert!(copied["els"].get("index.html#8 td").is_some(), "{copied}");
        // The anchor is gone: so are they.
        let (_, lost) = remap(&doc, "index.html", APP, &APP.replace("<div id=\"app\"></div>", ""));
        assert_eq!(lost.len(), 2);
    }

    #[test]
    fn drawn_edits_are_written_into_the_anchors_file_after_its_own() {
        let fp = fingerprint(APP, &tags(APP)[6]);
        let doc = set_style(&json!({}), "index.html#7 table.orders td:nth-of-type(2)", &fp, None, "all", "color", Some("#222222")).unwrap();
        let doc = set_style(&doc, "index.html#7 table.orders td", &fp, None, "all", "color", Some("#111111")).unwrap();
        let out = bake(&doc, "index.html", APP, true).unwrap();
        let (id, body_id) = (id("index.html#7"), id("index.html#4"));
        assert!(out.contains(&format!("<div data-hc-style=\"{id}\" id=\"app\">")), "{out}");
        // One alone comes after every one of its kind.
        let kind = out.find(&format!("[data-hc-style=\"{id}\"] table.orders td{{color:#111111 !important}}")).expect(&out);
        let one = out.find(&format!("[data-hc-style=\"{id}\"] table.orders td:nth-of-type(2){{color:#222222 !important}}")).expect(&out);
        assert!(kind < one, "{out}");
        assert!(crate::site::check_file("index.html", &out).is_ok());
        // Read back as it was written, and taken out again.
        let div = tags(&out).into_iter().find(|t| t.name == "div").unwrap();
        let (out2, was) = unbake(&out, &div, Some("table.orders td"), None, "all", "color").unwrap();
        assert_eq!(was, "#111111");
        assert!(out2.contains("td:nth-of-type(2){color:#222222") && !out2.contains("#111111"), "{out2}");
        let div = tags(&out2).into_iter().find(|t| t.name == "div").unwrap();
        assert!(written_tiers(&out2, &div, Some("table.orders td:nth-of-type(2)"), "/").is_empty());
        // An app drawn straight into the body: the body is its anchor.
        let body = fingerprint(APP, &tags(APP)[3]);
        let doc = set_style(&json!({}), "index.html#4 > main.app", &body, None, "all", "gap", Some("12px")).unwrap();
        let out = bake(&doc, "index.html", APP, true).unwrap();
        assert!(out.contains(&format!("<body data-hc-style=\"{body_id}\">")) && out.contains("] > main.app{gap:12px"), "{out}");
    }

    #[test]
    fn a_page_is_made_of_its_templates_and_the_scripts_they_load() {
        let file = |p: &str, s: &str| (p.to_string(), s.to_string());
        let files = vec![
            file("blog/page.html", "{% extends \"layout.html\" %}{% block main %}<div id=\"app\"></div><script type=\"module\" src=\"app.js?v=2\"></script>{% endblock %}"),
            file("layout.html", "<html><head><link rel=\"modulepreload\" href=\"/assets/chunk-a1.js\"><link rel=\"stylesheet\" href=\"/x.css\"></head><body>{% block main %}{% endblock %}<script src=\"/js/base.js\"></script><script src=\"{{ asset('/js/theme.js') }}\"></script><script src=\"https://cdn.test/x.js\"></script></body></html>"),
            file("blog/app.js", "import { t } from '../js/lib/words.js';\nfetch('/api/x');\nconst Orders = () => import(\"./Orders.js\");"),
            file("js/lib/words.js", "export const t = '词';"),
            file("js/base.js", ""),
            file("js/theme.js", ""),
            file("blog/Orders.js", ""),
            file("assets/chunk-a1.js", ""),
            file("other.html", "<script src=\"/other.js\"></script>"),
            file("other.js", ""),
            file("_fn/a.js", ""),
        ];
        let got: Vec<String> = page_files(files, "blog/page.html", "").into_iter().map(|(p, _)| p).collect();
        assert_eq!(got, ["blog/page.html", "layout.html", "blog/app.js", "js/lib/words.js", "js/base.js", "js/theme.js", "blog/Orders.js", "assets/chunk-a1.js"]);
    }

    #[test]
    fn a_text_is_found_where_it_is_written_once() {
        let files = vec![
            ("index.html".to_string(), "<html><body><h1>后台</h1><div id=\"app\"></div><script>const t = '库存';</script></body></html>".to_string()),
            ("app.js".to_string(), "// 订单 in a comment\nconst rows = `<tr><th>订单号</th><th>状态</th></tr>${list.map((r) => `<td>${r.no}</td>`).join('')}`;\nbtn.textContent = \"新建订单\";\nconst re = /'/; const s = 'it\\'s';\nif (r.status === '已付') {}\nif ('已归档' == r.status) {}\nconst labels = { '待办': '完成' };\n".to_string()),
            ("_fn/pay.js".to_string(), "export default () => ({ status: '已付', note: '退款' });".to_string()),
            ("i18n.json".to_string(), "{\"save\": \"保存\", \"again\": \"状态\"}".to_string()),
        ];
        let at = |text: &str| find_text(&files, text);
        let (i, a, b, spot) = at("订单号").unwrap();
        assert_eq!((files[i].0.as_str(), &files[i].1[a..b], spot), ("app.js", "订单号", Spot::Quoted(b'`')));
        let (i, a, b, spot) = at("新建订单").unwrap();
        let new = put_text(&files[i].1, a, b, spot, "新建一张\"单\"", false).unwrap();
        assert!(new.contains("btn.textContent = \"新建一张\\\"单\\\"\";"), "{new}");
        assert!(put_text(&files[i].1, a, b, spot, "<b>x</b>", false).is_err());
        assert!(put_text(&files[i].1, a, b, spot, "  ", false).is_err());
        let (i, a, b, spot) = at("库存").unwrap();
        assert_eq!((i, spot), (0, Spot::Quoted(b'\'')));
        // A script of a template: its strings are the template's text too.
        assert!(put_text(&files[0].1, a, b, spot, "{{ 7*7 }}", true).is_err() && put_text(&files[0].1, a, b, spot, "{%", true).is_err());
        assert!(put_text(&files[0].1, a, b, spot, "存货", true).is_ok());
        let (i, a2, b2, spot2) = at("后台").unwrap();
        assert_eq!((i, spot2), (0, Spot::Markup));
        assert_eq!(put_text(&files[0].1, a2, b2, spot2, "{{ x }} & 1", true).unwrap(), files[0].1.replace("后台", "&#123;&#123; x &#125;&#125; &amp; 1"));
        // In a template literal, `${` stays text.
        let (i, a, b, spot) = at("订单号").unwrap();
        assert!(put_text(&files[i].1, a, b, spot, "单号 ${x}", false).unwrap().contains("<th>单号 \\${x}</th>"));
        // A status value the server's program uses too, and one only the server writes.
        assert_eq!(at("已付"), Err(NotFound::Many(2)));
        assert_eq!(at("退款"), Err(NotFound::Server("_fn/pay.js".into())));
        assert_eq!(at("状态"), Err(NotFound::Many(2)));
        // In a comment, built by the script, or data: nowhere.
        assert_eq!(at("订单 in a comment"), Err(NotFound::Nowhere));
        assert_eq!(at("张三"), Err(NotFound::Nowhere));
        assert!(at("保存").is_ok());
        // A string with an escaped quote is found as the page shows it, and written back escaped.
        let (i, a, b, spot) = at("it's").unwrap();
        assert_eq!(put_text(&files[i].1, a, b, spot, "it's 'ok'", false).unwrap(), files[i].1.replace("'it\\'s'", "'it\\'s \\'ok\\''"));
        // Values of the code: compared, a key, an address, a file, a selector, a type. Words without spaces are words.
        assert_eq!(at("已归档"), Err(NotFound::Code));
        assert_eq!(at("待办"), Err(NotFound::Code));
        assert!(at("完成").is_ok());
        for code in ["/api/orders", "https://x.test", "./a.js", "logo.png", ".row", "li[data-x]", "application/json", "mailto:a@b.test"] {
            assert_eq!(at(code), Err(NotFound::Code), "{code}");
        }
        for words in ["已付款", "Wi-Fi", "24/7", "Save", "iPhone"] {
            assert!(!plainly_code(words), "{words}");
        }
    }

    /// Words that look a little like code are words; addresses, hosts, a method, a language tag and a query are
    /// code. A string is read as the page gets it (`\'`, `\"`, `\uXXXX`), and one the script looks for or up, or
    /// hands to the page as a name, is code.
    #[test]
    fn words_are_told_from_the_values_of_the_code() {
        for words in ["/mo", "Tel: 010-1234", "Data: 2024 Q3", "Node.js", "Booking.com", "#trending", ".NET", "[beta]", "snake_case", "See https://x.com for more", "localhost"] {
            assert!(!plainly_code(words), "{words}");
        }
        for code in ["POST", "zh-CN", "use strict", "SELECT id FROM posts WHERE public = 1", "api.shop.com:8443", "localhost:3000", "localhost/api", "192.168.1.5", "shop.example", "api.internal", "www.shop.online"] {
            assert!(plainly_code(code), "{code}");
        }
        let js = r#"a.textContent = 'Don\'t have an account?';
b.textContent = "\u5df2\u53d1\u8d27";
c.textContent = "Say \"hi\"";
d.textContent = '\u{1F600} 好';
if (counts["待付"]) x();
if (map.get("已退")) x();
if (s.startsWith("已签")) x();
if (s.endsWith("已收")) x();
t = s.replace("已关", "");
if ("已存" in table) x();
el.addEventListener("单击", f);
el.classList.toggle("已选");
localStorage.getItem("主题");
el.style.display = "隐藏";
errors.add("请填写姓名");
const i = list.lastIndexOf("末项");
"#;
        let files = vec![("app.js".to_string(), js.to_string())];
        let at = |text: &str| find_text(&files, text);
        for words in ["Don't have an account?", "已发货", "Say \"hi\"", "😀 好", "请填写姓名"] {
            let (_, a, b, spot) = at(words).unwrap_or_else(|e| panic!("{words}: {e:?}"));
            let new = put_text(js, a, b, spot, "改了 \"它\" 'x'", false).unwrap();
            let q = if let Spot::Quoted(q) = spot { q as char } else { panic!() };
            assert!(new.contains(&format!("{q}改了 {}它{} {}x{}{q}", if q == '"' { "\\\"" } else { "\"" }, if q == '"' { "\\\"" } else { "\"" }, if q == '\'' { "\\'" } else { "'" }, if q == '\'' { "\\'" } else { "'" })), "{words}: {new}");
        }
        for code in ["待付", "已退", "已签", "已收", "已关", "已存", "单击", "已选", "主题", "隐藏", "末项"] {
            assert_eq!(at(code), Err(NotFound::Code), "{code}");
        }
    }

    /// A picture or document of tags a template includes (`icon.svg`) is read as markup: its text, not its attributes.
    #[test]
    fn an_included_picture_is_read_as_markup() {
        let files = vec![
            ("index.html".to_string(), "<html><body>{% include \"icon.svg\" %}</body></html>".to_string()),
            ("icon.svg".to_string(), "<svg aria-label=\"购物车\" fill=\"none\"><text>已付</text></svg>".to_string()),
        ];
        let pf = page_files(files, "index.html", "");
        assert_eq!(find_text(&pf, "购物车"), Err(NotFound::Nowhere));
        assert_eq!(find_text(&pf, "none"), Err(NotFound::Nowhere));
        let (i, a, b, spot) = find_text(&pf, "已付").unwrap();
        assert_eq!((pf[i].0.as_str(), spot), ("icon.svg", Spot::Markup));
        assert_eq!(put_text(&pf[i].1, a, b, spot, "12\" x' <y>", true).unwrap(), "<svg aria-label=\"购物车\" fill=\"none\"><text>12\" x' &lt;y&gt;</text></svg>");
    }

    /// The scripts a page loads as builds write them: after a comment, a worker, a file beside the script, and a
    /// `<base href>` in the page's layout.
    #[test]
    fn a_page_s_files_are_followed_as_builds_write_them() {
        let file = |p: &str, s: &str| (p.to_string(), s.to_string());
        let files = vec![
            file("index.html", "<!doctype html><html><head><script type=\"module\" src=\"/assets/app.js\"></script></head></html>"),
            file("assets/app.js", "new Worker('/w.js'); new SharedWorker(\"./shared.js\"); import(/* webpackChunkName: \"c\" */ './commented.js'); import(\n  // lazily\n  './lined.js'); const u = new URL('./url.js', import.meta.url); const p = './var.js'; import(p); new URLSearchParams('./no.js'); reimport('./no.js');"),
            file("w.js", ""), file("assets/shared.js", ""), file("assets/commented.js", ""), file("assets/lined.js", ""), file("assets/url.js", ""), file("assets/var.js", ""), file("assets/no.js", ""), file("shared.js", ""),
        ];
        let mut got: Vec<String> = page_files(files, "index.html", "").into_iter().map(|(p, _)| p).collect();
        got.sort();
        assert_eq!(got, ["assets/app.js", "assets/commented.js", "assets/lined.js", "assets/shared.js", "assets/url.js", "index.html", "w.js"]);
        // `<base href>` in the layout moves the page's relative addresses; one off the site takes them off it.
        let files = |base: &str| vec![
            file("layout.html", &format!("<!doctype html><html><head>{base}{{% block head %}}{{% endblock %}}</head></html>")),
            file("index.html", "{% extends \"layout.html\" %}{% block head %}<script src=\"assets/app.js\"></script>{% endblock %}"),
            file("assets/app.js", ""), file("static/assets/app.js", ""),
        ];
        let names = |base: &str| page_files(files(base), "index.html", "").into_iter().map(|(p, _)| p).filter(|p| p.ends_with(".js")).collect::<Vec<_>>();
        assert_eq!(names(""), ["assets/app.js"]);
        assert_eq!(names("<base href=\"/static/\">"), ["static/assets/app.js"]);
        assert!(names("<base href=\"https://cdn.test/\">").is_empty());
    }

    /// Openers that never close, or close once at the very end, and raw elements again and again: every reader of a
    /// file reads each byte a bounded number of times. Each reader is timed against itself, on 256 KB and on eight
    /// times that: reading each byte a bounded number of times takes about eight times as long, going back to the
    /// end for each opener sixty-four times. A slow machine moves both figures; a busy one can move one and not the
    /// other, so a pair that is out is timed again.
    #[test]
    fn hostile_shapes_are_read_in_time_that_grows_with_their_length() {
        type Make = fn(usize) -> String;
        let shapes: [(&str, Make); 12] = [
            ("{# again", |n| "{# ".repeat(n)),
            ("{{ again, one }} at the end", |n| "{{ ".repeat(n) + "}}"),
            ("{% again, one %} at the end", |n| "{% ".repeat(n) + "%}"),
            ("{%raw again", |n| "{%raw ".repeat(n)),
            ("{% raw %} again, one endraw", |n| "{% raw %}".repeat(n) + "endraw"),
            ("a tag of {{", |n| "<a ".to_string() + &"{{ ".repeat(n)),
            ("a tag of {{, one }}", |n| "<a ".to_string() + &"{{ ".repeat(n) + "}}>"),
            ("a quoted value of {{", |n| "<a title=\"".to_string() + &"{{ ".repeat(n) + "\">"),
            ("<title></title> again", |n| "<title></TITLE>".repeat(n)),
            ("<title> with </ again", |n| "<title>".to_string() + &"</a ".repeat(n)),
            ("tags of {{ again", |n| "<a {{>".repeat(n)),
            ("<!-- again", |n| "<!--".repeat(n)),
        ];
        use std::time::{Duration, Instant};
        const SIZES: [usize; 2] = [256 << 10, 2 << 20];
        const READERS: [&str; 6] = ["tags", "mark_hidden", "texts", "shows", "attrs", "element_range"];
        for (what, make) in shapes {
            let srcs = SIZES.map(|bytes| make(bytes / make(1).len()));
            let firsts = [tags(&srcs[0]).into_iter().next(), tags(&srcs[1]).into_iter().next()];
            // The best of three: a machine busy with other builds slows one run, not what the reader does.
            let took = |reader: usize, size: usize| {
                let (src, first) = (&srcs[size], firsts[size].as_ref());
                let once = || {
                    let t = Instant::now();
                    match reader {
                        0 => drop(std::hint::black_box(tags(src))),
                        1 => drop(std::hint::black_box(mark_hidden(src))),
                        2 => drop(std::hint::black_box(texts("index.html", src))),
                        3 => drop(std::hint::black_box(shows(src, "x"))),
                        4 => drop(std::hint::black_box(first.map(|t| attrs(src, t)))),
                        _ => drop(std::hint::black_box(first.map(|t| element_range(src, t)))),
                    }
                    t.elapsed()
                };
                (0..3).map(|_| once()).min().unwrap_or_default()
            };
            for (reader, name) in READERS.into_iter().enumerate() {
                // The two sizes are timed one after the other, and again while they are out, keeping the best of
                // each: other work on the machine only ever adds time, so the best figures come to what the reader
                // itself takes. One that goes back over what it read stays out however often it is asked.
                let (mut short, mut long) = (Duration::MAX, Duration::MAX);
                let within = (0..5).any(|_| {
                    (short, long) = (short.min(took(reader, 0)), long.min(took(reader, 1)));
                    // Whatever the machine, the old readers took minutes on the first of these.
                    assert!(long.as_secs() < 30, "{name} on {what}: {} KB in {long:?}", SIZES[1] >> 10);
                    // Four times what eight times the bytes should take; a first run too short to compare counts as 25 ms.
                    long < short.max(Duration::from_millis(25)) * 32
                });
                assert!(within, "{name} on {what}: 256 KB in {short:?}, {} KB in {long:?}, the best of five looks", SIZES[1] >> 10);
            }
        }
    }
}
