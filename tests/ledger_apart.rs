//! The ledger and the systems are different databases: SQL that names a table only the ledger has runs on the
//! ledger, never on a system's connection. In code that is a rule of names: a connection to the ledger is called
//! `ledger` (or is `….ledger().conn()` / `….ledger().read()`), and a function that works on the ledger takes it as
//! `ledger`. Two things are looked for in `src/`: SQL naming a ledger table in a function that has no ledger in
//! it, and a function that takes the ledger handed anything else.
use std::path::Path;

fn walk(dir: &Path, files: &mut Vec<(String, String)>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk(&path, files);
        } else if path.extension().is_some_and(|e| e == "rs") {
            let name = path.strip_prefix("src").unwrap().to_string_lossy().to_string();
            let text = std::fs::read_to_string(&path).unwrap();
            // A module's own tests make databases of either kind as they like.
            let text = text.split("#[cfg(test)]").next().unwrap_or_default().to_string();
            files.push((name, text));
        }
    }
}

fn sources() -> Vec<(String, String)> {
    let mut files = vec![];
    walk(Path::new("src"), &mut files);
    files.sort();
    files
}

/// Whether `line` has SQL that reads or writes `table` (made: `CREATE …` is the structure's, `store.rs`).
fn names(line: &str, table: &str) -> bool {
    ["FROM", "JOIN", "INTO", "UPDATE"].iter().any(|kw| {
        line.match_indices(&format!("{kw} {table}")).any(|(at, m)| !line[at + m.len()..].starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_'))
    })
}

fn is_fn(line: &str) -> bool {
    let t = line.trim_start();
    let t = t.strip_prefix("pub(crate) ").or_else(|| t.strip_prefix("pub(super) ")).or_else(|| t.strip_prefix("pub ")).unwrap_or(t);
    let t = t.strip_prefix("async ").unwrap_or(t);
    t.starts_with("fn ")
}

#[test]
fn sql_on_a_ledger_table_is_on_the_ledger() {
    let tables: Vec<&str> = cms_harness::convert::ledger_only().collect();
    assert!(tables.contains(&"admins") && !tables.contains(&"site_settings"), "{tables:?}");
    let mut found = vec![];
    for (name, text) in sources() {
        let lines: Vec<&str> = text.lines().collect();
        for (n, line) in lines.iter().enumerate() {
            if line.trim_start().starts_with("//") || !tables.iter().any(|t| names(line, t)) {
                continue;
            }
            let start = (0..=n).rev().find(|i| is_fn(lines[*i])).unwrap_or(0);
            if !lines[start..=n].iter().any(|l| l.contains("ledger")) {
                found.push(format!("{name}:{}: {}", n + 1, line.trim()));
            }
        }
    }
    assert!(found.is_empty(), "SQL on a ledger table with no ledger in sight:\n{}", found.join("\n"));
}

#[test]
fn what_takes_the_ledger_is_given_the_ledger() {
    let files = sources();
    // Every function whose connection is the ledger, as `module::name` and by its bare name in its own file.
    let mut takers: Vec<(String, String, String)> = vec![];
    for (name, text) in &files {
        let module = name.trim_end_matches(".rs").rsplit('/').next().unwrap().to_string();
        for line in text.lines().filter(|l| is_fn(l)) {
            let Some(rest) = line.split("fn ").nth(1) else { continue };
            let Some((fname, params)) = rest.split_once('(') else { continue };
            let fname = fname.split('<').next().unwrap().trim().to_string();
            if params.starts_with("ledger: &") {
                takers.push((name.clone(), module.clone(), fname));
            }
        }
    }
    assert!(takers.iter().any(|(_, m, f)| m == "auth" && f == "create_admin"), "{takers:?}");
    let mut found = vec![];
    for (name, text) in &files {
        for (n, line) in text.lines().enumerate() {
            if line.trim_start().starts_with("//") || is_fn(line) {
                continue;
            }
            for (file, module, f) in &takers {
                let calls = [format!("{module}::{f}(&"), if file == name { format!(" {f}(&") } else { String::new() }];
                for call in calls.iter().filter(|c| !c.is_empty()) {
                    for (at, m) in line.match_indices(call.as_str()) {
                        let arg = line[at + m.len()..].split([',', ')']).next().unwrap_or_default();
                        if !arg.contains("ledger") {
                            found.push(format!("{name}:{}: {} given {arg}", n + 1, call.trim().trim_end_matches("(&")));
                        }
                    }
                }
            }
        }
    }
    assert!(found.is_empty(), "a function that takes the ledger is handed something else:\n{}", found.join("\n"));
}
