//! Full-text search over published records. SQLite's FTS5 holds one row per published record (rowid = record id),
//! kept up to date by triggers on `records`, so every way a record goes live (publish, a visitor's submission, a
//! restore) updates it. FTS5's tokenizer does not split Chinese, so text is turned into terms here first: Chinese,
//! Japanese and Korean runs become single characters and overlapping pairs, other text stays as words.
//! Who may see a hit is decided when searching, by the same read rules as everything else.
//!
//! # On Postgres
//! A trigger there cannot call the Rust that makes the terms. So `search` is a plain table (record id, the terms as
//! a `tsvector`, a GIN index), the triggers only note which records changed (a row added to `search_stale`), and
//! `refresh` brings the table up to date for them: whenever the writer is let go of (`App::conn`), and before a
//! search made on the writer. A search on a reader (a page, the search API) refreshes nothing: a reader only
//! reads. The terms are stored as they are made here (no dictionary, no stemming), and a query is the same terms
//! joined by `&`, so what matches is what matches in FTS5. The order differs: FTS5 ranks by BM25, Postgres by
//! `ts_rank` over the length of the text, which counts how often the terms appear but not how rare each is.
//!
//! Several servers may share the database. A note is only ever added, in the transaction of the change it notes,
//! and `refresh` takes notes and reads their records in one statement: a note it takes is of a change it sees, and
//! a change it does not see keeps its note. One `refresh` works at a time, so an older text never lands on a newer.

use crate::db::{params, params_from_iter, Connection, Engine, OptionalExtension};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

/// The collections left out of the index (`search: false`), made again from the live definitions (`follow`).
const SKIP: &str = "CREATE TABLE IF NOT EXISTS search_skip(collection TEXT PRIMARY KEY);";

/// The triggers, after `register` has added the functions they call and the `search` table. Made anew each time
/// the database is opened, so one written by an older version gets these.
pub const SCHEMA: &str = "
DROP TRIGGER IF EXISTS records_search_insert;
CREATE TRIGGER records_search_insert AFTER INSERT ON records
  WHEN new.published IS NOT NULL AND new.collection NOT IN (SELECT collection FROM search_skip) BEGIN
  INSERT INTO search(rowid, terms) VALUES (new.id, hc_terms(hc_text(new.published)));
END;
DROP TRIGGER IF EXISTS records_search_update;
CREATE TRIGGER records_search_update AFTER UPDATE OF published ON records BEGIN
  DELETE FROM search WHERE rowid = old.id;
  INSERT INTO search(rowid, terms) SELECT new.id, hc_terms(hc_text(new.published))
    WHERE new.published IS NOT NULL AND new.collection NOT IN (SELECT collection FROM search_skip);
END;
CREATE TRIGGER IF NOT EXISTS records_search_delete AFTER DELETE ON records BEGIN
  DELETE FROM search WHERE rowid = old.id;
END;";

/// Postgres: the index, the list of records it is behind on, and triggers on the same three events that add to it.
const PG_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS search(id BIGINT PRIMARY KEY, terms tsvector NOT NULL);
CREATE INDEX IF NOT EXISTS search_terms ON search USING gin(terms);
CREATE TABLE IF NOT EXISTS search_stale(id BIGINT NOT NULL);
CREATE OR REPLACE FUNCTION hc_search_stale() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  IF TG_OP = 'DELETE' THEN
    INSERT INTO search_stale VALUES (OLD.id);
  ELSE
    INSERT INTO search_stale VALUES (NEW.id);
  END IF;
  RETURN NULL;
END $$;
CREATE OR REPLACE TRIGGER records_search_insert AFTER INSERT ON records FOR EACH ROW
  WHEN (NEW.published IS NOT NULL) EXECUTE FUNCTION hc_search_stale();
CREATE OR REPLACE TRIGGER records_search_update AFTER UPDATE OF published ON records FOR EACH ROW
  EXECUTE FUNCTION hc_search_stale();
CREATE OR REPLACE TRIGGER records_search_delete AFTER DELETE ON records FOR EACH ROW
  EXECUTE FUNCTION hc_search_stale();";

/// Adds `hc_text(json)` and `hc_terms(text)` to a connection (the triggers need them on every connection that
/// writes), and the `search` table itself.
pub fn register(conn: &Connection) -> crate::db::Result<()> {
    conn.create_text_function("hc_text", text_of)?;
    conn.create_text_function("hc_terms", |t| terms(t, false))?;
    conn.create_fts_table("search", "terms")
}

/// Indexes the published records an older database already has.
pub fn backfill(conn: &Connection) -> crate::db::Result<()> {
    conn.execute(
        "INSERT INTO search(rowid, terms) SELECT id, hc_terms(hc_text(published)) FROM records
         WHERE published IS NOT NULL AND id NOT IN (SELECT rowid FROM search) AND collection NOT IN (SELECT collection FROM search_skip)",
        [],
    )?;
    Ok(())
}

/// Everything search needs in a database being opened: the index, what keeps it up to date, and the records
/// published before there was one.
pub fn setup(conn: &Connection) -> crate::db::Result<()> {
    conn.execute_batch(SKIP)?;
    if conn.engine() == Engine::Sqlite {
        register(conn)?;
        conn.execute_batch(SCHEMA)?;
        return backfill(conn);
    }
    conn.execute_batch(PG_SCHEMA)?;
    conn.execute(
        "INSERT INTO search_stale SELECT id FROM records WHERE published IS NOT NULL AND id NOT IN (SELECT id FROM search)
         AND collection NOT IN (SELECT collection FROM search_skip)",
        [],
    )?;
    refresh(conn)
}

/// Keeps the index to what `def` says: a collection with `search: false` is left out, and what it had in the index
/// goes; one put back has its live records indexed again. Nothing is done when nothing changed. At publish and at
/// start (`changes::sync_indexes`).
pub fn follow(conn: &Connection, def: &crate::schema::CollectionDef) -> crate::db::Result<()> {
    let sqlite = conn.engine() == Engine::Sqlite;
    if def.searched() {
        if conn.execute("DELETE FROM search_skip WHERE collection = ?1", [&def.name])? > 0 {
            let sql = if sqlite {
                "INSERT INTO search(rowid, terms) SELECT id, hc_terms(hc_text(published)) FROM records
                 WHERE collection = ?1 AND published IS NOT NULL AND id NOT IN (SELECT rowid FROM search)"
            } else {
                "INSERT INTO search_stale SELECT id FROM records WHERE collection = ?1 AND published IS NOT NULL"
            };
            conn.execute(sql, [&def.name])?;
        }
    } else if conn.execute("INSERT INTO search_skip(collection) VALUES (?1) ON CONFLICT DO NOTHING", [&def.name])? > 0 {
        let sql = if sqlite { "DELETE FROM search WHERE rowid IN (SELECT id FROM records WHERE collection = ?1)" } else { "DELETE FROM search WHERE id IN (SELECT id FROM records WHERE collection = ?1)" };
        conn.execute(sql, [&def.name])?;
    }
    Ok(())
}

/// Postgres: indexes the records the triggers noted since the last time. (SQLite's triggers have done it already.)
/// Not on a reader, which only reads: the writer does it before it lets go (`App::conn`), so what a reader
/// searches is up to date with everything this server wrote.
pub fn refresh(conn: &Connection) -> crate::db::Result<()> {
    if conn.engine() == Engine::Sqlite || conn.read_only() || !conn.prepare("SELECT 1 FROM search_stale LIMIT 1")?.exists([])? {
        return Ok(());
    }
    let work = conn.savepoint("hc_search")?;
    // One at a time, in this database (and schema): whoever finds another at work leaves it to them, and to the
    // next search. The lock goes when the transaction ends.
    if !conn.query_row("SELECT pg_try_advisory_xact_lock(4201, hashtext(current_schema()))", [], |r| r.get::<_, bool>(0))? {
        return work.release();
    }
    // The notes are taken and their records read in one statement, so by one view of the database.
    let stale: Vec<(i64, Option<String>)> = conn
        .prepare(
            "WITH gone AS (DELETE FROM search_stale RETURNING id)
             SELECT g.id, CASE WHEN s.collection IS NULL THEN r.published END FROM (SELECT DISTINCT id FROM gone) g
             LEFT JOIN records r ON r.id = g.id LEFT JOIN search_skip s ON s.collection = r.collection",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<crate::db::Result<_>>()?;
    // Many records to a statement: each statement is a trip to the server.
    let (live, gone): (Vec<_>, Vec<_>) = stale.into_iter().partition(|(_, published)| published.is_some());
    for some in live.chunks(500) {
        let rows = (0..some.len()).map(|i| format!("(?{}, ?{}::tsvector)", 2 * i + 1, 2 * i + 2)).collect::<Vec<_>>().join(", ");
        let values = some.iter().flat_map(|(id, doc)| [crate::db::Value::Integer(*id), crate::db::Value::Text(tsvector(&terms(&text_of(doc.as_deref().unwrap_or_default()), false)))]);
        conn.execute(&format!("INSERT INTO search(id, terms) VALUES {rows} ON CONFLICT (id) DO UPDATE SET terms = excluded.terms"), params_from_iter(values))?;
    }
    for some in gone.chunks(1000) {
        let list = (1..=some.len()).map(|i| format!("?{i}")).collect::<Vec<_>>().join(", ");
        conn.execute(&format!("DELETE FROM search WHERE id IN ({list})"), params_from_iter(some.iter().map(|(id, _)| *id)))?;
    }
    work.release()
}

/// Postgres: makes the index again from the published records, after rows were loaded with the triggers off.
/// (SQLite's are never off: its index is right as soon as a row is in.)
pub fn rebuild(conn: &Connection) -> crate::db::Result<()> {
    if conn.engine() == Engine::Sqlite {
        return Ok(());
    }
    // Waits for the lock `refresh` only tries for, so the work is done here and not left to another server.
    conn.execute_batch(
        "DELETE FROM search; DELETE FROM search_stale;
         INSERT INTO search_stale SELECT id FROM records WHERE published IS NOT NULL AND collection NOT IN (SELECT collection FROM search_skip);
         SELECT pg_advisory_xact_lock(4201, hashtext(current_schema()));",
    )?;
    refresh(conn)
}

/// What a `tsvector` can hold of one term, and of one text.
const MAX_TERM: usize = 2046;
const MAX_VECTOR: usize = 900_000;

/// `terms` as the text of a Postgres `tsvector`: every term once, with the places it stands at (the ranking counts
/// them). A term is letters and digits only, so it needs no escaping inside its quotes.
// ponytail: a record whose terms pass what one tsvector holds (1 MB) is found by the first of them only; split it
// over several rows if records get that long.
fn tsvector(terms: &str) -> String {
    let mut places: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    let mut size = 0;
    for (i, term) in terms.split(' ').filter(|t| !t.is_empty() && t.len() <= MAX_TERM).enumerate() {
        // Postgres keeps 256 places for a term, none past 16383.
        let seen = places.get(term).map(Vec::len);
        let cost = if seen.is_none() { term.len() + 8 } else { 2 };
        if size + cost > MAX_VECTOR || seen.is_some_and(|n| n >= 256 || i >= 16383) {
            continue;
        }
        size += cost;
        places.entry(term).or_default().push((i + 1).min(16383));
    }
    let one = |(term, at): (&&str, &Vec<usize>)| format!("'{term}':{}", at.iter().map(usize::to_string).collect::<Vec<_>>().join(","));
    places.iter().map(one).collect::<Vec<_>>().join(" ")
}

/// The readable text of a record: its string values, rich text without tags.
pub fn text_of(json: &str) -> String {
    fn walk(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::String(s) if !s.starts_with("/uploads/") => out.push(strip_tags(s)),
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

fn strip_tags(s: &str) -> String {
    if !s.contains('<') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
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
    out.replace("&nbsp;", " ").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&amp;", "&")
}

fn is_cjk(c: char) -> bool {
    matches!(c, '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{ac00}'..='\u{d7af}')
}

/// Space-separated terms. For the index (`query = false`) a Chinese run gives every character and every pair; for a
/// query, a run of two or more characters gives only its pairs, so a word of three characters must match its first two and its last two together.
pub fn terms(text: &str, query: bool) -> String {
    let mut out: Vec<String> = vec![];
    let mut word = String::new();
    let mut run: Vec<char> = vec![];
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

/// The query for what a visitor typed, in the engine's words (FTS5's, or a Postgres `tsquery`): every term must
/// appear; the last word also matches as a prefix.
fn match_expr(q: &str, engine: Engine) -> Option<String> {
    let t = terms(q, true);
    let parts: Vec<&str> = t.split(' ').filter(|s| !s.is_empty()).take(32).collect();
    let last = parts.len().checked_sub(1)?;
    let ends_in_word = q.trim_end().chars().last().is_some_and(|c| c.is_alphanumeric() && !is_cjk(c));
    let (quote, prefix, and) = match engine {
        Engine::Sqlite => ('"', "*", " "),
        Engine::Postgres => ('\'', ":*", " & "),
    };
    Some(
        parts
            .iter()
            .enumerate()
            .map(|(i, p)| format!("{quote}{p}{quote}{}", if i == last && ends_in_word { prefix } else { "" }))
            .collect::<Vec<_>>()
            .join(and),
    )
}

/// How many of a word's newest matches are ranked when it has more (`search_in`).
const NEWEST: i64 = 5000;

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
    let Some(expr) = match_expr(q, conn.engine()) else { return Ok(vec![]) };
    let fail = |e: crate::db::Error| format!("搜索失败：{e}");
    // ponytail: reads up to 500 hits and filters by access in Rust; push the rules into SQL if sites get that big.
    // Ranking costs as much as there are matches: a word in half of a million records is ranked among its newest
    // `NEWEST` matches only, which a rarer word never reaches (it is ranked among all of them, as before).
    let mut newest: i64 = 0;
    let sql = match conn.engine() {
        Engine::Sqlite => {
            newest = conn
                .query_row(
                    "SELECT s.rowid FROM search s JOIN records r ON r.id = s.rowid WHERE search MATCH ?1 AND (?2 IS NULL OR r.collection = ?2) \
                     ORDER BY s.rowid DESC LIMIT 1 OFFSET ?3",
                    params![expr, only, NEWEST - 1],
                    |r| r.get(0),
                )
                .optional()
                .map_err(fail)?
                .unwrap_or(0);
            "SELECT r.id, r.collection, r.owner, r.published FROM search s JOIN records r ON r.id = s.rowid
             WHERE search MATCH ?1 AND (?2 IS NULL OR r.collection = ?2) AND s.rowid >= ?3 ORDER BY bm25(search) LIMIT 500"
        }
        Engine::Postgres => {
            // A term no tsvector holds is in no record.
            if terms(q, true).split(' ').any(|t| t.len() > MAX_TERM) {
                return Ok(vec![]);
            }
            refresh(conn).map_err(fail)?;
            // Rank over length (2), as BM25 also favours the shorter of two texts that say it as often.
            "SELECT r.id, r.collection, r.owner, r.published FROM search s JOIN records r ON r.id = s.id
             WHERE s.terms @@ ?1::tsquery AND (?2 IS NULL OR r.collection = ?2) AND s.id >= ?3 ORDER BY ts_rank(s.terms, ?1::tsquery, 2) DESC, r.id LIMIT 500"
        }
    };
    let mut stmt = conn.prepare(sql).map_err(fail)?;
    let rows = stmt
        .query_map(params![expr, only, newest], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<i64>>(2)?, r.get::<_, Option<String>>(3)?))
        })
        .map_err(fail)?;
    // Each collection's definition and what this viewer may see of it once: None when nothing.
    let mut rules: HashMap<String, Option<(crate::schema::CollectionDef, crate::access::Scope)>> = HashMap::new();
    let wanted = terms(q, true);
    let wanted: Vec<&str> = wanted.split(' ').filter(|t| !t.is_empty()).collect();
    let prefix_last = q.trim_end().chars().last().is_some_and(|c| c.is_alphanumeric() && !is_cjk(c));
    let mut out = vec![];
    for row in rows {
        let (id, collection, owner, doc) = row.map_err(fail)?;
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
            break;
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

    #[test]
    fn chinese_and_words() {
        assert_eq!(terms("陶瓷杯 Big-Cup", false), "陶 瓷 杯 陶瓷 瓷杯 big cup");
        assert_eq!(terms("陶瓷杯", true), "陶瓷 瓷杯");
        assert_eq!(terms("杯", true), "杯");
        assert_eq!(match_expr("陶瓷 cu", Engine::Sqlite), Some("\"陶瓷\" \"cu\"*".into()));
        assert_eq!(match_expr("陶瓷 cu", Engine::Postgres), Some("'陶瓷' & 'cu':*".into()));
        assert_eq!(match_expr("  ", Engine::Sqlite), None);
        assert_eq!(tsvector("陶 瓷 陶瓷 big 陶"), "'big':4 '瓷':2 '陶':1,5 '陶瓷':3");
        assert_eq!(text_of(r#"{"t":"<p>你好&amp;<b>世界</b></p>","img":"/uploads/a.png","n":3}"#).trim(), "你好& 世界");
        assert_eq!(snippet("一二三四五 陶瓷 六七", "陶瓷"), "一二三四五 陶瓷 六七");
    }
}
