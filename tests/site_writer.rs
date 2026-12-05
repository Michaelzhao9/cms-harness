//! Site files written by reference (`blobs`): where the environment may no longer go back below the first release
//! that reads them, a binary's bytes go to the system's `site-files` before any row names them; a zip comes in in
//! parts and is read from the disk; a zip that is not to be trusted is refused before anything is written; the
//! sweep takes only what nothing names and nobody has touched for long; and a file is sent in parts.
mod common;
use axum::http::{header, HeaderMap, Request, StatusCode};
use base64::Engine;
use cms_harness::db::params;
use cms_harness::site::BlobHash;
use cms_harness::Shared;
use common::*;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use tower::ServiceExt;

const DAY: Duration = Duration::from_secs(24 * 3600);

/// An environment that writes binaries beside the database: its floor at the first release that reads them.
fn open_app() -> Shared {
    let app = pooled_app();
    open_floor(&app);
    app
}

fn zip_with(entries: &[(&str, &[u8])], method: zip::CompressionMethod) -> Vec<u8> {
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default().compression_method(method);
    for (name, data) in entries {
        w.start_file(*name, opts).unwrap();
        w.write_all(data).unwrap();
    }
    w.finish().unwrap().into_inner()
}

fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
    zip_with(entries, zip::CompressionMethod::Deflated)
}

fn wrap_args(zip: &[u8]) -> Value {
    json!({ "end": "", "zip_base64": base64::engine::general_purpose::STANDARD.encode(zip), "note": "包进来" })
}

fn picture(n: usize, seed: u8) -> Vec<u8> {
    (0..n).map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed).wrapping_add((i >> 8) as u8)).collect()
}

/// What a row holds for a site file: (`published`, `draft`).
fn row(app: &Shared, path: &str) -> Option<(Option<String>, Option<String>)> {
    app.site().conn().query_row("SELECT published, draft FROM site_files WHERE path = ?1", [path], |r| Ok((r.get(0)?, r.get(1)?))).ok()
}

fn rows(app: &Shared) -> i64 {
    app.site().conn().query_row("SELECT count(*) FROM site_files", [], |r| r.get(0)).unwrap()
}

/// Every blob under a `site-files` folder (its `<hh>/<hash>` files), and whatever else is in its `.tmp`.
fn blobs_in(files: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let list = |d: PathBuf| std::fs::read_dir(d).into_iter().flatten().filter_map(|e| e.ok()).map(|e| e.path()).collect::<Vec<_>>();
    let blobs = list(files.to_path_buf()).into_iter().filter(|p| p.file_name().is_some_and(|n| n.len() == 2)).flat_map(list).collect();
    (blobs, list(files.join(".tmp")))
}

fn aged(p: &Path, by: Duration) {
    std::fs::File::options().append(true).open(p).unwrap().set_modified(SystemTime::now() - by).unwrap();
}

fn reference(json: &str) -> cms_harness::site::Blob {
    serde_json::from_str(json).unwrap()
}

#[test]
fn binaries_go_beside_the_database_once_no_release_before_the_reader_can_run() {
    let png = picture(300_000, 1);
    let zip = zip_of(&[("index.html", b"<h1>hi</h1><img src=\"/a.png\">"), ("a.png", &png), ("docs/Guide.PDF", b"%PDF-1.4 x")]);

    // No floor and no setting: as every release before it writes, base64 in the row, and today's kinds of file.
    let closed = pooled_app();
    assert_eq!(cms_harness::blobs::kept_line(&closed.site().home), "文件存放：数据库（一次最多 50 MB）");
    let out = ok(&closed, &builder(), "wrap_project", wrap_args(&zip));
    let (_, draft) = row(&closed, "a.png").unwrap();
    assert!(draft.unwrap().starts_with('"'), "base64 in the row");
    assert!(row(&closed, "docs/Guide.PDF").is_none(), "{out}");
    assert!(!closed.site().site_files().exists());

    let app = open_app();
    assert_eq!(cms_harness::blobs::kept_line(&app.site().home), "文件存放：磁盘");
    ok(&app, &builder(), "wrap_project", wrap_args(&zip));
    let sys = app.site();
    let b = reference(&row(&app, "a.png").unwrap().1.unwrap());
    assert_eq!((b.blob.clone(), b.size), (BlobHash::of(&png), png.len() as u64));
    assert_eq!(std::fs::read(cms_harness::site::blob_path(&sys.site_files(), &b.blob)).unwrap(), png);
    // Any kind of file comes in, as its bytes.
    let pdf = reference(&row(&app, "docs/Guide.PDF").unwrap().1.unwrap());
    assert_eq!(std::fs::read(cms_harness::site::blob_path(&sys.site_files(), &pdf.blob)).unwrap(), b"%PDF-1.4 x");
    assert_eq!(cms_harness::site::bytes(&sys.conn(), &sys.site_files(), cms_harness::site::Mode::Preview, "a.png").unwrap().unwrap(), png);
    // A single write of a binary goes the same way.
    ok(&app, &builder(), "write_site_file", json!({ "path": "b.png", "content": base64::engine::general_purpose::STANDARD.encode(picture(500, 2)), "note": "x" }));
    assert!(row(&app, "b.png").unwrap().1.unwrap().starts_with("{\"blob\""));
    // Published: the live copy and its version name the same bytes, which are not copied.
    publish_all(&app);
    let (live, _) = row(&app, "a.png").unwrap();
    assert_eq!(reference(&live.unwrap()).blob, b.blob);
    let (blobs, tmp) = blobs_in(&sys.site_files());
    assert_eq!((blobs.len(), tmp.len()), (3, 0), "{blobs:?} {tmp:?}");
}

#[test]
fn a_commit_that_fails_after_the_bytes_are_written_leaves_them_named_by_nothing() {
    let app = open_app();
    let sys = app.site();
    // The last file's row is refused, so the wrap's one transaction is undone after every blob was written.
    sys.conn().execute_batch("CREATE TRIGGER boom BEFORE INSERT ON site_files WHEN NEW.path = 'z.txt' BEGIN SELECT RAISE(ABORT, 'boom'); END;").unwrap();
    let (a, b) = (picture(20_000, 3), picture(30_000, 4));
    let e = err(&app, &builder(), "wrap_project", wrap_args(&zip_of(&[("index.html", b"<h1>x</h1>"), ("a.png", &a), ("b.jpg", &b), ("z.txt", b"last")])));
    assert!(e.contains("boom"), "{e}");
    assert_eq!(rows(&app), 0, "no row names anything");
    let (blobs, tmp) = blobs_in(&sys.site_files());
    assert_eq!((blobs.len(), tmp.len()), (2, 0), "the bytes are whole, named by nothing");
    for p in &blobs {
        let bytes = std::fs::read(p).unwrap();
        assert!(bytes == a || bytes == b);
    }
    // Within the grace a sweep leaves them; after it they go.
    let sweep = || cms_harness::blobs::sweep_now(&sys.read(), &sys.site_files(), cms_harness::blobs::GRACE).unwrap();
    assert_eq!(sweep(), 0);
    blobs.iter().for_each(|p| aged(p, 31 * DAY));
    assert_eq!(sweep(), 2);
    assert!(blobs.iter().all(|p| !p.exists()));
}

#[test]
fn bytes_that_cannot_be_written_leave_no_row() {
    let app = open_app();
    let sys = app.site();
    // Where the folder should be, a file: nothing can be written under it.
    std::fs::write(sys.site_files(), b"in the way").unwrap();
    let e = err(&app, &builder(), "wrap_project", wrap_args(&zip_of(&[("index.html", b"<h1>x</h1>"), ("a.png", &picture(5000, 5))])));
    assert!(e.contains("写入"), "{e}");
    let e = err(&app, &builder(), "write_site_file", json!({ "path": "b.png", "content": base64::engine::general_purpose::STANDARD.encode(picture(500, 6)), "note": "x" }));
    assert!(e.contains("写入"), "{e}");
    assert_eq!(rows(&app), 0);
}

#[test]
fn every_blob_a_row_names_after_a_wrap_is_there_whole() {
    let app = open_app();
    let sys = app.site();
    let mut entries: Vec<(String, Vec<u8>)> = (0..3000).map(|i| (format!("p/{i}.html"), format!("<h1>{i}</h1>").into_bytes())).collect();
    entries.extend((0..200).map(|i| (format!("img/{i}.webp"), picture(2000 + i, i as u8))));
    entries.push(("index.html".into(), b"<h1>home</h1>".to_vec()));
    // One file of 60 MB.
    let big: Vec<u8> = (0..60u32 << 20).map(|i| (i % 251) as u8).collect();
    entries.push(("video/intro.mp4".into(), big.clone()));
    let borrowed: Vec<(&str, &[u8])> = entries.iter().map(|(n, d)| (n.as_str(), d.as_slice())).collect();
    let zip = zip_of(&borrowed);
    let path = std::env::temp_dir().join(format!("hc-writer-{}.zip", rand::random::<u64>()));
    std::fs::write(&path, &zip).unwrap();
    let wrapped = cms_harness::wrap::take("", std::io::BufReader::new(std::fs::File::open(&path).unwrap()), Some(&sys.site_files()), &Default::default()).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert_eq!(wrapped.files.len(), 3202);
    let names: Vec<_> = wrapped.files.iter().filter_map(|(p, s)| match s {
        cms_harness::wrap::Brought::Here(cms_harness::site::Stored::Blob(b)) => Some((p.clone(), b.clone())),
        _ => None,
    }).collect();
    assert_eq!(names.len(), 201);
    // Each text is in a file of its own until it is staged, never all of them in memory; read back as it came.
    let aside = wrapped.files.iter().filter(|(_, s)| matches!(s, cms_harness::wrap::Brought::Aside(_))).count();
    assert_eq!((aside, blobs_in(&sys.site_files()).1.len()), (3001, 3001));
    let home = wrapped.files.iter().find(|(p, _)| p == "index.html").unwrap();
    assert_eq!(*home.1.stored().unwrap(), cms_harness::site::Stored::Text("<h1>home</h1>".into()));
    for (p, b) in &names {
        let bytes = std::fs::read(cms_harness::site::blob_path(&sys.site_files(), &b.blob)).unwrap();
        assert_eq!((bytes.len() as u64, BlobHash::of(&bytes)), (b.size, b.blob.clone()), "{p}");
    }
    let video = names.iter().find(|(p, _)| p == "video/intro.mp4").unwrap();
    assert_eq!(video.1.blob, BlobHash::of(&big));
    drop(wrapped);
    assert_eq!(blobs_in(&sys.site_files()).1.len(), 0);
    // Its 60 MB are not left in the temporary folder.
    let _ = std::fs::remove_dir_all(&app.data_dir);
}

#[test]
fn a_hash_is_only_made_through_its_check() {
    for bad in ["../../../../etc/passwd", "AB", &"A".repeat(64), &"a".repeat(63), &format!("{}/", "a".repeat(63)), ""] {
        assert!(BlobHash::parse(bad).is_none(), "{bad}");
        let row = json!({ "blob": bad, "size": 1 }).to_string();
        assert!(cms_harness::site::Stored::parse("x.png", &row).is_err(), "{bad}");
        assert!(serde_json::from_str::<cms_harness::site::Blob>(&row).is_err(), "{bad}");
    }
    let good = BlobHash::of(b"x");
    assert_eq!(BlobHash::parse(good.as_str()), Some(good.clone()));
    let at = cms_harness::site::blob_path(Path::new("/f"), &good);
    assert_eq!(at, Path::new("/f").join(&good.as_str()[..2]).join(good.as_str()));
}

/// The offsets of every central directory header in a zip.
fn central(zip: &[u8]) -> Vec<usize> {
    (0..zip.len() - 4).filter(|&i| zip[i..].starts_with(b"PK\x01\x02")).collect()
}

/// A zip whose central directory says each entry named in `sizes` holds that many bytes.
fn declaring(mut zip: Vec<u8>, size: impl Fn(&str) -> Option<u32>) -> Vec<u8> {
    for at in central(&zip) {
        let len = u16::from_le_bytes([zip[at + 28], zip[at + 29]]) as usize;
        let name = String::from_utf8(zip[at + 46..at + 46 + len].to_vec()).unwrap();
        if let Some(n) = size(&name) {
            zip[at + 24..at + 28].copy_from_slice(&n.to_le_bytes());
        }
    }
    zip
}

/// Refused whole, and nothing of it in the folder or the database.
fn refused(app: &Shared, zip: &[u8], says: &str) {
    let e = err(app, &builder(), "wrap_project", wrap_args(zip));
    assert!(e.contains(says), "{says}: {e}");
    assert_eq!(rows(app), 0, "{e}");
    let (blobs, tmp) = blobs_in(&app.site().site_files());
    assert!(blobs.is_empty() && tmp.is_empty(), "{e}: {blobs:?} {tmp:?}");
}

#[test]
fn a_zip_that_is_not_to_be_trusted_is_refused_before_anything_is_written() {
    let app = open_app();
    let png = picture(4000, 7);
    let page: &[u8] = b"<h1>x</h1>";
    // A text file read whole, over what may be: as its central directory says.
    refused(&app, &declaring(zip_of(&[("index.html", page), ("a.png", &png), ("big.js", b"var a")]), |n| (n == "big.js").then_some(65 << 20)), "big.js");
    // More than the disk has room for, whatever disk this runs on.
    let room = cms_harness::blobs::room(&app.site().site_files()).unwrap();
    let many: Vec<(String, Vec<u8>)> = (0..room / 0xFFFF_0000 + 2).map(|i| (format!("{i}.png"), picture(10, i as u8))).collect();
    let mut all: Vec<(&str, &[u8])> = many.iter().map(|(n, d)| (n.as_str(), d.as_slice())).collect();
    all.push(("index.html", page));
    refused(&app, &declaring(zip_of(&all), |n| n.ends_with(".png").then_some(0xFFFF_0000)), "磁盘上还能放");
    // A name that climbs out, from the start or after a folder: written over one of as many letters.
    for name in ["../abcde.png", "/etc/abc.png", "a/../../b.pn"] {
        let mut zip = zip_of(&[("index.html", page), ("a.png", &png), ("zz/zz/zz.png", b"x")]);
        for at in (0..zip.len() - 12).filter(|&i| zip[i..].starts_with(b"zz/zz/zz.png")).collect::<Vec<_>>() {
            zip[at..at + 12].copy_from_slice(name.as_bytes());
        }
        refused(&app, &zip, "外面");
    }
    // A link.
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default();
    w.start_file("index.html", opts).unwrap();
    w.write_all(page).unwrap();
    w.start_file("a.png", opts).unwrap();
    w.write_all(&png).unwrap();
    w.add_symlink("img/logo.png", "/etc/passwd", opts).unwrap();
    refused(&app, &w.finish().unwrap().into_inner(), "链接");
    // One name twice, as written and as Windows separates folders.
    let mut twice = zip_of(&[("index.html", page), ("a.png", &png), ("b.png", &png)]);
    for at in (0..twice.len() - 5).filter(|&i| twice[i..].starts_with(b"b.png")).collect::<Vec<_>>() {
        twice[at] = b'a';
    }
    refused(&app, &twice, "两");
    refused(&app, &zip_of(&[("index.html", page), ("img/a.png", &png), ("img\\a.png", &png)]), "两次");
    // More entries than a zip may have, from its end record alone.
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for i in 0..=cms_harness::site::MAX_ENTRIES {
        w.start_file(format!("{i}"), stored).unwrap();
    }
    let many = w.finish().unwrap().into_inner();
    refused(&app, &many, "压缩包结尾写着里面有 200001 项");
    // Its end record says one, and a field at its limit sends a reader to its zip64 record, which says the rest.
    let end = (0..many.len() - 4).rev().find(|&i| many[i..].starts_with(b"PK\x05\x06")).unwrap();
    let mut hidden = many.clone();
    hidden[end + 8..end + 12].copy_from_slice(&[1, 0, 1, 0]);
    hidden[end + 16..end + 20].copy_from_slice(&[0xFF; 4]);
    refused(&app, &hidden, "压缩包结尾写着里面有 200001 项");
    // And one whose zip64 record is not where it is always written cannot say how many: refused too.
    let mut lost = hidden.clone();
    lost[end - 20 - 56] = b'X';
    lost[end - 20 + 8..end - 20 + 16].copy_from_slice(&7u64.to_le_bytes());
    refused(&app, &lost, "不在它该在的地方");
    // Still nothing is in.
    assert!(!app.site().site_files().join(".parts").exists());
}

/// A zip in which each binary named by `huge` says, in its zip64 field, that it holds 2^63 bytes.
fn saying_huge(entries: &[(&str, &[u8])], huge: &[&str]) -> Vec<u8> {
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored).large_file(true);
    for (name, data) in entries {
        w.start_file(*name, opts).unwrap();
        w.write_all(data).unwrap();
    }
    let mut zip = w.finish().unwrap().into_inner();
    for at in central(&zip) {
        let (name_len, extra_len) = (u16::from_le_bytes([zip[at + 28], zip[at + 29]]) as usize, u16::from_le_bytes([zip[at + 30], zip[at + 31]]) as usize);
        let name = String::from_utf8(zip[at + 46..at + 46 + name_len].to_vec()).unwrap();
        let mut x = at + 46 + name_len;
        while x < at + 46 + name_len + extra_len {
            let (id, len) = (u16::from_le_bytes([zip[x], zip[x + 1]]), u16::from_le_bytes([zip[x + 2], zip[x + 3]]) as usize);
            if id == 1 && huge.contains(&name.as_str()) {
                zip[x + 4..x + 12].copy_from_slice(&(1u64 << 63).to_le_bytes());
            }
            x += 4 + len;
        }
    }
    zip
}

#[test]
fn what_a_zip_says_it_holds_is_added_up_where_nothing_wraps_and_its_texts_have_a_ceiling() {
    let app = open_app();
    let page: &[u8] = b"<h1>x</h1>";
    // Two binaries that say 2^63 bytes each: together, past what a number holds.
    let (a, b) = (picture(100, 1), picture(100, 2));
    refused(&app, &saying_huge(&[("index.html", page), ("a.png", &a), ("b.png", &b)], &["a.png", "b.png"]), "大得数不过来");
    // Texts each under the ceiling of one, together over that of all: refused before one is read.
    let scripts: Vec<String> = (0..10).map(|i| format!("s{i}.js")).collect();
    let mut all: Vec<(&str, &[u8])> = scripts.iter().map(|n| (n.as_str(), b"var a" as &[u8])).collect();
    all.push(("index.html", page));
    refused(&app, &declaring(zip_of(&all), |n| n.ends_with(".js").then_some(60 << 20)), "一次最多 512 MB");
    // And counted against the disk twice, kept aside and then in their rows, with the binaries.
    let room = cms_harness::blobs::room(&app.site().site_files()).unwrap();
    let texts: u64 = 8 * (60 << 20);
    let binaries = room - 720 * (1 << 20);
    let parts = binaries / 0xF000_0000 + 1;
    let pictures: Vec<String> = (0..parts).map(|i| format!("p{i}.png")).collect();
    let mut all: Vec<(&str, &[u8])> = pictures.iter().map(|n| (n.as_str(), b"x" as &[u8])).collect();
    all.extend(scripts[..8].iter().map(|n| (n.as_str(), b"var a" as &[u8])));
    all.push(("index.html", page));
    let size = |n: &str| match n.strip_prefix('p').and_then(|n| n.strip_suffix(".png")).and_then(|i| i.parse::<u64>().ok()) {
        Some(i) => Some((binaries / parts + if i == 0 { binaries % parts } else { 0 }) as u32),
        None => n.ends_with(".js").then_some((texts / 8) as u32),
    };
    refused(&app, &declaring(zip_of(&all), size), "要占两份");
}

#[test]
fn a_file_longer_or_shorter_than_its_zip_says_refuses_the_zip() {
    let app = open_app();
    let png = picture(10_000, 8);
    for method in [zip::CompressionMethod::Deflated, zip::CompressionMethod::Stored] {
        for (says, what) in [(5_000u32, "shorter"), (20_000, "longer")] {
            for name in ["a.png", "app.js"] {
                let zip = declaring(zip_with(&[("index.html", b"<h1>x</h1>"), (name, &png)], method), |n| (n == name).then_some(says));
                let e = err(&app, &builder(), "wrap_project", wrap_args(&zip));
                assert!(e.contains(name) && e.contains("没有放进来"), "{what} {name} {method:?}: {e}");
                assert_eq!(rows(&app), 0);
                assert!(blobs_in(&app.site().site_files()).1.is_empty(), "nothing half written is left");
            }
        }
    }
}

#[test]
fn where_binaries_go_into_rows_todays_limits_hold_and_say_how_to_lift_them() {
    let app = pooled_app();
    // Below the first reader, which this build is, the words say what this release does and leave the rest to the
    // next: no setting it would ignore. From the first reader on, they name the setting.
    let lifts = |s: &str| match cms_harness::blobs::rows_only() {
        true => s.contains("这个版本的站点文件都存在数据库里") && s.contains("下一个版本") && !s.contains("HC_SITE_FILES") && !s.contains(cms_harness::blobs::FIRST_READER),
        false => s.contains("HC_SITE_FILES=disk"),
    };
    let first = cms_harness::blobs::FIRST_READER;
    let (below, from) = (cms_harness::upgrade::as_version("0.6.1", || cms_harness::blobs::closed("x")), cms_harness::upgrade::as_version(first, || cms_harness::blobs::closed("x")));
    assert!(below.contains("下一个版本") && !below.contains("HC_SITE_FILES") && from.contains("HC_SITE_FILES=disk") && !from.contains("下一个版本"), "{below} / {from}");
    // A binary over 5 MB is left out, as before, and the rest comes in; the reason says so.
    let big = picture(6 << 20, 9);
    let out = ok(&app, &builder(), "wrap_project", wrap_args(&zip_of(&[("index.html", b"<h1>x</h1>"), ("a.png", &big)])));
    let skipped = out["skipped"].to_string();
    assert!(skipped.contains("a.png") && skipped.contains("5 MB") && lifts(&skipped), "{out}");
    assert!(row(&app, "index.html").is_some() && row(&app, "a.png").is_none(), "{out}");
    // More than 50 MB in all is still refused whole.
    let many: Vec<(String, Vec<u8>)> = (0..14).map(|i| (format!("p{i}.png"), picture(4 << 20, i as u8))).collect();
    let mut files: Vec<(&str, &[u8])> = many.iter().map(|(n, b)| (n.as_str(), b.as_slice())).collect();
    files.push(("index.html", b"<h1>y</h1>"));
    let e = err(&app, &builder(), "wrap_project", wrap_args(&zip_of(&files)));
    assert!(lifts(&e) && e.contains("MB"), "{e}");
    assert!(row(&app, "p0.png").is_none());
    let e = cms_harness::blobs::start(&app.site(), "builder", 60 << 20, "site.zip").err().unwrap();
    assert!(lifts(&e) && e.contains("60 MB"), "{e}");
    assert!(cms_harness::blobs::start(&app.site(), "builder", 40 << 20, "site.zip").is_ok());
    // Where they go beside the database, the size alone is no reason.
    assert!(cms_harness::blobs::start(&open_app().site(), "builder", 60 << 20, "site.zip").is_ok());
}

/// A blob of `sys` of `bytes`, its file `old` days old.
fn blob(files: &Path, bytes: &[u8], old: u64) -> (BlobHash, PathBuf) {
    let b = cms_harness::blobs::put(files, bytes).unwrap();
    let at = cms_harness::site::blob_path(files, &b.blob);
    aged(&at, Duration::from_secs(old * 24 * 3600));
    (b.blob, at)
}

fn named(b: &BlobHash, n: usize) -> String {
    json!({ "blob": b, "size": n }).to_string()
}

#[test]
fn the_sweep_takes_only_what_no_row_names_and_nobody_touched_for_a_month() {
    let app = open_app();
    let sys = app.site();
    let files = sys.site_files();
    let conn = sys.conn();
    let (live, a) = blob(&files, b"live", 90);
    let (draft, b) = blob(&files, b"draft", 90);
    let (doc, c) = blob(&files, b"doc", 90);
    let (prev, d) = blob(&files, b"prev", 90);
    let (_, unnamed) = blob(&files, b"unnamed", 31);
    // Written by a wrap or a restore under way, which no row names yet.
    let (_, new) = blob(&files, b"on its way", 0);
    let (_, young) = blob(&files, b"named by nothing for a week", 7);
    conn.execute("INSERT INTO site_files(path, published, draft) VALUES ('a.png', ?1, ?2)", params![named(&live, 4), named(&draft, 5)]).unwrap();
    conn.execute("INSERT INTO releases(actor, note) VALUES ('t', 't')", []).unwrap();
    // A version of a file that is gone: only its copies name the bytes.
    conn.execute("INSERT INTO versions(release_id, target, doc, prev, actor, note) VALUES (1, 'file:old.png', ?1, ?2, 't', 't')", params![named(&doc, 3), named(&prev, 4)]).unwrap();
    // A record's version is no file's: a reference in it names nothing.
    conn.execute("INSERT INTO versions(release_id, target, doc, actor, note) VALUES (1, 'record:1', ?1, 't', 't')", params![named(&BlobHash::of(b"unnamed"), 7)]).unwrap();
    // Left over: half-written bytes and an upload untouched for a day; an upload still coming.
    std::fs::write(files.join(".tmp/leftover"), b"x").unwrap();
    aged(&files.join(".tmp/leftover"), 2 * DAY);
    let gone = cms_harness::blobs::start(&sys, "builder", 10, "a.zip").unwrap();
    let alive = cms_harness::blobs::start(&sys, "builder", 10, "b.zip").unwrap();
    for f in [format!("{gone}.part"), format!("{gone}.json")] {
        aged(&files.join(".parts").join(f), 2 * DAY);
    }
    aged(&files.join(".parts").join(format!("{alive}.json")), 2 * DAY);

    assert_eq!(cms_harness::blobs::sweep_now(&sys.read(), &files, cms_harness::blobs::GRACE).unwrap(), 1);
    assert!([&a, &b, &c, &d, &new, &young].iter().all(|p| p.exists()));
    assert!(!unnamed.exists());
    assert!(!files.join(".tmp/leftover").exists());
    assert!(cms_harness::blobs::status(&sys, "builder", &gone).is_err());
    assert!(cms_harness::blobs::status(&sys, "builder", &alive).is_ok(), "alive while its bytes keep coming");

    // The tick's sweep looks at most once an hour.
    conn.execute("DELETE FROM site_files", []).unwrap();
    assert_eq!(cms_harness::blobs::sweep(&sys).unwrap(), 2, "the tick's first look: what only the file's row named");
    assert!(!a.exists() && !b.exists() && c.exists() && d.exists());
    let (_, later) = blob(&files, b"later", 40);
    assert_eq!(cms_harness::blobs::sweep(&sys).unwrap(), 0, "not again within the hour");
    assert!(later.exists());
}

#[test]
fn a_blob_older_than_the_grace_that_a_restore_names_is_written_again_first() {
    let app = open_app();
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    let png = picture(4000, 11);
    ok(&app, &builder(), "write_site_file", json!({ "path": "a.png", "content": base64::engine::general_purpose::STANDARD.encode(&png), "note": "x" }));
    publish_all(&app);
    let sys = app.site();
    let mut out = std::io::Cursor::new(Vec::new());
    cms_harness::backup::export(&app.ledger().conn(), &sys.conn(), &app.data_dir, &mut out).unwrap();

    // Another environment has the same bytes from long ago, named by nothing there: its sweep would take them.
    let there = std::env::temp_dir().join(format!("hc-writer-restore-{}", rand::random::<u64>()));
    let files = cms_harness::site::files_dir(&there, "site");
    let (hash, at) = blob(&files, &png, 40);
    let before = std::fs::metadata(&at).unwrap().modified().unwrap();
    as_reader(|| cms_harness::backup::unpack(std::io::Cursor::new(&out.into_inner()), &there, None)).unwrap();
    // The restore put them as a new file before its rows could name them.
    let after = std::fs::metadata(&at).unwrap().modified().unwrap();
    assert!(after > before && after.elapsed().unwrap() < DAY, "{before:?} {after:?}");
    assert_eq!(cms_harness::blobs::sweep_now(&common::store(), &files, cms_harness::blobs::GRACE).unwrap(), 0);
    assert_eq!(std::fs::read(&at).unwrap(), png);

    // A sweep that stopped after taking a blob aside, which was new after all: it goes back.
    let aside = files.join(".tmp").join(format!("swept-{hash}-0000000000000001"));
    std::fs::rename(&at, &aside).unwrap();
    assert_eq!(cms_harness::blobs::sweep_now(&common::store(), &files, cms_harness::blobs::GRACE).unwrap(), 0);
    assert!(at.exists() && !aside.exists());
    let _ = std::fs::remove_dir_all(&there);
}

#[test]
fn one_systems_sweep_leaves_another_systems_bytes_alone() {
    let app = open_app();
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    ok(&app, &builder(), "create_system", json!({ "name": "staff", "title": "员工", "note": "x" }));
    let (site, staff) = (app.site(), app.system("staff").unwrap());
    assert_ne!(site.site_files(), staff.site_files(), "no two systems share a folder");
    let bytes = picture(3000, 12);
    let (hash, here) = blob(&site.site_files(), &bytes, 40);
    cms_harness::blobs::place(&staff.site_files(), vec![cms_harness::blobs::adopt(&site.site_files(), &staff.site_files(), &hash).unwrap()]).unwrap();
    let there = cms_harness::site::blob_path(&staff.site_files(), &hash);
    // Moved: new to the system it went to, which names it.
    assert!(std::fs::metadata(&there).unwrap().modified().unwrap().elapsed().unwrap() < DAY);
    staff.conn().execute("INSERT INTO site_files(path, published) VALUES ('a.png', ?1)", [named(&hash, bytes.len())]).unwrap();
    aged(&there, 40 * DAY);
    assert_eq!(cms_harness::blobs::sweep_now(&site.read(), &site.site_files(), cms_harness::blobs::GRACE).unwrap(), 1);
    assert!(!here.exists());
    assert_eq!(cms_harness::blobs::sweep_now(&staff.read(), &staff.site_files(), cms_harness::blobs::GRACE).unwrap(), 0);
    assert_eq!(std::fs::read(&there).unwrap(), bytes);
}

async fn call(app: &Shared, req: axum::http::request::Builder, body: Vec<u8>) -> (StatusCode, HeaderMap, Vec<u8>) {
    let resp = cms_harness::api::router(app.clone()).oneshot(req.body(axum::body::Body::from(body)).unwrap()).await.unwrap();
    let (status, headers) = (resp.status(), resp.headers().clone());
    (status, headers, resp.into_body().collect().await.unwrap().to_bytes().to_vec())
}

fn said(body: &[u8]) -> Value {
    serde_json::from_slice(body).unwrap_or(Value::Null)
}

#[tokio::test]
async fn a_zip_comes_in_in_parts_and_goes_on_where_its_bytes_end() {
    let app = open_app();
    let k = key(&app, &[cms_harness::auth::Scope::Write, cms_harness::auth::Scope::Structure]);
    let auth = format!("Bearer {k}");
    let png = picture(50_000, 13);
    let zip = zip_of(&[("index.html", b"<h1>parts</h1><img src=\"/a.png\">"), ("a.png", &png)]);
    let (s, _, b) = call(&app, Request::post("/api/v1/uploads").header(header::AUTHORIZATION, &auth), json!({ "size": zip.len(), "name": "site.zip" }).to_string().into_bytes()).await;
    assert_eq!(s, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
    let id = said(&b)["id"].as_str().unwrap().to_string();
    let half = zip.len() / 2;
    let put = |at: usize, part: &[u8]| call(&app, Request::put(format!("/api/v1/uploads/{id}?at={at}")).header(header::AUTHORIZATION, &auth), part.to_vec());
    let (s, _, b) = put(0, &zip[..half]).await;
    assert_eq!((s, said(&b)["length"].as_u64()), (StatusCode::OK, Some(half as u64)));
    // The same part again (its answer was lost): nothing added; where to go on from.
    let (s, _, b) = put(0, &zip[..half]).await;
    assert_eq!((s, said(&b)["length"].as_u64()), (StatusCode::CONFLICT, Some(half as u64)));
    // Not all there yet: nothing to wrap.
    let wrap = format!("/api/v1/ends/wrap?upload={id}&note=x");
    // A body besides the id is refused unread, as the tool refuses both; the upload waits for the call that names it alone.
    let (s, _, b) = call(&app, Request::post(&wrap).header(header::AUTHORIZATION, &auth), zip.clone()).await;
    assert!(s == StatusCode::BAD_REQUEST && String::from_utf8_lossy(&b).contains("只给一个"), "{s} {}", String::from_utf8_lossy(&b));
    let (s, _, b) = call(&app, Request::post(&wrap).header(header::AUTHORIZATION, &auth), vec![]).await;
    assert!(s == StatusCode::BAD_REQUEST && String::from_utf8_lossy(&b).contains("还没传完"), "{}", String::from_utf8_lossy(&b));
    // After a reload: how far, then the rest; past the size is refused.
    let (s, _, b) = call(&app, Request::get(format!("/api/v1/uploads/{id}")).header(header::AUTHORIZATION, &auth), vec![]).await;
    assert_eq!((s, said(&b)["length"].as_u64(), said(&b)["size"].as_u64()), (StatusCode::OK, Some(half as u64), Some(zip.len() as u64)));
    let mut more = zip[half..].to_vec();
    more.push(0);
    assert_eq!(put(half, &more).await.0, StatusCode::BAD_REQUEST);
    let (_, _, b) = call(&app, Request::get(format!("/api/v1/uploads/{id}")).header(header::AUTHORIZATION, &auth), vec![]).await;
    let at = said(&b)["length"].as_u64().unwrap() as usize;
    assert_eq!(at, half, "nothing of a part past the size is kept");
    // A part over the most one may be is refused whole, whatever size the upload said.
    let most = cms_harness::blobs::MAX_PART as usize;
    let (s, _, b) = call(&app, Request::post("/api/v1/uploads").header(header::AUTHORIZATION, &auth), json!({ "size": 2 * most, "name": "big.zip" }).to_string().into_bytes()).await;
    assert_eq!(s, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
    let big = said(&b)["id"].as_str().unwrap().to_string();
    let (s, _, _) = call(&app, Request::put(format!("/api/v1/uploads/{big}?at=0")).header(header::AUTHORIZATION, &auth), vec![1u8; most + 1]).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (_, _, b) = call(&app, Request::get(format!("/api/v1/uploads/{big}")).header(header::AUTHORIZATION, &auth), vec![]).await;
    assert_eq!(said(&b)["length"].as_u64(), Some(0), "nothing of a part over the most is kept");
    let (s, _, b) = put(at, &zip[at..]).await;
    assert_eq!((s, said(&b)["length"].as_u64()), (StatusCode::OK, Some(zip.len() as u64)));
    // Someone else's upload is nobody's to them, and an id is never a path.
    let other = format!("Bearer {}", cms_harness::auth::create_key(&app.ledger().conn(), "other", &[cms_harness::auth::Scope::Structure]).unwrap());
    assert_eq!(call(&app, Request::get(format!("/api/v1/uploads/{id}")).header(header::AUTHORIZATION, &other), vec![]).await.0, StatusCode::NOT_FOUND);
    // A climbing id reaches the upload's own check (the key API takes any text) and is not there.
    assert_eq!(call(&app, Request::get("/api/v1/uploads/..%2f..%2fdata.db").header(header::AUTHORIZATION, &auth), vec![]).await.0, StatusCode::NOT_FOUND);
    let reader = format!("Bearer {}", cms_harness::auth::create_key(&app.ledger().conn(), "writer", &[cms_harness::auth::Scope::Write]).unwrap());
    assert_eq!(call(&app, Request::post("/api/v1/uploads").header(header::AUTHORIZATION, &reader), b"{\"size\":1}".to_vec()).await.0, StatusCode::FORBIDDEN);

    let (s, _, b) = call(&app, Request::post(&wrap).header(header::AUTHORIZATION, &auth), vec![]).await;
    assert_eq!(s, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
    assert!(row(&app, "a.png").unwrap().1.unwrap().starts_with("{\"blob\""));
    // Wrapped: the upload is gone.
    assert_eq!(call(&app, Request::get(format!("/api/v1/uploads/{id}")).header(header::AUTHORIZATION, &auth), vec![]).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_admin_page_sends_a_zip_in_parts_and_wraps_it() {
    let app = open_app();
    let (cookie, csrf) = admin_session(&app, "builder").await;
    let (_, _, page) = get_with(&app, "/admin/new/end", Some(&cookie)).await;
    assert!(page.contains("data-parts") && page.contains("文件存放：磁盘"), "{page}");
    let zip = zip_of(&[("index.html", b"<h1>admin</h1>"), ("a.png", &picture(9000, 14))]);
    let (s, _, b) = post_form(&app, "/admin/env/uploads", Some(&(cookie.clone(), csrf.clone())), &[("size", &zip.len().to_string()), ("name", "a.zip")]).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let id = serde_json::from_str::<Value>(&b).unwrap()["id"].as_str().unwrap().to_string();
    let put = |token: &str| Request::put(format!("/admin/env/uploads/{id}?at=0")).header(header::COOKIE, &cookie).header("x-csrf-token", token);
    assert_eq!(call(&app, put("wrong"), zip.clone()).await.0, StatusCode::FORBIDDEN);
    let (s, _, b) = call(&app, put(&csrf), zip.clone()).await;
    assert_eq!((s, said(&b)["length"].as_u64()), (StatusCode::OK, Some(zip.len() as u64)));
    let (s, _, b) = call(&app, Request::get(format!("/admin/env/uploads/{id}")).header(header::COOKIE, &cookie), vec![]).await;
    assert_eq!((s, said(&b)["length"].as_u64()), (StatusCode::OK, Some(zip.len() as u64)));
    let (s, _, b) = post_form(&app, "/admin/env/wrap", Some(&(cookie.clone(), csrf.clone())), &[("end", ""), ("upload", &id)]).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert!(row(&app, "index.html").is_some() && row(&app, "a.png").unwrap().1.unwrap().starts_with("{\"blob\""));
}

#[tokio::test]
async fn a_zip_coming_in_in_parts_holds_its_room_from_the_start_open_ones_are_few_and_only_who_may_wrap_sends_one() {
    let app = open_app();
    let sys = app.site();
    let start = |who: &str, size: u64| cms_harness::blobs::start(&sys, who, size, "a.zip");
    // Each fits the room alone; the second finds what the first will write taken, though no byte of it came.
    let room = cms_harness::blobs::room(&sys.site_files()).unwrap();
    let first = start("key:a", room / 4 * 3).unwrap();
    let e = start("key:b", room / 4 * 3).unwrap_err();
    assert!(e.contains("还在传的压缩包还要占"), "{e}");
    cms_harness::blobs::forget(&sys, &first);
    // A system takes a few at once.
    for who in ["key:a", "key:b", "key:c", "key:d"] {
        start(who, 10).unwrap();
    }
    let e = start("key:e", 10).unwrap_err();
    assert!(e.contains("4 个压缩包在分段传"), "{e}");
    // One key or account has two coming at once: a third and the one whose bytes came last longest ago goes.
    let other = open_app();
    let sys = other.site();
    let start = |size: u64| cms_harness::blobs::start(&sys, "key:x", size, "a.zip").unwrap();
    let (x1, x2) = (start(10), start(10));
    aged(&sys.site_files().join(".parts").join(format!("{x1}.part")), DAY / 2);
    let x3 = start(10);
    let here = |id: &str| cms_harness::blobs::status(&sys, "key:x", id).is_ok();
    assert_eq!((here(&x1), here(&x2), here(&x3)), (false, true, true));

    // An editor, who may not wrap, sends no byte either.
    let app = open_app();
    let id = cms_harness::blobs::start(&app.site(), "editor@test", 10, "a.zip").unwrap();
    let (cookie, csrf) = admin_session(&app, "editor").await;
    let (s, _, b) = post_form(&app, "/admin/env/uploads", Some(&(cookie.clone(), csrf.clone())), &[("size", "10"), ("name", "a.zip")]).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    let put = Request::put(format!("/admin/env/uploads/{id}?at=0")).header(header::COOKIE, &cookie).header("x-csrf-token", &csrf);
    assert_eq!(call(&app, put, vec![1; 10]).await.0, StatusCode::FORBIDDEN);
    assert_eq!(call(&app, Request::get(format!("/admin/env/uploads/{id}")).header(header::COOKIE, &cookie), vec![]).await.0, StatusCode::FORBIDDEN);
    assert_eq!(cms_harness::blobs::status(&app.site(), "editor@test", &id).unwrap().1, 0);
    assert_eq!(std::fs::read_dir(app.site().site_files().join(".parts")).unwrap().count(), 2);
}

/// Whether `done` holds within ten seconds.
fn soon(done: impl Fn() -> bool) -> bool {
    let t = std::time::Instant::now();
    while !done() {
        if t.elapsed() > Duration::from_secs(10) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    true
}

#[test]
fn a_zip_is_read_hashed_and_on_the_disk_before_the_writer_is_taken() {
    let app = open_app();
    let sys = app.site();
    let b64 = |zip: Vec<u8>| base64::engine::general_purpose::STANDARD.encode(zip);
    let page: &[u8] = b"<h1>w</h1><img src=\"/a.png\">";
    let calls = [
        ("wrap_project", wrap_args(&zip_of(&[("index.html", page), ("a.png", &picture(300_000, 21))])), 1),
        ("upload_site_bundle", json!({ "zip_base64": b64(zip_of(&[("b.png", &picture(200_000, 22))])), "note": "x" }), 2),
    ];
    for (tool, args, blobs) in calls {
        let held = sys.conn();
        let call = {
            let app = app.clone();
            std::thread::spawn(move || cms_harness::tools::call(&app, &builder(), tool, args))
        };
        let early = soon(|| blobs_in(&sys.site_files()).0.len() == blobs);
        drop(held);
        call.join().unwrap().unwrap();
        assert!(early, "{tool}: its bytes waited for the writer");
    }
}

#[test]
fn a_move_puts_the_bytes_in_before_it_takes_the_writers() {
    let app = open_app();
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    ok(&app, &builder(), "set_end", json!({ "name": "b", "title": "乙", "note": "x" }));
    let png = picture(400_000, 23);
    ok(&app, &builder(), "write_site_file", json!({ "path": "b/a.png", "content": base64::engine::general_purpose::STANDARD.encode(&png), "note": "x" }));
    let site = app.site();
    let held = site.conn();
    let call = {
        let app = app.clone();
        std::thread::spawn(move || cms_harness::tools::call(&app, &builder(), "move_end", json!({ "name": "b", "to": "staff", "new_title": "员工", "confirm": "b", "note": "x" })))
    };
    let there = cms_harness::site::files_dir(&app.data_dir, "staff");
    let early = soon(|| blobs_in(&there).0.len() == 1);
    drop(held);
    call.join().unwrap().unwrap();
    assert!(early, "the bytes waited for the writers");
    assert_eq!(std::fs::read(&blobs_in(&there).0[0]).unwrap(), png);
}

#[test]
fn a_restore_packs_the_bytes_it_replaces_before_it_takes_the_writers() {
    let app = open_app();
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    let png = picture(2_500_000, 24);
    ok(&app, &builder(), "write_site_file", json!({ "path": "a.png", "content": base64::engine::general_purpose::STANDARD.encode(&png), "note": "x" }));
    let mut bytes = std::io::Cursor::new(vec![]);
    cms_harness::backup::export(&app.ledger().conn(), &app.site().conn(), &app.data_dir, &mut bytes).unwrap();
    let site = app.site();
    let held = site.conn();
    let call = {
        let (app, bytes) = (app.clone(), bytes.into_inner());
        std::thread::spawn(move || cms_harness::backup::restore_live(&app, std::io::Cursor::new(&bytes)))
    };
    let backups = app.data_dir.join("backups");
    let packed = || std::fs::read_dir(&backups).into_iter().flatten().filter_map(|e| e.ok()).any(|e| e.file_name().to_string_lossy().starts_with("before-restore") && e.metadata().is_ok_and(|m| m.len() >= png.len() as u64));
    let early = soon(packed);
    drop(held);
    call.join().unwrap().unwrap();
    assert!(early, "the bytes waited for the writers");
}

#[test]
fn the_sweep_lets_its_reader_go_once_it_knows_what_is_named_and_puts_back_what_was_written_again() {
    let app = open_app();
    let sys = app.site();
    sys.set_readers(1);
    let (_, at) = blob(&sys.site_files(), &picture(5000, 25), 40);
    let mut free = false;
    // Written again between the sweep's first look and its taking the file aside: it goes back.
    let gone = cms_harness::blobs::sweep_with(&sys, cms_harness::blobs::GRACE, &mut |p| {
        free = sys.read_now().is_some();
        aged(p, Duration::ZERO);
    })
    .unwrap();
    assert_eq!((gone, at.exists(), free), (0, true, true));
}

/// A bundle too large for a call comes in in parts too, and its pages are templates as a bundle's are.
#[tokio::test]
async fn a_bundle_comes_in_in_parts_as_a_wrap_does() {
    let app = open_app();
    let auth = format!("Bearer {}", key(&app, &[cms_harness::auth::Scope::Write, cms_harness::auth::Scope::Structure]));
    let zip = zip_of(&[("index.html", b"<h1>{{ 6 * 7 }}</h1>"), ("a.png", &picture(9000, 3))]);
    let (s, _, b) = call(&app, Request::post("/api/v1/uploads").header(header::AUTHORIZATION, &auth), json!({ "size": zip.len(), "name": "b.zip" }).to_string().into_bytes()).await;
    assert_eq!(s, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
    let id = said(&b)["id"].as_str().unwrap().to_string();
    let (s, _, _) = call(&app, Request::put(format!("/api/v1/uploads/{id}?at=0")).header(header::AUTHORIZATION, &auth), zip.clone()).await;
    assert_eq!(s, StatusCode::OK);
    // A body besides the id is refused, as the tool refuses both; the upload waits for the call that names it alone.
    let (s, _, b) = call(&app, Request::post(format!("/api/v1/site/bundle?upload={id}&note=x")).header(header::AUTHORIZATION, &auth), zip.clone()).await;
    assert!(s == StatusCode::BAD_REQUEST && String::from_utf8_lossy(&b).contains("只给一个"), "{s} {}", String::from_utf8_lossy(&b));
    let (s, _, b) = call(&app, Request::post(format!("/api/v1/site/bundle?upload={id}&note=x")).header(header::AUTHORIZATION, &auth), vec![]).await;
    assert_eq!(s, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
    assert_eq!(said(&b)["result"]["files"], 2);
    assert!(row(&app, "a.png").unwrap().1.unwrap().starts_with("{\"blob\""));
    let (cookie, _) = admin_session(&app, "builder").await;
    let base = preview_base(&app, &cookie).await;
    let (_, _, page) = call(&app, Request::get(format!("{base}/")).header(header::COOKIE, &cookie), vec![]).await;
    assert!(String::from_utf8_lossy(&page).contains(">42</h1>"), "{}", String::from_utf8_lossy(&page));
    // The upload is done with; one call names the zip one way.
    assert_eq!(call(&app, Request::get(format!("/api/v1/uploads/{id}")).header(header::AUTHORIZATION, &auth), vec![]).await.0, StatusCode::NOT_FOUND);
    let both = cms_harness::tools::call(&app, &builder(), "upload_site_bundle", json!({ "zip_base64": "UEsFBg==", "upload": id, "note": "x" }));
    assert!(both.is_err_and(|e| e.contains("只给一个")));
}

/// A body that says whether anything read a byte of it.
fn watched() -> (axum::body::Body, std::sync::Arc<std::sync::atomic::AtomicBool>) {
    let read = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let r = read.clone();
    let part = futures_util::stream::once(async move {
        r.store(true, std::sync::atomic::Ordering::SeqCst);
        Ok::<_, std::io::Error>(axum::body::Bytes::from(vec![7u8; 1 << 20]))
    });
    (axum::body::Body::from_stream(part), read)
}

#[tokio::test]
async fn a_part_or_a_zip_sent_without_a_valid_key_is_never_read() {
    let app = open_app();
    let auth = format!("Bearer {}", key(&app, &[cms_harness::auth::Scope::Write, cms_harness::auth::Scope::Structure]));
    let (s, _, b) = call(&app, Request::post("/api/v1/uploads").header(header::AUTHORIZATION, &auth), json!({ "size": 4 << 20 }).to_string().into_bytes()).await;
    assert_eq!(s, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
    let id = said(&b)["id"].as_str().unwrap().to_string();
    let writer = format!("Bearer {}", cms_harness::auth::create_key(&app.ledger().conn(), "writer", &[cms_harness::auth::Scope::Write]).unwrap());
    let (cookie, _) = admin_session(&app, "builder").await;
    let part = format!("/api/v1/uploads/{id}?at=0");
    let admin_part = format!("/admin/env/uploads/{id}?at=0");
    let sent: Vec<(axum::http::request::Builder, StatusCode)> = vec![
        (Request::put(&part), StatusCode::UNAUTHORIZED),
        (Request::put(&part).header(header::AUTHORIZATION, "Bearer hc_not_a_key"), StatusCode::UNAUTHORIZED),
        (Request::put(&part).header(header::AUTHORIZATION, &writer), StatusCode::FORBIDDEN),
        (Request::post("/api/v1/ends/wrap?end=x&title=x&note=x"), StatusCode::UNAUTHORIZED),
        (Request::post("/api/v1/ends/wrap?end=x&title=x&note=x").header(header::AUTHORIZATION, "Bearer hc_not_a_key"), StatusCode::UNAUTHORIZED),
        (Request::post("/api/v1/site/bundle?note=x"), StatusCode::UNAUTHORIZED),
        (Request::post("/api/v1/uploads"), StatusCode::UNAUTHORIZED),
        (Request::post("/api/v1/uploads").header(header::AUTHORIZATION, "Bearer hc_not_a_key"), StatusCode::UNAUTHORIZED),
        (Request::post("/api/v1/uploads").header(header::AUTHORIZATION, &writer), StatusCode::FORBIDDEN),
        (Request::post("/api/v1/tools/wrap_project"), StatusCode::UNAUTHORIZED),
        (Request::post("/mcp").header(header::AUTHORIZATION, "Bearer hc_not_a_key"), StatusCode::UNAUTHORIZED),
        (Request::put(&admin_part).header(header::COOKIE, &cookie).header("x-csrf-token", "wrong"), StatusCode::FORBIDDEN),
    ];
    for (req, status) in sent {
        let (body, read) = watched();
        let resp = cms_harness::api::router(app.clone()).oneshot(req.body(body).unwrap()).await.unwrap();
        assert_eq!(resp.status(), status);
        assert!(!read.load(std::sync::atomic::Ordering::SeqCst), "a byte was read before the key was checked ({status})");
    }
    // No session at all: sent to sign in, the body never touched either.
    let (body, read) = watched();
    let resp = cms_harness::api::router(app.clone()).oneshot(Request::put(&admin_part).body(body).unwrap()).await.unwrap();
    assert!(resp.status().is_redirection() || resp.status().is_client_error(), "{}", resp.status());
    assert!(!read.load(std::sync::atomic::Ordering::SeqCst));
    // Nothing of any of them reached the disk.
    let (s, _, b) = call(&app, Request::get(format!("/api/v1/uploads/{id}")).header(header::AUTHORIZATION, &auth), vec![]).await;
    assert_eq!((s, said(&b)["length"].as_u64()), (StatusCode::OK, Some(0)));
    let parts = app.site().site_files().join(".parts");
    let held: u64 = std::fs::read_dir(&parts).map(|d| d.flatten().filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum()).unwrap_or(0);
    assert!(held < 4096, "{held} bytes under .parts");
    // The same body with the key is read: the watch above sees a read when there is one.
    let (body, read) = watched();
    let resp = cms_harness::api::router(app.clone()).oneshot(Request::put(&part).header(header::AUTHORIZATION, &auth).body(body).unwrap()).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(read.load(std::sync::atomic::Ordering::SeqCst));
}

async fn ranged(app: &Shared, path: &str, method: &str, range: Option<&str>, if_range: Option<&str>) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut req = Request::builder().method(method).uri(path);
    if let Some(r) = range {
        req = req.header(header::RANGE, r);
    }
    if let Some(r) = if_range {
        req = req.header(header::IF_RANGE, r);
    }
    call(app, req, vec![]).await
}

#[tokio::test]
async fn a_file_beside_the_database_is_sent_in_parts_as_asked() {
    let app = open_app();
    let video = picture(1000, 15);
    ok(&app, &builder(), "wrap_project", wrap_args(&zip_of(&[("index.html", b"<video src=\"/v.mp4\"></video>"), ("v.mp4", &video)])));
    publish_all(&app);
    let sent = || app.ops.snapshot(std::time::Instant::now())["total"]["bytes"].as_u64().unwrap();
    let before = sent();
    let (s, h, b) = ranged(&app, "/v.mp4", "GET", None, None).await;
    assert_eq!((s, b.as_slice(), h[header::ACCEPT_RANGES].to_str().unwrap(), h[header::CONTENT_LENGTH].to_str().unwrap()), (StatusCode::OK, video.as_slice(), "bytes", "1000"));
    // The request log counts what streamed, once it is sent.
    assert_eq!(sent() - before, 1000);
    let etag = h[header::ETAG].to_str().unwrap().to_string();
    // What a browser's video asks first, and a seek.
    for (asked, first, last) in [("bytes=0-1", 0, 1), ("bytes=990-", 990, 999), ("bytes=-5", 995, 999), ("bytes=100-5000", 100, 999)] {
        let (s, h, b) = ranged(&app, "/v.mp4", "GET", Some(asked), None).await;
        assert_eq!(s, StatusCode::PARTIAL_CONTENT, "{asked}");
        assert_eq!(h[header::CONTENT_RANGE], format!("bytes {first}-{last}/1000").as_str(), "{asked}");
        assert_eq!((b.as_slice(), h[header::CONTENT_LENGTH].to_str().unwrap()), (&video[first..=last], (last - first + 1).to_string().as_str()), "{asked}");
    }
    let (s, h, b) = ranged(&app, "/v.mp4", "GET", Some("bytes=1000-"), None).await;
    assert_eq!((s, h[header::CONTENT_RANGE].to_str().unwrap(), b.len()), (StatusCode::RANGE_NOT_SATISFIABLE, "bytes */1000", 0));
    // Several ranges, or a range of another version: the whole file.
    assert_eq!(ranged(&app, "/v.mp4", "GET", Some("bytes=0-1,5-6"), None).await.2, video);
    assert_eq!(ranged(&app, "/v.mp4", "GET", Some("bytes=0-1"), Some("\"0000000000000000\"")).await.0, StatusCode::OK);
    assert_eq!(ranged(&app, "/v.mp4", "GET", Some("bytes=0-1"), Some(&etag)).await.0, StatusCode::PARTIAL_CONTENT);
    // Only its headers.
    let (s, h, b) = ranged(&app, "/v.mp4", "HEAD", None, None).await;
    assert_eq!((s, h[header::CONTENT_LENGTH].to_str().unwrap(), b.len()), (StatusCode::OK, "1000", 0));
    let (s, h, b) = ranged(&app, "/v.mp4", "HEAD", Some("bytes=0-9"), None).await;
    assert_eq!((s, h[header::CONTENT_LENGTH].to_str().unwrap(), b.len()), (StatusCode::PARTIAL_CONTENT, "10", 0));
    // The validator still answers 304 without a byte read; and in the preview the same parts.
    let (s, _, _) = call(&app, Request::get("/v.mp4").header(header::IF_NONE_MATCH, &etag), vec![]).await;
    assert_eq!(s, StatusCode::NOT_MODIFIED);
    let (cookie, _) = admin_session(&app, "builder").await;
    let base = preview_base(&app, &cookie).await;
    let (s, h, b) = ranged(&app, &format!("{base}/v.mp4"), "GET", Some("bytes=0-1"), None).await;
    assert_eq!((s, h[header::CONTENT_RANGE].to_str().unwrap(), b.as_slice()), (StatusCode::PARTIAL_CONTENT, "bytes 0-1/1000", &video[..2]));
}

/// Waits for `child` (the program) and gives its exit status and its peak memory in bytes. On macOS the peak is the
/// kernel's own figure for the child (`wait4`). On Linux that figure begins at the memory of the process that
/// started the child: this one, with the tests' big buffers in it, whose memory the child shares until it becomes
/// the program (128 MB files read as 549 and 680 MB there). So on Linux the program's own high-water mark is read
/// from `/proc` while it runs, only once it is the program, and the last reading before it ends is its peak: a
/// program that held such a file would show it for far longer than the time between two readings.
fn ended_with_peak(child: std::process::Child) -> (i32, u64) {
    let pid = child.id() as i32;
    let (mut status, mut usage) = (0, unsafe { std::mem::zeroed::<libc::rusage>() });
    let mut read = None;
    loop {
        if cfg!(target_os = "linux") {
            let program = std::fs::read_link(format!("/proc/{pid}/exe")).is_ok_and(|exe| exe.file_name() == Path::new(env!("CARGO_BIN_EXE_cms-harness")).file_name());
            let mark = std::fs::read_to_string(format!("/proc/{pid}/status")).ok().and_then(|s| {
                s.lines().find_map(|l| l.strip_prefix("VmHWM:")).and_then(|kb| kb.trim().trim_end_matches("kB").trim().parse::<u64>().ok())
            });
            if let (true, Some(kb)) = (program, mark) {
                read = Some(kb * 1024);
            }
        }
        match unsafe { libc::wait4(pid, &mut status, libc::WNOHANG, &mut usage) } {
            0 => std::thread::sleep(Duration::from_micros(300)),
            ended => {
                assert_eq!(ended, pid, "the program was waited for");
                break;
            }
        }
    }
    let peak = match cfg!(target_os = "linux") {
        true => read.expect("the program's memory was read at least once while it ran"),
        false => usage.ru_maxrss as u64,
    };
    (status, peak)
}

/// The program's export copies a file beside the database to its place a piece at a time: its peak memory
/// (`ended_with_peak`, not timed) stays far below the file's size, and the copy is whole.
#[test]
fn the_program_exports_a_big_file_without_holding_it_in_memory() {
    let data = std::env::temp_dir().join(format!("hc-export-held-{:016x}", rand::random::<u64>()));
    let program = env!("CARGO_BIN_EXE_cms-harness");
    let made = std::process::Command::new(program).args(["admin", "a@localhost"]).env("HC_DATA", &data).output().unwrap();
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    let mut film = vec![7u8; 128 << 20];
    film[..8].copy_from_slice(&rand::random::<u64>().to_le_bytes());
    let hash = BlobHash::of(&film);
    let at = cms_harness::site::blob_path(&cms_harness::site::files_dir(&data, "site"), &hash);
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::write(&at, &film).unwrap();
    let db = cms_harness::db::Connection::open(data.join("systems/site/data.db")).unwrap();
    db.execute("INSERT INTO site_files(path, published) VALUES ('film.mp4', ?1)", [json!({ "blob": hash, "size": film.len() }).to_string()]).unwrap();
    drop(db);
    let out = data.join("out");
    let child = std::process::Command::new(program).arg("export").arg(&out).env("HC_DATA", &data).stdout(std::process::Stdio::null()).spawn().unwrap();
    let (status, peak) = ended_with_peak(child);
    println!("export of a {} MB file: peak memory {} MB", film.len() >> 20, peak >> 20);
    assert!(libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0, "{status}");
    assert!(std::fs::read(out.join("film.mp4")).unwrap() == film, "the copy is whole");
    assert!(peak < 80 << 20, "peak memory {} MB for a {} MB file", peak >> 20, film.len() >> 20);
    let _ = std::fs::remove_dir_all(&data);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_beside_the_database_bigger_than_a_page_is_exported_whole() {
    let app = open_app();
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "content": "<video src=\"/film.mp4\"></video>", "note": "x" }));
    // Over the 64 MB a page or a file built in memory may be.
    let film = picture(65 << 20, 7);
    cms_harness::changes::stage_file(&app.site().conn(), &builder(), "film.mp4", cms_harness::site::Put::Bytes(&film), "x").unwrap();
    publish_all(&app);
    let dir = std::env::temp_dir().join(format!("hc-export-big-{:016x}", rand::random::<u64>()));
    cms_harness::export::export(&app, &app.site(), &dir).await.unwrap();
    assert!(std::fs::read(dir.join("film.mp4")).unwrap() == film, "the exported film is the stored one");
    // A take-out copies it from where it is stored.
    let out = std::env::temp_dir().join(format!("hc-take-out-big-{:016x}", rand::random::<u64>()));
    cms_harness::export::take_out(&app, &app.site(), &out).await.unwrap();
    let copies: Vec<PathBuf> = walk(&out).into_iter().filter(|p| p.ends_with("film.mp4")).collect();
    assert!(!copies.is_empty() && copies.iter().all(|p| std::fs::read(p).unwrap() == film), "{copies:?}");
    // Stored bytes shorter than their row says: the take-out stops and says so, and leaves no short copy.
    let stored = reference(&row(&app, "film.mp4").unwrap().0.unwrap());
    let at = cms_harness::site::blob_path(&app.site().site_files(), &stored.blob);
    std::fs::OpenOptions::new().write(true).open(&at).unwrap().set_len(1000).unwrap();
    let again = std::env::temp_dir().join(format!("hc-take-out-short-{:016x}", rand::random::<u64>()));
    let said = cms_harness::export::take_out(&app, &app.site(), &again).await.err().unwrap_or_default();
    assert!(said.contains("内容不完整"), "{said}");
    assert!(walk(&again).iter().all(|p| !p.ends_with("film.mp4")), "a short copy was left");
    for d in [&dir, &out, &again, &app.data_dir] {
        let _ = std::fs::remove_dir_all(d);
    }
}

#[test]
fn a_reference_with_a_field_a_later_release_adds_is_still_read() {
    let app = open_app();
    let sys = app.site();
    let png = picture(1200, 21);
    let b = cms_harness::blobs::put(&sys.site_files(), &png).unwrap();
    let later = json!({ "blob": b.blob.as_str(), "size": png.len(), "made_by": "a later release" }).to_string();
    assert_eq!(cms_harness::site::Stored::parse("a.png", &later).unwrap(), cms_harness::site::Stored::Blob(b));
    sys.conn().execute("INSERT INTO site_files(path, published) VALUES ('a.png', ?1)", [&later]).unwrap();
    assert_eq!(cms_harness::site::bytes(&sys.conn(), &sys.site_files(), cms_harness::site::Mode::Live, "a.png").unwrap().unwrap(), png);
}

/// The names and bytes of an archive's entries.
fn entries(archive: &[u8]) -> Vec<(String, Vec<u8>)> {
    use std::io::Read;
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(archive)).unwrap();
    (0..zip.len())
        .map(|i| {
            let mut f = zip.by_index(i).unwrap();
            let mut d = vec![];
            f.read_to_end(&mut d).unwrap();
            (f.name().unwrap().to_string(), d)
        })
        .collect()
}

#[test]
fn a_backup_holds_the_bytes_its_rows_name_checked_and_names_the_file_whose_bytes_are_wrong() {
    let app = open_app();
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    let sys = app.site();
    let (png, old) = (picture(3000, 22), picture(3100, 23));
    ok(&app, &builder(), "write_site_file", json!({ "path": "a.png", "content": base64::engine::general_purpose::STANDARD.encode(&old), "note": "x" }));
    publish_all(&app);
    ok(&app, &builder(), "write_site_file", json!({ "path": "a.png", "content": base64::engine::general_purpose::STANDARD.encode(&png), "note": "x" }));
    let (orphan, _) = blob(&sys.site_files(), b"named by nothing", 0);
    let backup = || {
        let mut out = std::io::Cursor::new(Vec::new());
        cms_harness::backup::export(&app.ledger().conn(), &sys.conn(), &app.data_dir, &mut out).map(|_| out.into_inner())
    };
    let names: Vec<String> = entries(&backup().unwrap()).into_iter().map(|(n, _)| n).filter(|n| n.starts_with("site-files/")).collect();
    let entry = |h: &BlobHash| format!("site-files/{}/{h}", &h.as_str()[..2]);
    // The draft's bytes and the live copy's (a version names them too); not what nothing names.
    assert_eq!(names, { let mut n = vec![entry(&BlobHash::of(&png)), entry(&BlobHash::of(&old))]; n.sort(); n });
    assert!(!names.contains(&entry(&orphan)));

    // Bytes that are not what their name says, or are gone, stop the backup and are named.
    let at = cms_harness::site::blob_path(&sys.site_files(), &BlobHash::of(&png));
    std::fs::write(&at, picture(3000, 99)).unwrap();
    let e = backup().unwrap_err();
    assert!(e.contains("a.png") && e.contains("对不上"), "{e}");
    std::fs::remove_file(&at).unwrap();
    let e = backup().unwrap_err();
    assert!(e.contains("a.png") && e.contains("读不出来"), "{e}");
    std::fs::write(&at, &png).unwrap();

    // A restore takes no file already there on trust: a short one under the name is written again whole.
    let archive = backup().unwrap();
    let there = std::env::temp_dir().join(format!("hc-writer-trust-{}", rand::random::<u64>()));
    let short = cms_harness::site::blob_path(&cms_harness::site::files_dir(&there, "site"), &BlobHash::of(&png));
    std::fs::create_dir_all(short.parent().unwrap()).unwrap();
    std::fs::write(&short, &png[..10]).unwrap();
    as_reader(|| cms_harness::backup::unpack(std::io::Cursor::new(&archive), &there, None)).unwrap();
    assert_eq!(std::fs::read(&short).unwrap(), png);
    let _ = std::fs::remove_dir_all(&there);

    // Bytes only an earlier version names, gone: nobody can put them back, so they stop no backup after; the rest
    // is in.
    publish_all(&app);
    std::fs::remove_file(cms_harness::site::blob_path(&sys.site_files(), &BlobHash::of(&old))).unwrap();
    let names: Vec<String> = entries(&backup().unwrap()).into_iter().map(|(n, _)| n).filter(|n| n.starts_with("site-files/")).collect();
    assert_eq!(names, [entry(&BlobHash::of(&png))]);

    // Bytes already broken here do not stop the restore of a good archive (the copy it takes first leaves them
    // out), and the restore brings them back.
    std::fs::write(&at, b"broken").unwrap();
    assert!(backup().is_err());
    cms_harness::backup::restore_live(&app, std::io::Cursor::new(&archive)).unwrap();
    assert_eq!(std::fs::read(&at).unwrap(), png);
    let _ = std::fs::remove_dir_all(&app.data_dir);
}

#[test]
fn another_systems_bytes_go_into_its_backup_and_come_back_where_its_rows_look() {
    let app = open_app();
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    ok(&app, &builder(), "create_system", json!({ "name": "shop", "title": "店", "note": "x" }));
    let png = picture(3300, 41);
    ok(&app, &builder(), "set_end", json!({ "system": "shop", "name": "b", "title": "乙", "note": "x" }));
    ok(&app, &builder(), "write_site_file", json!({ "system": "shop", "path": "b/logo.png", "content": base64::engine::general_purpose::STANDARD.encode(&png), "note": "x" }));
    let mut out = std::io::Cursor::new(Vec::new());
    cms_harness::backup::export_system(&app, &app.system("shop").unwrap(), &mut out).unwrap();
    let archive = out.into_inner();
    let h = BlobHash::of(&png);
    let at = format!("systems/shop/site-files/{}/{h}", &h.as_str()[..2]);
    assert!(entries(&archive).iter().any(|(n, b)| *n == at && *b == png), "{at}");
    // That system alone, into another data folder: its bytes are in its own folder there.
    let there = std::env::temp_dir().join(format!("hc-writer-shop-{}", rand::random::<u64>()));
    as_reader(|| cms_harness::backup::unpack(std::io::Cursor::new(&archive), &there, Some("shop"))).unwrap();
    assert_eq!(std::fs::read(cms_harness::site::blob_path(&cms_harness::site::files_dir(&there, "shop"), &h)).unwrap(), png);
    let _ = std::fs::remove_dir_all(&there);
    let _ = std::fs::remove_dir_all(&app.data_dir);
}

#[test]
fn bytes_get_their_name_only_once_they_are_on_the_disk_whole() {
    let app = open_app();
    let files = app.site().site_files();
    let mut w = cms_harness::blobs::Writer::new(&files).unwrap();
    w.write_all(b"half of it").unwrap();
    let written = w.finish().unwrap();
    let at = cms_harness::site::blob_path(&files, &written.blob.blob);
    // Written, checked and not yet placed: nothing is under the name. Dropped, nothing is left at all.
    assert!(!at.exists());
    drop(written);
    assert_eq!(std::fs::read_dir(files.join(".tmp")).unwrap().count(), 0);
    let mut w = cms_harness::blobs::Writer::new(&files).unwrap();
    w.write_all(b"half of it").unwrap();
    let placed = cms_harness::blobs::place(&files, vec![w.finish().unwrap()]).unwrap();
    assert_eq!((std::fs::read(&at).unwrap(), placed[0].size), (b"half of it".to_vec(), 10));
    assert_eq!(std::fs::read_dir(files.join(".tmp")).unwrap().count(), 0);
}

#[test]
fn wrapping_again_with_replace_takes_away_only_what_a_wrap_brings() {
    let app = open_app();
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    ok(&app, &builder(), "wrap_project", wrap_args(&zip_of(&[("index.html", b"<h1>one</h1>"), ("about.html", b"<h1>about</h1>")])));
    // Built here since: a route, the admin's forms, a migration, a function, the lens.
    write_routes(&app, "site", r#"[{"method": "GET", "path": "/api/note", "fn": "note"}]"#);
    ok(&app, &builder(), "write_site_file", json!({ "path": "_server/migrations/001-p.sql", "content": "CREATE TABLE p(id INTEGER PRIMARY KEY, name TEXT);", "note": "x" }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "_server/forms.json", "content": r#"[{"table": "p", "title": "P", "title_column": "name", "fields": [{"column": "name", "label": "名", "kind": "text"}]}]"#, "note": "x" }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "_server/_fn/note.js", "content": "export default function () { return { hi: 1 } }", "note": "x" }));
    publish_all(&app);

    let mut again = wrap_args(&zip_of(&[("index.html", b"<h1>two</h1>")]));
    again["replace"] = json!(true);
    ok(&app, &builder(), "wrap_project", again);
    let deleting = |p: &str| app.site().conn().query_row("SELECT draft_deleted FROM site_files WHERE path = ?1", [p], |r| r.get::<_, bool>(0)).unwrap();
    assert!(deleting("about.html"), "a served file the new zip does not have goes");
    for kept in ["_server/routes.json", "_server/interface.md", "_server/migrations/001-p.sql", "_server/forms.json", "_server/_fn/note.js"] {
        assert!(!deleting(kept), "{kept} is the server's own");
    }

    // On a surface of its own the same: its functions stay, its pages the zip no longer has go.
    let mut surface = wrap_args(&zip_of(&[("index.html", b"<h1>b</h1>"), ("old.html", b"<h1>old</h1>")]));
    surface["end"] = json!("b");
    surface["title"] = json!("乙");
    ok(&app, &builder(), "wrap_project", surface.clone());
    ok(&app, &builder(), "write_site_file", json!({ "path": "b/_fn/hello.js", "content": "export default function () { return { hi: 1 } }", "note": "x" }));
    publish_all(&app);
    surface["zip_base64"] = json!(base64::engine::general_purpose::STANDARD.encode(zip_of(&[("index.html", b"<h1>b again</h1>")])));
    surface["replace"] = json!(true);
    ok(&app, &builder(), "wrap_project", surface);
    assert!(deleting("b/old.html") && !deleting("b/_fn/hello.js"));
}

#[tokio::test]
async fn undoing_a_release_whose_earlier_bytes_are_gone_leaves_that_file_and_takes_back_the_rest() {
    let app = open_app();
    let (old, new) = (picture(2000, 31), picture(2100, 32));
    let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
    ok(&app, &builder(), "write_site_file", json!({ "path": "a.png", "content": b64(&old), "note": "x" }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "a.html", "content": "<h1>old</h1>", "note": "x" }));
    publish_all(&app);
    ok(&app, &builder(), "write_site_file", json!({ "path": "a.png", "content": b64(&new), "note": "x" }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "a.html", "content": "<h1>new</h1>", "note": "x" }));
    let release = publish_all(&app)["release_id"].as_i64().unwrap();
    std::fs::remove_file(cms_harness::site::blob_path(&app.site().site_files(), &BlobHash::of(&old))).unwrap();
    let (back, left) = cms_harness::changes::undo(&app.site().conn(), &builder(), release, "撤回").unwrap();
    assert_eq!((back, left), (vec!["file:a.html".to_string()], vec!["file:a.png".to_string()]));
}

#[tokio::test]
async fn a_front_end_that_came_in_as_it_was_is_served_byte_for_byte_with_its_pictures_beside_the_database() {
    let app = open_app();
    let page: &[u8] = b"<!doctype html><title>Old</title><h1>Hello {{ 7*7 }}</h1><p>50% off {% if sale %}</p><img src=\"pic.png\">";
    let pic = picture(4000, 51);
    ok(&app, &builder(), "wrap_project", wrap_args(&zip_of(&[("index.html", page), ("pic.png", &pic)])));
    publish_all(&app);
    let stored: String = app.site().conn().query_row("SELECT published FROM site_files WHERE path = 'pic.png'", [], |r| r.get(0)).unwrap();
    assert!(stored.contains("\"blob\""), "{stored}");
    for (path, want) in [("/", page.to_vec()), ("/index.html", page.to_vec()), ("/pic.png", pic)] {
        let resp = cms_harness::api::router(app.clone()).oneshot(Request::get(path).body(axum::body::Body::empty()).unwrap()).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "{path}");
        assert_eq!(resp.into_body().collect().await.unwrap().to_bytes().to_vec(), want, "{path}");
    }
}

/// From the first reader on, the start line is said for each data folder: how many systems it holds, where their
/// bytes go and why. Run here as that release (this build is numbered below it), on a folder whose floor is not
/// raised, then on one whose is.
#[test]
fn from_the_first_reader_the_start_line_is_said_for_each_data_folder() {
    let app = pooled_app();
    let home = app.site().home.display().to_string();
    let closed = as_reader(|| cms_harness::blobs::start_lines(&app));
    assert!(closed.len() == 1 && closed[0].contains(&format!("（{home}）：1 个系统存在数据库里")) && closed[0].contains("HC_SITE_FILES=disk"), "{closed:?}");
    open_floor(&app);
    let open = as_reader(|| cms_harness::blobs::start_lines(&app));
    assert!(open.len() == 1 && open[0].contains(&format!("（{home}）：1 个系统存在磁盘上")) && open[0].contains(&format!("最多退回到 {}", cms_harness::blobs::FIRST_READER)), "{open:?}");
}

/// The server says at start, for each data folder, where a binary's bytes go and why: the setting, or how far back
/// the folder may still go.
#[test]
fn the_server_says_at_start_where_a_folders_bytes_go_and_why() {
    let program = env!("CARGO_BIN_EXE_cms-harness");
    let said = |setting: Option<&str>| {
        let data = std::env::temp_dir().join(format!("hc-start-{:016x}", rand::random::<u64>()));
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port().to_string();
        let mut run = std::process::Command::new(program);
        run.env("HC_DATA", &data).env("HC_PORT", &port).env_remove("HC_SITE_FILES").stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped());
        if let Some(v) = setting {
            run.env("HC_SITE_FILES", v);
        }
        let mut child = run.spawn().unwrap();
        let err = child.stderr.take().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            use std::io::BufRead;
            for line in std::io::BufReader::new(err).lines().map_while(Result::ok) {
                if line.starts_with("站点文件") {
                    let _ = tx.send(line);
                }
            }
        });
        // A guard against a server that never says it, not a measure.
        let line = rx.recv_timeout(Duration::from_secs(60));
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(&data);
        line.unwrap()
    };
    let made_by = env!("CARGO_PKG_VERSION");
    let closed = said(None);
    if cms_harness::upgrade::older(made_by, cms_harness::blobs::FIRST_READER) {
        // Below the first reader, which this build is: this release's rule, the same for every folder, and no
        // setting it would ignore, no release it has not.
        assert!(closed.contains(cms_harness::blobs::ROWS) && !closed.contains("HC_SITE_FILES") && !closed.contains(cms_harness::blobs::FIRST_READER), "{closed}");
    } else {
        assert!(closed.contains("1 个系统存在磁盘上") && closed.contains(&format!("最多退回到 {made_by}")), "{closed}");
    }
    // The setting raises the floor to the first reader, which a program below it cannot do: there it is ignored,
    // and the line says so.
    let set = said(Some("disk"));
    if cms_harness::upgrade::older(made_by, cms_harness::blobs::FIRST_READER) {
        assert!(set.contains("这个版本不认 HC_SITE_FILES=disk") && set.contains(cms_harness::blobs::ROWS), "{set}");
    } else {
        assert!(set.contains("1 个系统存在磁盘上") && set.contains("设了 HC_SITE_FILES=disk"), "{set}");
    }
}

#[test]
fn a_data_folder_made_by_a_release_that_reads_references_writes_them_from_the_start() {
    let folder = || {
        let dir = std::env::temp_dir().join(format!("hc-writer-made-{}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    };
    let floor = |dir: &Path| cms_harness::upgrade::State::load(dir).unwrap().and_then(|s| s.floor);
    let reader = cms_harness::blobs::FIRST_READER;
    // Made by the first release that reads them: nothing older ever ran it, so nothing older can read it wrong.
    let new = folder();
    drop(cms_harness::store::open_environment_as(&new, &new.join("harness.db"), reader).unwrap());
    assert_eq!(floor(&new).as_deref(), Some(reader));
    assert!(cms_harness::blobs::on_disk(&new));
    // Opened again by the same release, or a later one: it stays as it was made.
    drop(cms_harness::store::open_environment_as(&new, &new.join("harness.db"), "9.9.9").unwrap());
    assert_eq!(floor(&new).as_deref(), Some(reader));
    // Made by a release before the reader: rows, as today.
    let older = folder();
    drop(cms_harness::store::open_environment_as(&older, &older.join("harness.db"), "0.6.1").unwrap());
    assert_eq!(floor(&older).as_deref(), Some("0.6.1"));
    assert!(!cms_harness::blobs::on_disk(&older));
    // A folder with its ledger and no word of what made it is from before this was recorded: old, whatever opens it.
    let unknown = folder();
    drop(cms_harness::store::open_environment_as(&unknown, &unknown.join("harness.db"), "0.6.1").unwrap());
    std::fs::remove_dir_all(unknown.join("versions")).unwrap();
    drop(cms_harness::store::open_environment_as(&unknown, &unknown.join("harness.db"), reader).unwrap());
    assert_eq!(floor(&unknown), None);
    assert!(!cms_harness::blobs::on_disk(&unknown));
    for dir in [new, older, unknown] {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// What a hand edit's entry keeps of the draft it replaced: for a picture beside the database, a reference.
fn replaced_by_hand(app: &Shared, path: &str, first: &[u8], second: &[u8]) -> i64 {
    let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
    ok(app, &builder(), "write_site_file", json!({ "path": path, "content": b64(first), "note": "x" }));
    // The assistant replaces the draft before it is published, keeping what it was in its entry (`chat::run_tool`).
    let sys = app.site();
    let conn = sys.conn();
    let target = cms_harness::changes::Target::File(path.into());
    let before = cms_harness::hand::before(&conn, std::slice::from_ref(&target)).unwrap();
    cms_harness::changes::stage_file(&conn, &builder(), path, b64(second).as_str(), "chat").unwrap();
    cms_harness::hand::record(&conn, &builder(), before, &json!({ "kind": "write" })).unwrap().unwrap()
}

#[test]
fn bytes_only_a_hand_edit_names_are_kept_by_the_sweep_packed_by_a_backup_and_put_back_by_undo() {
    let app = open_app();
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    let sys = app.site();
    let (first, second) = (picture(3000, 51), picture(3100, 52));
    let id = replaced_by_hand(&app, "a.png", &first, &second);
    // Only the entry names the first picture now, and it is long past the grace.
    let at = cms_harness::site::blob_path(&sys.site_files(), &BlobHash::of(&first));
    aged(&at, 40 * DAY);
    assert_eq!(cms_harness::blobs::sweep_now(&sys.read(), &sys.site_files(), cms_harness::blobs::GRACE).unwrap(), 0);
    assert!(at.exists());
    let mut out = std::io::Cursor::new(Vec::new());
    cms_harness::backup::export(&app.ledger().conn(), &sys.conn(), &app.data_dir, &mut out).unwrap();
    let h = BlobHash::of(&first);
    assert!(entries(&out.into_inner()).iter().any(|(n, b)| *n == format!("site-files/{}/{h}", &h.as_str()[..2]) && *b == first));
    cms_harness::hand::undo(&sys.conn(), &builder(), id, "撤销").unwrap();
    assert_eq!(cms_harness::site::bytes(&sys.conn(), &sys.site_files(), cms_harness::site::Mode::Preview, "a.png").unwrap().unwrap(), first);
    let _ = std::fs::remove_dir_all(&app.data_dir);
}

#[test]
fn a_hand_edit_whose_earlier_bytes_are_gone_is_not_taken_back_and_stops_no_backup() {
    let app = open_app();
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    let sys = app.site();
    let (first, second) = (picture(3000, 53), picture(3100, 54));
    let id = replaced_by_hand(&app, "a.png", &first, &second);
    std::fs::remove_file(cms_harness::site::blob_path(&sys.site_files(), &BlobHash::of(&first))).unwrap();
    let shown = cms_harness::hand::list(&sys.conn()).unwrap();
    assert!(shown.iter().all(|s| !s.undo), "nothing to put back");
    let e = cms_harness::hand::undo(&sys.conn(), &builder(), id, "撤销").unwrap_err();
    assert!(e.contains("a.png") && e.contains("不在了"), "{e}");
    assert_eq!(cms_harness::site::bytes(&sys.conn(), &sys.site_files(), cms_harness::site::Mode::Preview, "a.png").unwrap().unwrap(), second);
    // A backup leaves out what only the entry names and is gone: nobody can put it back.
    let mut out = std::io::Cursor::new(Vec::new());
    cms_harness::backup::export(&app.ledger().conn(), &sys.conn(), &app.data_dir, &mut out).unwrap();
    let _ = std::fs::remove_dir_all(&app.data_dir);
}

/// An entry taken back whose bytes went since is not done again: refused in words, the draft as the undo left it.
#[test]
fn a_hand_edit_taken_back_is_not_done_again_once_its_bytes_are_gone() {
    let app = open_app();
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    let sys = app.site();
    let (first, second) = (picture(3000, 55), picture(3100, 56));
    let id = replaced_by_hand(&app, "a.png", &first, &second);
    cms_harness::hand::undo(&sys.conn(), &builder(), id, "撤销").unwrap();
    std::fs::remove_file(cms_harness::site::blob_path(&sys.site_files(), &BlobHash::of(&second))).unwrap();
    let e = cms_harness::hand::redo(&sys.conn(), &builder(), id, "重做").unwrap_err();
    assert!(e.contains("a.png") && e.contains("不在了"), "{e}");
    assert_eq!(cms_harness::site::bytes(&sys.conn(), &sys.site_files(), cms_harness::site::Mode::Preview, "a.png").unwrap().unwrap(), first);
    let _ = std::fs::remove_dir_all(&app.data_dir);
}

/// What writes a binary from its bytes (`changes::stage_bytes`: the pictures screen's 换一张 and 只换这一处) keeps
/// them where the environment keeps bytes: beside the database where it writes them there, the row naming them;
/// in the row as base64 where it does not. Over 5 MB is refused in both.
#[test]
fn bytes_written_from_the_pictures_screen_go_where_the_environment_keeps_bytes() {
    let bytes = picture(3000, 4);
    let open = open_app();
    assert!(cms_harness::changes::stage_bytes(&open.site().conn(), &builder(), "img/a.png", &bytes, "x").unwrap());
    let draft: Value = serde_json::from_str(&row(&open, "img/a.png").unwrap().1.unwrap()).unwrap();
    let hash = BlobHash::of(&bytes);
    assert_eq!((draft["blob"].as_str(), draft["size"].as_u64()), (Some(hash.to_string().as_str()), Some(3000)), "{draft}");
    assert_eq!(std::fs::read(cms_harness::site::blob_path(&open.site().site_files(), &hash)).unwrap(), bytes);
    let closed = app();
    assert!(cms_harness::changes::stage_bytes(&closed.site().conn(), &builder(), "img/a.png", &bytes, "x").unwrap());
    assert_eq!(row(&closed, "img/a.png").unwrap().1.unwrap(), json!(base64::engine::general_purpose::STANDARD.encode(&bytes)).to_string());
    for app in [&open, &closed] {
        let e = cms_harness::changes::stage_bytes(&app.site().conn(), &builder(), "img/b.png", &picture(6 << 20, 1), "x").unwrap_err();
        assert!(e.contains("5 MB"), "{e}");
    }
}

/// Where any kind of file comes in, what is public is what closed mode would take, plus what a page of the project
/// names; the rest is kept and held back (a project's keys, databases, server code), whatever the case of its name,
/// and the report says each and why.
#[tokio::test]
async fn a_file_no_browser_asks_for_is_held_back_whatever_its_kind_or_case() {
    let app = open_app();
    let page = b"<h1>Hi</h1><img src=\"/logo.png\"><script src=\"/app.js\"></script><a href=\"/docs/manual.docx\">manual</a><img src=\"/Photo.PNG\"><form action=\"/contact.aspx\" method=\"post\"><button>Send</button></form>";
    let secrets: [(&str, &[u8]); 12] = [
        ("config.yml", b"password: x"), ("settings.py", b"SECRET = 1"), ("data.sqlite", b"SQLite format 3\0"), ("server.key", b"-----BEGIN"),
        ("cert.pem", b"-----BEGIN"), ("users.csv", b"a@b.c"), ("site.bak", b"old"), ("Config.JSON", b"{\"k\":1}"), ("SERVER.JS", b"require('x')"), ("Logo2.PNG", &[1, 2, 3]),
        ("contact.aspx", b"<% SmtpClient(pw) %>"), ("send.py", b"PASSWORD = 'x'"),
    ];
    let mut files: Vec<(&str, &[u8])> = vec![("index.html", page), ("app.js", b"$.post('/send.py', {})"), ("logo.png", &[9, 9, 9]), ("docs/manual.docx", b"PK docx"), ("Photo.PNG", &[7, 7])];
    files.extend(secrets);
    let out = ok(&app, &builder(), "wrap_project", wrap_args(&zip_of(&files)));
    publish_all(&app);
    for (path, _) in &files[..5] {
        let (status, _, _) = get_with(&app, &format!("/{path}"), None).await;
        assert_eq!(status, StatusCode::OK, "{path} is what a page asks for: {out}");
    }
    let held = out["unreached"].to_string();
    for (path, _) in secrets {
        let (status, _, _) = get_with(&app, &format!("/{path}"), None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path} is held back: {out}");
        assert!(held.contains(&format!("\"{path}\"")), "the report names {path}: {held}");
        assert!(row(&app, path).is_some(), "{path} is kept, for a take-out");
    }
    assert!(out["unreached"].as_array().unwrap().iter().all(|u| u["public"] == false && u["why"].is_string()), "{held}");
    let listed: std::collections::BTreeSet<&str> = out["unreached"].as_array().unwrap().iter().map(|u| u["path"].as_str().unwrap()).collect();
    assert_eq!(listed, secrets.iter().map(|(p, _)| *p).collect(), "nothing else is held back");
    let why = |p: &str| out["unreached"].as_array().unwrap().iter().find(|u| u["path"] == p).map(|u| u["why"].as_str().unwrap().to_string()).unwrap();
    assert!(why("contact.aspx").contains("服务器端的代码") && why("server.key").contains("密钥") && !why("data.sqlite").contains("密钥"), "{held}");
}

/// A held-back file is reached only by its whole name: not by the end of a longer one (`record.metadata.db`,
/// `tsconfig.json`), nor by its start (`data.db.bak`). A script that names a database whole reaches it (a page loads
/// one that way). No address opens a key, a link to it included: only an un-hold a person publishes does.
#[tokio::test]
async fn a_held_back_file_is_reached_by_its_whole_name_and_a_key_by_no_address() {
    let app = open_app();
    let page = b"<h1>Hi</h1><script src=\"/app.js\"></script><p>Copy server.key next to the app, and keep data.db.bak.</p><a href=\"/public-key.pem?v=1\">our public key</a>";
    let script = b"const name = 'record.metadata.db'; // the privatekey.pem stays home; see tsconfig.json and app.config.json\nfetch('/sample.db');\nfetch('/id.pem');";
    let files: [(&str, &[u8]); 10] = [
        ("index.html", page), ("app.js", script), ("sample.db", b"SQLite format 3\0"), ("data.db", b"SQLite format 3\0"), ("public-key.pem", b"-----BEGIN PUBLIC"),
        ("key.pem", b"-----BEGIN PRIVATE"), ("server.key", b"-----BEGIN PRIVATE"), ("config.json", b"{\"password\":\"x\"}"), ("id.pem", b"-----BEGIN PRIVATE"), ("tsconfig.json", b"{}"),
    ];
    let out = ok(&app, &builder(), "wrap_project", wrap_args(&zip_of(&files)));
    publish_all(&app);
    let why = |p: &str| out["unreached"].as_array().unwrap().iter().find(|u| u["path"] == p).map(|u| u["why"].as_str().unwrap().to_string());
    assert!(why("public-key.pem").is_some_and(|w| w.contains("密钥")), "a key a page links is held back, and the report says why: {out}");
    for (path, _) in &files[..3] {
        assert_eq!(get_with(&app, &format!("/{path}"), None).await.0, StatusCode::OK, "{path} is what a page asks for: {out}");
    }
    for (path, _) in &files[3..] {
        assert_eq!(get_with(&app, &format!("/{path}"), None).await.0, StatusCode::NOT_FOUND, "{path} is held back: {out}");
    }
}

/// An archive whose rows name bytes beside the database, restored where binaries go into rows. A program that reads
/// them raises the floor to the first release that does, just before a database is put in, so no older release
/// meets those rows; a restore it refuses (bytes that do not match their names) leaves the floor, the mode and the
/// rows as they were, and a release below it still starts. A program below the first reader restores none of it,
/// says why, and still starts. No program raises a floor above itself. One whose rows name none leaves the floor
/// as it is. A start is `upgrade::decide`, what the program asks before it serves.
#[test]
fn a_restore_of_files_kept_beside_the_database_keeps_releases_that_cannot_read_them_out() {
    use cms_harness::upgrade::{as_version, decide, installed, Start};
    use std::io::Read as _;
    let (first, below) = (cms_harness::blobs::FIRST_READER, "0.6.1");
    assert!(cms_harness::upgrade::older(below, first));
    let archive = |app: &Shared, png: Option<&[u8]>| {
        cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
        ok(app, &builder(), "write_site_file", json!({ "path": "index.html", "content": "<h1>x</h1>", "note": "x" }));
        if let Some(png) = png {
            ok(app, &builder(), "write_site_file", json!({ "path": "a.png", "content": base64::engine::general_purpose::STANDARD.encode(png), "note": "x" }));
        }
        publish_all(app);
        let mut out = std::io::Cursor::new(Vec::new());
        cms_harness::backup::export(&app.ledger().conn(), &app.site().conn(), &app.data_dir, &mut out).unwrap();
        out.into_inner()
    };
    let png = picture(4000, 61);
    let from_open = archive(&open_app(), Some(&png));
    // The same archive with the picture's bytes changed, so they no longer match their name.
    let mut changed = 0;
    let tampered = {
        let mut from = zip::ZipArchive::new(std::io::Cursor::new(&from_open)).unwrap();
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for i in 0..from.len() {
            let mut f = from.by_index(i).unwrap();
            let name = f.name().unwrap().to_string();
            if name.starts_with("site-files/") && f.size() > 0 {
                let mut bytes = vec![];
                f.read_to_end(&mut bytes).unwrap();
                bytes[0] ^= 1;
                w.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
                w.write_all(&bytes).unwrap();
                changed += 1;
            } else {
                drop(f);
                w.raw_copy_file(from.by_index_raw(i).unwrap()).unwrap();
            }
        }
        w.finish().unwrap().into_inner()
    };
    assert_eq!(changed, 1);
    let state = |app: &Shared| {
        let rows: String = app.site().read().query_row("SELECT coalesce(group_concat(path || '=' || coalesce(published, ''), '|'), '') FROM site_files", [], |r| r.get(0)).unwrap();
        (cms_harness::upgrade::State::load(&app.data_dir).unwrap().and_then(|s| s.floor), cms_harness::blobs::on_disk(&app.data_dir), rows)
    };
    let starts = |app: &Shared, version: &str| matches!(decide(&app.data_dir, version, &installed(), None, true), Ok(Start::Go));

    let closed = pooled_app();
    let was = state(&closed);
    assert!(!was.1, "binaries go into rows here");
    // Below the first reader: nothing restored, nothing changed, and it starts.
    let e = as_version(below, || cms_harness::backup::restore_live(&closed, std::io::Cursor::new(&from_open))).unwrap_err();
    assert!(e.contains(&format!("要 {first} 或更新的版本")) && e.contains(below) && e.contains("没有恢复"), "{e}");
    assert_eq!(state(&closed), was);
    assert!(starts(&closed, below));
    // The first reader, bytes that do not match their names: refused, the folder as it was.
    let e = as_version(first, || cms_harness::backup::restore_live(&closed, std::io::Cursor::new(&tampered))).unwrap_err();
    assert!(e.contains("对不上"), "{e}");
    assert_eq!(state(&closed), was);
    assert!(starts(&closed, below));
    // The first reader, whole bytes: restored, and no release below it from now on.
    as_version(first, || cms_harness::backup::restore_live(&closed, std::io::Cursor::new(&from_open))).unwrap();
    let now = state(&closed);
    assert_eq!((now.0.as_deref(), now.1), (Some(first), true), "the floor rose");
    let sys = closed.site();
    assert_eq!(cms_harness::site::bytes(&sys.conn(), &sys.site_files(), cms_harness::site::Mode::Live, "a.png").unwrap().unwrap(), png);
    assert!(starts(&closed, first) && !starts(&closed, below));

    let other = pooled_app();
    assert!(as_version(below, || cms_harness::upgrade::raise_floor(&other.data_dir, first)).is_err(), "no floor above the program");
    assert_eq!(state(&other).0, None);
    let from_closed = archive(&pooled_app(), None);
    cms_harness::backup::restore_live(&other, std::io::Cursor::new(&from_closed)).unwrap();
    assert!(!cms_harness::blobs::on_disk(&other.data_dir), "nothing to read by reference: the floor stays");
}

#[test]
fn a_restore_is_bounded_by_the_disks_room_and_by_nothing_else() {
    let app = open_app();
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    let mut out = std::io::Cursor::new(Vec::new());
    cms_harness::backup::export(&app.ledger().conn(), &app.site().conn(), &app.data_dir, &mut out).unwrap();
    // The same backup with more uploads than the disk has room for, as their sizes say: refused before a byte is
    // written, in words that say why, whatever disk this runs on.
    let there = std::env::temp_dir().join(format!("hc-writer-room-{}", rand::random::<u64>()));
    std::fs::create_dir_all(&there).unwrap();
    let room = cms_harness::blobs::room(&there).unwrap();
    let mut from = zip::ZipArchive::new(std::io::Cursor::new(out.into_inner())).unwrap();
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for i in 0..from.len() {
        w.raw_copy_file(from.by_index_raw(i).unwrap()).unwrap();
    }
    let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for i in 0..room / 0xFFFF_0000 + 2 {
        w.start_file(format!("uploads/{i:04x}.png"), stored).unwrap();
        w.write_all(&picture(10, i as u8)).unwrap();
    }
    let big = declaring(w.finish().unwrap().into_inner(), |n| n.starts_with("uploads/").then_some(0xFFFF_0000));
    let e = cms_harness::backup::unpack(std::io::Cursor::new(&big), &there, None).err().unwrap();
    assert!(e.contains("磁盘上还能放"), "{e}");
    let left: Vec<_> = walk(&there);
    assert!(left.is_empty(), "{left:?}");
}

/// Every file under `dir`.
fn walk(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir).into_iter().flatten().flatten().flat_map(|e| if e.path().is_dir() { walk(&e.path()) } else { vec![e.path()] }).collect()
}

/// A binary a wrap held back, kept beside the database, is sent by no door, live or in the preview: not whole, not
/// in parts, not in the review's picture of a change (a held picture, which the review does not ask for), not on the
/// pictures screen nor in the canvas's library (which show pictures through the preview, and list uploads). A
/// take-out hands it back whole in `held-back/`.
/// The list published without it opens nothing; the un-hold published opens it, whole and in parts, and only then.
/// (The preview shows the drafts: once the un-hold is drafted, it shows the file as it will be.)
#[tokio::test]
async fn a_held_back_binary_beside_the_database_is_sent_by_no_door_until_its_un_hold_is_published() {
    use cms_harness::site::{Mode, Stored};
    let app = open_app();
    let (db, logo) = (picture(3000, 7), picture(100, 1));
    // `scan.PNG`: a picture by its bytes and to the review, but of a kind no site serves as written, so held back.
    // `spare.png`: a picture no page uses, which the pictures screen lists as unused.
    let files: [(&str, &[u8]); 5] = [("index.html", b"<h1>Hi</h1><img src=\"/logo.png\">"), ("logo.png", &logo), ("data.db", &db), ("scan.PNG", &logo), ("spare.png", &logo)];
    let out = ok(&app, &builder(), "wrap_project", wrap_args(&zip_of(&files)));
    assert!(matches!(cms_harness::site::stored(&app.site().conn(), Mode::Preview, "data.db").unwrap(), Some(Stored::Blob(_))), "kept beside the database: {out}");
    let s = admin_session(&app, "builder").await;
    // The review shows the picture of a change a page uses, and asks for none of a held one, which would not load.
    let review = get_with(&app, "/admin/publish", Some(&s.0)).await.2;
    assert!(review.contains("picture?path=logo.png") && !review.contains("picture?path=scan.PNG"), "{review}");
    publish_all(&app);
    let base = preview_base(&app, &s.0).await;
    let shut = |app: &Shared, s: &(String, String), base: &str, preview: bool, when: &'static str| {
        let (app, s, base) = (app.clone(), s.clone(), base.to_string());
        async move {
            assert_eq!(ranged(&app, "/data.db", "GET", None, None).await.0, StatusCode::NOT_FOUND, "live, {when}");
            assert_eq!(ranged(&app, "/data.db", "GET", Some("bytes=0-9"), None).await.0, StatusCode::NOT_FOUND, "live in parts, {when}");
            assert_eq!(ranged(&app, "/data.db", "HEAD", None, None).await.0, StatusCode::NOT_FOUND, "live HEAD, {when}");
            if preview {
                for f in ["data.db", "scan.PNG"] {
                    assert_eq!(get_with(&app, &format!("{base}/{f}"), Some(&s.0)).await.0, StatusCode::NOT_FOUND, "{f} in the preview, {when}");
                }
            }
            assert_eq!(ranged(&app, "/scan.PNG", "GET", None, None).await.0, StatusCode::NOT_FOUND, "a held picture live, {when}");
            for live in ["1", ""] {
                let (code, _, _) = get_with(&app, &format!("/admin/publish/picture?path=scan.PNG&live={live}"), Some(&s.0)).await;
                assert_eq!(code, StatusCode::NOT_FOUND, "the review's picture of a held picture (live={live}), {when}");
            }
            for screen in ["/admin/pictures", "/admin/canvas/library"] {
                let (code, _, page) = get_with(&app, screen, Some(&s.0)).await;
                assert!(code == StatusCode::OK && !page.contains("data.db"), "{screen} {when}: {code} {page}");
            }
            let (code, _, unused) = get_with(&app, "/admin/pictures?group=unused", Some(&s.0)).await;
            assert!(code == StatusCode::OK && unused.contains("spare.png") && !unused.contains("scan.PNG"), "the unused pictures, {when}: {code} {unused}");
        }
    };
    assert_eq!(get_with(&app, &format!("{base}/logo.png"), Some(&s.0)).await.0, StatusCode::OK, "the preview sends what a page uses");
    assert_eq!(ranged(&app, "/logo.png", "GET", None, None).await.2, logo);
    shut(&app, &s, &base, true, "once the wrap is live").await;

    let dir = temp_dir().join("taken-out");
    cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();
    let (beside, inside) = (std::fs::read(dir.join("held-back").join("data.db")).ok(), dir.join("site").join("data.db").exists());
    let _ = std::fs::remove_dir_all(&dir);
    assert!(beside.as_deref() == Some(db.as_slice()) && !inside, "whole in held-back/, not in site/");

    ok(&app, &builder(), "set_site_settings", json!({ "held_back": ["scan.PNG"], "note": "页面要用" }));
    shut(&app, &s, &base, false, "while the un-hold is a draft").await;
    ok(&app, &builder(), "publish", json!({ "targets": ["setting:held_back"], "note": "名单" }));
    shut(&app, &s, &base, false, "with the list alone published").await;
    ok(&app, &builder(), "publish", json!({ "targets": ["setting:un_held"], "note": "放开" }));
    assert_eq!(ranged(&app, "/data.db", "GET", None, None).await.2, db, "the un-hold is live");
    let (code, _, part) = ranged(&app, "/data.db", "GET", Some("bytes=0-9"), None).await;
    assert_eq!((code, part.as_slice()), (StatusCode::PARTIAL_CONTENT, &db[..10]));
    assert_eq!(get_with(&app, &format!("{base}/data.db"), Some(&s.0)).await.0, StatusCode::OK, "and the preview sends it");
}

/// A take-out copies a held-back file kept beside the database to `held-back/` as it copies the rest, a piece at a
/// time: the program's peak memory, read from the process itself when it ends (not timed), stays far below the
/// file's size; the copy is whole, and nothing of it is in `site/`, nor in what the program exports.
#[test]
fn the_program_takes_out_a_big_held_back_file_without_holding_it_in_memory() {
    let data = std::env::temp_dir().join(format!("hc-take-out-held-{:016x}", rand::random::<u64>()));
    let program = env!("CARGO_BIN_EXE_cms-harness");
    let made = std::process::Command::new(program).args(["admin", "a@localhost"]).env("HC_DATA", &data).output().unwrap();
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    let mut dump = vec![7u8; 128 << 20];
    dump[..8].copy_from_slice(&rand::random::<u64>().to_le_bytes());
    let hash = BlobHash::of(&dump);
    let at = cms_harness::site::blob_path(&cms_harness::site::files_dir(&data, "site"), &hash);
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::write(&at, &dump).unwrap();
    let db = cms_harness::db::Connection::open(data.join("systems/site/data.db")).unwrap();
    db.execute("INSERT INTO site_files(path, published) VALUES ('data.db', ?1)", [json!({ "blob": hash, "size": dump.len() }).to_string()]).unwrap();
    db.execute("INSERT OR REPLACE INTO options(key, published) VALUES (?1, ?2)", [cms_harness::site::HOLDS, &json!({ "data.db": { "id": 1 } }).to_string()]).unwrap();
    drop(db);
    let out = data.join("out");
    let child = std::process::Command::new(program).args(["take-out", "site"]).arg(&out).env("HC_DATA", &data).stdout(std::process::Stdio::null()).spawn().unwrap();
    let (status, peak) = ended_with_peak(child);
    println!("take-out of a {} MB held-back file: peak memory {} MB", dump.len() >> 20, peak >> 20);
    let (copy, inside) = (std::fs::read(out.join("held-back/data.db")).ok(), out.join("site/data.db").exists());
    // An export, which copies what visitors get a piece at a time too, has nothing of it.
    let exported = data.join("exported");
    let export = std::process::Command::new(program).arg("export").arg(&exported).env("HC_DATA", &data).output().unwrap();
    let all = walk(&exported);
    let leaked: Vec<PathBuf> = all.iter().filter(|p| p.ends_with("data.db")).cloned().collect();
    let _ = std::fs::remove_dir_all(&data);
    assert!(libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0, "{status}");
    assert!(copy.as_deref() == Some(dump.as_slice()) && !inside, "whole in held-back/, not in site/");
    assert!(export.status.success() && !all.is_empty() && leaked.is_empty(), "the export wrote the site and none of it: {leaked:?} {}", String::from_utf8_lossy(&export.stderr));
    assert!(peak < 80 << 20, "peak memory {} MB for a {} MB file", peak >> 20, dump.len() >> 20);
}
