//! Media and site files: read, written, edited, uploaded as a bundle, a whole project wrapped.

use super::*;

// ---- media ----

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct UploadMedia {
    /// Only used in error messages; the stored name and type come from the content.
    pub(super) filename: String,
    pub(super) data_base64: String,
}

pub(super) fn upload_media(sys: &crate::System, a: UploadMedia) -> Result<Value, String> {
    use base64::Engine;
    // Reject before decoding: base64 is 4/3 the size of the bytes.
    // Some clients wrap base64 at 76 characters; line breaks and spaces are not part of the data.
    let data: String = a.data_base64.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    if data.len() > crate::media::MAX_BYTES_INLINE / 3 * 4 + 8 {
        return Err(format!("“{}”太大：通过工具上传最大 {} MB，更大的文件请用 POST /api/v1/media。", a.filename, crate::media::MAX_BYTES_INLINE >> 20));
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(&data)
        .map_err(|e| format!("“{}”的 data_base64 不是有效的 base64：{e}。", a.filename))?;
    if bytes.len() > crate::media::MAX_BYTES_INLINE {
        return Err(format!("“{}”太大：通过工具上传最大 {} MB，更大的文件请用 POST /api/v1/media。", a.filename, crate::media::MAX_BYTES_INLINE >> 20));
    }
    Ok(crate::media::stored(sys, crate::media::store_upload(sys, &a.filename, &bytes)?))
}

// ---- site files ----

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct PathArgs {
    pub(super) path: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct SetTranslation {
    pub(super) id: i64,
    /// A language of the site other than the default, like "en".
    pub(super) lang: String,
    /// The translated text fields, like {"title": "...", "body": "<p>...</p>"}; an empty string removes one.
    #[serde(default)]
    pub(super) data: Value,
    /// This language's address segment; made from the translated title when left out the first time.
    pub(super) slug: Option<String>,
    /// true: the record does not appear in this language at all.
    pub(super) hide: Option<bool>,
    pub(super) note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct TranslationStatus {
    /// One collection; all when left out.
    pub(super) collection: Option<String>,
    /// One language; all of the site's other languages when left out.
    pub(super) lang: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct SchedulePublish {
    /// When, like "2026-12-01 09:00".
    pub(super) at: String,
    /// How many minutes the zone of `at` is ahead of UTC (480 for China); 0 when left out.
    pub(super) tz_offset_minutes: Option<i64>,
    /// Which pending changes, like ["record:3", "file:index.html"]; leave out for everything pending at that time.
    pub(super) targets: Option<Vec<String>>,
    /// Why: goes into the release history.
    pub(super) note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct IdArgs {
    pub(super) id: i64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Search {
    /// What to look for: words or Chinese text.
    pub(super) q: String,
    /// Only this collection.
    pub(super) collection: Option<String>,
    /// At most this many hits, 1 to 50 (default 20).
    pub(super) limit: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct WriteSiteFile {
    pub(super) path: String,
    pub(super) content: String,
    pub(super) note: String,
    /// true only after the user agreed that hand edits from the canvas on elements this write removes or
    /// changes may be dropped.
    #[serde(default)]
    pub(super) replace_hand_edits: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct EditSiteFile {
    pub(super) path: String,
    /// Text that is in the file now, exactly as it is written there.
    pub(super) find: String,
    /// What it becomes.
    pub(super) replace: String,
    /// Replace every place `find` is found. Without it, `find` must be found exactly once.
    #[serde(default)]
    pub(super) all: bool,
    pub(super) note: String,
    /// true only after the user agreed that hand edits from the canvas on elements this edit changes may be dropped.
    #[serde(default)]
    pub(super) replace_hand_edits: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct NewPage {
    /// The page's title, as people read it.
    pub(super) title: String,
    /// Its address: `/pricing`, `/teacher/help`.
    pub(super) address: String,
    pub(super) note: String,
}

/// A new page at `address` in the look of the pages beside it (`canvas::page_like`): its file, the address it
/// answers at and what is written in it. Not stored. An address outside every 端's folder goes into the 端 of the
/// page at `near` (the one someone was looking at). `hint`: the words its empty middle starts with.
pub(crate) fn new_page_file(sys: &str, conn: &Connection, title: &str, address: &str, near: &str, hint: &str) -> Result<(String, String, String), String> {
    let title = title.trim();
    if title.is_empty() || title.chars().count() > 80 {
        return Err("给网页起个标题（最多 80 个字）。".into());
    }
    let mut address = address.trim().trim_matches('/').to_string();
    if address.is_empty() {
        return Err("写上网页的网址，比如 /pricing。".into());
    }
    if address.rsplit('/').next().is_some_and(|name| name.contains('.')) {
        return Err("网址里不用写扩展名：写 /pricing 就行。".into());
    }
    let ends = crate::ends::load(conn, true);
    if crate::ends::of(&ends, &address).is_none() {
        if let Some(end) = crate::ends::of(&ends, near.trim_start_matches('/')) {
            address = format!("{}/{address}", end.name);
        }
    }
    let file = format!("{address}.html");
    crate::site::check_path(&file)?;
    crate::ends::check_inside(sys, conn, std::slice::from_ref(&file))?;
    let preview = crate::site::Mode::Preview;
    if crate::site::file(conn, preview, &file)?.is_some() || crate::site::file(conn, preview, &format!("{address}/index.html"))?.is_some() {
        return Err(format!("已经有 /{address} 这个网页了：换一个网址，或者直接打开它来改。"));
    }
    // In the look of the home page of its folder, else of its 端's, else of the site's: one of its own kind, a page
    // that came in as it was for one in a front end that did, a template for one that is evaluated.
    let dir = address.rsplit_once('/').map_or(String::new(), |(d, _)| format!("{d}/"));
    let end_home = crate::ends::of(&ends, &address).map(|e| format!("{}/index.html", e.name));
    let as_is = crate::site::as_is(conn, preview, &file).is_some();
    let mut sample = None;
    for near in std::iter::once(format!("{dir}index.html")).chain(end_home).chain(["index.html".to_string()]) {
        if crate::site::as_is(conn, preview, &near).is_some() != as_is {
            continue;
        }
        sample = crate::site::file(conn, preview, &near)?;
        if sample.is_some() {
            break;
        }
    }
    // A frame that does not hold together without its middle: a plain page.
    // In a front end that came in as it was, the page is one of its pages: checked as those are, never as a template.
    let mut content = crate::canvas::page_like(sample.as_deref(), title, hint);
    if crate::site::check_written(conn, &file, &content).is_err() {
        content = crate::canvas::page_like(None, title, hint);
    }
    crate::site::check_written(conn, &file, &content)?;
    let url = crate::canvas::address_of(&file);
    Ok((file, url, content))
}

pub(super) fn new_page(sys: &str, conn: &Connection, actor: &Actor, a: NewPage) -> Result<Value, String> {
    let note = check_note(&a.note)?;
    let (file, url, content) = new_page_file(sys, conn, &a.title, &a.address, "", "")?;
    changes::stage_file(conn, actor, &file, &content, note)?;
    Ok(json!({ "path": file, "address": url, "content": content, "status": file_status(conn, &file)? }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct DeleteSiteFile {
    pub(super) path: String,
    pub(super) note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct UploadSiteBundle {
    /// The zip, in base64; or, for one larger than a call carries, `upload` instead.
    #[serde(default)]
    pub(super) zip_base64: String,
    /// The id of a zip sent in parts to /api/v1/uploads (all its bytes there).
    #[serde(default)]
    pub(super) upload: String,
    pub(super) note: String,
    /// Also delete live files that are not in the bundle.
    #[serde(default)]
    pub(super) replace: bool,
    /// true only after the user agreed that hand edits from the canvas that no longer match may be dropped.
    #[serde(default)]
    pub(super) replace_hand_edits: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct WrapProject {
    /// The surface it goes into: its folder and address (/<end>/). Empty: the site itself.
    #[serde(default)]
    pub(super) end: String,
    /// The surface's title for people, needed when the surface is new.
    pub(super) title: Option<String>,
    /// The zip, in base64; or, for a large one, `upload` instead.
    #[serde(default)]
    pub(super) zip_base64: String,
    /// The id of a zip sent in parts to /api/v1/uploads (all its bytes there).
    #[serde(default)]
    pub(super) upload: String,
    pub(super) note: String,
    /// Also delete this surface's files that the project no longer has (functions under _fn are kept).
    #[serde(default)]
    pub(super) replace: bool,
    /// true only after the user agreed that hand edits from the canvas that no longer match may be dropped.
    #[serde(default)]
    pub(super) replace_hand_edits: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct ReadRecognized {
    /// The surface's name; empty for the site itself.
    #[serde(default)]
    pub(super) end: String,
    /// How many of each list to give (lists, the rows of each, pictures, forms, other pages, list pages), 200 at
    /// most; 5 when not given. What is left out of a list is told in `truncated` (its whole length), and each count
    /// is given whatever this is.
    #[serde(default)]
    pub(super) rows: Option<usize>,
    /// Where each list given starts (0 when not given): to read on from where an answer stopped.
    #[serde(default)]
    pub(super) offset: Option<usize>,
    /// One list's id (as `lists` gives it): only that list, its rows from `offset`.
    #[serde(default)]
    pub(super) list: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct CheckEnd {
    /// The surface's name; empty for the site itself.
    #[serde(default)]
    pub(super) end: String,
    /// true: first forget the calls seen in the preview so far (`seen`), when the front end has changed since and
    /// what an older one asked no longer counts.
    #[serde(default)]
    pub(super) forget_seen: bool,
}

/// (status, current content as stored) of a site file that exists; the draft copy when there is one.
pub(super) fn site_file(conn: &Connection, path: &str) -> Result<Option<(&'static str, crate::site::Stored)>, String> {
    let row: Option<(Option<String>, Option<String>, bool)> = conn
        .query_row("SELECT published, draft, draft_deleted FROM site_files WHERE path = ?1", [path], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()
        .map_err(|e| format!("读取站点文件“{path}”失败：{e}"))?;
    let Some((published, draft, deleting)) = row.filter(|(p, d, _)| p.is_some() || d.is_some()) else { return Ok(None) };
    let status = changes::status(published.is_some(), draft.is_some(), deleting);
    let json = draft.or(published).unwrap_or_default();
    Ok(Some((status, crate::site::Stored::parse(path, &json)?)))
}

pub(super) fn no_file(path: &str) -> String {
    format!("站点文件“{path}”不存在或已删除，请先用 list_site_files 查看现有文件。")
}

pub(super) fn list_site_files(conn: &Connection, actor: &Actor, page: Page) -> Result<Value, String> {
    let fail = |e: crate::db::Error| format!("读取站点文件失败：{e}");
    let mut stmt = conn.prepare("SELECT path FROM site_files WHERE published IS NOT NULL OR draft IS NOT NULL ORDER BY path").map_err(fail)?;
    let mut paths: Vec<String> = stmt.query_map([], |r| r.get(0)).map_err(fail)?.collect::<Result<_, _>>().map_err(fail)?;
    // An actor with surfaces of their own is told of the files within them, and counted so.
    if let Some(reach) = crate::reach::Reach::of(conn, actor) {
        paths.retain(|p| reach.file(p));
    }
    let total = paths.len();
    let mut out = vec![];
    // Which are held back from visitors, as they will be once the drafts are published (`site::held_list`).
    let held = crate::site::held_list(conn, crate::site::Mode::Preview);
    // Only the files of the page are read.
    for path in paths.drain(page.range(total)) {
        let Some((status, content)) = site_file(conn, &path)? else { continue };
        let held_back = held.as_ref().is_none_or(|h| h.contains(&path));
        match content {
            crate::site::Stored::Text(text) if !crate::site::is_binary(&path) => {
                out.push(json!({ "path": path, "status": status, "bytes": text.len(), "lines": text.lines().count(), "held_back": held_back }))
            }
            stored => out.push(json!({ "path": path, "status": status, "bytes": stored.size(&path), "binary": true, "held_back": held_back })),
        }
    }
    Ok(page.answer(out, total))
}

pub(super) fn get_site_file(sys: &crate::System, conn: &Connection, a: PathArgs) -> Result<Value, String> {
    use base64::Engine;
    crate::site::check_path(&a.path)?;
    let (status, content) = site_file(conn, &a.path)?.ok_or_else(|| no_file(&a.path))?;
    let binary = crate::site::is_binary(&a.path);
    let content = match content {
        crate::site::Stored::Text(text) => json!(text),
        // Kept as bytes on disk: sent as base64 as a binary in a row is, when no larger than one may be written.
        stored if stored.size(&a.path) <= crate::site::MAX_BINARY_BYTES as u64 => {
            json!(base64::engine::general_purpose::STANDARD.encode(stored.bytes(&a.path, &sys.site_files())?))
        }
        stored => {
            let note = format!("这个文件有 {} MB，内容不在这里返回：访问 /{} 可以看到它。", stored.size(&a.path) >> 20, a.path);
            return Ok(json!({ "path": a.path, "status": status, "binary": binary, "bytes": stored.size(&a.path), "note": note }));
        }
    };
    let mut out = json!({ "path": a.path, "status": status, "content": content, "binary": binary });
    let edits = crate::canvas::edits_of(&changes::setting(conn, crate::canvas::KEY, true), &a.path);
    if !edits.is_empty() {
        // What the user changed by hand on the canvas, element by element (`<path>#<n>`: the n-th start tag).
        out["hand_edits"] = json!(edits);
    }
    Ok(out)
}

pub(super) fn file_status(conn: &Connection, path: &str) -> Result<&'static str, String> {
    changes::target_status(conn, &Target::File(path.to_string()))
}

pub(super) fn write_site_file(conn: &Connection, actor: &Actor, a: WriteSiteFile) -> Result<Value, String> {
    let note = check_note(&a.note)?;
    // Base64 may arrive wrapped in lines; it is stored as one.
    let content = if crate::site::is_binary(&a.path) { a.content.split_whitespace().collect() } else { a.content };
    crate::site::check_written(conn, &a.path, &content)?;
    crate::func::check_imports(conn, &a.path, &content)?;
    store_site_file(conn, actor, &a.path, content, note, a.replace_hand_edits)?;
    Ok(json!({ "path": a.path, "status": file_status(conn, &a.path)? }))
}

/// Stages a checked file as a draft, hand edits from the canvas following their elements into it.
pub(super) fn store_site_file(conn: &Connection, actor: &Actor, path: &str, content: String, note: &str, replace_hand_edits: bool) -> Result<(), String> {
    let files = [(path.to_string(), content)];
    let canvas = follow_hand_edits(conn, files.iter().map(|(p, c)| Ok((p.as_str(), c.as_str()))), replace_hand_edits)?;
    changes::stage_file(conn, actor, path, &files[0].1, note)?;
    if let Some(doc) = canvas {
        changes::save_draft(conn, actor, &Target::Setting(crate::canvas::KEY.into()), &doc, note)?;
    }
    Ok(())
}

pub(super) fn edit_site_file(conn: &Connection, actor: &Actor, a: EditSiteFile) -> Result<Value, String> {
    let note = check_note(&a.note)?;
    crate::site::check_path(&a.path)?;
    if crate::site::is_binary(&a.path) {
        return Err(format!("“{}”是二进制文件，不能改其中一段：用 write_site_file 整个换掉。", a.path));
    }
    let (_, old) = site_file(conn, &a.path)?.filter(|(status, _)| *status != "deleting").ok_or_else(|| no_file(&a.path))?;
    let crate::site::Stored::Text(old) = old else { return Err(format!("“{}”是二进制文件，不能改其中一段。", a.path)) };
    if a.find.is_empty() {
        return Err("find 不能为空：写上文件里现有的、要被换掉的那段文字。".into());
    }
    let places = old.matches(a.find.as_str()).count();
    if places == 0 {
        return Err(format!("没有在“{}”里找到 find 的这段文字：它要和文件里的一字不差，空格和引号也算。", a.path));
    }
    if places > 1 && !a.all {
        return Err(format!("find 的这段文字在“{}”里有 {places} 处：多带一点前后的文字让它只对上一处，或者传 all: true 全部替换。什么都没有改。", a.path));
    }
    let new = old.replace(a.find.as_str(), &a.replace);
    // A file that came in with a wrapped project may stay as large as it came.
    crate::site::check_written_within(conn, &a.path, &new, crate::site::MAX_BINARY_BYTES)?;
    crate::func::check_imports(conn, &a.path, &new)?;
    let bytes = new.len();
    store_site_file(conn, actor, &a.path, new, note, a.replace_hand_edits)?;
    Ok(json!({ "path": a.path, "replaced": places, "bytes": bytes, "status": file_status(conn, &a.path)? }))
}

/// Hand edits from the canvas follow their elements into new file contents; the AI may not drop them without
/// the user's say (`replace`). Returns the canvas document to save when it changed.
pub(super) fn follow_hand_edits<'a, S: AsRef<str>>(conn: &Connection, files: impl IntoIterator<Item = Result<(&'a str, S), String>>, replace: bool) -> Result<Option<Value>, String> {
    let canvas = changes::setting(conn, crate::canvas::KEY, true);
    let mut doc = canvas.clone();
    let mut lost = vec![];
    for file in files {
        let (path, content) = file?;
        if !path.ends_with(".html") {
            continue;
        }
        let old = crate::site::file(conn, crate::site::Mode::Preview, path)?.unwrap_or_default();
        let (moved, gone) = crate::canvas::remap(&doc, path, &old, content.as_ref());
        doc = moved;
        lost.extend(gone);
    }
    if !lost.is_empty() && !replace {
        let what: Vec<String> = lost.iter().map(|k| format!("{k}（{}）", canvas["els"][k]["fp"].as_str().unwrap_or_default())).collect();
        return Err(format!(
            "没有写入：用户在画板上手动调整过这些元素，这样改写后它们就对不上了：{}。先告诉用户这些手动调整会丢掉，用户同意后带上 replace_hand_edits: true 再写；或者保留这些元素（标签、id、class 和开头的文字不变）。",
            what.join("、")
        ));
    }
    Ok((doc != canvas).then_some(doc))
}

/// The files a wrap would change (`files`, as it brings them) or delete (`gone`) whose present content was last
/// written on the canvas (`canvas::BY_HAND`: by hand, taken back or done again, a page made there, or its looks
/// written in at publish): the draft's note, else the note of the copy that went live last.
fn made_by_hand(conn: &Connection, files: &[(String, crate::wrap::Brought)], gone: &[String]) -> Result<Vec<String>, String> {
    let fail = |e: crate::db::Error| format!("读取站点文件失败：{e}");
    let mut out = vec![];
    let brought = files.iter().map(|(p, c)| (p.as_str(), Some(c)));
    for (path, new) in brought.chain(gone.iter().map(|p| (p.as_str(), None))) {
        let row: Option<(Option<String>, bool, Option<String>)> = conn
            .query_row("SELECT coalesce(draft, published), draft IS NOT NULL OR draft_deleted = 1, draft_note FROM site_files WHERE path = ?1 AND draft_deleted = 0", [path], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()
            .map_err(fail)?;
        let Some((now, drafted, draft_note)) = row else { continue };
        // As its row would hold it (a text, a binary's base64, or a reference), read only where there is a row.
        if let (Some(new), Some(now)) = (new, now.as_deref()) {
            let new = match &*new.stored()? {
                crate::site::Stored::Text(t) => json!(t).to_string(),
                crate::site::Stored::Blob(b) => json!(b).to_string(),
            };
            if crate::site::same_content(path, now, &new) {
                continue;
            }
        }
        let last = match drafted {
            true => draft_note,
            false => conn
                .query_row("SELECT note FROM versions WHERE target = ?1 ORDER BY id DESC LIMIT 1", [Target::File(path.to_string()).to_string()], |r| r.get(0))
                .optional()
                .map_err(fail)?,
        };
        if last.is_some_and(|n: String| crate::canvas::BY_HAND.contains(&n.as_str())) {
            out.push(path.to_string());
        }
    }
    Ok(out)
}

pub(super) fn delete_site_file(conn: &Connection, actor: &Actor, a: DeleteSiteFile) -> Result<Value, String> {
    let note = check_note(&a.note)?;
    crate::site::check_path(&a.path)?;
    if site_file(conn, &a.path)?.is_none() || file_status(conn, &a.path)? == "deleting" {
        return Err(no_file(&a.path));
    }
    crate::func::check_unused(conn, &a.path)?;
    changes::mark_deleted(conn, actor, &Target::File(a.path.clone()), note)?;
    Ok(json!({ "path": a.path, "status": file_status(conn, &a.path)? }))
}

/// What a zip's own work made, done before the system's writer is taken (`tools::call_in`), which is then held
/// for the rows only: the zip read, its binaries hashed and on the disk under their names, and (a wrap) the
/// system held for it (`blobs::taking`).
pub(super) enum Ready {
    Wrap(crate::wrap::Wrapped, crate::blobs::Taking),
    Bundle(Vec<(String, crate::site::Stored)>),
}

/// The work of tool `name` (`wrap_project`, `upload_site_bundle`) that needs no row of the system.
pub(super) fn ready(app: &App, sys: &crate::System, actor: &Actor, name: &str, args: &Value) -> Result<Ready, String> {
    match name {
        "wrap_project" => take_project(app, sys, actor, &parse(name, args.clone())?).map(|(w, one)| Ready::Wrap(w, one)),
        _ => read_bundle(sys, actor, &parse(name, args.clone())?).map(Ready::Bundle),
    }
}

/// A bundle's files as their rows will hold them: where binaries go beside the database, each already there. The
/// zip is the call's base64, or one sent in parts before (`upload`), read from its file.
fn read_bundle(sys: &crate::System, actor: &Actor, a: &UploadSiteBundle) -> Result<Vec<(String, crate::site::Stored)>, String> {
    use std::io::Write;
    check_note(&a.note)?;
    let upload = a.upload.trim();
    let files = match (a.zip_base64.is_empty(), upload.is_empty()) {
        (false, true) => crate::site::read_bundle(std::io::Cursor::new(zip_bytes(&a.zip_base64)?))?,
        (true, false) => {
            let at = crate::blobs::finished(sys, &actor.name, upload)?;
            let zip = std::fs::File::open(&at).map_err(|e| format!("读不了传上来的压缩包：{e}"))?;
            crate::site::read_bundle(std::io::BufReader::new(zip))?
        }
        _ => return Err("给 zip_base64（zip 的 base64），或者 upload（分段传完的压缩包的 id），只给一个。".into()),
    };
    if files.is_empty() {
        return Err("压缩包里没有文件。".into());
    }
    let dir = crate::blobs::on_disk(&sys.home).then(|| sys.site_files());
    let (mut out, mut put) = (vec![], vec![]);
    for (path, content) in files {
        let Some(dir) = dir.as_deref().filter(|_| crate::site::is_binary(&path)) else {
            out.push((path, crate::site::Stored::Text(content)));
            continue;
        };
        let bytes = crate::site::decode_binary(&content).ok_or_else(|| format!("站点文件“{path}”不是有效的 base64。"))?;
        let mut w = crate::blobs::Writer::new(dir)?;
        w.write_all(&bytes).map_err(|e| format!("写入“{path}”失败：{e}"))?;
        let written = w.finish()?;
        out.push((path, crate::site::Stored::Blob(written.blob.clone())));
        put.push(written);
    }
    if let Some(dir) = dir {
        crate::blobs::place(&dir, put)?;
    }
    Ok(out)
}

pub(super) fn upload_site_bundle(sys: &crate::System, conn: &Connection, actor: &Actor, a: UploadSiteBundle, ready: Option<Ready>) -> Result<Value, String> {
    let note = check_note(&a.note)?;
    let upload = a.upload.trim();
    let files = match ready {
        Some(Ready::Bundle(files)) => files,
        _ => read_bundle(sys, actor, &a)?,
    };
    let paths: Vec<String> = files.iter().map(|(p, _)| p.clone()).collect();
    crate::ends::check_inside(&sys.name, conn, &paths)?;
    let texts = files.iter().filter_map(|(p, c)| match c {
        crate::site::Stored::Text(t) => Some(Ok((p.as_str(), t.as_str()))),
        crate::site::Stored::Blob(_) => None,
    });
    let canvas = follow_hand_edits(conn, texts, a.replace_hand_edits)?;
    let fail = |e: crate::db::Error| format!("写入站点文件失败：{e}");
    let tx = conn.unchecked_transaction().map_err(fail)?;
    let mut deleted = 0;
    if a.replace {
        let live: Vec<String> = tx
            .prepare("SELECT path FROM site_files WHERE published IS NOT NULL AND draft_deleted = 0")
            .and_then(|mut s| s.query_map([], |r| r.get(0))?.collect())
            .map_err(fail)?;
        // What the server keeps for itself (its back end, functions) stays when the bundle does not bring it.
        let brought: std::collections::HashSet<&str> = paths.iter().map(String::as_str).collect();
        for path in live.into_iter().filter(|p| !brought.contains(p.as_str()) && !crate::site::kept_by_server(p)) {
            changes::mark_deleted_in(&tx, actor, &Target::File(path), note)?;
            deleted += 1;
        }
    }
    let mut written = 0;
    for (path, content) in &files {
        written += changes::stage_file(&tx, actor, path, content, note)? as usize;
    }
    if let Some(doc) = canvas {
        changes::save_draft(&tx, actor, &Target::Setting(crate::canvas::KEY.into()), &doc, note)?;
    }
    tx.commit().map_err(fail)?;
    if !upload.is_empty() {
        crate::blobs::forget(sys, upload);
    }
    Ok(json!({ "files": files.len(), "written": written, "unchanged": files.len() - written, "deleted": deleted }))
}

/// The bytes of a zip sent as base64 in a tool call.
pub(super) fn zip_bytes(zip_base64: &str) -> Result<Vec<u8>, String> {
    use base64::Engine;
    let data: String = zip_base64.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    // Sent in one request: what the proxy in front lets through (`blobs::MAX_ONE_REQUEST`). A larger one comes in parts.
    if data.len() > crate::blobs::MAX_ONE_REQUEST / 3 * 4 + 8 {
        if crate::blobs::rows_only() {
            return Err(crate::blobs::closed(&format!("压缩包超过 {} MB", crate::blobs::MAX_ONE_REQUEST >> 20)));
        }
        return Err(format!("压缩包太大：一次请求最多 {} MB，更大的分段传（/api/v1/uploads）。", crate::blobs::MAX_ONE_REQUEST >> 20));
    }
    base64::engine::general_purpose::STANDARD.decode(&data).map_err(|e| format!("zip_base64 不是有效的 base64：{e}。"))
}

const CHECK_BROKE: &str = "检查这个端的时候程序出了错（已经拦住了）：包进来的文件都在，用 check_end 再查一次。";

/// A project's zip read (`wrap::take`) for surface `a.end` of system `sys`, the system held for it.
fn take_project(app: &App, sys: &crate::System, actor: &Actor, a: &WrapProject) -> Result<(crate::wrap::Wrapped, crate::blobs::Taking), String> {
    check_note(&a.note)?;
    let end = a.end.trim();
    if end.is_empty() && sys.name != SITE {
        return Err(crate::ends::no_root(&sys.name));
    }
    if !end.is_empty() {
        crate::ends::taken_elsewhere(app, &sys.name, end)?;
    }
    // One zip at a time into a system: two large ones would each have the disk's room to themselves.
    let one = crate::blobs::taking(sys)?;
    // Binaries go beside the database as they are read, where this environment writes them there.
    let files = crate::blobs::on_disk(&sys.home).then(|| sys.site_files());
    let upload = a.upload.trim();
    let hosts = crate::wrap::Hosts::of(app, end);
    let wrapped = match (a.zip_base64.is_empty(), upload.is_empty()) {
        (false, true) => crate::wrap::take(end, std::io::Cursor::new(zip_bytes(&a.zip_base64)?), files.as_deref(), &hosts)?,
        (true, false) => {
            let at = crate::blobs::finished(sys, &actor.name, upload)?;
            let zip = std::fs::File::open(&at).map_err(|e| format!("读不了传上来的压缩包：{e}"))?;
            crate::wrap::take(end, std::io::BufReader::new(zip), files.as_deref(), &hosts)?
        }
        _ => return Err("给 zip_base64（zip 的 base64），或者 upload（分段传完的压缩包的 id），只给一个。".into()),
    };
    if wrapped.files.is_empty() {
        return Err(format!("这个项目里没有一个文件能放进来：{}", wrapped.report["skipped"]));
    }
    Ok((wrapped, one))
}

pub(super) fn wrap_project(app: &App, sys: &crate::System, conn: &Connection, actor: &Actor, a: WrapProject, ready: Option<Ready>) -> Result<Value, String> {
    let note = check_note(&a.note)?;
    let end = a.end.trim();
    let upload = a.upload.trim();
    let (wrapped, _one) = match ready {
        Some(Ready::Wrap(w, one)) => (w, one),
        _ => take_project(app, sys, actor, &a)?,
    };
    let paths: Vec<String> = wrapped.files.iter().map(|(p, _)| p.clone()).collect();
    // One page at a time: a text kept aside is read back only when it is its turn.
    let pages = wrapped.files.iter().filter(|(p, _)| p.ends_with(".html")).map(|(p, c)| {
        c.stored().map(|c| match c.into_owned() {
            crate::site::Stored::Text(t) => (p.as_str(), t),
            crate::site::Stored::Blob(_) => (p.as_str(), String::new()),
        })
    });
    let canvas = follow_hand_edits(conn, pages, a.replace_hand_edits)?;
    let fail = |e: crate::db::Error| format!("写入站点文件失败：{e}");
    let ends = crate::ends::load(conn, true);
    // What this surface holds that the project does not bring. What the server keeps for itself (its back end, the
    // lens, functions) is no project's, whatever the surface: it stays.
    let brought: std::collections::HashSet<&str> = paths.iter().map(String::as_str).collect();
    let now: Vec<(String, bool)> = conn
        .prepare("SELECT path, published IS NOT NULL AND draft IS NULL FROM site_files WHERE draft_deleted = 0 AND (published IS NOT NULL OR draft IS NOT NULL)")
        .and_then(|mut s| s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect())
        .map_err(fail)?;
    // Live with nothing waiting on it: what the preview shows of it is what is live.
    let live: std::collections::HashSet<String> = now.iter().filter(|(_, live)| *live).map(|(p, _)| p.clone()).collect();
    let mine = |p: &str| if end.is_empty() { crate::ends::of(&ends, p).is_none() } else { p.strip_prefix(end).is_some_and(|rest| rest.starts_with('/')) };
    let others: Vec<String> = now.into_iter().map(|(p, _)| p).filter(|p| mine(p) && !brought.contains(p.as_str()) && !crate::site::kept_by_server(p)).collect();
    // A surface is one thing or the other: from here on its pages are sent as they came, never read as templates.
    // The templates it already has would then show their source to visitors, so they go (`replace`) or the project
    // goes elsewhere: said before anything is drafted. One wrapped before, by the drafts, has no templates to lose.
    // One wrapped live whose take-back waits (the drafts no longer say so) has pages that are live as they came and
    // stay so: those are not asked about, a page with a draft there (a template written since, over one of them or
    // beside them) is.
    let said_of_it = |drafts: bool| changes::setting(conn, crate::site::AS_IS, drafts).get(end).is_some();
    // Nothing is as it came live on most sites: one read says so, and no page is then asked of the settings.
    let any_live = changes::setting(conn, crate::site::AS_IS, false).as_object().is_some_and(|said| !said.is_empty());
    let as_it_came = |p: &str| any_live && live.contains(p) && crate::site::as_is(conn, crate::site::Mode::Live, p).is_some();
    let templates: Vec<&str> = match a.replace || said_of_it(true) {
        true => vec![],
        false => others.iter().map(String::as_str).filter(|p| p.ends_with(".html") && !p.starts_with("_hc/") && !as_it_came(p)).collect(),
    };
    if !templates.is_empty() {
        let at = if end.is_empty() { "网站本身".to_string() } else { format!("端“{end}”") };
        let more = if templates.len() > 5 { format!(" 等 {} 个", templates.len()) } else { String::new() };
        return Err(format!(
            "没有包进来：{at}里已经有别的页面（{}{more}），这个项目里没有它们。包进来以后这里的页面都照原样发、不再当模板读，这些页面里的模板写法会原样发给访客。两个办法：带上 replace: true，用项目换掉这里现有的文件（这些页面会被删掉：已经发布的要到发布后才消失，从没发布过的当场就没了）；或者把项目包进一个新的端（end 写一个新名字）。先问用户要哪一种。",
            templates[..templates.len().min(5)].join("、")
        ));
    }
    let gone: Vec<String> = if a.replace { others } else { vec![] };
    // What a person made on the canvas, published or not, is in the files themselves: the project's copy has none of it.
    let lost = made_by_hand(conn, &wrapped.files, &gone)?;
    if !lost.is_empty() && !a.replace_hand_edits {
        return Err(format!(
            "没有包进来：这些文件在画板上手动改过（字、样子、图片、新建的网页……），包进来会换成项目里的样子或者被删掉，这些手动修改就丢了：{}。先告诉用户这些手动修改会丢掉，用户同意后带上 replace_hand_edits: true 再包；或者先把这些修改写进项目里（用 read_site_file 看它们现在的样子）再包。",
            lost.join("、")
        ));
    }
    let tx = conn.unchecked_transaction().map_err(fail)?;
    if !end.is_empty() && (a.title.is_some() || !ends.iter().any(|e| e.name == end)) {
        crate::ends::set(&tx, actor, end, crate::ends::Change { title: a.title, ..Default::default() }, note)?;
    }
    let mut deleted = 0;
    for path in gone {
        changes::mark_deleted_in(&tx, actor, &Target::File(path), note)?;
        deleted += 1;
    }
    let mut written = 0;
    for (path, content) in &wrapped.files {
        written += changes::stage_file(&tx, actor, path, &*content.stored()?, note)? as usize;
    }
    crate::wrap::mark(&tx, actor, end, &wrapped, note)?;
    if let Some(doc) = canvas {
        changes::save_draft(&tx, actor, &Target::Setting(crate::canvas::KEY.into()), &doc, note)?;
    }
    tx.commit().map_err(fail)?;
    if !upload.is_empty() {
        crate::blobs::forget(sys, upload);
    }
    // Another front end is in now: what the one before it was seen to ask in the preview no longer counts.
    if written > 0 || deleted > 0 {
        crate::wrap::forget_seen(sys);
    }
    let mut out = wrapped.report;
    out["written"] = json!(written);
    out["unchanged"] = json!(paths.len() - written);
    out["deleted"] = json!(deleted);
    // Checking reads every page it looks at, and what each names: done behind the call on a reader, so that no
    // write of the system waits for it (`recognize::behind_call`). A system with no readers (a database in memory,
    // `HC_READERS=0`) reads on its writer whatever runs it: there it is done here, before recognizing begins.
    out["check"] = match (app.shared(), app.system(&sys.name)) {
        (Some(app), Some(sys)) if sys.has_readers() => {
            let end = end.to_string();
            crate::recognize::behind_call("check", CHECK_BROKE, move || crate::wrap::check(&app, &sys, &sys.read(), &end).unwrap_or_else(|e| json!({ "error": e })))
        }
        _ => crate::wrap::check(app, sys, conn, end)?,
    };
    out["recognized"] = crate::recognize::after_wrap(app, sys, conn, actor, end, note);
    Ok(out)
}
