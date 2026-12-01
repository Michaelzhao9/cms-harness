//! Record queries: one SQL builder serves both the live (published) and the draft view.
//! Field expressions are exactly what `field` gives (`json_extract(<column>,'$.<field>')` on SQLite) so that
//! expression indexes can match them.

use crate::schema::{normalize, project, valid_name, CollectionDef, FieldDef, FieldType};
use crate::db::{params_from_iter, Value as Sql, Connection, Engine};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Eq, Ne, Gt, Gte, Lt, Lte, Contains,
    /// One of a list.
    In,
    /// `true`: has no value; `false`: has one.
    Null,
}

/// What an object's two copies make it: a draft never published, a published one with a change or a deletion
/// waiting, or just published.
pub fn status(published: bool, draft: bool, draft_deleted: bool) -> &'static str {
    match (published, draft, draft_deleted) {
        (false, true, _) => "draft",
        (false, false, _) => "deleted",
        (true, _, true) => "deleting",
        (true, true, false) => "changed",
        (true, false, false) => "published",
    }
}

/// A record's state in the draft view, as `status` names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Status { Draft, Changed, Deleting, Published }

impl Status {
    /// The same rule as `status`, as SQL over the row's own columns.
    fn sql(self) -> &'static str {
        match self {
            Status::Draft => "(published IS NULL AND draft IS NOT NULL)",
            Status::Changed => "(published IS NOT NULL AND draft IS NOT NULL AND draft_deleted = 0)",
            Status::Deleting => "(published IS NOT NULL AND draft_deleted = 1)",
            Status::Published => "(published IS NOT NULL AND draft IS NULL AND draft_deleted = 0)",
        }
    }
}

#[derive(Clone, Default)]
pub struct Query {
    pub filters: Vec<(String, Op, Value)>,
    /// Keep only records in one of these states; empty keeps all.
    pub status: Vec<Status>,
    /// (field, descending)
    pub sort: Option<(String, bool)>,
    pub limit: i64,
    pub offset: i64,
    /// Only records this member owns (access rule `owner`).
    pub owner: Option<i64>,
    /// Only records with this text somewhere in them, whatever the field.
    // ponytail: a scan of the collection's documents (field names match too); the full-text index covers
    // published records only. Index drafts as well if lists of many thousands get slow.
    pub search: Option<String>,
    /// A read rule: only the records it lets this reader see (the live view only).
    pub rule: Option<crate::rules::Compiled>,
    /// Only these records (`feed`: the ones that changed).
    pub ids: Option<Vec<i64>>,
    /// Filter and sort by any field, not only indexed ones: the admin's own tools, which may read a whole
    /// collection. What the site asks stays on indexes.
    pub scan: bool,
}

pub struct Row {
    pub id: i64,
    pub status: &'static str,
    /// The fields the definition declares.
    pub doc: Value,
    /// The stored document, translations (`_i18n`) included.
    pub raw: Value,
    /// Raised by every change of the live copy (`store::VERSION_TRIGGER`).
    pub version: i64,
    /// When it last changed, `YYYY-MM-DD HH:MM:SS` in UTC.
    pub updated_at: String,
    /// The member who added it from the site: for the admin, never in what a reader gets.
    pub owner: Option<i64>,
}

impl Row {
    /// The record as a reader gets it: its fields, its id, its version and when it last changed (`_version`,
    /// `_updated_at`, in ISO 8601: no field name begins with `_`).
    pub fn item(self) -> Value {
        let mut item = self.doc;
        item["id"] = serde_json::json!(self.id);
        item["_version"] = serde_json::json!(self.version);
        item["_updated_at"] = serde_json::json!(iso(&self.updated_at));
        item
    }
}

/// `YYYY-MM-DD HH:MM:SS` (UTC, as the database writes it) in ISO 8601.
pub fn iso(at: &str) -> String {
    format!("{}Z", at.replacen(' ', "T", 1))
}

/// A JSON scalar as an SQL parameter; `None` for null, arrays and objects.
pub fn to_sql(v: &Value) -> Option<Sql> {
    match v {
        Value::String(s) => Some(Sql::Text(s.clone())),
        Value::Bool(b) => Some(Sql::Integer(*b as i64)),
        Value::Number(n) => Some(n.as_i64().map_or_else(|| Sql::Real(n.as_f64().unwrap_or(0.0)), Sql::Integer)),
        _ => None,
    }
}

/// `id`, or a declared field that has `index` or `unique` (with `any`, any declared field).
fn check_field(def: &CollectionDef, name: &str, any: bool) -> Result<(), String> {
    if name == "id" {
        return Ok(());
    }
    def.field(name).ok_or_else(|| format!("集合“{}”没有字段“{name}”：请检查字段名。", def.name))?;
    if any || def.indexed(name) {
        Ok(())
    } else {
        Err(format!("字段“{name}”没有设置 index 或 unique，也不在集合的 indexes 里，不能用于筛选或排序：请先在集合定义里给它加上 index。"))
    }
}

fn kind_of(v: &Value) -> &'static str {
    match v {
        Value::Null => "null", Value::Bool(_) => "布尔值", Value::Number(_) => "数字",
        Value::String(_) => "字符串", Value::Array(_) => "数组", Value::Object(_) => "对象",
    }
}

fn check_filter(def: &CollectionDef, field: &str, op: Op, v: &Value, any: bool) -> Result<(), String> {
    check_field(def, field, any)?;
    // A field of many values: has one (eq), has none of it (ne), has any of a list (in), has none at all (null).
    if let Some(f) = def.field(field).filter(|f| f.multiple) {
        if !matches!(op, Op::Eq | Op::Ne | Op::In | Op::Null) {
            return Err(format!("字段“{field}”有多个值：只能用 eq（含有这个值）、ne（不含）、in（含有其中任何一个）和 null（一个也没有）。"));
        }
        if op != Op::Null {
            let one = CollectionDef { fields: vec![FieldDef { multiple: false, ..f.clone() }], ..def.clone() };
            let list = match (op, v) {
                (Op::In, Value::Array(l)) if (1..=100).contains(&l.len()) => l.clone(),
                (Op::In, _) => return Err(format!("筛选字段“{field}”的 in 要写成 1 到 100 个值的数组，收到的是 {v}。")),
                (_, Value::Array(_)) => return Err(format!("筛选字段“{field}”写一个值，找含有它的记录；要找含有几个值之一的，用 in。")),
                _ => vec![v.clone()],
            };
            return list.iter().try_for_each(|one_value| check_filter(&one, field, Op::Eq, one_value, any));
        }
    }
    match (op, v) {
        (Op::Null, Value::Bool(_)) => return Ok(()),
        (Op::Null, _) => return Err(format!("筛选字段“{field}”的 null 要写 true（没有值的）或 false（有值的），收到的是 {v}。")),
        (Op::In, Value::Array(list)) if (1..=100).contains(&list.len()) => {
            return list.iter().try_for_each(|one| check_filter(def, field, Op::Eq, one, any));
        }
        (Op::In, _) => return Err(format!("筛选字段“{field}”的 in 要写成 1 到 100 个值的数组，收到的是 {v}。")),
        _ => {}
    }
    let f = def.field(field);
    let (want, ok) = match f.map(|f| f.kind) {
        None | Some(FieldType::Relation) => ("整数", v.as_i64().is_some()),
        Some(FieldType::Number) => ("数字", v.is_number()),
        Some(FieldType::Boolean) => ("布尔值", v.is_boolean()),
        Some(_) => ("字符串", v.is_string()),
    };
    if !ok {
        return Err(format!(
            "筛选字段“{field}”的值 {v} 类型不对：它需要{want}，收到的是{}。",
            kind_of(v)
        ));
    }
    if let Some(f) = f.filter(|f| matches!(f.kind, FieldType::Date | FieldType::Select)) {
        // reuse the record validator on a one-field definition so dates and options are judged the same way
        let one = CollectionDef { name: def.name.clone(), title: String::new(), single: false, access: Default::default(),
            fields: vec![FieldDef { required: false, ..f.clone() }], url: None, untranslated: None, group: None, position: None, config: false, indexes: vec![], history: None, search: None };
        normalize(&one, &Value::Null, &serde_json::json!({ field: v }))
            .map_err(|e| format!("筛选字段“{field}”的值不合法：{e}"))?;
    }
    if op == Op::Contains && f.map(|f| f.kind) != Some(FieldType::Text) {
        return Err(format!("字段“{field}”不能用 contains：它只能用于 text 字段，且值必须是字符串。"));
    }
    Ok(())
}

/// A filter as the site and functions write it: on indexed fields only.
pub fn parse_filter(def: &CollectionDef, filter: &Value) -> Result<Vec<(String, Op, Value)>, String> {
    parse_filter_in(def, filter, false)
}

/// `parse_filter`; with `any`, on any declared field (see `Query::scan`).
pub fn parse_filter_in(def: &CollectionDef, filter: &Value, any: bool) -> Result<Vec<(String, Op, Value)>, String> {
    let obj = filter.as_object().ok_or("filter 必须是 JSON 对象：形如 {\"字段名\": 值} 或 {\"字段名\": {\"gte\": 值}}。")?;
    let mut out = vec![];
    for (field, v) in obj {
        let ops: Vec<(&str, &Value)> = match v {
            Value::Object(m) => m.iter().map(|(k, v)| (k.as_str(), v)).collect(),
            _ => vec![("eq", v)],
        };
        if ops.is_empty() {
            return Err(format!("筛选字段“{field}”没有给出任何运算符：请写成 {{\"{field}\": {{\"gte\": 值}}}} 或直接写值。"));
        }
        for (name, val) in ops {
            let op = match name {
                "eq" => Op::Eq, "ne" => Op::Ne, "gt" => Op::Gt, "gte" => Op::Gte,
                "lt" => Op::Lt, "lte" => Op::Lte, "contains" => Op::Contains, "in" => Op::In, "null" => Op::Null,
                _ => return Err(format!("筛选字段“{field}”用了未知的运算符“{name}”：可用的有 eq、ne、gt、gte、lt、lte、contains、in、null。")),
            };
            check_filter(def, field, op, val, any)?;
            out.push((field.clone(), op, val.clone()));
        }
    }
    Ok(out)
}

/// What a field's value is compared as. SQLite's `json_extract` hands over a number, a text or NULL and compares
/// by what it got; Postgres must be told, and is told from the field's declared type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A number, or a relation's record id.
    Number,
    /// True and false, which are 1 and 0 as SQLite reads them.
    Truth,
    /// Everything else, a list included (as its JSON).
    Text,
}

impl Kind {
    pub fn of(f: &FieldDef) -> Kind {
        match f.kind {
            _ if f.multiple => Kind::Text,
            FieldType::Number | FieldType::Relation => Kind::Number,
            FieldType::Boolean => Kind::Truth,
            _ => Kind::Text,
        }
    }

    /// A piece of text only this kind's index has in its definition, as the engine words it. (SQLite's index is
    /// the same whatever the kind.)
    pub fn mark(self, engine: Engine) -> &'static str {
        match (engine, self) {
            (Engine::Sqlite, _) => "",
            (Engine::Postgres, Kind::Number) => "::numeric",
            (Engine::Postgres, Kind::Truth) => "'true'",
            (Engine::Postgres, Kind::Text) => "COLLATE",
        }
    }
}

/// Field `name` of the JSON document in `col`, as SQL to compare, sort, group or index by. The one place that
/// knows how each engine reads a document.
/// - SQLite: `json_extract`, whose value carries its own type.
/// - Postgres: a number (NULL when the document holds something else there, where a bare cast would fail the
///   whole query), 1 or 0, or text compared byte by byte as SQLite compares it. Read as `json`, not `jsonb`: a
///   list then comes out as the text it was stored as, which is what `json_extract` gives.
pub fn field(engine: Engine, col: &str, name: &str, kind: Kind) -> String {
    match (engine, kind) {
        (Engine::Sqlite, _) => format!("json_extract({col},'$.{name}')"),
        (Engine::Postgres, Kind::Number) => format!("(CASE WHEN json_typeof(({col})::json->'{name}') = 'number' THEN (({col})::json->>'{name}')::numeric END)"),
        (Engine::Postgres, Kind::Truth) => format!("(CASE ({col})::json->>'{name}' WHEN 'true' THEN 1 WHEN 'false' THEN 0 END)"),
        (Engine::Postgres, Kind::Text) => format!("((({col})::json->>'{name}') COLLATE \"C\")"),
    }
}

/// The name a field's index goes by (`field:draft` for the one over drafts): `hc:<collection>:<field>`. Postgres
/// keeps 63 bytes of a name, so a longer one is cut and ends in a few digits of its own hash: still its own, the
/// same every time and on both engines, and still starting `hc:<collection>:`. (A database from before has the
/// long names: `changes::sync_all_indexes` makes its indexes again under these when the server starts.)
pub fn index_name(collection: &str, field: &str) -> String {
    use sha2::{Digest, Sha256};
    let name = format!("hc:{collection}:{field}");
    if name.len() <= 63 {
        return name;
    }
    // Names are ASCII (`valid_name`), so any byte is a place to cut.
    format!("{}~{}", &name[..54], &hex::encode(Sha256::digest(&name))[..8])
}

/// What a field's index is declared on: `field` of the live document. On Postgres in the order lists are sorted in
/// (nothing first), so a sorted list can be read along the index in either direction.
pub fn indexed(engine: Engine, name: &str, kind: Kind) -> String {
    let on = field(engine, "published", name, kind);
    match engine {
        Engine::Sqlite => on,
        Engine::Postgres => format!("{on} NULLS FIRST"),
    }
}

fn expr(engine: Engine, def: &CollectionDef, field_name: &str, col: &str) -> Result<String, String> {
    if field_name == "id" {
        return Ok("id".into());
    }
    if !valid_name(field_name) {
        return Err(format!("字段名“{field_name}”不合法，不能用于查询。"));
    }
    Ok(field(engine, col, field_name, def.field(field_name).map_or(Kind::Text, Kind::of)))
}

/// A condition on a field of many values (a list in the document), checked by `check_filter`: whether the list has
/// `v` (eq), has not (ne), has any of `v` (in), or is empty (null: true).
fn many(engine: Engine, col: &str, f: &FieldDef, op: Op, v: &Value, params: &mut Vec<Sql>) -> String {
    let name = &f.name;
    let values: Vec<&Value> = match v {
        Value::Array(l) => l.iter().collect(),
        one => vec![one],
    };
    match engine {
        Engine::Sqlite => {
            let list = format!("json_each({col}, '$.{name}')");
            let empty = format!("(CASE json_type({col}, '$.{name}') WHEN 'array' THEN json_array_length({col}, '$.{name}') = 0 ELSE 1 END)");
            let marks = vec!["?"; values.len()].join(", ");
            let has = format!("EXISTS (SELECT 1 FROM {list} WHERE value IN ({marks}))");
            match op {
                Op::Null if v == &Value::Bool(true) => return empty,
                Op::Null => return format!("NOT {empty}"),
                _ => {}
            }
            params.extend(values.iter().map(|one| to_sql(one).expect("checked by check_filter")));
            if op == Op::Ne { format!("NOT {has}") } else { has }
        }
        Engine::Postgres => {
            let list = format!("(({col})::jsonb->'{name}')");
            let empty = format!("(CASE jsonb_typeof({list}) WHEN 'array' THEN jsonb_array_length({list}) = 0 ELSE true END)");
            let cast = if matches!(f.kind, FieldType::Relation) { "bigint" } else { "text" };
            match op {
                Op::Null if v == &Value::Bool(true) => return empty,
                Op::Null => return format!("NOT {empty}"),
                _ => {}
            }
            let any = values.iter().map(|_| format!("coalesce({list} @> to_jsonb(?::{cast}), false)")).collect::<Vec<_>>().join(" OR ");
            params.extend(values.iter().map(|one| to_sql(one).expect("checked by check_filter")));
            if op == Op::Ne { format!("NOT ({any})") } else { format!("({any})") }
        }
    }
}

/// (column, WHERE clause, parameters) shared by the page query and the count query.
fn build(engine: Engine, def: &CollectionDef, q: &Query, live: bool) -> Result<(&'static str, String, Vec<Sql>), String> {
    if !valid_name(&def.name) {
        return Err(format!("集合名“{}”不合法，不能用于查询。", def.name));
    }
    let col = if live { "published" } else { "coalesce(draft, published)" };
    let mut wh = format!("collection = '{}'", def.name);
    // A comparison with a field is never true of a record that is not live. Where a filter makes one, the test
    // for being live is left out: with it, counting through the field's index opens every record it counts.
    // (Having no value is true of one, so `null` is no such comparison; nor is `ne` on a field of many values,
    // which a record without the list does not have either.)
    let lacks = |f: &str, op: Op| op == Op::Null || (op == Op::Ne && def.field(f).is_some_and(|d| d.multiple));
    if !(live && q.filters.iter().any(|(f, op, _)| f != "id" && !lacks(f, *op))) {
        wh.push_str(&format!(" AND {col} IS NOT NULL"));
    }
    let mut params = vec![];
    let like = engine.like();
    for (field, op, v) in &q.filters {
        check_filter(def, field, *op, v, q.scan)?;
        let fd = def.field(field);
        if let Some(f) = fd.filter(|f| f.multiple) {
            wh.push_str(&format!(" AND {}", many(engine, col, f, *op, v, &mut params)));
            continue;
        }
        let e = expr(engine, def, field, col)?;
        let text = fd.is_some_and(|f| Kind::of(f) == Kind::Text);
        match (op, v) {
            // Text that is blank is not filled in either.
            (Op::Null, v) if text => {
                let trim = if engine == Engine::Postgres { "btrim" } else { "trim" };
                wh.push_str(&if v == &Value::Bool(true) { format!(" AND ({e} IS NULL OR {trim}({e}) = '')") } else { format!(" AND ({e} IS NOT NULL AND {trim}({e}) <> '')") });
                continue;
            }
            (Op::Null, v) => {
                wh.push_str(&format!(" AND {e} IS {}NULL", if v == &Value::Bool(true) { "" } else { "NOT " }));
                continue;
            }
            (Op::In, Value::Array(list)) => {
                wh.push_str(&format!(" AND {e} IN ({})", vec!["?"; list.len()].join(", ")));
                params.extend(list.iter().map(|one| to_sql(one).expect("checked by check_filter")));
                continue;
            }
            _ => {}
        }
        let mut p = to_sql(v).expect("checked by check_filter");
        let sql = match op {
            Op::Eq => "=", Op::Ne => "!=", Op::Gt => ">", Op::Gte => ">=", Op::Lt => "<", Op::Lte => "<=",
            Op::In | Op::Null => unreachable!("written above"),
            Op::Contains => {
                if let Sql::Text(s) = &p {
                    p = Sql::Text(format!("%{}%", s.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")));
                }
                like
            }
        };
        wh.push_str(&format!(" AND {e} {sql} ?{}", if *op == Op::Contains { " ESCAPE '\\'" } else { "" }));
        params.push(p);
    }
    if let Some(ids) = &q.ids {
        // Whole numbers, written in: a list of them as values would need one placeholder each.
        let list: Vec<String> = ids.iter().map(i64::to_string).collect();
        wh.push_str(&if list.is_empty() { " AND 1 = 0".to_string() } else { format!(" AND id IN ({})", list.join(", ")) });
    }
    if let Some(owner) = q.owner {
        wh.push_str(" AND owner = ?");
        params.push(Sql::Integer(owner));
    }
    if let Some(text) = q.search.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        wh.push_str(&format!(" AND {col} {like} ? ESCAPE '\\'"));
        params.push(Sql::Text(format!("%{}%", text.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"))));
    }
    if !q.status.is_empty() {
        wh.push_str(&format!(" AND ({})", q.status.iter().map(|s| s.sql()).collect::<Vec<_>>().join(" OR ")));
    }
    // Last: the rule's own `?1…?n` become the numbers after everything bound so far, and what is bound after
    // this (limit, offset) follows on from them.
    if let Some(rule) = &q.rule {
        let base = params.len();
        let (mut sql, mut chars) = (String::new(), rule.sql.chars().peekable());
        while let Some(c) = chars.next() {
            sql.push(c);
            if c == '?' {
                let mut n = String::new();
                while let Some(d) = chars.peek().filter(|d| d.is_ascii_digit()) {
                    n.push(*d);
                    chars.next();
                }
                sql.push_str(&(base + n.parse::<usize>().unwrap_or(0)).to_string());
            }
        }
        wh.push_str(&format!(" AND (({sql}) IS TRUE)"));
        params.extend(rule.params.iter().cloned());
    }
    Ok((col, wh, params))
}

/// The index the live view is pinned to: SQLite otherwise prefers `records_collection`. (Postgres chooses for
/// itself and takes no such hint.) The best is one of the collection's `indexes` whose leading fields the list
/// compares for equality, and whose next one it filters or sorts by. Else a field's own: the first compared for
/// equality, else the first filtered, else the sorted one.
/// A count has no order: `sorted` is false for it, so a sort alone does not send it through an index, where it
/// would open every record of the collection to see that it is live.
fn pinned(engine: Engine, def: &CollectionDef, q: &Query, live: bool, sorted: bool) -> Option<String> {
    if engine != Engine::Sqlite || !live {
        return None;
    }
    let equal = |f: &str| q.filters.iter().any(|(g, op, _)| g == f && *op == Op::Eq);
    let sort = q.sort.as_ref().filter(|_| sorted).map(|s| s.0.as_str());
    let then = |f: &str| q.filters.iter().any(|(g, op, _)| g == f && *op != Op::Contains) || sort == Some(f);
    // How well each fits: the fields it is read along for equality, twice over, and one more for what follows.
    let fit = |fields: &[String]| {
        let lead = fields.iter().take_while(|f| equal(f)).count();
        let next = fields.get(lead).is_some_and(|f| then(f));
        if lead == 0 || (lead == 1 && !next) { 0 } else { 2 * lead + usize::from(next) }
    };
    if let Some(best) = def.indexes.iter().filter(|i| fit(i) > 0).max_by_key(|i| fit(i)) {
        return Some(index_name(&def.name, &best.join("+")));
    }
    let own = |f: &&String| f.as_str() != "id" && def.field(f).is_some_and(|d| d.index || d.unique);
    let filtered = || q.filters.iter().map(|f| &f.0);
    filtered()
        .filter(|f| equal(f))
        .find(own)
        .or_else(|| filtered().find(own))
        .map(|f| index_name(&def.name, f))
        .or_else(|| sort.filter(|f| *f != "id" && def.field(f).is_some_and(|d| d.index || d.unique)).map(|f| index_name(&def.name, f)))
}

/// `records`, pinned to `index` when there is one.
fn from(index: Option<&str>) -> String {
    index.map_or_else(|| "records".into(), |i| format!("records INDEXED BY \"{i}\""))
}

/// The page query and its parameters (limit and offset last). Fails only on filters or sorts the definition does not allow.
fn page_sql(engine: Engine, def: &CollectionDef, q: &Query, live: bool, index: Option<&str>) -> Result<(String, Vec<Sql>), String> {
    let (col, wh, mut params) = build(engine, def, q, live)?;
    let order = match &q.sort {
        None => "id DESC".to_string(),
        Some((f, desc)) => {
            check_field(def, f, q.scan)?;
            // Records without the field come first going up and last going down, as SQLite has it unasked.
            let d = match (engine, *desc) {
                (Engine::Sqlite, false) => "ASC",
                (Engine::Sqlite, true) => "DESC",
                (Engine::Postgres, false) => "ASC NULLS FIRST",
                (Engine::Postgres, true) => "DESC NULLS LAST",
            };
            format!("{} {d}, id {}", expr(engine, def, f, col)?, if *desc { "DESC" } else { "ASC" })
        }
    };
    params.push(Sql::Integer(q.limit));
    params.push(Sql::Integer(q.offset));
    Ok((
        format!("SELECT id, published IS NOT NULL, draft IS NOT NULL, draft_deleted, {col}, version, updated_at, owner FROM {} WHERE {wh} ORDER BY {order} LIMIT ? OFFSET ?", from(index)),
        params,
    ))
}

/// The SQL of the live view's page, as `run` would ask it without knowing which index to use. Panics if the query
/// was not checked (`parse_params` / `parse_filter` do that).
pub fn live_sql(engine: Engine, def: &CollectionDef, q: &Query) -> (String, Vec<Sql>) {
    page_sql(engine, def, q, true, pinned(engine, def, q, true, true).as_deref()).expect("query was checked against the definition")
}

/// The statement that counts what `q` matches, whatever its sort, limit and offset.
fn count_sql(engine: Engine, def: &CollectionDef, q: &Query, live: bool, index: Option<&str>) -> Result<(String, Vec<Sql>), String> {
    let (_, wh, params) = build(engine, def, q, live)?;
    Ok((format!("SELECT count(*) FROM {} WHERE {wh}", from(index)), params))
}

/// The SQL that counts the live view, likewise. Panics like `live_sql`.
pub fn live_count_sql(engine: Engine, def: &CollectionDef, q: &Query) -> (String, Vec<Sql>) {
    count_sql(engine, def, q, true, pinned(engine, def, q, true, false).as_deref()).expect("query was checked against the definition")
}

/// A field's index is made at publish, and a trial run asks the live view through a draft's definition: the
/// index is named only once it is there.
// ponytail: one schema lookup per pinned query; remember the made indexes per publish if it shows in a profile.
fn made(conn: &Connection, index: Option<String>) -> Option<String> {
    index.filter(|i| conn.has_index(i))
}

/// One page of what `q` matches, and how many records match in all.
pub fn run(conn: &Connection, def: &CollectionDef, q: &Query, live: bool) -> Result<(Vec<Row>, i64), String> {
    let rows = rows(conn, def, q, live)?;
    // A page that is not full is the end of the list: nothing is left to count.
    if (rows.len() as i64) < q.limit && (q.offset == 0 || !rows.is_empty()) {
        let total = q.offset + rows.len() as i64;
        return Ok((rows, total));
    }
    let engine = conn.engine();
    let (count, params) = count_sql(engine, def, q, live, made(conn, pinned(engine, def, q, live, false)).as_deref())?;
    let total: i64 = conn.query_row(&count, params_from_iter(&params), |r| r.get(0)).map_err(|e| format!("查询集合“{}”失败：{e}", def.name))?;
    Ok((rows, total))
}

/// One page of what `q` matches, and whether more match after it: no count, so a list of a large collection costs
/// what its page costs. (One record more than the page is read to know.)
pub fn page(conn: &Connection, def: &CollectionDef, q: &Query, live: bool) -> Result<(Vec<Row>, bool), String> {
    check_page(q)?;
    let one_more = Query { limit: q.limit + 1, ..q.clone() };
    let mut rows = rows_unchecked(conn, def, &one_more, live)?;
    let more = rows.len() as i64 > q.limit;
    rows.truncate(q.limit as usize);
    Ok((rows, more))
}

/// One page of what `q` matches, for callers that do not need the total.
pub fn rows(conn: &Connection, def: &CollectionDef, q: &Query, live: bool) -> Result<Vec<Row>, String> {
    check_page(q)?;
    rows_unchecked(conn, def, q, live)
}

fn rows_unchecked(conn: &Connection, def: &CollectionDef, q: &Query, live: bool) -> Result<Vec<Row>, String> {
    let engine = conn.engine();
    let index = made(conn, pinned(engine, def, q, live, true));
    let (sql, page_params) = page_sql(engine, def, q, live, index.as_deref())?;
    let err = |e: crate::db::Error| format!("查询集合“{}”失败：{e}", def.name);
    let mut stmt = conn.prepare(&sql).map_err(err)?;
    let rows = stmt
        .query_map(params_from_iter(&page_params), |r| {
            Ok(((r.get::<_, i64>(0)?, r.get::<_, bool>(1)?, r.get::<_, bool>(2)?, r.get::<_, bool>(3)?, r.get::<_, String>(4)?), (r.get::<_, i64>(5)?, r.get::<_, String>(6)?, r.get::<_, Option<i64>>(7)?)))
        })
        .map_err(err)?;
    let mut out = vec![];
    for r in rows {
        let ((id, p, d, dd, doc), (version, updated_at, owner)) = r.map_err(err)?;
        let doc: Value = serde_json::from_str(&doc).map_err(|e| format!("记录 {id} 的内容已损坏：{e}"))?;
        out.push(Row { id, status: status(p, d, dd), doc: project(def, &doc), raw: doc, version, updated_at, owner });
    }
    Ok(out)
}

/// What to add up over the records a query matches.
#[derive(Default)]
pub struct Totals {
    /// One line per value of this field instead of one line in all.
    pub group_by: Option<String>,
    pub sum: Vec<String>,
    pub avg: Vec<String>,
    pub min: Vec<String>,
    pub max: Vec<String>,
    /// How many groups one answer lists (`GROUPS` when left out) and how many it skips first.
    pub group_limit: Option<usize>,
    pub group_offset: Option<usize>,
}

/// Groups one answer lists unless asked for more, and the most it may be asked for. An answer always says how
/// many groups there are (`group_total`), so a list cut short is never taken for the whole.
const GROUPS: usize = 100;
const MAX_GROUPS: usize = 1000;

/// How many records `q` matches and the sums, averages, smallest and largest of the number fields asked for,
/// in all or by group: `{count, sum: {field: n}, …}` or `{count, group_total, groups: [{value, count, sum: {…}}, …]}`.
/// `q`'s sort, limit and offset play no part.
pub fn totals(conn: &Connection, def: &CollectionDef, q: &Query, live: bool, t: &Totals) -> Result<Value, String> {
    let engine = conn.engine();
    let (col, wh, params) = build(engine, def, q, live)?;
    let number = |name: &String, what: &str| match def.field(name).map(|f| (f.kind, f.multiple)) {
        Some((FieldType::Number, false)) => expr(engine, def, name, col),
        Some(_) => Err(format!("字段“{name}”不是数字，不能{what}：只有 number 类型的字段可以。")),
        None => Err(format!("集合“{}”没有字段“{name}”：请检查字段名。", def.name)),
    };
    // (the JSON key it goes under, the field, the SQL)
    let mut wanted: Vec<(&str, &String, String)> = vec![];
    for (key, func, what, names) in [("sum", "total", "求和", &t.sum), ("avg", "avg", "求平均", &t.avg), ("min", "min", "取最小值", &t.min), ("max", "max", "取最大值", &t.max)] {
        for name in names {
            wanted.push((key, name, format!("{func}({})", number(name, what)?)));
        }
    }
    // `created:day` (`:month`, `:year`): a date field by the day, month or year it falls in.
    let by_part = t.group_by.as_deref().and_then(|g| g.split_once(':')).and_then(|(name, part)| {
        let len = match part { "day" => 10, "month" => 7, "year" => 4, _ => return None };
        Some((name.to_string(), len))
    });
    if let Some((name, len)) = &by_part {
        if !def.field(name).is_some_and(|f| f.kind == FieldType::Date && !f.multiple) {
            return Err(format!("“{name}:…”只能用在日期字段上：按天写 字段:day，按月 字段:month，按年 字段:year。"));
        }
        let _ = len;
    }
    let group = match &t.group_by {
        Some(_) if by_part.is_some() => by_part.as_ref().map(|(name, len)| Ok::<_, String>((format!("substr({}, 1, {len})", expr(engine, def, name, col)?), Kind::Text))).transpose()?,
        Some(name) if def.field(name).is_some_and(|f| !f.multiple) => Some((expr(engine, def, name, col)?, def.field(name).map_or(Kind::Text, Kind::of))),
        Some(name) if def.field(name).is_some() => return Err(format!("字段“{name}”一条记录里有多个值，不能用来分组。")),
        Some(name) => return Err(format!("集合“{}”没有字段“{name}”：请检查字段名。", def.name)),
        None => None,
    };
    let err = |e: crate::db::Error| format!("汇总集合“{}”失败：{e}", def.name);
    let picks: String = wanted.iter().map(|(_, _, sql)| format!(", {sql}")).collect();
    let line = |r: &crate::db::Row, at: usize| -> crate::db::Result<Value> {
        let mut out = serde_json::Map::new();
        for (i, (key, name, _)) in wanted.iter().enumerate() {
            let v: Option<f64> = r.get(at + i)?;
            out.entry(key.to_string()).or_insert_with(|| serde_json::json!({}))[name.as_str()] = serde_json::json!(v);
        }
        Ok(Value::Object(out))
    };
    let Some((group, kind)) = group else {
        let sql = format!("SELECT count(*){picks} FROM records WHERE {wh}");
        return conn
            .query_row(&sql, params_from_iter(&params), |r| {
                let mut out = line(r, 1)?;
                out["count"] = serde_json::json!(r.get::<_, i64>(0)?);
                Ok(out)
            })
            .map_err(err);
    };
    let (limit, offset) = (t.group_limit.unwrap_or(GROUPS), t.group_offset.unwrap_or(0));
    if !(1..=MAX_GROUPS).contains(&limit) {
        return Err(format!("group_limit 必须在 1 到 {MAX_GROUPS} 之间，收到 {limit}：一次列不完的组用 group_offset 接着取。"));
    }
    let count: i64 = conn.query_row(&format!("SELECT count(*) FROM records WHERE {wh}"), params_from_iter(&params), |r| r.get(0)).map_err(err)?;
    // Records without the field are the first of the groups of one size, as SQLite sorts them unasked.
    let nulls = match engine {
        Engine::Sqlite => "",
        Engine::Postgres => " NULLS FIRST",
    };
    let sql = format!("SELECT {group}, count(*){picks} FROM records WHERE {wh} GROUP BY 1 ORDER BY 2 DESC, 1{nulls} LIMIT {limit} OFFSET {offset}");
    let mut st = conn.prepare(&sql).map_err(err)?;
    let groups = st
        .query_map(params_from_iter(&params), |r| {
            let mut out = line(r, 2)?;
            out["value"] = match (r.get_ref(0)?, kind) {
                (Sql::Null, _) => Value::Null,
                (Sql::Integer(n), _) => serde_json::json!(n),
                (Sql::Real(n), _) => serde_json::json!(n),
                // Postgres sends every value as text: a number is read back as one.
                (Sql::Text(t), Kind::Number | Kind::Truth) if engine == Engine::Postgres => t.parse::<i64>().map(Value::from).unwrap_or_else(|_| serde_json::json!(t.parse::<f64>().ok())),
                (Sql::Text(t), _) => serde_json::json!(t),
                (Sql::Blob(_), _) => Value::Null,
            };
            out["count"] = serde_json::json!(r.get::<_, i64>(1)?);
            Ok(out)
        })
        .map_err(err)?
        .collect::<Result<Vec<Value>, _>>()
        .map_err(err)?;
    // Every group is on this page when it starts at the first and is not full; otherwise they are counted.
    let group_total = if offset == 0 && groups.len() < limit {
        groups.len() as i64
    } else {
        conn.query_row(&format!("SELECT count(*) FROM (SELECT {group} FROM records WHERE {wh} GROUP BY 1) AS g"), params_from_iter(&params), |r| r.get(0)).map_err(err)?
    };
    Ok(serde_json::json!({ "count": count, "group_total": group_total, "groups": groups }))
}

fn check_page(q: &Query) -> Result<(), String> {
    if !(1..=100).contains(&q.limit) {
        return Err(format!("limit 必须在 1 到 100 之间，收到 {}：请调整后重试。", q.limit));
    }
    if q.offset < 0 {
        return Err(format!("offset 不能小于 0，收到 {}：请传 0 或更大的数。", q.offset));
    }
    Ok(())
}

/// Query-string parameters to a checked `Query` plus the `expand` field names.
/// `field=v` is equality, `field__ne|gt|gte|lt|lte|contains=v` the other operators; values are read by field type.
pub fn parse_params(def: &CollectionDef, params: &[(String, String)]) -> Result<(Query, Vec<String>), String> {
    let mut q = Query { limit: 20, ..Default::default() };
    let mut expand = vec![];
    let int = |name: &str, v: &str| v.parse::<i64>().map_err(|_| format!("参数“{name}”必须是整数，收到“{v}”：请改成数字。"));
    for (name, v) in params {
        match name.as_str() {
            "limit" => q.limit = int(name, v)?,
            "offset" => q.offset = int(name, v)?,
            "sort" => q.sort = Some(match v.strip_prefix('-') { Some(f) => (f.to_string(), true), None => (v.clone(), false) }),
            "expand" => {
                for f in v.split(',').filter(|f| !f.is_empty()) {
                    if def.field(f).map(|d| d.kind) != Some(FieldType::Relation) {
                        return Err(format!("expand 的字段“{f}”不是集合“{}”的 relation 字段：只能展开关系字段。", def.name));
                    }
                    // Once, however often it is named: each name is a query for every record of the page.
                    if !expand.iter().any(|e| e == f) {
                        expand.push(f.to_string());
                    }
                }
            }
            _ => {
                let (field, op) = match name.rsplit_once("__") {
                    Some((f, o)) if def.field(name).is_none() => {
                        let op = match o {
                            "ne" => Op::Ne, "gt" => Op::Gt, "gte" => Op::Gte, "lt" => Op::Lt, "lte" => Op::Lte, "contains" => Op::Contains,
                            _ => return Err(format!("参数“{name}”的运算符“{o}”未知：可用的有 ne、gt、gte、lt、lte、contains。")),
                        };
                        (f, op)
                    }
                    _ => (name.as_str(), Op::Eq),
                };
                let val = match def.field(field).map(|f| f.kind) {
                    None if field == "id" => Value::from(int(name, v)?),
                    Some(FieldType::Relation) => Value::from(int(name, v)?),
                    Some(FieldType::Number) => v.parse::<i64>().map(Value::from)
                        .or_else(|_| v.parse::<f64>().ok().and_then(serde_json::Number::from_f64).map(Value::Number).ok_or(()))
                        .map_err(|_| format!("参数“{name}”必须是数字，收到“{v}”：请改成数字。"))?,
                    Some(FieldType::Boolean) => match v.as_str() {
                        "true" => Value::Bool(true),
                        "false" => Value::Bool(false),
                        _ => return Err(format!("参数“{name}”必须是 true 或 false，收到“{v}”。")),
                    },
                    _ => Value::String(v.clone()),
                };
                check_filter(def, field, op, &val, false)?;
                q.filters.push((field.to_string(), op, val));
            }
        }
    }
    check_page(&q)?;
    if let Some((f, _)) = &q.sort {
        check_field(def, f, false)?;
    }
    Ok((q, expand))
}
