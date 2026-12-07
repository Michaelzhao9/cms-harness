//! The tables `owncoll` makes, made and used on each kind of database as a system's own: SQLite always, and each
//! server the environment names a test database for (`HC_TEST_PG_URL`, `HC_TEST_MYSQL_URL`; without one, that kind
//! is not run). Its tables `drums` and `_collections` are dropped first, so name a database nobody else uses.
//!
//! What a unique field calls the same must be the same on every kind, and on the take-out's `collections.db` (the
//! SQLite tables here): the cases are run on each and must come out alike.
mod common;
use cms_harness::owncoll::{self, Kind};
use cms_harness::owndb::{self, Driver, Want};
use cms_harness::schema::CollectionDef;
use common::{builder, err, ok, publish_all, scratch};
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
    let _one = TRIGGERS.lock().unwrap_or_else(|e| e.into_inner());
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

/// The tests that make triggers on MySQL, one at a time: one of them turns the server's
/// `log_bin_trust_function_creators` off for a while (the harness never sets it; a test may).
static TRIGGERS: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn servers() -> Vec<(Kind, String)> {
    let out: Vec<(Kind, String)> = [(Kind::Postgres, "HC_TEST_PG_URL"), (Kind::Mysql, "HC_TEST_MYSQL_URL")].into_iter().filter_map(|(k, v)| std::env::var(v).ok().map(|u| (k, u))).collect();
    if out.is_empty() {
        eprintln!("HC_TEST_PG_URL and HC_TEST_MYSQL_URL not set: not run");
    }
    out
}

/// `url` with database `database`, same user.
fn url_on(url: &str, database: &str) -> String {
    let (base, _) = url.rsplit_once('/').unwrap();
    format!("{base}/{database}")
}

fn drums(name: &str) -> CollectionDef {
    serde_json::from_value(json!({"name": name, "title": name, "fields": [{"name": "title", "title": "名称", "type": "text"}, {"name": "size", "title": "尺寸", "type": "number"}]})).unwrap()
}

/// A system's database on a server with its content moved there: database `hc_<tag>`, the harness's role `hc_h_<tag>`
/// (its owner, not a superuser) and another program's `hc_o_<tag>` (the collection tables only); the collections made
/// with the bookkeeping and the log.
struct Moved {
    kind: Kind,
    url: String,
    tag: String,
    admin: Box<dyn Driver>,
    h: Box<dyn Driver>,
}

impl Moved {
    fn new(kind: Kind, url: &str, tag: &str, defs: &[&CollectionDef]) -> Moved {
        let mut m = Moved::empty(kind, url, tag);
        m.make(defs);
        m
    }

    /// The database and the roles, nothing in it.
    fn empty(kind: Kind, url: &str, tag: &str) -> Moved {
        let mut admin = owndb::connect(url, "own").unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        let fresh: Vec<String> = match kind {
            Kind::Postgres => vec![
                format!("DROP DATABASE IF EXISTS hc_{tag}"),
                format!("DROP ROLE IF EXISTS hc_o_{tag}"),
                format!("DROP ROLE IF EXISTS hc_h_{tag}"),
                format!("CREATE ROLE hc_h_{tag} LOGIN PASSWORD 'hc-test-only'"),
                format!("CREATE ROLE hc_o_{tag} LOGIN PASSWORD 'hc-test-only'"),
                format!("CREATE DATABASE hc_{tag} OWNER hc_h_{tag}"),
            ],
            _ => vec![
                "SET GLOBAL log_bin_trust_function_creators = 1".into(),
                format!("DROP DATABASE IF EXISTS hc_{tag}"),
                format!("DROP USER IF EXISTS 'hc_h_{tag}'@'%'"),
                format!("DROP USER IF EXISTS 'hc_o_{tag}'@'%'"),
                format!("CREATE DATABASE hc_{tag} DEFAULT CHARSET utf8mb4 COLLATE utf8mb4_bin"),
                format!("CREATE USER 'hc_h_{tag}'@'%' IDENTIFIED BY 'hc-test-only'"),
                format!("CREATE USER 'hc_o_{tag}'@'%' IDENTIFIED BY 'hc-test-only'"),
                format!("GRANT ALL ON hc_{tag}.* TO 'hc_h_{tag}'@'%'"),
            ],
        };
        for sql in &fresh {
            admin.batch(sql).unwrap_or_else(|e| panic!("{kind:?}: {sql}: {}", e.said));
        }
        let h = owndb::connect(&url_as(url, &format!("hc_h_{tag}"), &format!("hc_{tag}")), "own").unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        Moved { kind, url: url.to_string(), tag: tag.to_string(), admin, h }
    }

    /// The collections `defs`, the bookkeeping and the log, made by the harness's role; the collection tables
    /// granted to the other program's.
    fn make(&mut self, defs: &[&CollectionDef]) {
        use cms_harness::owncoll::moved::server;
        let (kind, h) = (self.kind, &mut self.h);
        let schema = match kind {
            Kind::Postgres => rows(&mut **h, "SELECT current_schema() AS s")[0]["s"].as_str().unwrap().to_string(),
            _ => String::new(),
        };
        let made: Vec<String> = defs
            .iter()
            .flat_map(|d| owncoll::create(kind, d))
            .chain([owncoll::definitions_table(kind)])
            .chain(server::bookkeeping(kind, &schema))
            .chain(defs.iter().flat_map(|d| server::table(kind, d)))
            .chain(server::fixed(kind))
            .collect();
        for sql in &made {
            h.batch(sql).unwrap_or_else(|e| panic!("{kind:?}: {sql}: {}", e.said));
        }
        for d in defs {
            self.grant(&d.name);
        }
    }

    /// Collection table `table` granted to the other program's role.
    fn grant(&mut self, table: &str) {
        let (kind, tag) = (self.kind, &self.tag);
        let grant = match kind {
            Kind::Postgres => format!("GRANT SELECT, INSERT, UPDATE, DELETE ON {table} TO hc_o_{tag}"),
            _ => format!("GRANT SELECT, INSERT, UPDATE, DELETE ON hc_{tag}.{table} TO 'hc_o_{tag}'@'%'"),
        };
        match kind {
            Kind::Postgres => self.h.batch(&grant),
            _ => self.admin.batch(&grant),
        }
        .unwrap_or_else(|e| panic!("{kind:?}: {grant}: {}", e.said));
    }

    /// How many objects the database holds: tables, sequences, indexes, functions, triggers.
    fn objects(&mut self) -> i64 {
        let sql = match self.kind {
            Kind::Postgres => "SELECT (SELECT count(*) FROM pg_class c JOIN pg_namespace s ON s.oid = c.relnamespace WHERE s.nspname = current_schema()) + (SELECT count(*) FROM pg_proc p JOIN pg_namespace s ON s.oid = p.pronamespace WHERE s.nspname = current_schema()) AS n",
            _ => "SELECT (SELECT count(*) FROM information_schema.TABLES WHERE TABLE_SCHEMA = DATABASE()) + (SELECT count(*) FROM information_schema.TRIGGERS WHERE TRIGGER_SCHEMA = DATABASE()) AS n",
        };
        int(&rows(&mut *self.h, sql)[0]["n"])
    }

    /// Another program's connection, which waits a second at most for a lock another holds: a wait is an error.
    fn outside(&self) -> Box<dyn Driver> {
        let mut o = owndb::connect(&url_as(&self.url, &format!("hc_o_{}", self.tag), &format!("hc_{}", self.tag)), "own").unwrap_or_else(|e| panic!("{:?}: {e}", self.kind));
        o.batch(match self.kind {
            Kind::Postgres => "SET lock_timeout = '1s'",
            _ => "SET SESSION innodb_lock_wait_timeout = 1",
        })
        .unwrap();
        o
    }

    /// The harness's role on a connection of its own.
    fn harness(&self) -> Box<dyn Driver> {
        owndb::connect(&url_as(&self.url, &format!("hc_h_{}", self.tag), &format!("hc_{}", self.tag)), "own").unwrap_or_else(|e| panic!("{:?}: {e}", self.kind))
    }

    /// The lines of the log there, `(tbl, id)` and stamp.
    fn lines(&mut self) -> Vec<(String, i64, i64)> {
        rows(&mut *self.h, "SELECT tbl, id, n FROM _hc_changes ORDER BY tbl, id").iter().map(|r| (r["tbl"].as_str().unwrap().to_string(), int(&r["id"]), int(&r["n"]))).collect()
    }

    fn gone(mut self) {
        drop(self.h);
        let tag = &self.tag;
        let out: Vec<String> = match self.kind {
            // A site's connections there (its pool, its catch-up's) may outlive it in this process.
            Kind::Postgres => vec![
                format!("SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = 'hc_{tag}' AND pid <> pg_backend_pid()"),
                format!("DROP DATABASE hc_{tag}"),
                format!("DROP ROLE hc_o_{tag}"),
                format!("DROP ROLE hc_h_{tag}"),
            ],
            _ => vec![format!("DROP DATABASE hc_{tag}"), format!("DROP USER 'hc_o_{tag}'@'%'"), format!("DROP USER 'hc_h_{tag}'@'%'")],
        };
        for sql in out {
            self.admin.batch(&sql).unwrap_or_else(|e| panic!("{:?}: {sql}: {}", self.kind, e.said));
        }
    }
}

fn exec(db: &mut dyn Driver, kind: Kind, sql: &str) {
    db.run(sql, &[], Want::Run).unwrap_or_else(|e| panic!("{kind:?}: {sql}: {}", e.said));
}

/// Condition 1 of the log: no writer waits for another because of it. Another program changes rows whose lines are
/// there (10 and 20) and leaves its transaction open, holding those lines; a second changes rows whose lines are
/// not there yet, next to them in the key (9 and 11), between two held ones (15) and past the last (21), and adds a
/// row next to one the first added and holds (29 and 31 beside 30): each commits without waiting (it waits a second
/// at most for a lock, then fails). Every change has its line, each stamped apart.
#[test]
fn the_log_on_a_server_keeps_no_writer_waiting_for_a_line_another_holds() {
    let _one = TRIGGERS.lock().unwrap_or_else(|e| e.into_inner());
    let snares = drums("snares");
    for (kind, url) in servers() {
        let mut m = Moved::new(kind, &url, "logwait", &[&snares]);
        let mut o = m.outside();
        for id in [9, 10, 11, 15, 20, 21] {
            exec(&mut *o, kind, &format!("INSERT INTO snares(id, title) VALUES ({id}, 't{id}')"));
        }
        // As a sweep leaves it: only the lines of 10 and 20.
        exec(&mut *m.h, kind, "DELETE FROM _hc_changes WHERE id NOT IN (10, 20)");
        let before = m.lines();
        // Each program at its server's own isolation (MySQL REPEATABLE READ, Postgres READ COMMITTED).
        o.batch("START TRANSACTION").unwrap();
        exec(&mut *o, kind, "UPDATE snares SET size = 1 WHERE id IN (10, 20)");
        exec(&mut *o, kind, "INSERT INTO snares(id, title) VALUES (30, 't30')");
        let mut second = m.outside();
        for sql in ["UPDATE snares SET size = 2 WHERE id = 9", "UPDATE snares SET size = 2 WHERE id = 11", "UPDATE snares SET size = 2 WHERE id = 15", "UPDATE snares SET size = 2 WHERE id = 21", "INSERT INTO snares(id, title) VALUES (29, 't29')", "INSERT INTO snares(id, title) VALUES (31, 't31')", "DELETE FROM snares WHERE id = 21"] {
            second.batch("START TRANSACTION").unwrap();
            second.run(sql, &[], Want::Run).unwrap_or_else(|e| panic!("{kind:?}: {sql} waited for the other program's transaction: {}", e.said));
            second.batch("COMMIT").unwrap_or_else(|e| panic!("{kind:?}: {sql}: {}", e.said));
        }
        o.batch("COMMIT").unwrap();
        let after = m.lines();
        let ids: Vec<i64> = after.iter().map(|l| l.1).collect();
        assert_eq!(ids, [9, 10, 11, 15, 20, 21, 29, 30, 31], "{kind:?}: {after:?}");
        let mut stamps: Vec<i64> = after.iter().map(|l| l.2).collect();
        stamps.sort_unstable();
        stamps.dedup();
        assert_eq!(stamps.len(), after.len(), "{kind:?}: a stamp given twice: {after:?}");
        for (b, a) in before.iter().zip(after.iter().filter(|l| [10, 20].contains(&l.1))) {
            assert!(a.2 != b.2, "{kind:?}: {b:?} not stamped again: {a:?}");
        }
        drop((o, second));
        m.gone();
    }
}

/// Condition 2: a pass reads the lines first and their rows after them in one snapshot, so a row never comes older
/// than its stamp. Another program commits a change between the two reads (and does not wait for the pass's reads:
/// a consistent read locks nothing): the pass copies the row as it was with the stamp it had, and the next pass
/// copies the change. Noted, a third pass finds nothing.
#[test]
fn a_pass_on_a_server_copies_a_change_committed_between_its_two_reads_in_the_next() {
    use cms_harness::owncoll::moved::server;
    let _one = TRIGGERS.lock().unwrap_or_else(|e| e.into_inner());
    let snares = drums("snares");
    let defs: std::collections::HashMap<String, CollectionDef> = [("snares".to_string(), snares.clone())].into();
    let dir = scratch::root().join(format!("owncoll-pass-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (kind, url) in servers() {
        let data = cms_harness::db::Connection::open(dir.join(format!("{kind:?}.db"))).unwrap();
        data.execute_batch(server::COPIED).unwrap();
        let m = Moved::new(kind, &url, "pass", &[&snares]);
        let mut o = m.outside();
        exec(&mut *o, kind, "INSERT INTO snares(id, title) VALUES (1, 'old')");
        exec(&mut *o, kind, "INSERT INTO snares(id, title) VALUES (2, 'two')");
        let title = |l: &server::Line| l.row.as_ref().map(|r| r["title"].as_str().unwrap_or_default().to_string());
        let mut reader = m.harness();
        let first = server::pass_between(&mut *reader, &server::copied(&data).unwrap(), &defs, &mut || {
            o.run("UPDATE snares SET title = 'new' WHERE id = 1", &[], Want::Run).unwrap_or_else(|e| panic!("{kind:?}: the change waited for the pass's reads: {}", e.said));
        })
        .unwrap_or_else(|e| panic!("{kind:?}: {}", e.said));
        let one = first.iter().find(|l| l.id == 1).unwrap();
        assert_eq!(title(one), Some("old".into()), "{kind:?}: the row as it was when its line was read");
        server::note_copied(&data, &first).unwrap();
        let second = server::pass(&mut *reader, &server::copied(&data).unwrap(), &defs).unwrap();
        assert_eq!(second.iter().map(|l| (l.id, title(l))).collect::<Vec<_>>(), [(1, Some("new".to_string()))], "{kind:?}: the change committed between the reads");
        assert!(second[0].n != one.n, "{kind:?}");
        server::note_copied(&data, &second).unwrap();
        // Gone there: the line comes without a row.
        exec(&mut *o, kind, "DELETE FROM snares WHERE id = 2");
        let third = server::pass(&mut *reader, &server::copied(&data).unwrap(), &defs).unwrap();
        assert_eq!(third.iter().map(|l| (l.id, l.row.is_none())).collect::<Vec<_>>(), [(2, true)], "{kind:?}");
        server::note_copied(&data, &third).unwrap();
        assert!(server::pass(&mut *reader, &server::copied(&data).unwrap(), &defs).unwrap().is_empty(), "{kind:?}");
        drop((o, reader));
        m.gone();
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// Condition 3: changes no row trigger sees. Postgres: `TRUNCATE` leaves a line for the whole table (id 0); a foreign
/// key's cascade fires the row triggers; `session_replication_role = replica` (a restore, a subscriber) does not
/// stop the log's triggers (`ENABLE ALWAYS`); `DISABLE TRIGGER` does: no line, the limit. MySQL: `TRUNCATE` and a
/// foreign key's cascade leave no line, the limits (the way back is a full pass).
#[test]
fn changes_on_a_server_that_fire_no_row_trigger_leave_a_line_or_are_the_stated_limits() {
    let _one = TRIGGERS.lock().unwrap_or_else(|e| e.into_inner());
    let (snares, toms) = (drums("snares"), drums("toms"));
    for (kind, url) in servers() {
        let mut m = Moved::new(kind, &url, "untriggered", &[&snares, &toms]);
        let mut o = m.outside();
        // A foreign key of the owner's, from toms to snares, deleting with it.
        exec(&mut *m.h, kind, "ALTER TABLE toms ADD COLUMN snare BIGINT");
        exec(&mut *m.h, kind, "ALTER TABLE toms ADD CONSTRAINT toms_snare FOREIGN KEY (snare) REFERENCES snares(id) ON DELETE CASCADE");
        exec(&mut *o, kind, "INSERT INTO snares(id, title) VALUES (1, 's')");
        exec(&mut *o, kind, "INSERT INTO toms(id, title, snare) VALUES (2, 't', 1)");
        exec(&mut *m.h, kind, "DELETE FROM _hc_changes");
        exec(&mut *o, kind, "DELETE FROM snares WHERE id = 1");
        let cascaded = m.lines().iter().any(|l| l.0 == "toms" && l.1 == 2);
        assert_eq!(cascaded, kind == Kind::Postgres, "{kind:?}: a cascade's delete logged: {:?}", m.lines());
        assert_eq!(int(&rows(&mut *o, "SELECT count(*) AS n FROM toms")[0]["n"]), 0, "{kind:?}");

        exec(&mut *o, kind, "INSERT INTO snares(id, title) VALUES (3, 's')");
        exec(&mut *m.h, kind, "DELETE FROM _hc_changes");
        exec(&mut *m.h, kind, "TRUNCATE TABLE toms");
        let whole: Vec<(String, i64, i64)> = m.lines();
        assert_eq!(whole.iter().any(|l| l.0 == "toms" && l.1 == 0), kind == Kind::Postgres, "{kind:?}: TRUNCATE's line: {whole:?}");

        if kind == Kind::Postgres {
            // A superuser's session as a restore runs it.
            let mut su = owndb::connect(&url_on(&url, "hc_untriggered"), "own").unwrap();
            exec(&mut *m.h, kind, "DELETE FROM _hc_changes");
            su.batch("SET session_replication_role = replica").unwrap();
            exec(&mut *su, kind, "INSERT INTO snares(id, title) VALUES (4, 'restored')");
            assert!(m.lines().iter().any(|l| l.0 == "snares" && l.1 == 4), "{kind:?}: a replica role's write logged: {:?}", m.lines());
            // As `pg_restore --disable-triggers` does it.
            su.batch("SET session_replication_role = DEFAULT; ALTER TABLE snares DISABLE TRIGGER ALL").unwrap();
            exec(&mut *su, kind, "INSERT INTO snares(id, title) VALUES (5, 'unseen')");
            su.batch("ALTER TABLE snares ENABLE TRIGGER ALL").unwrap();
            assert!(!m.lines().iter().any(|l| l.1 == 5), "{kind:?}: DISABLE TRIGGER, the limit: {:?}", m.lines());
        }
        drop(o);
        m.gone();
    }
}

/// Condition 4: MySQL with the binary log on refuses triggers to a user without SUPER (ERROR 1419) unless the server's
/// owner sets `log_bin_trust_function_creators`. Asked before anything is made, it is said in words that name that
/// setting, and nothing is made there; with it set, or the binary log off (MySQL 5.7's default), or on Postgres, it
/// is allowed. The server's setting is turned off and on by the test as root, never by the harness.
#[test]
fn a_mysql_that_refuses_triggers_to_the_harness_is_said_before_anything_is_made_there() {
    use cms_harness::owncoll::moved::server;
    let _one = TRIGGERS.lock().unwrap_or_else(|e| e.into_inner());
    for (kind, url) in servers() {
        let mut m = Moved::empty(kind, &url, "may");
        server::triggers_allowed(&mut *m.h).unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        if kind == Kind::Mysql {
            let log_bin = int(&rows(&mut *m.admin, "SELECT @@log_bin AS b")[0]["b"]) == 1;
            m.admin.batch("SET GLOBAL log_bin_trust_function_creators = 0").unwrap();
            let said = server::triggers_allowed(&mut *m.h);
            m.admin.batch("SET GLOBAL log_bin_trust_function_creators = 1").unwrap();
            match log_bin {
                true => assert!(said.as_ref().is_err_and(|e| e.contains("log_bin_trust_function_creators")), "{kind:?}: {said:?}"),
                false => assert!(said.is_ok(), "{kind:?}: the binary log is off: {said:?}"),
            }
            eprintln!("{kind:?}: binary log {log_bin}: {said:?}");
            let made = int(&rows(&mut *m.admin, "SELECT (SELECT count(*) FROM information_schema.TABLES WHERE TABLE_SCHEMA = 'hc_may') + (SELECT count(*) FROM information_schema.TRIGGERS WHERE TRIGGER_SCHEMA = 'hc_may') AS n")[0]["n"]);
            assert_eq!(made, 0, "{kind:?}: something made there");
        }
        m.gone();
    }
}

/// The sweep: it takes away the lines data.db copied that still have the stamp it copied, and then data.db's notes
/// of them; it leaves a line changed since it was copied, and one another program's open transaction holds
/// (skipped on Postgres and MySQL 8, waited for a second on MySQL 5.7). Once that transaction commits, the next
/// pass copies both changes and the next sweep takes their lines. On MySQL the counters keep their top row only.
#[test]
fn the_sweep_on_a_server_takes_copied_lines_and_leaves_held_and_changed_ones() {
    use cms_harness::owncoll::moved::server;
    let _one = TRIGGERS.lock().unwrap_or_else(|e| e.into_inner());
    let snares = drums("snares");
    let defs: std::collections::HashMap<String, CollectionDef> = [("snares".to_string(), snares.clone())].into();
    let dir = scratch::root().join(format!("owncoll-sweep-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (kind, url) in servers() {
        let data = cms_harness::db::Connection::open(dir.join(format!("{kind:?}.db"))).unwrap();
        data.execute_batch(server::COPIED).unwrap();
        let mut m = Moved::new(kind, &url, "sweep", &[&snares]);
        let (mut o, mut holder, mut sweeper) = (m.outside(), m.outside(), m.harness());
        for id in 1..=5 {
            exec(&mut *o, kind, &format!("INSERT INTO snares(id, title) VALUES ({id}, 's{id}')"));
        }
        let first = server::pass(&mut *sweeper, &server::copied(&data).unwrap(), &defs).unwrap();
        assert_eq!(first.len(), 5, "{kind:?}");
        server::note_copied(&data, &first).unwrap();
        exec(&mut *o, kind, "UPDATE snares SET size = 9 WHERE id = 4");
        holder.batch("START TRANSACTION").unwrap();
        exec(&mut *holder, kind, "UPDATE snares SET size = 8 WHERE id = 5");
        let went = server::sweep(&mut *sweeper, kind, &data).unwrap_or_else(|e| panic!("{kind:?}: {}", e.said));
        assert_eq!(went, 3, "{kind:?}");
        assert_eq!(m.lines().iter().map(|l| l.1).collect::<Vec<_>>(), [4, 5], "{kind:?}");
        let mut noted: Vec<i64> = server::copied(&data).unwrap().into_keys().map(|(_, id)| id).collect();
        noted.sort_unstable();
        assert_eq!(noted, [4, 5], "{kind:?}");
        holder.batch("COMMIT").unwrap();
        let second = server::pass(&mut *sweeper, &server::copied(&data).unwrap(), &defs).unwrap();
        let sizes: Vec<(i64, f64)> = second.iter().map(|l| (l.id, l.row.as_ref().unwrap()["size"].as_f64().unwrap())).collect();
        assert_eq!(sizes, [(4, 9.0), (5, 8.0)], "{kind:?}");
        server::note_copied(&data, &second).unwrap();
        assert_eq!(server::sweep(&mut *sweeper, kind, &data).unwrap(), 2, "{kind:?}");
        assert!(m.lines().is_empty() && server::copied(&data).unwrap().is_empty(), "{kind:?}");
        if kind == Kind::Mysql {
            for t in ["_hc_n", "_hc_ids"] {
                assert_eq!(int(&rows(&mut *m.h, &format!("SELECT count(*) AS n FROM {t}"))[0]["n"]), 1, "{kind:?}: {t} keeps its top row");
            }
        }
        drop((o, holder, sweeper));
        m.gone();
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// A site in a new folder with a live collection `gear` (a unique long title, a number, a yes or no, a list, rich
/// text, a date), its content in data.db as before a move: three records published, one with a translation. Its
/// data.db, opened as the move opens it; the site itself is gone by then, so nothing writes through it while data.db
/// says its content is on the server.
fn gear_site(dir: &std::path::Path) -> cms_harness::db::Connection {
    let env = cms_harness::store::open_environment(dir, &dir.join("harness.db")).unwrap();
    let app = cms_harness::App::new(env.ledger, env.site, dir.to_path_buf(), "http://127.0.0.1:4200".into(), "测试站".into());
    cms_harness::systems::open_all(&app).unwrap();
    common::as_before(&app, "site");
    ok(&app, &builder(), "create_collection", json!({"name": "gear", "title": "器材", "read": "public", "note": "x", "fields": [
        {"name": "title", "title": "名称", "type": "text", "unique": true}, {"name": "stars", "title": "评分", "type": "number"},
        {"name": "done", "title": "完成", "type": "boolean"}, {"name": "tags", "title": "标签", "type": "select", "options": ["甲", "乙"], "multiple": true},
        {"name": "body", "title": "介绍", "type": "richtext"}, {"name": "day", "title": "日子", "type": "date"}]}));
    for data in [
        json!({"title": "鼓".repeat(3000), "stars": 4.5, "done": true, "tags": ["甲", "乙"], "body": "<p>一</p>", "day": "2024-05-01"}),
        json!({"title": "二", "stars": 3, "done": false}),
        json!({"title": "三"}),
    ] {
        ok(&app, &builder(), "create_record", json!({"collection": "gear", "data": data, "note": "x"}));
    }
    publish_all(&app);
    app.conn().execute("UPDATE records SET published = json_set(published, '$._i18n', json('{\"en\":{\"title\":\"two\"}}')) WHERE json_extract(published, '$.title') = '二'", []).unwrap();
    drop(app);
    data_db(dir)
}

/// The site's data.db, on a connection of its own, as the move opens it.
fn data_db(dir: &std::path::Path) -> cms_harness::db::Connection {
    let data = cms_harness::store::connect(&dir.join("systems/site/data.db").to_string_lossy()).unwrap();
    cms_harness::search::register(&data).unwrap();
    data
}

/// `gear`'s records in data.db by id: the live copy (none when not live) and the draft.
fn gear(data: &cms_harness::db::Connection) -> std::collections::BTreeMap<i64, (Option<Value>, Option<Value>)> {
    let mut st = data.prepare("SELECT id, published, draft FROM records WHERE collection = 'gear' ORDER BY id").unwrap();
    let parse = |s: Option<String>| s.map(|s| serde_json::from_str::<Value>(&s).unwrap());
    st.query_map([], |r| Ok((r.get::<_, i64>(0)?, (parse(r.get(1)?), parse(r.get(2)?))))).unwrap().collect::<Result<_, _>>().unwrap()
}

fn setting(data: &cms_harness::db::Connection, key: &str) -> Option<String> {
    use cms_harness::db::OptionalExtension;
    data.query_row("SELECT value FROM site_settings WHERE key = ?1", [key], |r| r.get(0)).optional().unwrap()
}

/// What a move to a server that stopped between its two commits leaves in data.db: nothing of the move.
fn forget(data: &cms_harness::db::Connection) {
    data.execute_batch("DELETE FROM site_settings WHERE key IN ('content_home', 'own_seen'); DROP TRIGGER own_out_new; DROP TRIGGER own_out_change; DROP TRIGGER own_out_gone; DROP TABLE own_out; DROP TABLE own_held; DROP TABLE own_sent; DROP TABLE own_copied;").unwrap();
}

/// 5b: a system's content moves to a server and back. Moved in: every live record a row, read back equal (a long
/// unique title, 4.5, a yes, a list, rich text, a translation), the log empty, data.db's outbox and copied stamps
/// made, the counter past data.db's last id. Then another program changes a row, deletes one and adds one (its id
/// from the counter), and data.db changes two records it has not written there (its outbox): one the other program
/// changed too, one it did not. Moved back: the other program's writes are in data.db; the record both changed keeps
/// the server's, data.db's as its draft; the one only data.db changed keeps data.db's; no id taken there is given
/// again here; nothing of the harness's is left there. Moved in again and emptied there at once (`TRUNCATE`, which
/// MySQL logs no line for): moved back, no record is live.
#[test]
fn a_systems_content_moves_to_a_server_and_back_with_what_another_program_wrote_there() {
    use cms_harness::owncoll::moved::server;
    let _one = TRIGGERS.lock().unwrap_or_else(|e| e.into_inner());
    for (kind, url) in servers() {
        let dir = scratch::dir();
        let data = gear_site(&dir);
        let mut m = Moved::empty(kind, &url, "movein");
        let before = gear(&data);
        let ids: Vec<i64> = before.keys().copied().collect();
        assert_eq!(server::move_in(&data, &mut *m.h, "site").unwrap_or_else(|e| panic!("{kind:?}: {e}")), (1, 3), "{kind:?}");
        assert_eq!(setting(&data, "content_home").as_deref(), Some("site"), "{kind:?}");
        assert!(m.lines().is_empty(), "{kind:?}: the move's own rows logged: {:?}", m.lines());
        let def = gear_def(&data);
        let there = rows(&mut *m.h, &format!("SELECT {} FROM gear ORDER BY id", owncoll::columns(&def).iter().map(|c| kind.quote(c)).collect::<Vec<_>>().join(", ")));
        assert_eq!(there.iter().map(|r| int(&r["id"])).collect::<Vec<_>>(), ids, "{kind:?}");
        let first = owncoll::record(&def, &owncoll::columns(&def).iter().map(|c| there[0][*c].clone()).collect::<Vec<_>>());
        assert_eq!((first["stars"].clone(), first["done"].clone(), first["tags"].clone()), (json!(4.5), json!(true), json!(["甲", "乙"])), "{kind:?}: {there:?}");

        // Another program's writes there, and data.db's own not written there.
        m.grant("gear");
        let mut o = m.outside();
        let (only_here, both, gone) = (ids[2], ids[1], ids[0]);
        data.execute("UPDATE records SET published = json_set(published, '$.stars', 8) WHERE id = ?1", [only_here]).unwrap();
        data.execute("UPDATE records SET published = json_set(published, '$.stars', 7) WHERE id = ?1", [both]).unwrap();
        exec(&mut *o, kind, &format!("UPDATE gear SET stars = 6 WHERE id = {both}"));
        exec(&mut *o, kind, &format!("DELETE FROM gear WHERE id = {gone}"));
        exec(&mut *o, kind, "INSERT INTO gear(title, stars) VALUES ('外面的', 2)");
        let added = int(&rows(&mut *o, "SELECT id FROM gear WHERE title = '外面的'")[0]["id"]);
        assert!(added > only_here, "{kind:?}: {added} from the counter, past data.db's {only_here}");

        let live = server::move_back(&data, &mut *m.h).unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        assert_eq!(live, 3, "{kind:?}");
        let after = gear(&data);
        let stars = |id: i64| after[&id].0.as_ref().map(|p| p["stars"].clone());
        assert_eq!(after[&gone].0, None, "{kind:?}: deleted there");
        assert_eq!((stars(both), after[&both].1.as_ref().map(|d| d["stars"].clone())), (Some(json!(6)), Some(json!(7))), "{kind:?}: both changed it");
        assert_eq!(stars(only_here), Some(json!(8)), "{kind:?}: only data.db changed it");
        assert_eq!((after[&added].0.as_ref().map(|p| p["title"].clone()), stars(added)), (Some(json!("外面的")), Some(json!(2))), "{kind:?}");
        assert_eq!(after[&both].0.as_ref().unwrap()["_i18n"], before[&both].0.as_ref().unwrap()["_i18n"], "{kind:?}");
        assert_eq!(setting(&data, "content_home"), None, "{kind:?}");
        let next: i64 = data.query_row("SELECT seq FROM sqlite_sequence WHERE name = 'records'", [], |r| r.get(0)).unwrap();
        assert!(next >= added, "{kind:?}: data.db would give {added} again");
        assert_eq!(m.objects(), 0, "{kind:?}: the harness's left there");

        // Moved in again, emptied there at once.
        server::move_in(&data, &mut *m.h, "site").unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        exec(&mut *m.h, kind, "TRUNCATE TABLE gear");
        assert_eq!(server::move_back(&data, &mut *m.h).unwrap_or_else(|e| panic!("{kind:?}: {e}")), 0, "{kind:?}");
        assert!(gear(&data).values().all(|(p, _)| p.is_none()), "{kind:?}");
        assert_eq!(m.objects(), 0, "{kind:?}");
        drop(o);
        m.gone();
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// `gear`'s definition, as data.db has it.
fn gear_def(data: &cms_harness::db::Connection) -> CollectionDef {
    cms_harness::changes::live_defs(data).unwrap().into_iter().find(|(n, _)| n == "gear").unwrap().1
}

/// 5b: what a move to a server leaves when it stops (MySQL commits each table change by itself; a stop between the two
/// commits leaves data.db without the move) is taken away by the next move when it is this data.db's and nothing
/// changed there since: after the triggers, after the bookkeeping alone. A row another program changed since is not
/// taken away: refused, the write kept. Another data.db's content there (another harness), or a `_collections` of
/// the database's own: refused, nothing taken away.
#[test]
fn a_move_to_a_server_that_stopped_is_taken_away_and_one_changed_since_or_not_its_own_is_refused() {
    use cms_harness::owncoll::moved::server;
    let _one = TRIGGERS.lock().unwrap_or_else(|e| e.into_inner());
    for (kind, url) in servers() {
        let dir = scratch::dir();
        let data = gear_site(&dir);
        let mut m = Moved::empty(kind, &url, "stopped");
        let moved = |data: &cms_harness::db::Connection, m: &mut Moved| server::move_in(data, &mut *m.h, "site").unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        moved(&data, &mut m);
        forget(&data);
        // Stopped before the triggers.
        let untriggered = match kind {
            Kind::Postgres => "DROP TRIGGER _hc_log ON gear; DROP TRIGGER _hc_before ON gear; DROP TRIGGER _hc_fixed ON _collections",
            _ => "DROP TRIGGER _hc_ai_gear; DROP TRIGGER _hc_bi_gear; DROP TRIGGER `_hc_collections_insert`",
        };
        m.h.batch(untriggered).unwrap_or_else(|e| panic!("{kind:?}: {}", e.said));
        moved(&data, &mut m);
        forget(&data);
        // Stopped after the bookkeeping, before the definitions.
        m.h.batch("DROP TABLE gear").unwrap();
        m.h.batch("DROP TABLE _collections").unwrap();
        moved(&data, &mut m);
        assert_eq!(gear(&data).len(), 3, "{kind:?}");
        forget(&data);

        // Changed since.
        m.grant("gear");
        let mut o = m.outside();
        exec(&mut *o, kind, "UPDATE gear SET stars = 9 WHERE title = '二'");
        let e = server::move_in(&data, &mut *m.h, "site").unwrap_err();
        assert!(e.contains("之后又被改过"), "{kind:?}: {e}");
        assert_eq!(int(&rows(&mut *o, "SELECT count(*) AS n FROM gear WHERE stars = 9")[0]["n"]), 1, "{kind:?}");

        // As a move back that stopped before the tables went left it: the log as data.db noted it.
        let log = rows(&mut *m.h, "SELECT count(*) AS c, coalesce(sum(n), 0) AS s FROM _hc_changes");
        data.execute("INSERT INTO site_settings(key, value) VALUES ('own_left', ?1)", [format!("{}:{}", int(&log[0]["c"]), int(&log[0]["s"]))]).unwrap();
        moved(&data, &mut m);
        assert_eq!(setting(&data, "own_left"), None, "{kind:?}");
        m.grant("gear");

        // Another data.db's, whatever its log says.
        exec(&mut *m.h, kind, "DELETE FROM _hc_changes");
        let other_dir = scratch::dir();
        let other = gear_site(&other_dir);
        let e = server::move_in(&other, &mut *m.h, "site").unwrap_err();
        assert!(e.contains("别的 harness"), "{kind:?}: {e}");
        assert_eq!(int(&rows(&mut *o, "SELECT count(*) AS n FROM gear")[0]["n"]), 3, "{kind:?}");

        // The database's own `_collections`, beside nothing of the harness's.
        drop(o);
        m.gone();
        let mut m = Moved::empty(kind, &url, "stopped");
        m.h.batch(&owncoll::definitions_table(kind)).unwrap();
        let e = server::move_in(&other, &mut *m.h, "site").unwrap_err();
        assert!(e.contains("_collections"), "{kind:?}: {e}");
        assert_eq!(setting(&other, "content_home"), None, "{kind:?}");
        m.gone();
        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::remove_dir_all(other_dir);
    }
}

/// 5b: a move to a server that fails leaves nothing there (Postgres: its one transaction undone; MySQL, which kept its
/// table changes: taken away at once) and data.db as it was: two live records with one unique title, which the
/// unique index there refuses. Put right, it moves. A move back to a database whose content is not this data.db's
/// (`_hc_place` holds another's name: another harness's, or an address that names the wrong database) is refused,
/// nothing copied in and nothing taken away there.
#[test]
fn a_failed_move_to_a_server_leaves_nothing_and_a_move_back_from_another_data_dbs_content_is_refused() {
    use cms_harness::owncoll::moved::server;
    let _one = TRIGGERS.lock().unwrap_or_else(|e| e.into_inner());
    for (kind, url) in servers() {
        let dir = scratch::dir();
        let data = gear_site(&dir);
        let mut m = Moved::empty(kind, &url, "failed");
        let three = "json_extract(published, '$.title') = '三'";
        data.execute(&format!("UPDATE records SET published = json_set(published, '$.title', '二') WHERE {three}"), []).unwrap();
        let e = server::move_in(&data, &mut *m.h, "site").unwrap_err();
        assert!(e.contains("gear"), "{kind:?}: {e}");
        assert_eq!(m.objects(), 0, "{kind:?}: left there");
        assert_eq!(setting(&data, "content_home"), None, "{kind:?}");
        data.execute("UPDATE records SET published = json_set(published, '$.title', '三') WHERE id = (SELECT max(id) FROM records WHERE collection = 'gear')", []).unwrap();
        assert_eq!(server::move_in(&data, &mut *m.h, "site").unwrap_or_else(|e| panic!("{kind:?}: {e}")), (1, 3), "{kind:?}");

        let (objects, before) = (m.objects(), gear(&data));
        let ours = setting(&data, "own_place").unwrap();
        data.execute("UPDATE site_settings SET value = 'another' WHERE key = 'own_place'", []).unwrap();
        let e = server::move_back(&data, &mut *m.h).unwrap_err();
        assert!(e.contains("不是这份数据"), "{kind:?}: {e}");
        assert_eq!((m.objects(), gear(&data)), (objects, before), "{kind:?}");
        assert_eq!(setting(&data, "content_home").as_deref(), Some("site"), "{kind:?}");
        data.execute("UPDATE site_settings SET value = ?1 WHERE key = 'own_place'", [ours]).unwrap();
        server::move_back(&data, &mut *m.h).unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        assert_eq!(m.objects(), 0, "{kind:?}");
        m.gone();
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// 5b: the move back waits for another program's write there that is not committed yet, and takes it: it holds every
/// writer of the collection tables off before it reads (Postgres: `LOCK TABLE` before the transaction's first read;
/// MySQL: `LOCK TABLES`). Certain: the test sees the move back wait in the server's own lists, then commits.
#[test]
fn a_move_back_from_a_server_waits_for_another_programs_open_write_and_takes_it() {
    use cms_harness::owncoll::moved::server;
    let _one = TRIGGERS.lock().unwrap_or_else(|e| e.into_inner());
    for (kind, url) in servers() {
        let dir = scratch::dir();
        let data = gear_site(&dir);
        let mut m = Moved::empty(kind, &url, "waitback");
        server::move_in(&data, &mut *m.h, "site").unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        m.grant("gear");
        let mut o = m.outside();
        o.batch("START TRANSACTION").unwrap();
        exec(&mut *o, kind, "UPDATE gear SET stars = 11 WHERE title = '二'");
        let (mut h, home) = (m.harness(), dir.clone());
        let back = std::thread::spawn(move || server::move_back(&data_db(&home), &mut *h));
        let waiting = match kind {
            Kind::Postgres => "SELECT count(*) AS n FROM pg_locks l JOIN pg_database d ON d.oid = l.database WHERE NOT l.granted AND d.datname = 'hc_waitback'",
            _ => "SELECT count(*) AS n FROM information_schema.PROCESSLIST WHERE STATE = 'Waiting for table metadata lock' AND DB = 'hc_waitback'",
        };
        let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while int(&rows(&mut *m.admin, waiting)[0]["n"]) == 0 {
            assert!(!back.is_finished(), "{kind:?}: moved back without waiting: {:?}", back.join());
            assert!(std::time::Instant::now() < until, "{kind:?}: never waited");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        o.batch("COMMIT").unwrap();
        back.join().unwrap().unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        let two = gear(&data).into_values().filter_map(|(p, _)| p).find(|p| p["title"] == json!("二")).unwrap();
        assert_eq!(two["stars"], json!(11), "{kind:?}");
        assert_eq!(m.objects(), 0, "{kind:?}");
        drop(o);
        m.gone();
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// What one look whether the log changed costs (run by hand: `--ignored`): the count and the sum of its stamps, one
/// query on a connection kept for it, with 0, 1,000 and 100,000 lines not yet swept; the median and the slowest of
/// 200, in ms, as this machine reaches the server.
#[test]
#[ignore]
fn bench_a_look_at_the_log_on_a_server() {
    let _one = TRIGGERS.lock().unwrap_or_else(|e| e.into_inner());
    for (kind, url) in servers() {
        let mut m = Moved::new(kind, &url, "look", &[&drums("snares")]);
        let mut look = m.harness();
        let mut made = 0;
        for lines in [0, 1_000, 100_000] {
            while made < lines {
                let values: Vec<String> = (made..(made + 1_000).min(lines)).map(|i| format!("('snares', {}, {})", i + 1, i + 1)).collect();
                exec(&mut *m.h, kind, &format!("INSERT INTO _hc_changes(tbl, id, n) VALUES {}", values.join(", ")));
                made += values.len();
            }
            let mut took: Vec<f64> = (0..200)
                .map(|_| {
                    let at = std::time::Instant::now();
                    look.run("SELECT count(*) AS c, coalesce(sum(n), 0) AS s FROM _hc_changes", &[], Want::One).unwrap();
                    at.elapsed().as_secs_f64() * 1000.0
                })
                .collect();
            took.sort_by(f64::total_cmp);
            let version = rows(&mut *m.h, if kind == Kind::Postgres { "SELECT current_setting('server_version') AS v" } else { "SELECT VERSION() AS v" })[0]["v"].clone();
            eprintln!("LOOK {kind:?} {version}: {lines} lines: median {:.3} ms, slowest {:.3} ms", took[100], took[199]);
        }
        drop(look);
        m.gone();
    }
}

/// `HC_SYSTEM_DB_SITE` names `m`'s database, as the harness's role, while it lives: system `site`'s own database is
/// that server's. Only under `TRIGGERS`, which every test here that opens a site holds.
struct OnServer;

impl OnServer {
    fn new(m: &Moved) -> OnServer {
        std::env::set_var("HC_SYSTEM_DB_SITE", url_as(&m.url, &format!("hc_h_{}", m.tag), &format!("hc_{}", m.tag)));
        OnServer
    }
}

impl Drop for OnServer {
    fn drop(&mut self) {
        std::env::remove_var("HC_SYSTEM_DB_SITE");
    }
}

/// The environment in `dir` as a server opens it (a new folder: its site moved to its own database at the start).
fn open_site(dir: &std::path::Path) -> cms_harness::Shared {
    let env = cms_harness::store::open_environment(dir, &dir.join("harness.db")).unwrap();
    let app = cms_harness::App::new(env.ledger, env.site, dir.to_path_buf(), "http://127.0.0.1:4200".into(), "测试站".into());
    cms_harness::systems::open_all(&app).unwrap();
    app.shield.set_config(cms_harness::shield::Config { mode: cms_harness::shield::Mode::Off, ..Default::default() });
    app
}

/// A site in a new folder whose own database is a server's (`OnServer`): moved there at its start, then a live
/// collection `notes` (a unique title, a number) with records 一 and 二, made in the admin and published.
fn server_site(dir: &std::path::Path) -> cms_harness::Shared {
    let app = open_site(dir);
    ok(&app, &builder(), "create_collection", json!({"name": "notes", "title": "留言", "read": "public", "note": "x", "fields": [
        {"name": "title", "title": "标题", "type": "text", "unique": true}, {"name": "stars", "title": "评分", "type": "number"}]}));
    for (title, stars) in [("一", 1), ("二", 2)] {
        ok(&app, &builder(), "create_record", json!({"collection": "notes", "data": {"title": title, "stars": stars}, "note": "x"}));
    }
    publish_all(&app);
    app
}

/// `notes` as data.db has it live, and as the table there has it: `(id, title, stars)` by id.
type Notes = Vec<(i64, String, Option<f64>)>;
fn alike(app: &cms_harness::Shared, m: &mut Moved) -> (Notes, Notes) {
    let here: Notes = {
        let c = app.conn();
        let mut st = c.prepare("SELECT id, json_extract(published, '$.title'), json_extract(published, '$.stars') FROM records WHERE collection = 'notes' AND published IS NOT NULL ORDER BY id").unwrap();
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
        rows.collect::<Result<_, _>>().unwrap()
    };
    let there = rows(&mut *m.h, "SELECT id, title, stars FROM notes ORDER BY id").iter().map(|r| (int(&r["id"]), r["title"].as_str().unwrap().to_string(), r["stars"].as_f64())).collect();
    (here, there)
}

/// Record `title` of `notes` in data.db: its id, live stars and draft stars.
fn note(app: &cms_harness::Shared, title: &str) -> (i64, Option<f64>, Option<f64>) {
    let sql = "SELECT id, json_extract(published, '$.stars'), json_extract(draft, '$.stars') FROM records WHERE collection = 'notes' AND coalesce(json_extract(published, '$.title'), json_extract(draft, '$.title')) = ?1";
    app.conn().query_row(sql, [title], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap()
}

async fn ask(app: &cms_harness::Shared, path: &str) -> (axum::http::StatusCode, Value) {
    use tower::ServiceExt;
    static PEER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
    let n = PEER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let peer: std::net::SocketAddr = format!("10.9.{}.{}:4000", n / 250 % 250, 1 + n % 250).parse().unwrap();
    let req = axum::http::Request::get(path)
        .header(axum::http::header::USER_AGENT, "Mozilla/5.0 Chrome/130.0 Safari/537.36")
        .extension(axum::extract::ConnectInfo(peer))
        .body(axum::body::Body::empty())
        .unwrap();
    let resp = cms_harness::api::router(app.clone()).oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

/// `paths` asked at once while the test holds the writer, then let go: the runs share batches.
async fn at_once(app: &cms_harness::Shared, paths: Vec<String>) -> Vec<(axum::http::StatusCode, Value)> {
    let held = app.conn();
    let tasks: Vec<_> = paths.into_iter().map(|p| {
        let app = app.clone();
        tokio::spawn(async move { ask(&app, &p).await })
    }).collect();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    drop(held);
    let mut out = vec![];
    for t in tasks {
        out.push(t.await.unwrap());
    }
    out
}

/// Function `one`, which makes a note titled `n`, published, its runs batched.
fn with_one(app: &cms_harness::Shared) {
    ok(app, &builder(), "write_site_file", json!({"path": "_fn/one.js", "content": "export default function (req) { return db.create('notes', { title: req.query.n, stars: 1 }) }", "note": "t"}));
    publish_all(app);
    batched(app);
}

fn batched(app: &cms_harness::Shared) {
    app.site().fn_writes.lock().unwrap().insert("/_fn/one".to_string());
    app.site().fn_quick.lock().unwrap().insert("/_fn/one".to_string());
}

/// 5c: a site whose own database is a server's is moved there at its start, and every write goes there first: a
/// release that makes a collection (its table follows), records made in the admin (numbered by the counter there),
/// another program's row (copied in), a change both made (refused, settled: the server's live, data.db's its draft),
/// a field added (the table changed in place), a function's runs in batches, and a record whose unique title is
/// another program's row's not yet copied in: refused, that row never written over (MySQL's `ON DUPLICATE KEY` would).
#[test]
fn a_site_on_a_server_is_moved_there_at_its_start_and_every_write_goes_there_first() {
    use cms_harness::owncoll::moved;
    let _one = TRIGGERS.lock().unwrap_or_else(|e| e.into_inner());
    for (kind, url) in servers() {
        let mut m = Moved::empty(kind, &url, "writes");
        let on = OnServer::new(&m);
        let dir = scratch::dir();
        let app = server_site(&dir);
        assert_eq!(setting(&app.conn(), "content_home").as_deref(), Some("site"), "{kind:?}");
        let (here, there) = alike(&app, &mut m);
        assert_eq!((here.len(), &here), (2, &there), "{kind:?}");

        m.grant("notes");
        let mut o = m.outside();
        exec(&mut *o, kind, "INSERT INTO notes(title, stars) VALUES ('外面', 3)");
        let sys = app.system("site").unwrap();
        moved::catch_up(&sys).unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        let (here, there) = alike(&app, &mut m);
        assert_eq!((here.len(), &here), (3, &there), "{kind:?}");
        ok(&app, &builder(), "create_record", json!({"collection": "notes", "data": {"title": "三", "stars": 3}, "note": "x"}));
        publish_all(&app);
        let (here, there) = alike(&app, &mut m);
        assert_eq!(here, there, "{kind:?}");
        assert!(note(&app, "三").0 > note(&app, "外面").0, "{kind:?}: {here:?}");

        // Both changed 一: refused, then the server's is live and data.db's its draft.
        let one = note(&app, "一").0;
        exec(&mut *o, kind, "UPDATE notes SET stars = 9 WHERE title = '一'");
        ok(&app, &builder(), "update_record", json!({"id": one, "data": {"stars": 7}, "note": "x"}));
        let e = cms_harness::tools::call(&app, &builder(), "publish", json!({"note": "x"})).unwrap_err();
        assert!(e.contains("别的程序改过"), "{kind:?}: {e}");
        assert_eq!(note(&app, "一"), (one, Some(9.0), Some(7.0)), "{kind:?}");
        ok(&app, &builder(), "discard_draft", json!({"targets": [format!("record:{one}")], "note": "留网站上的"}));
        let (here, there) = alike(&app, &mut m);
        assert_eq!(here, there, "{kind:?}");

        // A field added: the table there changed in place, its rows kept.
        ok(&app, &builder(), "update_collection", json!({"name": "notes", "note": "加字段", "add_fields": [{"name": "memo", "title": "备注", "type": "text"}]}));
        ok(&app, &builder(), "update_record", json!({"id": one, "data": {"memo": "记"}, "note": "x"}));
        publish_all(&app);
        assert_eq!(rows(&mut *m.h, &format!("SELECT memo FROM notes WHERE id = {one}"))[0]["memo"], json!("记"), "{kind:?}");
        let (here, there) = alike(&app, &mut m);
        assert_eq!(here, there, "{kind:?}");

        // A function's runs, sharing batches.
        with_one(&app);
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(8).enable_all().build().unwrap();
        for (status, body) in runtime.block_on(at_once(&app, (0..6).map(|i| format!("/_fn/one?n=f{i}")).collect())) {
            assert_eq!(status, axum::http::StatusCode::OK, "{kind:?}: {body}");
        }
        let (here, there) = alike(&app, &mut m);
        assert_eq!(here, there, "{kind:?}");
        assert_eq!(here.iter().filter(|n| n.1.starts_with('f')).count(), 6, "{kind:?}");

        // Another program's row with a title, not copied in yet, and a new record with the same: refused.
        exec(&mut *o, kind, "INSERT INTO notes(title, stars) VALUES ('撞', 2)");
        let theirs = rows(&mut *o, "SELECT id, stars FROM notes WHERE title = '撞'");
        ok(&app, &builder(), "create_record", json!({"collection": "notes", "data": {"title": "撞", "stars": 5}, "note": "x"}));
        let e = cms_harness::tools::call(&app, &builder(), "publish", json!({"note": "x"})).unwrap_err();
        eprintln!("{kind:?}: {e}");
        assert_eq!(rows(&mut *o, "SELECT id, stars FROM notes WHERE title = '撞'"), theirs, "{kind:?}: written over");
        drop((o, app, on));
        m.gone();
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// 5c: a read on a system whose content is on a server never waits for a look there (the look is the catch-up's, on
/// its own thread): five reads while another program holds the log so that a look there waits; and another
/// program's write is seen within the bound the documents state (`FRESH`, then one pass).
#[test]
fn a_read_on_a_server_never_waits_for_a_look_there_and_another_programs_write_is_seen_soon() {
    use std::time::{Duration, Instant};
    let _one = TRIGGERS.lock().unwrap_or_else(|e| e.into_inner());
    for (kind, url) in servers() {
        let mut m = Moved::empty(kind, &url, "fresh");
        let on = OnServer::new(&m);
        let dir = scratch::dir();
        let app = server_site(&dir);
        let sys = app.system("site").unwrap();
        let mut holder = m.harness();
        holder.batch(if kind == Kind::Postgres { "BEGIN; LOCK TABLE _hc_changes IN ACCESS EXCLUSIVE MODE" } else { "LOCK TABLES _hc_changes WRITE" }).unwrap();
        let mut slowest = Duration::ZERO;
        for _ in 0..5 {
            std::thread::sleep(cms_harness::cache::FRESH + Duration::from_millis(20));
            let at = Instant::now();
            drop(sys.read());
            slowest = slowest.max(at.elapsed());
        }
        holder.batch(if kind == Kind::Postgres { "COMMIT" } else { "UNLOCK TABLES" }).unwrap();
        assert!(slowest < Duration::from_millis(50), "{kind:?}: a read waited {slowest:?}");

        m.grant("notes");
        let mut o = m.outside();
        exec(&mut *o, kind, "UPDATE notes SET stars = 8 WHERE title = '二'");
        let at = Instant::now();
        while note(&app, "二").1 != Some(8.0) {
            assert!(at.elapsed() < Duration::from_secs(10), "{kind:?}: never seen");
            drop(sys.read());
            std::thread::sleep(Duration::from_millis(10));
        }
        eprintln!("{kind:?}: another program's write seen after {:?}", at.elapsed());
        assert!(at.elapsed() < Duration::from_secs(2), "{kind:?}: seen after {:?}", at.elapsed());
        drop((holder, o, sys, app, on));
        m.gone();
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// 5d: a look there with nothing due (the catch-up's, on its thread, which holds the system's writer) waits a short
/// while at most: another program holding the log for 8 s holds a write here for about 2 s, not 8 (nor a minute).
#[test]
fn a_look_there_holds_the_systems_writer_briefly_when_another_program_holds_the_log() {
    use std::time::{Duration, Instant};
    let _one = TRIGGERS.lock().unwrap_or_else(|e| e.into_inner());
    for (kind, url) in servers() {
        let m = Moved::empty(kind, &url, "brief");
        let on = OnServer::new(&m);
        let dir = scratch::dir();
        let app = server_site(&dir);
        let sys = app.system("site").unwrap();
        while sys.catching_up() {
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut holder = m.harness();
        holder.batch(if kind == Kind::Postgres { "BEGIN; LOCK TABLE _hc_changes IN ACCESS EXCLUSIVE MODE" } else { "LOCK TABLES _hc_changes WRITE" }).unwrap();
        let held = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(8));
            holder.batch(if kind == Kind::Postgres { "COMMIT" } else { "UNLOCK TABLES" }).unwrap();
            holder
        });
        std::thread::sleep(cms_harness::cache::FRESH + Duration::from_millis(20));
        drop(sys.read());
        assert!(sys.catching_up(), "{kind:?}: no look began");
        std::thread::sleep(Duration::from_millis(300));
        let at = Instant::now();
        drop(sys.conn());
        let waited = at.elapsed();
        drop(held.join().unwrap());
        eprintln!("{kind:?}: a write waited {waited:?} for a look");
        assert!(waited < Duration::from_secs(4), "{kind:?}: a write waited {waited:?} for a look");
        while sys.catching_up() {
            std::thread::sleep(Duration::from_millis(10));
        }
        drop((sys, app, on));
        m.gone();
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// After review: a record made here without the admin (a function's `db.create`, a visitor's submission:
/// `access::insert_live`) takes its number from the counter there, as one made in the admin does: never the number
/// of a row another program just added there and data.db has not copied yet. Then runs that make records while
/// another program adds rows are all answered 200, both sides alike.
#[test]
fn a_record_made_here_never_takes_the_number_of_another_programs_new_row_there() {
    let _one = TRIGGERS.lock().unwrap_or_else(|e| e.into_inner());
    for (kind, url) in servers() {
        let mut m = Moved::empty(kind, &url, "numbered");
        let on = OnServer::new(&m);
        let dir = scratch::dir();
        let app = server_site(&dir);
        with_one(&app);
        m.grant("notes");
        let mut o = m.outside();
        {
            // The writer held throughout: no catch-up copies their row first.
            let c = app.conn();
            exec(&mut *o, kind, "INSERT INTO notes(title, stars) VALUES ('外面', 2)");
            let id = rows(&mut *o, "SELECT id FROM notes WHERE title = '外面'")[0]["id"].clone();
            let theirs = id.as_i64().or_else(|| id.as_str().and_then(|s| s.parse().ok()));
            let (def, _) = cms_harness::changes::collection_view(&c, "notes").unwrap().unwrap();
            c.execute_batch("BEGIN").unwrap();
            let mine = cms_harness::access::insert_live(&c, &def, &[json!({"title": "这里", "stars": 1})], None, false, "x", "x");
            // And a list of three at once, as `db.create` with a list makes them.
            let three = ["甲", "乙", "丙"].map(|t| json!({"title": t, "stars": 1}));
            let list = cms_harness::access::insert_live(&c, &def, &three, None, false, "x", "x");
            c.execute_batch("ROLLBACK").unwrap();
            let mine = mine.unwrap_or_else(|e| panic!("{kind:?}: {e}"))[0];
            assert!(Some(mine) != theirs, "{kind:?}: a record made here took {mine}, the number of another program's new row there");
            let list = list.unwrap_or_else(|e| panic!("{kind:?}: {e}"));
            assert_eq!(list.len(), 3, "{kind:?}");
            assert!(list.iter().all(|id| Some(*id) != theirs && *id != mine), "{kind:?}: {list:?}, theirs {theirs:?}, mine {mine}");
        }
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(8).enable_all().build().unwrap();
        for round in 0..3 {
            exec(&mut *o, kind, &format!("INSERT INTO notes(title, stars) VALUES ('外面 {round}', 2)"));
            for (status, body) in runtime.block_on(at_once(&app, (0..6).map(|i| format!("/_fn/one?n=r{round}-{i}")).collect())) {
                assert_eq!(status, axum::http::StatusCode::OK, "{kind:?} round {round}: {body}\n{}", cms_harness::func::log(&app.conn(), Some("/_fn/one"), 20).unwrap());
            }
        }
        cms_harness::owncoll::moved::catch_up(&app.system("site").unwrap()).unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        let (here, there) = alike(&app, &mut m);
        assert_eq!(here, there, "{kind:?}");
        drop((o, app, on));
        m.gone();
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// After review: a catch-up that must happen (a start's, a take-out's, a backup's: `moved::catch_up`) waits for the
/// log as long as a move does, not the background look's 2 s: a log another program holds for 4 s, and it goes through.
#[test]
fn a_catch_up_that_must_happen_waits_for_a_log_held_a_few_seconds() {
    use cms_harness::owncoll::moved;
    use std::time::Duration;
    let _one = TRIGGERS.lock().unwrap_or_else(|e| e.into_inner());
    for (kind, url) in servers() {
        let m = Moved::empty(kind, &url, "patient");
        let on = OnServer::new(&m);
        let dir = scratch::dir();
        let app = server_site(&dir);
        let sys = app.system("site").unwrap();
        while sys.catching_up() {
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut holder = m.harness();
        holder.batch(if kind == Kind::Postgres { "BEGIN; LOCK TABLE _hc_changes IN ACCESS EXCLUSIVE MODE" } else { "LOCK TABLES _hc_changes WRITE" }).unwrap();
        let held = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(4));
            holder.batch(if kind == Kind::Postgres { "COMMIT" } else { "UNLOCK TABLES" }).unwrap();
            holder
        });
        let tried = moved::catch_up(&sys);
        drop(held.join().unwrap());
        tried.unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        drop((sys, app, on));
        m.gone();
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// 5c: `move-content` to a server and back runs on a connection of its own: the system's pooled connections have
/// none of its limits on them afterwards; nor after a publish and a look, which set theirs on their own.
#[test]
fn the_move_to_a_server_and_back_leaves_no_limit_on_the_systems_pooled_connections() {
    use cms_harness::owncoll::moved;
    let _one = TRIGGERS.lock().unwrap_or_else(|e| e.into_inner());
    for (kind, url) in servers() {
        let mut m = Moved::empty(kind, &url, "pooled");
        let on = OnServer::new(&m);
        let dir = scratch::dir();
        let app = server_site(&dir);
        let sys = app.system("site").unwrap();
        let limits = || {
            let pool = sys.own_conns().unwrap();
            let mut c = pool.take(Some(std::time::Instant::now() + std::time::Duration::from_secs(5))).unwrap();
            let got = rows(&mut *c, match kind {
                Kind::Postgres => "SELECT current_setting('lock_timeout') AS a, current_setting('statement_timeout') AS b",
                _ => "SELECT @@SESSION.lock_wait_timeout AS a, @@SESSION.innodb_lock_wait_timeout AS b",
            });
            pool.give(c);
            got
        };
        let before = limits();
        moved::move_out(&sys).unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        assert_eq!(limits(), before, "{kind:?}: after the move back");
        moved::move_in(&sys).unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        assert_eq!(limits(), before, "{kind:?}: after the move");
        // A write's push and a look set their own limits there, on connections of their own.
        ok(&app, &builder(), "create_record", json!({"collection": "notes", "data": {"title": "三", "stars": 3}, "note": "x"}));
        publish_all(&app);
        moved::catch_up(&sys).unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        assert_eq!(limits(), before, "{kind:?}: after a publish and a look");
        let (here, there) = alike(&app, &mut m);
        assert_eq!((here.len(), &here), (3, &there), "{kind:?}");
        drop((sys, app, on));
        m.gone();
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// The child of `stops_between_the_two_commits_on_a_server_are_caught_up_at_start`: in folder `HC_TEST_OWNCOLL_DIR`
/// (its site's own database the server `HC_SYSTEM_DB_SITE` names, as its parent's), does `HC_TEST_OWNCOLL_DO`, stopped
/// by `HC_TEST_OWNCOLL_CRASH` between its two commits.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore]
async fn child_on_a_server() {
    use cms_harness::owncoll::moved;
    let Ok(dir) = std::env::var("HC_TEST_OWNCOLL_DIR") else { return };
    let app = open_site(std::path::Path::new(&dir));
    match std::env::var("HC_TEST_OWNCOLL_DO").unwrap_or_default().as_str() {
        "write" => {
            ok(&app, &builder(), "update_record", json!({"id": note(&app, "二").0, "data": {"stars": 6}, "note": "x"}));
            let _ = cms_harness::tools::call(&app, &builder(), "publish", json!({"note": "x"}));
        }
        "batch" => {
            batched(&app);
            let _ = at_once(&app, (0..6).map(|i| format!("/_fn/one?n=c{i}")).collect()).await;
        }
        "move" => drop(moved::move_in(&app.system("site").unwrap())),
        "back" => drop(moved::move_out(&app.system("site").unwrap())),
        _ => return,
    }
    unreachable!("stopped between the two commits");
}

/// `child_on_a_server` in a process of its own, doing `what`, stopped at `crash`.
fn stopped(dir: &std::path::Path, what: &str, crash: &str) {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child_on_a_server", "--ignored", "--nocapture", "--test-threads=1"])
        .env("HC_TEST_OWNCOLL_DIR", dir)
        .env("HC_TEST_OWNCOLL_DO", what)
        .env("HC_TEST_OWNCOLL_CRASH", crash)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{what}: the child was to stop: {said}");
    assert!(!said.contains("unreachable") && !said.contains("panicked"), "{what}: it did not stop where it was to: {said}");
}

/// 5c: real stops (a child process aborted at the hook, as on SQLite) between the two commits on a server, each
/// followed by a start and the checks the SQLite stop tests make. A release's write and a batch of function runs:
/// committed there, not in data.db; the start copies them in, nothing left in the outbox. The other way round cannot
/// come from a stop on a server (a write commits there first, always), only from a program that wrote data.db alone:
/// the start writes it there. The move back, stopped after data.db took the content back: the tables there stay until
/// the next move takes them away. The move, stopped after the server committed: data.db as it was, and the next move
/// takes what is there away and moves again.
#[test]
fn stops_between_the_two_commits_on_a_server_are_caught_up_at_start() {
    use cms_harness::owncoll::moved;
    let _one = TRIGGERS.lock().unwrap_or_else(|e| e.into_inner());
    for (kind, url) in servers() {
        let mut m = Moved::empty(kind, &url, "stops");
        let on = OnServer::new(&m);
        let dir = scratch::dir();
        let app = server_site(&dir);
        with_one(&app);
        drop(app);
        let out_empty = |app: &cms_harness::Shared| app.conn().query_row("SELECT count(*) FROM own_out", [], |r| r.get::<_, i64>(0)).unwrap() == 0;

        stopped(&dir, "write", "between");
        assert_eq!(rows(&mut *m.h, "SELECT stars FROM notes WHERE title = '二'")[0]["stars"].as_f64(), Some(6.0), "{kind:?}");
        let app = open_site(&dir);
        assert_eq!(note(&app, "二").1, Some(2.0), "{kind:?}");
        cms_harness::systems::starting(&app);
        assert_eq!(note(&app, "二").1, Some(6.0), "{kind:?}");
        let (here, there) = alike(&app, &mut m);
        assert_eq!(here, there, "{kind:?}");
        assert!(out_empty(&app), "{kind:?}");
        drop(app);

        stopped(&dir, "batch", "between");
        let n = int(&rows(&mut *m.h, "SELECT count(*) AS n FROM notes WHERE title LIKE 'c%'")[0]["n"]);
        assert!(n >= 1, "{kind:?}: the first batch is there");
        let app = open_site(&dir);
        assert_eq!(alike(&app, &mut m).0.iter().filter(|x| x.1.starts_with('c')).count(), 0, "{kind:?}");
        cms_harness::systems::starting(&app);
        let (here, there) = alike(&app, &mut m);
        assert_eq!(here, there, "{kind:?}");
        assert_eq!(here.iter().filter(|x| x.1.starts_with('c')).count() as i64, n, "{kind:?}");
        assert!(out_empty(&app), "{kind:?}");

        // data.db written alone (by a program before this one): its outbox goes there at the start.
        app.conn().execute("UPDATE records SET published = json_set(published, '$.stars', 5) WHERE json_extract(published, '$.title') = '一'", []).unwrap();
        drop(app);
        let app = open_site(&dir);
        cms_harness::systems::starting(&app);
        assert_eq!(rows(&mut *m.h, "SELECT stars FROM notes WHERE title = '一'")[0]["stars"].as_f64(), Some(5.0), "{kind:?}");
        assert!(out_empty(&app), "{kind:?}");
        let objects = m.objects();
        drop(app);

        stopped(&dir, "back", "back");
        let app = open_site(&dir);
        assert_eq!(setting(&app.conn(), "content_home"), None, "{kind:?}");
        assert!(setting(&app.conn(), "own_left").is_some(), "{kind:?}");
        assert_eq!(m.objects(), objects, "{kind:?}: the tables there stay");
        cms_harness::systems::starting(&app);
        let sys = app.system("site").unwrap();
        moved::move_in(&sys).unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        let (here, there) = alike(&app, &mut m);
        assert_eq!(here, there, "{kind:?}");
        moved::move_out(&sys).unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        drop((sys, app));

        stopped(&dir, "move", "move-between");
        let app = open_site(&dir);
        assert_eq!(setting(&app.conn(), "content_home"), None, "{kind:?}");
        assert!(m.objects() > 0, "{kind:?}: the move's tables there");
        let sys = app.system("site").unwrap();
        moved::move_in(&sys).unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        let (here, there) = alike(&app, &mut m);
        assert_eq!(here, there, "{kind:?}");
        drop((sys, app, on));
        m.gone();
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// 5c: another program's change to a record committed after a write's pass there read the log and the rows, before
/// it writes the record: refused as a conflict (the row locked as it is now and its line looked at: Postgres refuses
/// it by itself, a serialization failure), the other program's change kept, never written over.
#[test]
fn a_change_another_program_commits_between_a_writes_pass_and_its_write_on_a_server_is_a_conflict() {
    use cms_harness::owncoll::moved::server;
    let _one = TRIGGERS.lock().unwrap_or_else(|e| e.into_inner());
    for (kind, url) in servers() {
        let mut m = Moved::empty(kind, &url, "between");
        let on = OnServer::new(&m);
        let dir = scratch::dir();
        let app = server_site(&dir);
        let one = note(&app, "一").0;
        m.grant("notes");
        let (mut o, mut h) = (m.outside(), m.harness());
        {
            let data = app.conn();
            let data: &cms_harness::db::Connection = &data;
            let tx = data.savepoint("hc_test").unwrap();
            data.execute("UPDATE records SET published = json_set(published, '$.stars', 4) WHERE id = ?1", [one]).unwrap();
            let e = server::push_between(data, &mut *h, &mut || exec(&mut *o, kind, "UPDATE notes SET stars = 8 WHERE title = '一'")).unwrap_err();
            assert!(e.contains("别的程序改过"), "{kind:?}: {e}");
            drop(tx);
        }
        assert_eq!(rows(&mut *m.h, "SELECT stars FROM notes WHERE title = '一'")[0]["stars"].as_f64(), Some(8.0), "{kind:?}: written over");
        drop((o, h, app, on));
        m.gone();
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// 5c: a field taken away keeps its column on MySQL (no table change in the release's transaction there); brought back
/// with another type, its column takes that type, and the records' values of the new field are written there as such.
#[test]
fn a_field_taken_away_and_brought_back_with_another_type_on_a_server_takes_its_new_type_there() {
    let _one = TRIGGERS.lock().unwrap_or_else(|e| e.into_inner());
    for (kind, url) in servers() {
        let mut m = Moved::empty(kind, &url, "back_type");
        let on = OnServer::new(&m);
        let dir = scratch::dir();
        let app = server_site(&dir);
        ok(&app, &builder(), "update_collection", json!({"name": "notes", "note": "x", "add_fields": [{"name": "memo", "title": "备注", "type": "text"}]}));
        publish_all(&app);
        ok(&app, &builder(), "update_collection", json!({"name": "notes", "note": "x", "remove_fields": ["memo"]}));
        publish_all(&app);
        ok(&app, &builder(), "update_collection", json!({"name": "notes", "note": "x", "add_fields": [{"name": "memo", "title": "备注", "type": "number"}]}));
        let (one, _, _) = note(&app, "一");
        ok(&app, &builder(), "update_record", json!({"id": one, "data": {"memo": 5}, "note": "x"}));
        publish_all(&app);
        let there = rows(&mut *m.h, &format!("SELECT memo FROM notes WHERE id = {one}"));
        assert_eq!(there[0]["memo"].as_f64(), Some(5.0), "{kind:?}: {there:?}");
        drop((app, on));
        m.gone();
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// 5d: a take-out of a system whose content is in its own database on a server: that database stays the place of
/// record, and the take-out's collections (`data/collections/`, `data/collections.db`) are named a snapshot of it in
/// its README; data.db's name for itself there (`own_place`) is in none of its files.
#[test]
fn a_take_out_of_a_system_whose_content_is_on_a_server_names_its_copy_a_snapshot() {
    let _one = TRIGGERS.lock().unwrap_or_else(|e| e.into_inner());
    for (kind, url) in servers() {
        let mut m = Moved::empty(kind, &url, "takeout");
        let on = OnServer::new(&m);
        let dir = scratch::dir();
        let app = server_site(&dir);
        m.grant("notes");
        let mut o = m.outside();
        exec(&mut *o, kind, "INSERT INTO notes(title, stars) VALUES ('外面', 3)");
        let out = dir.join("out");
        let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        runtime.block_on(cms_harness::export::take_out(&app, &app.site(), &out)).unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        let listed: Value = serde_json::from_str(&std::fs::read_to_string(out.join("data/collections/notes.json")).unwrap()).unwrap();
        let mut titles: Vec<String> = listed["records"].as_array().unwrap().iter().map(|r| r["title"].as_str().unwrap().to_string()).collect();
        titles.sort();
        assert_eq!(titles, ["一", "二", "外面"], "{kind:?}");
        let c = cms_harness::db::Connection::open(out.join("data/collections.db")).unwrap();
        assert_eq!(c.query_row("SELECT count(*) FROM notes", [], |r| r.get::<_, i64>(0)).unwrap(), 3, "{kind:?}");
        assert!(!out.join("data/app.db").exists(), "{kind:?}");
        let readme = std::fs::read_to_string(out.join("README.md")).unwrap();
        assert!(readme.contains("快照"), "{kind:?}: {readme}");
        let token = setting(&app.conn(), "own_place").unwrap();
        for f in walk(&out) {
            let bytes = std::fs::read(&f).unwrap();
            assert!(!bytes.windows(token.len()).any(|w| w == token.as_bytes()), "{kind:?}: {} holds own_place", f.display());
        }
        drop((app, on));
        m.gone();
        let _ = std::fs::remove_dir_all(dir);
    }
}

fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = vec![];
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        match p.is_dir() {
            true => out.extend(walk(&p)),
            false => out.push(p),
        }
    }
    out
}

/// 5d: an 端 moved into a system whose content is in its own database on a server is refused, in words that say to move
/// the content back first (`move-content <system> --back`), and nothing changes; moved back, it goes. (Out of a system
/// on a server an 端 never moves: its own data there is not the harness's, `appdata::has_own_tables`.)
#[test]
fn an_end_move_into_a_system_whose_content_is_on_a_server_is_refused_until_it_is_moved_back() {
    use cms_harness::owncoll::moved;
    let _one = TRIGGERS.lock().unwrap_or_else(|e| e.into_inner());
    for (kind, url) in servers() {
        let m = Moved::empty(kind, &url, "endmove");
        std::env::set_var("HC_SYSTEM_DB_STAFF", url_as(&m.url, &format!("hc_h_{}", m.tag), &format!("hc_{}", m.tag)));
        let dir = scratch::dir();
        let app = open_site(&dir);
        cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
        ok(&app, &builder(), "create_system", json!({"name": "staff", "title": "员工", "note": "x"}));
        let staff = app.system("staff").unwrap();
        assert!(moved::is_moved(&staff.read()).unwrap(), "{kind:?}");
        ok(&app, &builder(), "set_end", json!({"name": "b", "title": "b 端", "note": "x"}));
        publish_all(&app);
        let move_b = json!({"name": "b", "to": "staff", "confirm": "b", "note": "x"});
        let said = err(&app, &builder(), "move_end", move_b.clone());
        assert!(said.contains("move-content staff --back"), "{kind:?}: {said}");
        assert_eq!(ok(&app, &builder(), "list_ends", json!({"system": "staff"})).as_array().map(Vec::len), Some(0), "{kind:?}");
        moved::move_out(&staff).unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        ok(&app, &builder(), "move_end", move_b);
        assert_eq!(ok(&app, &builder(), "list_ends", json!({"system": "staff"})).as_array().map(Vec::len), Some(1), "{kind:?}");
        // A system made for an 端 whose own database is on a server keeps its content in data.db, as one did before:
        // the 端's collections come into it there.
        let annex = Moved::empty(kind, &url, "endmade");
        std::env::set_var("HC_SYSTEM_DB_ANNEX", url_as(&annex.url, &format!("hc_h_{}", annex.tag), &format!("hc_{}", annex.tag)));
        ok(&app, &builder(), "set_end", json!({"name": "c", "title": "c 端", "note": "x"}));
        publish_all(&app);
        ok(&app, &builder(), "move_end", json!({"name": "c", "to": "annex", "new_title": "附楼", "confirm": "c", "note": "x"}));
        let made = app.system("annex").unwrap();
        assert!(!moved::is_moved(&made.read()).unwrap(), "{kind:?}");
        assert_eq!(ok(&app, &builder(), "list_ends", json!({"system": "annex"})).as_array().map(Vec::len), Some(1), "{kind:?}");
        drop((made, staff, app));
        std::env::remove_var("HC_SYSTEM_DB_STAFF");
        std::env::remove_var("HC_SYSTEM_DB_ANNEX");
        annex.gone();
        m.gone();
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// 5d: the move to a server and back read and write data.db's records a piece at a time (4,096, or fewer past 4 MB)
/// and the rows there a page at a time: 5,000 records of about 2 KB move there and back whole, and the rows another
/// program deleted there meanwhile, on either side of a page's or a piece's edge and the last, leave the site.
#[test]
fn many_records_move_to_a_server_and_back_a_piece_at_a_time() {
    use cms_harness::owncoll::moved;
    let _one = TRIGGERS.lock().unwrap_or_else(|e| e.into_inner());
    for (kind, url) in servers() {
        let mut m = Moved::empty(kind, &url, "pieces");
        let on = OnServer::new(&m);
        let dir = scratch::dir();
        let app = open_site(&dir);
        ok(&app, &builder(), "create_collection", json!({"name": "items", "title": "Items", "read": "public", "note": "x", "fields": [{"name": "title", "title": "Title", "type": "text"}]}));
        publish_all(&app);
        let sys = app.site();
        moved::move_out(&sys).unwrap();
        sys.conn().execute_batch("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 5000) INSERT INTO records(collection, published, slug) SELECT 'items', json_object('title', printf('%.2000c', 'x') || i), 'r' || i FROM n;").unwrap();
        let ids: Vec<i64> = {
            let c = sys.conn();
            let mut st = c.prepare("SELECT id FROM records WHERE collection = 'items' ORDER BY id").unwrap();
            let rows = st.query_map([], |r| r.get(0)).unwrap();
            rows.collect::<Result<_, _>>().unwrap()
        };
        moved::move_in(&sys).unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        assert_eq!(int(&rows(&mut *m.h, "SELECT count(*) AS n FROM items")[0]["n"]), 5000, "{kind:?}");
        let gone: Vec<i64> = [499, 500, 2047, 2048, 4095, 4096, 4999].iter().map(|i| ids[*i]).collect();
        m.grant("items");
        let mut o = m.outside();
        exec(&mut *o, kind, &format!("DELETE FROM items WHERE id IN ({})", gone.iter().map(i64::to_string).collect::<Vec<_>>().join(", ")));
        moved::move_out(&sys).unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        let live: Vec<i64> = {
            let c = sys.conn();
            let mut st = c.prepare("SELECT id FROM records WHERE collection = 'items' AND published IS NOT NULL ORDER BY id").unwrap();
            let rows = st.query_map([], |r| r.get(0)).unwrap();
            rows.collect::<Result<_, _>>().unwrap()
        };
        assert_eq!(live, ids.iter().copied().filter(|id| !gone.contains(id)).collect::<Vec<_>>(), "{kind:?}");
        drop((sys, app, on));
        m.gone();
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// 5d: a site made new whose server refuses the harness's triggers (MySQL with the binary log on, ERROR 1419) is made
/// all the same, its content kept in data.db, why said in the server's log; `move-content` moves it once the server's
/// owner allows them. (One whose server does not answer: tests/owncoll_new.rs.)
#[test]
fn a_site_made_new_on_a_mysql_that_refuses_triggers_keeps_its_content_in_data_db_until_moved() {
    use cms_harness::owncoll::moved;
    let _one = TRIGGERS.lock().unwrap_or_else(|e| e.into_inner());
    for (kind, url) in servers() {
        let mut m = Moved::empty(kind, &url, "refused");
        if kind != Kind::Mysql || int(&rows(&mut *m.admin, "SELECT @@log_bin AS b")[0]["b"]) != 1 {
            m.gone();
            continue;
        }
        let on = OnServer::new(&m);
        let dir = scratch::dir();
        m.admin.batch("SET GLOBAL log_bin_trust_function_creators = 0").unwrap();
        let opened = std::panic::catch_unwind(|| open_site(&dir));
        m.admin.batch("SET GLOBAL log_bin_trust_function_creators = 1").unwrap();
        let app = opened.unwrap_or_else(|_| panic!("{kind:?}: the site was not made"));
        assert!(!moved::is_moved(&app.site().read()).unwrap(), "{kind:?}");
        moved::move_in(&app.site()).unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        assert!(moved::is_moved(&app.site().read()).unwrap(), "{kind:?}");
        drop((app, on));
        m.gone();
        let _ = std::fs::remove_dir_all(dir);
        eprintln!("{kind:?}: checked with the binary log on");
    }
}

/// 5d, a measurement: `move-content` to a server and back (`--back`) with `HC_BENCH_RECORDS` live records of about 1 KB
/// each (100,000 by default), each in a process of its own (`child_moves_content`) under `/usr/bin/time -l` (macOS):
/// how long it takes and the process's peak memory. Run alone, release build:
/// `cargo test --release --test owncoll_servers bench_the_move_to_a_server -- --ignored --nocapture --test-threads=1`.
#[test]
#[ignore = "a measurement, run by hand in release mode"]
fn bench_the_move_to_a_server_and_back_with_many_records() {
    use cms_harness::owncoll::moved;
    let records: usize = std::env::var("HC_BENCH_RECORDS").ok().and_then(|s| s.parse().ok()).unwrap_or(100_000);
    let _one = TRIGGERS.lock().unwrap_or_else(|e| e.into_inner());
    println!();
    for (kind, url) in servers() {
        let m = Moved::empty(kind, &url, "bench_move");
        let on = OnServer::new(&m);
        let dir = scratch::dir();
        {
            let app = open_site(&dir);
            ok(&app, &builder(), "create_collection", json!({"name": "items", "title": "Items", "read": "public", "note": "bench", "fields": [{"name": "title", "title": "Title", "type": "text"}]}));
            publish_all(&app);
            moved::move_out(&app.site()).unwrap();
            let fill = format!(
                "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {records}) INSERT INTO records(collection, published, slug) SELECT 'items', json_object('title', printf('%.1000c', 'x') || i), 'r' || i FROM n;"
            );
            app.site().conn().execute_batch(&fill).unwrap();
        }
        let size = std::fs::metadata(dir.join("systems/site/data.db")).map(|m| m.len()).unwrap_or_default();
        for what in ["in", "back"] {
            let load = std::process::Command::new("sysctl").args(["-n", "vm.loadavg"]).output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
            let out = std::process::Command::new("/usr/bin/time")
                .arg("-l")
                .arg(std::env::current_exe().unwrap())
                .args(["--exact", "child_moves_content", "--ignored", "--nocapture", "--test-threads=1"])
                .env("HC_BENCH_MOVE_DIR", &dir)
                .env("HC_BENCH_DO", what)
                .output()
                .unwrap();
            let (said, err) = (String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            assert!(out.status.success() && said.contains("took "), "{kind:?} {what}: {said}{err}");
            let took = said.lines().find_map(|l| l.split("took ").nth(1)).unwrap_or("?").to_string();
            let peak: Vec<&str> = err.lines().map(str::trim).filter(|l| l.ends_with("maximum resident set size") || l.ends_with("peak memory footprint")).collect();
            println!("  {kind:?}: {records} records, data.db {} MB, move {what}: {took}; {}; load average {load}", size / 1_000_000, peak.join("; "));
        }
        drop(on);
        m.gone();
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// The measurement's child: `HC_BENCH_DO` (`in`, `back`) on the site of the folder `HC_BENCH_MOVE_DIR`.
#[test]
#[ignore = "run by bench_the_move_to_a_server_and_back_with_many_records"]
fn child_moves_content() {
    use cms_harness::owncoll::moved;
    let Ok(dir) = std::env::var("HC_BENCH_MOVE_DIR") else { return };
    let app = open_site(std::path::Path::new(&dir));
    let sys = app.site();
    let started = std::time::Instant::now();
    match std::env::var("HC_BENCH_DO").as_deref() {
        Ok("in") => moved::move_in(&sys).map(drop),
        _ => moved::move_out(&sys).map(drop),
    }
    .unwrap();
    println!("took {:.2} s", started.elapsed().as_secs_f64());
}

/// A release of many records whose writes there take longer than the wait for a lock there (2 s): the statements
/// there have no limit, and the release is kept, alike on both sides. Another program's trigger there makes each
/// new row slow.
#[test]
fn a_release_of_many_records_whose_writes_there_take_longer_than_the_wait_is_kept() {
    let _one = TRIGGERS.lock().unwrap_or_else(|e| e.into_inner());
    for (kind, url) in servers() {
        let mut m = Moved::empty(kind, &url, "slow");
        let on = OnServer::new(&m);
        let dir = scratch::dir();
        let app = server_site(&dir);
        let slow: &[&str] = match kind {
            Kind::Postgres => &[
                "CREATE FUNCTION slow_notes() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN PERFORM pg_sleep(0.004); RETURN NULL; END $$",
                "CREATE TRIGGER slow_notes AFTER INSERT ON notes FOR EACH ROW EXECUTE PROCEDURE slow_notes()",
            ],
            _ => &["CREATE TRIGGER slow_notes AFTER INSERT ON notes FOR EACH ROW SET @slow = SLEEP(0.004)"],
        };
        for sql in slow {
            m.h.batch(sql).unwrap_or_else(|e| panic!("{kind:?}: {sql}: {}", e.said));
        }
        for i in 0..1000 {
            ok(&app, &builder(), "create_record", json!({"collection": "notes", "data": {"title": format!("多{i}"), "stars": 1}, "note": "x"}));
        }
        let began = std::time::Instant::now();
        let out = cms_harness::tools::call(&app, &builder(), "publish", json!({"note": "多"}));
        let took = began.elapsed();
        assert!(out.is_ok(), "{kind:?}: after {took:?}: {out:?}");
        assert!(took > std::time::Duration::from_secs(2), "{kind:?}: the writes there took {took:?}: not past the wait");
        // There in pages: a read through the driver gives a run's most rows (1,000) and one.
        let (here, _) = alike(&app, &mut m);
        let mut there: Notes = vec![];
        loop {
            let last = there.last().map_or(0, |n| n.0);
            let page = rows(&mut *m.h, &format!("SELECT id, title, stars FROM notes WHERE id > {last} ORDER BY id LIMIT 500"));
            if page.is_empty() {
                break;
            }
            there.extend(page.iter().map(|r| (int(&r["id"]), r["title"].as_str().unwrap().to_string(), r["stars"].as_f64())));
        }
        assert_eq!((here.len(), there.len()), (1002, 1002), "{kind:?}");
        assert_eq!(here.iter().zip(&there).find(|(a, b)| a != b), None, "{kind:?}");
        drop((app, on));
        m.gone();
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// Looks at a server that keep failing (the log renamed there) are said once, in the server's log and in
/// `own_failed` alike, then at most once a minute (here 300 ms) while they keep failing, and once when one goes
/// through: never at every look. In a child process, whose log this reads; data.db counts each write of
/// `own_failed`.
#[test]
fn looks_at_a_server_that_keep_failing_are_said_once_then_once_a_minute_then_once_one_goes_through() {
    let _one = TRIGGERS.lock().unwrap_or_else(|e| e.into_inner());
    for (kind, url) in servers() {
        let m = Moved::empty(kind, &url, "stuck");
        let on = OnServer::new(&m);
        let dir = scratch::dir();
        drop(server_site(&dir));
        let data_path = dir.join("systems/site/data.db");
        cms_harness::db::Connection::open(&data_path)
            .unwrap()
            .execute_batch(
                "CREATE TABLE said(n INTEGER);
                 CREATE TRIGGER said_i AFTER INSERT ON site_settings WHEN new.key = 'own_failed' BEGIN INSERT INTO said VALUES (1); END;
                 CREATE TRIGGER said_u AFTER UPDATE ON site_settings WHEN new.key = 'own_failed' BEGIN INSERT INTO said VALUES (1); END;",
            )
            .unwrap();
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "child_looks_at_a_server_that_keep_failing", "--ignored", "--nocapture", "--test-threads=1"])
            .env("HC_TEST_STUCK_DIR", &dir)
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(out.status.success(), "{kind:?}: {log}");
        let e = log.lines().find_map(|l| l.strip_prefix("first: ")).unwrap_or_else(|| panic!("{kind:?}: {log}")).to_string();
        let (looks, ms): (usize, u128) = log
            .lines()
            .find_map(|l| {
                let (n, ms) = l.strip_prefix("looks: ")?.split_once(" in ")?;
                Some((n.parse().ok()?, ms.trim_end_matches(" ms").parse().ok()?))
            })
            .unwrap_or_else(|| panic!("{kind:?}: {log}"));
        let said = log.lines().filter(|l| !l.starts_with("first: ") && l.contains(e.as_str())).count();
        let back = log.lines().filter(|l| l.contains("又追上了")).count();
        assert!(looks >= 50, "{kind:?}: {looks} looks: {log}");
        assert!((2..=2 + usize::try_from(ms / 300).unwrap()).contains(&said), "{kind:?}: said {said} times in {looks} looks over {ms} ms: {log}");
        assert_eq!(back, 1, "{kind:?}: {log}");
        let data = cms_harness::db::Connection::open(&data_path).unwrap();
        let n = |sql: &str| data.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!(usize::try_from(n("SELECT count(*) FROM said")).unwrap(), said, "{kind:?}: {log}");
        assert_eq!(n("SELECT count(*) FROM site_settings WHERE key = 'own_failed'"), 0, "{kind:?}");
        eprintln!("{kind:?}: {looks} looks over {ms} ms, said {said} times and once back:\n{}", log.lines().filter(|l| l.contains(e.as_str()) || l.contains("又追上了")).collect::<Vec<_>>().join("\n"));
        drop((data, on));
        m.gone();
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// The child of `looks_at_a_server_that_keep_failing_are_said_once_then_once_a_minute_then_once_one_goes_through`:
/// the log renamed there, looks that fail for a second at least, 50 at least, then the log back and two that go
/// through.
#[test]
#[ignore]
fn child_looks_at_a_server_that_keep_failing() {
    use cms_harness::owncoll::moved;
    use std::time::{Duration, Instant};
    let Ok(dir) = std::env::var("HC_TEST_STUCK_DIR") else { return };
    let app = open_site(std::path::Path::new(&dir));
    let mut h = owndb::connect(&std::env::var("HC_SYSTEM_DB_SITE").unwrap(), "own").unwrap();
    h.batch("ALTER TABLE _hc_changes RENAME TO _hc_changes_away").unwrap();
    let sys = app.system("site").unwrap();
    moved::say_every_for_test(Duration::from_millis(300));
    let e = moved::catch_up(&sys).unwrap_err();
    eprintln!("first: {e}");
    let began = Instant::now();
    let mut looks = 1;
    while began.elapsed() < Duration::from_secs(1) || looks < 50 {
        assert!(!moved::settle_soon(&app.conn()));
        looks += 1;
        std::thread::sleep(Duration::from_millis(10));
    }
    let took = began.elapsed();
    h.batch("ALTER TABLE _hc_changes_away RENAME TO _hc_changes").unwrap();
    assert!(moved::settle_soon(&app.conn()));
    assert!(moved::settle_soon(&app.conn()));
    eprintln!("looks: {looks} in {} ms", took.as_millis());
}

/// The move to a server writes many rows a statement, within the server's limits: 5,000 small records of 20 fields,
/// more than one statement's placeholders hold (65,535), and 1,500 of 8 KB each, more than one MySQL packet holds
/// (4 MB on 5.7); every row there as it was here (the move reads each back), none missing.
#[test]
fn a_move_to_a_server_of_more_rows_than_one_statement_holds_keeps_every_row() {
    use cms_harness::owncoll::moved;
    let _one = TRIGGERS.lock().unwrap_or_else(|e| e.into_inner());
    for (kind, url) in servers() {
        let mut m = Moved::empty(kind, &url, "wide");
        let on = OnServer::new(&m);
        let dir = scratch::dir();
        {
            let app = open_site(&dir);
            let fields: Vec<Value> = std::iter::once(json!({"name": "title", "title": "Title", "type": "text"}))
                .chain((2..=20).map(|i| json!({"name": format!("f{i}"), "title": format!("F{i}"), "type": "text"})))
                .collect();
            ok(&app, &builder(), "create_collection", json!({"name": "items", "title": "Items", "read": "public", "note": "x", "fields": fields}));
            publish_all(&app);
            moved::move_out(&app.site()).unwrap();
            app.site()
                .conn()
                .execute_batch(
                    "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 6500)
                     INSERT INTO records(collection, published, slug) SELECT 'items', json_object('title', CASE WHEN i <= 5000 THEN 's' || i ELSE printf('%.8000c', 'x') || i END), 'r' || i FROM n;",
                )
                .unwrap();
            moved::move_in(&app.site()).unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        }
        let there = rows(&mut *m.h, "SELECT count(*) AS n FROM items");
        assert_eq!(int(&there[0]["n"]), 6500, "{kind:?}");
        drop(on);
        m.gone();
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// A write whose record's row another program holds there (a change not committed yet) waits for it 2 s, the server's
/// own lock timeout, and is refused in words that say it waited for data another holds; once that program ends, the
/// same write goes through.
#[test]
fn a_write_waits_two_seconds_for_a_row_another_program_holds_there_and_says_so() {
    use std::time::{Duration, Instant};
    let _one = TRIGGERS.lock().unwrap_or_else(|e| e.into_inner());
    for (kind, url) in servers() {
        let mut m = Moved::empty(kind, &url, "held");
        let on = OnServer::new(&m);
        let dir = scratch::dir();
        let app = server_site(&dir);
        m.grant("notes");
        let mut o = m.outside();
        o.batch(if kind == Kind::Postgres { "BEGIN" } else { "START TRANSACTION" }).unwrap();
        exec(&mut *o, kind, "UPDATE notes SET stars = 9 WHERE title = '一'");
        let held = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(5));
            o.batch("ROLLBACK").unwrap();
            o
        });
        let one = note(&app, "一").0;
        ok(&app, &builder(), "update_record", json!({"id": one, "data": {"stars": 7}, "note": "x"}));
        let began = Instant::now();
        let e = cms_harness::tools::call(&app, &builder(), "publish", json!({"note": "x"})).unwrap_err();
        let took = began.elapsed();
        drop(held.join().unwrap());
        assert!(took >= Duration::from_millis(1900) && took < Duration::from_millis(4500), "{kind:?}: {took:?}: {e}");
        assert!(e.contains("等得太久"), "{kind:?}: {e}");
        eprintln!("{kind:?}: after {took:?}: {e}");
        publish_all(&app);
        assert_eq!(note(&app, "一"), (one, Some(7.0), None), "{kind:?}");
        let (here, there) = alike(&app, &mut m);
        assert_eq!(here, there, "{kind:?}");
        drop((app, on));
        m.gone();
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// After review: a collection's row a function run changes on a server through a function of the database's own,
/// called in a statement that reads (`SELECT bump(…)`), is copied in by the run as one it changes by `sql`: data.db
/// has it once the run is done, before any look there, with no `db` call after it or with one, whose `db.get` reads
/// the change; and so after a statement that only reads before it (the log is read after a read while the database
/// has a function that may write, `moved::logged_reads`).
#[test]
fn a_row_a_run_changes_on_a_server_through_a_function_in_a_select_is_read_by_its_db_get_and_copied_in_at_its_commit() {
    let _one = TRIGGERS.lock().unwrap_or_else(|e| e.into_inner());
    for (kind, url) in servers() {
        let mut m = Moved::empty(kind, &url, "viafn");
        let on = OnServer::new(&m);
        let dir = scratch::dir();
        let app = server_site(&dir);
        let migration = match kind {
            Kind::Postgres => "CREATE FUNCTION bump(s integer) RETURNS integer LANGUAGE sql AS $$ UPDATE notes SET stars = s WHERE title = '一' RETURNING 1 $$;",
            _ => "CREATE FUNCTION bump(s INT) RETURNS INT MODIFIES SQL DATA BEGIN UPDATE notes SET stars = s WHERE title = '一'; RETURN 1; END",
        };
        ok(&app, &builder(), "write_site_file", json!({"path": "_server/migrations/001-bump.sql", "content": migration, "note": "t"}));
        let bump = "export default function (req) { sql('SELECT bump(?) AS b', [Number(req.query.s)]); return req.query.id ? db.get('notes', Number(req.query.id)).stars : 'done' }";
        ok(&app, &builder(), "write_site_file", json!({"path": "_fn/bump.js", "content": bump, "note": "t"}));
        let after_read = "export default function (req) { sql('SELECT count(*) AS n FROM notes'); sql('SELECT bump(?) AS b', [Number(req.query.s)]); return 'done' }";
        ok(&app, &builder(), "write_site_file", json!({"path": "_fn/bump2.js", "content": after_read, "note": "t"}));
        publish_all(&app);
        let one = note(&app, "一").0;
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(8).enable_all().build().unwrap();
        let (status, body) = runtime.block_on(ask(&app, "/_fn/bump?s=8"));
        assert_eq!((status.as_u16(), body.clone()), (200, json!("done")), "{kind:?}");
        assert_eq!(note(&app, "一"), (one, Some(8.0), None), "{kind:?}: with no db call after it");
        let (status, body) = runtime.block_on(ask(&app, &format!("/_fn/bump?s=9&id={one}")));
        assert_eq!((status.as_u16(), body.as_f64()), (200, Some(9.0)), "{kind:?}: {body}");
        assert_eq!(note(&app, "一"), (one, Some(9.0), None), "{kind:?}");
        let (status, body) = runtime.block_on(ask(&app, "/_fn/bump2?s=10"));
        assert_eq!((status.as_u16(), body.clone()), (200, json!("done")), "{kind:?}");
        assert_eq!(note(&app, "一"), (one, Some(10.0), None), "{kind:?}: after a statement that only reads");
        let (here, there) = alike(&app, &mut m);
        assert_eq!(here, there, "{kind:?}");
        drop((app, on));
        m.gone();
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// After the measure of reading the log after every statement: a run at the harness's writer reads the log there
/// once, before its next `db` call and at its end, not after each statement; what its `sql` changed in a collection's
/// table is read by its `db.get` after, and copied in at its commit with no `db` call after it, all the same.
#[test]
fn a_run_at_the_writer_that_changes_a_collections_row_by_sql_reads_it_by_db_and_has_it_copied_in() {
    let _one = TRIGGERS.lock().unwrap_or_else(|e| e.into_inner());
    for (kind, url) in servers() {
        let mut m = Moved::empty(kind, &url, "atwriter");
        let on = OnServer::new(&m);
        let dir = scratch::dir();
        let app = server_site(&dir);
        let upd = "export default function (req) { sql.run('UPDATE notes SET stars = ? WHERE title = ?', [Number(req.query.s), '一']); sql('SELECT count(*) AS n FROM notes'); return req.query.id ? db.get('notes', Number(req.query.id)).stars : 'done' }";
        ok(&app, &builder(), "write_site_file", json!({"path": "_fn/upd.js", "content": upd, "note": "t"}));
        publish_all(&app);
        app.site().fn_writes.lock().unwrap().insert("/_fn/upd".to_string());
        let one = note(&app, "一").0;
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(8).enable_all().build().unwrap();
        let (status, body) = runtime.block_on(ask(&app, &format!("/_fn/upd?s=6&id={one}")));
        assert_eq!((status.as_u16(), body.as_f64()), (200, Some(6.0)), "{kind:?}: {body}");
        assert_eq!(note(&app, "一"), (one, Some(6.0), None), "{kind:?}");
        // Learnt as a run that writes (`calls::learn`), though its `db` call took the rows in before its end.
        assert!(app.site().fn_writes.lock().unwrap().contains("/_fn/upd"), "{kind:?}: not learnt as a run that writes");
        let (status, body) = runtime.block_on(ask(&app, "/_fn/upd?s=7"));
        assert_eq!((status.as_u16(), body.clone()), (200, json!("done")), "{kind:?}");
        assert_eq!(note(&app, "一"), (one, Some(7.0), None), "{kind:?}: copied in at its commit");
        let (here, there) = alike(&app, &mut m);
        assert_eq!(here, there, "{kind:?}");
        drop((app, on));
        m.gone();
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// After review: a batched run whose records' writes there take longer than the wait for a lock there (2 s; another
/// program's trigger there makes each new row slow) is kept, alike on both sides: past the lock, a batch's writes
/// there have no limit, as a release's. Before, it was stopped at 2 s, and the run again alone too. The connection
/// the batch had goes back to the pool with the server's own lock waits.
#[test]
fn a_publish_whose_commit_there_got_no_answer_is_asked_after_kept_when_kept_and_said_unknown_when_it_cannot_be_found_out() {
    use cms_harness::owncoll::moved;
    let _one = TRIGGERS.lock().unwrap_or_else(|e| e.into_inner());
    for (kind, url) in servers() {
        let mut m = Moved::empty(kind, &url, "lost");
        let on = OnServer::new(&m);
        let dir = scratch::dir();
        let app = server_site(&dir);
        let sys = app.system("site").unwrap();

        // Kept there, its answer lost: asked after, found kept, and kept here too.
        ok(&app, &builder(), "create_record", json!({"collection": "notes", "data": {"title": "失答", "stars": 4}, "note": "x"}));
        moved::lose_next_answer_for_test(true);
        let done = cms_harness::tools::call(&app, &builder(), "publish", json!({"note": "x"}));
        assert!(done.is_ok(), "{kind:?}: {done:?}");
        let (here, there) = alike(&app, &mut m);
        assert_eq!((here.len(), &here), (3, &there), "{kind:?}");

        // Kept there, and asking after it finds nothing out: said so, and not to be done again; the catch-up then
        // copies in what it kept, as after a stop between the two commits.
        ok(&app, &builder(), "create_record", json!({"collection": "notes", "data": {"title": "问不到", "stars": 5}, "note": "x"}));
        moved::lose_next_answer_for_test(false);
        let e = cms_harness::tools::call(&app, &builder(), "publish", json!({"note": "x"})).unwrap_err();
        assert!(e.contains("不知道成没成") && e.contains("不用再做一次") && !e.contains("再试"), "{kind:?}: {e}");
        moved::catch_up(&sys).unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        let (here, there) = alike(&app, &mut m);
        assert_eq!((here.len(), &here), (4, &there), "{kind:?}");
        assert_eq!(note(&app, "问不到").1, Some(5.0), "{kind:?}");

        // Each push's ticket there is the environment's, which its look sweeps (`owndb::mine`).
        if kind == Kind::Mysql {
            let tickets = rows(&mut *m.h, "SELECT id FROM _hc_commits WHERE run IS NULL");
            assert!(!tickets.is_empty(), "{kind:?}");
            let mine = format!("{}.", app.harness_id);
            assert!(tickets.iter().all(|t| t["id"].as_str().is_some_and(|id| id.starts_with(&mine))), "{kind:?}: {tickets:?} not {mine}");
        }
        drop((sys, app, on));
        m.gone();
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// After review: a function's run whose batch's commit there got no answer that asking after it could find out is
/// told it is not known whether it was kept, and not to do it again (as a publish is), never to try again; the
/// catch-up then copies in what it kept there. Before, the visitor was told it was not kept, to try again.
#[test]
fn a_run_whose_commit_there_got_no_answer_is_told_it_is_not_known_not_to_try_again() {
    use cms_harness::owncoll::moved;
    let _one = TRIGGERS.lock().unwrap_or_else(|e| e.into_inner());
    for (kind, url) in servers() {
        let mut m = Moved::empty(kind, &url, "runlost");
        let on = OnServer::new(&m);
        let dir = scratch::dir();
        let app = server_site(&dir);
        let sys = app.system("site").unwrap();
        with_one(&app);
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build().unwrap();
        moved::lose_next_answer_for_test(false);
        let (status, body) = runtime.block_on(ask(&app, "/_fn/one?n=lost"));
        let said = body.to_string();
        assert!(status == axum::http::StatusCode::INTERNAL_SERVER_ERROR && said.contains("不要马上再提交") && !said.contains("再试"), "{kind:?}: {status} {said}");
        moved::catch_up(&sys).unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        let (here, there) = alike(&app, &mut m);
        assert!(here == there && here.iter().any(|n| n.1 == "lost"), "{kind:?}: {here:?}");
        drop((sys, app, on));
        m.gone();
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// After review: when a batch's commit there is not known, only a run whose records went there is told it is not
/// known. A run of the same batch that wrote nothing there (a notice) was undone here with the batch, nothing of it
/// can come back, and it is told it was not kept, to try again. Before, every run of the batch was told not to.
#[test]
fn in_a_batch_not_known_there_a_run_that_wrote_nothing_there_is_told_to_try_again() {
    use cms_harness::owncoll::moved;
    let _one = TRIGGERS.lock().unwrap_or_else(|e| e.into_inner());
    for (kind, url) in servers() {
        let m = Moved::empty(kind, &url, "runmixed");
        let on = OnServer::new(&m);
        let dir = scratch::dir();
        let app = server_site(&dir);
        let sys = app.system("site").unwrap();
        ok(&app, &builder(), "write_site_file", json!({"path": "_server/server.json", "content": r#"{"run": {"time_ms": 5000}}"#, "note": "t"}));
        ok(&app, &builder(), "write_site_file", json!({"path": "_fn/slow.js", "content": "export default function (req) { const end = Date.now() + 600; while (Date.now() < end) {} return db.create('notes', { title: req.query.n, stars: 1 }) }", "note": "t"}));
        ok(&app, &builder(), "write_site_file", json!({"path": "_fn/tell.js", "content": "export default function () { notify('有新留言'); return { ok: true } }", "note": "t"}));
        publish_all(&app);
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build().unwrap();
        // Each run once first (the engines made ready), then both known to write and to be quick.
        for f in ["/_fn/slow?n=first", "/_fn/tell"] {
            assert_eq!(runtime.block_on(ask(&app, f)).0.as_u16(), 200, "{kind:?}: {f}");
        }
        for f in ["/_fn/slow", "/_fn/tell"] {
            app.site().fn_writes.lock().unwrap().insert(f.to_string());
            app.site().fn_quick.lock().unwrap().insert(f.to_string());
        }
        // The notice waits behind the slow run and joins its batch, which takes runs for 10 s here. A reader's look
        // there (once in `FRESH`) starts a catch-up that ends an open batch: one is made now, and its catch-up let
        // end, so that the two runs come before the next.
        sys.batch_budget_for_test(std::time::Duration::from_secs(10));
        moved::catch_up(&sys).unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        drop(app.site().read());
        while sys.catching_up() {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        moved::lose_next_answer_for_test(false);
        let (slow, tell) = runtime.block_on(async {
            let a = app.clone();
            let slow = tokio::spawn(async move { ask(&a, "/_fn/slow?n=both").await });
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            let tell = ask(&app, "/_fn/tell").await;
            (slow.await.unwrap(), tell)
        });
        let (slow_said, tell_said) = (slow.1.to_string(), tell.1.to_string());
        assert!(slow.0.as_u16() == 500 && slow_said.contains("不要马上再提交"), "{kind:?}: {slow:?}");
        assert!(tell.0.as_u16() == 500 && tell_said.contains("再试") && !tell_said.contains("不要马上再提交"), "{kind:?}: {tell:?}");
        // Its line in the function log says the same: to try again, not that it may be kept there.
        let line = cms_harness::func::log(&app.conn(), Some("/_fn/tell"), 1).unwrap().to_string();
        assert!(line.contains("再试") && !line.contains("再做一次") && !line.contains("可能已经存下"), "{kind:?}: {line}");
        moved::catch_up(&sys).unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        drop((sys, app, on));
        m.gone();
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// The silence after which a connection is given up, as `after` until dropped.
struct Silent;

impl Silent {
    fn after(after: std::time::Duration) -> Silent {
        cms_harness::owndb::silent_for_test(after);
        Silent
    }
}

impl Drop for Silent {
    fn drop(&mut self) {
        cms_harness::owndb::silent_for_test(std::time::Duration::from_secs(300));
    }
}

#[test]
fn a_statement_there_that_gets_no_answer_past_the_silence_gives_its_connection_up_and_the_run_is_refused() {
    let _one = TRIGGERS.lock().unwrap_or_else(|e| e.into_inner());
    for (kind, url) in servers() {
        let mut m = Moved::empty(kind, &url, "silent");
        let on = OnServer::new(&m);
        let dir = scratch::dir();
        let app = server_site(&dir);
        ok(&app, &builder(), "write_site_file", json!({"path": "_fn/one.js", "content": "export default function (req) { return db.create('notes', { title: req.query.n, stars: 1 }).id }", "note": "t"}));
        publish_all(&app);
        app.site().fn_writes.lock().unwrap().insert("/_fn/one".to_string());
        app.site().fn_quick.lock().unwrap().insert("/_fn/one".to_string());
        let (here_before, _) = alike(&app, &mut m);
        // Another program's trigger there that holds each row's insert for ten seconds: the server, still
        // connected, says nothing that long.
        let slow: &[&str] = match kind {
            Kind::Postgres => &[
                "CREATE FUNCTION mute_notes() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN PERFORM pg_sleep(10); RETURN NULL; END $$",
                "CREATE TRIGGER mute_notes AFTER INSERT ON notes FOR EACH ROW EXECUTE PROCEDURE mute_notes()",
            ],
            _ => &["CREATE TRIGGER mute_notes AFTER INSERT ON notes FOR EACH ROW SET @mute = SLEEP(10)"],
        };
        for sql in slow {
            m.h.batch(sql).unwrap_or_else(|e| panic!("{kind:?}: {sql}: {}", e.said));
        }
        let silent = Silent::after(std::time::Duration::from_millis(1500));
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(8).enable_all().build().unwrap();
        let began = std::time::Instant::now();
        let (status, body) = runtime.block_on(ask(&app, "/_fn/one?n=没有回答"));
        let took = began.elapsed();
        drop(silent);
        let log = cms_harness::func::log(&app.conn(), Some("/_fn/one"), 5).unwrap();
        // The silence, a stop's grace there, and a catch-up's wait behind what the stopped statement held.
        assert!(took < std::time::Duration::from_secs(8), "{kind:?}: waited {took:?} for a server that said nothing: {status} {body}\n{log}");
        assert_ne!(status.as_u16(), 200, "{kind:?}: {body}\n{log}");
        assert!(log.to_string().contains("没有回答"), "{kind:?}: {log}");
        // Nothing of the run kept, here or there, once the stopped statement there has ended.
        let (here, there) = alike(&app, &mut m);
        assert_eq!((here.len(), &here), (here_before.len(), &there), "{kind:?}");
        drop((app, on));
        m.gone();
        let _ = std::fs::remove_dir_all(dir);
    }
}
/// Work there that changes a table's shape or builds an index, and a migration, may go long without a word from the
/// server: the silence that gives a connection up does not cut it. A plain statement that silent still is.
#[test]
fn a_table_change_an_index_build_and_a_migration_silent_past_the_silence_are_waited_for_and_a_plain_statement_is_not() {
    let _one = TRIGGERS.lock().unwrap_or_else(|e| e.into_inner());
    for (kind, url) in servers() {
        let mut m = Moved::empty(kind, &url, "shaped");
        // Each silent about 3 s; the silence set to 1.5 s.
        let (shaped, plain): (&[&str], &str) = match kind {
            Kind::Postgres => (
                &[
                    "CREATE TABLE made_slowly AS SELECT 1 AS n FROM pg_sleep(3)",
                    "CREATE FUNCTION slow_key(int) RETURNS int IMMUTABLE LANGUAGE plpgsql AS $$ BEGIN PERFORM pg_sleep(3); RETURN $1; END $$",
                    "CREATE INDEX made_slowly_key ON made_slowly (slow_key(n))",
                ],
                "SELECT pg_sleep(3)",
            ),
            _ => (&["CREATE TABLE made_slowly AS SELECT SLEEP(3) AS n", "ALTER TABLE made_slowly ADD COLUMN m INT"], "DO SLEEP(3)"),
        };
        let migration = match kind {
            Kind::Postgres => "UPDATE made_slowly SET n = n + 1 WHERE pg_sleep(3) IS NOT NULL",
            _ => "UPDATE made_slowly SET n = n + 1 WHERE SLEEP(3) = 0",
        };
        let silent = Silent::after(std::time::Duration::from_millis(1500));
        m.h.stop_at(None);
        for sql in shaped {
            m.h.batch(sql).unwrap_or_else(|e| panic!("{kind:?}: {sql}: {}", e.said));
        }
        m.h.begin(owndb::Begin::Write).unwrap_or_else(|e| panic!("{kind:?}: {}", e.said));
        m.h.migrate(migration).unwrap_or_else(|e| panic!("{kind:?}: {migration}: {}", e.said));
        m.h.commit().unwrap_or_else(|e| panic!("{kind:?}: {}", e.said));
        let began = std::time::Instant::now();
        let cut = m.h.batch(plain);
        let took = began.elapsed();
        drop(silent);
        assert!(cut.as_ref().is_err_and(|e| e.said.contains("没有回答")) && took < std::time::Duration::from_millis(2900), "{kind:?}: {took:?} {:?}", cut.map_err(|e| e.said));
        m.gone();
    }
}

#[test]
fn a_batched_run_whose_writes_there_take_longer_than_the_wait_is_kept_on_a_server() {
    let _one = TRIGGERS.lock().unwrap_or_else(|e| e.into_inner());
    for (kind, url) in servers() {
        let mut m = Moved::empty(kind, &url, "slowrun");
        let on = OnServer::new(&m);
        let dir = scratch::dir();
        let app = server_site(&dir);
        let sys = app.system("site").unwrap();
        let limits = || {
            let pool = sys.own_conns().unwrap();
            let mut c = pool.take(Some(std::time::Instant::now() + std::time::Duration::from_secs(5))).unwrap();
            let got = rows(&mut *c, match kind {
                Kind::Postgres => "SELECT current_setting('lock_timeout') AS a, current_setting('statement_timeout') AS b",
                _ => "SELECT @@SESSION.lock_wait_timeout AS a, @@SESSION.innodb_lock_wait_timeout AS b",
            });
            pool.give(c);
            got
        };
        let before = limits();
        ok(&app, &builder(), "write_site_file", json!({"path": "_fn/many.js", "content": "export default function (req) { return db.create('notes', Array.from({ length: 100 }, (_, i) => ({ title: req.query.n + i, stars: 1 }))).length }", "note": "t"}));
        publish_all(&app);
        app.site().fn_writes.lock().unwrap().insert("/_fn/many".to_string());
        app.site().fn_quick.lock().unwrap().insert("/_fn/many".to_string());
        let slow: &[&str] = match kind {
            Kind::Postgres => &[
                "CREATE FUNCTION slow_notes() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN PERFORM pg_sleep(0.03); RETURN NULL; END $$",
                "CREATE TRIGGER slow_notes AFTER INSERT ON notes FOR EACH ROW EXECUTE PROCEDURE slow_notes()",
            ],
            _ => &["CREATE TRIGGER slow_notes AFTER INSERT ON notes FOR EACH ROW SET @slow = SLEEP(0.03)"],
        };
        for sql in slow {
            m.h.batch(sql).unwrap_or_else(|e| panic!("{kind:?}: {sql}: {}", e.said));
        }
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(8).enable_all().build().unwrap();
        let began = std::time::Instant::now();
        let (status, body) = runtime.block_on(ask(&app, "/_fn/many?n=慢"));
        let took = began.elapsed();
        assert_eq!((status.as_u16(), body.clone()), (200, json!(100)), "{kind:?}: after {took:?}: {body}\n{}", cms_harness::func::log(&app.conn(), Some("/_fn/many"), 5).unwrap());
        assert!(took > std::time::Duration::from_secs(2), "{kind:?}: the writes there took {took:?}: not past the wait");
        assert_eq!(limits(), before, "{kind:?}: the batch's connection back in the pool");
        let (here, there) = alike(&app, &mut m);
        assert_eq!((here.len(), &here), (102, &there), "{kind:?}");
        drop((sys, app, on));
        m.gone();
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// What reading the log there after each `sql` statement of a function run costs on a server (run by hand in release
/// mode: `--ignored`): runs a second of a function that runs 100 statements, one run after another and eight at a
/// time: UPDATEs of a table of its own and SELECTs of it (on a reader: a run that changes no collection's row is
/// learnt to start on one), and (one after another only: one row) UPDATEs of a collection's table, whose every
/// statement adds a line to the log there (the run goes to the writer).
#[test]
#[ignore = "a measurement, run by hand in release mode"]
fn bench_a_function_run_of_many_statements_on_a_server() {
    let _one = TRIGGERS.lock().unwrap_or_else(|e| e.into_inner());
    for (kind, url) in servers() {
        let mut m = Moved::empty(kind, &url, "many");
        let on = OnServer::new(&m);
        let dir = scratch::dir();
        let app = server_site(&dir);
        let rows: Vec<String> = (1..=800).map(|i| format!("({i}, 0)")).collect();
        ok(&app, &builder(), "write_site_file", json!({"path": "_server/migrations/001-counters.sql", "content": "CREATE TABLE counters(id INTEGER PRIMARY KEY, n INTEGER NOT NULL)", "note": "t"}));
        ok(&app, &builder(), "write_site_file", json!({"path": "_server/migrations/002-counters.sql", "content": format!("INSERT INTO counters(id, n) VALUES {}", rows.join(", ")), "note": "t"}));
        ok(&app, &builder(), "write_site_file", json!({"path": "_server/server.json", "content": r#"{"run": {"time_ms": 30000}}"#, "note": "t"}));
        let fns = [
            ("own_updates", "export default function (req) { const w = Number(req.query.w) * 100; for (let i = 1; i <= 100; i++) sql.run('UPDATE counters SET n = n + 1 WHERE id = ?', [w + i]); return 1 }", true),
            ("own_selects", "export default function (req) { const w = Number(req.query.w) * 100; let s = 0; for (let i = 1; i <= 100; i++) s += sql.one('SELECT n FROM counters WHERE id = ?', [w + i]).n; return s }", true),
            ("note_updates", "export default function (req) { for (let i = 1; i <= 100; i++) sql.run('UPDATE notes SET stars = ? WHERE title = ?', [i, '一']); return 1 }", false),
        ];
        for (name, code, _) in &fns {
            ok(&app, &builder(), "write_site_file", json!({"path": format!("_fn/{name}.js"), "content": code, "note": "t"}));
        }
        publish_all(&app);
        let version = server_version(&mut m, kind);
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(8).enable_all().build().unwrap();
        let run = |path: String| {
            let app = app.clone();
            async move {
                let (status, body) = ask(&app, &path).await;
                assert_eq!(status.as_u16(), 200, "{path}: {body}");
            }
        };
        for (name, _, apart) in &fns {
            runtime.block_on(async {
                for _ in 0..5 {
                    run(format!("/_fn/{name}?w=0")).await;
                }
            });
            let at = std::time::Instant::now();
            runtime.block_on(async {
                for _ in 0..100 {
                    run(format!("/_fn/{name}?w=0")).await;
                }
            });
            let one = 100.0 / at.elapsed().as_secs_f64();
            let eight = apart.then(|| {
                let at = std::time::Instant::now();
                runtime.block_on(futures_util::future::join_all((0..8).map(|w| {
                    let run = &run;
                    async move {
                        for _ in 0..25 {
                            run(format!("/_fn/{name}?w={w}")).await;
                        }
                    }
                })));
                200.0 / at.elapsed().as_secs_f64()
            });
            eprintln!("MANY {kind:?} {version} {name}: one at a time {one:.1} runs/s; eight at a time {}", eight.map_or("-".to_string(), |e| format!("{e:.1} runs/s")));
        }
        drop(runtime);
        drop((app, on));
        m.gone();
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// What `access::pushed`'s two looks at whether a visitor's write goes there cost (run by hand in release mode:
/// `--ignored`): visitor submissions a second, one after another, each committed there and here.
#[test]
#[ignore = "a measurement, run by hand in release mode"]
fn bench_visitor_submissions_on_a_server() {
    let _one = TRIGGERS.lock().unwrap_or_else(|e| e.into_inner());
    for (kind, url) in servers() {
        let mut m = Moved::empty(kind, &url, "subs");
        let on = OnServer::new(&m);
        let dir = scratch::dir();
        let app = server_site(&dir);
        ok(&app, &builder(), "create_collection", json!({"name": "signups", "title": "报名", "read": "private", "create": "public", "note": "x", "fields": [{"name": "title", "title": "标题", "type": "text"}]}));
        publish_all(&app);
        let version = server_version(&mut m, kind);
        let submit = |i: usize| {
            let who = cms_harness::access::Submitter::Public(format!("k{i}"));
            cms_harness::access::submit(&app.conn(), "signups", &json!({"title": format!("t{i}")}), &who).unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        };
        (0..20).for_each(submit);
        let at = std::time::Instant::now();
        (20..520).for_each(submit);
        eprintln!("SUBS {kind:?} {version}: {:.1} submissions/s", 500.0 / at.elapsed().as_secs_f64());
        drop((app, on));
        m.gone();
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// After review: a publish with migrations, whose records commit there with them (`appdata::Staged::keep`), and whose
/// commit there got no answer, is asked after as one without migrations is (`moved::commit_asked`): found kept, it is
/// live; not found out, it is said not known, the catch-up copies in its records, and publishing again goes live
/// without doing the migration again. Before, such a commit was not asked after: a lost answer was not known even
/// when asking would have found it kept, and a debug switch's lost answer was never seen there. Postgres only: MySQL
/// changes its tables at the publish one at a time, each kept as it ends, with no commit of them to lose.
#[test]
fn a_publish_with_migrations_whose_commit_there_got_no_answer_is_asked_after_as_one_without() {
    use cms_harness::owncoll::moved;
    let _one = TRIGGERS.lock().unwrap_or_else(|e| e.into_inner());
    for (kind, url) in servers().into_iter().filter(|(k, _)| *k == Kind::Postgres) {
        let mut m = Moved::empty(kind, &url, "lostmig");
        let on = OnServer::new(&m);
        let dir = scratch::dir();
        let app = server_site(&dir);
        let sys = app.system("site").unwrap();
        let applied = |m: &mut Moved, name: &str| rows(&mut *m.h, &format!("SELECT name FROM _hc_migrations WHERE name = '{name}'")).len();

        // Kept there, its answer lost: asked after, found kept, and live here too.
        ok(&app, &builder(), "write_site_file", json!({"path": "_server/migrations/001-a.sql", "content": "CREATE TABLE lost_a(n integer)", "note": "t"}));
        ok(&app, &builder(), "create_record", json!({"collection": "notes", "data": {"title": "失答", "stars": 4}, "note": "x"}));
        moved::lose_next_answer_for_test(true);
        let done = cms_harness::tools::call(&app, &builder(), "publish", json!({"note": "x"}));
        assert!(done.is_ok(), "{kind:?}: {done:?}");
        let (here, there) = alike(&app, &mut m);
        assert_eq!((here.len(), &here), (3, &there), "{kind:?}");
        assert_eq!(applied(&mut m, "001-a.sql"), 1, "{kind:?}");

        // Kept there, and asking after it finds nothing out: said so; the catch-up then copies in its records.
        ok(&app, &builder(), "write_site_file", json!({"path": "_server/migrations/002-b.sql", "content": "CREATE TABLE lost_b(n integer)", "note": "t"}));
        ok(&app, &builder(), "create_record", json!({"collection": "notes", "data": {"title": "问不到", "stars": 5}, "note": "x"}));
        moved::lose_next_answer_for_test(false);
        let e = cms_harness::tools::call(&app, &builder(), "publish", json!({"note": "x"})).unwrap_err();
        assert!(e.contains("不知道成没成") && e.contains("迁移"), "{kind:?}: {e}");
        moved::catch_up(&sys).unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        let (here, there) = alike(&app, &mut m);
        assert_eq!((here.len(), &here), (4, &there), "{kind:?}");
        assert_eq!(note(&app, "问不到").1, Some(5.0), "{kind:?}");
        assert_eq!(applied(&mut m, "002-b.sql"), 1, "{kind:?}");

        // Published again: live, the migration not done again.
        let done = cms_harness::tools::call(&app, &builder(), "publish", json!({"note": "again"}));
        assert!(done.is_ok(), "{kind:?}: {done:?}");
        assert_eq!(applied(&mut m, "002-b.sql"), 1, "{kind:?}");
        let (here, there) = alike(&app, &mut m);
        assert_eq!(here, there, "{kind:?}");
        drop((sys, app, on));
        m.gone();
        let _ = std::fs::remove_dir_all(dir);
    }
}

fn server_version(m: &mut Moved, kind: Kind) -> String {
    rows(&mut *m.h, if kind == Kind::Postgres { "SELECT current_setting('server_version') AS v" } else { "SELECT VERSION() AS v" })[0]["v"].as_str().unwrap_or_default().to_string()
}
