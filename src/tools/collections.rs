//! Collections: what a collection is made of, read and changed.

use super::*;

// ---- collection tools ----

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct NoArgs {}

/// A list given a page at a time, in the shape `query_records` answers: `{items, total, more}`.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Page {
    /// Entries to skip first: the next page of a list that did not fit (more: true).
    pub(super) offset: Option<usize>,
    /// How many to list, 1 to 1000 (default 200).
    pub(super) limit: Option<usize>,
}

impl Page {
    /// Which of `total` entries this page holds.
    pub(super) fn range(&self, total: usize) -> std::ops::Range<usize> {
        let from = self.offset.unwrap_or(0).min(total);
        from..(from + self.limit.unwrap_or(200).clamp(1, 1000)).min(total)
    }

    /// The answer: `items`, the page's entries, of `total` in all.
    pub(super) fn answer(&self, items: Vec<Value>, total: usize) -> Value {
        let more = self.range(total).end < total;
        json!({ "items": items, "total": total, "more": more })
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct NameArgs {
    pub(super) name: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct CreateCollection {
    pub(super) name: String,
    pub(super) title: String,
    #[serde(default)]
    pub(super) single: bool,
    /// Old form of `read: public`.
    #[serde(default)]
    pub(super) public_read: bool,
    /// Who may read live records: public, members (logged-in members), owner (each member their own), private
    /// (default), or a condition that is asked of every record and filters every list, such as
    /// "record.open == true or record.owner == member.id or member.kind == 'teacher'". A collection read by a
    /// condition has no record pages and is left out of search for every visitor and member, whatever the
    /// condition would let them see: only an API key (and this `search` tool) finds its records.
    pub(super) read: Option<String>,
    /// Who may add records from the site, live at once: none (default), members, public, or a condition on the
    /// member and what is sent, such as "member.kind == 'student' and data.class == member.class" (data.<field>;
    /// there is no record yet).
    pub(super) create: Option<String>,
    /// Who may change a live record from the site (PATCH /api/v1/content/<name>/<id>), live at once: none (default),
    /// owner (the member who added it), members, or a condition such as
    /// "record.owner == member.id and data.status == record.status". In a condition: record.<field>, record.id,
    /// record.owner; member (logged in), member.id, member.email, member.name (what the member typed when signing
    /// up, never checked: decide who someone is by member.id or an attribute an admin set, not by these);
    /// data.<field> (what the record would become); numbers, 'text', true, false, null; == != < <= > >=; and, or, not; brackets. A condition may look
    /// past the record: exists(memberships, it.member == member.id and it.org == record.org) is true when a live
    /// record of another collection (it) meets the inner condition (index the fields it compares); record.article.dept
    /// follows a single relation field to the record it points at (data. and it. too); now and today are the time
    /// and the date in UTC, to compare with a date field; record.status in ['open', 'pending']. These work in read,
    /// create, update, delete and in the door of a surface (set_end's enter).
    pub(super) update: Option<String>,
    /// Who may remove a live record from the site (DELETE /api/v1/content/<name>/<id>): the same rules as `update`.
    pub(super) delete: Option<String>,
    /// Where each record's page lives, like "/news/{slug}"; "/<name>/{slug}" when left out. Pages appear once the
    /// site has a detail template: "<name>/_item.html" or the site-wide "_item.html".
    pub(super) url: Option<String>,
    /// In the site's other languages: "fallback" (default) or "hide" records without a translation.
    pub(super) untranslated: Option<crate::schema::Untranslated>,
    /// The admin nav's group, named after the site's section (Rentals holds Equipment rental and Studio rental).
    pub(super) group: Option<String>,
    /// Order in the admin nav, lowest first: follow the site's own navigation.
    pub(super) position: Option<i64>,
    /// true: this is configuration of the surface that uses it, not its content: what someone sets once and the
    /// surface's pages and functions read (its options and lists such as warehouses or categories; with
    /// single: true, one form of settings such as a company name, a prefix, a switch). The admin lists it in that
    /// surface's 配置 folder under the name you give it (title), drawn from its fields: design it to be read at a
    /// glance (a short title, field titles a person would say, few fields, select and boolean over free text).
    pub(super) config: Option<bool>,
    /// Indexes over two or three fields together, in order, for lists of many records that compare the first
    /// for equality and filter or sort by the next: [["org", "status"], ["org", "due"]] serves "org = 3 and status
    /// = open" and "org = 3, newest due first". At most 5; single-value text, number, boolean, date, select and
    /// relation fields. A field in one may be filtered and sorted on without an index of its own.
    pub(super) indexes: Option<Vec<Vec<String>>>,
    /// false: its records keep no versions (nothing of theirs to restore), for a great many records nobody goes
    /// back to, such as readings or logs: each is then stored once instead of twice.
    pub(super) history: Option<bool>,
    /// false: its records are left out of the full-text index, and `search` never finds them. With history: false,
    /// a collection of readings or logs is stored once instead of three times.
    pub(super) search: Option<bool>,
    pub(super) fields: Vec<FieldDef>,
    pub(super) note: String,
}

/// Only the properties that appear are changed; `name` cannot be changed.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct FieldChange {
    pub(super) name: String,
    pub(super) title: Option<String>,
    #[serde(rename = "type")]
    pub(super) kind: Option<FieldType>,
    pub(super) required: Option<bool>,
    pub(super) unique: Option<bool>,
    pub(super) index: Option<bool>,
    pub(super) multiple: Option<bool>,
    /// A value sets the default; `null` removes it.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Option<Value>")]
    pub(super) default: Option<Option<Value>>,
    pub(super) options: Option<Vec<String>>,
    pub(super) target: Option<String>,
    /// false keeps a text field the same in every language (codes, names of things).
    pub(super) translate: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct UpdateCollection {
    pub(super) name: String,
    pub(super) title: Option<String>,
    /// Old form of `read`: true means public, false private.
    pub(super) public_read: Option<bool>,
    /// public, members, owner, private, or a condition (see create_collection).
    pub(super) read: Option<String>,
    /// none, members, public, or a condition (see create_collection).
    pub(super) create: Option<String>,
    /// Who may change a live record from the site: none, owner, members, or a condition (see create_collection).
    pub(super) update: Option<String>,
    /// Who may remove a live record from the site: none, owner, members, or a condition.
    pub(super) delete: Option<String>,
    /// Where each record's page lives, like "/news/{slug}" or "/products/{category.slug}/{slug}"; "" for the default.
    pub(super) url: Option<String>,
    /// In the site's other languages: "fallback" shows untranslated records in the default language, "hide" leaves them out.
    pub(super) untranslated: Option<crate::schema::Untranslated>,
    /// The admin nav's group; "" takes it out of its group.
    pub(super) group: Option<String>,
    /// Order in the admin nav, lowest first.
    pub(super) position: Option<i64>,
    /// true: list it in the 配置 folder of the surface that uses it (see create_collection); false: with its content.
    pub(super) config: Option<bool>,
    /// The collection's indexes over several fields, all of them (see create_collection); [] removes them.
    pub(super) indexes: Option<Vec<Vec<String>>>,
    /// false: no versions from now on (see create_collection); true: kept again.
    pub(super) history: Option<bool>,
    /// false: out of the full-text index (what it had there goes once this is published); true: back in.
    pub(super) search: Option<bool>,
    pub(super) add_fields: Option<Vec<FieldDef>>,
    pub(super) change_fields: Option<Vec<FieldChange>>,
    pub(super) remove_fields: Option<Vec<String>>,
    /// The order forms and lists show the fields in: the fields named come first, in this order, and the rest
    /// keep theirs after them. What records hold does not change.
    pub(super) order_fields: Option<Vec<String>>,
    /// Required when `remove_fields` would drop values: the number of records that hold them.
    pub(super) confirm: Option<i64>,
    pub(super) note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct DeleteCollection {
    pub(super) name: String,
    /// Required when the collection holds records: how many.
    pub(super) confirm: Option<i64>,
    pub(super) note: String,
}

/// (name, definition, status) of every collection that is not deleted.
pub(super) fn collections(conn: &Connection, only: Option<&str>) -> Result<Vec<(String, CollectionDef, &'static str)>, String> {
    let names: Vec<String> = match only {
        Some(n) => vec![n.to_string()],
        None => {
            let mut stmt = conn
                .prepare("SELECT name FROM collections WHERE deleted = 0 OR draft IS NOT NULL ORDER BY name")
                .map_err(|e| format!("读取集合失败：{e}"))?;
            let rows = stmt.query_map([], |r| r.get(0)).map_err(|e| format!("读取集合失败：{e}"))?;
            rows.collect::<Result<_, _>>().map_err(|e| format!("读取集合失败：{e}"))?
        }
    };
    let mut out = vec![];
    for name in names {
        if let Some((def, st)) = changes::collection_view(conn, &name)? {
            out.push((name, def, st));
        }
    }
    Ok(out)
}

pub(super) fn list_collections(conn: &Connection) -> Result<Value, String> {
    let mut out = vec![];
    for (name, def, status) in collections(conn, None)? {
        out.push(json!({ "name": def.name, "title": def.title, "single": def.single, "status": status,
            "record_count": changes::record_count(conn, &name)? }));
    }
    Ok(Value::Array(out))
}

pub(super) fn get_collection(conn: &Connection, a: NameArgs) -> Result<Value, String> {
    let (name, def, status) = collections(conn, Some(&a.name))?
        .pop()
        .ok_or_else(|| format!("集合“{}”不存在或已删除，请先用 list_collections 查看现有集合。", a.name))?;
    Ok(json!({ "definition": def, "status": status, "record_count": changes::record_count(conn, &name)? }))
}

/// Every relation target must be an existing, non-deleted collection, or the collection itself.
pub(super) fn check_targets(conn: &Connection, def: &CollectionDef) -> Result<(), String> {
    for f in def.fields.iter().filter(|f| f.kind == FieldType::Relation) {
        let t = f.target.as_deref().unwrap_or_default();
        let exists = t == def.name
            || conn
                .query_row("SELECT 1 FROM collections WHERE name = ?1 AND deleted = 0", [t], |_| Ok(()))
                .optional()
                .map_err(|e| format!("检查目标集合“{t}”失败：{e}"))?
                .is_some();
        if !exists {
            return Err(format!("关联字段“{}”的目标集合“{t}”不存在：请先创建它，或改成已有集合的名字。", f.name));
        }
    }
    Ok(())
}

pub(super) fn save_collection(conn: &Connection, actor: &Actor, def: &CollectionDef, note: &str) -> Result<Value, String> {
    crate::schema::check_def_in(conn, def)?;
    check_targets(conn, def)?;
    changes::save_definition(conn, actor, def, note)?;
    Ok(json!({ "name": def.name, "status": changes::collection_status(conn, &def.name)? }))
}

pub(super) fn create_collection(conn: &Connection, actor: &Actor, a: CreateCollection) -> Result<Value, String> {
    let note = check_note(&a.note)?;
    let def = CollectionDef {
        name: a.name,
        title: a.title,
        single: a.single,
        access: {
            let mut access = crate::schema::Access { update: crate::schema::kept_rule(a.update), delete: crate::schema::kept_rule(a.delete), ..Default::default() };
            access.set_read(a.read.as_deref().unwrap_or(if a.public_read { "public" } else { "private" }));
            access.set_create(a.create.as_deref().unwrap_or("none"));
            access
        },
        fields: a.fields,
        url: a.url.filter(|u| !u.trim().is_empty()),
        untranslated: a.untranslated,
        group: a.group.map(|g| g.trim().to_string()).filter(|g| !g.is_empty()),
        position: a.position,
        config: a.config.unwrap_or(false),
        indexes: a.indexes.unwrap_or_default(),
        // Only the exception is written down: a definition that says nothing keeps history and is searched.
        history: a.history.filter(|keep| !keep),
        search: a.search.filter(|searched| !searched),
    };
    let taken = conn
        .query_row("SELECT 1 FROM collections WHERE name = ?1", [&def.name], |_| Ok(()))
        .optional()
        .map_err(|e| format!("检查集合名“{}”失败：{e}", def.name))?;
    if taken.is_some() {
        if changes::collection_status(conn, &def.name)? == "deleted" {
            return Err(format!(
                "名字“{0}”属于一个已删除的集合，它的记录还保留着：要用回它，请对 collection:{0} 调用 list_versions 和 restore_version 把它恢复；否则换一个名字。",
                def.name
            ));
        }
        let pending = if changes::collection_status(conn, &def.name)? == "deleting" {
            format!("它正等待删除；对 collection:{} 调用 discard_draft 可以取消删除。", def.name)
        } else {
            "要修改它请用 update_collection。".to_string()
        };
        return Err(format!("集合“{}”已存在，请换一个名字。{pending}", def.name));
    }
    save_collection(conn, actor, &def, note)
}

pub(super) fn update_collection(conn: &Connection, actor: &Actor, a: UpdateCollection) -> Result<Value, String> {
    let note = check_note(&a.note)?;
    let mut def = changes::effective_def(conn, &a.name)?;
    if let Some(t) = a.title {
        def.title = t;
    }
    if let Some(p) = a.public_read {
        def.access.set_read(if p { "public" } else { "private" });
    }
    if let Some(r) = &a.read {
        def.access.set_read(r);
    }
    if let Some(c) = &a.create {
        def.access.set_create(c);
    }
    if a.update.is_some() {
        def.access.update = crate::schema::kept_rule(a.update);
    }
    if a.delete.is_some() {
        def.access.delete = crate::schema::kept_rule(a.delete);
    }
    if let Some(u) = a.url {
        def.url = Some(u.trim().to_string()).filter(|u| !u.is_empty());
    }
    if let Some(u) = a.untranslated {
        def.untranslated = Some(u);
    }
    if let Some(g) = a.group {
        def.group = Some(g.trim().to_string()).filter(|g| !g.is_empty());
    }
    if let Some(indexes) = a.indexes {
        def.indexes = indexes;
    }
    if let Some(keep) = a.history {
        def.history = (!keep).then_some(false);
    }
    if let Some(searched) = a.search {
        def.search = (!searched).then_some(false);
    }
    if let Some(p) = a.position {
        def.position = Some(p);
    }
    if let Some(c) = a.config {
        def.config = c;
    }
    for f in a.add_fields.unwrap_or_default() {
        if def.field(&f.name).is_some() {
            return Err(format!("字段“{}”已存在：不能重复添加，要修改请用 change_fields。", f.name));
        }
        def.fields.push(f);
    }
    for c in a.change_fields.unwrap_or_default() {
        let f = def
            .fields
            .iter_mut()
            .find(|f| f.name == c.name)
            .ok_or_else(|| format!("字段“{}”不存在：无法修改，请检查字段名。", c.name))?;
        if let Some(v) = c.title { f.title = v }
        if let Some(v) = c.kind {
            // A relation that becomes something else points nowhere any more: no parameter could say so.
            if v != FieldType::Relation && c.target.is_none() {
                f.target = None;
            }
            f.kind = v;
        }
        if let Some(v) = c.required { f.required = v }
        if let Some(v) = c.unique { f.unique = v }
        if let Some(v) = c.index { f.index = v }
        if let Some(v) = c.multiple { f.multiple = v }
        if let Some(v) = c.default { f.default = v }
        if let Some(v) = c.options { f.options = v }
        if let Some(v) = c.target { f.target = Some(v) }
        if let Some(v) = c.translate { f.translate = Some(v) }
    }
    let removed = a.remove_fields.unwrap_or_default();
    for n in &removed {
        let i = def
            .fields
            .iter()
            .position(|f| &f.name == n)
            .ok_or_else(|| format!("字段“{n}”不存在：无法删除，请检查字段名。"))?;
        def.fields.remove(i);
    }
    if let Some(order) = a.order_fields {
        let mut first = vec![];
        for (i, n) in order.iter().enumerate() {
            if order[..i].contains(n) {
                return Err(format!("order_fields 里字段“{n}”写了两次。"));
            }
            let at = def.fields.iter().position(|f| &f.name == n).ok_or_else(|| format!("字段“{n}”不存在：无法排序，请检查字段名。"))?;
            first.push(def.fields.remove(at));
        }
        first.append(&mut def.fields);
        def.fields = first;
    }
    // An index over a field that goes goes with it.
    def.indexes.retain(|fields| !fields.iter().any(|f| removed.contains(f)));
    let affected = changes::affected_by_removal(conn, &a.name, &removed)?;
    if affected > 0 && a.confirm != Some(affected) {
        return Err(format!(
            "删除字段 {} 会让 {affected} 条记录里已有的内容不再显示：确认要删，请加上参数 confirm: {affected}。内容不会被清除，把字段加回来就能恢复。",
            removed.join("、")
        ));
    }
    save_collection(conn, actor, &def, note)
}

pub(super) fn delete_collection(conn: &Connection, actor: &Actor, a: DeleteCollection) -> Result<Value, String> {
    let note = check_note(&a.note)?;
    changes::effective_def(conn, &a.name)?;
    let count = changes::record_count(conn, &a.name)?;
    if count > 0 && a.confirm != Some(count) {
        let fate = if changes::collection_status(conn, &a.name)? == "draft" {
            "这个集合从未发布，它和这些记录会被直接清除、无法恢复"
        } else {
            "发布删除后记录会保留，恢复集合就能找回"
        };
        return Err(format!("集合“{}”里有 {count} 条记录（{fate}）：确认要删除，请加上参数 confirm: {count}。", a.name));
    }
    changes::mark_deleted(conn, actor, &Target::Collection(a.name.clone()), note)?;
    // A never-published collection's row is gone, so its status is "deleted".
    let status = changes::collection_status(conn, &a.name)?;
    Ok(json!({ "name": a.name, "status": status }))
}
