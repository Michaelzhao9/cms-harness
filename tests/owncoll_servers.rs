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

/// `url` with another user and database (`scheme://user:password@host/database`).
fn url_as(url: &str, user: &str, database: &str) -> String {
    let (scheme, rest) = url.split_once("://").unwrap();
    let host = rest.rsplit_once('@').map_or(rest, |(_, h)| h).split('/').next().unwrap();
    format!("{scheme}://{user}:hc-test-only@{host}/{database}")
}

fn rows(db: &mut dyn Driver, sql: &str) -> Vec<Value> {
    match db.run(sql, &[], Want::All).unwrap_or_else(|e| panic!("{sql}: {}", e.said)).0 {
        Value::Array(rows) => rows,
        other => panic!("{sql}: {other}"),
    }
}

fn int(v: &Value) -> i64 {
    v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())).unwrap_or_else(|| panic!("not a number: {v}"))
}

/// A server's bookkeeping for a system whose content is there (`owncoll::moved::server`), made by the harness's role
/// (not a superuser) in a database of its own (`hc_moved`, dropped first, with the roles `hc_harness` and
/// `hc_outside`), and written by another program's role that is granted the collection tables and nothing of the
/// bookkeeping: rows numbered as one across the tables, the time filled, `_version` raised as data.db's is, the
/// definitions the harness's alone, and no writer waiting for another's commit. Taken away, nothing of it is left.
#[test]
fn the_bookkeeping_on_a_server_numbers_rows_as_one_and_keeps_no_writer_waiting() {
    use cms_harness::owncoll::moved::server;
    use cms_harness::owndb::Begin;
    let def = |name: &str, unique: bool| -> CollectionDef {
        serde_json::from_value(json!({"name": name, "title": name, "fields": [{"name": "title", "title": "名称", "type": "text", "unique": unique}, {"name": "size", "title": "尺寸", "type": "number"}]})).unwrap()
    };
    let (snares, toms) = (def("snares", true), def("toms", false));
    let servers: Vec<(Kind, String)> = [(Kind::Postgres, "HC_TEST_PG_URL"), (Kind::Mysql, "HC_TEST_MYSQL_URL")].into_iter().filter_map(|(k, v)| std::env::var(v).ok().map(|u| (k, u))).collect();
    if servers.is_empty() {
        eprintln!("HC_TEST_PG_URL and HC_TEST_MYSQL_URL not set: not run");
    }
    for (kind, url) in servers {
        let mut admin = owndb::connect(&url, "own").unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        let fresh: &[&str] = match kind {
            Kind::Postgres => &[
                "DROP DATABASE IF EXISTS hc_moved",
                "DROP ROLE IF EXISTS hc_outside",
                "DROP ROLE IF EXISTS hc_harness",
                "CREATE ROLE hc_harness LOGIN PASSWORD 'hc-test-only'",
                "CREATE ROLE hc_outside LOGIN PASSWORD 'hc-test-only'",
                "CREATE DATABASE hc_moved OWNER hc_harness",
            ],
            // With the binary log on (MySQL 8's default) a user without SUPER makes no trigger without this
            // (ERROR 1419): the owner's to set on a real server.
            _ => &[
                "SET GLOBAL log_bin_trust_function_creators = 1",
                "DROP DATABASE IF EXISTS hc_moved",
                "DROP USER IF EXISTS 'hc_harness'@'%'",
                "DROP USER IF EXISTS 'hc_outside'@'%'",
                "CREATE DATABASE hc_moved DEFAULT CHARSET utf8mb4 COLLATE utf8mb4_bin",
                "CREATE USER 'hc_harness'@'%' IDENTIFIED BY 'hc-test-only'",
                "CREATE USER 'hc_outside'@'%' IDENTIFIED BY 'hc-test-only'",
                "GRANT ALL ON hc_moved.* TO 'hc_harness'@'%'",
            ],
        };
        for sql in fresh {
            admin.batch(sql).unwrap_or_else(|e| panic!("{kind:?}: {sql}: {}", e.said));
        }
        let mut h = owndb::connect(&url_as(&url, "hc_harness", "hc_moved"), "own").unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        let schema = match kind {
            Kind::Postgres => rows(&mut *h, "SELECT current_schema() AS s")[0]["s"].as_str().unwrap().to_string(),
            _ => String::new(),
        };
        let made: Vec<String> = [&snares, &toms]
            .into_iter()
            .flat_map(|d| owncoll::create(kind, d))
            .chain([owncoll::definitions_table(kind)])
            .chain(server::bookkeeping(kind, &schema))
            .chain(server::table(kind, &snares))
            .chain(server::table(kind, &toms))
            .chain(server::fixed(kind))
            .collect();
        for sql in &made {
            h.batch(sql).unwrap_or_else(|e| panic!("{kind:?}: {sql}: {}", e.said));
        }
        // The definitions, by the harness alone.
        let define = |h: &mut dyn Driver, open: bool| -> Result<(), String> {
            h.begin(Begin::Write).map_err(|e| e.said)?;
            if open {
                h.batch(server::open_defs(kind, true).unwrap()).map_err(|e| e.said)?;
            }
            let wrote = h.run("INSERT INTO _collections(name, definition) VALUES (?, ?)", &[json!("snares"), json!(json!(snares).to_string())], Want::Run).map(drop).map_err(|e| e.said);
            if open {
                h.batch(server::open_defs(kind, false).unwrap()).unwrap();
            }
            match wrote {
                Ok(()) => h.commit().map_err(|e| e.said),
                Err(e) => {
                    h.rollback();
                    Err(e)
                }
            }
        };
        let refused = define(&mut *h, false).expect_err("written without open_defs");
        assert!(refused.contains("不能改"), "{kind:?}: {refused}");
        define(&mut *h, true).unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        let grant = match kind {
            Kind::Postgres => "GRANT SELECT, INSERT, UPDATE, DELETE ON snares, toms, _collections TO hc_outside",
            _ => "GRANT SELECT, INSERT, UPDATE, DELETE ON hc_moved.snares TO 'hc_outside'@'%'; GRANT SELECT, INSERT, UPDATE, DELETE ON hc_moved.toms TO 'hc_outside'@'%'; GRANT SELECT, INSERT, UPDATE, DELETE ON hc_moved._collections TO 'hc_outside'@'%'",
        };
        match kind {
            Kind::Postgres => h.batch(grant),
            _ => admin.batch(grant),
        }
        .unwrap_or_else(|e| panic!("{kind:?}: {grant}: {}", e.said));
        let mut o = owndb::connect(&url_as(&url, "hc_outside", "hc_moved"), "own").unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        let run = |db: &mut dyn Driver, sql: &str| {
            db.run(sql, &[], Want::Run).unwrap_or_else(|e| panic!("{kind:?}: {sql}: {}", e.said));
        };

        // Another program's rows, with no id: numbered as one across the tables; one with an id of its own raises
        // the counter past it. Each gets the time it was added, as data.db writes it.
        run(&mut *o, "INSERT INTO snares(title) VALUES ('a')");
        run(&mut *o, "INSERT INTO toms(title) VALUES ('b')");
        run(&mut *o, "INSERT INTO snares(title) VALUES ('c')");
        run(&mut *o, "INSERT INTO toms(id, title) VALUES (500, 'd')");
        run(&mut *o, "INSERT INTO snares(title) VALUES ('e')");
        // Below the counter: taken as it is, the counter left where it was.
        run(&mut *o, "INSERT INTO toms(id, title) VALUES (400, 'f')");
        run(&mut *o, "INSERT INTO toms(title) VALUES ('g')");
        let ids = |db: &mut dyn Driver, t: &str| -> Vec<(i64, String)> { rows(db, &format!("SELECT id, title FROM {t} ORDER BY id")).iter().map(|r| (int(&r["id"]), r["title"].as_str().unwrap().to_string())).collect() };
        let pairs = |v: &[(i64, &str)]| v.iter().map(|(i, t)| (*i, t.to_string())).collect::<Vec<_>>();
        assert_eq!(ids(&mut *o, "snares"), pairs(&[(1, "a"), (3, "c"), (501, "e")]), "{kind:?}");
        assert_eq!(ids(&mut *o, "toms"), pairs(&[(2, "b"), (400, "f"), (500, "d"), (502, "g")]), "{kind:?}");
        let at = rows(&mut *o, "SELECT _updated_at AS u FROM snares WHERE id = 1")[0]["u"].as_str().unwrap().to_string();
        assert!(at.len() == 19 && at.as_bytes()[10] == b' ' && at.starts_with("20"), "{kind:?}: {at}");

        // Content changed with `_version` as it was: raised. A slug alone, or `_version` given: not.
        run(&mut *o, "UPDATE snares SET title = 'a2' WHERE id = 1");
        run(&mut *o, "UPDATE snares SET _slug = 'a-two' WHERE id = 1");
        let version = |db: &mut dyn Driver| int(&rows(db, "SELECT _version AS v FROM snares WHERE id = 1")[0]["v"]);
        assert_eq!(version(&mut *o), 1, "{kind:?}");
        run(&mut *o, "UPDATE snares SET title = 'a3', _version = 7 WHERE id = 1");
        assert_eq!(version(&mut *o), 7, "{kind:?}");

        // The program sees nothing of the bookkeeping, and cannot write the definitions.
        for t in ["_hc_releases", "_hc_batch", "_hc_place"] {
            assert!(o.run(&format!("SELECT count(*) AS n FROM {t}"), &[], Want::All).is_err(), "{kind:?}: {t} is the harness's");
        }
        let e = o.run("DELETE FROM _collections", &[], Want::Run).expect_err("the definitions written by another program");
        assert!(e.said.contains("不能改"), "{kind:?}: {}", e.said);

        // No writer waits for another's commit: while the program's transaction holds a row it added (a number
        // taken) and one with an id of its own, the harness adds rows both ways and commits. Were there a lock,
        // the harness would wait until that transaction ends, which is after: its deadline would end it instead.
        o.begin(Begin::Write).unwrap();
        run(&mut *o, "INSERT INTO toms(title) VALUES ('held')");
        run(&mut *o, "INSERT INTO snares(id, title) VALUES (600, 'held too')");
        h.stop_at(Some(std::time::Instant::now() + std::time::Duration::from_secs(20)));
        h.begin(Begin::Write).unwrap_or_else(|e| panic!("{kind:?}: {}", e.said));
        for sql in ["INSERT INTO snares(title) VALUES ('h1')", "INSERT INTO toms(id, title) VALUES (700, 'h2')", "INSERT INTO toms(title) VALUES ('h3')"] {
            h.run(sql, &[], Want::Run).unwrap_or_else(|e| panic!("{kind:?}: {sql} waited for the other writer: {}", e.said));
        }
        h.commit().unwrap_or_else(|e| panic!("{kind:?}: {}", e.said));
        h.stop_at(None);
        o.commit().unwrap();
        let all: Vec<i64> = ids(&mut *h, "snares").into_iter().chain(ids(&mut *h, "toms")).map(|(i, _)| i).collect();
        let mut seen = all.clone();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), all.len(), "{kind:?}: an id given twice: {all:?}");
        let h3 = ids(&mut *h, "toms").into_iter().find(|(_, t)| t == "h3").unwrap().0;
        assert!(h3 > 700, "{kind:?}: h3 numbered {h3}, below the 700 written before it");

        // Taken away: nothing of the bookkeeping is left, the tables and their rows are.
        for sql in server::removal(kind, &["snares".into(), "toms".into()]) {
            h.batch(&sql).unwrap_or_else(|e| panic!("{kind:?}: {sql}: {}", e.said));
        }
        let left = match kind {
            Kind::Postgres => "SELECT (SELECT count(*) FROM pg_class WHERE relname LIKE '\\_hc\\_%') + (SELECT count(*) FROM pg_proc WHERE proname LIKE '\\_hc\\_%') + (SELECT count(*) FROM pg_trigger WHERE tgname LIKE '\\_hc\\_%') AS n",
            _ => "SELECT (SELECT count(*) FROM information_schema.TABLES WHERE TABLE_SCHEMA = 'hc_moved' AND TABLE_NAME LIKE '\\_hc\\_%') + (SELECT count(*) FROM information_schema.TRIGGERS WHERE TRIGGER_SCHEMA = 'hc_moved') AS n",
        };
        assert_eq!(int(&rows(&mut *h, left)[0]["n"]), 0, "{kind:?}");
        assert_eq!(ids(&mut *o, "snares").len(), 5, "{kind:?}");
        run(&mut *o, "INSERT INTO toms(id, title) VALUES (900, 'g')");
        drop((h, o));
        for sql in match kind {
            Kind::Postgres => ["DROP DATABASE hc_moved", "DROP ROLE hc_outside", "DROP ROLE hc_harness"],
            _ => ["DROP DATABASE hc_moved", "DROP USER 'hc_outside'@'%'", "DROP USER 'hc_harness'@'%'"],
        } {
            admin.batch(sql).unwrap_or_else(|e| panic!("{kind:?}: {sql}: {}", e.said));
        }
    }
}
