//! Access rules: who may change or remove a record from the site. A rule is one of four words (`public`,
//! `members`, `owner`, `none`) or a small expression over the record, the member and what the request would write:
//!
//! ```text
//! record.owner == member.id and data.stars == record.stars
//! ```
//!
//! `record.<field>`, `record.id`, `record.owner`; `member` (logged in), `member.id`, `member.email`, `member.name`;
//! `data.<field>`; numbers, 'text', true, false, null; `== != < <= > >=`; `and or not` (also `&& || !`); brackets.
//!
//! A rule is compiled to one SQL expression and decided by the database, so the same text can later filter a
//! list. Everything from outside (text in the rule, the member, the data) reaches SQL as a bound value. Unknown
//! is never allowed: a visitor has no id, so `record.owner == member.id` is not true for a record nobody owns.

use crate::members::Member;
use crate::schema::CollectionDef;
use crate::db::{params_from_iter, Value as Sql, Connection, Engine, OptionalExtension};
use crate::query::Kind;
use serde_json::Value;

pub const MAX_LEN: usize = 500;

const PATHS: &str = "record.字段、record.id、record.owner、data.字段、member、member.id、member.email、member.name、member.属性";

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Word(String),
    Num(String),
    Text(String),
    /// An operator or bracket, as written.
    Sym(&'static str),
}

impl Tok {
    fn shown(&self) -> String {
        match self {
            Tok::Word(w) => w.clone(),
            Tok::Num(n) => n.clone(),
            Tok::Text(t) => format!("'{t}'"),
            Tok::Sym(s) => s.to_string(),
        }
    }
}

const SYMS: [&str; 13] = ["==", "!=", "<=", ">=", "&&", "||", "<", ">", "=", "!", "(", ")", "."];

fn tokens(src: &str) -> Result<Vec<Tok>, String> {
    let chars: Vec<char> = src.chars().collect();
    let mut out = vec![];
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
        } else if c.is_ascii_alphabetic() || c == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            out.push(Tok::Word(chars[start..i].iter().collect()));
        } else if c.is_ascii_digit() || (c == '-' && chars.get(i + 1).is_some_and(char::is_ascii_digit)) {
            let start = i;
            i += 1;
            while i < chars.len() && (chars[i].is_ascii_digit() || (chars[i] == '.' && chars.get(i + 1).is_some_and(char::is_ascii_digit))) {
                i += 1;
            }
            out.push(Tok::Num(chars[start..i].iter().collect()));
        } else if c == '\'' || c == '"' {
            let mut text = String::new();
            i += 1;
            loop {
                match chars.get(i) {
                    None => return Err(format!("引号 {c} 没有闭合。")),
                    Some(&q) if q == c => break,
                    Some('\\') if chars.get(i + 1).is_some() => {
                        text.push(chars[i + 1]);
                        i += 2;
                    }
                    Some(&ch) => {
                        text.push(ch);
                        i += 1;
                    }
                }
            }
            i += 1;
            out.push(Tok::Text(text));
        } else {
            let rest: String = chars[i..chars.len().min(i + 2)].iter().collect();
            let Some(sym) = SYMS.iter().find(|s| rest.starts_with(**s)) else {
                return Err(format!("规则里有不认识的字符“{c}”。"));
            };
            out.push(Tok::Sym(sym));
            i += sym.len();
        }
    }
    Ok(out)
}

/// A compiled piece: SQL that is a truth value, SQL that is a value, or the word `null`.
enum Expr {
    Truth(String),
    /// With what kind of value it is, which Postgres must know to compare it (`None`: nothing, a NULL). SQLite
    /// finds out as it goes.
    Value(String, Option<Kind>),
    Null,
}

/// A rule as SQL over a row of `records`, with its bound values (`?1`, `?2`, … in order).
#[derive(Clone, Debug)]
pub struct Compiled {
    pub sql: String,
    pub params: Vec<Sql>,
}

struct Compiler<'a> {
    /// Whose SQL to write.
    engine: Engine,
    /// The collection the rule is on; none for the door of an 端, which is about the member alone.
    def: Option<&'a CollectionDef>,
    toks: Vec<Tok>,
    at: usize,
    params: Vec<Sql>,
    /// The member (`members::member_json`): who they are and their attributes.
    member: Option<&'a Value>,
    /// There is a stored record to look at. Not so for `create`: the record is what the request brings (`data`).
    row: bool,
    /// What the request would write.
    data: Option<&'a Value>,
}

/// SQL for yes and no. Postgres keeps truths and numbers apart.
fn truth_word(engine: Engine, yes: bool) -> &'static str {
    match (engine, yes) {
        (Engine::Sqlite, true) => "1",
        (Engine::Sqlite, false) => "0",
        (Engine::Postgres, true) => "TRUE",
        (Engine::Postgres, false) => "FALSE",
    }
}

impl Compiler<'_> {
    fn bind(&mut self, v: Sql) -> String {
        self.params.push(v);
        format!("?{}", self.params.len())
    }

    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.at)
    }

    fn eat_sym(&mut self, syms: &[&str]) -> Option<&'static str> {
        match self.peek() {
            Some(Tok::Sym(s)) if syms.contains(s) => {
                let s = *s;
                self.at += 1;
                Some(s)
            }
            _ => None,
        }
    }

    fn eat_word(&mut self, word: &str) -> bool {
        let hit = matches!(self.peek(), Some(Tok::Word(w)) if w == word);
        self.at += hit as usize;
        hit
    }

    fn truth(&self, e: Expr) -> String {
        match (e, self.engine) {
            (Expr::Truth(s), _) => s,
            (Expr::Value(s, _), Engine::Sqlite) => format!("({s} IS NOT NULL AND {s} IS NOT 0 AND {s} IS NOT '')"),
            // The same three tests, of which a value of a known kind can fail only two.
            (Expr::Value(_, None), Engine::Postgres) => "FALSE".into(),
            (Expr::Value(s, Some(Kind::Text)), Engine::Postgres) => format!("({s} IS NOT NULL AND {s} <> '')"),
            (Expr::Value(s, Some(_)), Engine::Postgres) => format!("({s} IS NOT NULL AND {s} <> 0)"),
            (Expr::Null, _) => "NULL".into(),
        }
    }

    /// A field of what was handed over with the request (`from`: the member, or the data), bound.
    /// - SQLite: the whole JSON is bound, and `json_extract` reads the field.
    /// - Postgres: the field's own value is bound, so its kind is known here.
    fn given(&mut self, from: Option<&Value>, f: &str) -> Expr {
        if self.engine == Engine::Sqlite {
            let p = self.bind(from.map_or(Sql::Null, |v| Sql::Text(v.to_string())));
            return Expr::Value(format!("json_extract({p},'$.{f}')"), None);
        }
        match from.and_then(|v| v.get(f)) {
            // Written out, not bound: where only its truth is asked nothing would be left to bind it to.
            None | Some(Value::Null) => Expr::Value("NULL".into(), None),
            Some(Value::String(t)) => self.text(t.clone()),
            // A list or an object is its JSON, as `json_extract` gives it.
            Some(v @ (Value::Array(_) | Value::Object(_))) => self.text(v.to_string()),
            Some(v) => Expr::Value(self.bind(crate::query::to_sql(v).unwrap_or(Sql::Null)), Some(Kind::Number)),
        }
    }

    /// Bound text. Postgres is told to compare it byte by byte, as SQLite does.
    fn text(&mut self, t: String) -> Expr {
        let p = self.bind(Sql::Text(t));
        Expr::Value(if self.engine == Engine::Postgres { format!("({p}::text COLLATE \"C\")") } else { p }, Some(Kind::Text))
    }

    fn or(&mut self) -> Result<Expr, String> {
        let mut left = self.and()?;
        while self.eat_word("or") || self.eat_sym(&["||"]).is_some() {
            let right = self.and()?;
            left = Expr::Truth(format!("({} OR {})", self.truth(left), self.truth(right)));
        }
        Ok(left)
    }

    fn and(&mut self) -> Result<Expr, String> {
        let mut left = self.not()?;
        while self.eat_word("and") || self.eat_sym(&["&&"]).is_some() {
            let right = self.not()?;
            left = Expr::Truth(format!("({} AND {})", self.truth(left), self.truth(right)));
        }
        Ok(left)
    }

    fn not(&mut self) -> Result<Expr, String> {
        if self.eat_word("not") || self.eat_sym(&["!"]).is_some() {
            let inner = self.not()?;
            return Ok(Expr::Truth(format!("(NOT {})", self.truth(inner))));
        }
        self.compare()
    }

    fn compare(&mut self) -> Result<Expr, String> {
        let left = self.operand(None)?;
        let Some(op) = self.eat_sym(&["==", "!=", "<=", ">=", "<", ">", "="]) else { return Ok(left) };
        let right = self.operand(Some(op))?;
        let (left, right) = (self.value(left), self.value(right));
        let sql = match (left, right, op) {
            ((_, None), (_, None), "==" | "=") => truth_word(self.engine, true).to_string(),
            ((_, None), (_, None), "!=") => truth_word(self.engine, false).to_string(),
            ((_, None), (other, _), "==" | "=") | ((other, _), (_, None), "==" | "=") => format!("({other} IS NULL)"),
            ((_, None), (other, _), "!=") | ((other, _), (_, None), "!=") => format!("({other} IS NOT NULL)"),
            ((_, None), _, _) | (_, (_, None), _) => return Err(format!("null 不能用“{op}”比大小：只能用 == 或 !=。")),
            ((l, Some(a)), (r, Some(b)), _) => {
                let sql_op = match op {
                    "==" => "=",
                    "!=" => "<>",
                    o => o,
                };
                match (a, b) {
                    // A number against text, which Postgres will not compare. SQLite does, and every number comes
                    // before every text: so the answer is known unless one of them is missing.
                    (Some(a), Some(b)) if self.engine == Engine::Postgres && (a == Kind::Text) != (b == Kind::Text) => {
                        let yes = match op {
                            "==" | "=" => false,
                            "!=" => true,
                            "<" | "<=" => b == Kind::Text,
                            _ => a == Kind::Text,
                        };
                        format!("(CASE WHEN {l} IS NULL OR {r} IS NULL THEN NULL ELSE {} END)", truth_word(self.engine, yes))
                    }
                    _ => format!("({l} {sql_op} {r})"),
                }
            }
        };
        Ok(Expr::Truth(sql))
    }

    /// A piece as a value to compare: its SQL and kind, or `None` for the word `null`.
    fn value(&self, e: Expr) -> (String, Option<Option<Kind>>) {
        match (e, self.engine) {
            (Expr::Truth(s), Engine::Sqlite) => (s, Some(None)),
            // A truth compared as a value is 1 or 0.
            (Expr::Truth(s), Engine::Postgres) => (format!("(CASE WHEN {s} THEN 1 WHEN NOT {s} THEN 0 END)"), Some(Some(Kind::Number))),
            (Expr::Value(s, kind), _) => (s, Some(kind)),
            (Expr::Null, _) => ("NULL".into(), None),
        }
    }

    /// One value. `after` is the operator it follows, for the message when it is missing.
    fn operand(&mut self, after: Option<&str>) -> Result<Expr, String> {
        let Some(tok) = self.peek().cloned() else {
            return Err(match after {
                Some(op) => format!("“{op}”后面缺少要比较的值。"),
                None => "规则没有写完：最后缺少一个条件。".into(),
            });
        };
        self.at += 1;
        match tok {
            Tok::Sym("(") => {
                let inner = self.or()?;
                if self.eat_sym(&[")"]).is_none() {
                    return Err("括号没有闭合：缺少“)”。".into());
                }
                Ok(inner)
            }
            Tok::Num(n) => {
                let v = n.parse::<i64>().map(Sql::Integer).or_else(|_| n.parse::<f64>().map(Sql::Real)).map_err(|_| format!("“{n}”不是一个数字。"))?;
                Ok(Expr::Value(self.bind(v), Some(Kind::Number)))
            }
            Tok::Text(t) => Ok(self.text(t)),
            Tok::Word(w) => self.word(&w),
            Tok::Sym(s) => Err(format!("“{s}”出现在不该出现的地方：这里要的是一个值，比如 record.字段、member.id 或一个数字。")),
        }
    }

    fn word(&mut self, w: &str) -> Result<Expr, String> {
        let field = if self.eat_sym(&["."]).is_some() {
            match self.peek().cloned() {
                Some(Tok::Word(f)) => {
                    self.at += 1;
                    Some(f)
                }
                _ => return Err(format!("“{w}.”后面缺少名字。")),
            }
        } else {
            None
        };
        let who = |c: &mut Self, f: &str| c.given(c.member, f);
        let number = |sql: &str| Expr::Value(sql.into(), Some(Kind::Number));
        let Some(def) = self.def else {
            // The door of an 端: there is no record to look at.
            return match (w, field.as_deref()) {
                ("true", None) => Ok(number("1")),
                ("false", None) => Ok(number("0")),
                ("null", None) => Ok(Expr::Null),
                ("member", None) => Ok(who(self, "id")),
                ("member", Some(f)) if matches!(f, "id" | "email" | "name") || crate::members::attribute_name(f) => Ok(who(self, f)),
                ("member", Some(f)) => Err(format!("member 没有“{f}”：能用的是 member.id、member.email、member.name 和你给会员设的属性。")),
                _ => Err(format!("端的进门条件里不能用“{w}”：这里只看来的人是谁，能用的是 member、member.id、member.email、member.name 和 member.属性。")),
            };
        };
        let declared = |f: &str| def.field(f).filter(|_| crate::schema::valid_name(f));
        match (w, field.as_deref()) {
            ("true", None) => Ok(number("1")),
            ("false", None) => Ok(number("0")),
            ("null", None) => Ok(Expr::Null),
            ("member", None) => Ok(who(self, "id")),
            ("member", Some(f)) if matches!(f, "id" | "email" | "name") || crate::members::attribute_name(f) => Ok(who(self, f)),
            ("member", Some(f)) => Err(format!("member 没有“{f}”：能用的是 member.id、member.email、member.name 和你给会员设的属性。")),
            ("record", _) if !self.row => Err("新增的规则里还没有记录可看：要看的是这次提交的内容，写 data.字段。".into()),
            ("record", Some("id")) => Ok(number("id")),
            ("record", Some("owner")) if def.field("owner").is_none() => Ok(number("owner")),
            ("record", Some("owner")) => Err(format!(
                "集合“{}”有一个叫 owner 的字段，而规则里的 record.owner 指的是提交这条记录的会员，两者分不清：请给字段换个名字。",
                def.name
            )),
            ("record", Some(f)) if declared(f).is_some() => {
                let kind = declared(f).map_or(Kind::Text, Kind::of);
                Ok(Expr::Value(crate::query::field(self.engine, "published", f, kind), Some(kind)))
            }
            ("data", Some(f)) if declared(f).is_some() => Ok(self.given(self.data, f)),
            ("record" | "data", Some(f)) => Err(format!("规则里的 {w}.{f}：集合“{}”没有字段“{f}”。", def.name)),
            ("record" | "data", None) => Err(format!("“{w}”后面要跟字段名，比如 {w}.{}。", def.fields.first().map_or("title", |f| f.name.as_str()))),
            _ => Err(format!("规则里不认识“{}”：能用的是 {PATHS}。", field.map_or(w.to_string(), |f| format!("{w}.{f}")))),
        }
    }
}

/// `rule` as SQL in `engine`'s words for `member` (as `members::member_json` gives them) and the document the
/// request would write. `def`: the collection the rule is on, or none for a rule about the member alone.
pub fn compile(engine: Engine, def: Option<&CollectionDef>, rule: &str, member: Option<&Value>, data: Option<&Value>) -> Result<Compiled, String> {
    compile_for(engine, def, rule, member, data, true)
}

/// `compile`, saying whether there is a stored record (`row`): a `create` rule has none.
fn compile_for(engine: Engine, def: Option<&CollectionDef>, rule: &str, member: Option<&Value>, data: Option<&Value>, row: bool) -> Result<Compiled, String> {
    let rule = rule.trim();
    if rule.is_empty() {
        return Err("规则是空的：写 public、members、owner、none，或一个条件，比如 record.owner == member.id。".into());
    }
    if rule.chars().count() > MAX_LEN {
        return Err(format!("规则太长了：最多 {MAX_LEN} 个字符。"));
    }
    let id = member.and_then(|m| m["id"].as_i64()).map_or(Sql::Null, Sql::Integer);
    let word = |sql: &str, params: Vec<Sql>| Ok(Compiled { sql: sql.into(), params });
    match rule {
        "public" => return word(truth_word(engine, true), vec![]),
        "none" => return word(truth_word(engine, false), vec![]),
        // Whoever is logged in: a member tried out before they exist (`check_page`) may have no id.
        "members" => return word("(?1 IS NOT NULL)", vec![member.map_or(Sql::Null, |_| Sql::Integer(1))]),
        // The column, not `record.owner`: a collection may have a field of that name.
        "owner" if def.is_some() && row => return word("(owner = ?1)", vec![id]),
        "owner" => return Err("这里不能用 owner：owner 说的是一条已有的记录是谁提交的，这里还没有记录。".into()),
        _ => {}
    }
    let mut c = Compiler { engine, def, toks: tokens(rule)?, at: 0, params: vec![], member, data, row };
    let whole = c.or()?;
    let sql = c.truth(whole);
    if let Some(extra) = c.peek() {
        return Err(match extra {
            Tok::Sym(")") => "多了一个“)”。".into(),
            t => format!("“{}”前面缺少 and 或 or。", t.shown()),
        });
    }
    Ok(Compiled { sql, params: c.params })
}

/// Whether `rule` can be kept on `def`: it parses and names only what exists. (Which engine's SQL it would be
/// plays no part in that.)
pub fn check(def: &CollectionDef, rule: &str) -> Result<(), String> {
    compile(Engine::Sqlite, Some(def), rule, None, None).map(|_| ())
}

/// Whether `rule` can be a collection's `create` rule: it parses and looks only at the member and what is sent.
pub fn check_create(def: &CollectionDef, rule: &str) -> Result<(), String> {
    compile_for(Engine::Sqlite, Some(def), rule, None, None, false).map(|_| ())
}

/// Whether a `create` rule lets `member` (none: a visitor) add a record holding `data`.
pub fn create_allows(conn: &Connection, def: &CollectionDef, rule: &str, member: Option<&Value>, data: &Value) -> Result<bool, String> {
    let Compiled { sql, params } = compile_for(conn.engine(), Some(def), rule, member, Some(data), false)?;
    conn.query_row(&format!("SELECT ({sql}) IS TRUE"), params_from_iter(params), |r| r.get(0)).map_err(|e| format!("检查规则失败：{e}"))
}

/// Whether `rule` can be the door of an 端: it parses and is about the member alone.
pub fn check_member(rule: &str) -> Result<(), String> {
    compile(Engine::Sqlite, None, rule, None, None).map(|_| ())
}

/// Whether a rule about the member alone lets `member` (none: a visitor) through.
pub fn member_allows(conn: &Connection, rule: &str, member: Option<&Value>) -> Result<bool, String> {
    let Compiled { sql, params } = compile(conn.engine(), None, rule, member, None)?;
    conn.query_row(&format!("SELECT ({sql}) IS TRUE"), params_from_iter(params), |r| r.get(0)).map_err(|e| format!("检查规则失败：{e}"))
}

/// Whether `rule` lets `member` (none: a visitor) act on live record `id` of `def`, when the request would
/// leave the record as `data`. A record that is not there or not live allows nothing.
pub fn allows(conn: &Connection, def: &CollectionDef, rule: &str, member: Option<&Member>, id: i64, data: Option<&Value>) -> Result<bool, String> {
    let who = member.map(crate::members::member_json);
    let Compiled { sql, mut params } = compile(conn.engine(), Some(def), rule, who.as_ref(), data)?;
    params.push(Sql::Integer(id));
    let at = params.len();
    params.push(Sql::Text(def.name.clone()));
    let sql = format!("SELECT ({sql}) IS TRUE FROM records WHERE id = ?{at} AND collection = ?{} AND published IS NOT NULL", at + 1);
    let hit: Option<bool> = conn.query_row(&sql, params_from_iter(params), |r| r.get(0)).optional().map_err(|e| format!("检查规则失败：{e}"))?;
    Ok(hit.unwrap_or(false))
}
