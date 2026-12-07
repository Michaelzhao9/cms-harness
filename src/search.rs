//! Full-text search over published records. SQLite's FTS5 holds one row per published record (rowid = record id),
//! kept up to date by triggers on `records`, so every way a record goes live (publish, a visitor's submission, a
//! restore) updates it. FTS5's tokenizer does not split Chinese, so text is turned into terms here first: Chinese,
//! Japanese and Korean runs become single characters and overlapping pairs, other text stays as words.
//! Who may see a hit is decided when searching, by the same read rules as everything else.

use crate::db::{params, Connection};
use serde_json::Value;
use std::collections::HashMap;

/// The collections left out of the index (`search: false`), made again from the live definitions (`follow`).
const SKIP: &str = "CREATE TABLE IF NOT EXISTS search_skip(collection TEXT PRIMARY KEY);";

/// The triggers, after `register` has added the functions they call and the `search` table. Made anew each time
/// the database is opened, so one written by an older version gets these. A change that leaves the readable text as
/// it was (a number, a relation, a file) leaves the index alone: taking a row out of FTS5 and putting it back costs
/// far more than reading the text twice.
pub const SCHEMA: &str = "
DROP TRIGGER IF EXISTS records_search_insert;
CREATE TRIGGER records_search_insert AFTER INSERT ON records
  WHEN new.published IS NOT NULL AND new.collection NOT IN (SELECT collection FROM search_skip) BEGIN
  INSERT INTO search(rowid, terms) VALUES (new.id, hc_terms(hc_text(new.published)));
END;
DROP TRIGGER IF EXISTS records_search_update;
CREATE TRIGGER records_search_update AFTER UPDATE OF published ON records
  WHEN old.published IS NOT new.published AND (old.published IS NULL OR new.published IS NULL OR hc_text(old.published) IS NOT hc_text(new.published)) BEGIN
  DELETE FROM search WHERE rowid = old.id;
  INSERT INTO search(rowid, terms) SELECT new.id, hc_terms(hc_text(new.published))
    WHERE new.published IS NOT NULL AND new.collection NOT IN (SELECT collection FROM search_skip);
END;
CREATE TRIGGER IF NOT EXISTS records_search_delete AFTER DELETE ON records BEGIN
  DELETE FROM search WHERE rowid = old.id;
END;";

/// Adds `hc_text(json)` and `hc_terms(text)` to a connection (the triggers need them on every connection that
/// writes), and the `search` table itself.
pub fn register(conn: &Connection) -> crate::db::Result<()> {
    conn.create_text_function("hc_text", text_of)?;
    conn.create_text_function("hc_terms", |t| terms(t, false))?;
    conn.create_fts_table("search", "terms")
}

/// The bit of a database's `user_version` that says its index has been filled (`backfill`). In the file's header,
/// not in a table: a copy made table by table does not carry it, and is filled once itself.
const FILLED: i64 = 1;

/// Indexes the published records a database had before it had an index. Once for a database (`FILLED`): what is
/// published after that the triggers index, so a start does not read the whole index to learn that nothing is
/// missing. Again should the index be found empty.
pub fn backfill(conn: &Connection) -> crate::db::Result<()> {
    let marks: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if marks & FILLED != 0 && conn.query_row("SELECT EXISTS (SELECT 1 FROM search)", [], |r| r.get(0))? {
        return Ok(());
    }
    conn.execute(
        "INSERT INTO search(rowid, terms) SELECT id, hc_terms(hc_text(published)) FROM records
         WHERE published IS NOT NULL AND id NOT IN (SELECT rowid FROM search) AND collection NOT IN (SELECT collection FROM search_skip)",
        [],
    )?;
    conn.execute_batch(&format!("PRAGMA user_version = {}", marks | FILLED))
}

/// Everything search needs in a database being opened: the index, what keeps it up to date, and the records
/// published before there was one.
pub fn setup(conn: &Connection) -> crate::db::Result<()> {
    conn.execute_batch(SKIP)?;
    register(conn)?;
    conn.execute_batch(SCHEMA)?;
    backfill(conn)
}

/// Keeps the index to what `def` says: a collection with `search: false` is left out, and what it had in the index
/// goes; one put back has its live records indexed again. Nothing is done when nothing changed. At publish and at
/// start (`changes::sync_indexes`).
pub fn follow(conn: &Connection, def: &crate::schema::CollectionDef) -> crate::db::Result<()> {
    if def.searched() {
        if conn.execute("DELETE FROM search_skip WHERE collection = ?1", [&def.name])? > 0 {
            conn.execute(
                "INSERT INTO search(rowid, terms) SELECT id, hc_terms(hc_text(published)) FROM records
                 WHERE collection = ?1 AND published IS NOT NULL AND id NOT IN (SELECT rowid FROM search)",
                [&def.name],
            )?;
        }
    } else if conn.execute("INSERT INTO search_skip(collection) VALUES (?1) ON CONFLICT DO NOTHING", [&def.name])? > 0 {
        conn.execute("DELETE FROM search WHERE rowid IN (SELECT id FROM records WHERE collection = ?1)", [&def.name])?;
    }
    Ok(())
}

/// The readable text of a record: its string values, rich text without tags. Written into one string as it goes:
/// it runs for every record written.
pub fn text_of(json: &str) -> String {
    fn walk(v: &Value, out: &mut String) {
        match v {
            Value::String(s) if !s.starts_with("/uploads/") => {
                let at = out.len();
                if at > 0 {
                    out.push_str(" \n ");
                }
                let start = out.len();
                strip_tags(s, out);
                if out[start..].trim().is_empty() {
                    out.truncate(at);
                }
            }
            Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            Value::Object(o) => o.values().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    let mut out = String::new();
    if let Ok(v) = serde_json::from_str::<Value>(json) {
        walk(&v, &mut out);
    }
    out
}

/// `s` without its tags (each one a space), and the few entities rich text holds decoded, onto `out`.
fn strip_tags(s: &str, out: &mut String) {
    if !s.contains('<') {
        return out.push_str(s);
    }
    let start = out.len();
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    if !out[start..].contains('&') {
        return;
    }
    let text = out.split_off(start);
    let mut rest = text.as_str();
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let entity = [("&nbsp;", ' '), ("&lt;", '<'), ("&gt;", '>'), ("&quot;", '"'), ("&#39;", '\''), ("&amp;", '&')].into_iter().find(|(e, _)| rest.starts_with(e));
        match entity {
            Some((e, c)) => {
                out.push(c);
                rest = &rest[e.len()..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
}

fn is_cjk(c: char) -> bool {
    matches!(c, '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{ac00}'..='\u{d7af}')
}

/// Space-separated terms. For the index (`query = false`) a Chinese run gives every character and every pair; for a
/// query, a run of two or more characters gives only its pairs, so a word of three characters must match its first two and its last two together.
pub fn terms(text: &str, query: bool) -> String {
    let mut out = String::with_capacity(text.len() * 2);
    let mut word = String::new();
    let mut run: Vec<char> = vec![];
    fn push(out: &mut String, term: impl FnOnce(&mut String)) {
        if !out.is_empty() {
            out.push(' ');
        }
        term(out);
    }
    let flush_run = |run: &mut Vec<char>, out: &mut String| {
        if run.len() == 1 || !query {
            run.iter().for_each(|c| push(out, |o| o.push(*c)));
        }
        run.windows(2).for_each(|w| push(out, |o| o.extend(w)));
        run.clear();
    };
    let flush_word = |word: &mut String, out: &mut String| {
        if !word.is_empty() {
            push(out, |o| o.push_str(word));
            word.clear();
        }
    };
    for c in text.chars().flat_map(char::to_lowercase) {
        if is_cjk(c) {
            flush_word(&mut word, &mut out);
            run.push(c);
        } else if c.is_alphanumeric() {
            flush_run(&mut run, &mut out);
            word.push(c);
        } else {
            flush_run(&mut run, &mut out);
            flush_word(&mut word, &mut out);
        }
    }
    flush_run(&mut run, &mut out);
    flush_word(&mut word, &mut out);
    out
}

/// The query for what a visitor typed, in FTS5's words: every term must appear; the last word also matches as a
/// prefix.
fn match_expr(q: &str) -> Option<String> {
    let t = terms(q, true);
    let parts: Vec<&str> = t.split(' ').filter(|s| !s.is_empty()).take(32).collect();
    let last = parts.len().checked_sub(1)?;
    let ends_in_word = q.trim_end().chars().last().is_some_and(|c| c.is_alphanumeric() && !is_cjk(c));
    Some(parts.iter().enumerate().map(|(i, p)| format!("\"{p}\"{}", if i == last && ends_in_word { "*" } else { "" })).collect::<Vec<_>>().join(" "))
}

/// How many of a word's newest matches are ranked when it has more (`search_in`).
pub(crate) const NEWEST: i64 = 5000;

/// A hit: the record, its collection, and a short piece of text around the first match.
#[derive(Debug, Clone)]
pub struct Hit {
    pub id: i64,
    pub collection: String,
    pub snippet: String,
}

/// The published records matching `q` that `viewer` may read, best first. `only` limits it to one collection.
pub fn search(conn: &Connection, q: &str, only: Option<&str>, viewer: crate::access::Viewer, limit: usize) -> Result<Vec<Hit>, String> {
    search_in(conn, q, only, viewer, limit, None)
}

/// `search` in a language: matched and shown in that language's text (with its fallbacks); records not in that
/// language are left out.
pub fn search_in(conn: &Connection, q: &str, only: Option<&str>, viewer: crate::access::Viewer, limit: usize, lang: Option<&crate::langs::Current>) -> Result<Vec<Hit>, String> {
    let Some(expr) = match_expr(q) else { return Ok(vec![]) };
    let fail = |e: crate::db::Error| format!("搜索失败：{e}");
    // ponytail: looks at up to 500 hits and filters by access in Rust; push the rules into SQL if sites get that big.
    // Ranking costs as much as there are matches: a word in half of a million records is ranked among its newest
    // `NEWEST` matches only, which a rarer word never reaches (it is ranked among all of them, as before).
    // One pass over the index gives those matches and their scores. The records are read afterwards, for the hits
    // looked at: a search reads about as many documents as it answers with, not as many as hold the word.
    let scored = |r: &crate::db::Row| Ok((r.get::<_, i64>(0)?, r.get::<_, f64>(1)?));
    let ranked = match only {
        None => conn
            .prepare("SELECT rowid, bm25(search) FROM search WHERE search MATCH ?1 ORDER BY rowid DESC LIMIT ?2")
            .and_then(|mut s| s.query_map(params![expr, NEWEST], scored)),
        // Which collection a match is in is asked of the index that holds nothing else: the records themselves,
        // a page each when they are articles, are not opened to be counted out.
        Some(only) => conn
            .prepare("SELECT s.rowid, bm25(search) FROM search s JOIN records r INDEXED BY records_collection ON r.id = s.rowid WHERE search MATCH ?1 AND r.collection = ?2 ORDER BY s.rowid DESC LIMIT ?3")
            .and_then(|mut s| s.query_map(params![expr, only, NEWEST], scored)),
    };
    let mut ranked: Vec<(i64, f64)> = ranked.and_then(Iterator::collect).map_err(fail)?;
    // Best first, and of equal matches the oldest first.
    ranked.sort_unstable_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
    ranked.truncate(500);
    let mut records = conn.prepare("SELECT id, collection, owner, published FROM records WHERE id IN (SELECT value FROM json_each(?1))").map_err(fail)?;
    // Each collection's definition and what this viewer may see of it once: None when nothing.
    let mut rules: HashMap<String, Option<(crate::schema::CollectionDef, crate::access::Scope)>> = HashMap::new();
    let wanted = terms(q, true);
    let wanted: Vec<&str> = wanted.split(' ').filter(|t| !t.is_empty()).collect();
    let prefix_last = q.trim_end().chars().last().is_some_and(|c| c.is_alphanumeric() && !is_cjk(c));
    let mut out = vec![];
    // As many records as are asked for are read together, and more only when some of those were no hit: a search
    // asks the database as much for fifty hits as for five.
    'hits: for some in ranked.chunks(limit.max(1)) {
        let ids = Value::from(some.iter().map(|(id, _)| *id).collect::<Vec<_>>()).to_string();
        type Record = (String, Option<i64>, Option<String>);
        let mut read: HashMap<i64, Record> = records.query_map(params![ids], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?, r.get(3)?)))).and_then(Iterator::collect).map_err(fail)?;
        for (id, _) in some {
            let id = *id;
            // A record taken away since the index was read is no hit.
            let Some((collection, owner, doc)) = read.remove(&id) else { continue };
            if !rules.contains_key(&collection) {
                let r = crate::site::visible_scope(conn, crate::site::Mode::Live, &collection, viewer, None)?;
                rules.insert(collection.clone(), r);
            }
            let Some((def, scope)) = rules.get(&collection).and_then(Option::as_ref) else { continue };
            if matches!(scope, crate::access::Scope::Owner(me) if owner != Some(*me)) {
                continue;
            }
            // Only what the collection still defines counts: a removed field's text stays in the record (so the field
            // can come back) but is neither found nor shown.
            let doc: Value = doc.and_then(|d| serde_json::from_str(&d).ok()).unwrap_or(Value::Null);
            let shown = match lang.filter(|l| !l.is_default()) {
                Some(l) if !crate::langs::visible(def, &doc, &l.code, &l.default) => continue,
                Some(l) => crate::langs::localize(def, &doc, &l.chain, &l.default),
                None => crate::schema::project(def, &doc),
            };
            let body = text_of(&shown.to_string());
            if !contains_all(&body, &wanted, prefix_last) {
                continue;
            }
            // ponytail: a read rule is asked of each hit on its own, at most once a row; ask it of a collection's hits
            // together if searches over large rule-read collections get slow.
            if matches!(scope, crate::access::Scope::Rule(_)) && crate::access::visible_rows(conn, def, scope, &[id], true)?.is_empty() {
                continue;
            }
            out.push(Hit { id, snippet: snippet(&body, q), collection });
            if out.len() >= limit {
                break 'hits;
            }
        }
    }
    Ok(out)
}

/// Whether `body` holds every query term (the last one as a prefix when the query ends in a word).
fn contains_all(body: &str, wanted: &[&str], prefix_last: bool) -> bool {
    let have = terms(body, false);
    let have: std::collections::HashSet<&str> = have.split(' ').collect();
    wanted.iter().enumerate().all(|(i, w)| {
        if prefix_last && i == wanted.len() - 1 {
            have.iter().any(|h| h.starts_with(w))
        } else {
            have.contains(w)
        }
    })
}

/// About 100 characters of `body` around the first place a word of `q` appears.
pub fn snippet(body: &str, q: &str) -> String {
    let lower: Vec<char> = body.chars().flat_map(char::to_lowercase).collect();
    let chars: Vec<char> = body.chars().collect();
    // Lowercasing can change the length of a few characters; fall back to the start then.
    let same = lower.len() == chars.len();
    let needles: Vec<Vec<char>> = q
        .split_whitespace()
        .map(|w| w.chars().flat_map(char::to_lowercase).take(2).collect::<Vec<_>>())
        .filter(|w| !w.is_empty())
        .collect();
    let at = if same { needles.iter().filter_map(|n| lower.windows(n.len()).position(|w| w == n.as_slice())).min().unwrap_or(0) } else { 0 };
    let start = at.saturating_sub(30);
    let end = (start + 100).min(chars.len());
    let mut s: String = chars[start..end].iter().collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ");
    if start > 0 {
        s.insert(0, '…');
    }
    if end < chars.len() {
        s.push('…');
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `text_of` and `terms` gave before they wrote into one string: they must still give exactly that, or
    /// the index would hold other terms for the same text than an older program put there.
    fn text_of_before(json: &str) -> String {
        fn strip(s: &str) -> String {
            if !s.contains('<') {
                return s.to_string();
            }
            let (mut out, mut in_tag) = (String::new(), false);
            for c in s.chars() {
                match c {
                    '<' => in_tag = true,
                    '>' if in_tag => {
                        in_tag = false;
                        out.push(' ');
                    }
                    _ if !in_tag => out.push(c),
                    _ => {}
                }
            }
            out.replace("&nbsp;", " ").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&amp;", "&")
        }
        fn walk(v: &Value, out: &mut Vec<String>) {
            match v {
                Value::String(s) if !s.starts_with("/uploads/") => out.push(strip(s)),
                Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
                Value::Object(o) => o.values().for_each(|x| walk(x, out)),
                _ => {}
            }
        }
        let mut out = vec![];
        if let Ok(v) = serde_json::from_str::<Value>(json) {
            walk(&v, &mut out);
        }
        out.retain(|s| !s.trim().is_empty());
        out.join(" \n ")
    }

    fn terms_before(text: &str, query: bool) -> String {
        let (mut out, mut word, mut run): (Vec<String>, String, Vec<char>) = (vec![], String::new(), vec![]);
        let flush_run = |run: &mut Vec<char>, out: &mut Vec<String>| {
            if run.len() == 1 || !query {
                out.extend(run.iter().map(|c| c.to_string()));
            }
            out.extend(run.windows(2).map(|w| w.iter().collect::<String>()));
            run.clear();
        };
        for c in text.chars().flat_map(char::to_lowercase) {
            if is_cjk(c) {
                if !word.is_empty() {
                    out.push(std::mem::take(&mut word));
                }
                run.push(c);
            } else if c.is_alphanumeric() {
                flush_run(&mut run, &mut out);
                word.push(c);
            } else {
                flush_run(&mut run, &mut out);
                if !word.is_empty() {
                    out.push(std::mem::take(&mut word));
                }
            }
        }
        flush_run(&mut run, &mut out);
        if !word.is_empty() {
            out.push(word);
        }
        out.join(" ")
    }

    #[test]
    fn the_index_holds_the_terms_it_always_did() {
        let docs = [
            r#"{"t":"<p>你好&amp;<b>世界</b></p>","img":"/uploads/a.png","n":3}"#,
            r#"{"a":"  ","b":"<br>","c":["x &amp;lt; y","<i>&nbsp;</i>","Big-Cup 陶瓷杯 2026！"],"d":{"e":"&#39;q&quot; &gt; &am &","f":"no tags &amp; kept"}}"#,
            r#"{"t":"<a href="/_r/3">一</a>二 三四 Ünïcödé ǅ İ","x":"<unclosed & more","y":"a>b<c"}"#,
            "not json",
            r#"["", "x", "", "y"]"#,
        ];
        for d in docs {
            assert_eq!(text_of(d), text_of_before(d), "{d}");
            for q in [false, true] {
                assert_eq!(terms(&text_of(d), q), terms_before(&text_of(d), q), "{d}");
            }
        }
    }

    #[test]
    fn chinese_and_words() {
        assert_eq!(terms("陶瓷杯 Big-Cup", false), "陶 瓷 杯 陶瓷 瓷杯 big cup");
        assert_eq!(terms("陶瓷杯", true), "陶瓷 瓷杯");
        assert_eq!(terms("杯", true), "杯");
        assert_eq!(match_expr("陶瓷 cu"), Some("\"陶瓷\" \"cu\"*".into()));
        assert_eq!(match_expr("  "), None);
        assert_eq!(text_of(r#"{"t":"<p>你好&amp;<b>世界</b></p>","img":"/uploads/a.png","n":3}"#).trim(), "你好& 世界");
        assert_eq!(snippet("一二三四五 陶瓷 六七", "陶瓷"), "一二三四五 陶瓷 六七");
    }
}
