//! The tables `owncoll` makes, made and used on each kind of database as a system's own: SQLite always, and each
//! server the environment names a test database for (`HC_TEST_PG_URL`, `HC_TEST_MYSQL_URL`; without one, that kind
//! is not run). Its tables `drums` and `_collections` are dropped first, so name a database nobody else uses.
//!
//! What a unique field calls the same must be the same on every kind, and on the take-out's `collections.db` (the
//! SQLite tables here): the cases are run on each and must come out alike.
#[path = "common/scratch.rs"]
mod scratch;
use cms_harness::owncoll::{self, Kind};
use cms_harness::owndb::{self, Driver, Want};
use cms_harness::schema::CollectionDef;
use serde_json::{json, Value};

fn kinds(dir: &std::path::Path) -> Vec<(Kind, String)> {
    std::fs::create_dir_all(dir).unwrap();
    let mut out = vec![(Kind::Sqlite, format!("sqlite:{}", dir.join("own.db").display()))];
    for (kind, var) in [(Kind::Postgres, "HC_TEST_PG_URL"), (Kind::Mysql, "HC_TEST_MYSQL_URL")] {
        match std::env::var(var) {
            Ok(url) => out.push((kind, url)),
            Err(_) => eprintln!("{var} not set: {kind:?} not run"),
        }
    }
    out
}

fn def() -> CollectionDef {
    serde_json::from_value(json!({
        "name": "drums", "title": "鼓",
        "fields": [
            {"name": "title", "title": "名称", "type": "text", "unique": true},
            {"name": "code", "title": "编号", "type": "number", "unique": true},
            {"name": "day", "title": "日子", "type": "date", "unique": true},
            {"name": "order", "title": "顺序", "type": "number", "default": 3},
            {"name": "select", "title": "类别", "type": "select", "options": ["军鼓", "底鼓"], "index": true},
            {"name": "on", "title": "上架", "type": "boolean"},
            {"name": "tags", "title": "标签", "type": "text", "multiple": true},
            {"name": "body", "title": "介绍", "type": "richtext"},
            {"name": "maker", "title": "厂家", "type": "relation", "target": "makers", "index": true},
            {"name": "pic", "title": "图", "type": "media"},
            {"name": "since", "title": "上市", "type": "date", "index": true}
        ],
        "indexes": [["select", "since"], ["title", "select", "order"]]
    }))
    .unwrap()
}

/// `n` characters no two runs of which repeat, and that compress badly: a Postgres btree cannot take them whole.
fn noise(n: usize, seed: u64) -> String {
    let mut x = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
    (0..n)
        .map(|_| {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            char::from_u32(0x4e00 + ((x >> 33) % 0x5000) as u32).unwrap()
        })
        .collect()
}

struct Table<'a> {
    db: Box<dyn Driver>,
    def: &'a CollectionDef,
    names: String,
    marks: String,
}

impl Table<'_> {
    fn put(&mut self, record: &Value) -> Result<(), String> {
        let sql = format!("INSERT INTO {}({}) VALUES ({})", self.db.quote("drums"), self.names, self.marks);
        self.db.run(&sql, &owncoll::cells(self.def, record), Want::Run).map(|_| ()).map_err(|e| e.said)
    }

    fn get(&mut self, id: i64) -> Value {
        let sql = format!("SELECT {} FROM {} WHERE id = ?", self.names, self.db.quote("drums"));
        let (row, _) = self.db.run(&sql, &[json!(id)], Want::One).unwrap();
        let row: Vec<Value> = owncoll::columns(self.def).iter().map(|c| row[0][*c].clone()).collect();
        owncoll::record(self.def, &row)
    }
}

/// What each kind decides about one case: whether the second of two records was taken.
fn case(t: &mut Table, id: &mut i64, field: &str, first: Value, second: Value) -> bool {
    *id += 1;
    t.put(&json!({ "id": *id, "_version": 0, field: first })).unwrap_or_else(|e| panic!("{field} {first}: {e}"));
    *id += 1;
    t.put(&json!({ "id": *id, "_version": 0, field: second })).is_ok()
}

#[test]
fn each_kind_makes_the_tables_and_keeps_records_and_unique_values_alike() {
    let def = def();
    let long = noise(100_000, 1);
    let mut tail = long[..long.char_indices().nth(3_000).unwrap().0].to_string();
    tail.push_str(&noise(97_000, 2));
    let mut tail2 = tail.clone();
    tail2.pop();
    tail2.push('鼓');
    // (field, first, second, taken on every kind)
    let cases: Vec<(&str, Value, Value, bool)> = vec![
        ("title", json!("雪鼓"), json!("雪鼓"), false),
        ("title", json!(long), json!(long), false),
        ("title", json!(""), json!(""), false),
        ("title", json!("a"), json!("A"), true),
        ("title", json!("b"), json!("b "), true),
        ("title", json!(tail), json!(tail2), true),
        ("title", Value::Null, Value::Null, true),
        ("code", json!(5), json!(5.0), false),
        ("code", json!(2.5), json!(2.5), false),
        ("code", json!(-0.0), json!(0), false),
        ("code", json!(7), json!(7.5), true),
        ("day", json!("2024-05-01"), json!("2024-05-01"), false),
        ("day", json!("2024-06-01"), json!("2024-06-01T00:00:00Z"), true),
    ];
    let mut seen = vec![];
    let dir = scratch::root().join(format!("owncoll-servers-{}", std::process::id()));
    for (kind, url) in kinds(&dir) {
        let mut db = owndb::connect(&url, "own").unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        let (version, _) = db.run(if kind == Kind::Sqlite { "SELECT sqlite_version() AS v" } else { "SELECT version() AS v" }, &[], Want::One).unwrap();
        eprintln!("{kind:?}: {}", version[0]["v"]);
        db.batch(&format!("DROP TABLE IF EXISTS {}; DROP TABLE IF EXISTS _collections", db.quote("drums"))).unwrap();
        for sql in owncoll::create(kind, &def).into_iter().chain([owncoll::definitions_table(kind)]) {
            db.batch(&sql).unwrap_or_else(|e| panic!("{kind:?}: {sql}: {}", e.said));
        }

        // The definition, in any language.
        let text = serde_json::to_string(&def).unwrap();
        db.run("INSERT INTO _collections(name, definition) VALUES (?, ?)", &[json!("drums"), json!(text)], Want::Run).unwrap_or_else(|e| panic!("{kind:?}: {}", e.said));
        let (got, _) = db.run("SELECT definition FROM _collections WHERE name = ?", &[json!("drums")], Want::One).unwrap();
        assert_eq!(got[0]["definition"], json!(text), "{kind:?}");

        // MySQL works out the column the unique text is checked by; nobody writes it.
        if kind == Kind::Mysql {
            let cols = db.columns("drums").unwrap();
            let hashed = cols.iter().find(|c| c.name == "_sha256_title").expect("the hash's column");
            assert!(hashed.generated, "{hashed:?}");
        }

        let cols = owncoll::columns(&def);
        let mut t = Table {
            names: cols.iter().map(|c| db.quote(c)).collect::<Vec<_>>().join(", "),
            marks: vec!["?"; cols.len()].join(", "),
            def: &def,
            db,
        };

        // Each kind of field, and what a record carries beside, back as it went in.
        let full = json!({
            "id": 1, "title": "雪鼓 'quoted' \"x\" \\ é", "code": 120.5, "day": "2024-05-01T08:00:00Z", "order": 2, "select": "军鼓",
            "on": true, "tags": ["新", "铜"], "body": noise(1_000_000, 3), "maker": 9_007_199_254_740_991i64,
            "pic": "/uploads/a b.png", "since": "1999-12-31",
            "_owner": 5, "_slug": "xue-gu", "_version": 4, "_submitted_at": "2024-05-02T08:00:00Z", "_updated_at": "2024-05-02T09:00:00Z",
            "_i18n": {"en": {"title": "Snow", "_slug": "snow", "tags": ["new"]}}, "_page": {"m": {"h1": "雪", "n": [1, 2.5, null, true]}}
        });
        t.put(&full).unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        assert_eq!(t.get(1), full, "{kind:?}");

        // What a record lacks: the default, or nothing; an empty list stays an empty list.
        let bare = json!({"id": 2, "on": false, "tags": [], "_version": 0, "_updated_at": "2024-05-02T08:00:00Z"});
        t.put(&bare).unwrap();
        let mut want = bare.clone();
        for f in def.fields.iter().filter(|f| bare.get(&f.name).is_none()) {
            want[&f.name] = f.default.clone().unwrap_or(Value::Null);
        }
        for m in ["_owner", "_slug", "_submitted_at"] {
            want[m] = Value::Null;
        }
        assert_eq!(t.get(2), want, "{kind:?}");

        // What a unique field calls the same.
        let mut id = 100;
        let got: Vec<bool> = cases.iter().map(|(field, a, b, _)| case(&mut t, &mut id, field, a.clone(), b.clone())).collect();
        for ((field, a, b, want), got) in cases.iter().zip(&got) {
            let shown = |v: &Value| v.as_str().map_or(v.to_string(), |s| format!("{:?}", s.chars().take(12).collect::<String>()));
            assert_eq!(got, want, "{kind:?}: {field} {} then {}: the second taken", shown(a), shown(b));
        }

        // Past 2^53 a number is told apart on SQLite alone: Postgres and MySQL hold a double.
        let apart = case(&mut t, &mut id, "code", json!(9_007_199_254_740_993i64), json!(9_007_199_254_740_992i64));
        seen.push((kind, apart));

        t.db.batch(&format!("DROP TABLE {}; DROP TABLE _collections", t.db.quote("drums"))).unwrap();
    }
    let _ = std::fs::remove_dir_all(dir);
    for (kind, apart) in seen {
        assert_eq!(apart, kind == Kind::Sqlite, "{kind:?}: 2^53 + 1 and 2^53 apart");
    }
}
