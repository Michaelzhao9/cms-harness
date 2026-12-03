//! Uploaded files: format by magic bytes only, stored by content hash under `data_dir/uploads/`.
//!
//! A picture is not always kept as it came. A phone's photo is stored upright, without its EXIF (where and when it
//! was taken), no larger than a screen shows, and compressed; a photo saved as a PNG becomes a JPEG. Small
//! pictures, pictures you can see through, GIFs and PDFs are kept byte for byte.
//!
//! A file a member uploads is theirs: kept apart under `uploads/m/`, at `/uploads/m/<name>`, and opened only for
//! them, an admin, a key, and whoever may read a live record that holds it (`file_uses`). Its name comes from the
//! member and the bytes, so the same file from two members is two files, and no one learns from a name that
//! someone else has one.

use crate::db::OptionalExtension;
use crate::System;
use image::{DynamicImage, ImageDecoder, ImageEncoder};
use sha2::{Digest, Sha256};
use std::io::Cursor;
use std::path::Path;

/// The long edge a stored picture may have: more than the widest size a page asks for, so nothing shown is enlarged.
pub const MAX_EDGE: u32 = 2560;
/// The long edge of the copy a model is shown: more pixels than it looks at only cost time and money.
pub const MODEL_EDGE: u32 = 1568;
/// JPEG quality of what is stored.
const QUALITY: u8 = 85;
/// A PNG smaller than this is a logo, an icon, a small graphic: never re-made.
const PNG_PHOTO_BYTES: usize = 100 * 1024;

pub const MAX_BYTES: usize = 20 * 1024 * 1024;
pub const MAX_BYTES_INLINE: usize = 5 * 1024 * 1024;
pub const MAX_PIXELS: u64 = 40_000_000;
/// Request body limit for routes that carry one upload: the file plus room for the multipart framing and form fields.
pub const UPLOAD_BODY_LIMIT: usize = MAX_BYTES + 1024 * 1024;

const ACCEPTED: &str = "JPEG、PNG、GIF、WebP、PDF";

/// (extension, content type) from the file header.
fn sniff(b: &[u8]) -> Option<(&'static str, &'static str)> {
    if b.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(("jpg", "image/jpeg"))
    } else if b.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some(("png", "image/png"))
    } else if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        Some(("gif", "image/gif"))
    } else if b.len() >= 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        Some(("webp", "image/webp"))
    } else if b.starts_with(b"%PDF-") {
        Some(("pdf", "application/pdf"))
    } else {
        None
    }
}

fn content_type(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "jpg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        // What a function kept as it came (`store_file`): sound and video play, the rest is only ever a download.
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "m4a" => "audio/mp4",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        e if DOWNLOADS.contains(&e) => DOWNLOAD,
        _ => return None,
    })
}

/// What a file that is only ever a download is sent as: a browser saves it, and never shows or runs it.
pub const DOWNLOAD: &str = "application/octet-stream";
/// The extensions a file kept as it came may keep, sent as a download; any other is kept as `.bin`.
const DOWNLOADS: [&str; 22] = ["txt", "csv", "json", "xml", "md", "zip", "gz", "tar", "7z", "rar", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "odt", "ods", "odp", "rtf", "svg", "bin"];

/// Keeps a file a visitor sent to one of the system's functions (`files.save`), whatever it is. A picture or a PDF
/// is kept as every upload is (`store_upload`: checked, a photo turned upright and made smaller). Anything else
/// is kept as it came, byte for byte, under a name made of its content, with its own extension when that is one of
/// `DOWNLOADS` or of the sound and video kinds, `.bin` otherwise. It is nothing the server reads or runs, and
/// what is not a picture, sound or video goes out as a download only (`DOWNLOAD`), so it cannot act as a page of
/// the site. Returns its address, as `store_upload` does.
pub fn store_file(sys: &System, filename: &str, bytes: &[u8]) -> Result<String, String> {
    if sniff(bytes).is_some() {
        return store_upload(sys, filename, bytes);
    }
    if bytes.is_empty() {
        return Err(format!("“{filename}”是空文件：请上传有内容的文件。"));
    }
    let ext = filename.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).filter(|e| !["jpg", "png", "gif", "webp", "pdf"].contains(&e.as_str()) && content_type(e).is_some());
    let name = format!("{}.{}", &hex::encode(Sha256::digest(bytes))[..32], ext.as_deref().unwrap_or("bin"));
    put(&sys.uploads(), &name, filename, bytes)?;
    Ok(format!("{}{name}", sys.upload_url()))
}

pub fn check_pixels(width: u32, height: u32) -> Result<(), String> {
    let pixels = width as u64 * height as u64;
    if pixels > MAX_PIXELS {
        return Err(format!("图片太大：{width}×{height} 共 {pixels} 像素，最多 {MAX_PIXELS} 像素，请先缩小再上传。"));
    }
    Ok(())
}

struct Decoded {
    /// The picture, upright.
    img: DynamicImage,
    /// Its colour profile, carried over so colours do not shift.
    icc: Option<Vec<u8>>,
    /// It was sideways, or it carried EXIF: it cannot be kept as it came.
    changed: bool,
    _turn: Decoding,
}

/// A turn at decoding a picture, held until the picture is let go. A decoded photo is tens to hundreds of MB
/// whatever its file weighs, so uploads and thumbnails asked for at once wait in a line instead of all being
/// opened together.
struct Decoding;
const DECODING_MAX: usize = 2;
static DECODING: (std::sync::Mutex<usize>, std::sync::Condvar) = (std::sync::Mutex::new(0), std::sync::Condvar::new());

impl Decoding {
    fn turn() -> Decoding {
        let mut busy = DECODING.0.lock().unwrap_or_else(|e| e.into_inner());
        while *busy >= DECODING_MAX {
            busy = DECODING.1.wait(busy).unwrap_or_else(|e| e.into_inner());
        }
        *busy += 1;
        Decoding
    }
}

impl Drop for Decoding {
    fn drop(&mut self) {
        *DECODING.0.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
        DECODING.1.notify_one();
    }
}

fn decode(bytes: &[u8]) -> Option<Decoded> {
    let turn = Decoding::turn();
    let mut decoder = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?.into_decoder().ok()?;
    // Asked before any of it is opened up: a picture of a few megabytes can be billions of pixels, and whoever
    // calls this first (a chat attachment, before `store_upload` refuses it) would hold them all in memory.
    let (width, height) = decoder.dimensions();
    check_pixels(width, height).ok()?;
    let orientation = decoder.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
    let exif = decoder.exif_metadata().ok().flatten().is_some();
    let icc = decoder.icc_profile().ok().flatten();
    let mut img = DynamicImage::from_decoder(decoder).ok()?;
    img.apply_orientation(orientation);
    Some(Decoded { img, icc, changed: exif || orientation != image::metadata::Orientation::NoTransforms, _turn: turn })
}

/// The picture with its long edge no longer than `edge`, and whether that made it smaller.
fn fit(img: DynamicImage, edge: u32) -> (DynamicImage, bool) {
    if img.width().max(img.height()) <= edge {
        return (img, false);
    }
    (img.resize(edge, edge, image::imageops::FilterType::CatmullRom), true)
}

fn see_through(img: &DynamicImage) -> bool {
    img.color().has_alpha() && img.to_rgba8().pixels().any(|p| p[3] < 255)
}

fn encode(img: &DynamicImage, jpeg: bool, quality: u8, icc: Option<Vec<u8>>) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    if jpeg {
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality);
        if let Some(profile) = icc {
            let _ = enc.set_icc_profile(profile);
        }
        DynamicImage::ImageRgb8(img.to_rgb8()).write_with_encoder(enc).ok()?;
    } else {
        let mut enc = image::codecs::png::PngEncoder::new(&mut out);
        if let Some(profile) = icc {
            let _ = enc.set_icc_profile(profile);
        }
        img.write_with_encoder(enc).ok()?;
    }
    Some(out)
}

/// What is kept of an uploaded picture when that is not the upload itself: (bytes, extension).
// ponytail: a JPEG that only carries EXIF is compressed again to drop it; cut the EXIF segment out of the file
// instead if that second compression ever shows.
fn kept(bytes: &[u8], ext: &'static str) -> Option<(Vec<u8>, &'static str)> {
    if !matches!(ext, "jpg" | "png" | "webp") {
        return None;
    }
    let d = decode(bytes)?;
    let (img, shrunk) = fit(d.img, MAX_EDGE);
    let must = shrunk || d.changed;
    let clear = see_through(&img);
    let png = |img: &DynamicImage, icc| must.then(|| encode(img, false, QUALITY, icc)).flatten().map(|b| (b, "png"));
    match ext {
        // A photo saved as a PNG: a JPEG when that is well under half the size. A graphic does not shrink like that.
        "png" if !clear && bytes.len() > PNG_PHOTO_BYTES => {
            let jpeg = encode(&img, true, QUALITY, d.icc.clone())?;
            if jpeg.len() * 5 < bytes.len() * 2 { Some((jpeg, "jpg")) } else { png(&img, d.icc) }
        }
        "png" => png(&img, d.icc),
        // The encoder here only writes lossless WebP, which is no smaller: a WebP is re-made only when it must be.
        "webp" if !must => None,
        "webp" if clear => encode(&img, false, QUALITY, d.icc).map(|b| (b, "png")),
        _ => {
            let jpeg = encode(&img, true, QUALITY, d.icc)?;
            // Compressed again only when that saves a fifth: a photo is not worn down upload after upload.
            (must || jpeg.len() * 5 < bytes.len() * 4).then_some((jpeg, "jpg"))
        }
    }
}

/// The picture as a model should get it: (content type, bytes). Upright, its long edge at most `MODEL_EDGE`, without
/// EXIF. `None`: not a picture.
pub fn for_model(bytes: &[u8]) -> Option<(&'static str, Vec<u8>)> {
    let (ext, kind) = sniff(bytes).filter(|(ext, _)| *ext != "pdf")?;
    let as_it_is = || Some((kind, bytes.to_vec()));
    if ext == "gif" {
        return as_it_is();
    }
    let Some(d) = decode(bytes) else { return as_it_is() };
    let (img, shrunk) = fit(d.img, MODEL_EDGE);
    if !shrunk && !d.changed {
        return as_it_is();
    }
    let clear = see_through(&img);
    encode(&img, !clear, 80, None).map(|b| (if clear { "image/png" } else { "image/jpeg" }, b))
}

/// Validates and stores the bytes in `sys`'s uploads; returns `/uploads/<name>` (another system than `site`:
/// `/uploads/~<system>/<name>`, `System::upload_url`). The claimed filename is only used in messages.
pub fn store_upload(sys: &System, filename: &str, bytes: &[u8]) -> Result<String, String> {
    let (bytes, ext) = checked(filename, bytes)?;
    let name = format!("{}.{ext}", &hex::encode(Sha256::digest(&bytes))[..32]);
    put(&sys.uploads(), &name, filename, &bytes)?;
    Ok(format!("{}{name}", sys.upload_url()))
}

/// What is kept of an upload, once it is known to be one of the accepted formats within the limits: (bytes, extension).
fn checked(filename: &str, bytes: &[u8]) -> Result<(Vec<u8>, &'static str), String> {
    if bytes.is_empty() {
        return Err(format!("“{filename}”是空文件：请上传有内容的文件。"));
    }
    if bytes.len() > MAX_BYTES {
        return Err(format!("“{filename}”太大：最大 {} MB。", MAX_BYTES >> 20));
    }
    let (ext, _) = sniff(bytes).ok_or_else(|| format!("“{filename}”的文件格式不支持：只接受 {ACCEPTED}（按文件内容判断，不看扩展名）。"))?;
    if ext != "pdf" {
        let (w, h) = image::ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()
            .map_err(|e| format!("无法读取图片“{filename}”：{e}。"))?
            .into_dimensions()
            .map_err(|e| format!("无法读取图片“{filename}”的尺寸，文件可能已损坏：{e}。"))?;
        check_pixels(w, h).map_err(|e| format!("“{filename}”：{e}"))?;
    }
    Ok(kept(bytes, ext).unwrap_or_else(|| (bytes.to_vec(), ext)))
}

/// Writes `bytes` as `dir/name`, unless a file of that name (named by its content) is there already.
fn put(dir: &Path, name: &str, filename: &str, bytes: &[u8]) -> Result<(), String> {
    let io = |e: std::io::Error| format!("保存文件“{filename}”失败：{e}。");
    crate::store::private_dir(dir).map_err(io)?;
    let dest = dir.join(name);
    if !dest.exists() {
        // Write under a temporary name, then rename, so a half-written file is never served.
        // A random suffix keeps two simultaneous uploads of the same file from sharing a temporary file.
        let tmp = dir.join(format!(".{name}.{}.{:016x}.tmp", std::process::id(), rand::random::<u64>()));
        std::fs::write(&tmp, bytes).map_err(io)?;
        std::fs::rename(&tmp, &dest).map_err(io)?;
    }
    Ok(())
}

/// Where members' files are, inside the uploads folder, and the address they are opened at.
pub const MEMBER_DIR: &str = "m";
pub const MEMBER_PREFIX: &str = "/uploads/m/";
/// What one member may keep, and upload in a day.
const MEMBER_BYTES: i64 = 200 * 1024 * 1024;
const MEMBER_PER_DAY: i64 = 100;
/// A member's file that no live record holds after this long is removed.
const UNUSED_FOR: &str = "-1 day";
/// The start of the message a member over their quota gets: the site answers 429 to it.
pub const QUOTA: &str = "上传太多了";

/// Stores a file member `member` uploads; returns `/uploads/m/<name>`. The writer is taken only to write it down:
/// working on a large picture takes a while, and every other write would wait.
// ponytail: two uploads at the same moment are both measured against the quota before either is counted; count
// inside the insert if a member ever gets past it that way by much.
/// What every member's files may take together.
const ALL_MEMBERS_BYTES: i64 = 20 << 30;

pub fn store_member_upload(sys: &System, member: i64, filename: &str, bytes: &[u8]) -> Result<String, String> {
    let db = |e: crate::db::Error| format!("读取数据库失败：{e}");
    let (today, total, everyone): (i64, i64, i64) = sys
        .read()
        .query_row(
            "SELECT count(CASE WHEN created_at > datetime('now', '-1 day') THEN 1 END), coalesce(sum(bytes), 0), (SELECT coalesce(sum(bytes), 0) FROM member_files)
             FROM member_files WHERE member_id = ?1",
            [member],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .map_err(db)?;
    // Each member has a quota, and accounts are free to make: without a ceiling for all of them together, enough
    // accounts fill the disk, and a full disk stops every write.
    if everyone + bytes.len() as i64 > ALL_MEMBERS_BYTES {
        return Err(format!("{QUOTA}：这个网站给会员文件留的空间已经用完了，请联系网站的管理员。"));
    }
    if today >= MEMBER_PER_DAY {
        return Err(format!("{QUOTA}：一天最多上传 {MEMBER_PER_DAY} 个文件，请明天再传。"));
    }
    let (bytes, ext) = checked(filename, bytes)?;
    if total + bytes.len() as i64 > MEMBER_BYTES {
        return Err(format!("{QUOTA}：每个会员的文件一共最多 {} MB，删掉不用的记录里的文件后再传。", MEMBER_BYTES >> 20));
    }
    let mut hash = Sha256::new();
    hash.update(format!("member:{member}:"));
    hash.update(&bytes);
    let name = format!("{}.{ext}", &hex::encode(hash.finalize())[..32]);
    put(&sys.uploads().join(MEMBER_DIR), &name, filename, &bytes)?;
    // The same file again is the one already there, counted once.
    sys.conn()
        .execute("INSERT INTO member_files(name, member_id, bytes) VALUES (?1, ?2, ?3) ON CONFLICT(name) DO NOTHING", crate::db::params![name, member, bytes.len() as i64])
        .map_err(db)?;
    Ok(format!("{}{MEMBER_DIR}/{name}", sys.upload_url()))
}

/// The names of members' files a text mentions (`/uploads/m/<name>`, or another system's `/uploads/~<system>/m/<name>`),
/// wherever in it: a media field, or a picture in rich text.
pub fn member_files_in(text: &str) -> Vec<&str> {
    let mut out: Vec<&str> = text
        .match_indices("/uploads/")
        .filter_map(|(at, found)| {
            let mut rest = &text[at + found.len()..];
            if let Some(after) = rest.strip_prefix('~') {
                let name = after.find(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')).unwrap_or(after.len());
                rest = after[name..].strip_prefix('/')?;
            }
            let rest = rest.strip_prefix("m/")?;
            let end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '.')).unwrap_or(rest.len());
            known(&rest[..end]).map(|_| &rest[..end])
        })
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// Writes down which members' files the live record `id` holds now (`doc`, its live content as stored; `None`
/// when it is not live any more). Whoever may read the record may open them.
pub fn note_uses(conn: &crate::db::Connection, id: i64, doc: Option<&str>) -> Result<(), String> {
    let db = |e: crate::db::Error| format!("读取数据库失败：{e}");
    conn.prepare("DELETE FROM file_uses WHERE record = ?1").and_then(|mut s| s.execute([id])).map_err(db)?;
    for name in doc.map(member_files_in).unwrap_or_default() {
        conn.prepare("INSERT INTO file_uses(name, record) VALUES (?1, ?2) ON CONFLICT DO NOTHING").and_then(|mut s| s.execute(crate::db::params![name, id])).map_err(db)?;
    }
    Ok(())
}

/// `note_uses` for records just made (`ids`, with their live content as stored, `docs`): they held nothing before,
/// and what they hold now is written a thousand at a statement.
pub fn note_new_uses(conn: &crate::db::Connection, ids: &[i64], docs: &[String]) -> Result<(), String> {
    use crate::db::Value;
    let uses: Vec<[Value; 2]> = ids.iter().zip(docs).flat_map(|(id, doc)| member_files_in(doc).into_iter().map(|name| [Value::Text(name.into()), Value::Integer(*id)])).collect();
    for some in uses.chunks(1000) {
        let rows = (0..some.len()).map(|i| format!("(?{}, ?{})", 2 * i + 1, 2 * i + 2)).collect::<Vec<_>>().join(", ");
        conn.execute(&format!("INSERT INTO file_uses(name, record) VALUES {rows} ON CONFLICT DO NOTHING"), some.concat()).map_err(|e| format!("读取数据库失败：{e}"))?;
    }
    Ok(())
}

/// Removes members' files that no live record has held for a day. Returns how many went.
// ponytail: a file only a draft holds (an admin who put a member's file in a draft) counts as unused; count drafts
// in `note_uses` too if that ever matters.
pub fn sweep(sys: &System) -> Result<usize, String> {
    let db = |e: crate::db::Error| format!("读取数据库失败：{e}");
    let conn = sys.conn();
    let names: Vec<String> = conn
        .prepare(&format!(
            "SELECT name FROM member_files f WHERE created_at < datetime('now', '{UNUSED_FOR}')
             AND NOT EXISTS (SELECT 1 FROM file_uses u JOIN records r ON r.id = u.record WHERE u.name = f.name AND r.published IS NOT NULL)"
        ))
        .map_err(db)?
        .query_map([], |r| r.get(0))
        .map_err(db)?
        .collect::<Result<_, _>>()
        .map_err(db)?;
    let dir = sys.uploads().join(MEMBER_DIR);
    for name in &names {
        let _ = std::fs::remove_file(dir.join(name));
        conn.execute("DELETE FROM member_files WHERE name = ?1", [name]).map_err(db)?;
        conn.execute("DELETE FROM file_uses WHERE name = ?1", [name]).map_err(db)?;
    }
    Ok(names.len())
}

/// A member's file: (its owner, bytes, content type), when there is one by that name.
pub fn read_member_file(sys: &System, conn: &crate::db::Connection, name: &str) -> Option<(i64, Vec<u8>, &'static str)> {
    let ct = known(name)?;
    let owner: i64 = conn.query_row("SELECT member_id FROM member_files WHERE name = ?1", [name], |r| r.get(0)).ok()?;
    Some((owner, std::fs::read(sys.uploads().join(MEMBER_DIR).join(name)).ok()?, ct))
}

/// The content type of a stored file's name; only `<32 lowercase hex>.<ext>` is one.
fn known(name: &str) -> Option<&'static str> {
    let (stem, ext) = name.split_once('.')?;
    let ct = content_type(ext)?;
    (stem.len() == 32 && stem.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))).then_some(ct)
}

/// `name` is the part after `/uploads/`; only `<32 lowercase hex>.<ext>` is accepted.
pub fn read(sys: &System, name: &str) -> Option<(Vec<u8>, &'static str)> {
    let ct = known(name)?;
    Some((std::fs::read(sys.uploads().join(name)).ok()?, ct))
}

/// What `data` puts into the media fields of `def` must be there: a path under `sys`'s uploads (`/uploads/`, or
/// `/uploads/~<system>/` for another system than `site`) names a stored file, and one that is not in the folder was
/// never uploaded. An address on another site is not looked for.
/// Asked where a value comes in, not of what is already stored: a record keeps a file that has since gone.
pub fn check_fields(sys: &System, def: &crate::schema::CollectionDef, data: &serde_json::Value) -> Result<(), String> {
    let (uploads, url) = (sys.uploads(), sys.upload_url());
    for f in def.fields.iter().filter(|f| f.kind == crate::schema::FieldType::Media) {
        let given = &data[&f.name];
        let all = given.as_array().map_or(std::slice::from_ref(given), Vec::as_slice);
        for path in all.iter().filter_map(|v| v.as_str()) {
            // A width asked for after the name (`?w=640`) is still that file.
            let Some(name) = path.strip_prefix(url.as_str()).map(|rest| rest.split(['?', '#']).next().unwrap_or_default()) else { continue };
            let (dir, name) = match name.strip_prefix("m/") {
                Some(own) => (uploads.join(MEMBER_DIR), own),
                None => (uploads.to_path_buf(), name),
            };
            if known(name).is_none() || !dir.join(name).is_file() {
                return Err(format!("字段“{}”里的 {path} 不存在：没有上传过这个文件，请先上传，再填上传后得到的路径。", f.name));
            }
        }
    }
    Ok(())
}

/// `check_fields` for what a visitor or a member sends to the live collection `collection`. Only of a collection
/// the site may write to at all: of any other, the answer would tell a stranger which of its fields hold files.
/// (One that is not live, or takes no writes, is the write's own to refuse.)
// ponytail: asked before `access` decides who may write, because the uploads folder is not known there. Whose
// file it is, is asked there (`own_files`), of the text as it will be stored.
/// A media field takes only a file uploaded here: a picture kept on another site would tell whoever keeps it who
/// opens the page, and could be changed after an admin read it.
pub fn check_sent(sys: &System, conn: &crate::db::Connection, collection: &str, data: &serde_json::Value) -> Result<(), String> {
    match crate::changes::live_def(conn, collection) {
        Ok(def) if def.access.create != crate::schema::Create::None || def.access.create_rule.is_some() || def.access.update.is_some() => {
            for f in def.fields.iter().filter(|f| f.kind == crate::schema::FieldType::Media) {
                let given = &data[&f.name];
                let all = given.as_array().map_or(std::slice::from_ref(given), Vec::as_slice);
                if all.iter().filter_map(|v| v.as_str()).any(|p| !p.is_empty() && !p.starts_with("/uploads/")) {
                    return Err(format!("字段“{}”只能填上传后得到的路径（/uploads/ 开头）：请先上传文件。", f.name));
                }
            }
            check_fields(sys, &def, data)
        }
        _ => Ok(()),
    }
}

/// A member's file in what a visitor or a member writes must be one of their own (`member`; a visitor has none),
/// in any field: whoever may read the record may open what it holds. Asked of `doc`, the record as it will be
/// stored, the text `note_uses` reads, so a path spelled another way (`&#47;` for a slash in rich text) is the
/// path it becomes. A file the record held before (`old`) may stay, whoever changes the record now.
pub fn own_files(conn: &crate::db::Connection, doc: &str, old: Option<&str>, member: Option<i64>) -> Result<(), String> {
    let held = old.map(member_files_in).unwrap_or_default();
    for name in member_files_in(doc).into_iter().filter(|n| !held.contains(n)) {
        let owner: Option<i64> = conn.query_row("SELECT member_id FROM member_files WHERE name = ?1", [name], |r| r.get(0)).optional().map_err(|e| format!("读取数据库失败：{e}"))?;
        if owner.is_none() || owner != member {
            return Err(format!("{MEMBER_PREFIX}{name} 不存在：没有上传过这个文件，请先上传，再填上传后得到的路径。"));
        }
    }
    Ok(())
}

/// A stored picture's (width, height, bytes), read from the file's header.
pub fn info(sys: &System, name: &str) -> Option<(u32, u32, u64)> {
    size_in(&sys.uploads(), name)
}

/// What an upload answers with: where the file is and, for a picture, what was kept of it (which for a photo is not
/// what was sent: upright, within the size limit, compressed).
pub fn stored(sys: &System, path: String) -> serde_json::Value {
    let url = sys.upload_url();
    let name = path.strip_prefix(url.as_str()).unwrap_or(&path);
    let found = match name.strip_prefix("m/") {
        Some(own) => size_in(&sys.uploads().join(MEMBER_DIR), own),
        None => info(sys, name),
    };
    match found {
        Some((width, height, bytes)) => serde_json::json!({ "path": path, "width": width, "height": height, "bytes": bytes }),
        None => serde_json::json!({ "path": path }),
    }
}

/// `info`, for a caller that has the uploads folder and not the app.
pub fn size_in(uploads: &Path, name: &str) -> Option<(u32, u32, u64)> {
    known(name).filter(|ct| ct.starts_with("image/"))?;
    let path = uploads.join(name);
    let (w, h) = image::ImageReader::open(&path).ok()?.with_guessed_format().ok()?.into_dimensions().ok()?;
    Some((w, h, std::fs::metadata(&path).ok()?.len()))
}

/// Stored uploads as `(name, is image)`, newest first. A missing folder is an empty list.
pub fn list(sys: &System) -> Vec<(String, bool)> {
    let Ok(dir) = std::fs::read_dir(sys.uploads()) else { return vec![] };
    let mut files: Vec<(std::time::SystemTime, String)> = dir
        .filter_map(|e| e.ok())
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.file_name().into_string().ok()?)))
        // Only names `read` would serve: this skips temporary files.
        .filter(|(_, n)| n.split_once('.').is_some_and(|(stem, ext)| stem.len() == 32 && content_type(ext).is_some()))
        .collect();
    files.sort_by(|a, b| b.cmp(a));
    files.into_iter().map(|(_, n)| { let image = !n.ends_with(".pdf"); (n, image) }).collect()
}

/// Widths an image can be resized to (`/uploads/<name>?w=640`, or `{{ src|thumb(640) }}` in a template).
pub const WIDTHS: [u32; 5] = [384, 640, 828, 1200, 1920];

/// The allowed width that serves `w`: the smallest one at least as wide, else the largest.
pub fn snap_width(w: u32) -> u32 {
    WIDTHS.iter().copied().find(|&x| x >= w).unwrap_or(WIDTHS[WIDTHS.len() - 1])
}

/// An uploaded image no wider than `width`, made once and kept under `data_dir/thumbs/`. PNG stays PNG (logos and
/// cut-outs keep their edges and transparency); JPEG and WebP become JPEG. An image already narrow enough, a GIF
/// (it may move) or a PDF comes back as it is.
pub fn thumb(sys: &System, name: &str, width: u32) -> Option<(Vec<u8>, &'static str)> {
    let (bytes, ct) = read(sys, name)?;
    if !WIDTHS.contains(&width) || !matches!(ct, "image/jpeg" | "image/png" | "image/webp") {
        return Some((bytes, ct));
    }
    let png = ct == "image/png";
    let (out_ct, out_ext) = if png { ("image/png", "png") } else { ("image/jpeg", "jpg") };
    // The name is the file's hash, so a thumbnail never goes stale.
    let dir = sys.thumbs();
    let cached = dir.join(format!("{}-{width}.{out_ext}", name.split('.').next()?));
    if let Ok(b) = std::fs::read(&cached) {
        return Some((b, out_ct));
    }
    let made = (|| -> Result<Option<Vec<u8>>, image::ImageError> {
        use image::{DynamicImage, ImageDecoder, ImageReader};
        // Asked for by many at once, it is made once: the rest find it when their turn comes.
        let _turn = Decoding::turn();
        if let Ok(b) = std::fs::read(&cached) {
            return Ok(Some(b));
        }
        let mut decoder = ImageReader::new(Cursor::new(&bytes)).with_guessed_format()?.into_decoder()?;
        // Phone and camera files are often stored sideways.
        let orientation = decoder.orientation()?;
        // Known from the file's head: an image already narrow enough is not decoded just to find that out.
        if decoder.dimensions().0 <= width && orientation == image::metadata::Orientation::NoTransforms {
            return Ok(None); // never enlarged
        }
        let mut img = DynamicImage::from_decoder(decoder)?;
        img.apply_orientation(orientation);
        if img.width() > width {
            let height = (u64::from(img.height()) * u64::from(width) / u64::from(img.width())).max(1) as u32;
            img = img.resize_exact(width, height, image::imageops::FilterType::CatmullRom);
        }
        let mut out = Vec::new();
        if png {
            img.write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)?;
        } else {
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 82).encode_image(&img.to_rgb8())?;
        }
        Ok(Some(out))
    })();
    match made {
        Ok(Some(out)) => {
            // Written under a temporary name, then renamed: a half-written thumbnail is never served.
            let tmp = dir.join(format!(".{}.{:016x}.tmp", name, rand::random::<u64>()));
            if crate::store::private_dir(&dir).and_then(|_| std::fs::write(&tmp, &out)).and_then(|_| std::fs::rename(&tmp, &cached)).is_err() {
                let _ = std::fs::remove_file(&tmp);
            }
            Some((out, out_ct))
        }
        // Too small to shrink, or not decodable: the original.
        _ => Some((bytes, ct)),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

    #[test]
    fn only_a_few_pictures_are_open_at_once() {
        static NOW: AtomicUsize = AtomicUsize::new(0);
        static MOST: AtomicUsize = AtomicUsize::new(0);
        let all: Vec<_> = (0..12)
            .map(|_| {
                std::thread::spawn(|| {
                    let _turn = super::Decoding::turn();
                    MOST.fetch_max(NOW.fetch_add(1, SeqCst) + 1, SeqCst);
                    std::thread::sleep(std::time::Duration::from_millis(5));
                    NOW.fetch_sub(1, SeqCst);
                })
            })
            .collect();
        all.into_iter().for_each(|t| t.join().unwrap());
        assert_eq!(MOST.load(SeqCst), super::DECODING_MAX);
    }
}
