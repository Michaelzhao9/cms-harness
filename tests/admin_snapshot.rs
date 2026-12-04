//! What the admin recognizes in a handed-over site, written as the snapshot that
//! `tests/fixtures/existing/admin-check.mjs` reads, and checked against the site's `EXPECTED-ADMIN.json`.
//!
//! The site is the generated static export (`tests/fixtures/existing/export`, small preset), handed over with
//! nothing said. The snapshot is `recognize::read_all` as it is: list and field names and kinds unchanged, every list
//! kept, a picture value turned into the sha256 of the stored bytes. The recognizer is built in stages, so the check
//! still reports differences; the known ones are in `admin_snapshot_known.txt`, one a line with the stage that
//! removes it. The test fails on a difference that is not in that file and on a line of it that no longer happens.

mod common;

use base64::Engine;
use cms_harness::recognize;
use cms_harness::site::{self, Mode};
use common::*;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Write;
use std::path::Path;

const KNOWN: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/admin_snapshot_known.txt");

fn zip_of(entries: &[(String, Vec<u8>)]) -> String {
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, data) in entries {
        w.start_file(name.as_str(), opts).unwrap();
        w.write_all(data).unwrap();
    }
    base64::engine::general_purpose::STANDARD.encode(w.finish().unwrap().into_inner())
}

/// Every file under `dir`, by its path from there.
fn files_under(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut out = vec![];
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                todo.push(p);
            } else {
                out.push((p.strip_prefix(dir).unwrap().to_string_lossy().replace('\\', "/"), std::fs::read(&p).unwrap()));
            }
        }
    }
    out.sort();
    out
}

fn sha256(bytes: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// `seen` (what `recognize::read_all` gives) in the snapshot format at the top of admin-check.mjs, and what the format
/// cannot say without changing a name (two lists or two fields with one name), as differences of its own. `sha`
/// gives the sha256 of a stored site file.
fn snapshot(seen: &Value, sha: impl Fn(&str) -> String) -> (Value, Vec<String>) {
    let lists = seen["lists"].as_array().unwrap();
    let mut row_of: HashMap<(&str, &str), (&str, usize)> = HashMap::new();
    let (mut out_lists, mut odd, mut list_names) = (vec![], vec![], BTreeSet::new());
    for list in lists {
        let (name, rows, fields) = (list["name"].as_str().unwrap(), list["rows"].as_array().unwrap(), list["fields"].as_array().unwrap());
        assert_eq!(json!(rows.len()), list["pages"], "every row was read: {name}");
        if !list_names.insert(name) {
            odd.push(format!("snapshot: two lists named {name}, so a picture's used_by may name the wrong one"));
        }
        let mut names = BTreeSet::new();
        for f in fields.iter().filter(|f| !names.insert(f["name"].as_str().unwrap())) {
            odd.push(format!("snapshot: list {name} has two fields named {}, so a row shows only the last one's value", f["name"].as_str().unwrap()));
        }
        let value = |kind: &str, v: &Value| match (kind, v) {
            ("picture", Value::String(p)) => json!(sha(p)),
            ("pictures", Value::Array(ps)) => ps.iter().map(|p| json!(sha(p.as_str().unwrap()))).collect(),
            _ => v.clone(),
        };
        let out_rows: Vec<Value> = rows
            .iter()
            .enumerate()
            .map(|(i, row)| {
                row_of.insert((list["id"].as_str().unwrap(), row["page"].as_str().unwrap()), (name, i));
                let values: Map<String, Value> = fields.iter().map(|f| (f["name"].as_str().unwrap().to_string(), value(f["kind"].as_str().unwrap(), &row["values"][f["id"].as_str().unwrap()]))).collect();
                Value::Object(values)
            })
            .collect();
        let out_fields: Vec<Value> = fields.iter().map(|f| json!({ "name": f["name"], "kind": f["kind"] })).collect();
        out_lists.push(json!({ "name": name, "fields": out_fields, "rows": out_rows }));
    }
    let pictures = seen["pictures"].as_array().unwrap();
    assert_eq!(json!(pictures.len()), seen["picture_count"], "every picture was read");
    let out_pictures: Vec<Value> = pictures
        .iter()
        .map(|p| {
            let used_by: Vec<Value> = p["used_by"]
                .as_array()
                .unwrap()
                .iter()
                .map(|u| {
                    let (list, row) = row_of[&(u["list"].as_str().unwrap(), u["page"].as_str().unwrap())];
                    json!({ "list": list, "row": row })
                })
                .collect();
            json!({ "sha256": sha(p["path"].as_str().unwrap()), "used_by": used_by })
        })
        .collect();
    // A form recognizing gave a back end is kept in a table the admin lists: empty at hand-over.
    for inbox in seen["inboxes"].as_array().unwrap() {
        let out_fields: Vec<Value> = inbox["fields"].as_array().unwrap().iter().map(|f| json!({ "name": f["name"], "kind": f["kind"] })).collect();
        out_lists.push(json!({ "name": inbox["name"], "fields": out_fields, "rows": [] }));
    }
    let forms: Vec<Value> = seen["forms"].as_array().unwrap().iter().map(|f| json!({ "action": f["action"], "fields": f["fields"].as_array().unwrap().iter().map(|x| &x["name"]).collect::<Vec<_>>(), "stores_into": f["stores_into"] })).collect();
    (json!({ "lists": out_lists, "pictures": out_pictures, "forms": forms }), odd)
}

/// The known differences, each to its line (`<stage> | <what admin-check prints after FAIL>`).
fn known() -> BTreeMap<String, String> {
    let text = std::fs::read_to_string(KNOWN).unwrap();
    text.lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
        .map(|l| (l.split_once(" | ").unwrap_or_else(|| panic!("{KNOWN}: not `<stage> | difference`: {l}")).1.to_string(), l.to_string()))
        .collect()
}

#[test]
fn the_admin_shows_what_the_generated_export_needs_or_a_known_difference() {
    const TEST: &str = "the_admin_shows_what_the_generated_export_needs_or_a_known_difference";
    let (version, numbers) = node();
    if numbers.first().copied().unwrap_or(0) < 22 {
        return tell(&format!("SKIPPED: {TEST}: no `node` 22 or later on this machine, so the export was not generated or checked."));
    }
    let out = common::scratch::root().join(format!("hc-admin-snapshot-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&out);
    let made = std::process::Command::new("node").arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/existing/export/generate.mjs")).arg("--out").arg(&out).output().unwrap();
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    tell(&format!("RAN with node {version}: {TEST}"));

    let app = app();
    recognized(&app, "", ok(&app, &builder(), "wrap_project", json!({ "end": "", "zip_base64": zip_of(&files_under(&out.join("site"))), "replace": false, "note": "把现成的网站包进来" })));
    let conn = app.conn();
    let seen = recognize::read_all(&app.site(), &conn, "").unwrap();
    let files = site::files_dir(&app.data_dir, cms_harness::systems::SITE);
    let (snap, odd) = snapshot(&seen, |path| sha256(&site::bytes(&conn, &files, Mode::Preview, path).unwrap().unwrap_or_else(|| panic!("{path}: not stored"))));
    let snap_file = out.join("snapshot.json");
    std::fs::write(&snap_file, serde_json::to_vec_pretty(&snap).unwrap()).unwrap();

    let checked = std::process::Command::new("node").arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/existing/admin-check.mjs")).arg("export").arg(&snap_file).env("EXPORT", &out).output().unwrap();
    let stdout = String::from_utf8_lossy(&checked.stdout).to_string();
    let ran = matches!(checked.status.code(), Some(0 | 1)) && (stdout.contains("the admin shows what the site needs") || stdout.trim_end().ends_with(" failed"));
    assert!(ran, "admin-check.mjs did not finish its check: {stdout}{}", String::from_utf8_lossy(&checked.stderr));
    let found: BTreeSet<String> = stdout.lines().filter_map(|l| l.strip_prefix("FAIL  ")).map(str::to_string).chain(odd).collect();

    let known = known();
    let new: String = found.iter().filter(|d| !known.contains_key(*d)).map(|d| format!("stage ? | {d}\n")).collect();
    let gone: String = known.iter().filter(|(d, _)| !found.contains(*d)).map(|(_, line)| format!("{line}\n")).collect();
    assert!(
        new.is_empty() && gone.is_empty(),
        "admin-check.mjs differs from {KNOWN} (the export and its snapshot.json are kept in {}).\n\nNew differences (fix them, or add each with the stage that removes it):\n{}\nNo longer happen (delete these lines):\n{}",
        out.display(),
        new,
        gone
    );
    std::fs::remove_dir_all(&out).unwrap();
}
