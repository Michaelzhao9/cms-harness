//! Recognizing a site that came in as it was (`wrap`), by plain code: its families of pages that share one
//! skeleton, the parts that differ between the members of a family as fields, its pictures and its forms. So the
//! back office can show a handed-over site's content with no schema written by a person.
//!
//! What is found is kept as rules in the drafted site file `_server/lens.json` (`LENS`): each family's signature
//! (the element paths of its skeleton, hashed) and the place of each field in a page (a path of elements, each with
//! its number among the siblings of its own kind). Never a position in a file: where a field lies in a page is
//! worked out from the page when it is needed (`fields_in`), so an edit to a page never leaves the lens pointing at
//! the wrong bytes. A person's corrections live in the same file (`corrections`) and survive every new run.
//! Nothing here writes a site's own files.

use crate::auth::Actor;
use crate::db::Connection;
use crate::site::Mode;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// Where the lens is kept: among the system's own back-end files, drafted like them.
pub const LENS: &str = "_server/lens.json";
/// Pages that share this much of their skeleton (Jaccard over element paths) are one family.
const SAME: f64 = 0.8;
/// A family has at least this many pages: fewer is a page of its own.
const MIN_PAGES: usize = 3;
/// A place in this share of a family's pages is part of its skeleton.
const COMMON: f64 = 0.8;
/// A value shared by this share of a family's pages is the skeleton's, not a field.
const CONSTANT: f64 = 0.9;
/// Two places holding the same value in this share of the pages that fill both are one field.
const SAME_VALUE: f64 = 0.95;
/// A text longer than this is long text.
const LONG: usize = 120;
/// A label is short.
const LABEL: usize = 24;

const VOID: [&str; 15] = ["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr", "keygen"];
/// Raw text up to the closing tag: never markup.
const RAW: [&str; 4] = ["script", "style", "textarea", "title"];
/// Kept as one element, their inside not read: drawings, fallbacks, templates for scripts.
const OPAQUE: [&str; 5] = ["svg", "math", "template", "noscript", "iframe"];
/// Classes that say what state an element is in, not what it is: they differ from page to page.
const STATE: [&str; 16] = ["active", "on", "current", "cur", "curr", "sel", "selected", "hover", "open", "show", "in", "now", "this", "focus", "first", "last"];
const PICTURES: [&str; 9] = ["png", "jpg", "jpeg", "gif", "webp", "avif", "svg", "bmp", "ico"];
/// The attributes whose values may be a field.
const VALUED: [&str; 5] = ["src", "href", "alt", "title", "poster"];

// ---- reading a page ----

/// A page of the site: its path and its text.
type Page = (String, String);

enum Kid {
    El(usize),
    Text(usize, usize),
}

struct El {
    name: String,
    /// Its tag and its classes (state classes and numbered ones left out), sorted: what it is.
    key: String,
    parent: usize,
    /// Byte range of its start tag's attributes, of what is inside it.
    attrs: Vec<(String, usize, usize)>,
    inner: (usize, usize),
    kids: Vec<Kid>,
}

/// A page as a tree of elements with byte offsets. Lenient as browsers are: a closing tag closes what is open
/// above it, the elements HTML closes by themselves are closed, nothing is ever refused.
struct Tree {
    els: Vec<El>,
}

fn class_key(name: &str, class: &str) -> String {
    let numbered = |c: &str| c.as_bytes().windows(3).any(|w| w.iter().all(u8::is_ascii_digit));
    let mut classes: Vec<&str> = class.split_whitespace().filter(|c| !STATE.contains(&c.to_ascii_lowercase().as_str()) && !numbered(c)).collect();
    classes.sort_unstable();
    classes.dedup();
    if classes.is_empty() {
        name.to_string()
    } else {
        format!("{name}.{}", classes.join("."))
    }
}

fn attrs_of(src: &str, from: usize, to: usize) -> Vec<(String, usize, usize)> {
    let b = src.as_bytes();
    let (mut i, mut out) = (from, vec![]);
    while i < to {
        while i < to && (b[i].is_ascii_whitespace() || b[i] == b'/') {
            i += 1;
        }
        let start = i;
        while i < to && !b[i].is_ascii_whitespace() && !matches!(b[i], b'=' | b'/' | b'>') {
            i += 1;
        }
        if i == start {
            i += 1;
            continue;
        }
        let name = src[start..i].to_ascii_lowercase();
        let mut j = i;
        while j < to && b[j].is_ascii_whitespace() {
            j += 1;
        }
        if j < to && b[j] == b'=' {
            j += 1;
            while j < to && b[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < to && matches!(b[j], b'"' | b'\'') {
                let end = src[j + 1..to].find(b[j] as char).map_or(to, |k| j + 1 + k);
                out.push((name, j + 1, end));
                i = (end + 1).min(to);
            } else {
                let end = (j..to).find(|&k| b[k].is_ascii_whitespace()).unwrap_or(to);
                out.push((name, j, end));
                i = end;
            }
        } else {
            out.push((name, i, i));
        }
    }
    out
}

/// Where a start tag ends, right after its `>`: quotes respected.
fn tag_end(b: &[u8], from: usize) -> usize {
    let mut quote = 0u8;
    for (k, &c) in b.iter().enumerate().skip(from) {
        match (quote, c) {
            (0, b'"' | b'\'') => quote = c,
            (0, b'>') => return k + 1,
            (q, c) if q == c => quote = 0,
            _ => {}
        }
    }
    b.len()
}

/// Whether opening `name` closes the element `open` first, as HTML does (`<li>` after `<li>`, a block after `<p>`).
fn closes(name: &str, open: &str) -> bool {
    match name {
        "li" => open == "li",
        "dt" | "dd" => matches!(open, "dt" | "dd"),
        "tr" => matches!(open, "tr" | "td" | "th"),
        "td" | "th" => matches!(open, "td" | "th"),
        "option" => open == "option",
        "div" | "ul" | "ol" | "table" | "section" | "article" | "header" | "footer" | "nav" | "form" | "figure" | "blockquote" | "pre" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "p" => open == "p",
        _ => false,
    }
}

fn parse(src: &str) -> Tree {
    let b = src.as_bytes();
    let lower = src.to_ascii_lowercase();
    let mut els = vec![El { name: String::new(), key: String::new(), parent: 0, attrs: vec![], inner: (0, src.len()), kids: vec![] }];
    let mut open = vec![0usize];
    let (mut i, mut text) = (0, 0);
    let push_text = |els: &mut Vec<El>, open: &[usize], from: usize, to: usize| {
        let s = &src[from..to];
        let t = s.trim();
        if !t.is_empty() {
            let a = from + (s.len() - s.trim_start().len());
            els[*open.last().unwrap_or(&0)].kids.push(Kid::Text(a, a + t.len()));
        }
    };
    while i < b.len() {
        if b[i] != b'<' {
            i += 1;
            continue;
        }
        let next = b.get(i + 1).copied().unwrap_or(b' ');
        let skip_to = |needle: &str, from: usize| lower[from..].find(needle).map_or(b.len(), |k| from + k + needle.len());
        if lower[i..].starts_with("<!--") {
            push_text(&mut els, &open, text, i);
            i = skip_to("-->", i + 4);
            text = i;
        } else if next == b'!' || next == b'?' {
            push_text(&mut els, &open, text, i);
            i = skip_to(">", i);
            text = i;
        } else if next == b'/' && b.get(i + 2).is_some_and(u8::is_ascii_alphabetic) {
            push_text(&mut els, &open, text, i);
            let name_end = (i + 2..b.len()).find(|&k| b[k].is_ascii_whitespace() || b[k] == b'>').unwrap_or(b.len());
            let name = &lower[i + 2..name_end];
            if let Some(at) = open.iter().rposition(|&e| e != 0 && els[e].name == name) {
                for &e in &open[at..] {
                    els[e].inner.1 = i;
                }
                open.truncate(at);
            }
            i = skip_to(">", name_end);
            text = i;
        } else if next.is_ascii_alphabetic() {
            push_text(&mut els, &open, text, i);
            let name_end = (i + 1..b.len()).find(|&k| b[k].is_ascii_whitespace() || b[k] == b'/' || b[k] == b'>').unwrap_or(b.len());
            let name = lower[i + 1..name_end].to_string();
            let end = tag_end(b, name_end);
            // A tag cut off by the end of the file has no `>` to leave out (and its last byte may be inside a character).
            let to = if end > name_end && b[end - 1] == b'>' { end - 1 } else { end };
            let attrs = attrs_of(src, name_end, to);
            while open.len() > 1 && closes(&name, &els[*open.last().unwrap_or(&0)].name) {
                let e = open.pop().unwrap_or(0);
                els[e].inner.1 = i;
            }
            let class = attrs.iter().find(|a| a.0 == "class").map_or("", |a| &src[a.1..a.2]);
            let parent = *open.last().unwrap_or(&0);
            let me = els.len();
            els.push(El { key: class_key(&name, class), name: name.clone(), parent, attrs, inner: (end, end), kids: vec![] });
            els[parent].kids.push(Kid::El(me));
            i = end;
            if RAW.contains(&name.as_str()) || OPAQUE.contains(&name.as_str()) {
                let close = lower[end..].find(&format!("</{name}")).map_or(b.len(), |k| end + k);
                els[me].inner = (end, close);
                if matches!(name.as_str(), "title" | "textarea") {
                    push_text(&mut els, &[me], end, close);
                }
                i = if close < b.len() { skip_to(">", close) } else { close };
            } else if !VOID.contains(&name.as_str()) && !src[..end].ends_with("/>") {
                open.push(me);
            }
            text = i;
        } else {
            i += 1;
        }
    }
    push_text(&mut els, &open, text, b.len());
    for &e in &open[1..] {
        els[e].inner.1 = b.len();
    }
    Tree { els }
}

/// FNV-1a: a hash that stays the same from one build to the next, as what is kept in the lens must.
fn fnv(seed: u64, bytes: &[u8]) -> u64 {
    bytes.iter().fold(seed, |h, &c| (h ^ c as u64).wrapping_mul(0x100_0000_01b3))
}
const FNV: u64 = 0xcbf2_9ce4_8422_2325;

#[derive(Clone, Copy, PartialEq, Debug)]
enum What {
    Text,
    Attr,
    El,
}

/// One place of a page that may hold a value: a text, an attribute's value, an element (whose value is what it
/// holds, by kind: what tells a rich text from a fixed part).
struct Place {
    path: String,
    what: What,
    value: String,
    range: (usize, usize),
}

/// What a family is told by: the element paths of a page, positions left out, hashed and sorted.
fn signature(t: &Tree) -> Vec<u64> {
    let mut hashes = vec![FNV; t.els.len()];
    let mut out = Vec::with_capacity(t.els.len());
    for (i, e) in t.els.iter().enumerate().skip(1) {
        let h = fnv(fnv(hashes[e.parent], b"/"), e.key.as_bytes());
        hashes[i] = h;
        out.push(h);
    }
    out.sort_unstable();
    out.dedup();
    out
}

fn attr<'a>(src: &'a str, e: &El, name: &str) -> Option<&'a str> {
    e.attrs.iter().find(|a| a.0 == name).map(|a| &src[a.1..a.2])
}

/// Every place of a page, in the order they are written, each by its path.
fn places(src: &str, t: &Tree) -> Vec<Place> {
    fn walk(src: &str, t: &Tree, at: usize, prefix: &str, out: &mut Vec<Place>) {
        let mut seen: HashMap<&str, usize> = HashMap::new();
        for kid in &t.els[at].kids {
            match kid {
                Kid::Text(a, b) => {
                    let n = seen.entry("#").or_default();
                    *n += 1;
                    out.push(Place { path: format!("{prefix}/#{n}"), what: What::Text, value: src[*a..*b].to_string(), range: (*a, *b) });
                }
                Kid::El(e) => {
                    let el = &t.els[*e];
                    if matches!(el.name.as_str(), "script" | "style" | "link") {
                        continue;
                    }
                    let n = seen.entry(&el.key).or_default();
                    *n += 1;
                    let path = format!("{prefix}/{}[{n}]", el.key);
                    let meta = el.name == "meta" && attr(src, el, "name").is_some_and(|v| v.eq_ignore_ascii_case("description"));
                    for (name, a, b) in &el.attrs {
                        if VALUED.contains(&name.as_str()) || (meta && name == "content") {
                            out.push(Place { path: format!("{path}@{name}"), what: What::Attr, value: src[*a..*b].to_string(), range: (*a, *b) });
                        }
                    }
                    let held: Vec<&str> = el.kids.iter().map(|k| if let Kid::El(c) = k { t.els[*c].key.as_str() } else { "#" }).collect();
                    out.push(Place { path: path.clone(), what: What::El, value: held.join("|"), range: el.inner });
                    walk(src, t, *e, &path, out);
                }
            }
        }
    }
    let mut out = vec![];
    walk(src, t, 0, "", &mut out);
    out
}

fn jaccard(a: &[u64], b: &[u64]) -> f64 {
    let (mut i, mut j, mut both) = (0, 0, 0usize);
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                both += 1;
                i += 1;
                j += 1;
            }
        }
    }
    let all = a.len() + b.len() - both;
    if all == 0 { 1.0 } else { both as f64 / all as f64 }
}

// ---- fields ----

fn is_date(s: &str) -> bool {
    let s = s.trim();
    let mut parts = s.split(['-', '/', '.', '年', '月', '日', ' ', ':']).filter(|p| !p.is_empty());
    let year = parts.next().is_some_and(|p| p.len() == 4 && p.bytes().all(|c| c.is_ascii_digit()));
    let rest: Vec<&str> = parts.collect();
    year && (2..=5).contains(&rest.len()) && rest.iter().all(|p| p.len() <= 2 && p.bytes().all(|c| c.is_ascii_digit()))
}

/// A date `is_date` accepts, written `YYYY-MM-DD`, with its time after a space when it has one (`HH:MM[:SS]`).
fn iso_date(s: &str) -> Option<String> {
    if !is_date(s) {
        return None;
    }
    let parts: Vec<&str> = s.trim().split(['-', '/', '.', '年', '月', '日', ' ', ':']).filter(|p| !p.is_empty()).collect();
    let two = |p: &str| format!("{p:0>2}");
    let day = format!("{}-{}-{}", parts[0], two(parts[1]), two(parts[2]));
    let time: Vec<String> = parts[3..].iter().map(|p| two(p)).collect();
    Some(if time.is_empty() { day } else { format!("{day} {}", time.join(":")) })
}

fn is_number(s: &str) -> bool {
    let s = s.trim().trim_start_matches(['¥', '$', '￥', '€', '£']);
    !s.is_empty() && s.as_bytes()[0].is_ascii_digit() && s.bytes().all(|c| c.is_ascii_digit() || c == b',' || c == b'.') && s.matches('.').count() <= 1
}

fn is_picture(address: &str) -> bool {
    let way = address.split(['?', '#']).next().unwrap_or_default();
    way.rsplit_once('.').is_some_and(|(_, e)| PICTURES.contains(&e.to_ascii_lowercase().as_str()))
}

/// The element a place belongs to (a text's or an attribute's element, an element itself), and the element that
/// holds that one.
fn element_of(path: &str) -> &str {
    match path.rsplit_once('/') {
        Some((el, last)) if last.starts_with('#') => el,
        _ => path.split('@').next().unwrap_or(path),
    }
}

fn parent_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(p, _)| p)
}

/// A text as a person reads it: character references written out, runs of white space one space.
fn decode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        let end = after.find(';').filter(|&e| e <= 10);
        let ch = end.and_then(|e| match &after[..e] {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            "copy" => Some('©'),
            name => {
                let num = name.strip_prefix('#')?;
                let n = match num.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                    None => num.parse().ok()?,
                };
                char::from_u32(n)
            }
        });
        match (ch, end) {
            (Some(c), Some(e)) => {
                out.push(c);
                rest = &after[e + 1..];
            }
            _ => {
                out.push('&');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A text with the marks around it that only join it to what stands beside it (`> `, ` - `, `: `) left out: what
/// tells that two places hold the same words.
fn bare(s: &str) -> String {
    decode(s).trim_matches(|c: char| c.is_whitespace() || ">»›<«‹|/\\-–—:：·•".contains(c)).to_string()
}

/// Whether words can name a field: short, and more than marks.
fn label_words(words: &str) -> Option<String> {
    let w = words.trim().trim_end_matches([':', '：', '*']).trim();
    (!w.is_empty() && w.chars().count() <= LABEL && w.chars().any(char::is_alphanumeric) && !w.chars().any(|c| matches!(c, '<' | '>' | '{' | '}'))).then(|| w.to_string())
}

/// The value of a text that begins with its own label (`Date: 2020-06-23`): what follows the first colon.
fn after_colon(v: &str) -> &str {
    v.find([':', '：']).map_or(v, |i| v[i..].trim_start_matches([':', '：']).trim())
}

/// The label every value of a text field begins with, up to its colon, when they all do.
fn colon_label(vals: &[String]) -> Option<String> {
    let first = vals.first()?;
    let mut prefix: &str = first;
    for v in vals {
        while !v.starts_with(prefix) {
            prefix = &prefix[..prefix.char_indices().last()?.0];
        }
    }
    let cut = prefix.find([':', '：'])?;
    let rest_filled = vals.iter().all(|v| !after_colon(v).is_empty());
    label_words(&prefix[..cut]).filter(|_| vals.len() >= 2 && rest_filled)
}

fn tag_of(element: &str) -> &str {
    element.rsplit('/').next().unwrap_or_default().split(['.', '[']).next().unwrap_or_default()
}

/// What a person calls a field's role when no words on the page name it.
fn role_of(path: &str, kind: &str) -> &'static str {
    match kind {
        "picture" | "pictures" => "picture",
        "rich_text" => "body",
        "link" => "link",
        "date" => "date",
        _ if matches!(tag_of(element_of(path)), "title" | "h1" | "h2") => "title",
        _ => "text",
    }
}

/// The word a person sees for a role.
fn role_word(role: &str) -> &'static str {
    match role {
        "title" => "标题",
        "picture" => "图片",
        "body" => "内容",
        "link" => "链接",
        "date" => "日期",
        "category" => "分类",
        _ => "文字",
    }
}

const KINDS: [&str; 10] = ["text", "long_text", "rich_text", "number", "date", "choice", "picture", "pictures", "link", "email"];

struct Field {
    id: String,
    name: Option<String>,
    role: &'static str,
    kind: &'static str,
    places: Vec<String>,
    /// Each value begins with the field's own label, up to a colon.
    after_colon: bool,
}

/// Whether `path` is inside one item of the repeat whose path up to the item is `pre` (`…/ul[1]/li`).
fn in_item(pre: &str, path: &str) -> bool {
    path.strip_prefix(pre).and_then(|r| r.strip_prefix('[')).and_then(|r| r.split_once(']')).is_some_and(|(n, rest)| n.parse::<usize>().is_ok() && (rest.is_empty() || rest.starts_with(['/', '@'])))
}

/// The pictures a repeat (`…/li[*]/img[1]@src`) holds in a page, in order, from its places there.
fn items_of<'a>(pattern: &str, places: impl Iterator<Item = (&'a String, &'a String)>) -> Vec<&'a String> {
    let Some((pre, post)) = pattern.split_once("[*]") else { return vec![] };
    let mut found: Vec<(usize, &String)> = places
        .filter_map(|(p, v)| {
            let (n, rest) = p.strip_prefix(pre)?.strip_prefix('[')?.split_once(']')?;
            (rest == post).then_some((n.parse().ok()?, v))
        })
        .collect();
    found.sort_by_key(|(n, _)| *n);
    found.into_iter().map(|(_, v)| v).collect()
}

/// The fields of one family (`pages`, all in one language): the places of its skeleton whose values differ between
/// its pages. `lang_of` tells each page's language, so a link to this page in another language is not a field.
fn fields(pages: &[&Page], lang_of: &HashMap<&str, &str>) -> Vec<Field> {
    let n = pages.len();
    let members: HashSet<&str> = pages.iter().map(|(p, _)| p.as_str()).collect();
    let mut count: HashMap<String, usize> = HashMap::new();
    let mut what: HashMap<String, What> = HashMap::new();
    let mut values: HashMap<String, HashMap<String, usize>> = HashMap::new();
    let mut rank: HashMap<String, f64> = HashMap::new();
    let mut per: Vec<HashMap<String, String>> = Vec::with_capacity(n);
    for (_, src) in pages {
        let mut last = -1.0f64;
        let mut mine = HashMap::new();
        for p in places(src, &parse(src)) {
            let r = match rank.get(&p.path) {
                Some(r) => *r,
                None => {
                    let r = if last < 0.0 { rank.len() as f64 } else { last + 1e-6 };
                    rank.insert(p.path.clone(), r);
                    r
                }
            };
            last = r;
            *count.entry(p.path.clone()).or_default() += 1;
            what.entry(p.path.clone()).or_insert(p.what);
            *values.entry(p.path.clone()).or_default().entry(p.value.clone()).or_default() += 1;
            mine.insert(p.path, p.value);
        }
        per.push(mine);
    }
    // The share of pages its most common value covers; a page without the place counts as an empty value.
    let top = |p: &str| {
        let v = &values[p];
        let missing = n - count[p];
        let empty = v.get("").copied().unwrap_or(0) + missing;
        v.iter().filter(|(k, _)| !k.is_empty()).map(|(_, c)| *c).chain([empty]).max().unwrap_or(0) as f64 / n as f64
    };
    let constant = |p: &str| top(p) >= CONSTANT;
    let mut common: Vec<&String> = count.iter().filter(|(_, c)| **c as f64 >= COMMON * n as f64).map(|(p, _)| p).collect();
    common.sort_by(|a, b| rank[*a].total_cmp(&rank[*b]).then_with(|| a.cmp(b)));
    let varying_text: Vec<&String> = count.keys().filter(|p| what[*p] == What::Text && !constant(p)).collect();
    let words_below = |el: &str| varying_text.iter().any(|v| v.strip_prefix(el).is_some_and(|rest| rest.starts_with('/')));
    let under = |p: &str, els: &[String]| els.iter().any(|r| p.strip_prefix(r.as_str()).is_some_and(|rest| rest.starts_with(['/', '@'])));

    // Rich text: an element whose words differ from page to page and whose make-up does too, or that is prose
    // (mostly paragraphs). Nothing inside it is a field of its own.
    let mut rich: Vec<String> = vec![];
    for p in common.iter().filter(|p| what[**p] == What::El) {
        if under(p, &rich) || !words_below(p) {
            continue;
        }
        let shape = values[*p].iter().max_by_key(|(_, c)| **c).map(|(v, _)| v.as_str()).unwrap_or_default();
        let kids: Vec<&str> = shape.split('|').filter(|k| *k != "#" && !k.is_empty()).collect();
        let prose = kids.len() >= 2 && kids.iter().filter(|k| tag_of(k) == "p").count() * 2 >= kids.len();
        if prose || !constant(p) {
            rich.push((*p).clone());
        }
    }
    // Pictures repeated a different number of times on each page (a gallery): one field of pictures, `[*]` where
    // the items are counted. Items whose words differ are more than pictures and stay as they are.
    let mut repeats: Vec<String> = vec![];
    let mut patterns: BTreeMap<String, BTreeSet<&String>> = BTreeMap::new();
    for p in count.keys().filter(|p| p.ends_with("@src") && tag_of(element_of(p)) == "img" && !under(p, &rich)) {
        for (i, _) in p.match_indices('[') {
            let Some(close) = p[i..].find(']').map(|c| i + c) else { continue };
            if p[i + 1..close].parse::<usize>().is_ok() {
                patterns.entry(format!("{}[*]{}", &p[..i], &p[close + 1..])).or_default().insert(p);
            }
        }
    }
    let mut ordered: Vec<(&String, &BTreeSet<&String>)> = patterns.iter().filter(|(_, s)| s.len() >= 2).collect();
    ordered.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then(a.0.cmp(b.0)));
    let mut in_repeat: HashSet<&String> = HashSet::new();
    for (pattern, set) in ordered {
        let pre = pattern.split_once("[*]").map_or("", |(pre, _)| pre);
        if set.iter().any(|p| in_repeat.contains(p)) || set.iter().all(|p| constant(p)) || varying_text.iter().any(|v| in_item(pre, v)) {
            continue;
        }
        in_repeat.extend(set.iter().copied());
        repeats.push(pattern.clone());
    }
    let in_a_repeat = |p: &str| repeats.iter().any(|r| r.split_once("[*]").is_some_and(|(pre, _)| in_item(pre, p)));

    // The places that hold a value of their own, in page order, each with the words that name it.
    struct Cand {
        path: String,
        name: Option<String>,
        repeat: bool,
    }
    let mut found: Vec<Cand> = vec![];
    let mut label: Option<(String, String)> = None;
    let mut repeats_left: Vec<(f64, String)> = repeats.iter().map(|r| (count.keys().filter(|p| in_item(r.split_once("[*]").map_or("", |(pre, _)| pre), p)).map(|p| rank[p]).fold(f64::MAX, f64::min), r.clone())).collect();
    repeats_left.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    for p in common {
        while repeats_left.first().is_some_and(|(r, _)| *r <= rank[p]) {
            let (_, r) = repeats_left.remove(0);
            found.push(Cand { name: named(&label, &r), path: r, repeat: true });
        }
        if under(p, &rich) || in_a_repeat(p) {
            continue;
        }
        if what[p] == What::El {
            if rich.contains(p) {
                found.push(Cand { path: p.clone(), name: named(&label, p), repeat: false });
            }
            continue;
        }
        if constant(p) {
            // A link's words lead somewhere; they do not name what follows them.
            if what[p] == What::Text {
                let words = values[p].iter().max_by_key(|(_, c)| **c).map(|(v, _)| decode(v)).unwrap_or_default();
                label = label_words(&words).filter(|_| tag_of(element_of(p)) != "a").map(|w| (p.clone(), w));
            }
            continue;
        }
        found.push(Cand { path: p.clone(), name: named(&label, p), repeat: false });
    }
    found.extend(repeats_left.into_iter().map(|(_, r)| Cand { name: None, path: r, repeat: true }));

    // Each place's value on each page: the first picture of a repeat, what follows a label written into the text.
    let path_of = |m: usize| pages[m].0.as_str();
    let mut table: Vec<Vec<Option<String>>> = found
        .iter()
        .map(|c| (0..n).map(|m| if c.repeat { items_of(&c.path, per[m].iter()).first().map(|v| (*v).clone()) } else { per[m].get(&c.path).cloned() }).collect())
        .collect();
    let mut colon = vec![false; found.len()];
    for (i, c) in found.iter_mut().enumerate() {
        if c.name.is_none() && what.get(&c.path) == Some(&What::Text) {
            let vals: Vec<String> = table[i].iter().flatten().map(|v| decode(v)).filter(|v| !v.is_empty()).collect();
            if let Some(words) = colon_label(&vals) {
                c.name = Some(words);
                colon[i] = true;
                for v in table[i].iter_mut().flatten() {
                    *v = after_colon(&decode(v)).to_string();
                }
            }
        }
    }
    let kinds: Vec<&'static str> = found
        .iter()
        .zip(&table)
        .map(|(c, vals)| if c.repeat { "pictures" } else { kind_of(&c.path, what[&c.path], vals, n) })
        .collect();
    // Links to this page in another language, or to the pages before and after it, are the site's way about, not
    // something written on the page.
    let drop: Vec<bool> = table
        .iter()
        .zip(&kinds)
        .map(|(vals, kind)| {
            if *kind != "link" {
                return false;
            }
            let targets: Vec<(usize, String)> = vals.iter().enumerate().filter_map(|(m, v)| Some((m, resolve(path_of(m), v.as_ref()?)?))).collect();
            let share = |f: &dyn Fn(usize, &str) -> bool| !targets.is_empty() && targets.iter().filter(|(m, t)| f(*m, t)).count() as f64 >= SAME_VALUE * targets.len() as f64;
            share(&|m, t| lang_of.get(t).is_some_and(|l| Some(l) != lang_of.get(path_of(m)))) || share(&|m, t| t != path_of(m) && members.contains(t))
        })
        .collect();

    let mut out: Vec<Field> = vec![];
    let mut taken: Vec<bool> = drop.clone();
    // A link's words and where it leads are one field: a category when there are a few of them.
    let mut joined: HashMap<usize, usize> = HashMap::new();
    for j in 0..found.len() {
        if kinds[j] != "link" || taken[j] {
            continue;
        }
        let Some(el) = found[j].path.strip_suffix("@href") else { continue };
        if let Some(i) = found.iter().position(|t| t.path == format!("{el}/#1")) {
            if !taken[i] {
                joined.insert(i, j);
                taken[j] = true;
            }
        }
    }
    // The single picture that shows the first of a gallery's pictures is a copy of it.
    let mut copies: HashMap<usize, Vec<usize>> = HashMap::new();
    for i in (0..found.len()).filter(|&i| kinds[i] == "pictures") {
        for j in 0..found.len() {
            if kinds[j] != "picture" || taken[j] {
                continue;
            }
            let both: Vec<bool> = (0..n).filter_map(|m| Some(resolve(path_of(m), table[i][m].as_ref()?)? == resolve(path_of(m), table[j][m].as_ref()?)?)).collect();
            if !both.is_empty() && both.iter().filter(|s| **s).count() as f64 >= SAME_VALUE * both.len() as f64 {
                copies.entry(i).or_default().push(j);
                taken[j] = true;
            }
        }
    }
    let plain = |v: &String| bare(v);
    for i in 0..found.len() {
        if taken[i] {
            continue;
        }
        let mut group = vec![i];
        let mut kind = kinds[i];
        let mut role = role_of(&found[i].path, kind);
        if let Some(&j) = joined.get(&i) {
            group.push(j);
            (kind, role) = if kind == "choice" { ("choice", "category") } else { ("link", "link") };
        }
        if !matches!(kinds[i], "picture" | "pictures" | "link" | "rich_text") {
            for j in i + 1..found.len() {
                if taken[j] || matches!(kinds[j], "picture" | "pictures" | "link" | "rich_text") {
                    continue;
                }
                let both: Vec<(String, String)> = table[i].iter().zip(&table[j]).filter_map(|(a, b)| Some((plain(a.as_ref()?), plain(b.as_ref()?)))).filter(|(a, b)| !a.is_empty() && !b.is_empty()).collect();
                let same = both.iter().filter(|(a, b)| a == b || a.starts_with(b.as_str()) || b.starts_with(a.as_str())).count();
                if both.len() >= 2 && same as f64 >= SAME_VALUE * both.len() as f64 {
                    group.push(j);
                    taken[j] = true;
                }
            }
        }
        group.extend(copies.remove(&i).unwrap_or_default());
        // The place that names the field, else a heading, else one in the page's body, else the first.
        let heading = |g: &usize| matches!(tag_of(element_of(&found[*g].path)), "h1" | "h2" | "h3" | "h4" | "h5" | "h6");
        let first = group
            .iter()
            .copied()
            .find(|&g| found[g].name.is_some())
            .or_else(|| group.iter().copied().find(heading))
            .or_else(|| group.iter().copied().find(|&g| !found[g].path.starts_with("/html[1]/head[1]")))
            .unwrap_or(i);
        out.push(Field {
            id: found[first].path.clone(),
            name: found[first].name.clone(),
            role,
            kind,
            places: group.iter().map(|&g| found[g].path.clone()).collect(),
            after_colon: colon[first],
        });
    }
    out
}

/// The words right before a place in the same row or box (`Size:` in the cell before, `<span>Size:</span>` inside
/// it), when they are short.
fn named(label: &Option<(String, String)>, path: &str) -> Option<String> {
    let (at, words) = label.as_ref()?;
    let (field, holder) = (element_of(path), parent_of(element_of(path)));
    let near = [field, holder];
    (near.contains(&element_of(at)) || near.contains(&parent_of(element_of(at)))).then(|| words.clone())
}

fn kind_of(path: &str, what: What, vals: &[Option<String>], n: usize) -> &'static str {
    let filled: Vec<String> = vals.iter().flatten().map(|v| decode(v)).filter(|v| !v.is_empty()).collect();
    if what == What::El {
        return "rich_text";
    }
    if path.ends_with("@src") || path.ends_with("@poster") || (path.ends_with("@href") && !filled.is_empty() && filled.iter().all(|v| is_picture(v))) {
        return "picture";
    }
    if path.ends_with("@href") {
        return "link";
    }
    if !filled.is_empty() && filled.iter().all(|v| is_date(v)) {
        return "date";
    }
    if !filled.is_empty() && filled.iter().all(|v| is_number(v)) {
        return "number";
    }
    let distinct: HashSet<&str> = filled.iter().map(String::as_str).collect();
    if n >= 8 && distinct.len() <= 12 && distinct.len() * 4 <= n && distinct.len() >= 2 {
        return "choice";
    }
    if filled.iter().any(|v| v.chars().count() > LONG) { "long_text" } else { "text" }
}

// ---- links, names, pictures, forms ----

/// An address a page names, as a path of the site (no leading slash), seen from the page at `from`; `None` when it
/// is elsewhere or climbs out of the site.
fn resolve(from: &str, address: &str) -> Option<String> {
    let a = address.trim();
    let a = a.split(['#', '?']).next().unwrap_or_default();
    if a.is_empty() || a.starts_with("//") || a.contains(':') {
        return None;
    }
    let mut parts: Vec<&str> = if a.starts_with('/') { vec![] } else { from.split('/').collect() };
    if !a.starts_with('/') {
        parts.pop();
    }
    for seg in a.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            s => parts.push(s),
        }
    }
    let path = parts.join("/");
    Some(if a.ends_with('/') || path.is_empty() { format!("{path}{}index.html", if path.is_empty() { "" } else { "/" }) } else { path })
}

/// The links of the top navigation: inside `<nav>`, or a box whose class or id says it is a nav or a menu.
fn nav_links(src: &str, t: &Tree, from: &str) -> Vec<(String, String)> {
    let navish = |e: &El| e.name == "nav" || ["class", "id"].iter().any(|a| attr(src, e, a).is_some_and(|v| { let v = v.to_ascii_lowercase(); v.contains("nav") || v.contains("menu") }));
    let mut out = vec![];
    for (i, e) in t.els.iter().enumerate().skip(1).filter(|(_, e)| e.name == "a") {
        let mut up = e.parent;
        let mut inside = false;
        while up != 0 {
            if navish(&t.els[up]) {
                inside = true;
                break;
            }
            up = t.els[up].parent;
        }
        let words = text_of(src, t, i);
        if let (true, Some(to)) = (inside && !words.is_empty(), attr(src, e, "href").and_then(|h| resolve(from, h))) {
            if !out.iter().any(|(h, _)| *h == to) {
                out.push((to, words));
            }
        }
    }
    out
}

fn text_of(src: &str, t: &Tree, at: usize) -> String {
    let mut out = String::new();
    for k in &t.els[at].kids {
        match k {
            Kid::Text(a, b) => {
                if !out.is_empty() {
                    out.push(' ');
                }
                out.push_str(&src[*a..*b]);
            }
            Kid::El(e) => {
                let inner = text_of(src, t, *e);
                if !inner.is_empty() {
                    if !out.is_empty() {
                        out.push(' ');
                    }
                    out.push_str(&inner);
                }
            }
        }
    }
    out
}

/// A family's address as its pages share it: numbers written as `#`, and a part that differs from page to page
/// as `*` (`show-*-#.html`); the most common one when they are not alike.
fn address_of(members: &[&str]) -> String {
    let shape = |m: &str| {
        let mut s = String::with_capacity(m.len());
        let mut digits = false;
        for c in m.chars() {
            if c.is_ascii_digit() {
                if !digits {
                    s.push('#');
                }
                digits = true;
            } else {
                s.push(c);
                digits = false;
            }
        }
        s
    };
    let tokens = |s: &str| -> Vec<String> {
        let mut out: Vec<String> = vec![];
        for c in s.chars() {
            match (matches!(c, '-' | '_' | '/' | '.'), out.last_mut()) {
                (false, Some(last)) if !last.starts_with(['-', '_', '/', '.']) => last.push(c),
                _ => out.push(c.to_string()),
            }
        }
        out
    };
    let shapes: Vec<String> = members.iter().map(|m| shape(m)).collect();
    let split: Vec<Vec<String>> = shapes.iter().map(|s| tokens(s)).collect();
    let alike = split.windows(2).all(|w| w[0].len() == w[1].len() && w[0].iter().zip(&w[1]).all(|(a, b)| (a.len() == 1 && "-_/.".contains(a.as_str())) == (b.len() == 1 && "-_/.".contains(b.as_str())) && (!"-_/.".contains(a.as_str()) || a == b)));
    if let (true, Some(first)) = (alike, split.first()) {
        let pattern: Vec<String> = (0..first.len()).map(|i| if split.iter().all(|t| t[i] == first[i]) { first[i].clone() } else { "*".into() }).collect();
        let words = pattern.iter().filter(|t| !"-_/.".contains(t.as_str())).count();
        if pattern.iter().filter(|t| *t == "*").count() * 2 < words.max(1) || words <= 2 {
            return pattern.concat();
        }
    }
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for s in &shapes {
        *counts.entry(s).or_default() += 1;
    }
    counts.into_iter().max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(a.0))).map(|(s, _)| s.to_string()).unwrap_or_default()
}

/// Paths in the order a person counts: `item-2` before `item-10`.
fn natural(a: &str, b: &str) -> std::cmp::Ordering {
    let runs = |s: &str| -> Vec<(bool, String)> {
        let mut out: Vec<(bool, String)> = vec![];
        for c in s.chars() {
            let d = c.is_ascii_digit();
            match out.last_mut() {
                Some((was, run)) if *was == d => run.push(c),
                _ => out.push((d, c.to_string())),
            }
        }
        out
    };
    let (x, y) = (runs(a), runs(b));
    for (p, q) in x.iter().zip(&y) {
        let o = match (p.0 && q.0, p.1.trim_start_matches('0').len().cmp(&q.1.trim_start_matches('0').len())) {
            (true, std::cmp::Ordering::Equal) | (false, _) => p.1.cmp(&q.1),
            (true, longer) => longer,
        };
        if o != std::cmp::Ordering::Equal {
            return o;
        }
    }
    x.len().cmp(&y.len()).then_with(|| a.cmp(b))
}

/// A page's language, from `<html lang>`: its first part, lower case (`zh-CN` is `zh`); "" when it says none.
fn lang_of_page(src: &str, t: &Tree) -> String {
    t.els.iter().find(|e| e.name == "html").and_then(|e| attr(src, e, "lang")).map(|l| l.trim().split(['-', '_']).next().unwrap_or_default().to_ascii_lowercase()).unwrap_or_default()
}

// ---- the whole surface ----

struct Family {
    core: Vec<u64>,
    members: Vec<usize>,
    lang: String,
}

/// Groups the pages `idx` (in path order) into families: pages with one signature first, then those groups, the
/// largest first, joining the family they share most of their skeleton with. The same pages always give the same
/// families.
fn group(sigs: &[Vec<u64>], idx: &[usize], lang: &str) -> Vec<Family> {
    let mut by: HashMap<&[u64], Vec<usize>> = HashMap::new();
    for &i in idx {
        by.entry(sigs[i].as_slice()).or_default().push(i);
    }
    let mut groups: Vec<(&[u64], Vec<usize>)> = by.into_iter().collect();
    groups.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then(a.1[0].cmp(&b.1[0])));
    let mut fams: Vec<Family> = vec![];
    for (sig, members) in groups {
        let best = fams.iter_mut().map(|f| (jaccard(sig, &f.core), f)).fold(None, |best: Option<(f64, &mut Family)>, (s, f)| match best {
            Some((b, _)) if b >= s => best,
            _ => Some((s, f)),
        });
        match best {
            Some((s, f)) if s >= SAME => f.members.extend(members),
            _ => fams.push(Family { core: sig.to_vec(), members, lang: lang.to_string() }),
        }
    }
    for f in &mut fams {
        f.members.sort_unstable();
    }
    fams
}

/// A signature as the lens keeps it: one line of hex hashes, so a person reading the file scrolls past it at once.
fn hex(sig: &[u64]) -> Value {
    json!(sig.iter().map(|h| format!("{h:016x}")).collect::<Vec<_>>().join(" "))
}

fn unhex(v: &Value) -> Vec<u64> {
    let mut out: Vec<u64> = v.as_str().unwrap_or_default().split_whitespace().filter_map(|h| u64::from_str_radix(h, 16).ok()).collect();
    out.sort_unstable();
    out
}

/// What a family is, for the person: its name, how many pages, its fields with the word each is shown by.
fn summary_of(family: &Value, pages: usize) -> Value {
    let fields: Vec<Value> = family["fields"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|x| x["hidden"] != true)
        .map(|x| json!({ "id": x["id"], "name": x["name"].as_str().unwrap_or(role_word(x["role"].as_str().unwrap_or_default())), "named": !x["name"].is_null(), "role": x["role"], "kind": x["kind"] }))
        .collect();
    json!({ "id": family["id"], "name": family["name"], "named_by": family["named_by"], "lang": family["lang"], "address": family["address"], "pages": pages, "fields": fields })
}

/// Recognizes the pages of surface `end` (`pages`: path and text, the surface's own `.html` files) against the
/// lens as it was (`old`, `Value::Null` for none): the lens as it is now (this surface's families recognized
/// afresh, every other surface's and every correction kept) and what was found, for the person.
///
/// Pages in different languages (`<html lang>`) are never one family: what stays the same in one language (the
/// words that name a field) differs in the other.
pub fn recognize(end: &str, pages: &[(String, String)], old: &Value) -> (Value, Value) {
    let started = std::time::Instant::now();
    let corrections = if old["corrections"].is_object() { old["corrections"].clone() } else { json!({ "families": {}, "pages": {} }) };
    let mut pages: Vec<&(String, String)> = pages.iter().collect();
    pages.sort_by(|a, b| a.0.cmp(&b.0));
    let trees: Vec<Tree> = pages.iter().map(|(_, s)| parse(s)).collect();
    let sigs: Vec<Vec<u64>> = trees.iter().map(signature).collect();
    let langs: Vec<String> = trees.iter().zip(&pages).map(|(t, (_, s))| lang_of_page(s, t)).collect();
    let lang_of: HashMap<&str, &str> = pages.iter().zip(&langs).map(|((p, _), l)| (p.as_str(), l.as_str())).collect();
    let mut by_lang: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, l) in langs.iter().enumerate() {
        by_lang.entry(l).or_default().push(i);
    }
    let mut fams: Vec<Family> = by_lang.iter().flat_map(|(l, idx)| group(&sigs, idx, l)).collect();
    fams.sort_by(|a, b| b.members.len().cmp(&a.members.len()).then(a.members[0].cmp(&b.members[0])));

    // Each family keeps the id it had: the family of the lens before, in its language, that shares most of its
    // skeleton with it.
    let before: Vec<&Value> = old["families"].as_array().into_iter().flatten().filter(|f| f["end"] == end).collect();
    let mut taken: HashSet<String> = HashSet::new();
    let mut ids: Vec<String> = vec![];
    for f in &fams {
        let best = before
            .iter()
            .filter(|o| o["lang"].as_str().unwrap_or_default() == f.lang)
            .filter_map(|o| Some((o["id"].as_str()?, jaccard(&f.core, &unhex(&o["signature"])))))
            .filter(|(id, s)| *s >= SAME && !taken.contains(*id))
            .fold(None, |best: Option<(&str, f64)>, (id, s)| if best.is_some_and(|(_, b)| b >= s) { best } else { Some((id, s)) });
        let id = match best {
            Some((id, _)) => id.to_string(),
            None => {
                let hash = fnv(FNV, f.core.iter().flat_map(|h| h.to_le_bytes()).collect::<Vec<u8>>().as_slice()) as u32;
                let base = [end, &f.lang].iter().filter(|s| !s.is_empty()).map(|s| format!("{s}-")).collect::<String>() + &format!("{hash:08x}");
                let mut id = base.clone();
                let mut k = 2;
                while taken.contains(&id) || before.iter().any(|o| o["id"] == id.as_str()) {
                    id = format!("{base}-{k}");
                    k += 1;
                }
                id
            }
        };
        taken.insert(id.clone());
        ids.push(id);
    }
    // A page a person said belongs to a family (or to none) is put there.
    let moved = corrections["pages"].as_object().cloned().unwrap_or_default();
    for (path, to) in &moved {
        let Some(page) = pages.iter().position(|(p, _)| p == path) else { continue };
        for f in &mut fams {
            f.members.retain(|m| *m != page);
        }
        if let Some(at) = ids.iter().position(|id| Some(id.as_str()) == to.as_str()) {
            fams[at].members.push(page);
            fams[at].members.sort_unstable();
        }
    }
    let fam_corrections = corrections["families"].as_object().cloned().unwrap_or_default();
    let fixed_of = |id: &str| fam_corrections.get(id).cloned().unwrap_or(Value::Null);
    let kept: Vec<bool> = fams.iter().zip(&ids).map(|(f, id)| !f.members.is_empty() && (f.members.len() >= MIN_PAGES || fixed_of(id).is_object())).collect();

    // In each language: the top navigation, read from its home page (the shallowest index.html, else its first
    // page), and what each of its links reaches without going through another of them.
    let at: HashMap<&str, usize> = pages.iter().enumerate().map(|(i, (p, _))| (p.as_str(), i)).collect();
    let links: Vec<Vec<usize>> = trees
        .iter()
        .zip(&pages)
        .enumerate()
        .map(|(i, (t, (p, s)))| {
            let mut to: Vec<usize> = t.els.iter().filter(|e| e.name == "a").filter_map(|e| at.get(resolve(p, attr(s, e, "href")?)?.as_str()).copied()).filter(|q| langs[*q] == langs[i] && *q != i).collect();
            to.sort_unstable();
            to.dedup();
            to
        })
        .collect();
    let mut navs: HashMap<&str, Vec<(String, HashSet<usize>)>> = HashMap::new();
    let mut way_about: HashSet<usize> = HashSet::new();
    for (l, idx) in &by_lang {
        let depth = |i: &usize| pages[*i].0.matches('/').count();
        let home = idx.iter().filter(|i| pages[**i].0.rsplit('/').next() == Some("index.html")).min_by_key(|i| (depth(i), **i)).or(idx.first()).copied().unwrap_or(0);
        let nav = nav_links(&pages[home].1, &trees[home], &pages[home].0);
        let stops: HashSet<usize> = nav.iter().filter_map(|(h, _)| at.get(h.as_str()).copied()).chain([home]).collect();
        way_about.extend(stops.iter().copied());
        // The home page's own link is no section of the site.
        let reach = nav
            .into_iter()
            .filter(|(h, _)| at.get(h.as_str()) != Some(&home))
            .map(|(h, words)| {
                let mut seen: HashSet<usize> = HashSet::new();
                let mut next: Vec<usize> = at.get(h.as_str()).copied().into_iter().collect();
                seen.extend(next.iter().copied());
                for _ in 0..8 {
                    next = next.iter().flat_map(|p| links[*p].iter().copied()).filter(|q| !stops.contains(q) && seen.insert(*q)).collect();
                }
                (decode(&words), seen)
            })
            .collect();
        navs.insert(l, reach);
    }
    // A family whose pages each link to several pages of another family lists that one: its pages are made from
    // the other's, not written. Links every page has (the navigation's) say nothing of what a page lists.
    let fam_of_page: HashMap<usize, usize> = fams.iter().enumerate().filter(|(k, _)| kept[*k]).flat_map(|(k, f)| f.members.iter().map(move |m| (*m, k))).collect();
    let listing_of: Vec<Option<usize>> = fams
        .iter()
        .enumerate()
        .map(|(k, f)| {
            let mut to: BTreeMap<usize, usize> = BTreeMap::new();
            for m in &f.members {
                for q in links[*m].iter().filter(|q| !way_about.contains(q)) {
                    if let Some(&g) = fam_of_page.get(q).filter(|g| **g != k) {
                        *to.entry(g).or_default() += 1;
                    }
                }
            }
            to.into_iter().filter(|(_, c)| *c >= 3 * f.members.len()).max_by_key(|(g, c)| (*c, std::cmp::Reverse(*g))).map(|(g, _)| g).filter(|_| kept[k])
        })
        .collect();

    let mut families: Vec<Value> = old["families"].as_array().into_iter().flatten().filter(|f| f["end"] != end).cloned().collect();
    let mut found: Vec<Value> = vec![];
    let mut listings = 0;
    for (k, (f, id)) in fams.iter().zip(&ids).enumerate() {
        if !kept[k] {
            continue;
        }
        let fixed = fixed_of(id);
        let members: Vec<&(String, String)> = f.members.iter().map(|m| pages[*m]).collect();
        let listing = listing_of[k].map(|g| ids[g].clone());
        let mut list = if members.len() >= 2 && listing.is_none() { fields(&members, &lang_of) } else { vec![] };
        // Named by the navigation link whose section reaches most of the family, by far; else by the links whose
        // sections share it; else by a label that says "X name"; else by its address.
        let nav = navs.get(f.lang.as_str()).map(Vec::as_slice).unwrap_or_default();
        let reached: Vec<usize> = nav.iter().map(|(_, r)| f.members.iter().filter(|m| r.contains(m)).count()).collect();
        let mut order: Vec<usize> = (0..nav.len()).collect();
        order.sort_by(|a, b| reached[*b].cmp(&reached[*a]).then(a.cmp(b)));
        let by_nav = match order.as_slice() {
            [best, rest @ ..] if reached[*best] * 2 >= f.members.len() && rest.first().is_none_or(|second| reached[*best] >= 2 * reached[*second]) => Some(nav[*best].0.clone()),
            _ => None,
        };
        let sections: Vec<usize> = (0..nav.len()).filter(|i| reached[*i] > 0).collect();
        let union: HashSet<&usize> = sections.iter().flat_map(|i| f.members.iter().filter(|m| nav[*i].1.contains(m))).collect();
        let by_sections = (sections.len() >= 2 && union.len() * 5 >= f.members.len() * 4).then(|| sections.iter().map(|i| nav[*i].0.as_str()).collect::<Vec<_>>().join(" · "));
        let by_label = list.iter().filter_map(|x| x.name.as_deref()).find_map(|n| {
            let lower = n.to_lowercase();
            n.strip_suffix("名称").or_else(|| n.strip_suffix("名字")).or_else(|| lower.ends_with(" name").then(|| &n[..n.len() - 5])).filter(|x| !x.trim().is_empty()).map(|x| x.trim().to_string())
        });
        let names: Vec<&str> = members.iter().map(|(p, _)| p.strip_prefix(&format!("{end}/")).unwrap_or(p)).collect();
        let address = address_of(&names);
        let (mut name, mut named_by) = match (by_nav.or(by_sections), by_label) {
            (Some(n), _) => (n, "nav"),
            (None, Some(n)) => (n, "label"),
            // An address with no word of its own (`*.html`) says nothing a person would call it by.
            (None, None) if address.split(['-', '_', '/', '.', '*', '#']).all(|w| w.is_empty() || w == "html" || w == f.lang) => ("页面".to_string(), "address"),
            (None, None) => (address.clone(), "address"),
        };
        if let Some(n) = fixed["name"].as_str().filter(|n| !n.trim().is_empty()) {
            name = n.trim().to_string();
            named_by = "person";
        }
        // A person's word on a field: its name, its kind, that it is not one.
        for x in &mut list {
            let said = &fixed["fields"][&x.id];
            if let Some(n) = said["name"].as_str().filter(|n| !n.trim().is_empty()) {
                x.name = Some(n.trim().to_string());
            }
            if let Some(k) = said["kind"].as_str().and_then(|k| KINDS.into_iter().find(|x| *x == k)) {
                x.kind = k;
            }
        }
        let fields_json: Vec<Value> = list
            .iter()
            .map(|x| {
                let mut v = json!({ "id": x.id, "name": x.name, "role": x.role, "kind": x.kind, "places": x.places });
                if x.after_colon {
                    v["after_colon"] = json!(true);
                }
                if fixed["fields"][&x.id]["hidden"] == true {
                    v["hidden"] = json!(true);
                }
                v
            })
            .collect();
        let mut family = json!({ "id": id, "end": end, "lang": f.lang, "name": name, "named_by": named_by, "address": address, "signature": hex(&f.core), "fields": fields_json });
        if let Some(of) = &listing {
            family["listing_of"] = json!(of);
            listings += members.len();
        } else if fixed["hidden"] != true {
            found.push(summary_of(&family, members.len()));
        }
        if fixed["hidden"] == true {
            family["hidden"] = json!(true);
        }
        families.push(family);
    }
    families.sort_by(|a, b| (a["end"].as_str(), a["id"].as_str()).cmp(&(b["end"].as_str(), b["id"].as_str())));
    let lens = json!({
        "about": "认网站认出来的：每组页面（family）是一条规则，signature 是这组页面共同骨架的样子，fields 里每个字段的 places 是它在页面里的位置（元素一层层的路径，不是文件里的字节位置；[*] 是一组重复的东西，比如一组图片）。listing_of 写着的组是列出另一组的列表页，不是写出来的内容。corrections 是人改过的：families 里按组的 id 改名字（name）、隐藏（hidden），fields 里按字段 id 改名字、类型（kind）、隐藏；pages 里把某个页面放进某一组（写组的 id）或不放进任何一组（写空字符串）。重新认网站时只重算上面这些规则，corrections 原样留着。",
        "families": families,
        "corrections": corrections,
    });
    let in_families: usize = fams.iter().zip(&kept).filter(|(_, k)| **k).map(|(f, _)| f.members.len()).sum();
    let summary = json!({ "families": found, "listing_pages": listings, "single_pages": pages.len() - in_families, "pages": pages.len(), "ms": started.elapsed().as_millis() as u64 });
    (lens, summary)
}

/// Every picture file of a surface (`files`) with the pages (`pages`) and stylesheets that name it.
fn pictures_named(conn: &Connection, files: &[String], pages: &[Page]) -> BTreeMap<String, (BTreeSet<String>, BTreeSet<String>)> {
    let mut out: BTreeMap<String, (BTreeSet<String>, BTreeSet<String>)> = files.iter().filter(|f| is_picture(f)).map(|f| (f.clone(), Default::default())).collect();
    let urls = |css: &str| -> Vec<String> {
        let lower = css.to_ascii_lowercase();
        lower.match_indices("url(").map(|(i, _)| css[i + 4..].trim_start().trim_start_matches(['"', '\'']).split(['"', '\'', ')']).next().unwrap_or_default().trim().to_string()).collect()
    };
    let mut take = |from: &str, address: &str, css: bool| {
        if let Some(entry) = resolve(from, address).and_then(|p| out.get_mut(&p)) {
            if css { &mut entry.1 } else { &mut entry.0 }.insert(from.to_string());
        }
    };
    for (path, src) in pages {
        let t = parse(src);
        for e in t.els.iter().skip(1) {
            for (name, a, b) in &e.attrs {
                let v = &src[*a..*b];
                match name.as_str() {
                    "src" | "poster" | "href" | "content" | "data-src" => take(path, v, false),
                    "srcset" => v.split(',').filter_map(|part| part.split_whitespace().next()).for_each(|u| take(path, u, false)),
                    "style" => urls(v).iter().for_each(|u| take(path, u, false)),
                    _ => {}
                }
            }
            if e.name == "style" {
                urls(&src[e.inner.0..e.inner.1]).iter().for_each(|u| take(path, u, false));
            }
        }
    }
    for css in files.iter().filter(|f| f.ends_with(".css")) {
        if let Ok(Some(text)) = crate::site::file(conn, Mode::Preview, css) {
            urls(&text).iter().for_each(|u| take(css, u, true));
        }
    }
    out
}

/// The forms of a surface's pages, once for each target and method: every field any of them sends, in the order
/// first written.
fn forms(pages: &[Page]) -> Value {
    let mut out: Vec<Value> = vec![];
    for (path, src) in pages {
        let t = parse(src);
        for (i, e) in t.els.iter().enumerate().skip(1).filter(|(_, e)| e.name == "form") {
            let action = attr(src, e, "action").unwrap_or_default().trim().to_string();
            let method = attr(src, e, "method").unwrap_or("get").trim().to_ascii_uppercase();
            let to = if action.is_empty() { Some(path.clone()) } else { resolve(path, &action) };
            let mut fields: Vec<Value> = vec![];
            // In the order they are written: the stack holds what is still to be read, the next one on top.
            let mut stack: Vec<usize> = t.els[i].kids.iter().rev().filter_map(|k| if let Kid::El(c) = k { Some(*c) } else { None }).collect();
            while let Some(x) = stack.pop() {
                let el = &t.els[x];
                if matches!(el.name.as_str(), "input" | "select" | "textarea") {
                    let kind = if el.name == "input" { attr(src, el, "type").unwrap_or("text").to_ascii_lowercase() } else { el.name.clone() };
                    if let Some(name) = attr(src, el, "name").filter(|_| !matches!(kind.as_str(), "submit" | "button" | "reset" | "image")) {
                        fields.push(json!({ "name": name, "type": kind }));
                    }
                }
                stack.extend(el.kids.iter().rev().filter_map(|k| if let Kid::El(c) = k { Some(*c) } else { None }));
            }
            let target = to.clone().map_or(action.clone(), |t| format!("/{t}"));
            match out.iter_mut().find(|f| f["to"] == target.as_str() && f["method"] == method.as_str()) {
                Some(f) => {
                    f["pages"] = json!(f["pages"].as_u64().unwrap_or(0) + 1);
                    let list = f["fields"].as_array_mut().expect("fields are a list");
                    for x in fields {
                        if !list.iter().any(|y| y["name"] == x["name"]) {
                            list.push(x);
                        }
                    }
                }
                None => out.push(json!({ "action": format!("{method} {target}"), "to": target, "method": method, "fields": fields, "pages": 1, "elsewhere": to.is_none() })),
            }
        }
    }
    json!(out)
}

/// The site files of surface `end` as the drafts have them: every path, and the pages with their text.
fn surface(conn: &Connection, end: &str) -> Result<(Vec<String>, Vec<Page>), String> {
    let ends = crate::ends::load(conn, true);
    let all: Vec<String> = conn
        .prepare("SELECT path FROM site_files WHERE draft_deleted = 0 AND coalesce(draft, published) IS NOT NULL ORDER BY path")
        .and_then(|mut s| s.query_map([], |r| r.get::<_, String>(0)).map(|rows| rows.flatten().collect()))
        .map_err(|e| format!("读取站点文件失败：{e}"))?;
    let mine: Vec<String> = all
        .into_iter()
        .filter(|p| if end.is_empty() { crate::ends::of(&ends, p).is_none() } else { p.strip_prefix(end).is_some_and(|r| r.starts_with('/')) })
        .filter(|p| !p.split('/').any(|seg| seg.starts_with('_')))
        .collect();
    let mut pages = vec![];
    for p in mine.iter().filter(|p| p.ends_with(".html")) {
        if let Some(text) = crate::site::file(conn, Mode::Preview, p)? {
            pages.push((p.clone(), text));
        }
    }
    Ok((mine, pages))
}

/// The lens as the drafts have it; `Value::Null` when there is none. A lens that does not read as JSON is an
/// error: what a person corrected in it is never written over.
pub fn lens(conn: &Connection) -> Result<Value, String> {
    match crate::site::file(conn, Mode::Preview, LENS)? {
        None => Ok(Value::Null),
        Some(text) => serde_json::from_str(&text).map_err(|e| format!("{LENS} 读不出来（{e}）：里面有人改过的内容，这次没有重写它。改好它的 JSON 再认一次。")),
    }
}

/// Recognizes surface `end` of a wrapped site and drafts the lens (only when there is something to keep: a family,
/// or a lens already). What was found, for the person; the site's own files are only read.
pub fn run(conn: &Connection, actor: &Actor, end: &str, note: &str) -> Result<Value, String> {
    let old = lens(conn)?;
    let (files, pages) = surface(conn, end)?;
    let (new, mut summary) = recognize(end, &pages, &old);
    let has = |l: &Value| l["families"].as_array().is_some_and(|f| !f.is_empty());
    if has(&new) || !old.is_null() {
        let text = serde_json::to_string_pretty(&new).map_err(|e| e.to_string())? + "\n";
        crate::site::check_file(LENS, &text)?;
        crate::changes::stage_file(conn, actor, LENS, &text, note)?;
        summary["lens"] = json!(LENS);
    }
    let named = pictures_named(conn, &files, &pages);
    let used = named.values().filter(|(p, c)| !p.is_empty() || !c.is_empty()).count();
    summary["pictures"] = json!({ "files": named.len(), "used": used, "unused": named.len() - used });
    summary["forms"] = forms(&pages);
    Ok(summary)
}

/// `run` right after a wrap: what it found, or why it could not (never a reason for the wrap to fail: its files
/// are in by then).
pub fn after_wrap(conn: &Connection, actor: &Actor, end: &str, note: &str) -> Value {
    run(conn, actor, end, note).unwrap_or_else(|e| json!({ "error": e }))
}

/// A field's value on a page as a person reads it, from the values of its places there (`found`, in the field's
/// order): words as written out, a picture or a link as the site path it names, rich text as its markup.
fn shown(field: &Value, page: &str, found: &[(String, String, String, (usize, usize))]) -> Value {
    let kind = field["kind"].as_str().unwrap_or_default();
    let id = field["id"].as_str().unwrap_or_default();
    let mine: Vec<&(String, String, String, (usize, usize))> = found.iter().filter(|f| f.0 == id).collect();
    let address = |v: &str| resolve(page, v).map_or_else(|| json!(v), |p| json!(p));
    if kind == "pictures" {
        // The gallery's items; a page with one picture shows it alone, in the place that copies the first.
        let literal = |p: &str| field["places"].as_array().is_some_and(|ps| ps.iter().any(|x| x == p));
        let items: Vec<Value> = mine.iter().filter(|f| !literal(&f.1)).map(|f| address(&f.2)).collect();
        if !items.is_empty() {
            return json!(items);
        }
        return json!(mine.iter().take(1).map(|f| address(&f.2)).collect::<Vec<_>>());
    }
    let Some(one) = mine.iter().find(|f| f.1 == id).or(mine.first()) else { return Value::Null };
    match kind {
        "picture" | "link" => address(&one.2),
        "rich_text" => json!(one.2.trim()),
        _ => {
            let text = decode(&one.2);
            let text = if field["after_colon"] == true { after_colon(&text).to_string() } else { text };
            json!(if kind == "date" { iso_date(&text).unwrap_or(text) } else { text })
        }
    }
}

/// What was recognized on surface `end`, read from the lens as the drafts have it and applied to the pages as they
/// are now: each list (a family of pages that are written, not made from others) with its fields and its first
/// `rows` rows, every picture file with the rows and pages that use it, every form. Writes nothing.
pub fn read(conn: &Connection, end: &str, rows: usize) -> Result<Value, String> {
    let lens = lens(conn)?;
    let (files, pages) = surface(conn, end)?;
    let named = pictures_named(conn, &files, &pages);
    let mut members: BTreeMap<String, Vec<(String, Value)>> = BTreeMap::new();
    let mut others: Vec<&str> = vec![];
    let mut used_by: HashMap<String, Vec<Value>> = HashMap::new();
    let mut listing: BTreeMap<String, usize> = BTreeMap::new();
    let mut sorted: Vec<&Page> = pages.iter().collect();
    sorted.sort_by(|a, b| natural(&a.0, &b.0));
    for (path, html) in sorted {
        let Some(family) = family_of(&lens, end, path, html).filter(|f| f["hidden"] != true) else {
            others.push(path);
            continue;
        };
        let id = family["id"].as_str().unwrap_or_default().to_string();
        if family["listing_of"].is_string() {
            *listing.entry(id).or_default() += 1;
            continue;
        }
        let found = fields_in(family, html);
        let mut values = serde_json::Map::new();
        for f in family["fields"].as_array().into_iter().flatten().filter(|f| f["hidden"] != true) {
            let v = shown(f, path, &found);
            if matches!(f["kind"].as_str(), Some("picture" | "pictures")) {
                for p in v.as_array().cloned().unwrap_or_else(|| vec![v.clone()]).iter().filter_map(Value::as_str) {
                    used_by.entry(p.to_string()).or_default().push(json!({ "list": id, "page": path, "field": f["id"] }));
                }
            }
            values.insert(f["id"].as_str().unwrap_or_default().to_string(), v);
        }
        members.entry(id).or_default().push((path.clone(), Value::Object(values)));
    }
    let families: Vec<&Value> = lens["families"].as_array().into_iter().flatten().filter(|f| f["end"] == end).collect();
    let lists: Vec<Value> = families
        .iter()
        .filter_map(|f| {
            let id = f["id"].as_str()?;
            let rows_of = members.get(id)?;
            let mut list = summary_of(f, rows_of.len());
            list["rows"] = json!(rows_of.iter().take(rows).map(|(page, values)| json!({ "page": page, "values": values })).collect::<Vec<_>>());
            Some(list)
        })
        .collect();
    let listings: Vec<Value> = families
        .iter()
        .filter_map(|f| Some(json!({ "id": f["id"], "name": f["name"], "lang": f["lang"], "lists": f["listing_of"], "pages": listing.get(f["id"].as_str()?)? })))
        .collect();
    let pictures: Vec<Value> = named
        .iter()
        .take(rows)
        .map(|(path, (on, css))| json!({ "path": path, "used_by": used_by.get(path).cloned().unwrap_or_default(), "on_pages": on.len(), "pages": on.iter().take(5).collect::<Vec<_>>(), "stylesheets": css }))
        .collect();
    Ok(json!({
        "end": end,
        "lens": if lens.is_null() { Value::Null } else { json!(LENS) },
        "lists": lists,
        "listings": listings,
        "other_pages": others,
        "pictures": pictures,
        "picture_count": named.len(),
        "forms": forms(&pages),
    }))
}

/// The family a page belongs to, by the lens: where a person put it, else the family of its surface and language
/// whose skeleton it shares most of (at least `SAME`).
pub fn family_of<'a>(lens: &'a Value, end: &str, path: &str, html: &str) -> Option<&'a Value> {
    let families = lens["families"].as_array()?;
    if let Some(to) = lens["corrections"]["pages"][path].as_str() {
        return families.iter().find(|f| f["id"] == to);
    }
    let tree = parse(html);
    let (sig, lang) = (signature(&tree), lang_of_page(html, &tree));
    families
        .iter()
        .filter(|f| f["end"] == end && f["lang"].as_str().unwrap_or_default() == lang)
        .map(|f| (jaccard(&sig, &unhex(&f["signature"])), f))
        .filter(|(s, _)| *s >= SAME)
        .fold(None, |best: Option<(f64, &Value)>, (s, f)| if best.is_some_and(|(b, _)| b >= s) { best } else { Some((s, f)) })
        .map(|(_, f)| f)
}

/// Where each field of `family` lies in a page now, worked out from the page: (field id, place, value as written,
/// byte range), in the order of the field's places; a repeat (`[*]`) gives each of its items, in page order. A
/// place the page does not have is left out.
pub fn fields_in(family: &Value, html: &str) -> Vec<(String, String, String, (usize, usize))> {
    let all = places(html, &parse(html));
    let found: HashMap<&str, &Place> = all.iter().map(|p| (p.path.as_str(), p)).collect();
    let value = |p: &Place| if p.what == What::El { html[p.range.0..p.range.1].to_string() } else { p.value.clone() };
    let mut out = vec![];
    for f in family["fields"].as_array().into_iter().flatten() {
        let id = f["id"].as_str().unwrap_or_default();
        for place in f["places"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            if let Some((pre, post)) = place.split_once("[*]") {
                let mut items: Vec<(usize, &Place)> = all
                    .iter()
                    .filter_map(|p| {
                        let (n, rest) = p.path.strip_prefix(pre)?.strip_prefix('[')?.split_once(']')?;
                        (rest == post).then_some((n.parse().ok()?, p))
                    })
                    .collect();
                items.sort_by_key(|(n, _)| *n);
                out.extend(items.into_iter().map(|(_, p)| (id.to_string(), p.path.clone(), value(p), p.range)));
            } else if let Some(p) = found.get(place) {
                out.push((id.to_string(), place.to_string(), value(p), p.range));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(title: &str, body: &str) -> String {
        format!("<!doctype html><html><head><title>{title} - Shop</title></head><body><nav class=\"top\"><a href=\"index.html\">Home</a><a class=\"on\" href=\"cat-1.html\">Goods</a></nav><main>{body}</main><footer><p>Shop Ltd</p></footer></body></html>")
    }

    fn item(i: usize) -> (String, String) {
        let finish = ["Oak", "Maple", "Ash"][i % 3];
        let body = format!(
            "<h1>Widget {i}</h1><img class=\"cover\" src=\"img/w{i}.jpg\" alt=\"Widget {i}\"><table class=\"spec\"><tr><td>Model:</td><td>W-{i}0</td></tr><tr><td>Finish:</td><td>{finish}</td></tr><tr><td>Weight:</td><td>{}</td></tr></table><p class=\"lead\">About it:</p><div class=\"body\">{}</div>",
            100 + i,
            if i.is_multiple_of(2) { format!("<p>Text {i}.</p>") } else { format!("<p>Text {i}.</p><p>More.</p><img src=\"img/d{i}.jpg\">") }
        );
        (format!("item-{i}.html"), page(&format!("Widget {i}"), &body))
    }

    #[test]
    fn a_family_and_its_fields_are_found_and_named_from_the_page() {
        let pages: Vec<(String, String)> = (1..=12).map(item).chain([("index.html".to_string(), page("Home", "<p>Welcome</p>"))]).collect();
        let (lens, summary) = recognize("", &pages, &Value::Null);
        let fam = &lens["families"][0];
        assert_eq!(summary["families"][0]["pages"], 12, "{summary}");
        assert_eq!(fam["address"], "item-#.html");
        let by = |name: &str| fam["fields"].as_array().unwrap().iter().find(|f| f["name"] == name).cloned().unwrap_or_else(|| panic!("{name}: {fam:#}"));
        assert_eq!(by("Model")["kind"], "text");
        assert_eq!(by("Finish")["kind"], "choice");
        assert_eq!(by("Weight")["kind"], "number");
        assert_eq!(by("About it")["kind"], "rich_text");
        // The name is in four places: the title, the heading, the picture's words and nowhere else as a label.
        let title = fam["fields"].as_array().unwrap().iter().find(|f| f["role"] == "title").unwrap();
        assert_eq!(title["places"].as_array().unwrap().len(), 3, "{title}");
        assert!(fam["fields"].as_array().unwrap().iter().any(|f| f["kind"] == "picture"));
        // The navigation's state class makes no field.
        assert!(!fam["fields"].to_string().contains("nav"), "{fam:#}");
    }

    #[test]
    fn a_page_is_read_leniently_and_its_places_are_its_own_bytes() {
        let src = "<ul><li>one<li><b>two</b></ul><p>a<div>b</div><img src='x.png'><svg><g><text>z</text></g></svg>";
        let t = parse(src);
        let ps = places(src, &t);
        let at = |path: &str| ps.iter().find(|p| p.path == path).unwrap_or_else(|| panic!("{path}: {:?}", ps.iter().map(|p| &p.path).collect::<Vec<_>>()));
        assert_eq!(&src[at("/ul[1]/li[1]/#1").range.0..at("/ul[1]/li[1]/#1").range.1], "one");
        assert_eq!(at("/ul[1]/li[2]/b[1]/#1").value, "two");
        assert_eq!(at("/div[1]/#1").value, "b");
        assert_eq!(at("/img[1]@src").value, "x.png");
        assert!(ps.iter().all(|p| !p.path.contains("/g[")), "an svg's inside is not read");
        // Cut off anywhere, a page is still read: a tag, a quote, a comment or a character left open.
        let src = "<p class='a'>é<a title=\"中文\" href=x>ü</a><!-- ö --><script>let s = '<b>';</script><textarea>ß</textarea><br/><img alt=中>";
        for at in (0..=src.len()).filter(|&at| src.is_char_boundary(at)) {
            let t = parse(&src[..at]);
            let _ = (places(&src[..at], &t), signature(&t));
        }
    }

    #[test]
    fn dates_numbers_and_addresses() {
        assert_eq!(iso_date("2024年5月7日").as_deref(), Some("2024-05-07"));
        assert_eq!(iso_date("2024/5/7 9:30").as_deref(), Some("2024-05-07 09:30"));
        assert_eq!(iso_date("May 7"), None);
        assert!(is_date("2024-03-05") && is_date("2024年3月5日") && is_date("2024/03/05 10:20") && !is_date("2024") && !is_date("W-10"));
        assert!(is_number("1,200.50") && is_number("¥ 90".replace(' ', "").as_str()) && !is_number("W-10") && !is_number(""));
        assert_eq!(resolve("a/b.html", "../img/x.jpg?v=1").as_deref(), Some("img/x.jpg"));
        assert_eq!(resolve("a/b.html", "/c/").as_deref(), Some("c/index.html"));
        assert_eq!(resolve("a/b.html", "https://x.example/y.jpg"), None);
        assert_eq!(address_of(&["item-1-12-1.html", "item-2-3-1.html"]), "item-#-#-#.html");
    }
}
