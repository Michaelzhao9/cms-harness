//! Pages for records. Every collection a visitor may read gets a page per record, as soon as the site has a detail
//! template for it (`<collection>/_item.html`, else the site-wide `_item.html`). Where a record lives comes from
//! its collection's `url` pattern, `/{collection}/{slug}` unless it says otherwise: `{slug}`, `{id}`, a field
//! (`{year}`) or a relation's field (`{category.slug}`).
//!
//! Each record gets a slug when it is created, from its title (Chinese stays Chinese), and keeps it when the
//! title changes, so links do not move. A changed slug is a draft like everything else; once it goes live, the
//! old one is remembered and redirects. Links in rich text are kept as `/_r/<id>` (who, not where), so they follow
//! a record wherever it moves.

use crate::schema::{CollectionDef, FieldType};
use crate::site::Mode;
use crate::db::{params, params_from_iter, Connection, OptionalExtension};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// The tables; the slug columns are added to `records` by `store::setup`. The last two indexes hold only the live
/// copies that link to a record (`LINKING`).
pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS url_history(collection TEXT NOT NULL, slug TEXT NOT NULL, record_id INTEGER NOT NULL,
  PRIMARY KEY(collection, slug));
CREATE INDEX IF NOT EXISTS records_slug ON records(collection, slug);
CREATE INDEX IF NOT EXISTS records_draft_slug ON records(collection, draft_slug) WHERE draft_slug IS NOT NULL;
CREATE INDEX IF NOT EXISTS records_links ON records(id) WHERE instr(published, '/_r/') > 0;
CREATE INDEX IF NOT EXISTS site_files_links ON site_files(path) WHERE instr(published, '/_r/') > 0;";

/// What a query adds to be read along `records_links` or `site_files_links`, the live copies that link to a record
/// at all (`/_r/<id>`): a removal asks only those, not every record and file there is. SQLite keeps the indexes
/// itself, so they stay right whatever program writes.
pub const LINKING: &str = "instr(published, '/_r/') > 0";

/// Remembers the address a published record had when its slug changes. In SQLite's trigger syntax.
pub const TRIGGERS: &str = "
CREATE TRIGGER IF NOT EXISTS records_slug_history AFTER UPDATE OF slug ON records
  WHEN old.slug IS NOT NULL AND new.slug IS NOT old.slug AND old.published IS NOT NULL BEGIN
  INSERT INTO url_history(collection, slug, record_id) VALUES (old.collection, old.slug, old.id)
    ON CONFLICT (collection, slug) DO UPDATE SET record_id = excluded.record_id;
END;";

/// A path segment from text: lowercase, letters and digits of any script kept, everything else a single `-`.
pub fn slugify(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars().flat_map(char::to_lowercase) {
        if c.is_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out: String = out.trim_end_matches('-').chars().take(60).collect();
    out.trim_end_matches('-').to_string()
}

/// A slug someone typed: one path segment, letters, digits, `-`, `_` and `.`.
pub fn check_slug(s: &str) -> Result<(), String> {
    let ok = !s.is_empty()
        && s.chars().count() <= 80
        && s.chars().all(|c| c.is_alphanumeric() || "-_.".contains(c))
        && !s.starts_with('.')
        && !s.starts_with('_');
    if ok {
        Ok(())
    } else {
        Err(format!("网址名“{s}”不合法：只能用字母、数字和 - _ .，不能以 . 或 _ 开头，最长 80 个字符。"))
    }
}

/// The text a record's slug is made from: its first single text field.
fn title_of(def: &CollectionDef, doc: &Value) -> String {
    def.fields
        .iter()
        .filter(|f| f.kind == FieldType::Text && !f.multiple)
        .find_map(|f| doc.get(&f.name).and_then(Value::as_str).filter(|s| !s.trim().is_empty()))
        .unwrap_or_default()
        .to_string()
}

/// Whether another record of the collection (`?1`, not record `?2`) has, is about to have, or used to have slug `?3`.
/// One lookup for each place a slug can be: an OR over two columns would walk the whole collection.
pub const TAKEN_SQL: &str = "SELECT EXISTS(SELECT 1 FROM records WHERE collection = ?1 AND slug = ?3 AND id != ?2)
         OR EXISTS(SELECT 1 FROM records WHERE collection = ?1 AND draft_slug = ?3 AND id != ?2)
         OR EXISTS(SELECT 1 FROM url_history WHERE collection = ?1 AND slug = ?3 AND record_id != ?2)";

fn taken(conn: &Connection, collection: &str, id: i64, slug: &str) -> Result<bool, String> {
    conn.query_row(TAKEN_SQL, params![collection, id, slug], |r| r.get(0)).map_err(|e| format!("检查网址名失败：{e}"))
}

/// `base`, else a free one of `base-2`, `base-3`, …, as `taken` answers: the next in line when the ones before it
/// are all in use. Found by doubling and then halving, so the thousandth record of one title costs twenty probes,
/// not a thousand.
pub fn free(base: &str, mut taken: impl FnMut(&str) -> Result<bool, String>) -> Result<String, String> {
    if !taken(base)? {
        return Ok(base.to_string());
    }
    let name = |n: u64| format!("{base}-{n}");
    // `lo` is taken (1 is `base` itself), `hi` is free once the first loop ends.
    let (mut lo, mut hi) = (1u64, 2u64);
    while taken(&name(hi))? {
        (lo, hi) = (hi, hi * 2);
    }
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if taken(&name(mid))? {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    Ok(name(hi))
}

/// `base` numbered `n`: the base itself for 1, else `base-<n>`.
fn numbered(base: &str, n: u64) -> String {
    if n == 1 { base.to_string() } else { format!("{base}-{n}") }
}

/// What `free` answers for each of `bases`, as a number (1 is the base itself), asking `held` about many names at
/// a time: every base, then twenty doublings, then six halvings at once. A few statements however many records
/// share a base, where `free` asks one name at a time.
pub fn free_all(bases: &[&str], mut held: impl FnMut(&[String]) -> Result<HashSet<String>, String>) -> Result<Vec<u64>, String> {
    // Every name the next `depth` halvings between `lo` and `hi` may ask about.
    fn mids(lo: u64, hi: u64, depth: u32, out: &mut Vec<u64>) {
        if depth > 0 && hi - lo > 1 {
            let mid = lo + (hi - lo) / 2;
            out.push(mid);
            mids(lo, mid, depth - 1, out);
            mids(mid, hi, depth - 1, out);
        }
    }
    // As in `free`: `lo` is taken (0 before the base itself is asked about), and `hi` is the next to ask while
    // doubling and free once the doubling is over.
    let mut at: Vec<(u64, u64, bool)> = vec![(0, 1, true); bases.len()];
    loop {
        let mut asked = vec![];
        for (base, &(lo, hi, doubling)) in bases.iter().zip(&at) {
            let mut n = vec![];
            match doubling {
                true => n.extend(std::iter::successors(Some(hi), |n| n.checked_mul(2)).take(if lo == 0 { 1 } else { 20 })),
                false => mids(lo, hi, 6, &mut n),
            }
            asked.extend(n.into_iter().map(|n| numbered(base, n)));
        }
        if asked.is_empty() {
            return Ok(at.into_iter().map(|(_, hi, _)| hi).collect());
        }
        let taken = held(&asked)?;
        for (base, (lo, hi, doubling)) in bases.iter().zip(&mut at) {
            let steps = if !*doubling { 6 } else if *lo == 0 { 1 } else { 20 };
            for _ in 0..steps {
                if *doubling && taken.contains(&numbered(base, *hi)) {
                    *lo = *hi;
                    *hi = hi.checked_mul(2).ok_or_else(|| format!("网址名“{base}”的编号用完了。"))?;
                } else if *doubling {
                    *doubling = false;
                    break;
                } else if *hi - *lo > 1 {
                    let mid = *lo + (*hi - *lo) / 2;
                    if taken.contains(&numbered(base, mid)) { *lo = mid } else { *hi = mid }
                }
            }
        }
    }
}

/// Which of `slugs` a record of the collection has, is about to have, or used to have: `TAKEN_SQL` for many slugs
/// at once, asked for records just made, which hold none of them themselves.
fn held(conn: &Connection, collection: &str, slugs: &[String]) -> Result<HashSet<String>, String> {
    let mut out = HashSet::new();
    for some in slugs.chunks(5000) {
        let list = (0..some.len()).map(|i| format!("(?{})", i + 2)).collect::<Vec<_>>().join(", ");
        let sql = format!(
            "WITH c(s) AS (VALUES {list}) SELECT s FROM c WHERE EXISTS(SELECT 1 FROM records WHERE collection = ?1 AND slug = c.s)
               OR EXISTS(SELECT 1 FROM records WHERE collection = ?1 AND draft_slug = c.s) OR EXISTS(SELECT 1 FROM url_history WHERE collection = ?1 AND slug = c.s)"
        );
        let values = std::iter::once(collection).chain(some.iter().map(String::as_str));
        let found: Vec<String> = conn.prepare(&sql).and_then(|mut s| s.query_map(params_from_iter(values), |r| r.get(0))?.collect()).map_err(|e| format!("检查网址名失败：{e}"))?;
        out.extend(found);
    }
    Ok(out)
}

/// What a new record's slug is made from: its title, or its number when it has none.
fn base(def: &CollectionDef, id: i64, doc: &Value) -> String {
    Some(slugify(&title_of(def, doc))).filter(|s| !s.is_empty()).unwrap_or_else(|| id.to_string())
}

/// Gives a new record its slug, from its title (or its number when it has none), made unique in its collection.
pub fn assign(conn: &Connection, def: &CollectionDef, id: i64, doc: &Value) -> Result<String, String> {
    let failed = |e: crate::db::Error| format!("保存网址名失败：{e}");
    let base = base(def, id, doc);
    // Most often the base is free: then it is looked up and written in one statement.
    if conn.execute(&format!("UPDATE records SET slug = ?3 WHERE id = ?2 AND NOT ({TAKEN_SQL})"), params![def.name, id, base]).map_err(failed)? == 1 {
        return Ok(base);
    }
    let slug = numbered(&base, free_all(&[&base], |asked| held(conn, &def.name, asked))?[0]);
    conn.execute("UPDATE records SET slug = ?2 WHERE id = ?1", params![id, slug]).map_err(failed)?;
    Ok(slug)
}

/// A record that has never been live and whose address still comes from its title (or, with no title, from its
/// number): when the title changes (`was` to `now`), the address follows it. Returns the new slug when it moved.
/// A record that has been live keeps its address (a new one is a draft, `rename`), and so does one whose address
/// someone chose.
pub fn follow_title(conn: &Connection, def: &CollectionDef, id: i64, was: &Value, now: &Value) -> Result<Option<String>, String> {
    let (old, new) = (base(def, id, was), base(def, id, now));
    if old == new {
        return Ok(None);
    }
    let row: Option<(Option<String>, bool)> = conn
        .query_row("SELECT slug, published IS NOT NULL FROM records WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()
        .map_err(|e| format!("读取网址名失败：{e}"))?;
    let Some((Some(slug), false)) = row else { return Ok(None) };
    // The title's own, or numbered because another record had it first.
    let numbered = |rest: &str| rest.strip_prefix('-').is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    if slug != old && !slug.strip_prefix(old.as_str()).is_some_and(numbered) {
        return Ok(None);
    }
    assign(conn, def, id, now).map(Some)
}

/// The slugs for records about to be written together (`ids`, the numbers they will have, with their `docs`), in a
/// few statements however many they are, so each is written with its row and not by a second statement. Each base
/// goes to its first record unless the collection has it already, and then that record is numbered as `assign`
/// numbers it; the base's other records get the free names after, in order. Numbered names pass over every base of
/// the batch: a numbered name is a base, a hyphen and a number, so names from two bases meet only where one is the
/// other base itself, and no two records of the batch get the same name.
pub fn slugs_for_new(conn: &Connection, def: &CollectionDef, ids: &[i64], docs: &[Value]) -> Result<Vec<String>, String> {
    let bases: Vec<String> = ids.iter().zip(docs).map(|(id, doc)| base(def, *id, doc)).collect();
    let mut distinct: Vec<&str> = bases.iter().map(String::as_str).collect();
    distinct.sort_unstable();
    distinct.dedup();
    let ours: HashSet<&str> = distinct.iter().copied().collect();
    let had = held(conn, &def.name, &distinct.iter().map(|b| b.to_string()).collect::<Vec<_>>())?;
    let taken_bases: Vec<&str> = distinct.iter().copied().filter(|b| had.contains(*b)).collect();
    let numbers = free_all(&taken_bases, |asked| {
        let mut taken = held(conn, &def.name, asked)?;
        taken.extend(asked.iter().filter(|s| ours.contains(s.as_str())).cloned());
        Ok(taken)
    })?;
    let mut first: HashMap<&str, u64> = taken_bases.into_iter().zip(numbers).collect();
    // For each base: its names in order, and the last number looked at.
    let mut names: HashMap<&str, (Vec<String>, u64)> = distinct.iter().map(|b| (*b, first.remove(b).unwrap_or(1))).map(|(b, n)| (b, (vec![numbered(b, n)], n))).collect();
    let mut wanted: HashMap<&str, usize> = HashMap::new();
    for b in &bases {
        *wanted.entry(b).or_default() += 1;
    }
    loop {
        // For each base short of names, as many after the last looked at as it lacks, none of them a base of the batch.
        let next: Vec<(&str, Vec<(u64, String)>)> = names
            .iter()
            .filter(|(b, (got, _))| got.len() < wanted[*b])
            .map(|(b, (got, last))| (*b, (last + 1..).map(|n| (n, numbered(b, n))).filter(|(_, s)| !ours.contains(s.as_str())).take(wanted[b] - got.len()).collect()))
            .collect();
        if next.is_empty() {
            break;
        }
        let asked: Vec<String> = next.iter().flat_map(|(_, more)| more.iter().map(|(_, s)| s.clone())).collect();
        let taken = held(conn, &def.name, &asked)?;
        for (b, more) in next {
            if let Some((got, at)) = names.get_mut(b) {
                *at = more.last().map_or(*at, |(n, _)| *n);
                got.extend(more.into_iter().map(|(_, s)| s).filter(|s| !taken.contains(s)));
            }
        }
    }
    let mut used = HashMap::<&str, usize>::new();
    Ok(bases
        .iter()
        .map(|b| {
            let i = used.entry(b).or_default();
            *i += 1;
            names[b.as_str()].0[*i - 1].clone()
        })
        .collect())
}

/// Changes a record's slug: at once while the record has never been live, else as a draft until it is published.
pub fn rename(conn: &Connection, collection: &str, id: i64, slug: &str) -> Result<(), String> {
    check_slug(slug)?;
    if taken(conn, collection, id, slug)? {
        return Err(format!("网址名“{slug}”已经被这个集合里的别的记录用了，请换一个。"));
    }
    let live: bool = conn.query_row("SELECT published IS NOT NULL FROM records WHERE id = ?1", [id], |r| r.get(0)).map_err(|e| e.to_string())?;
    let sql = if live { "UPDATE records SET draft_slug = ?2 WHERE id = ?1" } else { "UPDATE records SET slug = ?2, draft_slug = NULL WHERE id = ?1" };
    conn.execute(sql, params![id, slug]).map_err(|e| format!("保存网址名失败：{e}"))?;
    Ok(())
}

/// The next records of one collection that have no slug, by number. It reads `records_slug` only: a start does not
/// read every record a system has to learn that none is without one.
pub const UNSLUGGED: &str = "SELECT id FROM records WHERE collection = ?1 AND slug IS NULL AND id > ?2 ORDER BY id LIMIT ?3";

/// Fills in slugs for records that have none: made before slugs existed, or put in by sql. A collection at a time
/// (one this version cannot read is left as it is), their numbers a piece at a time and their content one at a
/// time: a system with very many records is not read whole at its start.
pub fn backfill(conn: &Connection) -> Result<(), String> {
    const PIECE: i64 = 1000;
    let failed = |e: crate::db::Error| e.to_string();
    let mut names: Vec<String> = {
        let mut stmt = conn.prepare("SELECT name FROM collections").map_err(failed)?;
        let names = stmt.query_map([], |r| r.get(0)).map_err(failed)?;
        names.collect::<Result<_, _>>().map_err(failed)?
    };
    names.push(crate::members::MEMBERS.to_string());
    for name in names {
        let Ok(def) = crate::changes::effective_def(conn, &name) else { continue };
        let mut after = 0i64;
        loop {
            let ids: Vec<i64> = {
                let mut stmt = conn.prepare(UNSLUGGED).map_err(failed)?;
                let ids = stmt.query_map(params![name, after, PIECE], |r| r.get(0)).map_err(failed)?;
                ids.collect::<Result<_, _>>().map_err(failed)?
            };
            let Some(last) = ids.last().copied() else { break };
            for id in ids {
                let (published, draft): (Option<String>, Option<String>) =
                    conn.query_row("SELECT published, draft FROM records WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?))).map_err(failed)?;
                let doc = published.or(draft).and_then(|d| serde_json::from_str(&d).ok()).unwrap_or(Value::Null);
                assign(conn, &def, id, &doc)?;
            }
            after = last;
        }
    }
    Ok(())
}

/// A collection's URL pattern.
pub fn pattern(def: &CollectionDef) -> String {
    def.url.clone().unwrap_or_else(|| format!("/{}/{{slug}}", def.name))
}

/// A pattern a collection may declare: starts with `/`, plain segments and placeholders, and exactly one of
/// `{slug}` or `{id}` so it names one record.
pub fn check_pattern(def: &CollectionDef, p: &str) -> Result<(), String> {
    let bad = |why: &str| Err(format!("网址规则“{p}”不合法：{why}"));
    if !p.starts_with('/') || p.len() > 120 || p.contains("//") {
        return bad("要以 / 开头，比如 /news/{slug}。");
    }
    let mut names = 0;
    for seg in p.trim_matches('/').split('/') {
        if let Some(inner) = seg.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
            let (field, sub) = inner.split_once('.').map_or((inner, None), |(a, b)| (a, Some(b)));
            match (field, sub) {
                ("slug" | "id", None) => names += 1,
                (f, None) if def.field(f).is_some_and(|d| !d.multiple && d.kind != FieldType::Richtext) => {}
                (f, Some("slug" | "id")) if def.field(f).is_some_and(|d| d.kind == FieldType::Relation && !d.multiple) => {}
                _ => return bad(&format!("{{{inner}}} 不是这个集合的单值字段、或关联字段的 .slug。")),
            }
        } else if seg.is_empty() || !seg.chars().all(|c| c.is_alphanumeric() || "-_.".contains(c)) || seg.starts_with('_') || seg.chars().all(|c| c == '.') {
            return bad("每一段只能用字母、数字和 - _ .，不能以 _ 开头，也不能只是点。");
        }
    }
    if names != 1 {
        return bad("要有且只有一个 {slug} 或 {id}，用来找到是哪一条记录。");
    }
    if ["admin", "api", "uploads", "_hc", "_r", "account", "mcp"].contains(&p.trim_start_matches('/').split('/').next().unwrap_or_default()) {
        return bad("admin、api、uploads、account、mcp 开头的网址留给系统。");
    }
    Ok(())
}

/// The detail template for a collection, if the site has one in this mode.
pub fn template(conn: &Connection, mode: Mode, collection: &str) -> Option<String> {
    [format!("{collection}/_item.html"), "_item.html".to_string()]
        .into_iter()
        .find(|p| crate::site::exists(conn, mode, p))
}

fn doc_of(conn: &Connection, id: i64, mode: Mode) -> Option<Value> {
    let sql = match mode {
        Mode::Live => "SELECT published FROM records WHERE id = ?1",
        Mode::Preview => "SELECT CASE WHEN draft_deleted <> 0 THEN NULL ELSE coalesce(draft, published) END FROM records WHERE id = ?1",
    };
    let doc: Option<String> = conn.query_row(sql, [id], |r| r.get(0)).optional().ok().flatten().flatten();
    doc.and_then(|d| serde_json::from_str(&d).ok())
}

/// The slugs of records in this mode, by id, in a statement for every 5000 of them; with `docs`, each record's
/// document too (for a translated slug). A record that is not there is left out.
fn slugs_of(conn: &Connection, mode: Mode, ids: &mut Vec<i64>, docs: bool) -> HashMap<i64, (Option<String>, Value)> {
    ids.sort_unstable();
    ids.dedup();
    let (slug, doc) = match (mode, docs) {
        (Mode::Live, true) => ("slug", "published"),
        (Mode::Preview, true) => ("coalesce(draft_slug, slug)", "CASE WHEN draft_deleted <> 0 THEN NULL ELSE coalesce(draft, published) END"),
        (Mode::Live, false) => ("slug", "NULL"),
        (Mode::Preview, false) => ("coalesce(draft_slug, slug)", "NULL"),
    };
    let mut out = HashMap::new();
    for some in ids.chunks(5000) {
        let list = (1..=some.len()).map(|i| format!("?{i}")).collect::<Vec<_>>().join(", ");
        let rows: Vec<(i64, Option<String>, Option<String>)> = conn
            .prepare(&format!("SELECT id, {slug}, {doc} FROM records WHERE id IN ({list})"))
            .and_then(|mut s| s.query_map(params_from_iter(some.iter().copied()), |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect())
            .unwrap_or_default();
        out.extend(rows.into_iter().map(|(id, slug, doc)| (id, (slug, doc.and_then(|d| serde_json::from_str(&d).ok()).unwrap_or(Value::Null)))));
    }
    out
}

fn segment(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(slugify(s)).filter(|s| !s.is_empty()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// Where a record lives in this mode, or None when its collection has no detail template (or a placeholder has no
/// value). `doc` is the record as the caller already has it.
pub fn url_for(conn: &Connection, mode: Mode, def: &CollectionDef, id: i64, doc: &Value) -> Option<String> {
    url_for_in(conn, mode, def, id, doc, None)
}

/// `url_for` in a language: the language's prefix and slug; None when the record is not in that language.
pub fn url_for_in(conn: &Connection, mode: Mode, def: &CollectionDef, id: i64, doc: &Value, lang: Option<&crate::langs::Current>) -> Option<String> {
    urls_for_in(conn, mode, def, &[(id, doc)], lang).pop().flatten()
}

/// `url_for_in` for records of one collection at once, each `(id, doc)`: in a few statements however many they
/// are (the template, the slugs), so a page listing fifty records asks the database what it asks for one.
pub fn urls_for_in(conn: &Connection, mode: Mode, def: &CollectionDef, records: &[(i64, &Value)], lang: Option<&crate::langs::Current>) -> Vec<Option<String>> {
    if records.is_empty() || template(conn, mode, &def.name).is_none() {
        return vec![None; records.len()];
    }
    let pattern = pattern(def);
    let segments: Vec<(&str, Option<&str>)> = pattern.trim_matches('/').split('/').map(|seg| (seg, seg.strip_prefix('{').and_then(|s| s.strip_suffix('}')))).collect();
    let other = lang.filter(|l| !l.is_default());
    // The slugs the pattern names: the records' own, and those of the records a relation of theirs points at.
    let mut ids = vec![];
    for (_, inner) in &segments {
        match inner.map(|i| i.split_once('.').unwrap_or((i, ""))) {
            Some(("slug", "")) => ids.extend(records.iter().map(|(id, _)| *id)),
            Some((rel, "slug")) => ids.extend(records.iter().filter_map(|(_, doc)| doc.get(rel)?.as_i64())),
            _ => {}
        }
    }
    // A related record's translated slug is in its document; the records' own are in the documents given.
    let related = segments.iter().any(|(_, inner)| inner.is_some_and(|i| i.ends_with(".slug")));
    let slugs = slugs_of(conn, mode, &mut ids, other.is_some() && related);
    // A record's slug in the language: its own translated one, else the default language's.
    let slug_in = |id: i64, doc: &Value| other.and_then(|l| doc[crate::langs::KEY][&l.code]["_slug"].as_str().map(String::from)).or_else(|| slugs.get(&id)?.0.clone());
    let url = |id: i64, doc: &Value| {
        if let Some(l) = other {
            if !crate::langs::visible(def, doc, &l.code, &l.default) {
                return None;
            }
        }
        let mut out = lang.map(|l| l.prefix.clone()).unwrap_or_default();
        for (seg, inner) in &segments {
            out.push('/');
            let Some(inner) = inner else {
                out.push_str(seg);
                continue;
            };
            let value = match inner.split_once('.') {
                None if *inner == "slug" => slug_in(id, doc)?,
                None if *inner == "id" => id.to_string(),
                None => segment(doc.get(*inner)?)?,
                Some((rel, "slug")) => {
                    let rid = doc.get(rel)?.as_i64()?;
                    slug_in(rid, slugs.get(&rid).map_or(&Value::Null, |s| &s.1))?
                }
                Some((rel, _)) => doc.get(rel)?.as_i64()?.to_string(),
            };
            out.push_str(&value);
        }
        if out.is_empty() {
            out.push('/');
        }
        Some(out)
    };
    records.iter().map(|(id, doc)| url(*id, doc)).collect()
}

/// A record found for a path: which, and the path it should be at (a redirect when the request used another).
pub struct Found {
    pub collection: String,
    pub id: i64,
    pub canonical: String,
    pub template: String,
}

/// Collections and their definitions as `mode` sees them, that have a detail template.
pub(crate) fn routable(conn: &Connection, mode: Mode) -> Vec<(CollectionDef, String)> {
    let names: Vec<String> = conn
        .prepare("SELECT name FROM collections ORDER BY name")
        .and_then(|mut s| s.query_map([], |r| r.get(0))?.collect())
        .unwrap_or_default();
    names
        .into_iter()
        .filter_map(|n| {
            let def = crate::site::any_def(conn, mode, &n).ok().flatten()?;
            let t = template(conn, mode, &n)?;
            Some((def, t))
        })
        .collect()
}

/// Whether some live collection with record pages is read by a rule. A rule may ask the time, so an address that
/// names no record now may come to name one with no change to the data: such a site's missing pages are not kept.
pub fn ruled(conn: &Connection) -> bool {
    routable(conn, Mode::Live).iter().any(|(def, _)| def.access.read_rule.is_some())
}

/// The record a request path names, for a viewer who may read it. `segments` are the decoded path segments.
pub fn resolve(conn: &Connection, mode: Mode, segments: &[String], viewer: crate::access::Viewer) -> Option<Found> {
    resolve_in(conn, mode, segments, viewer, None)
}

/// `resolve` in a language: `segments` without the language prefix, slugs matched in that language.
pub fn resolve_in(conn: &Connection, mode: Mode, segments: &[String], viewer: crate::access::Viewer, lang: Option<&crate::langs::Current>) -> Option<Found> {
    for (def, template) in routable(conn, mode) {
        let pat: Vec<String> = pattern(&def).trim_matches('/').split('/').map(String::from).collect();
        if pat.len() != segments.len() {
            continue;
        }
        let mut key: Option<(&str, &str)> = None;
        let literal_ok = pat.iter().zip(segments).all(|(p, s)| match p.strip_prefix('{').and_then(|x| x.strip_suffix('}')) {
            Some(inner @ ("slug" | "id")) => {
                key = Some((inner, s.as_str()));
                true
            }
            Some(_) => true,
            None => p == s,
        });
        let Some((kind, value)) = key.filter(|_| literal_ok) else { continue };
        let Some(id) = find(conn, mode, &def.name, kind, value, lang) else { continue };
        if let Some(found) = found(conn, mode, &def, id, viewer, template, lang) {
            return Some(found);
        }
    }
    None
}

fn find(conn: &Connection, mode: Mode, collection: &str, kind: &str, value: &str, lang: Option<&crate::langs::Current>) -> Option<i64> {
    let visible = match mode {
        Mode::Live => "published IS NOT NULL",
        Mode::Preview => "(published IS NOT NULL OR draft IS NOT NULL) AND draft_deleted = 0",
    };
    let (doc, base) = match mode {
        Mode::Live => ("published", "slug"),
        Mode::Preview => ("coalesce(draft, published)", "coalesce(draft_slug, slug)"),
    };
    // In another language a translated slug wins; records without one keep the default language's.
    let by = match (kind, lang.filter(|l| !l.is_default())) {
        ("id", _) => "id = ?2".to_string(),
        (_, None) => format!("{base} = ?2"),
        (_, Some(l)) => {
            let path = format!("$._i18n.\"{}\"._slug", l.code);
            format!("(json_extract({doc}, '{path}') = ?2 OR (json_extract({doc}, '{path}') IS NULL AND {base} = ?2))")
        }
    };
    let id: Option<i64> = conn
        .query_row(&format!("SELECT id FROM records WHERE collection = ?1 AND {by} AND {visible}"), params![collection, value], |r| r.get(0))
        .optional()
        .ok()
        .flatten();
    // In another language, the default language's slug still finds the record (and redirects to its own address).
    let id = id.or_else(|| {
        lang.filter(|l| !l.is_default() && kind == "slug")
            .and_then(|_| conn.query_row(&format!("SELECT id FROM records WHERE collection = ?1 AND {base} = ?2 AND {visible}"), params![collection, value], |r| r.get(0)).optional().ok().flatten())
    });
    id.or_else(|| {
        // A slug this record used to have.
        (kind == "slug")
            .then(|| conn.query_row("SELECT record_id FROM url_history WHERE collection = ?1 AND slug = ?2", params![collection, value], |r| r.get(0)).optional().ok().flatten())
            .flatten()
    })
}

fn found(conn: &Connection, mode: Mode, def: &CollectionDef, id: i64, viewer: crate::access::Viewer, template: String, lang: Option<&crate::langs::Current>) -> Option<Found> {
    let scope = crate::access::read_scope(conn, def, viewer, None).ok().flatten()?;
    if !matches!(scope, crate::access::Scope::All) && crate::access::visible_rows(conn, def, &scope, &[id], mode == Mode::Live).ok()?.is_empty() {
        return None;
    }
    let doc = doc_of(conn, id, mode)?;
    let canonical = url_for_in(conn, mode, def, id, &doc, lang)?;
    Some(Found { collection: def.name.clone(), id, canonical, template })
}

/// Where `/_r/<id>` points: the record's page, for a viewer who may read it.
pub fn by_id(conn: &Connection, mode: Mode, id: i64, viewer: crate::access::Viewer) -> Option<Found> {
    by_id_in(conn, mode, id, viewer, None)
}

pub fn by_id_in(conn: &Connection, mode: Mode, id: i64, viewer: crate::access::Viewer, lang: Option<&crate::langs::Current>) -> Option<Found> {
    let collection: String = conn.query_row("SELECT collection FROM records WHERE id = ?1", [id], |r| r.get(0)).ok()?;
    let def = crate::site::any_def(conn, mode, &collection).ok().flatten()?;
    let template = template(conn, mode, &collection)?;
    found(conn, mode, &def, id, viewer, template, lang)
}

/// Own-site links in rich text become `/_r/<id>` when they point at a record's page, so they follow the record.
/// `origin` is the site's own origin; links to it count as own links.
pub fn link_refs(conn: &Connection, origin: &str, html: &str) -> String {
    if !html.contains("href=") {
        return html.to_string();
    }
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(at) = rest.find("href=\"") {
        let (head, tail) = rest.split_at(at + 6);
        out.push_str(head);
        let Some(end) = tail.find('"') else {
            rest = tail;
            break;
        };
        let href = &tail[..end];
        let path = href.strip_prefix(origin).filter(|p| p.starts_with('/')).unwrap_or(href);
        let replaced = path
            .starts_with('/')
            .then(|| {
                let (p, _) = path.split_once(['?', '#']).unwrap_or((path, ""));
                let segments: Vec<String> = p.trim_matches('/').split('/').map(decode).collect();
                // A link into another language of this site: its prefix is not part of the record's address.
                let langs = crate::langs::load(conn, true);
                let lang = langs.as_ref().and_then(|l| {
                    let first = segments.first()?;
                    l.get(first).filter(|x| !l.is_default(&x.code)).map(|x| crate::langs::Current::new(l, &x.code, false))
                });
                let rest = if lang.is_some() { &segments[1..] } else { &segments[..] };
                resolve_in(conn, Mode::Preview, rest, crate::access::Viewer::Key, lang.as_ref()).map(|f| format!("/_r/{}", f.id))
            })
            .flatten();
        out.push_str(replaced.as_deref().unwrap_or(href));
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

/// Where each of the records `ids` lives, for the ones `viewer` may read and that have a page: what `by_id_in`
/// answers for each, asked for all of them in a few statements for each collection among them.
fn pages_of(conn: &Connection, mode: Mode, mut ids: Vec<i64>, viewer: crate::access::Viewer, lang: Option<&crate::langs::Current>) -> HashMap<i64, String> {
    ids.sort_unstable();
    ids.dedup();
    let mut by: std::collections::BTreeMap<String, Vec<i64>> = Default::default();
    for some in ids.chunks(5000) {
        let list = (1..=some.len()).map(|i| format!("?{i}")).collect::<Vec<_>>().join(", ");
        let rows: Vec<(i64, String)> = conn
            .prepare(&format!("SELECT id, collection FROM records WHERE id IN ({list})"))
            .and_then(|mut s| s.query_map(params_from_iter(some.iter().copied()), |r| Ok((r.get(0)?, r.get(1)?)))?.collect())
            .unwrap_or_default();
        for (id, collection) in rows {
            by.entry(collection).or_default().push(id);
        }
    }
    let mut out = HashMap::new();
    for (collection, ids) in by {
        let Some(def) = crate::site::any_def(conn, mode, &collection).ok().flatten() else { continue };
        let Some(scope) = crate::access::read_scope(conn, &def, viewer, None).ok().flatten() else { continue };
        let Ok(rows) = crate::access::visible_rows(conn, &def, &scope, &ids, mode == Mode::Live) else { continue };
        let urls = urls_for_in(conn, mode, &def, &rows.iter().map(|r| (r.id, &r.raw)).collect::<Vec<_>>(), lang);
        out.extend(rows.iter().zip(urls).filter_map(|(r, url)| Some((r.id, url?))));
    }
    out
}

/// `/_r/<id>` links in rendered HTML replaced by where each record is now (in `lang`, on a site of several
/// languages); ones that cannot be shown stay. All the links of a text are looked up together.
pub fn expand_refs_in(conn: &Connection, mode: Mode, html: &str, viewer: crate::access::Viewer, lang: Option<&crate::langs::Current>) -> String {
    if !html.contains("/_r/") {
        return html.to_string();
    }
    // The record a link names, read from just after its `/_r/`: its number, when the link ends there.
    let named = |tail: &str| {
        let digits = tail.len() - tail.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        tail[..digits].parse::<i64>().ok().filter(|_| tail[digits..].starts_with('"')).map(|id| (id, digits))
    };
    let pages = pages_of(conn, mode, html.match_indices("\"/_r/").filter_map(|(at, link)| named(&html[at + link.len()..])).map(|(id, _)| id).collect(), viewer, lang);
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(at) = rest.find("\"/_r/") {
        let (head, tail) = rest.split_at(at + 1);
        out.push_str(head);
        match named(&tail[4..]).and_then(|(id, digits)| Some((pages.get(&id)?, digits))) {
            Some((page, digits)) => {
                out.push_str(page);
                rest = &tail[4 + digits..];
            }
            None => {
                out.push_str("/_r/");
                rest = &tail[4..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// A percent-decoded path segment.
pub fn decode(seg: &str) -> String {
    percent_encoding::percent_decode_str(seg).decode_utf8_lossy().into_owned()
}

/// A path with each segment percent-encoded, for places that need plain ASCII (the sitemap).
pub fn encode(path: &str) -> String {
    const SEG: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'.').remove(b'~');
    path.split('/').map(|s| percent_encoding::utf8_percent_encode(s, SEG).to_string()).collect::<Vec<_>>().join("/")
}

/// Collections visitors may read without signing in that have record pages.
pub fn routable_public(conn: &Connection) -> Vec<(CollectionDef, String)> {
    routable(conn, Mode::Live).into_iter().filter(|(d, _)| d.access.is_public()).collect()
}

/// One live record's page (`public_pages_in`): its address in each language asked, None where it has none in that
/// language, and the day it last changed.
pub type PageOf = (Vec<Option<String>>, Option<String>);

/// The live records of collection `?1` after record `?2` by id, `?3` at most: none past the one their published text
/// passes 4 MB with. Their sizes are summed with `octet_length`, which SQLite answers without reading the text, so
/// only the records kept are read (with `length(CAST(… AS BLOB))` every text of the `?3` was).
const LIVE_PIECE: &str = "SELECT id, published, updated_at FROM records WHERE id IN (
    SELECT id FROM (SELECT id, sum(size) OVER (ORDER BY id) - size AS before
    FROM (SELECT id, octet_length(published) AS size FROM records WHERE published IS NOT NULL AND collection = ?1 AND id > ?2 ORDER BY id LIMIT ?3))
    WHERE before < 4194304) ORDER BY id";

/// The live record pages of collection `def` a visitor may read without signing in, a piece at a time: the records
/// after record `after`, by id, `most` at most and none past the one their published text passes 4 MB with, so a
/// collection is never read whole. Each record's address in each of `langs` (None: the default language's, with
/// no prefix) and the day it last changed, with the id of the piece's last record to go on after; None once there
/// are no more.
pub fn public_pages_in(conn: &Connection, def: &CollectionDef, after: i64, most: usize, langs: &[Option<&crate::langs::Current>]) -> Result<Option<(i64, Vec<PageOf>)>, String> {
    let rows: Vec<(i64, String, Option<String>)> = conn
        .prepare(LIVE_PIECE)
        .and_then(|mut s| s.query_map(params![def.name, after, most as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect())
        .map_err(|e| format!("读取记录失败：{e}"))?;
    let Some(last) = rows.last().map(|r| r.0) else { return Ok(None) };
    let mut days = vec![];
    let docs: Vec<(i64, Value)> = rows
        .into_iter()
        .map(|(id, doc, at)| {
            days.push(at.map(|d| d.chars().take(10).collect()));
            (id, serde_json::from_str(&doc).unwrap_or(Value::Null))
        })
        .collect();
    let records: Vec<(i64, &Value)> = docs.iter().map(|(id, doc)| (*id, doc)).collect();
    let mut urls: Vec<Vec<Option<String>>> = vec![vec![]; records.len()];
    for lang in langs {
        for (at, url) in urls.iter_mut().zip(urls_for_in(conn, Mode::Live, def, &records, *lang)) {
            at.push(url);
        }
    }
    Ok(Some((last, urls.into_iter().zip(days).collect())))
}

/// Whether `path` is the default language's address of a live record of one of `defs` (`public_pages_in`): only
/// the records whose slug or number it names are read.
pub fn is_record_page(conn: &Connection, defs: &[CollectionDef], path: &str) -> bool {
    let segments: Vec<&str> = path.trim_matches('/').split('/').collect();
    defs.iter().any(|def| {
        let pattern = pattern(def);
        let pat: Vec<&str> = pattern.trim_matches('/').split('/').collect();
        if pat.len() != segments.len() {
            return false;
        }
        let mut key = None;
        for (p, s) in pat.iter().zip(&segments) {
            match p.strip_prefix('{').and_then(|x| x.strip_suffix('}')) {
                Some(k @ ("slug" | "id")) => key = Some((k, *s)),
                Some(_) => {}
                None if p == s => {}
                None => return false,
            }
        }
        let Some((kind, value)) = key else { return false };
        let sql = match kind {
            "id" => "SELECT id, published FROM records WHERE collection = ?1 AND published IS NOT NULL AND id = ?2",
            _ => "SELECT id, published FROM records WHERE collection = ?1 AND published IS NOT NULL AND slug = ?2",
        };
        let found: Vec<(i64, String)> = conn.prepare(sql).and_then(|mut s| s.query_map(params![def.name, value], |r| Ok((r.get(0)?, r.get(1)?)))?.collect()).unwrap_or_default();
        found.into_iter().any(|(id, doc)| url_for_in(conn, Mode::Live, def, id, &serde_json::from_str(&doc).unwrap_or(Value::Null), None).as_deref() == Some(path))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs() {
        assert_eq!(slugify("鼓手大赛 2026！"), "鼓手大赛-2026");
        assert_eq!(slugify("  Hello, World -- Again "), "hello-world-again");
        assert_eq!(slugify("!!!"), "");
        assert!(check_slug("a-b_c.1").is_ok());
        assert!(check_slug("a/b").is_err() && check_slug("_x").is_err() && check_slug("").is_err());
        assert_eq!(encode("/news/鼓手"), "/news/%E9%BC%93%E6%89%8B");
    }
}
