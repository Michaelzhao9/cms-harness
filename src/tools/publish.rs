//! Publishing, versions and taking a release back.

use super::*;

// ---- publish and history tools ----

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct TargetArgs {
    /// `collection:<name>`, `record:<id>`, `view:<name>`, `file:<path>` or `notes`.
    pub(super) target: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Publish {
    /// Targets to publish; leave out to publish everything you are allowed to.
    pub(super) targets: Option<Vec<String>>,
    pub(super) note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct DiscardDraft {
    /// `record:12`, `file:index.html`, or `records:<collection>` for every record of it with a draft.
    pub(super) target: Option<String>,
    /// Several at once, written the same way.
    pub(super) targets: Option<Vec<String>>,
    /// Why, for whoever reads the session later; not stored.
    pub(super) note: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct ListReleases {
    /// 1 to 100, default 20.
    pub(super) limit: Option<i64>,
    /// true: the site's own live writes too (a visitor's, a member's, a function's).
    pub(super) all: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct UndoRelease {
    /// The release's number, as list_releases gives it.
    pub(super) release_id: i64,
    pub(super) note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct RestoreVersion {
    pub(super) target: String,
    pub(super) version_id: i64,
    pub(super) note: String,
}

/// Structure objects (collections, views, the site notes) need the structure scope on top of the tool's own.
pub(super) fn check_structure_scope(actor: &Actor, target: &Target) -> Result<(), String> {
    if actor.can(changes::own_scope(target)) {
        return Ok(());
    }
    Err(format!("“{}”没有权限改动“{target}”：它属于结构，需要 structure 权限。", actor.name))
}

pub(super) fn publish(conn: &Connection, ledger: &Connection, actor: &Actor, a: Publish) -> Result<Value, String> {
    let note = check_note(&a.note)?;
    let targets = a.targets.map(|list| changes::expand(conn, actor, &list)?.iter().map(|t| Target::parse(t)).collect::<Result<Vec<_>, _>>()).transpose()?;
    if let Some(list) = &targets {
        as_is_along(conn, list)?;
    }
    let release = changes::publish(conn, ledger, actor, targets.as_deref(), note)?;
    let mut out = json!({ "release_id": release.id, "published": changes::describe(conn, &release.published), "skipped": release.skipped });
    if !release.migrations.is_empty() {
        out["migrations"] = json!(release.migrations);
    }
    Ok(out)
}

/// A file of a front end that came in as it was is that only where the setting that says so (`setting:as_is`, and
/// `setting:ends`, which names its 端) is: published without it, the live site would read the page as a template.
/// Such a file, listed while only the draft of the setting marks it, goes live with that setting or not at all. The
/// setting is not added here: it is the whole system's, and whoever lists it is checked for it as for any target.
fn as_is_along(conn: &Connection, list: &[Target]) -> Result<(), String> {
    use crate::site::Mode;
    let newly = |p: &str| crate::site::as_is(conn, Mode::Preview, p).is_some() && crate::site::as_is(conn, Mode::Live, p).is_none();
    let Some(file) = list.iter().find(|t| matches!(t, Target::File(p) if newly(p))) else { return Ok(()) };
    let missing: Vec<String> = [crate::site::AS_IS, "ends"]
        .into_iter()
        .filter(|name| changes::setting(conn, name, true) != changes::setting(conn, name, false))
        .map(|name| Target::Setting(name.to_string()))
        .filter(|t| !list.contains(t))
        .map(|t| t.to_string())
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    Err(format!("“{file}”是原样导入的前端里的页面：要和 {} 一起发布，不然线上会把它当模板来读。请把它们也列进 targets。", missing.join("、")))
}

pub(super) fn list_versions(conn: &Connection, a: TargetArgs) -> Result<Value, String> {
    Ok(json!(changes::versions(conn, &Target::parse(&a.target)?)?))
}

pub(super) fn restore_version(conn: &Connection, actor: &Actor, a: RestoreVersion) -> Result<Value, String> {
    let note = check_note(&a.note)?;
    let target = Target::parse(&a.target)?;
    check_structure_scope(actor, &target)?;
    changes::restore(conn, actor, &target, a.version_id, note)?;
    Ok(json!({ "target": a.target, "status": changes::target_status(conn, &target)? }))
}

pub(super) fn undo_release(conn: &Connection, actor: &Actor, a: UndoRelease) -> Result<Value, String> {
    let note = check_note(&a.note)?;
    // Structure the release changed needs the structure scope to be put back, as to be changed.
    let mut stmt = conn.prepare("SELECT target FROM versions WHERE release_id = ?1").map_err(|e| format!("读取发布记录失败：{e}"))?;
    let targets: Vec<String> = stmt.query_map([a.release_id], |r| r.get(0)).map_err(|e| e.to_string())?.collect::<Result<_, _>>().map_err(|e| e.to_string())?;
    for t in &targets {
        check_structure_scope(actor, &Target::parse(t)?)?;
    }
    let (back, left) = changes::undo(conn, actor, a.release_id, note)?;
    let mut out = json!({ "put_back": changes::describe(conn, &back), "left": left, "publish_targets": changes::compact(conn, &back) });
    // Taking a release back takes its files back, never what its migrations did to the data.
    if back.iter().any(|t| t.starts_with(&format!("file:{}", crate::appdata::MIGRATIONS))) {
        out["tables"] = json!("这次发布做过的迁移不会倒回去：它建的表、加的列和里面的数据都留着，撤回换回的只是文件。要去掉它们，另写一个迁移。");
    }
    Ok(out)
}

pub(super) fn discard_draft(conn: &Connection, actor: &Actor, a: TargetArgs) -> Result<Value, String> {
    if a.target.starts_with("records:") {
        let all = changes::expand(conn, actor, std::slice::from_ref(&a.target))?;
        for t in &all {
            changes::discard(conn, &Target::parse(t)?)?;
        }
        return Ok(json!({ "target": a.target, "discarded": all.len() }));
    }
    let target = Target::parse(&a.target)?;
    check_structure_scope(actor, &target)?;
    changes::discard(conn, &target)?;
    Ok(json!({ "target": a.target, "status": changes::target_status(conn, &target)? }))
}
