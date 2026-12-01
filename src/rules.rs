//! Access rules: who may change or remove a record from the site. A rule is one of four words (`public`,
//! `members`, `owner`, `none`) or a small expression over the record, the member and what the request would write:
//!
//! ```text
//! record.owner == member.id and data.stars == record.stars
//! ```
//!
//! `record.<field>`, `record.id`, `record.owner`; `member` (logged in), `member.id`, `member.email`, `member.name`,
//! `member.end` (the surface the account is one of; `''` for the site), `member.<attribute>`;
//! `data.<field>`; numbers, 'text', true, false, null; `== != < <= > >=`; `and or not` (also `&& || !`); brackets.
//!
//! A rule may also look past the record in hand:
//! - `exists(memberships, it.member == member.id and it.org == record.org)`: there is a live record of another
//!   collection (`it`) of which the condition holds. Who belongs to what is data, so this is how a rule asks it.
//! - `record.article.dept`: along a relation field to the live record it points at (also `data.` and `it.`).
//! - `now`, `today`: the time and the date (UTC) as a date field holds them, to compare with one.
//! - `record.status in ['open', 'pending']`.
//!
//! A rule is compiled to one SQL expression and decided by the database, so the same text can later filter a
//! list. Everything from outside (text in the rule, the member, the data) reaches SQL as a bound value. Unknown
//! is never allowed: a visitor has no id, so `record.owner == member.id` is not true for a record nobody owns.

use crate::members::Member;
use crate::schema::{CollectionDef, FieldDef, FieldType};
use crate::db::{params_from_iter, Value as Sql, Connection, Engine, OptionalExtension};
use crate::query::Kind;
use serde_json::Value;

pub const MAX_LEN: usize = 500;

const PATHS: &str = "record.字段、record.id、record.owner、data.字段、member、member.id、member.email、member.name、member.end、member.属性、now、today、exists(集合, 条件)";
/// How many times one rule may look elsewhere: each `exists` and each step along a relation is a query of its own.
const MAX_REACH: usize = 4;
/// Values an `in [...]` may list.
const MAX_LIST: usize = 20;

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

const SYMS: [&str; 16] = ["==", "!=", "<=", ">=", "&&", "||", "<", ">", "=", "!", "(", ")", ".", "[", "]", ","];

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
    /// The rule asks what time it is (`now`, `today`): its answer changes with no change in the data, so a page
    /// drawn from it must not be kept.
    pub by_clock: bool,
    /// The other collections the rule looked into (`exists`, a step along a relation): what it lets through
    /// changes when they do, so a page drawn from it is drawn again then.
    pub reads: Vec<String>,
}

/// How a rule learns of another collection it names.
type Lookup<'a> = &'a dyn Fn(&str) -> Option<CollectionDef>;

struct Compiler<'a> {
    /// Whose SQL to write.
    engine: Engine,
    /// The collection the rule is on; none for the door of a surface, which is about the member alone.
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
    /// The other collections a rule may name.
    lookup: Lookup<'a>,
    /// Inside `exists(collection, …)`: the collection `it` is a record of.
    inner: Option<CollectionDef>,
    reach: usize,
    by_clock: bool,
    reads: Vec<String>,
}

/// The collection a single relation field points at.
fn target_of(f: &FieldDef) -> Option<String> {
    (f.kind == FieldType::Relation && !f.multiple).then(|| f.target.clone()).flatten()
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
        if self.eat_word("in") {
            if self.eat_sym(&["["]).is_none() {
                return Err("in 后面要跟一个用 [ ] 括起来的列表，比如 record.status in ['open', 'pending']。".into());
            }
            let left = self.value(left);
            let mut any: Vec<String> = vec![];
            while self.eat_sym(&["]"]).is_none() {
                if !any.is_empty() && self.eat_sym(&[","]).is_none() {
                    return Err("in [ ] 里的值之间用逗号隔开，最后用 ] 结束。".into());
                }
                let right = self.operand(Some("in"))?;
                let right = self.value(right);
                any.push(self.cmp(left.clone(), right, "==")?);
                if any.len() > MAX_LIST {
                    return Err(format!("in [ ] 里最多写 {MAX_LIST} 个值。"));
                }
            }
            if any.is_empty() {
                return Err("in [ ] 里至少要有一个值。".into());
            }
            return Ok(Expr::Truth(format!("({})", any.join(" OR "))));
        }
        let Some(op) = self.eat_sym(&["==", "!=", "<=", ">=", "<", ">", "="]) else { return Ok(left) };
        let right = self.operand(Some(op))?;
        let (left, right) = (self.value(left), self.value(right));
        Ok(Expr::Truth(self.cmp(left, right, op)?))
    }

    /// Two values compared, as SQL that is a truth.
    fn cmp(&self, left: (String, Option<Option<Kind>>), right: (String, Option<Option<Kind>>), op: &str) -> Result<String, String> {
        Ok(match (left, right, op) {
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
        })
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
        if w == "exists" && matches!(self.peek(), Some(Tok::Sym("("))) {
            return self.exists();
        }
        let mut path: Vec<String> = vec![];
        while self.eat_sym(&["."]).is_some() {
            match self.peek().cloned() {
                Some(Tok::Word(f)) => {
                    self.at += 1;
                    path.push(f);
                }
                _ => return Err(format!("“{}.”后面缺少名字。", std::iter::once(w).chain(path.iter().map(String::as_str)).collect::<Vec<_>>().join("."))),
            }
        }
        let number = |sql: &str| Expr::Value(sql.into(), Some(Kind::Number));
        let door = self.def.is_none();
        match (w, path.as_slice()) {
            ("true", []) => return Ok(number("1")),
            ("false", []) => return Ok(number("0")),
            ("null", []) => return Ok(Expr::Null),
            ("now", []) => return Ok(self.clock("%Y-%m-%dT%H:%M:%SZ")),
            ("today", []) => return Ok(self.clock("%Y-%m-%d")),
            ("member", []) => return Ok(self.given(self.member, "id")),
            // `end`: the surface the account is one of (`''`: the site). Collections are shared by every surface, so
            // this is how a rule keeps one to a surface's people.
            ("member", [f]) if matches!(f.as_str(), "id" | "email" | "name" | "end") || crate::members::attribute_name(f) => return Ok(self.given(self.member, f)),
            ("member", [f, ..]) => return Err(format!("member 没有“{f}”：能用的是 member.id、member.email、member.name、member.end（账号属于哪个端）和你给会员设的属性。")),
            ("it", _) if self.inner.is_none() => return Err("it 只能写在 exists(集合, 条件) 的条件里：它指那个集合里的一条记录。".into()),
            ("record" | "data", _) if door && self.inner.is_none() => {
                return Err(format!("端的进门条件里不能用“{w}”：这里只看来的人是谁，能用的是 member、member.id、member.email、member.name、member.属性，以及 exists(集合, 条件)。"))
            }
            ("record" | "data", _) if door => return Err(format!("端的进门条件里没有“{w}”可看：exists 的条件里写 it.字段 和 member。")),
            ("record", _) if !self.row => return Err("新增的规则里还没有记录可看：要看的是这次提交的内容，写 data.字段。".into()),
            ("record" | "data" | "it", []) => return Err(format!("“{w}”后面要跟字段名，比如 {w}.{}。", self.def.and_then(|d| d.fields.first()).map_or("title", |f| f.name.as_str()))),
            ("record" | "data" | "it", _) => {}
            _ => return Err(format!("规则里不认识“{}”：能用的是 {PATHS}。", std::iter::once(w).chain(path.iter().map(String::as_str)).collect::<Vec<_>>().join("."))),
        }
        let (first, rest) = (path[0].as_str(), &path[1..]);
        let (expr, target) = match (w, self.def, self.inner.clone()) {
            ("it", _, Some(inner)) => self.stored(&inner, "it.", "it", first)?,
            // Inside an `exists`, or where a step along a relation follows (a query of its own, in which a bare
            // column would be the other record's), the record in hand is named by its table.
            ("record", Some(def), inner) => self.stored(def, if inner.is_some() || !rest.is_empty() { "records." } else { "" }, "record", first)?,
            ("data", Some(def), _) => match def.field(first).filter(|_| crate::schema::valid_name(first)) {
                Some(f) => (self.given(self.data, first), target_of(f)),
                None => return Err(format!("规则里的 data.{first}：集合“{}”没有字段“{first}”。", def.name)),
            },
            _ => return Err(format!("规则里不认识“{w}.{first}”：能用的是 {PATHS}。")),
        };
        match rest {
            [] => Ok(expr),
            [sub] => self.hop(expr, target, &format!("{w}.{first}"), sub),
            _ => Err(format!("{w}.{first}.{} 后面不能再往下走：沿关联字段只能走一步。", rest[0])),
        }
    }

    /// Something a stored record holds, read from the table named by `prefix` (`""`, `records.`, `it.`, `t.`):
    /// its SQL, and where it points when it is a single relation.
    fn stored(&self, def: &CollectionDef, prefix: &str, said: &str, f: &str) -> Result<(Expr, Option<String>), String> {
        let number = |sql: String| Expr::Value(sql, Some(Kind::Number));
        match f {
            "id" => Ok((number(format!("{prefix}id")), None)),
            "owner" if def.field("owner").is_none() => Ok((number(format!("{prefix}owner")), None)),
            "owner" => Err(format!(
                "集合“{}”有一个叫 owner 的字段，而规则里的 {said}.owner 指的是提交这条记录的会员，两者分不清：请给字段换个名字。",
                def.name
            )),
            f => match def.field(f).filter(|_| crate::schema::valid_name(f)) {
                Some(field) => {
                    let kind = Kind::of(field);
                    Ok((Expr::Value(crate::query::field(self.engine, &format!("{prefix}published"), f, kind), Some(kind)), target_of(field)))
                }
                None => Err(format!("规则里的 {said}.{f}：集合“{}”没有字段“{f}”。", def.name)),
            },
        }
    }

    /// The definition of a collection a rule names: its own, or another through the lookup.
    fn find(&self, name: &str) -> Option<CollectionDef> {
        if !crate::schema::valid_name(name) {
            return None;
        }
        match self.def.filter(|d| d.name == name) {
            Some(own) => Some(own.clone()),
            None => (self.lookup)(name),
        }
    }

    fn reached(&mut self, collection: &str) -> Result<(), String> {
        self.reads.push(collection.into());
        self.reach += 1;
        if self.reach > MAX_REACH {
            return Err(format!("一条规则最多往别处看 {MAX_REACH} 次（每个 exists、每次沿关联字段取值都算一次）。"));
        }
        Ok(())
    }

    /// `base.sub`: `base` holds the number of a record of collection `target`; `sub` is read from that record
    /// when it is live, and is nothing when it is not.
    fn hop(&mut self, base: Expr, target: Option<String>, said: &str, sub: &str) -> Result<Expr, String> {
        let Some(target) = target else {
            return Err(format!("{said} 不是指向另一条记录的字段（单值的 relation），后面不能再跟“.{sub}”。"));
        };
        let def = self.find(&target).ok_or_else(|| format!("{said} 指向的集合“{target}”不存在。"))?;
        self.reached(&target)?;
        let (id, _) = self.value(base);
        match self.stored(&def, "t.", said, sub)? {
            // The collection's name is written out (it is a checked name): a field's index holds only its collection.
            (Expr::Value(sql, kind), _) => Ok(Expr::Value(format!("(SELECT {sql} FROM records AS t WHERE t.id = {id} AND t.collection = '{target}' AND t.published IS NOT NULL)"), kind)),
            (other, _) => Ok(other),
        }
    }

    /// `exists(collection, condition)`: a live record of `collection` (`it` in the condition) meets it.
    fn exists(&mut self) -> Result<Expr, String> {
        self.at += 1;
        if self.inner.is_some() {
            return Err("exists 里不能再套 exists：拆成两个 exists，用 and 或 or 连起来。".into());
        }
        let name = match self.peek().cloned() {
            Some(Tok::Word(n)) => {
                self.at += 1;
                n
            }
            _ => return Err("exists( 后面先写集合的名字：exists(集合, 条件)。".into()),
        };
        let def = self.find(&name).ok_or_else(|| format!("exists({name}, …)：没有叫“{name}”的集合。"))?;
        if self.eat_sym(&[","]).is_none() {
            return Err(format!("exists({name}) 缺少条件：写成 exists({name}, it.字段 == …)，it 是“{name}”里的一条记录。"));
        }
        self.reached(&name)?;
        self.inner = Some(def);
        let cond = self.or();
        self.inner = None;
        let cond = self.truth(cond?);
        if self.eat_sym(&[")"]).is_none() {
            return Err(format!("exists({name}, … 没有闭合：缺少“)”。"));
        }
        Ok(Expr::Truth(format!("EXISTS (SELECT 1 FROM records AS it WHERE it.collection = '{name}' AND it.published IS NOT NULL AND {cond})")))
    }

    /// The time now in UTC, written the way a date field holds one, so the two compare as text.
    fn clock(&mut self, format: &str) -> Expr {
        self.by_clock = true;
        let sql = format!("strftime('{format}','now')");
        Expr::Value(if self.engine == Engine::Postgres { format!("({sql} COLLATE \"C\")") } else { sql }, Some(Kind::Text))
    }
}

/// The definition of another collection a rule looks into: the live one, else the draft (a rule may be written
/// before the collection it names is published; until then nothing in it is live to find).
pub fn other(conn: &Connection, name: &str) -> Option<CollectionDef> {
    crate::changes::live_def(conn, name).ok().or_else(|| crate::changes::collection_view(conn, name).ok().flatten().map(|(d, _)| d))
}

/// `rule` as SQL in the words of `conn`'s engine, for `member` (as `members::member_json` gives them) and the
/// document the request would write. `def`: the collection the rule is on, or none for a rule about the member alone.
pub fn compile(conn: &Connection, def: Option<&CollectionDef>, rule: &str, member: Option<&Value>, data: Option<&Value>) -> Result<Compiled, String> {
    compile_for(conn.engine(), &|name| other(conn, name), def, rule, member, data, true)
}

/// `compile`, saying whether there is a stored record (`row`): a `create` rule has none.
fn compile_for(engine: Engine, lookup: Lookup, def: Option<&CollectionDef>, rule: &str, member: Option<&Value>, data: Option<&Value>, row: bool) -> Result<Compiled, String> {
    let rule = rule.trim();
    if rule.is_empty() {
        return Err("规则是空的：写 public、members、owner、none，或一个条件，比如 record.owner == member.id。".into());
    }
    if rule.chars().count() > MAX_LEN {
        return Err(format!("规则太长了：最多 {MAX_LEN} 个字符。"));
    }
    let id = member.and_then(|m| m["id"].as_i64()).map_or(Sql::Null, Sql::Integer);
    let word = |sql: &str, params: Vec<Sql>| Ok(Compiled { sql: sql.into(), params, by_clock: false, reads: vec![] });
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
    let mut c = Compiler { engine, def, toks: tokens(rule)?, at: 0, params: vec![], member, data, row, lookup, inner: None, reach: 0, by_clock: false, reads: vec![] };
    let whole = c.or()?;
    let sql = c.truth(whole);
    if let Some(extra) = c.peek() {
        return Err(match extra {
            Tok::Sym(")") => "多了一个“)”。".into(),
            t => format!("“{}”前面缺少 and 或 or。", t.shown()),
        });
    }
    Ok(Compiled { sql, params: c.params, by_clock: c.by_clock, reads: c.reads })
}

/// Whether `rule` can be kept on `def`: it parses and names only what exists. (Which engine's SQL it would be
/// plays no part in that.) `lookup` finds the other collections it may name.
pub fn check_with(lookup: Lookup, def: &CollectionDef, rule: &str) -> Result<(), String> {
    compile_for(Engine::Sqlite, lookup, Some(def), rule, None, None, true).map(|_| ())
}

/// `check_with`, knowing no collection but `def`.
pub fn check(def: &CollectionDef, rule: &str) -> Result<(), String> {
    check_with(&|_| None, def, rule)
}

/// Whether `rule` can be a collection's `create` rule: it parses and looks only at the member and what is sent.
pub fn check_create_with(lookup: Lookup, def: &CollectionDef, rule: &str) -> Result<(), String> {
    compile_for(Engine::Sqlite, lookup, Some(def), rule, None, None, false).map(|_| ())
}

/// Whether a `create` rule lets `member` (none: a visitor) add a record holding `data`.
pub fn create_allows(conn: &Connection, def: &CollectionDef, rule: &str, member: Option<&Value>, data: &Value) -> Result<bool, String> {
    let Compiled { sql, params, .. } = compile_for(conn.engine(), &|name| other(conn, name), Some(def), rule, member, Some(data), false)?;
    conn.query_row(&format!("SELECT ({sql}) IS TRUE"), params_from_iter(params), |r| r.get(0)).map_err(|e| format!("检查规则失败：{e}"))
}

/// Whether `rule` can be the door of a surface: it parses and is about the member alone (and what the data says of them).
pub fn check_member(conn: &Connection, rule: &str) -> Result<(), String> {
    compile_for(Engine::Sqlite, &|name| other(conn, name), None, rule, None, None, true).map(|_| ())
}

/// Whether a rule about the member alone lets `member` (none: a visitor) through.
pub fn member_allows(conn: &Connection, rule: &str, member: Option<&Value>) -> Result<bool, String> {
    let Compiled { sql, params, .. } = compile(conn, None, rule, member, None)?;
    conn.query_row(&format!("SELECT ({sql}) IS TRUE"), params_from_iter(params), |r| r.get(0)).map_err(|e| format!("检查规则失败：{e}"))
}

/// Whether `rule` lets `member` (none: a visitor) act on live record `id` of `def`, when the request would
/// leave the record as `data`. A record that is not there or not live allows nothing.
pub fn allows(conn: &Connection, def: &CollectionDef, rule: &str, member: Option<&Member>, id: i64, data: Option<&Value>) -> Result<bool, String> {
    let who = member.map(crate::members::member_json);
    let Compiled { sql, mut params, .. } = compile(conn, Some(def), rule, who.as_ref(), data)?;
    params.push(Sql::Integer(id));
    let at = params.len();
    params.push(Sql::Text(def.name.clone()));
    let sql = format!("SELECT ({sql}) IS TRUE FROM records WHERE id = ?{at} AND collection = ?{} AND published IS NOT NULL", at + 1);
    let hit: Option<bool> = conn.query_row(&sql, params_from_iter(params), |r| r.get(0)).optional().map_err(|e| format!("检查规则失败：{e}"))?;
    Ok(hit.unwrap_or(false))
}
