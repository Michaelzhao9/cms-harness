//! Records: read, written one at a time or many at once, and their translations.

use super::*;

// ---- record tools ----

/// The most records one `change_records` takes: every one that matches, or none.
pub(super) const MAX_BATCH: usize = 10_000;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct CreateRecord {
    pub(super) collection: String,
    pub(super) data: Value,
    /// The record's address segment; made from its title when left out.
    pub(super) slug: Option<String>,
    pub(super) note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct UpdateRecord {
    pub(super) id: i64,
    pub(super) data: Value,
    /// A new address segment (a draft until published; the old address keeps redirecting).
    pub(super) slug: Option<String>,
    pub(super) note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct DeleteRecord {
    pub(super) id: i64,
    pub(super) note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct GetRecord {
    pub(super) id: i64,
    /// true: the live copy, as visitors see it now, instead of the draft.
    pub(super) live: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct QueryRecords {
    pub(super) collection: String,
    /// `{"field": value}` or `{"field": {"gte": value}}`, on any field; operators: eq ne gt gte lt lte contains, in (one
    /// of a list) and null (true: not filled in, blank text included; false: filled in). On a field of many values
    /// (multiple): eq has the value, ne has not, in has any of them, null has none.
    pub(super) filter: Option<Value>,
    /// Keep only records in these states (draft, changed, deleting, published); leave out for all.
    pub(super) status: Option<Vec<query::Status>>,
    /// Field name, or `-field` for descending. Default: newest first.
    pub(super) sort: Option<String>,
    /// 1 to 100, default 20.
    pub(super) limit: Option<i64>,
    pub(super) offset: Option<i64>,
    /// Text to look for anywhere in a record, in any field; drafts are searched too.
    pub(super) search: Option<String>,
    /// Only the records this member added from the site.
    pub(super) owner: Option<i64>,
    /// true: the live copies, as visitors see them now, instead of the drafts (status is then left out).
    pub(super) live: Option<bool>,
    /// false: no count of all that match, only whether more come after this page (`more`): much faster on a large
    /// collection.
    pub(super) total: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct ChangeRecords {
    pub(super) collection: String,
    /// Which records, as in query_records; leave out (with the others) for every record of the collection.
    pub(super) filter: Option<Value>,
    /// Keep only records in these states (draft, changed, published).
    pub(super) status: Option<Vec<query::Status>>,
    /// Text anywhere in a record.
    pub(super) search: Option<String>,
    /// Only the records this member added from the site.
    pub(super) owner: Option<i64>,
    /// Only these records.
    pub(super) ids: Option<Vec<i64>>,
    /// Which come first (a field, `-field` for descending; default the oldest first, by id), for `limit`.
    pub(super) sort: Option<String>,
    /// Only the first this many that match, in `sort`'s order ("the oldest 2000"): no more than 10000.
    pub(super) limit: Option<usize>,
    /// The same values for every record: `{"status": "shipped"}`; null empties a field.
    pub(super) set: Option<Value>,
    /// JavaScript: a function from one record (its fields and `id`) to the fields to change in it, or null to
    /// leave it as it is: `r => ({ price: Math.round(r.price * 90) / 100 })`. It can only compute.
    pub(super) script: Option<String>,
    /// true: mark every record chosen for deletion.
    pub(super) delete: Option<bool>,
    /// A member's id: the records chosen become theirs, as if they had added them (who sees them under an `owner`
    /// rule, whose they are in a function), once published like any change.
    pub(super) owner_to: Option<i64>,
    pub(super) note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct LayoutRecord {
    /// The record, by its number.
    pub(super) id: Option<i64>,
    /// Or by the address of its own page, as the admin sees it in the preview: `/news/opening`.
    pub(super) page: Option<String>,
    /// What to set. Leave out to only look: the answer lists the page's elements and what each has now.
    pub(super) set: Option<Vec<LayoutEdit>>,
    /// What this is for, in a few words: needed with `set`.
    pub(super) note: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct LayoutEdit {
    /// The element, by the name the answer gives it (`element`).
    pub(super) element: String,
    /// all (every width, the default), desktop, tablet or mobile.
    pub(super) width: Option<String>,
    /// `{"property": "value"}`; null puts a property back as it was.
    pub(super) style: serde_json::Map<String, Value>,
}

pub(super) struct RecRow {
    pub(super) collection: String,
    pub(super) published: Option<String>,
    pub(super) draft: Option<String>,
    pub(super) draft_deleted: bool,
}

impl RecRow {
    pub(super) fn status(&self) -> &'static str {
        changes::status(self.published.is_some(), self.draft.is_some(), self.draft_deleted)
    }
}

pub(super) fn find_record(conn: &Connection, id: i64) -> Result<Option<RecRow>, String> {
    conn.query_row("SELECT collection, published, draft, draft_deleted FROM records WHERE id = ?1", [id], |r| {
        Ok(RecRow { collection: r.get(0)?, published: r.get(1)?, draft: r.get(2)?, draft_deleted: r.get(3)? })
    })
    .optional()
    .map(|r| r.filter(|r| r.published.is_some() || r.draft.is_some()))
    .map_err(|e| format!("读取记录 {id} 失败：{e}"))
}

pub(super) fn load_record(conn: &Connection, id: i64) -> Result<RecRow, String> {
    find_record(conn, id)?.ok_or_else(|| format!("记录 {id} 不存在或已被删除：请检查编号。"))
}

/// Every relation value in `changed` must be a live record of the field's target collection.
pub(super) fn check_relations(conn: &Connection, def: &CollectionDef, changed: &Value) -> Result<(), String> {
    for f in def.fields.iter().filter(|f| f.kind == FieldType::Relation) {
        let ids = match changed.get(&f.name) {
            Some(Value::Array(a)) => a.clone(),
            Some(Value::Null) | None => continue,
            Some(v) => vec![v.clone()],
        };
        let target = f.target.as_deref().unwrap_or_default();
        for id in ids.iter().filter_map(Value::as_i64) {
            let found = find_record(conn, id)?.filter(|r| r.collection == target);
            if found.is_none() {
                return Err(format!("关联字段“{}”指向的记录 {id} 不存在：它必须是集合“{target}”里现有的记录，请检查编号。", f.name));
            }
        }
    }
    Ok(())
}

/// Links in rich text that point at a record's page on this site are kept as `/_r/<id>`, so they follow the record.
pub(super) fn own_links(conn: &Connection, origin: &str, def: &CollectionDef, mut doc: Value) -> Value {
    for f in def.fields.iter().filter(|f| f.kind == crate::schema::FieldType::Richtext) {
        if let Some(Value::String(html)) = doc.get_mut(&f.name) {
            *html = crate::routes::link_refs(conn, origin, html);
        }
    }
    doc
}

/// Whether another record of the collection already uses `slug` in `lang`.
pub(super) fn lang_slug_taken(conn: &Connection, collection: &str, id: i64, lang: &str, slug: &str) -> Result<bool, String> {
    conn.query_row(
        &format!("SELECT EXISTS(SELECT 1 FROM records WHERE collection = ?1 AND id != ?2 AND json_extract(coalesce(draft, published), '$._i18n.\"{lang}\"._slug') = ?3)"),
        crate::db::params![collection, id, slug],
        |r| r.get(0),
    )
    .map_err(|e| format!("检查网址名失败：{e}"))
}

pub(super) fn set_translation(conn: &Connection, actor: &Actor, origin: &str, a: SetTranslation) -> Result<Value, String> {
    let note = check_note(&a.note)?;
    let langs = crate::langs::load(conn, true).ok_or("网站还没有设置多种语言：先用 set_site_settings 设 languages。")?;
    if langs.get(&a.lang).is_none() || langs.is_default(&a.lang) {
        let others: Vec<&str> = langs.list.iter().skip(1).map(|l| l.code.as_str()).collect();
        return Err(format!("“{}”不是要翻译的语言：可以翻译成 {}。默认语言的文字直接用 update_record 改。", a.lang, others.join("、")));
    }
    let row = load_record(conn, a.id)?;
    if row.status() == "deleting" {
        return Err(format!("记录 {} 正等待删除，不能修改：如要保留它，请先用 discard_draft 放弃删除。", a.id));
    }
    let def = changes::effective_def(conn, &row.collection)?;
    let mut doc: Value = match (&row.draft, &row.published) {
        (Some(d), _) => serde_json::from_str(d).map_err(|e| format!("记录 {} 的内容已损坏：{e}", a.id))?,
        (None, Some(p)) => changes::to_current(conn, &row.collection, &serde_json::from_str(p).map_err(|e| format!("记录 {} 的内容已损坏：{e}", a.id))?)?,
        (None, None) => json!({}),
    };
    let mut t = doc[crate::langs::KEY][&a.lang].as_object().cloned().unwrap_or_default();
    let mut src = t.get("_src").and_then(Value::as_object).cloned().unwrap_or_default();
    let data = match &a.data {
        Value::Null => serde_json::Map::new(),
        Value::Object(o) => o.clone(),
        _ => return Err("data 要是一个对象，比如 {\"title\": \"...\"}。".into()),
    };
    for (k, v) in data {
        let f = def.field(&k).ok_or_else(|| format!("集合“{}”没有字段“{k}”：请检查字段名。", def.name))?;
        if !crate::langs::translated(f) {
            return Err(format!("字段“{k}”不翻译（只有文字和富文本字段会翻译，或者它设了 translate: false），各语言共用一个值，直接用 update_record 改。"));
        }
        if v.is_null() || v.as_str().is_some_and(|s| s.trim().is_empty()) {
            t.remove(&k);
            src.remove(&k);
            continue;
        }
        let mut v = crate::schema::check_value(f, &v).map_err(|e| format!("字段“{k}”的值 {v} 不合法：{e}"))?;
        if let (FieldType::Richtext, Value::String(html)) = (&f.kind, &v) {
            v = Value::String(crate::routes::link_refs(conn, origin, html));
        }
        t.insert(k.clone(), v);
        src.insert(k.clone(), json!(crate::langs::fingerprint(doc.get(&k).unwrap_or(&Value::Null))));
    }
    if let Some(h) = a.hide {
        if h { t.insert("_hide".into(), json!(true)); } else { t.remove("_hide"); }
    }
    let wanted = match a.slug.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => {
            crate::routes::check_slug(s)?;
            if lang_slug_taken(conn, &row.collection, a.id, &a.lang, s)? {
                return Err(format!("网址名“{s}”在 {} 里已经被别的记录用了，请换一个。", a.lang));
            }
            Some(s.to_string())
        }
        // First translation of the title: an address made from it.
        None if t.get("_slug").is_none() => {
            let title = def.fields.iter().filter(|f| f.kind == FieldType::Text && !f.multiple).find_map(|f| t.get(&f.name).and_then(Value::as_str)).unwrap_or_default();
            let base = crate::routes::slugify(title);
            if base.is_empty() {
                None
            } else {
                let mut s = base.clone();
                let mut n = 2;
                while lang_slug_taken(conn, &row.collection, a.id, &a.lang, &s)? {
                    s = format!("{base}-{n}");
                    n += 1;
                }
                Some(s)
            }
        }
        None => None,
    };
    if let Some(s) = wanted {
        t.insert("_slug".into(), json!(s));
    }
    t.insert("_src".into(), Value::Object(src));
    if !doc.is_object() {
        doc = json!({});
    }
    if !doc[crate::langs::KEY].is_object() {
        doc[crate::langs::KEY] = json!({});
    }
    doc[crate::langs::KEY][&a.lang] = Value::Object(t);
    changes::save_draft(conn, actor, &Target::Record(a.id), &doc, note)?;
    Ok(json!({ "id": a.id, "lang": a.lang, "status": crate::langs::status(&def, &doc, &a.lang), "slug": doc[crate::langs::KEY][&a.lang]["_slug"] }))
}

pub(super) fn translation_status(conn: &Connection, a: TranslationStatus) -> Result<Value, String> {
    let langs = crate::langs::load(conn, true).ok_or("网站还没有设置多种语言。")?;
    let codes: Vec<String> = match &a.lang {
        Some(l) if langs.get(l).is_some() && !langs.is_default(l) => vec![l.clone()],
        Some(l) => return Err(format!("“{l}”不是网站要翻译的语言。")),
        None => langs.list.iter().skip(1).map(|l| l.code.clone()).collect(),
    };
    let names: Vec<String> = match &a.collection {
        Some(c) => vec![c.clone()],
        None => conn
            .prepare("SELECT name FROM collections WHERE deleted = 0 ORDER BY name")
            .and_then(|mut s| s.query_map([], |r| r.get(0))?.collect())
            .map_err(|e| format!("读取集合失败：{e}"))?,
    };
    let mut out = vec![];
    for name in names {
        let Ok(def) = changes::effective_def(conn, &name) else { continue };
        if !def.fields.iter().any(crate::langs::translated) {
            continue;
        }
        let rows: Vec<(i64, String)> = conn
            .prepare("SELECT id, coalesce(draft, published) FROM records WHERE collection = ?1 AND draft_deleted = 0 AND coalesce(draft, published) IS NOT NULL ORDER BY id")
            .and_then(|mut s| s.query_map([&name], |r| Ok((r.get(0)?, r.get(1)?)))?.collect())
            .map_err(|e| format!("读取记录失败：{e}"))?;
        for code in &codes {
            let (mut missing, mut stale, mut done) = (vec![], vec![], 0);
            for (id, doc) in &rows {
                let doc: Value = serde_json::from_str(doc).unwrap_or(Value::Null);
                if doc[crate::langs::KEY][code]["_hide"].as_bool() == Some(true) {
                    continue;
                }
                match crate::langs::summary(&def, &doc, code) {
                    Some("missing") => missing.push(*id),
                    Some("stale") => stale.push(*id),
                    Some(_) => done += 1,
                    None => {}
                }
            }
            out.push(json!({ "collection": name, "lang": code, "done": done, "missing": missing.len(), "stale": stale.len(),
                "missing_ids": missing.iter().take(50).collect::<Vec<_>>(), "stale_ids": stale.iter().take(50).collect::<Vec<_>>() }));
        }
    }
    Ok(json!(out))
}

pub(super) fn create_record(app: &App, sys: &crate::System, conn: &Connection, actor: &Actor, a: CreateRecord) -> Result<Value, String> {
    let note = check_note(&a.note)?;
    let def = changes::effective_def(conn, &a.collection)?;
    if def.single && changes::record_count(conn, &a.collection)? > 0 {
        return Err(format!("集合“{}”是单例集合，已经有一条记录：请用 update_record 修改它。", a.collection));
    }
    // A draft may wait for its required fields: publishing asks for them (`changes::verify`).
    let doc = crate::schema::fill_defaults(&def, crate::schema::normalize_draft(&def, &json!({}), &a.data)?)?;
    crate::media::check_fields(sys, &def, &a.data)?;
    changes::check_unique(conn, &def, None, &doc, false)?;
    check_relations(conn, &def, &doc)?;
    let doc = own_links(conn, &app.origin, &def, doc);
    // The record and its address, or neither: an address that is refused leaves no record behind to be made twice.
    let work = conn.savepoint("hc_record").map_err(|e| format!("写入失败：{e}"))?;
    let id = changes::insert_record(conn, actor, &a.collection, &doc, note)?;
    let slug = match a.slug.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => crate::routes::rename(conn, &a.collection, id, s).map(|_| s.to_string())?,
        None => crate::routes::assign(conn, &def, id, &doc)?,
    };
    work.release().map_err(|e| format!("写入失败：{e}"))?;
    Ok(json!({ "id": id, "slug": slug, "status": load_record(conn, id)?.status() }))
}

pub(super) fn update_record(app: &App, sys: &crate::System, conn: &Connection, actor: &Actor, a: UpdateRecord) -> Result<Value, String> {
    let note = check_note(&a.note)?;
    let row = load_record(conn, a.id)?;
    if row.status() == "deleting" {
        return Err(format!("记录 {} 正等待删除，不能修改：如要保留它，请先用 discard_draft 放弃删除。", a.id));
    }
    let def = changes::effective_def(conn, &row.collection)?;
    // Only a live copy: it follows the live definition, drafts follow the one in force for drafts.
    let base = draft_of(conn, a.id, &row)?;
    let doc = own_links(conn, &app.origin, &def, crate::schema::normalize_draft(&def, &base, &a.data)?);
    crate::media::check_fields(sys, &def, &a.data)?;
    changes::check_unique(conn, &def, Some(a.id), &doc, false)?;
    check_relations(conn, &def, &a.data)?;
    // The change and the new address, or neither: an address that is refused is answered with nothing written.
    let work = conn.savepoint("hc_record").map_err(|e| format!("写入失败：{e}"))?;
    changes::save_draft(conn, actor, &Target::Record(a.id), &doc, note)?;
    if let Some(s) = a.slug.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        crate::routes::rename(conn, &row.collection, a.id, s)?;
    }
    work.release().map_err(|e| format!("写入失败：{e}"))?;
    Ok(json!({ "id": a.id, "status": load_record(conn, a.id)?.status() }))
}

/// A record's draft as the next write finds it: the draft, else the live copy as the definition in force for
/// drafts reads it.
fn draft_of(conn: &Connection, id: i64, row: &RecRow) -> Result<Value, String> {
    match (&row.draft, &row.published) {
        (Some(d), _) => serde_json::from_str(d).map_err(|e| format!("记录 {id} 的内容已损坏：{e}")),
        (None, Some(p)) => changes::to_current(conn, &row.collection, &serde_json::from_str(p).map_err(|e| format!("记录 {id} 的内容已损坏：{e}"))?),
        (None, None) => Ok(json!({})),
    }
}

/// Puts a record's own layout (`canvas::PAGE`: how the elements of its own page are placed and styled for this
/// one record) into the record's draft, or takes it out when it holds nothing. Returns whether the draft changed.
/// The layout is not a field: the rest of the record is left exactly as it is.
pub(crate) fn save_layout(conn: &Connection, actor: &Actor, id: i64, page: &Value, note: &str) -> Result<bool, String> {
    let row = load_record(conn, id)?;
    if row.status() == "deleting" {
        return Err(format!("记录 {id} 正等待删除，不能修改：如要保留它，请先用 discard_draft 放弃删除。"));
    }
    let was = draft_of(conn, id, &row)?;
    let mut doc = was.clone();
    let Some(map) = doc.as_object_mut() else { return Err(format!("记录 {id} 的内容已损坏。")) };
    if page["els"].as_object().is_none_or(|m| m.is_empty()) {
        map.remove(crate::canvas::PAGE);
    } else {
        map.insert(crate::canvas::PAGE.into(), page.clone());
    }
    if doc == was {
        return Ok(false);
    }
    changes::save_draft(conn, actor, &Target::Record(id), &doc, note)?;
    Ok(true)
}

/// The most elements of a record's page `layout_record` lists.
const MAX_ELEMENTS: usize = 300;

/// Lays out one record's own page, and nothing else: sets styles of its elements in the record's own layout, with
/// the checks a hand edit on the preview's canvas passes (`canvas::set_style`: the element must be there, the
/// property and the value from the fixed lists). Without `set` it only answers. The answer lists the page's
/// elements, those of the record's rich text and those of its collection's detail template, each with the name
/// `set` takes and the styles this record gives it.
pub(super) fn layout_record(conn: &Connection, actor: &Actor, a: LayoutRecord) -> Result<Value, String> {
    use crate::site::Mode;
    let id = match (a.id, a.page.as_deref()) {
        (Some(id), _) => id,
        (None, Some(page)) => {
            let path = page.split(['?', '#']).next().unwrap_or_default();
            let segments: Vec<String> = path.trim_matches('/').split('/').map(crate::routes::decode).collect();
            crate::routes::resolve(conn, Mode::Preview, &segments, crate::access::Viewer::of(None))
                .map(|found| found.id)
                .ok_or_else(|| format!("“{page}”不是哪一条记录自己的页面：请给这条记录的编号（id），或它的页面地址。"))?
        }
        (None, None) => return Err("请说是哪一条记录：给它的编号（id），或它自己的页面地址（page）。".into()),
    };
    let row = load_record(conn, id)?;
    let def = changes::effective_def(conn, &row.collection)?;
    let doc = draft_of(conn, id, &row)?;
    // Where the page's elements are written: each rich text of the record, and its collection's detail template.
    let mut sources: Vec<(String, String, String)> = def
        .fields
        .iter()
        .filter(|f| f.kind == FieldType::Richtext && !f.multiple)
        .map(|f| (crate::canvas::record_path(id, &f.name), doc[&f.name].as_str().unwrap_or_default().to_string(), format!("{}（{}）", f.title, f.name)))
        .collect();
    if let Some(template) = crate::routes::template(conn, Mode::Preview, &row.collection) {
        if let Some(source) = crate::site::file(conn, Mode::Preview, &template)? {
            sources.push((template, source, "模板".into()));
        }
    }
    let was = doc[crate::canvas::PAGE].clone();
    let mut page = was.clone();
    for edit in a.set.iter().flatten() {
        let unknown = || format!("这一页没有元素“{}”：先不带 set 调用一次，看这一页有哪些元素。", edit.element);
        let (path, n) = edit.element.rsplit_once('#').and_then(|(path, n)| Some((path, n.parse::<usize>().ok().filter(|n| *n > 0)?))).ok_or_else(unknown)?;
        let (_, source, _) = sources.iter().find(|(p, _, _)| p == path).ok_or_else(unknown)?;
        let tag = crate::canvas::elements(source).into_iter().find(|t| t.n == n).ok_or_else(unknown)?;
        let key = format!("{path}#{n}");
        let fp = crate::canvas::fingerprint(source, &tag);
        for (prop, value) in &edit.style {
            let value = match value {
                Value::Null => None,
                Value::String(s) => Some(s.clone()),
                Value::Number(n) => Some(n.to_string()),
                other => return Err(format!("“{prop}”的值要写成文字，比如 \"24px\"；null 是恢复原样。现在是 {other}。")),
            };
            page = crate::canvas::set_style(&page, &key, &fp, None, edit.width.as_deref().unwrap_or("all"), prop, value.as_deref())?;
        }
    }
    let mut changed = false;
    if page != was {
        let note = check_note(a.note.as_deref().unwrap_or_default())?;
        changed = save_layout(conn, actor, id, &page, note)?;
    }
    let mut elements = vec![];
    for (path, source, of) in &sources {
        let all = crate::canvas::elements(source);
        let named = crate::canvas::resolve(&page, path, source, &all);
        for tag in all.iter().take(MAX_ELEMENTS.saturating_sub(elements.len())) {
            let label = crate::canvas::label(source, tag);
            let mut el = json!({ "element": format!("{path}#{}", tag.n), "in": of, "tag": label["tag"], "text": label["text"] });
            if let Some(key) = named.get(&tag.n) {
                el["style"] = page["els"][key]["style"].clone();
            }
            elements.push(el);
        }
    }
    let url = crate::routes::url_for(conn, Mode::Preview, &def, id, &doc);
    Ok(json!({ "id": id, "page": url, "changed": changed, "status": load_record(conn, id)?.status(), "elements": elements }))
}

pub(super) fn delete_record(conn: &Connection, actor: &Actor, a: DeleteRecord) -> Result<Value, String> {
    let note = check_note(&a.note)?;
    load_record(conn, a.id)?;
    changes::mark_deleted(conn, actor, &Target::Record(a.id), note)?;
    let status = find_record(conn, a.id)?.map_or("deleted", |r| r.status());
    Ok(json!({ "id": a.id, "status": status }))
}

pub(super) fn collection_def_for_read(conn: &Connection, name: &str) -> Result<CollectionDef, String> {
    changes::collection_view(conn, name)?
        .map(|(d, _)| d)
        .ok_or_else(|| format!("集合“{name}”不存在或已删除，请先用 list_collections 查看现有集合。"))
}

pub(super) fn get_record(conn: &Connection, a: GetRecord) -> Result<Value, String> {
    let row = load_record(conn, a.id)?;
    let def = collection_def_for_read(conn, &row.collection)?;
    let text = match a.live {
        Some(true) => row.published.as_deref().ok_or_else(|| format!("记录 {} 还没有上线：它只有草稿。", a.id))?,
        _ => row.draft.as_deref().or(row.published.as_deref()).unwrap_or("{}"),
    };
    let doc: Value = serde_json::from_str(text).map_err(|e| format!("记录 {} 的内容已损坏：{e}", a.id))?;
    let slug: Option<String> = conn.query_row("SELECT coalesce(draft_slug, slug) FROM records WHERE id = ?1", [a.id], |r| r.get(0)).ok().flatten();
    let url = crate::routes::url_for(conn, crate::site::Mode::Preview, &def, a.id, &doc);
    Ok(json!({ "id": a.id, "collection": row.collection, "status": row.status(), "slug": slug, "url": url, "data": project(&def, &doc) }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct AggregateRecords {
    pub(super) collection: String,
    /// As in query_records.
    pub(super) filter: Option<Value>,
    /// Keep only records in these states (draft, changed, deleting, published); leave out for all.
    pub(super) status: Option<Vec<query::Status>>,
    /// Text to look for anywhere in a record.
    pub(super) search: Option<String>,
    /// One line per value of this field instead of one line in all.
    pub(super) group_by: Option<String>,
    /// Number fields to add up.
    #[serde(default)]
    pub(super) sum: Vec<String>,
    #[serde(default)]
    pub(super) avg: Vec<String>,
    #[serde(default)]
    pub(super) min: Vec<String>,
    #[serde(default)]
    pub(super) max: Vec<String>,
    /// How many groups to list, 1 to 1000 (default 100), largest first. group_total in the answer is how many
    /// groups there are in all.
    pub(super) group_limit: Option<usize>,
    /// Groups to skip first: the next page of a list of groups that did not fit.
    pub(super) group_offset: Option<usize>,
}

pub(super) fn aggregate_records(conn: &Connection, a: AggregateRecords) -> Result<Value, String> {
    let def = collection_def_for_read(conn, &a.collection)?;
    let q = Query {
        filters: a.filter.as_ref().map(|f| query::parse_filter_in(&def, f, true)).transpose()?.unwrap_or_default(),
        status: a.status.unwrap_or_default(),
        limit: 1,
        search: a.search,
        scan: true,
        ..Default::default()
    };
    query::totals(conn, &def, &q, false, &query::Totals { group_by: a.group_by, sum: a.sum, avg: a.avg, min: a.min, max: a.max, group_limit: a.group_limit, group_offset: a.group_offset })
}

pub(super) fn query_records(conn: &Connection, a: QueryRecords) -> Result<Value, String> {
    let def = collection_def_for_read(conn, &a.collection)?;
    let q = Query {
        filters: a.filter.as_ref().map(|f| query::parse_filter_in(&def, f, true)).transpose()?.unwrap_or_default(),
        status: a.status.unwrap_or_default(),
        sort: a.sort.map(|s| match s.strip_prefix('-') {
            Some(f) => (f.to_string(), true),
            None => (s, false),
        }),
        limit: a.limit.unwrap_or(20),
        offset: a.offset.unwrap_or(0),
        owner: a.owner,
        search: a.search,
        scan: true,
        ..Default::default()
    };
    let live = a.live == Some(true);
    let q = if live { Query { status: vec![], ..q } } else { q };
    let item = |r: query::Row| json!({ "id": r.id, "status": r.status, "owner": r.owner, "updated_at": query::iso(&r.updated_at), "data": r.doc });
    if a.total == Some(false) {
        let (rows, more) = query::page(conn, &def, &q, live)?;
        return Ok(json!({ "items": rows.into_iter().map(item).collect::<Vec<_>>(), "more": more }));
    }
    let (rows, total) = query::run(conn, &def, &q, live)?;
    let more = q.offset + (rows.len() as i64) < total;
    Ok(json!({ "items": rows.into_iter().map(item).collect::<Vec<_>>(), "total": total, "more": more }))
}

/// More than this many records of one collection waiting are listed as one line (`pending_view`).
pub(super) const PENDING_EACH: usize = 20;

/// `list_pending`: what waits, a collection's records as one line once there are more than a few, with how many
/// were added, changed and are to be removed, and which fields changed.
pub(super) fn pending_view(conn: &Connection, actor: &Actor, page: Page) -> Result<Value, String> {
    let mut targets = changes::pending_targets(conn)?;
    // An actor with surfaces of their own is told of what is within them, and counted so.
    if let Some(reach) = crate::reach::Reach::of(conn, actor) {
        targets.retain(|t| reach.target(conn, t));
    }
    let fail = |e: crate::db::Error| format!("读取待发布清单失败：{e}");
    let mut stmt = conn.prepare("SELECT id, collection FROM records WHERE draft IS NOT NULL OR draft_deleted = 1").map_err(fail)?;
    let of: std::collections::HashMap<i64, String> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(fail)?.collect::<Result<_, _>>().map_err(fail)?;
    let collection = |t: &Target| if let Target::Record(id) = t { of.get(id).cloned() } else { None };
    let mut counts: std::collections::HashMap<String, Vec<Target>> = std::collections::HashMap::new();
    for t in &targets {
        if let Some(c) = collection(t) {
            counts.entry(c).or_default().push(t.clone());
        }
    }
    // Each line: one target (`Ok`), or a collection's records as one (`Err`), after the rest. Only the lines of
    // the page are read.
    let mut lines: Vec<Result<Target, String>> = vec![];
    let mut batches: Vec<String> = vec![];
    for t in targets {
        match collection(&t).filter(|c| counts[c].len() > PENDING_EACH) {
            None => lines.push(Ok(t)),
            Some(c) if !batches.contains(&c) => batches.push(c),
            Some(_) => {}
        }
    }
    lines.extend(batches.into_iter().map(Err));
    let total = lines.len();
    let mut out: Vec<Value> = vec![];
    // A site file held back from visitors, as it will be once the drafts are published (`site::held_list`), says so.
    let held = crate::site::held_list(conn, crate::site::Mode::Preview);
    for line in lines.drain(page.range(total)) {
        match line {
            Ok(t) => {
                let file = if let Target::File(p) = &t { Some(held.as_ref().is_none_or(|h| h.contains(p))) } else { None };
                out.extend(changes::pending_one(conn, t)?.map(|p| {
                    let mut p = json!(p);
                    if let Some(held_back) = file {
                        p["held_back"] = json!(held_back);
                    }
                    p
                }))
            }
            Err(c) => {
                let records = &counts[&c];
                let mut b = json!({ "target": format!("records:{c}"), "kind": "records", "title": format!("集合“{c}”的 {} 条记录", records.len()), "count": records.len(), "created": 0, "changed": 0, "deleted": 0, "fields": [], "note": "" });
                for t in records {
                    let Some(p) = changes::pending_one(conn, t.clone())? else { continue };
                    if b["note"] == "" {
                        b["note"] = json!(p.note);
                    }
                    b[p.kind] = json!(b[p.kind].as_i64().unwrap_or(0) + 1);
                    if let Some(fields) = b["fields"].as_array_mut() {
                        for f in p.fields {
                            if !fields.iter().any(|x| x == &json!(f)) {
                                fields.push(json!(f));
                            }
                        }
                    }
                }
                out.push(b);
            }
        }
    }
    Ok(page.answer(out, total))
}

/// `change_records`: every record chosen, changed as one, or none of them. Drafts, like every admin write.
pub(super) fn change_records(app: &App, sys: &crate::System, conn: &Connection, actor: &Actor, a: ChangeRecords) -> Result<Value, String> {
    let note = check_note(&a.note)?;
    let removing = a.delete == Some(true);
    if usize::from(a.set.is_some()) + usize::from(a.script.is_some()) + usize::from(removing) + usize::from(a.owner_to.is_some()) != 1 {
        return Err("set、script、delete、owner_to 四个里给一个：set 给所有记录同样的值，script 按每条记录算出新值，delete: true 把它们都标成待删除，owner_to 把它们转给另一个会员。".into());
    }
    if let Some(to) = a.owner_to {
        crate::members::by_id(conn, to).ok_or_else(|| format!("没有编号为 {to} 的会员：用 list_members 看会员的编号。"))?;
    }
    let def = changes::effective_def(conn, &a.collection)?;
    let mut q = Query {
        filters: a.filter.as_ref().map(|f| query::parse_filter_in(&def, f, true)).transpose()?.unwrap_or_default(),
        status: a.status.unwrap_or_default(),
        sort: Some(a.sort.as_deref().map_or(("id".into(), false), |s| match s.strip_prefix('-') {
            Some(f) => (f.to_string(), true),
            None => (s.to_string(), false),
        })),
        limit: 100,
        owner: a.owner,
        search: a.search,
        ids: a.ids,
        scan: true,
        ..Default::default()
    };
    let wanted = match a.limit {
        Some(n) if (1..=MAX_BATCH).contains(&n) => Some(n),
        Some(n) => return Err(format!("limit 是 1 到 {MAX_BATCH} 之间的条数，收到的是 {n}。")),
        None => None,
    };
    let mut rows = vec![];
    loop {
        let (page, more) = query::page(conn, &def, &q, false)?;
        rows.extend(page);
        if let Some(n) = wanted.filter(|n| rows.len() >= *n) {
            rows.truncate(n);
            break;
        }
        if rows.len() > MAX_BATCH {
            return Err(format!("符合条件的记录超过 {MAX_BATCH} 条，一次最多改 {MAX_BATCH} 条：把条件收窄（比如按编号或时间分段），分几次做。什么都没有改。"));
        }
        if !more {
            break;
        }
        q.offset += q.limit;
    }
    // A record waiting to be deleted is neither changed (that would take the deletion back) nor deleted twice.
    rows.retain(|r| r.status != "deleting");
    let done = |changed: usize, sample: Vec<Value>| {
        let targets: Vec<String> = if changed > 0 { vec![format!("records:{}", a.collection)] } else { vec![] };
        json!({ "matched": rows.len(), "changed": changed, "sample": sample, "publish_targets": targets })
    };
    let fail = |e: crate::db::Error| format!("写入失败：{e}");
    let tx = conn.unchecked_transaction().map_err(fail)?;
    // Handing records to another member waits for a person's yes like any change: it is who may see them. A record
    // with no draft gets one, as it is, so that it waits to be published.
    if let Some(to) = a.owner_to {
        let moved: Vec<&query::Row> = rows.iter().filter(|r| r.owner != Some(to)).collect();
        for r in &moved {
            if r.status == "published" {
                let base = changes::to_current(conn, &a.collection, &r.raw)?;
                changes::save_draft(&tx, actor, &Target::Record(r.id), &base, note)?;
            }
        }
        for some in moved.chunks(500) {
            let list = some.iter().map(|r| r.id.to_string()).collect::<Vec<_>>().join(", ");
            tx.execute(&format!("UPDATE records SET draft_owner = ?1 WHERE id IN ({list})"), [to]).map_err(fail)?;
        }
        tx.commit().map_err(fail)?;
        let sample: Vec<Value> = moved.iter().take(5).map(|r| json!({ "id": r.id, "before": { "owner": r.owner }, "after": { "owner": to } })).collect();
        return Ok(done(moved.len(), sample));
    }
    if removing {
        for r in &rows {
            changes::mark_deleted_in(&tx, actor, &Target::Record(r.id), note).map_err(|e| format!("记录 {}：{e} 什么都没有改。", r.id))?;
        }
        tx.commit().map_err(fail)?;
        let sample = rows.iter().take(5).map(|r| json!({ "id": r.id, "before": r.doc })).collect();
        return Ok(done(rows.len(), sample));
    }
    // What each record is now, as drafts see it: its draft, or its live copy brought to the definition drafts follow.
    let bases: Vec<Value> = rows
        .iter()
        .map(|r| if r.status == "published" { changes::to_current(conn, &a.collection, &r.raw) } else { Ok(r.raw.clone()) })
        .collect::<Result<_, _>>()?;
    let wanted: Vec<Value> = match (&a.set, &a.script) {
        (Some(set), _) => vec![set.clone(); rows.len()],
        (_, Some(script)) => {
            let shown: Vec<Value> = rows
                .iter()
                .zip(&bases)
                .map(|(r, b)| {
                    let mut v = project(&def, b);
                    v["id"] = json!(r.id);
                    v
                })
                .collect();
            crate::func::compute(script, &shown)?
        }
        _ => unreachable!("one of the three, checked above"),
    };
    let (mut changed, mut sample) = (0, vec![]);
    for ((r, base), data) in rows.iter().zip(&bases).zip(&wanted) {
        let at = |e: String| format!("记录 {}：{e} 什么都没有改。", r.id);
        let mut data = match data {
            Value::Null => continue,
            Value::Object(o) => o.clone(),
            other => return Err(at(format!("要改的字段要写成一个对象 {{字段: 新值}}，收到的是 {other}。"))),
        };
        // A script that hands the record back whole hands back its id too, which is no field.
        data.remove("id");
        let data = Value::Object(data);
        let doc = own_links(&tx, &app.origin, &def, normalize(&def, base, &data).map_err(at)?);
        if doc == *base {
            continue;
        }
        crate::media::check_fields(sys, &def, &data).map_err(at)?;
        changes::check_unique(&tx, &def, Some(r.id), &doc, false).map_err(at)?;
        check_relations(&tx, &def, &data).map_err(at)?;
        changes::save_draft(&tx, actor, &Target::Record(r.id), &doc, note).map_err(at)?;
        changed += 1;
        if sample.len() < 5 {
            let (before, after) = (project(&def, base), project(&def, &doc));
            let moved: Vec<&String> = after.as_object().into_iter().flat_map(|o| o.keys()).filter(|k| before.get(*k) != after.get(*k)).collect();
            let pick = |v: &Value| moved.iter().map(|k| ((*k).clone(), v.get(*k).cloned().unwrap_or(Value::Null))).collect::<serde_json::Map<_, _>>();
            sample.push(json!({ "id": r.id, "before": pick(&before), "after": pick(&after) }));
        }
    }
    tx.commit().map_err(fail)?;
    Ok(done(changed, sample))
}
