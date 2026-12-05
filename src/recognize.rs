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
use std::rc::Rc;

/// Where the lens is kept: among the system's own back-end files, drafted like them.
pub const LENS: &str = "_server/lens.json";

/// How the last recognizing of each surface behind a wrap ended (`last_run`), kept over a restart.
pub const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS recognize_runs(surface TEXT PRIMARY KEY, outcome TEXT NOT NULL);";

/// The print of what recognizing reads on surface `end` (read with `with`, a connection at a time): the same
/// while nothing it reads changes, whatever writes it. For now the files themselves, hashed: their paths, and the
/// texts of the pages, the stylesheets and the lens, so every page is read; the counter of what the drafts change
/// takes its place once it is in, and reading what was recognized then reads no page but those of its rows. A
/// picture's bytes are not in it: nothing recognized reads them.
fn print_of(with: &dyn Fn(&mut Reading), end: &str) -> Result<u64, String> {
    let mut input = Err(String::new());
    with(&mut |c| input = gather(c, end));
    let input = input?;
    let mut h = fnv(FNV, end.as_bytes());
    for f in &input.files {
        h = fnv(fnv(h, b"\0"), f.as_bytes());
    }
    let pages: Vec<&str> = input.pages.iter().map(String::as_str).collect();
    Texts::Rows(with).each(&pages, &mut |k, s| {
        h = fnv(fnv(fnv(h, b"\0"), pages[k].as_bytes()), s.as_bytes());
        true
    })?;
    for (p, s) in &input.css {
        h = fnv(fnv(fnv(h, b"\0"), p.as_bytes()), s.as_bytes());
    }
    Ok(fnv(fnv(h, b"\0"), input.lens_text.as_deref().unwrap_or_default().as_bytes()))
}
/// Pages whose own parts (their skeleton less their language's frame, `frame_of`) share this much (Jaccard over
/// element paths) are one family: so how large a frame two page types share decides nothing. Swept on the generated
/// exports (small, large, huge) with the same rule written apart: from 0.4 to 0.8 the families are those the whole
/// skeleton gave, but for the about, thanks and 404 pages, which part; at 0.36 and below the news pages join the
/// products (9 of a news page's 10 own parts are a product page's, 25 in all).
const SAME: f64 = 0.5;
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
/// Elements nested deeper than this are read as if written inside the deepest one open: no page a person reads
/// nests this deep, and every walk over a page stays this shallow.
const MAX_DEPTH: usize = 128;
/// A page has at most this many elements read: what follows is one text of the element it is in.
// ponytail: a page of more elements is read in part; read it in pieces if a site really has such pages.
const MAX_ELEMENTS: usize = 200_000;
/// The places of a page hold at most this many bytes (paths and values): what follows is not read for fields.
const MAX_PLACES: usize = 4 << 20;
/// A family's fields are worked out from at most this many of its pages, spread over all of them…
const SAMPLE: usize = 1000;
/// …and from no more than this many bytes of their places.
const SAMPLE_BYTES: usize = 64 << 20;
/// A family has at most this many places worth a field, in page order: the rest are not looked at.
const MAX_FIELDS: usize = 1000;
/// The top navigation is its first this many links.
const MAX_NAV: usize = 200;
/// The languages recognizing keeps apart, each with its home page: the first met.
pub const MAX_LANGS: usize = 64;
/// The words of at most this many links and filter entries are kept, each this long at most: what tells a value
/// that has a page of its own (`kind_of`).
const MAX_WORDS: usize = 100_000;
const WORD_CHARS: usize = 80;
/// A family keeps this many of its pages in the lens, which its id follows from one recognizing to the next.
const SAMPLE_PAGES: usize = 5;
/// The titles of a language's pages read for the site's name they end with (`title_suffix`): about this many, spread
/// over its pages (`Titles`)…
const TITLES: usize = 1000;
/// …each by its last this many characters, where a site's name is.
const TITLE_CHARS: usize = 100;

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

/// What an element is, for its family and its places: its tag and its classes but those that say a state, hold a
/// number (`post-12`, `col-6`) or sit on `<html>` and `<body>`, where a page names itself (`p-teapot`).
fn class_key(name: &str, class: &str) -> String {
    let own = matches!(name, "html" | "body");
    let mut classes: Vec<&str> = class.split_whitespace().filter(|c| !own && !STATE.contains(&c.to_ascii_lowercase().as_str()) && !c.bytes().any(|b| b.is_ascii_digit())).collect();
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
    // An attribute written twice is what a browser reads it as: the first.
    if out.len() > 1 {
        let mut seen = HashSet::new();
        out.retain(|(name, _, _)| seen.insert(name.clone()));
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
            let a = from + s.len().saturating_sub(s.trim_start().len());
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
            if els.len() >= MAX_ELEMENTS {
                break;
            }
            push_text(&mut els, &open, text, i);
            let name_end = (i + 1..b.len()).find(|&k| b[k].is_ascii_whitespace() || b[k] == b'/' || b[k] == b'>').unwrap_or(b.len());
            let name = lower[i + 1..name_end].to_string();
            let end = tag_end(b, name_end);
            // A tag cut off by the end of the file has no `>` to leave out (and its last byte may be inside a character).
            let to = if end > name_end && b[end.saturating_sub(1)] == b'>' { end.saturating_sub(1) } else { end };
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
            } else if !VOID.contains(&name.as_str()) && !src[..end].ends_with("/>") && open.len() <= MAX_DEPTH {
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

/// What a family is told by: the element paths of a page, positions left out, hashed (32 bits of each are enough
/// to tell a site's paths apart, and keep the lens small) and sorted.
fn signature(t: &Tree) -> Vec<u64> {
    let mut hashes = vec![FNV; t.els.len()];
    let mut out = Vec::with_capacity(t.els.len());
    for (i, e) in t.els.iter().enumerate().skip(1) {
        let h = fnv(fnv(hashes[e.parent], b"/"), e.key.as_bytes());
        hashes[i] = h;
        out.push(h >> 32);
    }
    out.sort_unstable();
    out.dedup();
    out
}

fn attr<'a>(src: &'a str, e: &El, name: &str) -> Option<&'a str> {
    e.attrs.iter().find(|a| a.0 == name).map(|a| &src[a.1..a.2])
}

/// Every place of a page, in the order they are written, each by its path: as many as `MAX_PLACES` holds.
fn places(src: &str, t: &Tree) -> Vec<Place> {
    // Recursive, as deep as the page is: `parse` keeps that at `MAX_DEPTH`.
    fn walk(src: &str, t: &Tree, at: usize, prefix: &str, out: &mut Vec<Place>, left: &mut usize) {
        fn push(out: &mut Vec<Place>, left: &mut usize, p: Place) {
            *left = left.saturating_sub(p.path.len() + p.value.len());
            out.push(p);
        }
        let mut seen: HashMap<&str, usize> = HashMap::new();
        for kid in &t.els[at].kids {
            if *left == 0 {
                return;
            }
            match kid {
                Kid::Text(a, b) => {
                    let n = seen.entry("#").or_default();
                    *n += 1;
                    push(out, left, Place { path: format!("{prefix}/#{n}"), what: What::Text, value: src[*a..*b].to_string(), range: (*a, *b) });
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
                            push(out, left, Place { path: format!("{path}@{name}"), what: What::Attr, value: src[*a..*b].to_string(), range: (*a, *b) });
                        }
                    }
                    let held: Vec<&str> = el.kids.iter().map(|k| if let Kid::El(c) = k { t.els[*c].key.as_str() } else { "#" }).collect();
                    push(out, left, Place { path: path.clone(), what: What::El, value: held.join("|"), range: el.inner });
                    walk(src, t, *e, &path, out, left);
                }
            }
        }
    }
    let (mut out, mut left) = (vec![], MAX_PLACES);
    walk(src, t, 0, "", &mut out, &mut left);
    out
}

/// How many parts two sorted skeletons share.
fn both(a: &[u64], b: &[u64]) -> usize {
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
    both
}

fn jaccard(a: &[u64], b: &[u64]) -> f64 {
    let both = both(a, b);
    let all = (a.len() + b.len()).saturating_sub(both);
    if all == 0 { 1.0 } else { both as f64 / all as f64 }
}

/// The parts of sorted `a` not in sorted `b`.
fn minus(a: &[u64], b: &[u64]) -> Vec<u64> {
    a.iter().filter(|h| b.binary_search(h).is_err()).copied().collect()
}

/// The frame of a language's pages (`idx`): the parts of its home page's skeleton (`home`) that at least half of them
/// have. A home page that is not one is no frame at all.
fn frame_of(sigs: &[&[u64]], idx: &[usize], home: &[u64]) -> Vec<u64> {
    let mut count = vec![0usize; home.len()];
    for &i in idx {
        for h in sigs[i] {
            if let Ok(k) = home.binary_search(h) {
                count[k] += 1;
            }
        }
    }
    home.iter().zip(&count).filter(|(_, c)| **c * 2 >= idx.len()).map(|(h, _)| *h).collect()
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
    let mut len = first.len();
    for v in vals {
        len = first.as_bytes()[..len].iter().zip(v.as_bytes()).take_while(|(a, b)| a == b).count();
    }
    while !first.is_char_boundary(len) {
        len = len.saturating_sub(1);
    }
    let prefix = &first[..len];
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
pub fn role_word(role: &str) -> &'static str {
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
    /// The values seen, when they are a few that repeat (`few_values`): a choice's, or a text's to suggest.
    values: Vec<String>,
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

/// The fields of one family (`all`, all in one language): the places of its skeleton whose values differ between
/// its pages, worked out from `SAMPLE` of them at most. `lang_of` tells each page's language, so a link to this page
/// in another language is not a field. `None` when `stop` said to stop first.
fn fields<'l>(all: &[&str], texts: &Texts, lang_of: &dyn Fn(&str) -> Option<&'l str>, files: &Files, words: &HashSet<String>, stop: &dyn Fn() -> bool) -> Result<Option<Vec<Field>>, String> {
    let members: HashSet<&str> = all.iter().copied().collect();
    // Spread over the whole family; every page of a smaller one.
    let take = all.len().min(SAMPLE);
    let sample: Vec<&str> = (0..take).map(|k| all[k * all.len() / take]).collect();
    let mut pages: Vec<&str> = Vec::with_capacity(take);
    let mut count: HashMap<String, usize> = HashMap::new();
    let mut what: HashMap<String, What> = HashMap::new();
    let mut values: HashMap<String, HashMap<String, usize>> = HashMap::new();
    let mut rank: HashMap<String, f64> = HashMap::new();
    let mut per: Vec<HashMap<String, String>> = Vec::with_capacity(take);
    let (mut bytes, mut stopped) = (0usize, false);
    texts.each(&sample, &mut |k, src| {
        if stop() {
            stopped = true;
            return false;
        }
        if bytes > SAMPLE_BYTES {
            return false;
        }
        pages.push(sample[k]);
        let mut last = -1.0f64;
        let mut mine = HashMap::new();
        for p in places(src, &parse(src)) {
            // A path written twice in one page (a class with a slash in it, say) is one place of it.
            if mine.contains_key(&p.path) {
                continue;
            }
            bytes += p.path.len() + p.value.len();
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
        true
    })?;
    if stopped {
        return Ok(None);
    }
    let n = pages.len();
    // The share of pages its most common value covers; a page without the place counts as an empty value.
    let top = |p: &str| {
        let v = &values[p];
        let missing = n.saturating_sub(count[p]);
        let empty = v.get("").copied().unwrap_or(0) + missing;
        v.iter().filter(|(k, _)| !k.is_empty()).map(|(_, c)| *c).chain([empty]).max().unwrap_or(0) as f64 / n as f64
    };
    let constant = |p: &str| top(p) >= CONSTANT;
    let mut common: Vec<&String> = count.iter().filter(|(_, c)| **c as f64 >= COMMON * n as f64).map(|(p, _)| p).collect();
    common.sort_by(|a, b| rank[*a].total_cmp(&rank[*b]).then_with(|| a.cmp(b)));
    let mut varying_text: Vec<&String> = count.keys().filter(|p| what[*p] == What::Text && !constant(p)).collect();
    varying_text.sort_unstable();
    // In path order, what is inside an element follows it at once.
    let words_below = |el: &str| {
        let inside = format!("{el}/");
        varying_text.get(varying_text.partition_point(|v| v.as_str() < inside.as_str())).is_some_and(|v| v.starts_with(&inside))
    };
    let under = |p: &str, els: &[String]| els.iter().any(|r| p.strip_prefix(r.as_str()).is_some_and(|rest| rest.starts_with(['/', '@'])));

    // Rich text: an element whose words differ from page to page and whose make-up does too, or that is prose
    // (mostly paragraphs). Nothing inside it is a field of its own.
    let mut rich: Vec<String> = vec![];
    for p in common.iter().filter(|p| what[**p] == What::El) {
        if rich.len() >= MAX_FIELDS || under(p, &rich) || !words_below(p) {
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
        // The items of a gallery are near its pictures: the last few numbers of the path, never all of a deep one.
        let numbered: Vec<(usize, usize)> = p.match_indices('[').filter_map(|(i, _)| Some((i, p[i..].find(']').map(|c| i + c)?))).filter(|(i, close)| p[i + 1..*close].parse::<usize>().is_ok()).collect();
        for (i, close) in numbered.into_iter().rev().take(8) {
            patterns.entry(format!("{}[*]{}", &p[..i], &p[close + 1..])).or_default().insert(p);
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
        if found.len() < MAX_FIELDS {
            found.push(Cand { path: p.clone(), name: named(&label, p), repeat: false });
        }
    }
    found.extend(repeats_left.into_iter().map(|(_, r)| Cand { name: None, path: r, repeat: true }));

    // Each place's value on each page: the first picture of a repeat, what follows a label written into the text.
    let path_of = |m: usize| pages[m];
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
        .map(|(c, vals)| if c.repeat { "pictures" } else { kind_of(&c.path, what[&c.path], vals, n, words) })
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
            let targets: Vec<(usize, String)> = vals.iter().enumerate().filter_map(|(m, v)| Some((m, resolve(files, path_of(m), v.as_ref()?)?))).collect();
            let share = |f: &dyn Fn(usize, &str) -> bool| !targets.is_empty() && targets.iter().filter(|(m, t)| f(*m, t)).count() as f64 >= SAME_VALUE * targets.len() as f64;
            share(&|m, t| lang_of(t).is_some_and(|l| Some(l) != lang_of(path_of(m)))) || share(&|m, t| t != path_of(m) && members.contains(t))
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
            let both: Vec<bool> = (0..n).filter_map(|m| Some(reach(files, path_of(m), table[i][m].as_ref()?)? == reach(files, path_of(m), table[j][m].as_ref()?)?)).collect();
            if !both.is_empty() && both.iter().filter(|s| **s).count() as f64 >= SAME_VALUE * both.len() as f64 {
                copies.entry(i).or_default().push(j);
                taken[j] = true;
            }
        }
    }
    // Each place's words on each page as compared, when it has any.
    let bares: Vec<Vec<Option<String>>> = table.iter().map(|vals| vals.iter().map(|v| v.as_deref().map(bare).filter(|b| !b.is_empty())).collect()).collect();
    for i in 0..found.len() {
        if stop() {
            return Ok(None);
        }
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
                // Given up as soon as too many pages differ for it to be one field, however the rest compare.
                let (mut both, mut same, mut differ) = (0usize, 0usize, 0usize);
                for (a, b) in bares[i].iter().zip(&bares[j]) {
                    let (Some(a), Some(b)) = (a, b) else { continue };
                    both += 1;
                    if a == b || a.starts_with(b.as_str()) || b.starts_with(a.as_str()) {
                        same += 1;
                    } else {
                        differ += 1;
                        if differ as f64 > (1.0 - SAME_VALUE) * n as f64 + 1.0 {
                            break;
                        }
                    }
                }
                if both >= 2 && same as f64 >= SAME_VALUE * both as f64 {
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
            values: if matches!(kind, "text" | "choice") { few_values(&table[i], n).unwrap_or_default() } else { vec![] },
        });
    }
    Ok(Some(out))
}

/// The words right before a place in the same row or box (`Size:` in the cell before, `<span>Size:</span>` inside
/// it), when they are short.
fn named(label: &Option<(String, String)>, path: &str) -> Option<String> {
    let (at, words) = label.as_ref()?;
    let (field, holder) = (element_of(path), parent_of(element_of(path)));
    let near = [field, holder];
    (near.contains(&element_of(at)) || near.contains(&parent_of(element_of(at)))).then(|| words.clone())
}

/// A link's or a value's words as compared: written out, spaces made one, lower case.
fn word(s: &str) -> String {
    decode(s).split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// The values a place holds on a family's pages (`vals`, of `n` pages) when they are a few that repeat: each one
/// once, in the order a person counts.
fn few_values(vals: &[Option<String>], n: usize) -> Option<Vec<String>> {
    let filled: BTreeSet<String> = vals.iter().flatten().map(|v| decode(v).trim().to_string()).filter(|v| !v.is_empty()).collect();
    if n < 8 || filled.len() < 2 || filled.len() > 12 || filled.len() * 4 > n || filled.iter().all(|v| is_number(v) || is_date(v)) {
        return None;
    }
    let mut out: Vec<String> = filled.into_iter().collect();
    out.sort_by(|a, b| natural(a, b));
    Some(out)
}

/// A place's kind, from its values (`vals`, on `n` pages). A few values that repeat are a fixed choice only when
/// the site shows them as a closed set: each is the words of a link to a page of the site or of a filter entry
/// (`words`). Pages show which values there are, never that others are not allowed; so a few values without pages
/// of their own are text, their values kept to suggest.
fn kind_of(path: &str, what: What, vals: &[Option<String>], n: usize, words: &HashSet<String>) -> &'static str {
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
    if few_values(vals, n).is_some_and(|v| v.iter().all(|v| words.contains(&word(v)))) {
        return "choice";
    }
    if filled.iter().any(|v| v.chars().count() > LONG) { "long_text" } else { "text" }
}

// ---- links, names, pictures, forms ----

/// The files of a surface, for what an address names: the surface (`""` for the site itself) and its paths.
struct Files<'a> {
    end: &'a str,
    paths: HashSet<&'a str>,
}

impl<'a> Files<'a> {
    fn of(end: &'a str, paths: impl Iterator<Item = &'a str>) -> Files<'a> {
        Files { end, paths: paths.collect() }
    }

    fn has(&self, path: &str) -> bool {
        self.paths.contains(path)
    }
}

/// Where an address a page names leads, as a path from the site's root (no leading slash), seen from the page at
/// `from`; `None` when it is elsewhere or climbs out of the site. In a surface, an address from the root leads into
/// the surface's folder when the surface has what it names, as serving moves it there (`pages::Under`); else it is
/// the site's (a back end's address, say).
fn reach(files: &Files, from: &str, address: &str) -> Option<String> {
    let a = address.trim();
    let a = a.split(['#', '?']).next().unwrap_or_default();
    if a.is_empty() || a.starts_with("//") || a.contains(':') {
        return None;
    }
    let rooted = a.starts_with('/');
    let mut parts: Vec<&str> = if rooted { vec![] } else { from.split('/').collect() };
    if !rooted {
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
    let mut path = parts.join("/");
    if a.ends_with('/') && !path.is_empty() {
        path.push('/');
    }
    if rooted && !files.end.is_empty() {
        let inside = format!("{}/{path}", files.end);
        if crate::pages::candidates(&inside).iter().any(|c| files.has(c)) {
            return Some(inside);
        }
    }
    Some(path)
}

/// The file of the surface an address names (`reach`): itself, or for a page's address without an extension its
/// `.html` or its folder's `index.html`, as serving looks (`pages::candidates`). `None` when no file answers it.
fn resolve(files: &Files, from: &str, address: &str) -> Option<String> {
    crate::pages::candidates(&reach(files, from, address)?).into_iter().find(|c| files.has(c))
}

/// The links of the top navigation (`MAX_NAV` of them at most): inside `<nav>`, or a box whose class or id says it
/// is a nav or a menu.
fn nav_links(src: &str, t: &Tree, from: &str, files: &Files) -> Vec<(String, String)> {
    let navish = |e: &El| e.name == "nav" || ["class", "id"].iter().any(|a| attr(src, e, a).is_some_and(|v| { let v = v.to_ascii_lowercase(); v.contains("nav") || v.contains("menu") }));
    let (mut out, mut seen) = (vec![], HashSet::new());
    for (i, e) in t.els.iter().enumerate().skip(1).filter(|(_, e)| e.name == "a") {
        if out.len() >= MAX_NAV {
            break;
        }
        let mut up = e.parent;
        let mut inside = false;
        while up != 0 {
            if navish(&t.els[up]) {
                inside = true;
                break;
            }
            up = t.els[up].parent;
        }
        if !inside {
            continue;
        }
        let words: String = text_of(src, t, i).chars().take(TITLE_CHARS).collect();
        if let (false, Some(to)) = (words.is_empty(), attr(src, e, "href").and_then(|h| resolve(files, from, h))) {
            if seen.insert(to.clone()) {
                out.push((to, words));
            }
        }
    }
    out
}

/// The words inside element `at`. Recursive, as deep as the page is: `parse` keeps that at `MAX_DEPTH`.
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
    let most = counts.into_iter().max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(a.0)));
    match most {
        // One page's address does not stand for many pages that share no address: their pattern, else their folder.
        Some((s, n)) if n * 2 >= shapes.len() => s.to_string(),
        _ if alike && !split.is_empty() => (0..split[0].len()).map(|i| if split.iter().all(|t| t[i] == split[0][i]) { split[0][i].as_str() } else { "*" }).collect(),
        _ => {
            let dir = members.iter().map(|m| parent_of(m)).reduce(|a, b| if a == b { a } else { "" }).unwrap_or_default();
            let ext = members.iter().map(|m| m.rsplit_once('.').map_or("", |(_, e)| e)).reduce(|a, b| if a == b { a } else { "" }).unwrap_or_default();
            format!("{}*{}", if dir.is_empty() { String::new() } else { format!("{dir}/") }, if ext.is_empty() { String::new() } else { format!(".{ext}") })
        }
    }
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

/// A page's language, from `<html lang>`: its first part, lower case (`zh-CN` is `zh`); "" when it says none or
/// what it says is no language tag (one to eight letters).
fn lang_of_page(src: &str, t: &Tree) -> String {
    let l = t.els.iter().find(|e| e.name == "html").and_then(|e| attr(src, e, "lang")).and_then(|l| l.trim().split(['-', '_']).next()).unwrap_or_default();
    if (1..=8).contains(&l.len()) && l.bytes().all(|b| b.is_ascii_alphabetic()) { l.to_ascii_lowercase() } else { String::new() }
}

// ---- the whole surface ----

struct Family {
    /// The skeleton of its first pages: one copy, theirs.
    core: Rc<[u64]>,
    members: Vec<usize>,
    lang: String,
    /// The pages of their own a language's navigation links to (`nav_pages`), named by their pages, not their
    /// skeleton.
    nav: bool,
}

/// Which parts of a skeleton to look its family up by. Two skeletons that share `SAME` of all their parts share
/// one of the first parts of each, the parts ordered from the rarest (prefix filtering): so a skeleton is compared
/// only with those that share one of its first parts, and finds what comparing it with every one would find.
struct Rare(HashMap<u64, usize>);

impl Rare {
    /// Each skeleton counted once with how many have it (pages of one kind mostly share one); the parts of those only
    /// one has, from one sorted list, so no map of every part is held. A part only one skeleton has is left out: it
    /// counts as none, still before every part two or more have, and any one order of the parts does (the first
    /// parts of two skeletons that share `SAME` meet in every order).
    fn of<'a>(sigs: impl Iterator<Item = &'a [u64]>) -> Rare {
        let mut times: HashMap<&[u64], usize> = HashMap::new();
        for s in sigs {
            *times.entry(s).or_default() += 1;
        }
        let (mut once, mut counts): (Vec<u64>, HashMap<u64, usize>) = (vec![], HashMap::new());
        for (s, n) in times {
            match n {
                1 => once.extend_from_slice(s),
                _ => s.iter().for_each(|h| *counts.entry(*h).or_default() += n),
            }
        }
        once.sort_unstable();
        for run in once.chunk_by(|a, b| a == b) {
            if run.len() >= 2 || counts.contains_key(&run[0]) {
                *counts.entry(run[0]).or_default() += run.len();
            }
        }
        Rare(counts)
    }

    /// The first parts of `sig`, the rarest first; a skeleton of no parts is looked up by one that stands for none.
    fn first(&self, sig: &[u64]) -> Vec<u64> {
        if sig.is_empty() {
            return vec![u64::MAX];
        }
        let mut parts = sig.to_vec();
        parts.sort_unstable_by_key(|h| (self.0.get(h).copied().unwrap_or(0), *h));
        // How many parts a skeleton of its family shares with it at least: never more, so none is missed.
        let shared = (SAME * parts.len() as f64 - 1e-9).ceil().max(0.0) as usize;
        parts.truncate(parts.len().saturating_sub(shared).saturating_add(1));
        parts
    }
}

/// Skeletons by their first parts (`Rare::first`), each by its number.
#[derive(Default)]
struct Index(HashMap<u64, Under>);

/// The skeletons put in under one part: most parts are rare, and one number is held without a list of its own.
enum Under {
    One(u32),
    Many(Vec<u32>),
}

impl Index {
    fn put(&mut self, rare: &Rare, sig: &[u64], at: usize) {
        for h in rare.first(sig) {
            match self.0.get_mut(&h) {
                None => {
                    self.0.insert(h, Under::One(at as u32));
                }
                Some(Under::One(x)) => {
                    let x = *x;
                    self.0.insert(h, Under::Many(vec![x, at as u32]));
                }
                Some(Under::Many(v)) => v.push(at as u32),
            }
        }
    }

    /// The skeletons put in that may share `SAME` of their parts with `sig`, in the order they were put in.
    fn near(&self, rare: &Rare, sig: &[u64]) -> Vec<usize> {
        let mut out: Vec<usize> = rare
            .first(sig)
            .iter()
            .filter_map(|h| self.0.get(h))
            .flat_map(|u| match u {
                Under::One(x) => std::slice::from_ref(x),
                Under::Many(v) => v.as_slice(),
            })
            .map(|x| *x as usize)
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }
}

/// The best of `(share, what)` that are at least `SAME`: the first of the largest.
fn best<T>(found: impl Iterator<Item = (f64, T)>) -> Option<T> {
    found.filter(|(s, _)| *s >= SAME).fold(None, |best: Option<(f64, T)>, (s, t)| if best.as_ref().is_some_and(|(b, _)| *b >= s) { best } else { Some((s, t)) }).map(|(_, t)| t)
}

/// Groups the pages `idx` (in path order) into families: pages with one signature first, then those groups, the
/// largest first, joining the family they share most of their skeleton with. The same pages always give the same
/// families. `None` when `stop` said to stop first.
fn group(facts: &[Facts], idx: &[usize], lang: &str, rare: &Rare, stop: &dyn Fn() -> bool) -> Option<Vec<Family>> {
    let mut by: HashMap<&[u64], Vec<usize>> = HashMap::new();
    for &i in idx {
        by.entry(&*facts[i].sig).or_default().push(i);
    }
    let mut groups: Vec<(&[u64], Vec<usize>)> = by.into_iter().collect();
    groups.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then(a.1[0].cmp(&b.1[0])));
    let (mut fams, mut index): (Vec<Family>, Index) = (vec![], Index::default());
    for (sig, members) in groups {
        if stop() {
            return None;
        }
        match best(index.near(rare, sig).into_iter().map(|k| (jaccard(sig, &fams[k].core), k))) {
            Some(k) => fams[k].members.extend(members),
            None => {
                index.put(rare, sig, fams.len());
                fams.push(Family { core: facts[members[0]].sig.clone(), members, lang: lang.to_string(), nav: false });
            }
        }
    }
    for f in &mut fams {
        f.members.sort_unstable();
    }
    Some(fams)
}

/// A signature as the lens keeps it: one line of hex hashes, so a person reading the file scrolls past it at once.
fn hex(sig: &[u64]) -> Value {
    json!(sig.iter().map(|h| format!("{h:08x}")).collect::<Vec<_>>().join(" "))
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

/// What one reading of a page gives recognizing, so that neither its text nor its tree is kept: its skeleton (one
/// copy of each, `Shapes`), its language, the pages it links to (by their number).
struct Facts {
    sig: Rc<[u64]>,
    lang: String,
    links: Vec<u32>,
}

/// The number of each of a surface's pages: its place among their paths, sorted. Looked up, not held twice.
struct At<'a>(&'a [&'a str]);

impl At<'_> {
    fn get(&self, path: &str) -> Option<usize> {
        self.0.binary_search(&path).ok()
    }
}

/// One copy of each skeleton, shared by the pages that have it: the pages of one kind mostly have one.
#[derive(Default)]
struct Shapes(HashSet<Rc<[u64]>>);

impl Shapes {
    fn of(&mut self, sig: Vec<u64>) -> Rc<[u64]> {
        if let Some(s) = self.0.get(sig.as_slice()) {
            return s.clone();
        }
        let s: Rc<[u64]> = sig.into();
        self.0.insert(s.clone());
        s
    }
}

/// Where the texts of a surface's pages are read from: the database, on a connection taken for a few pages at a time
/// so that no reader is held for long (`Rows`), or pages held already (`Held`, for `recognize`). No page's text is
/// kept longer than it is worked on.
enum Texts<'a> {
    Rows(&'a dyn Fn(&mut Reading)),
    Held(HashMap<&'a str, &'a str>),
}

/// What is done with a connection to the database.
type Reading<'a> = dyn FnMut(&Connection) + 'a;

/// Pages read on one connection at most.
const AT_ONCE: usize = 200;

impl Texts<'_> {
    /// Calls `f` with each of `paths` (its number there) and its text, in their order, until `f` says to stop
    /// (`false`). A page that is not there any more reads as empty: pages read on different connections may be of
    /// different moments.
    fn each(&self, paths: &[&str], f: &mut dyn FnMut(usize, &str) -> bool) -> Result<(), String> {
        match self {
            Texts::Held(held) => {
                for (k, p) in paths.iter().enumerate() {
                    if !f(k, held.get(p).copied().unwrap_or_default()) {
                        break;
                    }
                }
                Ok(())
            }
            Texts::Rows(with) => {
                let (mut out, mut go) = (Ok(()), true);
                for (c, few) in paths.chunks(AT_ONCE).enumerate() {
                    with(&mut |conn| {
                        for (k, p) in few.iter().enumerate() {
                            READ.with(|n| n.set(n.get() + 1));
                            match crate::site::file(conn, Mode::Preview, p) {
                                Ok(text) => go = f(c * AT_ONCE + k, text.as_deref().unwrap_or_default()),
                                Err(e) => (out, go) = (Err(e), false),
                            }
                            if !go {
                                break;
                            }
                        }
                    });
                    if !go {
                        break;
                    }
                }
                out
            }
        }
    }
}

thread_local! {
    static READ: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// How many pages recognizing and reading what was recognized have read on this thread so far: for measuring what
/// a read costs.
pub fn pages_read() -> u64 {
    READ.with(std::cell::Cell::get)
}

/// A set of page numbers, a bit each.
struct Bits(Vec<u64>);

impl Bits {
    fn of(n: usize) -> Bits {
        Bits(vec![0; n.div_ceil(64)])
    }

    /// Puts `i` in; whether it was not in already.
    fn insert(&mut self, i: usize) -> bool {
        let (w, b) = (i / 64, 1u64 << (i % 64));
        let new = self.0[w] & b == 0;
        self.0[w] |= b;
        new
    }

    fn contains(&self, i: usize) -> bool {
        self.0[i / 64] & (1u64 << (i % 64)) != 0
    }
}

/// The home page of a language, as the pages are read: the shallowest `index.html`, else its first page (depth
/// `usize::MAX`), with its top navigation.
type Home = (usize, usize, Vec<(String, String)>);

/// Recognizes the pages of surface `end` (`pages`: path and text, the surface's own `.html` files) against the
/// lens as it was (`old`, `Value::Null` for none): the lens as it is now (this surface's families recognized
/// afresh, every other surface's and every correction kept) and what was found, for the person.
///
/// Pages in different languages (`<html lang>`) are never one family: what stays the same in one language (the
/// words that name a field) differs in the other.
pub fn recognize(end: &str, pages: &[(String, String)], old: &Value) -> (Value, Value) {
    let files: Vec<String> = pages.iter().map(|(p, _)| p.clone()).collect();
    let input = Input { end: end.to_string(), pages: files.clone(), files, css: vec![], lens_text: None, lens: old.clone() };
    let texts = Texts::Held(pages.iter().map(|(p, t)| (p.as_str(), t.as_str())).collect());
    work(&input, &texts, &|| false).ok().flatten().unwrap_or_default()
}

/// The words of the links to the site's own files on a page, and of the entries of its filters (a form that asks
/// with GET): each a value that has a page of its own (`kind_of`). `MAX_WORDS` of them at most.
fn link_words(words: &mut HashSet<String>, files: &Files, path: &str, src: &str, t: &Tree) {
    for (i, e) in t.els.iter().enumerate().skip(1) {
        if words.len() >= MAX_WORDS {
            return;
        }
        let ours = match e.name.as_str() {
            "a" => attr(src, e, "href").is_some_and(|h| resolve(files, path, h).is_some()),
            "option" => {
                let mut up = e.parent;
                while up != 0 && t.els[up].name != "form" {
                    up = t.els[up].parent;
                }
                up != 0 && attr(src, &t.els[up], "method").is_none_or(|m| m.trim().eq_ignore_ascii_case("get"))
            }
            _ => false,
        };
        if ours {
            let w = word(&text_of(src, t, i));
            if !w.is_empty() && w.chars().count() <= WORD_CHARS {
                words.insert(w);
            }
        }
    }
}

/// All that recognizing works out of `input`, its pages read from `texts` a few at a time, each parsed once and its
/// text and tree dropped at once: the lens as it now is, and what was found, for the person. `None` when `stop` said
/// to stop first.
fn work(input: &Input, texts: &Texts, stop: &dyn Fn() -> bool) -> Result<Option<(Value, Value)>, String> {
    let started = std::time::Instant::now();
    let files = Files::of(&input.end, input.files.iter().map(String::as_str));
    let mut pages: Vec<&str> = input.pages.iter().map(String::as_str).collect();
    pages.sort_unstable();
    let at = At(&pages);
    let mut named = pictures_of(&input.files);
    let mut forms = Forms::default();
    let mut words: HashSet<String> = HashSet::new();
    let mut homes: HashMap<String, Home> = HashMap::new();
    // The languages kept apart: the first `MAX_LANGS` met (besides none); a page in another is in none.
    let (mut known, mut cut): (HashSet<String>, bool) = (HashSet::from([String::new()]), false);
    let mut titles: HashMap<String, Titles> = HashMap::new();
    let mut facts: Vec<Facts> = Vec::with_capacity(pages.len());
    let (mut shapes, mut stopped) = (Shapes::default(), false);
    texts.each(&pages, &mut |i, src| {
        if stop() {
            stopped = true;
            return false;
        }
        let path = pages[i];
        let t = parse(src);
        let mut lang = lang_of_page(src, &t);
        if !known.contains(&lang) {
            if known.len() <= MAX_LANGS {
                known.insert(lang.clone());
            } else {
                lang.clear();
                cut = true;
            }
        }
        let depth = if path.rsplit('/').next() == Some("index.html") { path.matches('/').count() } else { usize::MAX };
        if homes.get(&lang).is_none_or(|h| depth < h.0) {
            homes.insert(lang.clone(), (depth, i, nav_links(src, &t, path, &files)));
        }
        let mut links: Vec<u32> = t.els.iter().filter(|e| e.name == "a").filter_map(|e| at.get(&resolve(&files, path, attr(src, e, "href")?)?)).filter(|q| *q != i).map(|q| q as u32).collect();
        links.sort_unstable();
        links.dedup();
        pictures_on(&mut named, &files, path, i as u32, src, &t);
        forms.add(&files, path, src, &t);
        link_words(&mut words, &files, path, src, &t);
        if let Some(k) = t.els.iter().position(|e| e.name == "title") {
            titles.entry(lang.clone()).or_default().add(i, || decode(&text_of(src, &t, k)));
        }
        facts.push(Facts { sig: shapes.of(signature(&t)), lang, links });
        true
    })?;
    if stopped {
        return Ok(None);
    }
    drop(shapes);
    for (path, text) in &input.css {
        css_pictures(&mut named, &files, path, text);
    }
    let Some((lens, mut summary)) = found(&input.end, &pages, &at, texts, facts, homes, titles, &input.lens, &files, &words, cut, stop)? else { return Ok(None) };
    let used = named.values().filter(|(p, c)| !p.is_empty() || !c.is_empty()).count();
    summary["pictures"] = json!({ "files": named.len(), "used": used, "unused": named.len().saturating_sub(used) });
    summary["forms"] = forms.json();
    summary["ms"] = json!(started.elapsed().as_millis() as u64);
    Ok(Some((lens, summary)))
}

/// Up to `SAMPLE_PAGES` of a family's pages, spread over them in the order a person counts: what its id follows.
fn sample_pages(members: &[&str]) -> Vec<String> {
    let mut sorted = members.to_vec();
    sorted.sort_by(|a, b| natural(a, b));
    let take = sorted.len().min(SAMPLE_PAGES);
    (0..take).map(|k| sorted[k * sorted.len() / take].to_string()).collect()
}

/// A language's page titles, `TITLES` to twice as many, spread over its pages in path order: every page's, then
/// every other one's once there are twice as many, and so on. Each by its last `TITLE_CHARS` characters, with the
/// number of its page.
#[derive(Default)]
struct Titles {
    every: usize,
    pages: usize,
    kept: Vec<(usize, String)>,
}

impl Titles {
    fn add(&mut self, page: usize, title: impl FnOnce() -> String) {
        self.every = self.every.max(1);
        if self.pages.is_multiple_of(self.every) {
            let t = title();
            let from = t.char_indices().rev().nth(TITLE_CHARS - 1).map_or(0, |(i, _)| i);
            self.kept.push((page, t[from..].to_string()));
            if self.kept.len() >= 2 * TITLES {
                let mut k = 0;
                self.kept.retain(|_| {
                    k += 1;
                    k % 2 == 1
                });
                self.every *= 2;
            }
        }
        self.pages += 1;
    }
}

/// The words most of a language's page titles end with (` - Weiting Kiln`). Of the ends that start at a character
/// that is not a letter or a digit, hold a word, end more than half of `titles` and end titles of pages of two kinds
/// at least (`kind`: a family, or a page of its own): one set off by a mark (its first character but spaces is not a
/// letter or a digit) before one that is not, then the one most titles end with, then the longest. So the words one
/// kind of page ends its titles with (` Teapot`, ` - Teapots - Clay Hall`) are never taken for the site's name, nor
/// is the last word of a name the home page's title lacks (` Kiln`). `None` when fewer than `MIN_PAGES` titles, or
/// no end is shared so.
fn title_suffix(titles: &[(usize, String)], kind: &dyn Fn(usize) -> usize) -> Option<String> {
    if titles.len() < MIN_PAGES {
        return None;
    }
    // Each end: how many titles end with it, and the kind of page they are of (`usize::MAX` for two kinds or more).
    let mut count: HashMap<&str, (usize, usize)> = HashMap::new();
    for (page, t) in titles {
        let k = kind(*page);
        for (i, _) in t.char_indices().skip(1).filter(|(_, c)| !c.is_alphanumeric()) {
            let c = count.entry(&t[i..]).or_insert((0, k));
            c.0 += 1;
            if c.1 != k {
                c.1 = usize::MAX;
            }
        }
    }
    count
        .into_iter()
        .filter(|(e, (n, k))| n * 2 > titles.len() && *k == usize::MAX && e.chars().any(char::is_alphanumeric))
        .max_by_key(|(e, (n, _))| (e.trim_start().starts_with(|c: char| !c.is_alphanumeric()), *n, e.len(), std::cmp::Reverse(*e)))
        .map(|(e, _)| e.to_string())
}

/// `title` without the site's name it ends with (`title_suffix`); as it is when that would leave nothing.
fn without_suffix<'a>(title: &'a str, suffix: &str) -> &'a str {
    title.strip_suffix(suffix).map(str::trim_end).filter(|t| !t.is_empty()).unwrap_or(title)
}

/// Where a page's `<title>` is, as a place.
const HEAD_TITLE: &str = "/html[1]/head[1]/title[";

/// What a list of pages is called in language `lang` when nothing on the site names it; a page that says no
/// language is Chinese when most of its language's titles (`titles`) are.
fn pages_word(lang: &str, titles: &[(usize, String)]) -> &'static str {
    let han = |t: &str| t.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c));
    if lang == "zh" || (lang.is_empty() && titles.iter().filter(|(_, t)| han(t)).count() * 2 > titles.len()) { "页面" } else { "Pages" }
}

/// A language's pages of their own (in no family of `MIN_PAGES`) that its top navigation links to, made one family
/// (`nav`) when there are two or more: About, Contact, the pages whose words the owner writes. Not its home page,
/// nor a page that links to several pages of families by links that are not on most of its language's pages, as
/// the navigation is (a list page).
fn nav_pages(fams: &mut Vec<Family>, facts: &[Facts], langs: &[String], homes: &HashMap<String, Home>, at: &At, sigs: &[&[u64]]) {
    let mut fam_of = vec![usize::MAX; facts.len()];
    for (k, f) in fams.iter().enumerate() {
        for m in &f.members {
            fam_of[*m] = k;
        }
    }
    let mut made = vec![];
    let mut into = vec![0usize; facts.len()];
    for q in facts.iter().flat_map(|f| &f.links) {
        into[*q as usize] += 1;
    }
    let mut of_lang: HashMap<&str, usize> = HashMap::new();
    for l in langs {
        *of_lang.entry(l).or_default() += 1;
    }
    {
        let big = |p: &usize| fams.get(fam_of[*p]).is_some_and(|f| f.members.len() >= MIN_PAGES);
        let mut by_lang: Vec<(&String, &Home)> = homes.iter().collect();
        by_lang.sort_by(|a, b| a.0.cmp(b.0));
        for (lang, (_, home, nav)) in by_lang {
            let lists = |p: &usize| facts[*p].links.iter().map(|q| *q as usize).filter(|q| big(q) && into[*q] * 2 < of_lang[lang.as_str()]).count() >= 3;
            let mut own: Vec<usize> = nav.iter().filter_map(|(h, _)| at.get(h)).filter(|p| p != home && &langs[*p] == lang && !big(p) && !lists(p)).collect();
            own.sort_unstable();
            own.dedup();
            if own.len() >= 2 {
                let mut core = sigs[own[0]].to_vec();
                for p in &own[1..] {
                    core.retain(|h| sigs[*p].binary_search(h).is_ok());
                }
                made.push(Family { core: core.into(), members: own, lang: lang.clone(), nav: true });
            }
        }
    }
    for p in made.iter().flat_map(|f| &f.members) {
        if let Some(f) = fams.get_mut(fam_of[*p]) {
            f.members.retain(|m| m != p);
        }
    }
    fams.retain(|f| !f.members.is_empty());
    fams.extend(made);
}

/// What the pages of family `f`, a family that lists another, are headed by when the first of them all say the
/// same: their first `<h1>`, else their title without the site's name (`suffix`).
fn heading_of(f: &Family, pages: &[&str], texts: &Texts, suffix: Option<&str>) -> Result<Option<String>, String> {
    let first: Vec<&str> = f.members.iter().take(SAMPLE_PAGES).map(|m| pages[*m]).collect();
    let (mut said, mut differ): (Option<String>, bool) = (None, false);
    texts.each(&first, &mut |_, src| {
        let t = parse(src);
        let h = t.els.iter().position(|e| e.name == "h1").or_else(|| t.els.iter().position(|e| e.name == "title")).map(|k| decode(&text_of(src, &t, k))).unwrap_or_default();
        let h = suffix.map_or(h.as_str(), |s| without_suffix(&h, s)).trim().to_string();
        differ = h.is_empty() || said.as_ref().is_some_and(|x| *x != h);
        said = Some(h);
        !differ
    })?;
    Ok(said.filter(|_| !differ))
}

/// `recognize`, from what one reading of each page gave (`facts`, in the order of `pages`) and the home page of
/// each language (`homes`); `words` are those of the links and filter entries (`link_words`).
#[allow(clippy::too_many_arguments)]
fn found(end: &str, pages: &[&str], at: &At, texts: &Texts, mut facts: Vec<Facts>, homes: HashMap<String, Home>, titles: HashMap<String, Titles>, old: &Value, files: &Files, words: &HashSet<String>, cut: bool, stop: &dyn Fn() -> bool) -> Result<Option<(Value, Value)>, String> {
    let corrections = if old["corrections"].is_object() { old["corrections"].clone() } else { json!({ "families": {}, "pages": {} }) };
    let langs: Vec<String> = facts.iter_mut().map(|f| std::mem::take(&mut f.lang)).collect();
    for (i, f) in facts.iter_mut().enumerate() {
        f.links.retain(|q| langs[*q as usize] == langs[i]);
    }
    let lang_of = |p: &str| at.get(p).map(|i| langs[i].as_str());
    let mut by_lang: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, l) in langs.iter().enumerate() {
        by_lang.entry(l).or_default().push(i);
    }
    // Pages are grouped by their own parts: their skeleton less their language's frame, which takes the place of
    // their skeleton (one copy of each).
    let frames: BTreeMap<&str, Vec<u64>> = {
        let whole: Vec<&[u64]> = facts.iter().map(|f| &*f.sig).collect();
        by_lang.iter().map(|(l, idx)| (*l, homes.get(*l).map_or_else(Vec::new, |h| frame_of(&whole, idx, whole[h.1])))).collect()
    };
    let mut shapes = Shapes::default();
    for (f, l) in facts.iter_mut().zip(&langs) {
        f.sig = shapes.of(minus(&f.sig, frames.get(l.as_str()).map(Vec::as_slice).unwrap_or_default()));
    }
    drop(shapes);
    let sigs: Vec<&[u64]> = facts.iter().map(|f| &*f.sig).collect();
    let rare = Rare::of(sigs.iter().copied());
    let mut fams: Vec<Family> = vec![];
    for (l, idx) in &by_lang {
        let Some(found) = group(&facts, idx, l, &rare, stop) else { return Ok(None) };
        fams.extend(found);
    }
    nav_pages(&mut fams, &facts, &langs, &homes, at, &sigs);
    fams.sort_by(|a, b| b.members.len().cmp(&a.members.len()).then(a.members[0].cmp(&b.members[0])));
    // The site's name in each language's titles: a family is a kind of page, and so is each page of its own.
    let mut kind_of = vec![usize::MAX; pages.len()];
    for (k, f) in fams.iter().enumerate().filter(|(_, f)| f.members.len() >= 2) {
        for m in &f.members {
            kind_of[*m] = k;
        }
    }
    let kind = |p: usize| if kind_of[p] == usize::MAX { fams.len() + p } else { kind_of[p] };
    let mut suffixes: HashMap<&str, String> = HashMap::new();
    for (l, ts) in &titles {
        if stop() {
            return Ok(None);
        }
        if let Some(s) = title_suffix(&ts.kept, &kind) {
            suffixes.insert(l.as_str(), s);
        }
    }

    // Each family keeps the id it had: that of the family before whose pages kept in the lens (`sample_pages`) are
    // mostly in it now, else that of the family before, in its language, that shares the most of its own parts. The
    // most pages and the closest first, each old id given once.
    let fam_corrections = corrections["families"].as_object().cloned().unwrap_or_default();
    // The lists a person made (`made`): each holds the pages they put into it, under the id they gave it.
    let made: Vec<String> = fam_corrections.iter().filter(|(_, c)| c["made"] == true).map(|(id, _)| id.clone()).collect();
    let before: Vec<&Value> = old["families"].as_array().into_iter().flatten().filter(|f| f["end"] == end && f["id"].as_str().is_some_and(|id| !made.iter().any(|m| m == id))).collect();
    let before_ids: HashSet<&str> = before.iter().filter_map(|o| o["id"].as_str()).collect();
    let mut fam_of = vec![usize::MAX; pages.len()];
    for (k, f) in fams.iter().enumerate() {
        for m in &f.members {
            fam_of[*m] = k;
        }
    }
    let mut by_pages: Vec<(usize, usize, usize)> = vec![];
    for (o, was) in before.iter().enumerate() {
        let (mut votes, mut there): (BTreeMap<usize, usize>, usize) = (BTreeMap::new(), 0);
        for p in was["sample_pages"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            if let Some(m) = at.get(p) {
                there += 1;
                if fam_of[m] != usize::MAX {
                    *votes.entry(fam_of[m]).or_default() += 1;
                }
            }
        }
        if let Some((k, v)) = votes.into_iter().max_by_key(|(k, v)| (*v, std::cmp::Reverse(*k))).filter(|(_, v)| v * 2 > there) {
            by_pages.push((v, k, o));
        }
    }
    by_pages.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    let old_sigs: Vec<Vec<u64>> = before.iter().map(|o| unhex(&o["signature"])).collect();
    let mut index = Index::default();
    // A family that names its pages (`members`) keeps its id by them alone: its core says little of it.
    for (o, sig) in old_sigs.iter().enumerate().filter(|(o, _)| before[*o]["members"].is_null()) {
        index.put(&rare, sig, o);
    }
    let mut by_likeness: Vec<(f64, usize, usize)> = vec![];
    for (k, f) in fams.iter().enumerate().filter(|(_, f)| !f.nav) {
        if stop() {
            return Ok(None);
        }
        for o in index.near(&rare, &f.core) {
            let s = jaccard(&f.core, &old_sigs[o]);
            if s >= SAME && before[o]["lang"].as_str().unwrap_or_default() == f.lang {
                by_likeness.push((s, k, o));
            }
        }
    }
    by_likeness.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    let (mut given, mut from, mut used): (Vec<Option<String>>, Vec<Option<usize>>, Vec<bool>) = (vec![None; fams.len()], vec![None; fams.len()], vec![false; before.len()]);
    for (k, o) in by_pages.iter().map(|p| (p.1, p.2)).chain(by_likeness.iter().map(|p| (p.1, p.2))) {
        if given[k].is_none() && !used[o] {
            given[k] = before[o]["id"].as_str().map(String::from);
            from[k] = Some(o);
            used[o] = true;
        }
    }
    let mut taken: HashSet<String> = given.iter().flatten().cloned().chain(made.iter().cloned()).collect();
    let mut ids: Vec<String> = Vec::with_capacity(fams.len());
    for (f, id) in fams.iter().zip(given) {
        let id = id.unwrap_or_else(|| {
            let hash = fnv(FNV, f.core.iter().flat_map(|h| h.to_le_bytes()).collect::<Vec<u8>>().as_slice()) as u32;
            let base = [end, &f.lang].iter().filter(|s| !s.is_empty()).map(|s| format!("{s}-")).collect::<String>() + &format!("{hash:08x}");
            let mut id = base.clone();
            let mut k = 2;
            while taken.contains(&id) || before_ids.contains(id.as_str()) {
                id = format!("{base}-{k}");
                k += 1;
            }
            id
        });
        taken.insert(id.clone());
        ids.push(id);
    }
    for id in &made {
        if !ids.contains(id) {
            fams.push(Family { core: Vec::new().into(), members: vec![], lang: String::new(), nav: false });
            ids.push(id.clone());
            from.push(None);
        }
    }
    // A page a person put into a family, or into none (`""`), is put there. One put into a family that is not there
    // any more stays where it is found, and the correction is shown (`orphans`).
    let of_id: HashMap<&str, usize> = ids.iter().enumerate().map(|(k, id)| (id.as_str(), k)).collect();
    let moves = Moves::of(&corrections);
    let moved: Vec<(usize, Option<usize>)> = pages
        .iter()
        .enumerate()
        .filter_map(|(page, p)| match moves.to(p)? {
            "" => Some((page, None)),
            id => of_id.get(id).map(|k| (page, Some(*k))),
        })
        .collect();
    if !moved.is_empty() {
        let moving: HashSet<usize> = moved.iter().map(|(p, _)| *p).collect();
        for f in &mut fams {
            f.members.retain(|m| !moving.contains(m));
        }
        for (page, to) in &moved {
            if let Some(k) = to {
                fams[*k].members.push(*page);
            }
        }
        for f in &mut fams {
            f.members.sort_unstable();
            // A list a person made is in the language of its first page, and looks like it.
            if f.lang.is_empty() && !f.members.is_empty() {
                f.lang = langs[f.members[0]].clone();
                f.core = facts[f.members[0]].sig.clone();
            }
        }
    }
    let put: HashSet<usize> = moved.iter().map(|(p, _)| *p).collect();
    let fixed_of = |id: &str| fam_corrections.get(id).cloned().unwrap_or(Value::Null);
    let kept: Vec<bool> = fams.iter().zip(&ids).map(|(f, id)| !f.members.is_empty() && (f.members.len() >= MIN_PAGES || (f.nav && f.members.len() >= 2) || fixed_of(id).is_object())).collect();

    // In each language: the top navigation, read from its home page, and what each of its links reaches without
    // going through another of them.
    let mut navs: HashMap<&str, Vec<(String, Bits)>> = HashMap::new();
    let mut way_about: HashSet<usize> = HashSet::new();
    for l in by_lang.keys() {
        let Some((_, home, nav)) = homes.get(*l) else { continue };
        let home = *home;
        let stops: HashSet<usize> = nav.iter().filter_map(|(h, _)| at.get(h)).chain([home]).collect();
        way_about.extend(stops.iter().copied());
        // The home page's own link is no section of the site.
        let reach = nav
            .iter()
            .filter(|(h, _)| at.get(h) != Some(home))
            .map(|(h, words)| {
                let mut seen = Bits::of(pages.len());
                let mut next: Vec<usize> = at.get(h).into_iter().collect();
                for p in &next {
                    seen.insert(*p);
                }
                for _ in 0..8 {
                    next = next.iter().flat_map(|p| facts[*p].links.iter().map(|q| *q as usize)).filter(|q| !stops.contains(q) && seen.insert(*q)).collect();
                }
                (decode(words), seen)
            })
            .collect();
        navs.insert(l, reach);
    }
    // A family whose pages each link to several pages of another family lists that one: its pages are made from
    // the other's, not written. Links every page has (the navigation's), and the same few links on most of its
    // pages (a box of "hot products"), say nothing of what a page lists. A person's word (`listing_of`: a family's
    // id, or `false`) is taken as said.
    let mut fam_of_page = vec![usize::MAX; pages.len()];
    for (k, f) in fams.iter().enumerate().filter(|(k, _)| kept[*k]) {
        for m in &f.members {
            fam_of_page[*m] = k;
        }
    }
    let listing_of: Vec<Option<usize>> = fams
        .iter()
        .enumerate()
        .map(|(k, f)| {
            let said = &fixed_of(&ids[k])["listing_of"];
            if *said == false || *said == "" || f.nav {
                return None;
            }
            if let Some(g) = said.as_str().and_then(|to| of_id.get(to)).copied().filter(|g| *g != k && kept[*g]) {
                return kept[k].then_some(g);
            }
            let mut linked: HashMap<usize, usize> = HashMap::new();
            for m in &f.members {
                for q in facts[*m].links.iter().map(|q| *q as usize).filter(|q| !way_about.contains(q)) {
                    *linked.entry(q).or_default() += 1;
                }
            }
            let mut to: BTreeMap<usize, usize> = BTreeMap::new();
            for (q, c) in &linked {
                if f.members.len() >= 2 && c * 2 > f.members.len() {
                    continue;
                }
                let g = fam_of_page[*q];
                if g != usize::MAX && g != k {
                    *to.entry(g).or_default() += c;
                }
            }
            to.into_iter().filter(|(_, c)| *c >= 3 * f.members.len()).max_by_key(|(g, c)| (*c, std::cmp::Reverse(*g))).map(|(g, _)| g).filter(|_| kept[k])
        })
        .collect();
    drop(facts);
    let mut listed_by: HashMap<usize, Vec<usize>> = HashMap::new();
    for (k, g) in listing_of.iter().enumerate() {
        if let Some(g) = g {
            listed_by.entry(*g).or_default().push(k);
        }
    }
    let mut families: Vec<Value> = old["families"].as_array().into_iter().flatten().filter(|f| f["end"] != end).cloned().collect();
    let mut found: Vec<Value> = vec![];
    let mut listings = 0;
    for (k, (f, id)) in fams.iter().zip(&ids).enumerate() {
        if !kept[k] {
            continue;
        }
        let fixed = fixed_of(id);
        let members: Vec<&str> = f.members.iter().map(|m| pages[*m]).collect();
        let listing = listing_of[k].map(|g| ids[g].clone());
        let mut list = match members.len() >= 2 && listing.is_none() {
            true => match fields(&members, texts, &lang_of, files, words, stop)? {
                Some(list) => list,
                None => return Ok(None),
            },
            false => vec![],
        };
        // A field keeps the id it had in the family before when they share a place: a correction of it follows it.
        if let Some(o) = from[k] {
            let now: HashSet<String> = list.iter().map(|x| x.id.clone()).collect();
            let mut gone: Vec<&Value> = before[o]["fields"].as_array().into_iter().flatten().filter(|y| y["id"].as_str().is_some_and(|i| !now.contains(i))).collect();
            let had: HashSet<&str> = before[o]["fields"].as_array().into_iter().flatten().filter_map(|y| y["id"].as_str()).collect();
            for x in list.iter_mut().filter(|x| !had.contains(x.id.as_str())) {
                if let Some(at) = gone.iter().position(|y| y["places"].as_array().is_some_and(|ps| ps.iter().any(|p| p.as_str().is_some_and(|p| x.places.iter().any(|q| q == p))))) {
                    x.id = gone.remove(at)["id"].as_str().unwrap_or_default().to_string();
                }
            }
        }
        // Named in its pages' language, by the site's words: the navigation link whose section reaches most of the
        // family, by far; else the links whose sections share it; else a label that says "X name"; else the heading
        // of the pages that list it; else its address. The pages of their own the navigation links to are named for
        // what they are.
        let nav = navs.get(f.lang.as_str()).map(Vec::as_slice).unwrap_or_default();
        let reached: Vec<usize> = nav.iter().map(|(_, r)| f.members.iter().filter(|m| r.contains(**m)).count()).collect();
        let mut order: Vec<usize> = (0..nav.len()).collect();
        order.sort_by(|a, b| reached[*b].cmp(&reached[*a]).then(a.cmp(b)));
        let by_nav = match order.as_slice() {
            [best, rest @ ..] if reached[*best] * 2 >= f.members.len() && rest.first().is_none_or(|second| reached[*best] >= 2 * reached[*second]) => Some(nav[*best].0.clone()),
            _ => None,
        };
        let sections: Vec<usize> = (0..nav.len()).filter(|i| reached[*i] > 0).collect();
        let union: HashSet<&usize> = sections.iter().flat_map(|i| f.members.iter().filter(|m| nav[*i].1.contains(**m))).collect();
        let by_sections = (sections.len() >= 2 && union.len() * 5 >= f.members.len() * 4).then(|| sections.iter().map(|i| nav[*i].0.as_str()).collect::<Vec<_>>().join(" · "));
        let by_label = list.iter().filter_map(|x| x.name.as_deref()).find_map(|n| {
            let lower = n.to_lowercase();
            n.strip_suffix("名称").or_else(|| n.strip_suffix("名字")).or_else(|| lower.ends_with(" name").then(|| n.get(..n.len().saturating_sub(5))).flatten()).filter(|x| !x.trim().is_empty()).map(|x| x.trim().to_string())
        });
        let names: Vec<&str> = members.iter().map(|p| p.strip_prefix(&format!("{end}/")).unwrap_or(p)).collect();
        let address = address_of(&names);
        let suffix = suffixes.get(f.lang.as_str()).map(String::as_str);
        let mut by_heading = None;
        for g in listed_by.get(&k).into_iter().flatten() {
            by_heading = heading_of(&fams[*g], pages, texts, suffix)?;
            if by_heading.is_some() {
                break;
            }
        }
        let word = || pages_word(&f.lang, titles.get(&f.lang).map(|t| t.kept.as_slice()).unwrap_or_default()).to_string();
        let (mut name, mut named_by) = match (by_nav.or(by_sections), by_label, by_heading) {
            _ if f.nav => (word(), "nav"),
            (Some(n), _, _) => (n, "nav"),
            (None, Some(n), _) => (n, "label"),
            (None, None, Some(n)) => (n, "heading"),
            // An address with no word of its own (`*.html`) says nothing a person would call it by.
            (None, None, None) if address.split(['-', '_', '/', '.', '*', '#']).all(|w| w.is_empty() || w == "html" || w == f.lang) => (word(), "address"),
            (None, None, None) => (address.clone(), "address"),
        };
        if let Some(n) = fixed["name"].as_str().filter(|n| !n.trim().is_empty()) {
            name = n.trim().to_string();
            named_by = "person";
        }
        // The words the page names each field by, as written there, whatever a person calls it: a form checks that
        // they still stand before the value before it writes it.
        let labels: Vec<Option<String>> = list.iter().map(|x| x.name.clone()).collect();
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
            .zip(&labels)
            .map(|(x, label)| {
                let mut v = json!({ "id": x.id, "name": x.name, "role": x.role, "kind": x.kind, "places": x.places });
                if let Some(l) = label {
                    v["label"] = json!(l);
                }
                if x.after_colon {
                    v["after_colon"] = json!(true);
                }
                // A title read from the page's `<title>` is shown without the site's name it ends with.
                if let Some(s) = suffix.filter(|_| x.places.iter().any(|p| p.starts_with(HEAD_TITLE))) {
                    v["title_suffix"] = json!(s);
                }
                if !x.values.is_empty() {
                    v["values"] = json!(x.values);
                }
                if fixed["fields"][&x.id]["hidden"] == true {
                    v["hidden"] = json!(true);
                }
                v
            })
            .collect();
        let own: Vec<&str> = f.members.iter().filter(|m| !put.contains(m)).map(|m| pages[*m]).collect();
        let mut family = json!({ "id": id, "end": end, "lang": f.lang, "name": name, "named_by": named_by, "address": address, "signature": hex(&f.core), "sample_pages": sample_pages(&own), "fields": fields_json });
        if f.nav {
            family["members"] = json!(members);
        }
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
    let mut frames_json: Vec<Value> = old["frames"].as_array().into_iter().flatten().filter(|f| f["end"] != end).cloned().collect();
    frames_json.extend(frames.iter().filter(|(l, f)| !f.is_empty() || suffixes.contains_key(*l)).map(|(l, f)| {
        let mut v = json!({ "end": end, "lang": l, "signature": hex(f) });
        if let Some(s) = suffixes.get(l) {
            v["title_suffix"] = json!(s);
        }
        v
    }));
    let mut lens = json!({
        "about": ABOUT,
        "frames": frames_json,
        "families": families,
        "corrections": corrections,
    });
    let mut langs_cut: Vec<Value> = old["langs_cut"].as_array().into_iter().flatten().filter(|e| *e != end).cloned().collect();
    if cut {
        langs_cut.push(json!(end));
    }
    if !langs_cut.is_empty() {
        lens["langs_cut"] = json!(langs_cut);
    }
    // The forms given a back end before (`inbox`): drafted once, whatever became of it.
    if old[crate::inbox::KEY].as_array().is_some_and(|a| !a.is_empty()) {
        lens[crate::inbox::KEY] = old[crate::inbox::KEY].clone();
    }
    let in_families: usize = fams.iter().zip(&kept).filter(|(_, k)| **k).map(|(f, _)| f.members.len()).sum();
    let orphaned = orphans(&lens);
    let mut summary = json!({ "families": found, "listing_pages": listings, "single_pages": pages.len().saturating_sub(in_families), "pages": pages.len() });
    if !orphaned.is_empty() {
        summary["orphaned_count"] = json!(orphaned.len());
        summary["orphaned"] = json!(orphaned.into_iter().take(20).collect::<Vec<_>>());
    }
    Ok(Some((lens, summary)))
}

/// What the lens says of itself, for a person who opens it.
const ABOUT: &str = "认网站认出来的：每组页面（family）是一条规则，signature 是这组页面在框架之外共同骨架的样子（框架见 frames），fields 里每个字段的 places 是它在页面里的位置（元素一层层的路径，不是文件里的字节位置；[*] 是一组重复的东西，比如一组图片），values 是这个字段见到的几个值。sample_pages 是这组的几个页面，下次认的时候这组照着它们留住自己的 id。frames 是每种语言的页面共有的框架（页头、页脚、导航）。listing_of 写着的组是列出另一组的列表页，不是写出来的内容。members 写着的组是导航直接连到的单独页面（关于我们、联系我们这类），这些页面就在这一组。字段的 label 是页面上写在它前面、给它起名的字（after_colon 的字段是值开头冒号前的字），改了名字也不变；写回前先看它还在不在。字段的 title_suffix 是网站名（大多数页面标题结尾共有的那几个字），显示标题时去掉；改了标题写回页面时，结尾要接回它。langs_cut 写着的端语言太多，只分开了先见到的几种，其余语言的页面当作没写语言。corrections 是人改过的：families 里按组的 id 改名字（name）、隐藏（hidden）、说它是不是列表页（listing_of：另一组的 id，或者 false）、新建一组（made：true，再在 pages 里把页面放进这个 id），fields 里按字段 id 改名字、类型（kind）、隐藏；pages 里把某个页面放进某一组（写组的 id）或不放进任何一组（写空字符串）；键也可以是一个文件夹（以 / 结尾：里面所有页面）或一个地址样式（* 是除了 / 以外的任意几个字，比如 show-*.html），一行管任意多个页面，页面自己那一行先算，其次是最长的那一行，文件夹和样式只用前 200 行。inboxes 是认网站时替网站自己的表单写好的后端（哪个表单存进哪张表），写过一次就不再写。重新认网站时只重算上面这些规则，corrections 原样留着；对不上现在认出来的组和字段的，照样留着，read_recognized 的 orphaned 列出它们。";

/// Most folder and pattern lines of `corrections.pages` used: each is tried on every page.
const MAX_MOVES: usize = 200;

/// Where a person put pages (`corrections.pages`): by a page's own address, by a folder (`news/`: every page under
/// it), or by an address pattern (`show-*.html`: `*` is any characters but `/`), each to a family's id or to none
/// (`""`). A page's own line wins, then the longest folder or pattern that takes it. One line moves any number of
/// pages, past the 25,000 or so lines of their own one lens can hold.
struct Moves<'a> {
    pages: Option<&'a serde_json::Map<String, Value>>,
    rules: Vec<(&'a str, &'a str)>,
}

impl<'a> Moves<'a> {
    fn of(corrections: &'a Value) -> Moves<'a> {
        let pages = corrections["pages"].as_object();
        let mut rules: Vec<(&str, &str)> =
            pages.into_iter().flatten().filter(|(k, _)| k.ends_with('/') || k.contains('*')).filter_map(|(k, to)| Some((k.as_str(), to.as_str()?))).take(MAX_MOVES).collect();
        rules.sort_by_key(|(k, _)| std::cmp::Reverse(k.len()));
        Moves { pages, rules }
    }

    /// Where page `page` was put: a family's id, `""` for none.
    fn to(&self, page: &str) -> Option<&'a str> {
        if let Some(to) = self.pages.and_then(|m| m.get(page)).and_then(Value::as_str) {
            return Some(to);
        }
        self.rules.iter().find(|(rule, _)| takes(rule, page)).map(|(_, to)| *to)
    }
}

/// Whether folder or pattern `rule` takes page `page`: a folder (`a/*/`) every page under it, a pattern
/// (`a/show-*.html`) the pages it spells; a `*` never takes a `/`.
fn takes(rule: &str, page: &str) -> bool {
    let folder = rule.ends_with('/');
    let parts: Vec<&str> = rule.trim_end_matches('/').split('/').collect();
    let names: Vec<&str> = page.split('/').collect();
    (if folder { names.len() > parts.len() } else { names.len() == parts.len() }) && parts.iter().zip(&names).all(|(p, n)| spells(p.as_bytes(), n.as_bytes()))
}

/// Whether `p`, where `*` is any run of characters, spells `t`.
fn spells(p: &[u8], t: &[u8]) -> bool {
    let (mut i, mut j, mut star, mut from) = (0, 0, None, 0);
    while j < t.len() {
        if i < p.len() && p[i] == b'*' {
            star = Some(i);
            from = j;
            i += 1;
        } else if i < p.len() && p[i] == t[j] {
            i += 1;
            j += 1;
        } else if let Some(s) = star {
            i = s + 1;
            from += 1;
            j = from;
        } else {
            return false;
        }
    }
    p[i..].iter().all(|&c| c == b'*')
}

/// The surfaces recognizing has run on (`recognize_runs`), the site itself as `""`.
pub fn recognized_ends(conn: &Connection) -> HashSet<String> {
    conn.prepare("SELECT surface FROM recognize_runs").and_then(|mut s| s.query_map([], |r| r.get::<_, String>(0)).map(|rows| rows.flatten().collect())).unwrap_or_default()
}

/// What a person corrected that no longer meets what was recognized: a family that is not there, a field its
/// family does not have, a page put into a family that is not there, a list page said to list one that is not
/// there. Each stays in the lens as written; this is what shows it.
fn orphans(lens: &Value) -> Vec<Value> {
    let by_id: HashMap<&str, &Value> = lens["families"].as_array().into_iter().flatten().filter_map(|f| Some((f["id"].as_str()?, f))).collect();
    let mut out = vec![];
    for (id, said) in lens["corrections"]["families"].as_object().into_iter().flatten() {
        match by_id.get(id.as_str()) {
            None => out.push(json!({ "family": id, "name": said["name"] })),
            Some(f) => {
                for (field, x) in said["fields"].as_object().into_iter().flatten() {
                    if !f["fields"].as_array().into_iter().flatten().any(|y| y["id"] == field.as_str()) {
                        out.push(json!({ "family": id, "field": field, "name": x["name"] }));
                    }
                }
            }
        }
        if let Some(to) = said["listing_of"].as_str().filter(|to| !to.is_empty() && !by_id.contains_key(to)) {
            out.push(json!({ "family": id, "listing_of": to }));
        }
    }
    for (page, to) in lens["corrections"]["pages"].as_object().into_iter().flatten() {
        if let Some(to) = to.as_str().filter(|to| !to.is_empty() && !by_id.contains_key(to)) {
            out.push(json!({ "page": page, "family": to }));
        }
    }
    out
}

/// Every picture file of a surface, by path: the pages that name it (by their number, in order) and the
/// stylesheets.
type Named = BTreeMap<String, (Vec<u32>, BTreeSet<String>)>;

fn pictures_of(files: &[String]) -> Named {
    files.iter().filter(|f| is_picture(f)).map(|f| (f.clone(), Default::default())).collect()
}

/// The addresses a stylesheet names (`url(…)`).
fn urls(css: &str) -> Vec<String> {
    let lower = css.to_ascii_lowercase();
    lower.match_indices("url(").map(|(i, _)| css[i + 4..].trim_start().trim_start_matches(['"', '\'']).split(['"', '\'', ')']).next().unwrap_or_default().trim().to_string()).collect()
}

/// The picture `address` names, seen from `from`: named by page `page` (pages are read in their order), or by the
/// stylesheet `from` (`None`).
fn name_picture(named: &mut Named, files: &Files, from: &str, page: Option<u32>, address: &str) {
    if let Some(entry) = resolve(files, from, address).and_then(|p| named.get_mut(&p)) {
        match page {
            Some(n) if entry.0.last() != Some(&n) => entry.0.push(n),
            Some(_) => {}
            None => {
                entry.1.insert(from.to_string());
            }
        }
    }
}

/// The picture files page `path` (number `page`) names: in an attribute, a `srcset`, a style.
fn pictures_on(named: &mut Named, files: &Files, path: &str, page: u32, src: &str, t: &Tree) {
    let at = Some(page);
    for e in t.els.iter().skip(1) {
        for (name, a, b) in &e.attrs {
            let v = &src[*a..*b];
            match name.as_str() {
                "src" | "poster" | "href" | "content" | "data-src" => name_picture(named, files, path, at, v),
                "srcset" => v.split(',').filter_map(|part| part.split_whitespace().next()).for_each(|u| name_picture(named, files, path, at, u)),
                "style" => urls(v).iter().for_each(|u| name_picture(named, files, path, at, u)),
                _ => {}
            }
        }
        if e.name == "style" {
            urls(&src[e.inner.0..e.inner.1]).iter().for_each(|u| name_picture(named, files, path, at, u));
        }
    }
}

fn css_pictures(named: &mut Named, files: &Files, path: &str, text: &str) {
    urls(text).iter().for_each(|u| name_picture(named, files, path, None, u));
}

/// The pages a form is on, as recognizing finds them (`Forms`): read where a form is given a back end (`keep`,
/// `inbox`) and taken out of what is told (`unpaged`), which names a form once however many pages have it.
const ON: &str = "on";

/// `forms` without the pages each is on (`ON`).
fn unpaged(forms: &mut Value) {
    for f in forms.as_array_mut().into_iter().flatten().filter_map(Value::as_object_mut) {
        f.remove(ON);
    }
}

/// The forms of a surface's pages, once for each target and method: every field any of them sends, in the order
/// first written.
#[derive(Default)]
struct Forms {
    list: Vec<Value>,
    /// Where each is in `list`, by target and method, and the names of its fields.
    at: HashMap<(String, String), (usize, HashSet<String>)>,
}

impl Forms {
    fn add(&mut self, files: &Files, path: &str, src: &str, t: &Tree) {
        for (i, e) in t.els.iter().enumerate().skip(1).filter(|(_, e)| e.name == "form") {
            let action = attr(src, e, "action").unwrap_or_default().trim().to_string();
            let method = attr(src, e, "method").unwrap_or("get").trim().to_ascii_uppercase();
            let to = if action.is_empty() { Some(path.to_string()) } else { reach(files, path, &action) };
            let mut fields: Vec<Value> = vec![];
            // In the order they are written: the stack holds what is still to be read, the next one on top. A
            // field's label is the words written last before it (`<label>Name *</label><input>`), once.
            let mut stack: Vec<&Kid> = t.els[i].kids.iter().rev().collect();
            let mut before = String::new();
            while let Some(k) = stack.pop() {
                let x = match k {
                    Kid::Text(a, b) => {
                        let words = decode(&src[*a..*b]);
                        let words = words.trim().trim_end_matches(['*', ':', '：', ' ']).trim();
                        if !words.is_empty() {
                            before = words.chars().take(TITLE_CHARS).collect();
                        }
                        continue;
                    }
                    Kid::El(x) => *x,
                };
                let el = &t.els[x];
                if matches!(el.name.as_str(), "input" | "select" | "textarea") {
                    let kind = if el.name == "input" { attr(src, el, "type").unwrap_or("text").to_ascii_lowercase() } else { el.name.clone() };
                    if let Some(name) = attr(src, el, "name").filter(|_| !matches!(kind.as_str(), "submit" | "button" | "reset" | "image")) {
                        let mut field = json!({ "name": name, "type": kind });
                        if kind != "hidden" && !before.is_empty() {
                            field["label"] = json!(std::mem::take(&mut before));
                        }
                        fields.push(field);
                    }
                    // What a list or a box holds is no label.
                    if el.name != "input" {
                        continue;
                    }
                }
                stack.extend(el.kids.iter().rev());
            }
            let target = to.clone().map_or(action.clone(), |t| format!("/{t}"));
            match self.at.get_mut(&(target.clone(), method.clone())) {
                Some((k, names)) => {
                    let f = &mut self.list[*k];
                    f["pages"] = json!(f["pages"].as_u64().unwrap_or(0) + 1);
                    if let Some(on) = f[ON].as_array_mut() {
                        on.push(json!(path));
                    }
                    if let Some(list) = f["fields"].as_array_mut() {
                        list.extend(fields.into_iter().filter(|x| names.insert(x["name"].as_str().unwrap_or_default().to_string())));
                    }
                }
                None => {
                    let names = fields.iter().filter_map(|x| x["name"].as_str()).map(String::from).collect();
                    self.at.insert((target.clone(), method.clone()), (self.list.len(), names));
                    let mut form = json!({ "action": format!("{method} {target}"), "to": target, "method": method, "fields": fields, "pages": 1, "elsewhere": to.is_none(), ON: [path] });
                    // Named by the heading written last before it, on the first page it is on.
                    if let Some(h) = (1..i).rev().find(|&k| matches!(t.els[k].name.as_str(), "h1" | "h2" | "h3" | "h4" | "h5" | "h6")) {
                        let name: String = decode(&text_of(src, t, h)).trim().chars().take(TITLE_CHARS).collect();
                        if !name.is_empty() {
                            form["name"] = json!(name);
                        }
                    }
                    self.list.push(form);
                }
            }
        }
    }

    fn json(self) -> Value {
        json!(self.list)
    }
}

/// The site files of surface `end` as the drafts have them: every path, and the pages' (its `.html` files), in
/// path order.
fn surface(conn: &Connection, end: &str) -> Result<(Vec<String>, Vec<String>), String> {
    let ends = crate::ends::load(conn, true);
    let all: Vec<String> = conn
        .prepare("SELECT path FROM site_files WHERE draft_deleted = 0 AND coalesce(draft, published) IS NOT NULL ORDER BY path")
        .and_then(|mut s| s.query_map([], |r| r.get::<_, String>(0)).map(|rows| rows.flatten().collect()))
        .map_err(|e| format!("读取站点文件失败：{e}"))?;
    // What serving never answers (the back end's files, functions, files held back) is none of the site's.
    let held = crate::site::held_list(conn, crate::site::Mode::Preview);
    let mine: Vec<String> = all
        .into_iter()
        .filter(|p| if end.is_empty() { crate::ends::of(&ends, p).is_none() } else { p.strip_prefix(end).is_some_and(|r| r.starts_with('/')) })
        .filter(|p| !crate::pages::never_served(p, &|n| held.as_ref().is_none_or(|h| h.contains(n))))
        .collect();
    let pages = mine.iter().filter(|p| p.ends_with(".html")).cloned().collect();
    Ok((mine, pages))
}

/// What recognizing a surface reads: its files, the paths of its pages (whose texts are read when worked on,
/// `Texts`), its stylesheets with their text, the lens as drafted.
struct Input {
    end: String,
    files: Vec<String>,
    pages: Vec<String>,
    css: Vec<Page>,
    /// The lens as written, and as read (`Value::Null` for none).
    lens_text: Option<String>,
    lens: Value,
}

fn gather(conn: &Connection, end: &str) -> Result<Input, String> {
    let (files, pages) = surface(conn, end)?;
    let css = files.iter().filter(|f| f.ends_with(".css")).filter_map(|f| Some((f.clone(), crate::site::file(conn, Mode::Preview, f).ok()??))).collect();
    let lens_text = crate::site::file(conn, Mode::Preview, LENS)?;
    // A lens that does not read as JSON is an error: what a person corrected in it is never written over.
    let lens = match &lens_text {
        None => Value::Null,
        Some(text) => serde_json::from_str(text).map_err(|e| format!("{LENS} 读不出来（{e}）：里面有人改过的内容，这次没有重写它。改好它的 JSON 再认一次。"))?,
    };
    Ok(Input { end: end.to_string(), files, pages, css, lens_text, lens })
}

/// `f`, with a panic inside it caught and told as an error: what goes wrong in recognizing a site never takes
/// the request (or the server) with it.
fn contained<T>(f: impl FnOnce() -> T) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).map_err(|_| BROKE.to_string())
}

const BROKE: &str = "认网站的时候程序出了错（已经拦住了）：这次没认出来，网站的文件一个字节也没动。";

/// Drafts `new` as the lens when there is something to keep (a family, a lens already, a form given a back end), and says so in
/// `summary` (`lens`). The lens holds the rules of every surface: an admin of some surfaces only does not draft
/// it, and `summary` says so (`not_kept`).
/// The site's own forms are given their back end here too (`inbox`), drafted with the lens in one go: the lens
/// keeps which were, so neither is drafted without the other.
fn keep(sys: &crate::System, conn: &Connection, actor: &Actor, end: &str, new: &Value, note: &str, summary: &mut Value) -> Result<(), String> {
    let had = crate::site::exists(conn, Mode::Preview, LENS);
    let mut new = new.clone();
    let mut plan = if actor.ends.is_none() { crate::inbox::plan(conn, &sys.name, end, &summary["forms"], &new)? } else { Default::default() };
    for (i, why) in &plan.why {
        summary["forms"][*i]["not_stored"] = json!(why);
    }
    // A back end that cannot be drafted (a file of it past what such a file may hold) is said on its forms; the
    // lens is kept all the same.
    if let Some(e) = plan.files.iter().find_map(|(path, content)| crate::site::check_file(path, content).err()) {
        let drafted: Vec<Value> = plan.entries.iter().map(|h| h["form"].clone()).collect();
        for f in summary["forms"].as_array_mut().into_iter().flatten().filter(|f| drafted.contains(&f["action"])) {
            f["not_stored"] = json!(format!("表单没有自动接上：{e}"));
        }
        plan = Default::default();
    }
    if !plan.entries.is_empty() {
        let mut all = new[crate::inbox::KEY].as_array().cloned().unwrap_or_default();
        all.extend(plan.entries.iter().cloned());
        new[crate::inbox::KEY] = json!(all);
    }
    // Where each form given a back end is now: what keeps its address answered (`inbox::open`). Only the site's own
    // pages send them.
    if end.is_empty() && actor.ends.is_none() {
        crate::inbox::found_on(&mut new, &summary["forms"]);
    }
    unpaged(&mut summary["forms"]);
    let told = |summary: &mut Value, lens: &Value| crate::inbox::told(&mut summary["forms"], lens);
    if !had && !new["families"].as_array().is_some_and(|f| !f.is_empty()) && plan.entries.is_empty() {
        return Ok(());
    }
    if actor.ends.is_some() {
        summary["not_kept"] = json!("认出来的没有记下来：_server/lens.json 记着每个端认出来的规则，只有管理整个环境的管理员能改它。请这样的管理员再包进来一次。");
        return Ok(());
    }
    let text = serde_json::to_string_pretty(&new).map_err(|e| e.to_string())? + "\n";
    // Over what one file may hold, what was found is still given; only the lens stays as it was.
    if text.len() > crate::site::MAX_FILE_BYTES {
        summary["not_kept"] = json!(format!("认出来的规则有 {:.1} MB，一个文件最多 1 MB：这次没有记下来，_server/lens.json 还是原来的样子；认出来的列表、图片和表单照样列在这里。", text.len() as f64 / 1048576.0));
        return Ok(());
    }
    crate::site::check_file(LENS, &text)?;
    let tx = conn.unchecked_transaction().map_err(|e| format!("写入失败：{e}"))?;
    for (path, content) in &plan.files {
        crate::changes::stage_file(&tx, actor, path, content, note)?;
    }
    crate::changes::stage_file(&tx, actor, LENS, &text, note)?;
    tx.commit().map_err(|e| format!("写入失败：{e}"))?;
    told(summary, &new);
    summary["lens"] = json!(LENS);
    Ok(())
}

/// Recognizes surface `end` of a wrapped site (`sys`) and drafts the lens (only when there is something to keep: a
/// family, or a lens already), here and now on `conn`, however long it takes; what is recognized is then worked out
/// and kept, so that reading it reads no page. What was found, for the person; the site's own files are only read.
pub fn run(sys: &crate::System, conn: &Connection, actor: &Actor, end: &str, note: &str) -> Result<Value, String> {
    let input = gather(conn, end)?;
    let texts = Texts::Rows(&|f| f(conn));
    let (new, mut summary) = contained(|| work(&input, &texts, &|| false))??.unwrap_or_default();
    keep(sys, conn, actor, end, &new, note, &mut summary)?;
    // A read works it out again if this did not.
    let _ = work_out(sys, &|f| f(conn), end, None);
    Ok(summary)
}

/// How long a wrap's answer waits for what is recognized, once the system's writer is free again.
pub const BUDGET: std::time::Duration = std::time::Duration::from_secs(10);
/// A recognition still under way after this long is given up: something in the pages makes it far slower than
/// any site seen.
const GIVE_UP: std::time::Duration = std::time::Duration::from_secs(600);
const STOPPED: &str = "这次认网站停下了：又包进来一次，或者认得太久。";

/// One recognition under way, of one surface of one database.
struct Run {
    pages: std::sync::atomic::AtomicUsize,
    started: std::time::Instant,
    stop: std::sync::atomic::AtomicBool,
    /// How it ended is written (`recognize_runs`): what is left is working out what reading it needs.
    told: std::sync::atomic::AtomicBool,
}

impl Run {
    fn stopped(&self) -> bool {
        self.stop.load(std::sync::atomic::Ordering::SeqCst) || self.started.elapsed() > GIVE_UP
    }
}

/// A database (by its folder) and a surface of it.
type Key = (std::path::PathBuf, String);

/// The recognitions under way.
static RUNS: std::sync::Mutex<Vec<(Key, std::sync::Arc<Run>)>> = std::sync::Mutex::new(Vec::new());
static ENDED: std::sync::Condvar = std::sync::Condvar::new();

fn runs() -> std::sync::MutexGuard<'static, Vec<(Key, std::sync::Arc<Run>)>> {
    RUNS.lock().unwrap_or_else(|e| e.into_inner())
}

/// A new run of `key`: the one before it, if still going, is told to stop.
fn begin(key: &Key) -> std::sync::Arc<Run> {
    let run = std::sync::Arc::new(Run { pages: Default::default(), started: std::time::Instant::now(), stop: Default::default(), told: Default::default() });
    let mut all = runs();
    for (_, r) in all.iter().filter(|(k, _)| k == key) {
        r.stop.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    all.retain(|(k, _)| k != key);
    all.push((key.clone(), run.clone()));
    run
}

fn newest(key: &Key, run: &std::sync::Arc<Run>) -> bool {
    runs().iter().any(|(k, r)| k == key && std::sync::Arc::ptr_eq(r, run))
}

/// Ends a run however its thread ends, a panic included: it is no longer shown as under way.
struct Ending(Key, std::sync::Arc<Run>);

impl Drop for Ending {
    fn drop(&mut self) {
        runs().retain(|(k, r)| !(k == &self.0 && std::sync::Arc::ptr_eq(r, &self.1)));
        ENDED.notify_all();
    }
}

/// Waits until no recognition of surface `end` of `sys` is under way, the work after it that makes reading it read
/// no page included.
pub fn settled(sys: &crate::System, end: &str) {
    let key: Key = (sys.dir.clone(), end.to_string());
    let mut all = runs();
    while all.iter().any(|(k, _)| *k == key) {
        all = ENDED.wait(all).unwrap_or_else(|e| e.into_inner());
    }
}

/// The recognition of surface `end` of `sys` under way (`{pages, seconds}`, else null), and the error the last one
/// ended in (else null); `conn` is `sys`'s.
pub fn state(sys: &crate::System, conn: &Connection, end: &str) -> (Value, Value) {
    let key: Key = (sys.dir.clone(), end.to_string());
    let going = runs().iter().find(|(k, r)| *k == key && !r.told.load(std::sync::atomic::Ordering::SeqCst)).map_or(Value::Null, |(_, r)| json!({ "pages": r.pages.load(std::sync::atomic::Ordering::SeqCst), "seconds": r.started.elapsed().as_secs() }));
    (going, last_run(sys, conn, end)["error"].clone())
}

const CUT_SHORT: &str = "上次认网站没有认完：服务器中途停了。再包进来一次就会重新认。";

/// How the last recognizing of surface `end` of `sys` that went on behind a wrap ended, whether or not the wrap
/// waited for it, and over a restart of the server: what it found, as a wrap gives it (`not_kept` saying why the
/// lens was not drafted), or `{"error": …}`; `Value::Null` while one is under way, and before any. `conn` is `sys`'s.
pub fn last_run(sys: &crate::System, conn: &Connection, end: &str) -> Value {
    let outcome: Option<String> = conn.query_row("SELECT outcome FROM recognize_runs WHERE surface = ?1", [end], |r| r.get(0)).ok();
    let outcome = outcome.and_then(|o| serde_json::from_str::<Value>(&o).ok()).unwrap_or(Value::Null);
    if outcome["begun"] != true {
        return outcome;
    }
    // Begun and not ended: under way here, or cut short by the server stopping.
    let key: Key = (sys.dir.clone(), end.to_string());
    match runs().iter().any(|(k, _)| *k == key) {
        true => Value::Null,
        false => json!({ "error": CUT_SHORT }),
    }
}

/// Writes how the recognizing of surface `end` ended (or that it began, `{"begun": true}`), for `last_run`. What
/// cannot be written is said on stderr: the work itself is done.
fn tell(conn: &Connection, end: &str, outcome: &Value) {
    if let Err(e) = conn.execute("INSERT OR REPLACE INTO recognize_runs(surface, outcome) VALUES (?1, ?2)", crate::db::params![end, outcome.to_string()]) {
        eprintln!("recognize {end:?}: how it went could not be written: {e}");
    }
}

/// Work a wrap left going behind its call: the field of its answer it fills, where its result comes, the run when
/// it is a recognition (how far it got), and what to say if it broke.
struct Behind {
    field: &'static str,
    rx: std::sync::mpsc::Receiver<Value>,
    run: Option<std::sync::Arc<Run>>,
    broke: &'static str,
}

thread_local! {
    /// What a wrap on this thread left behind its call, for `waited` to wait for once the call has let the writer go.
    static BEGUN: std::cell::RefCell<Vec<Behind>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Kept for `waited`; one of the same field left by a call never waited for is dropped.
fn left_behind(b: Behind) {
    BEGUN.with(|all| {
        let mut all = all.borrow_mut();
        all.retain(|x| x.field != b.field);
        all.push(b);
    });
}

/// `work` done behind a wrap's call on a thread of its own, as recognizing is: field `field` of the wrap's answer is
/// what it gives, filled in by `waited` once the call has let the system's writer go, or said not finished
/// (`finished: false`) after `BUDGET`. A panic in it is stopped there and said (`broke`).
pub fn behind_call(field: &'static str, broke: &'static str, work: impl FnOnce() -> Value + Send + 'static) -> Value {
    let (tx, rx) = std::sync::mpsc::sync_channel::<Value>(1);
    match std::thread::Builder::new().name(field.into()).spawn(move || {
        let _ = tx.send(work());
    }) {
        Ok(_) => {
            left_behind(Behind { field, rx, run: None, broke });
            json!({ "finished": false, "seconds": 0 })
        }
        Err(e) => json!({ "error": format!("{broke}（{e}）") }),
    }
}

/// Recognizing after a wrap: begun here, done behind the wrap's call on a thread of its own (`behind`), which
/// holds no connection while it works. What the wrap answers about it is filled in by `waited`, once the call has
/// let the system's writer go. Recognizing never makes a wrap fail: its files are in by then.
pub fn after_wrap(app: &crate::App, sys: &crate::System, conn: &Connection, actor: &Actor, end: &str, note: &str) -> Value {
    let Some(shared) = app.system(&sys.name) else {
        let out = run(sys, conn, actor, end, note).unwrap_or_else(|e| json!({ "error": e }));
        tell(conn, end, &out);
        return out;
    };
    let key: Key = (sys.dir.clone(), end.to_string());
    let task = begin(&key);
    // What the run before it found is no longer what is there.
    tell(conn, end, &json!({ "begun": true }));
    let (tx, rx) = std::sync::mpsc::sync_channel::<Value>(1);
    let (who, end, note) = (actor.clone(), end.to_string(), note.to_string());
    // Made here, so that a thread that never starts ends its run too.
    let ending = Ending(key.clone(), task.clone());
    let spawned = std::thread::Builder::new().name("recognize".into()).spawn(move || {
        let ending = ending;
        let out = behind(&shared, &ending.0, &ending.1, &who, &end, &note).unwrap_or_else(|e| json!({ "error": e }));
        // Written before the run ends (`Ending`), so that whoever sees it is no longer under way finds how it ended.
        let newest = newest(&ending.0, &ending.1);
        if newest {
            if let Some(e) = out["error"].as_str() {
                eprintln!("recognize {:?} {:?}: {e}", ending.0 .0, ending.0 .1);
            }
            tell(&shared.conn(), &end, &out);
            ending.1.told.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        // What reading it needs, worked out before the wrap's answer and while the run still counts as under way
        // (`settled` waits for it), a reader taken for a few pages at a time; a read works it out again if this did
        // not.
        if out["error"].is_null() && newest {
            let _ = work_out(&shared, &|f| f(&shared.read()), &end, None);
        }
        let _ = tx.send(out);
    });
    match spawned {
        Ok(_) => {
            left_behind(Behind { field: "recognized", rx, run: Some(task), broke: BROKE });
            json!({ "finished": false, "pages": 0, "seconds": 0 })
        }
        Err(e) => json!({ "error": format!("没能开始认网站：{e}") }),
    }
}

/// What a wrap answers about recognizing what came in, once its call has let the system's writer go: what was
/// recognized, waited for `BUDGET` at most. Later, it says it is not finished (`finished: false`), and the work goes
/// on behind it to draft the lens itself; `read_recognized` says it is under way (`recognizing`), then how it ended
/// (`last_run`: the lens drafted, or why not; `last_error`). A server stopped meanwhile leaves the lens as it was:
/// wrapping again recognizes again.
pub fn waited(out: &mut Result<Value, String>) {
    waited_within(out, BUDGET);
}

/// `waited`, `budget` at most for all that was left behind together (the wrap's check, then recognizing).
pub fn waited_within(out: &mut Result<Value, String>, budget: std::time::Duration) {
    let begun = BEGUN.with(|b| std::mem::take(&mut *b.borrow_mut()));
    let Ok(out) = out else { return };
    let until = std::time::Instant::now() + budget;
    for b in begun {
        out[b.field] = match b.rx.recv_timeout(until.saturating_duration_since(std::time::Instant::now())) {
            Ok(found) => {
                // A form given a back end now is no problem of the wrap's any more: its address is answered, once
                // published (`check` reads the drafted routes). The check was waited for first.
                let answered: Vec<&str> = found["forms"].as_array().into_iter().flatten().filter(|f| !f["stores_into"].is_null()).filter_map(|f| f["to"].as_str()).collect();
                // Asked with `get_mut`: indexing a check that has no list yet (not finished, or failed) would add a null one.
                if let Some(problems) = out.get_mut("check").and_then(|c| c.get_mut("problems")).and_then(Value::as_array_mut).filter(|_| b.field == "recognized" && !answered.is_empty()) {
                    problems.retain(|p| p["kind"] != "form" || !p["at"].as_str().is_some_and(|at| answered.contains(&at)));
                    let ok = problems.is_empty() && out["check"]["more"].is_null();
                    out["check"]["ok"] = json!(ok);
                }
                found
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                let mut late = json!({ "finished": false, "seconds": budget.as_secs() });
                if let Some(run) = b.run {
                    late["pages"] = json!(run.pages.load(std::sync::atomic::Ordering::SeqCst));
                }
                late
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => json!({ "error": b.broke }),
        };
    }
}

/// Recognizes surface `end` of `sys` behind a wrap's call: its files read on a reader, the work done holding no
/// connection, the writer taken only to draft the lens. If the lens was drafted meanwhile (a person's correction),
/// the work is done again from it, so that no correction is written over.
fn behind(sys: &crate::System, key: &Key, run: &std::sync::Arc<Run>, actor: &Actor, end: &str, note: &str) -> Result<Value, String> {
    for _ in 0..3 {
        let input = gather(&sys.read(), end)?;
        run.pages.store(input.pages.len(), std::sync::atomic::Ordering::SeqCst);
        // A reader is taken for a few pages at a time: none is held while the pages are worked on.
        let texts = Texts::Rows(&|f| f(&sys.read()));
        let (lens, mut summary) = contained(|| work(&input, &texts, &|| run.stopped()))??.ok_or(STOPPED)?;
        let conn = sys.conn();
        if run.stopped() || !newest(key, run) {
            return Err(STOPPED.into());
        }
        if crate::site::file(&conn, Mode::Preview, LENS)? != input.lens_text {
            continue;
        }
        keep(sys, &conn, actor, end, &lens, note, &mut summary)?;
        return Ok(summary);
    }
    Err("认网站的时候 _server/lens.json 一直在被改：这次认出来的没有记下来，免得盖掉改过的内容。再包进来一次就会重新认。".into())
}

/// A field's value on a page as a person reads it, from the values of its places there (`found`, in the field's
/// order): words as written out, a picture or a link as the site path it names, rich text as its markup.
fn shown(field: &Value, files: &Files, page: &str, found: &[(String, String, String, (usize, usize))]) -> Value {
    let kind = field["kind"].as_str().unwrap_or_default();
    let id = field["id"].as_str().unwrap_or_default();
    let mine: Vec<&(String, String, String, (usize, usize))> = found.iter().filter(|f| f.0 == id).collect();
    let address = |v: &str| resolve(files, page, v).or_else(|| reach(files, page, v)).map_or_else(|| json!(v), |p| json!(p));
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
            let text = match field["title_suffix"].as_str() {
                Some(s) if one.1.starts_with(HEAD_TITLE) => without_suffix(&text, s).to_string(),
                _ => text,
            };
            json!(if kind == "date" { iso_date(&text).unwrap_or(text) } else { text })
        }
    }
}

/// A picture file of a surface and where it is used, pages told by their number in `Seen::pages`.
pub struct Picture {
    pub path: String,
    /// The rows that show it, in the order of their pages' addresses: the list (its number in `Seen::lists`), the
    /// page, the field (its number among the list's fields).
    pub used_by: Vec<(u32, u32, u32)>,
    /// The pages that name it, in path order, and the stylesheets.
    pub pages: Vec<u32>,
    pub stylesheets: BTreeSet<String>,
}

/// What is recognized on a surface, applied to its pages as the drafts have them. The rows' values are not kept:
/// `read` works out those it gives. Each page's path is held once, in `pages`; everything else tells a page by its
/// number there.
pub struct Seen {
    /// The lens as the drafts have it (`Value::Null` for none).
    pub lens: Value,
    /// The surface's pages, in path order.
    pub pages: Vec<String>,
    /// Each list (a family of pages that are written, not made from others): what it is (`summary_of`), the
    /// family as the lens has it, and its pages in the order of their addresses.
    pub lists: Vec<(Value, Value, Vec<u32>)>,
    pub listings: Vec<Value>,
    pub other_pages: Vec<u32>,
    pub pictures: Vec<Picture>,
    pub forms: Value,
    /// What a person corrected that no longer meets what was recognized (`orphans`).
    pub orphaned: Vec<Value>,
}

/// What is recognized on a surface, with the surface's files, which reading it needs besides.
struct Kept {
    files: Vec<String>,
    seen: std::sync::Arc<Seen>,
}

/// The surfaces worked out, each with the print it was worked out at (`print_of`), the last used last.
static SEEN: std::sync::Mutex<Vec<(Key, u64, std::sync::Arc<Kept>)>> = std::sync::Mutex::new(Vec::new());
/// The pages of the surfaces kept, at most, but the one used last: what a server holds for them is bounded.
const SEEN_PAGES: usize = 1_000_000;
/// Held by a read that works a surface out: another read waits for it, then finds it kept rather than working it
/// out again beside it. Not by a recognizing, which reads on connections of its own while a read holds one.
// ponytail: one lock for every database; one a database if reads of different systems wait on each other.
static WORKING: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// What was kept of surface `end` of `sys` when its database's print was `print`, made the last used.
fn kept_at(sys: &crate::System, end: &str, print: u64) -> Option<std::sync::Arc<Kept>> {
    let mut all = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let at = all.iter().position(|(k, p, _)| k.0 == sys.dir && k.1 == end && *p == print)?;
    let one = all.remove(at);
    let kept = one.2.clone();
    all.push(one);
    Some(kept)
}

/// What is recognized on surface `end` of `sys`, read on `conn`: worked out once while nothing it is worked out of
/// changes; a read after that reads no page for it.
fn kept_on(sys: &crate::System, conn: &Connection, end: &str) -> Result<std::sync::Arc<Kept>, String> {
    let with = |f: &mut Reading| f(conn);
    let now = print_of(&with, end)?;
    if let Some(kept) = kept_at(sys, end, now) {
        return Ok(kept);
    }
    let _one = WORKING.lock().unwrap_or_else(|e| e.into_inner());
    work_out(sys, &with, end, Some(now))
}

/// Surface `end` of `sys` worked out, read with `with` (a connection a few pages at a time), and kept when its
/// print (`print`, if just read) was the same before and after: nothing it read changed meanwhile.
fn work_out(sys: &crate::System, with: &dyn Fn(&mut Reading), end: &str, print: Option<u64>) -> Result<std::sync::Arc<Kept>, String> {
    let before = match print {
        Some(p) => p,
        None => print_of(with, end)?,
    };
    if let Some(kept) = kept_at(sys, end, before) {
        return Ok(kept);
    }
    let mut input = Err(String::new());
    with(&mut |c| input = gather(c, end));
    let input = input?;
    let seen = contained(|| see(&input, &Texts::Rows(with)))??;
    let kept = std::sync::Arc::new(Kept { files: input.files, seen: std::sync::Arc::new(seen) });
    if print_of(with, end)? == before {
        let mut all = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        all.retain(|(k, _, _)| !(k.0 == sys.dir && k.1 == end));
        all.push(((sys.dir.clone(), end.to_string()), before, kept.clone()));
        while all.len() > 1 && all.iter().map(|(_, _, k)| k.seen.pages.len()).sum::<usize>() > SEEN_PAGES {
            all.remove(0);
        }
    }
    Ok(kept)
}

/// Each page read and parsed once: the family it is in by the lens, the picture files and forms it has.
fn see(input: &Input, texts: &Texts) -> Result<Seen, String> {
    let (lens, end) = (&input.lens, input.end.as_str());
    let files = Files::of(end, input.files.iter().map(String::as_str));
    let mut named = pictures_of(&input.files);
    // The pictures in the order of `named`, by number.
    let mut pics: Vec<&str> = input.files.iter().map(String::as_str).filter(|f| is_picture(f)).collect();
    pics.sort_unstable();
    pics.dedup();
    let pic_no: HashMap<&str, u32> = pics.iter().enumerate().map(|(i, p)| (*p, i as u32)).collect();
    let mut forms = Forms::default();
    let lookup = Lookup::of(lens, end);
    let families = &lookup.families;
    let family_no: HashMap<*const Value, usize> = families.iter().enumerate().map(|(k, f)| (*f as *const Value, k)).collect();
    let pages: Vec<&str> = input.pages.iter().map(String::as_str).collect();
    // Each page's family (its number in `families`, `u32::MAX` for none), and the pictures rows show: the page, the
    // picture, the family, the field.
    let mut of = vec![u32::MAX; pages.len()];
    let mut shows: Vec<(u32, u32, u32, u32)> = vec![];
    // In path order, as the forms are told in the order first written.
    texts.each(&pages, &mut |i, html| {
        let path = pages[i];
        let tree = parse(html);
        pictures_on(&mut named, &files, path, i as u32, html, &tree);
        forms.add(&files, path, html, &tree);
        let family = lookup.family(path, &signature(&tree), &lang_of_page(html, &tree)).filter(|f| f["hidden"] != true);
        let Some((k, f)) = family.and_then(|f| Some((*family_no.get(&(f as *const Value))?, f))) else { return true };
        of[i] = k as u32;
        if f["listing_of"].is_string() {
            return true;
        }
        let shown_by: Vec<(usize, &Value)> = f["fields"].as_array().into_iter().flatten().enumerate().filter(|(_, x)| x["hidden"] != true && matches!(x["kind"].as_str(), Some("picture" | "pictures"))).collect();
        if shown_by.is_empty() {
            return true;
        }
        let found = fields_at(f, html, &places(html, &tree));
        for (n, x) in shown_by {
            let v = shown(x, &files, path, &found);
            for p in v.as_array().cloned().unwrap_or_else(|| vec![v.clone()]) {
                if let Some(no) = p.as_str().and_then(|p| pic_no.get(p)) {
                    shows.push((i as u32, *no, k as u32, n as u32));
                }
            }
        }
        true
    })?;
    // Rows and pages of no list in the order a person counts them.
    let mut order: Vec<u32> = (0..pages.len() as u32).collect();
    order.sort_by(|a, b| natural(pages[*a as usize], pages[*b as usize]));
    let (mut members, mut others, mut listing) = (vec![Vec::new(); families.len()], vec![], vec![0usize; families.len()]);
    for p in &order {
        match of[*p as usize] {
            u32::MAX => others.push(*p),
            k if families[k as usize]["listing_of"].is_string() => listing[k as usize] += 1,
            k => members[k as usize].push(*p),
        }
    }
    // The lists with the most pages first, as a person looks for them.
    let mut lists: Vec<(usize, Vec<u32>)> = members.into_iter().enumerate().filter(|(_, m)| !m.is_empty()).collect();
    lists.sort_by_key(|l| std::cmp::Reverse(l.1.len()));
    let mut list_no = vec![u32::MAX; families.len()];
    for (n, (k, _)) in lists.iter().enumerate() {
        list_no[*k] = n as u32;
    }
    let mut rank = vec![0u32; pages.len()];
    for (r, p) in order.iter().enumerate() {
        rank[*p as usize] = r as u32;
    }
    shows.sort_by_key(|s| rank[s.0 as usize]);
    let mut used_by: Vec<Vec<(u32, u32, u32)>> = vec![Vec::new(); pics.len()];
    for (page, pic, k, field) in shows {
        used_by[pic as usize].push((list_no[k as usize], page, field));
    }
    let lists = lists.into_iter().map(|(k, rows)| (summary_of(families[k], rows.len()), families[k].clone(), rows)).collect();
    let listings = families
        .iter()
        .zip(&listing)
        .filter(|(_, n)| **n > 0)
        .map(|(f, n)| json!({ "id": f["id"], "name": f["name"], "lang": f["lang"], "lists": f["listing_of"], "pages": n }))
        .collect();
    for (path, text) in &input.css {
        css_pictures(&mut named, &files, path, text);
    }
    let pictures = named.into_iter().zip(used_by).map(|((path, (pages, stylesheets)), used_by)| Picture { used_by, path, pages, stylesheets }).collect();
    let mut forms = forms.json();
    unpaged(&mut forms);
    Ok(Seen { lens: lens.clone(), pages: input.pages.clone(), lists, listings, other_pages: others, pictures, forms, orphaned: orphans(lens) })
}

/// Which family of a surface a page is in, by the lens: the one rule every reading of the lens goes by.
struct Lookup<'a> {
    lens: &'a Value,
    /// The surface's families, and their skeletons looked up by their rarest parts.
    families: Vec<&'a Value>,
    sigs: Vec<Vec<u64>>,
    rare: Rare,
    index: Index,
    /// Each language's frame.
    frames: HashMap<&'a str, Vec<u64>>,
    /// The languages the families are in, when recognizing met more than `MAX_LANGS` (`langs_cut`): a page in
    /// another was counted as in none.
    cut: Option<HashSet<&'a str>>,
    /// The pages a family names as its own (`members`: the pages of their own the navigation links to).
    members: HashMap<&'a str, &'a Value>,
    /// Where a person put pages.
    moves: Moves<'a>,
}

impl<'a> Lookup<'a> {
    fn of(lens: &'a Value, end: &str) -> Lookup<'a> {
        let families: Vec<&Value> = lens["families"].as_array().into_iter().flatten().filter(|f| f["end"] == end).collect();
        let sigs: Vec<Vec<u64>> = families.iter().map(|f| unhex(&f["signature"])).collect();
        // A family that names its pages (`members`) or that a person made holds those and the pages put into it,
        // never a page by likeness.
        let likened: Vec<bool> = families.iter().map(|f| f["members"].is_null() && f["id"].as_str().is_none_or(|id| lens["corrections"]["families"][id]["made"] != true)).collect();
        let rare = Rare::of(sigs.iter().zip(&likened).filter(|(_, l)| **l).map(|(s, _)| s.as_slice()));
        let mut index = Index::default();
        for (k, sig) in sigs.iter().enumerate().filter(|(k, _)| likened[*k]) {
            index.put(&rare, sig, k);
        }
        let frames = lens["frames"].as_array().into_iter().flatten().filter(|f| f["end"] == end).filter_map(|f| Some((f["lang"].as_str()?, unhex(&f["signature"])))).collect();
        let members = families.iter().flat_map(|f| f["members"].as_array().into_iter().flatten().filter_map(move |p| Some((p.as_str()?, *f)))).collect();
        let cut = lens["langs_cut"].as_array().is_some_and(|c| c.iter().any(|e| e == end)).then(|| families.iter().map(|f| f["lang"].as_str().unwrap_or_default()).collect());
        Lookup { lens, families, sigs, rare, index, frames, cut, members, moves: Moves::of(&lens["corrections"]) }
    }

    /// The family page `path` (its skeleton `sig`, its language `lang`) is in: where a person put it (`""` for none)
    /// when that family is there; else the family that names it (`members`); else the family of its language that
    /// shares the most of its own parts (its skeleton less its frame), at least `SAME`. A page put into a family that is not there any more is never left out of every family.
    fn family(&self, path: &str, sig: &[u64], lang: &str) -> Option<&'a Value> {
        match self.moves.to(path) {
            Some("") => return None,
            Some(to) => {
                if let Some(f) = self.lens["families"].as_array().into_iter().flatten().find(|f| f["id"] == to) {
                    return Some(f);
                }
            }
            None => {}
        }
        if let Some(f) = self.members.get(path) {
            return Some(f);
        }
        let lang = match &self.cut {
            Some(kept) if !kept.contains(lang) => "",
            _ => lang,
        };
        let own = minus(sig, self.frames.get(lang).map(Vec::as_slice).unwrap_or_default());
        best(self.index.near(&self.rare, &own).into_iter().filter(|k| self.families[*k]["lang"].as_str().unwrap_or_default() == lang).map(|k| (jaccard(&own, &self.sigs[k]), self.families[k])))
    }
}

/// The values page `path` has as a row of its list (`family`), by field id, from its places (`all`).
fn row(family: &Value, files: &Files, path: &str, html: &str, all: &[Place]) -> serde_json::Map<String, Value> {
    let found = fields_at(family, html, all);
    let mut values = serde_json::Map::new();
    for f in family["fields"].as_array().into_iter().flatten().filter(|f| f["hidden"] != true) {
        values.insert(f["id"].as_str().unwrap_or_default().to_string(), shown(f, files, path, &found));
    }
    values
}

/// Rows `read_recognized` gives of each list at most.
const MAX_ROWS: usize = 200;
/// A value longer than this many characters is given cut, `…` at its end.
const VALUE_CHARS: usize = 2000;
/// An answer of `read_recognized` is at most this many bytes as written (a chat cuts a tool's answer at 200,000).
const ANSWER_BYTES: usize = 150_000;

/// Items `offset..offset + rows` of a list `len` long; `truncated` tells its length (by `name`) when that is not
/// all of it.
fn part(offset: usize, rows: usize, name: String, len: usize, truncated: &mut serde_json::Map<String, Value>) -> std::ops::Range<usize> {
    let r = offset.min(len)..offset.saturating_add(rows).min(len);
    if r.start > 0 || r.end < len {
        truncated.insert(name, json!(len));
    }
    r
}

/// `v` with its words cut at `chars` characters and its lists at `items`; `cuts` counts what was cut.
fn cut(v: Value, chars: usize, items: usize, cuts: &mut usize) -> Value {
    match v {
        Value::String(s) if s.chars().count() > chars => {
            *cuts += 1;
            Value::String(s.chars().take(chars).collect::<String>() + "…")
        }
        Value::Array(a) => {
            if a.len() > items {
                *cuts += 1;
            }
            Value::Array(a.into_iter().take(items).map(|x| cut(x, chars, items, cuts)).collect())
        }
        Value::Object(o) => Value::Object(o.into_iter().map(|(k, x)| (k, cut(x, chars, items, cuts))).collect()),
        v => v,
    }
}

/// What `read` gives, from `seen` and the surface it was worked out of (`input`, its pages read from `texts`): `rows`
/// items of each list from `offset`, words cut at `chars`. Only the pages of the rows given are read.
fn answer(kept: &Kept, end: &str, texts: &Texts, rows: usize, offset: usize, list: Option<&str>, chars: usize) -> Result<Value, String> {
    let seen = &kept.seen;
    let files = Files::of(end, kept.files.iter().map(String::as_str));
    let path = |n: &u32| seen.pages[*n as usize].as_str();
    let mut truncated = serde_json::Map::new();
    let mut cuts = 0usize;
    let mut rows_of = |family: &Value, pages: &[u32]| -> Result<Vec<Value>, String> {
        let paths: Vec<&str> = pages.iter().map(path).collect();
        let mut out = Vec::with_capacity(paths.len());
        texts.each(&paths, &mut |k, html| {
            let values = row(family, &files, paths[k], html, &places(html, &parse(html)));
            out.push(json!({ "page": paths[k], "values": cut(Value::Object(values), chars, rows, &mut cuts) }));
            true
        })?;
        Ok(out)
    };
    let lists: Vec<Value> = match list {
        Some(id) => {
            let (summary, family, pages) = seen.lists.iter().find(|(s, _, _)| s["id"] == id).ok_or_else(|| format!("没有叫“{id}”的一组页面：不写 list，read_recognized 会列出每一组。"))?;
            let r = part(offset, rows, format!("{id}.rows"), pages.len(), &mut truncated);
            let mut one = summary.clone();
            one["rows"] = json!(rows_of(family, &pages[r])?);
            vec![one]
        }
        None => {
            let r = part(offset, rows, "lists".into(), seen.lists.len(), &mut truncated);
            let mut out = vec![];
            for (summary, family, pages) in &seen.lists[r] {
                let r = part(0, rows, format!("{}.rows", summary["id"].as_str().unwrap_or_default()), pages.len(), &mut truncated);
                let mut one = summary.clone();
                one["rows"] = json!(rows_of(family, &pages[r])?);
                out.push(one);
            }
            out
        }
    };
    let r = part(offset, rows, "pictures".into(), seen.pictures.len(), &mut truncated);
    let pictures: Vec<Value> = seen.pictures[r]
        .iter()
        .map(|p| {
            let used_by: Vec<Value> = p
                .used_by
                .iter()
                .take(rows)
                .map(|(l, page, f)| {
                    let family = &seen.lists[*l as usize].1;
                    json!({ "list": family["id"], "page": path(page), "field": family["fields"][*f as usize]["id"] })
                })
                .collect();
            json!({ "path": p.path, "used_by": used_by, "uses": p.used_by.len(), "on_pages": p.pages.len(), "pages": p.pages.iter().take(5).map(path).collect::<Vec<_>>(), "stylesheets": p.stylesheets.iter().take(rows).collect::<Vec<_>>() })
        })
        .collect();
    let forms = seen.forms.as_array().map(Vec::as_slice).unwrap_or_default();
    let mut forms = json!(&forms[part(offset, rows, "forms".into(), forms.len(), &mut truncated)]);
    crate::inbox::told(&mut forms, &seen.lens);
    let other_pages: Vec<&str> = seen.other_pages[part(offset, rows, "other_pages".into(), seen.other_pages.len(), &mut truncated)].iter().map(path).collect();
    let listings = &seen.listings[part(offset, rows, "listings".into(), seen.listings.len(), &mut truncated)];
    let orphaned = &seen.orphaned[part(offset, rows, "orphaned".into(), seen.orphaned.len(), &mut truncated)];
    if cuts > 0 {
        truncated.insert("values".into(), json!(cuts));
    }
    Ok(json!({
        "end": end,
        "lens": if seen.lens.is_null() { Value::Null } else { json!(LENS) },
        "lists": lists,
        "listings": listings,
        "other_pages": other_pages,
        "pictures": pictures,
        "picture_count": seen.pictures.len(),
        "forms": forms,
        "inboxes": crate::inbox::shown(&seen.lens),
        "orphaned": orphaned,
        "truncated": truncated,
    }))
}

/// `out`, an answer of `read`, cut to `limit` bytes as written: the last items of the largest of its lists go
/// first, and `truncated` tells how long each list cut is.
fn fit(out: &mut Value, limit: usize) {
    struct Cut {
        at: String,
        name: String,
        len: usize,
        sizes: Vec<usize>,
        sum: usize,
    }
    let mut total = out.to_string().len();
    // What `truncated` may still grow by as lists are cut.
    let margin = 16 << 10;
    if total.saturating_add(margin) <= limit {
        return;
    }
    let sizes = |v: &Value| v.as_array().into_iter().flatten().map(|x| x.to_string().len() + 1).collect::<Vec<usize>>();
    let mut cuts: Vec<Cut> = ["lists", "listings", "other_pages", "pictures", "forms", "orphaned"]
        .iter()
        .map(|name| {
            // A list is counted without its rows, which are cut on their own.
            let sizes: Vec<usize> = match *name {
                "lists" => out[*name].as_array().into_iter().flatten().map(|l| (l.to_string().len() + 1).saturating_sub(l["rows"].to_string().len())).collect(),
                _ => sizes(&out[*name]),
            };
            let len = out["truncated"][*name].as_u64().map_or(sizes.len(), |n| n as usize);
            Cut { at: format!("/{name}"), name: name.to_string(), len, sum: sizes.iter().sum(), sizes }
        })
        .collect();
    for (k, list) in out["lists"].as_array().into_iter().flatten().enumerate() {
        let sizes = sizes(&list["rows"]);
        let len = list["pages"].as_u64().map_or(sizes.len(), |n| n as usize);
        cuts.push(Cut { at: format!("/lists/{k}/rows"), name: format!("{}.rows", list["id"].as_str().unwrap_or_default()), len, sum: sizes.iter().sum(), sizes });
    }
    while total.saturating_add(margin) > limit {
        let Some(k) = (0..cuts.len()).filter(|k| !cuts[*k].sizes.is_empty()).max_by_key(|k| cuts[*k].sum) else { break };
        let gone = cuts[k].sizes.pop().unwrap_or_default();
        cuts[k].sum = cuts[k].sum.saturating_sub(gone);
        total = total.saturating_sub(gone);
        if let Some(a) = out.pointer_mut(&cuts[k].at).and_then(Value::as_array_mut) {
            a.pop();
        }
        out["truncated"][cuts[k].name.as_str()] = json!(cuts[k].len);
        if cuts[k].at == "/lists" {
            // A list gone takes its rows with it.
            let rows = format!("/lists/{}/rows", cuts[k].sizes.len());
            if let Some(c) = cuts.iter_mut().find(|c| c.at == rows) {
                total = total.saturating_sub(c.sum);
                c.sizes.clear();
                c.sum = 0;
            }
        }
    }
}

/// What was recognized on surface `end`, read from the lens as the drafts have it and applied to the pages as they
/// are now: each list (a family of pages that are written, not made from others) with its fields and `rows` of
/// its rows, the picture files with the rows and pages that use them, the forms, the pages outside any list —
/// `rows` of each from `offset` (with `list`, only that list, its rows from `offset`), what was left out told in
/// `truncated`, the whole under `ANSWER_BYTES`; and whether a recognition of it is under way. Writes nothing.
pub fn read(sys: &crate::System, conn: &Connection, end: &str, rows: usize, offset: usize, list: Option<&str>) -> Result<Value, String> {
    let ends = crate::ends::load(conn, true);
    if !end.is_empty() && !ends.iter().any(|e| e.name == end) {
        let known: Vec<&str> = ends.iter().map(|e| e.name.as_str()).collect();
        return Err(format!("没有叫“{end}”的端。现有的端：{}；网站本身用空的名字。", if known.is_empty() { "只有网站本身".to_string() } else { known.join("、") }));
    }
    let kept = kept_on(sys, conn, end)?;
    let texts = Texts::Rows(&|f| f(conn));
    let mut out = contained(|| answer(&kept, end, &texts, rows.min(MAX_ROWS), offset, list, VALUE_CHARS))??;
    // The bytes of each picture given, as stored: a reference says them, a row's are read. Never kept with what was
    // seen, which a picture's new bytes do not change.
    for p in out["pictures"].as_array_mut().into_iter().flatten() {
        let path = p["path"].as_str().unwrap_or_default().to_string();
        let (sha, size) = match crate::site::stored(conn, Mode::Preview, &path) {
            Ok(Some(crate::site::Stored::Blob(b))) => (Some(b.blob.to_string()), Some(b.size)),
            Ok(Some(stored)) => match stored.bytes(&path, &sys.site_files()) {
                Ok(bytes) => (Some(hex::encode(<sha2::Sha256 as sha2::Digest>::digest(&bytes))), Some(bytes.len() as u64)),
                Err(_) => (None, None),
            },
            _ => (None, None),
        };
        p["sha256"] = json!(sha);
        p["size"] = json!(size);
    }
    let (going, error) = state(sys, conn, end);
    out["recognizing"] = going;
    out["last_error"] = error;
    // What the run behind a wrap said, but the lists it found: those are given above, as they are now.
    out["last_run"] = match last_run(sys, conn, end) {
        Value::Object(mut o) => {
            o.retain(|k, _| ["pages", "lens", "not_kept", "error"].contains(&k.as_str()));
            Value::Object(o)
        }
        _ => Value::Null,
    };
    fit(&mut out, ANSWER_BYTES);
    Ok(out)
}

/// Everything recognized on surface `end`, nothing cut: what `read` gives part of. For measuring, and comparing
/// what one build recognizes with another's; never a tool's answer.
pub fn read_all(sys: &crate::System, conn: &Connection, end: &str) -> Result<Value, String> {
    let kept = kept_on(sys, conn, end)?;
    answer(&kept, end, &Texts::Rows(&|f| f(conn)), usize::MAX, 0, None, usize::MAX)
}

/// What is recognized on surface `end` of `sys` (`Seen`), for a screen that shows it: worked out as `read` works it
/// out, and kept with what `read` keeps.
pub fn seen_on(sys: &crate::System, conn: &Connection, end: &str) -> Result<std::sync::Arc<Seen>, String> {
    Ok(kept_on(sys, conn, end)?.seen.clone())
}

/// Where page `page` of surface `end` shows the picture file `picture` in an `<img>`: the element's number as the
/// canvas counts them (`canvas::tags`) and the address that names the picture as written (its `src`, else the
/// first of its `srcset` that does), in page order. An address is read as recognizing reads it (`resolve`).
pub fn shown_at(end: &str, page: &str, html: &str, picture: &str) -> Vec<(usize, String)> {
    let files = Files::of(end, std::iter::once(picture));
    let names = |a: &str| resolve(&files, page, a).is_some();
    let mut out = vec![];
    for tag in crate::canvas::tags(html).iter().filter(|t| t.name == "img") {
        let attrs = crate::canvas::attrs(html, tag);
        let src = attrs.iter().filter(|a| a.name == "src").map(|a| a.value.as_str());
        let set = attrs.iter().filter(|a| a.name == "srcset").flat_map(|a| a.value.split(',').filter_map(|part| part.split_whitespace().next()));
        if let Some(written) = src.chain(set).find(|a| names(a)) {
            out.push((tag.n, written.to_string()));
        }
    }
    out
}

/// The family a page belongs to, by the lens: where a person put it, else the family of its surface and language
/// whose own parts it shares most of (at least `SAME`).
pub fn family_of<'a>(lens: &'a Value, end: &str, path: &str, html: &str) -> Option<&'a Value> {
    let tree = parse(html);
    Lookup::of(lens, end).family(path, &signature(&tree), &lang_of_page(html, &tree))
}

/// Where each field of `family` lies in a page now, worked out from the page: (field id, place, value as written,
/// byte range), in the order of the field's places; a repeat (`[*]`) gives each of its items, in page order. A
/// place the page does not have is left out.
pub fn fields_in(family: &Value, html: &str) -> Vec<(String, String, String, (usize, usize))> {
    fields_at(family, html, &places(html, &parse(html)))
}

/// `fields_in`, from the page's places (`all`) worked out already.
fn fields_at(family: &Value, html: &str, all: &[Place]) -> Vec<(String, String, String, (usize, usize))> {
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

// ---- what a person edits ----

/// What a place of a page is, by its path: a text (`…/#2`), an attribute's value (`…/img[1]@src`), an element.
fn what_of(place: &str) -> What {
    match place.rsplit('/').next().unwrap_or_default() {
        last if last.starts_with('#') => What::Text,
        last if last.contains('@') => What::Attr,
        _ => What::El,
    }
}

/// A place's value as a form shows and edits it (`raw`, as the page writes it): written out, spaces made one; what
/// follows a label's colon (`after_colon`); a page title without the site's name it ends with (`title_suffix`); a
/// rich text's markup as it is.
fn as_edited(field: &Value, place: &str, raw: &str) -> String {
    match what_of(place) {
        What::El => raw.trim().to_string(),
        What::Attr => decode(raw).trim().to_string(),
        What::Text => {
            let text = decode(raw).trim().to_string();
            let text = if field["after_colon"] == true { after_colon(&text).to_string() } else { text };
            match field["title_suffix"].as_str() {
                Some(s) if place.starts_with(HEAD_TITLE) => without_suffix(&text, s).to_string(),
                _ => text,
            }
        }
    }
}

/// The words before each place of a page that could name what follows (`label_words`, not a link's): for each
/// place, the last such text before it, by its number among the places, and those words.
struct Near {
    before: Vec<Option<usize>>,
    words: HashMap<usize, String>,
}

impl Near {
    fn of(all: &[Place]) -> Near {
        let (mut before, mut words, mut last) = (Vec::with_capacity(all.len()), HashMap::new(), None);
        for (k, p) in all.iter().enumerate() {
            before.push(last);
            if p.what == What::Text {
                if let Some(w) = label_words(&decode(&p.value)).filter(|_| tag_of(element_of(&p.path)) != "a") {
                    words.insert(k, w);
                    last = Some(k);
                }
            }
        }
        Near { before, words }
    }

    /// Whether `label` still names place `k` as recognizing named it: the last words before it, in its row or its
    /// box (`named`). A label written into the value itself, up to a colon (`colon`), is the start of the value.
    fn names(&self, all: &[Place], k: usize, label: &str, colon: bool) -> bool {
        if colon {
            let text = decode(&all[k].value);
            return text.trim_start().strip_prefix(label).is_some_and(|rest| rest.trim_start().starts_with([':', '：']));
        }
        let last = self.before[k].map(|j| (all[j].path.clone(), self.words[&j].clone()));
        named(&last, &all[k].path).is_some_and(|w| w == label)
    }
}

/// `path` with its sibling numbers left out (`/table[1]/tr[3]/td[2]/#1` is `/table[]/tr[]/td[]/#`): what places
/// that moved among their siblings share.
fn unnumbered(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    let mut skip = false;
    for c in path.chars() {
        match c {
            ']' => {
                skip = false;
                out.push(c);
            }
            _ if skip => {}
            '[' => {
                skip = true;
                out.push(c);
            }
            c if c.is_ascii_digit() && out.ends_with('#') => {}
            c => out.push(c),
        }
    }
    out
}

/// Where field `field` is on a page (its places `all`): its own place while the words it was named by (`label`)
/// still stand before it, or when it was named by none; else the one place of its shape they stand before. `None`
/// when they stand before no place of its shape, or before more than one.
fn located(field: &Value, all: &[Place], near: &Near) -> Option<String> {
    let id = field["id"].as_str()?;
    let Some(label) = field["label"].as_str() else { return Some(id.to_string()) };
    let colon = field["after_colon"] == true;
    if all.iter().position(|p| p.path == id).is_some_and(|k| near.names(all, k, label, colon)) {
        return Some(id.to_string());
    }
    let shape = unnumbered(id);
    let moved: Vec<&Place> = all.iter().enumerate().filter(|(k, p)| unnumbered(&p.path) == shape && near.names(all, *k, label, colon)).map(|(_, p)| p).collect();
    match moved.as_slice() {
        [one] => Some(one.path.clone()),
        _ => None,
    }
}

/// A family of `field` alone, read where it is now (`own`: see `located`).
fn moved_to(field: &Value, own: &str) -> Value {
    let id = field["id"].as_str().unwrap_or_default();
    let mut f = field.clone();
    f["places"] = field["places"].as_array().into_iter().flatten().map(|p| if p == id { json!(own) } else { p.clone() }).collect();
    json!({ "fields": [f] })
}

/// A field of a page as a person edits it: the lens's field, the value the form shows (its own place's, else its
/// first's), the places that hold that same value besides (`copies`: a save writes them too), every value its
/// places hold (a gallery's pictures, in page order; as the page writes them), and whether the words it was named
/// by stand before no place of the page any more (`lost`: shown, not written).
pub struct Editable {
    pub field: Value,
    pub value: String,
    pub copies: Vec<String>,
    pub values: Vec<String>,
    pub lost: bool,
}

/// The fields of `family` a person edits on page `html`, hidden ones left out, in the family's order.
pub fn editable(family: &Value, html: &str) -> Vec<Editable> {
    let all = places(html, &parse(html));
    let near = Near::of(&all);
    let fields = family["fields"].as_array().into_iter().flatten().filter(|f| f["hidden"] != true);
    fields
        .filter_map(|f| {
            let id = f["id"].as_str()?;
            let own = located(f, &all, &near);
            let at = own.as_deref().unwrap_or(id);
            let mine: Vec<(String, String)> = fields_at(&moved_to(f, at), html, &all).into_iter().map(|x| (x.1.clone(), as_edited(f, &x.1, &x.2))).collect();
            let value = mine.iter().find(|(p, _)| p == at).or(mine.first())?.1.clone();
            let copies = mine.iter().filter(|(p, v)| p != at && *v == value).map(|(p, _)| p.clone()).collect();
            Some(Editable { field: f.clone(), value, copies, values: mine.into_iter().map(|(_, v)| v).collect(), lost: own.is_none() })
        })
        .collect()
}

/// The site path a page (`page`, of surface `end`) names with `address` (a picture's `src`, a link's `href`), when it
/// is one of the site's: as recognizing reads addresses.
pub fn site_path(end: &str, page: &str, address: &str) -> Option<String> {
    reach(&Files::of(end, std::iter::empty()), page, address)
}

/// Page `html` (at `path`) with field `id` of `family` written `new` where it holds `was`, the value the form
/// showed: its own place and every copy that holds the same, through the canvas's functions (`template`: as
/// `canvas::put_text` asks). Refused, nothing written: when the page no longer holds `was` there; when the words the
/// field was named by stand before no one place of its shape (`located`); when the canvas cannot write a place;
/// when the page would then read otherwise than `new` there, or change any other field. Gives the page written and
/// how many places were.
pub fn write_field(family: &Value, path: &str, html: &str, id: &str, was: &str, new: &str, template: bool) -> Result<(String, usize), String> {
    let field = family["fields"].as_array().into_iter().flatten().find(|f| f["id"] == id).ok_or("这一项已经不在这组页面里了：请刷新再改。")?;
    // As a page shows text: white space one space.
    let new = new.split_whitespace().collect::<Vec<_>>().join(" ");
    let all = places(html, &parse(html));
    let own = located(field, &all, &Near::of(&all)).ok_or_else(|| format!("「{}」已经不在这一项前面了，这个页面改过：请在页面上改这一处。", field["label"].as_str().unwrap_or_default()))?;
    let one = moved_to(field, &own);
    let mine: Vec<(String, String, (usize, usize))> = fields_at(&one, html, &all).into_iter().map(|x| (x.1.clone(), as_edited(field, &x.1, &x.2), x.3)).collect();
    if mine.iter().find(|x| x.0 == own).or(mine.first()).is_none_or(|x| x.1 != was.trim()) {
        return Err("这一项在你打开以后被改过了：请刷新再改。".into());
    }
    let mut targets: Vec<&(String, String, (usize, usize))> = mine.iter().filter(|x| x.1 == was.trim()).collect();
    // The last first: what comes before a write stays where it was.
    targets.sort_by_key(|x| std::cmp::Reverse(x.2 .0));
    let mut out = html.to_string();
    for (place, _, range) in &targets {
        out = write_place(field, path, &out, place, *range, &new, template)?;
    }
    // The page reads `new` there, and every other place of it (text, attribute and what each element holds) as
    // before.
    let after = places(&out, &parse(&out));
    let reads = fields_at(&one, &out, &after).into_iter().filter(|x| as_edited(field, &x.1, &x.2) == new).count();
    let others = |all: Vec<Place>| -> Vec<(String, String)> { all.into_iter().filter(|p| !targets.iter().any(|t| t.0 == p.path)).map(|p| (p.path, p.value)).collect() };
    if reads < targets.len() || others(all) != others(after) {
        return Err("这样写回去，页面读出来和你写的不一样：请在页面上改这一处。".into());
    }
    Ok((out, targets.len()))
}

/// One place (`place`, at bytes `a..b` of `html`) written `new`: a text through `canvas::put_text`, at the one text
/// the canvas finds there (a title's site name and a value's label kept as written); a link's address through
/// `canvas::set_link`; a picture's words through `canvas::set_alt`. Nothing else is written from a form.
fn write_place(field: &Value, path: &str, html: &str, place: &str, (a, b): (usize, usize), new: &str, template: bool) -> Result<String, String> {
    let cannot = || "这一处不能在这里改：请在页面上改。".to_string();
    match what_of(place) {
        What::Text => {
            let raw = &html[a..b];
            // The text as the page writes it, without the white space around it.
            let (mut from, mut to) = (a + (raw.len() - raw.trim_start().len()), b - (raw.len() - raw.trim_end().len()));
            if field["after_colon"] == true {
                let i = html[from..to].find([':', '：']).ok_or_else(cannot)?;
                let rest = &html[from + i..to];
                from += i + rest.len() - rest.trim_start_matches([':', '：']).trim_start().len();
            }
            // The site's name a title ends with stays as the page writes it: the title gets it again.
            if let Some(s) = field["title_suffix"].as_str().filter(|_| place.starts_with(HEAD_TITLE)) {
                let written = decode(&html[from..to]);
                if without_suffix(&written, s) != written {
                    if !html[from..to].ends_with(s) {
                        return Err(cannot());
                    }
                    to -= s.len();
                    to -= html[from..to].len() - html[from..to].trim_end().len();
                }
            }
            // Only where the canvas finds a text of the page: never in a script, never in a template's code. A
            // page's `<title>` is no text of its body; it is written as one.
            let texts = crate::canvas::texts(path, html);
            let spot = match texts.iter().filter(|(x, y, _)| *x <= from && to <= *y).collect::<Vec<_>>().as_slice() {
                [(_, _, spot)] => *spot,
                [] if place.starts_with(HEAD_TITLE) => crate::canvas::Spot::Markup,
                _ => return Err(cannot()),
            };
            crate::canvas::put_text(html, from, to, spot, new, template)
        }
        What::Attr => {
            let tag = crate::canvas::tags(html).into_iter().find(|t| t.start <= a && b <= t.open_end).ok_or_else(cannot)?;
            match place.rsplit_once('@').map(|(_, n)| n) {
                Some("href") => crate::canvas::set_link(html, tag.n, new).map(|(out, _)| out),
                Some("alt") => crate::canvas::set_alt(html, tag.n, new).map(|(out, _)| out),
                _ => Err(cannot()),
            }
        }
        What::El => Err(cannot()),
    }
}

/// The fields a page's form shows at most: a page in no list may hold thousands of texts.
pub const MAX_FORM: usize = 300;

/// The site's name the titles of page `html`'s language end with on surface `end`, as recognizing found it.
pub fn title_suffix_of(lens: &Value, end: &str, html: &str) -> Option<String> {
    let lang = lang_of_page(html, &parse(html));
    lens["frames"].as_array()?.iter().find(|f| f["end"] == end && f["lang"] == lang.as_str())?["title_suffix"].as_str().map(String::from)
}

/// What a page in no list shows that a person edits, under the heading each is under, in reading order: each text,
/// each picture and its words, each link; of its `<head>`, its title. Not what page `other` (another of the
/// surface's) holds at the same place, the same: the menu, the foot, what every page has. At most `MAX_FORM`.
/// `suffix`: the site's name its title ends with. Each field is its own place (`id`, `places`), named by what it
/// is, of a kind the form edits.
pub fn page_fields(html: &str, other: Option<&str>, suffix: Option<&str>) -> Vec<(String, Vec<Editable>)> {
    let all = places(html, &parse(html));
    let shared: HashSet<(String, String)> = other.map(|o| places(o, &parse(o)).into_iter().map(|p| (p.path, p.value)).collect()).unwrap_or_default();
    let mut groups: Vec<(String, Vec<Editable>)> = vec![(String::new(), vec![])];
    let mut count = 0;
    for p in &all {
        if count >= MAX_FORM {
            break;
        }
        if decode(&p.value).trim().is_empty() || shared.contains(&(p.path.clone(), p.value.clone())) {
            continue;
        }
        let tag = tag_of(element_of(&p.path));
        let (title, head) = (p.path.starts_with(HEAD_TITLE), p.path.starts_with("/html[1]/head[1]"));
        let heading = matches!(tag, "h1" | "h2" | "h3" | "h4" | "h5" | "h6");
        let (kind, word) = match (p.what, p.path.rsplit_once('@').map(|(_, a)| a)) {
            (What::Text, _) if title => ("text", "页面标题"),
            _ if head => continue,
            (What::Text, _) if heading => ("text", "标题"),
            (What::Text, _) => ("text", "文字"),
            (What::Attr, Some("src")) if tag == "img" => ("picture", "图片"),
            (What::Attr, Some("alt")) if tag == "img" => ("text", "图片说明"),
            (What::Attr, Some("href")) if tag == "a" => ("link", "链接"),
            _ => continue,
        };
        let mut field = json!({ "id": p.path, "places": [p.path], "kind": kind, "name": word });
        if let Some(s) = suffix.filter(|_| title) {
            field["title_suffix"] = json!(s);
        }
        let value = as_edited(&field, &p.path, &p.value);
        if heading && p.what == What::Text {
            groups.push((value.clone(), vec![]));
        }
        if let Some(g) = groups.last_mut() {
            g.1.push(Editable { field, values: vec![value.clone()], value, copies: vec![], lost: false });
        }
        count += 1;
    }
    groups.retain(|g| !g.1.is_empty());
    groups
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
        assert_eq!(by("Finish")["kind"], "text", "no page of its own for any of its values");
        assert_eq!(by("Finish")["values"], json!(["Ash", "Maple", "Oak"]));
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

    /// Pages cut off at every character, and odd pieces of markup: read, recognized and read back with no panic.
    #[test]
    fn a_page_cut_off_anywhere_or_written_oddly_is_read_without_a_panic() {
        let (_, english) = item(3);
        let chinese = page("茶杯", "<h1>青瓷茶杯</h1><ul class=\"params\"><li>型号：WT-1</li><li>材质：柴烧陶土</li></ul><img src=\"img/茶.jpg\" srcset=\"img/a.jpg 2x\"><div class=\"content\"><p>手工做的 &amp; 每只都不一样 &#x1F375; &#xFFFFFFFF; &#;</p></div><form action=\"/inquiry.php\" method=\"post\"><input name=\"name\"><textarea name=\"m\">");
        let odd = ["", "<", ">", "<<<>>>", "</p></p></div>", "<a href=", "<img src=\"", "<img src='x.png", "<!--", "<!-- x -->", "<script>", "<style>a{}", "<p>\u{0}</p>", "<html lang=>", "<html lang=\"\">", "<a href=\"../../../../x.html\">x</a>", "<a href=\"//x\">", "<form><input>", "<svg><a href=x>", "<title>", "<p class=\"   \">", "<li><li><li>", "<table><tr><td>a:<td>b", "&#99999999999;", "&", "&amp", "<meta name=description content=", "<img src=\"a.png\" src=\"b.png\">", "<div class=\"w-1/2\"><p>x</p></div><div class=\"w-1/2\"><p>y</p></div>"];
        let mut pages: Vec<(String, String)> = odd.iter().enumerate().map(|(i, s)| (format!("odd-{i}.html"), s.to_string())).collect();
        for (n, html) in [english, chinese].iter().enumerate() {
            for cut in (0..=html.len()).filter(|i| html.is_char_boundary(*i)) {
                let piece = &html[..cut];
                let t = parse(piece);
                let _ = (signature(&t), places(piece, &t), nav_links(piece, &t, "a/b.html", &Files::of("", std::iter::empty())), lang_of_page(piece, &t));
                if cut % 7 == 0 {
                    pages.push((format!("cut-{n}-{cut}.html"), piece.to_string()));
                }
            }
        }
        pages.extend((1..=12).map(item));
        // Families whose pages each write an attribute twice, or a class that makes two places one path.
        pages.extend((13..=24).map(item).map(|(p, h)| (p.replace("item-", "twice-"), h.replace("<main>", "<main class=\"twice\">").replace("<img class=", "<img src=\"dup.png\" class="))));
        pages.extend((25..=36).map(item).map(|(p, h)| (p.replace("item-", "slash-"), h.replace("<main>", "<main class=\"slash\"><div class=\"w-1/2\"><p>a</p></div><div class=\"w-1/2\"><p>b</p></div>"))));
        let (lens, _) = recognize("", &pages, &Value::Null);
        assert!(lens["families"].as_array().unwrap().iter().any(|f| f["address"] == "twice-#.html"), "{lens:#}");
        let files: Vec<String> = pages.iter().map(|(p, _)| p.clone()).chain(["img/a.jpg".to_string()]).collect();
        let input = Input { end: String::new(), files, pages: pages.iter().map(|(p, _)| p.clone()).collect(), css: vec![("a.css".into(), "url(".into())], lens_text: None, lens: lens.clone() };
        let texts = Texts::Held(pages.iter().map(|(p, h)| (p.as_str(), h.as_str())).collect());
        let seen = see(&input, &texts).unwrap();
        let _ = answer(&Kept { files: input.files.clone(), seen: std::sync::Arc::new(seen) }, "", &texts, 3, 1, None, 10).unwrap();
        for f in lens["families"].as_array().unwrap() {
            for (_, html) in &pages {
                let found = fields_in(f, html);
                for field in f["fields"].as_array().unwrap() {
                    let _ = shown(field, &Files::of("", std::iter::empty()), "a.html", &found);
                }
            }
        }
    }

    /// The families looked up by their rarest parts are those comparing every skeleton with every family finds.
    #[test]
    fn families_found_by_their_rare_parts_are_those_every_comparison_finds() {
        let seed = std::cell::Cell::new(7u64);
        let next = || {
            seed.set(seed.get().wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407));
            seed.get() >> 33
        };
        // Skeletons made from a few shapes, each with some parts left out and some of its own: some one family, some not.
        let shapes: Vec<Vec<u64>> = (0..12).map(|s| (0..10 + s * 3).map(|k| (s * 100 + k) as u64 % 230).collect()).collect();
        let sigs: Vec<Vec<u64>> = (0..400)
            .map(|_| {
                let shape = &shapes[next() as usize % shapes.len()];
                let mut sig: Vec<u64> = shape.iter().copied().filter(|_| next() % 9 != 0).chain((0..next() % 4).map(|_| 1000 + next() % 50)).collect();
                sig.sort_unstable();
                sig.dedup();
                sig
            })
            .collect();
        let idx: Vec<usize> = (0..sigs.len()).collect();
        let refs: Vec<&[u64]> = sigs.iter().map(Vec::as_slice).collect();
        let facts: Vec<Facts> = sigs.iter().map(|s| Facts { sig: s.as_slice().into(), lang: String::new(), links: vec![] }).collect();
        let fast = group(&facts, &idx, "", &Rare::of(refs.iter().copied()), &|| false).unwrap();
        // Every family compared with, as it was first written.
        let mut by: HashMap<&[u64], Vec<usize>> = HashMap::new();
        for &i in &idx {
            by.entry(refs[i]).or_default().push(i);
        }
        let mut groups: Vec<(&[u64], Vec<usize>)> = by.into_iter().collect();
        groups.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then(a.1[0].cmp(&b.1[0])));
        let mut slow: Vec<(Vec<u64>, Vec<usize>)> = vec![];
        for (sig, members) in groups {
            match best(slow.iter().enumerate().map(|(k, f)| (jaccard(sig, &f.0), k))) {
                Some(k) => slow[k].1.extend(members),
                None => slow.push((sig.to_vec(), members)),
            }
        }
        let fast: Vec<Vec<usize>> = fast.into_iter().map(|f| f.members).collect();
        let slow: Vec<Vec<usize>> = slow.into_iter().map(|mut f| {
            f.1.sort_unstable();
            f.1
        }).collect();
        assert!(slow.len() > 12 && slow.len() < 300, "the skeletons make some families: {}", slow.len());
        assert_eq!(fast, slow);
    }

    #[test]
    fn dates_numbers_and_addresses() {
        assert_eq!(iso_date("2024年5月7日").as_deref(), Some("2024-05-07"));
        assert_eq!(iso_date("2024/5/7 9:30").as_deref(), Some("2024-05-07 09:30"));
        assert_eq!(iso_date("May 7"), None);
        assert!(is_date("2024-03-05") && is_date("2024年3月5日") && is_date("2024/03/05 10:20") && !is_date("2024") && !is_date("W-10"));
        assert!(is_number("1,200.50") && is_number("¥ 90".replace(' ', "").as_str()) && !is_number("W-10") && !is_number(""));
        let site = Files::of("", ["img/x.jpg", "c/index.html", "about.html"].into_iter());
        assert_eq!(resolve(&site, "a/b.html", "../img/x.jpg?v=1").as_deref(), Some("img/x.jpg"));
        assert_eq!(resolve(&site, "a/b.html", "/c/").as_deref(), Some("c/index.html"));
        assert_eq!(resolve(&site, "a/b.html", "/about").as_deref(), Some("about.html"));
        assert_eq!(resolve(&site, "a/b.html", "https://x.example/y.jpg"), None);
        // In a surface, an address from the root is the surface's when it has the file, else the site's.
        let shop = Files::of("shop", ["shop/img/x.png", "shop/about.html", "shop/index.html"].into_iter());
        assert_eq!(resolve(&shop, "shop/a/b.html", "/img/x.png").as_deref(), Some("shop/img/x.png"));
        assert_eq!(resolve(&shop, "shop/a/b.html", "/about").as_deref(), Some("shop/about.html"));
        assert_eq!(resolve(&shop, "shop/a/b.html", "/").as_deref(), Some("shop/index.html"));
        assert_eq!(resolve(&shop, "shop/a/b.html", "/shop/img/x.png").as_deref(), Some("shop/img/x.png"));
        assert_eq!(reach(&shop, "shop/a/b.html", "/contact.php").as_deref(), Some("contact.php"));
        assert_eq!(address_of(&["item-1-12-1.html", "item-2-3-1.html"]), "item-#-#-#.html");
    }
}
