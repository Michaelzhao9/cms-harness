//! Views, site settings and notes, and the arguments of the tools about ends, timers, routines and members.

use super::*;

// ---- views and site notes ----

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct SetView {
    pub(super) name: String,
    pub(super) title: String,
    pub(super) collection: String,
    pub(super) columns: Vec<String>,
    #[serde(default)]
    pub(super) filters: Vec<String>,
    #[serde(default)]
    pub(super) sort: Option<String>,
    #[serde(default)]
    pub(super) actions: Vec<Action>,
    /// table (default), cards (a grid with picture, title, subtitle) or list.
    #[serde(default)]
    pub(super) layout: crate::schema::Layout,
    /// Cards and lists: the field used as each item's title (default: the first column).
    pub(super) title_field: Option<String>,
    pub(super) subtitle_field: Option<String>,
    /// Cards: a media field shown as the picture.
    pub(super) image_field: Option<String>,
    /// comfortable (default) or compact.
    #[serde(default)]
    pub(super) density: crate::schema::Density,
    /// An indexed select field: one section per option.
    pub(super) group_by: Option<String>,
    pub(super) note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct DeleteView {
    pub(super) name: String,
    pub(super) note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct SetMemberLogin {
    pub(super) enabled: bool,
    pub(super) note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct SetMemberSignup {
    pub(super) enabled: bool,
    pub(super) note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct CreateSystem {
    /// Its name: lowercase letters, digits and `-`, at most 32, such as "staff".
    pub(super) name: String,
    /// What people call it, such as "员工管理系统".
    pub(super) title: String,
    /// Why it is made, in one sentence.
    pub(super) note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct DeleteSystem {
    /// The system to delete.
    pub(super) name: String,
    /// Its name again: that the whole system is to go, for good.
    pub(super) confirm: String,
    /// Why it is deleted, in one sentence.
    pub(super) note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct MoveEnd {
    /// The 端 to move.
    pub(super) name: String,
    /// The system it goes to: an existing one, or a new one made by `new_title`.
    pub(super) to: String,
    /// The title of a new system called `to`, made for it.
    #[serde(default)]
    pub(super) new_title: Option<String>,
    /// The 端's name again: that it is to be moved.
    pub(super) confirm: String,
    /// Why it is moved, in one sentence.
    pub(super) note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct RehearseUpgrade {
    /// The version to rehearse, as "0.6.0": one already kept on this server.
    pub(super) version: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct CheckPage {
    /// The page's address: "/" is the home page, "/about" is about.html. A query may follow: "/news?page=2".
    pub(super) path: String,
    /// See the page as this member would (the `member` its template gets): any attributes you like, such as
    /// {"name": "Ms Wang", "kind": "teacher", "class": 3}. The member need not exist; with the `id` of one who
    /// does, what is stored about them is filled in under what you give. Left out: a visitor.
    pub(super) member: Option<Value>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct SetTimer {
    /// Its name, like "release_stock": lower-case letters, digits and underscores.
    pub(super) name: String,
    /// What it calls: a function's address ("/_fn/sweep"), or a file that has no address because its name or
    /// its folder starts with _ ("/_fn/_jobs/sweep" for _fn/_jobs/sweep.js), so nobody outside can call it.
    pub(super) path: String,
    /// Run every this many minutes, 1 at least. With `at`: 1440 for every day.
    pub(super) every_minutes: i64,
    /// For a daily job, the time of day it runs at: "HH:MM", like "03:00".
    pub(super) at: Option<String>,
    /// How many minutes the zone of `at` is ahead of UTC (480 for China); 0 when left out.
    pub(super) tz_offset_minutes: Option<i64>,
    pub(super) note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct SetRoutine {
    /// Lowercase letters, digits, underscores.
    pub(super) name: String,
    /// What to tell the assistant at each time, in the admin's terms: "sum up yesterday's orders as a notice and post it under news".
    pub(super) instruction: String,
    /// How often, in minutes: 1440 a day, 10080 a week, at least 60.
    pub(super) every_minutes: i64,
    /// The time of day, "08:00", in the zone of tz_offset_minutes.
    pub(super) at: Option<String>,
    /// How many minutes the zone is ahead of UTC: Beijing 480.
    pub(super) tz_offset_minutes: Option<i64>,
    /// For a weekly one: 1 Monday … 7 Sunday.
    pub(super) weekday: Option<u8>,
    /// "ask" (default): what it changes waits for a person's yes. "direct": published at once; give approval.
    pub(super) publish: Option<String>,
    /// With publish "direct": the admin's own words in this conversation that let it publish directly, exactly as
    /// typed ("publish when done").
    pub(super) approval: Option<String>,
    pub(super) note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct DeleteRoutine {
    pub(super) name: String,
    pub(super) note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct DeleteTimer {
    pub(super) name: String,
    pub(super) note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct FunctionLog {
    /// Only this function's runs, by its address ("/_fn/add").
    pub(super) path: Option<String>,
    /// 1 to 100, default 20.
    pub(super) limit: Option<i64>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct SetEnd {
    /// The folder its files live in and its address: "teacher" holds teacher/… and answers at /teacher/.
    pub(super) name: String,
    /// What people call it, like Teachers. Required for a new one.
    pub(super) title: Option<String>,
    /// Who may open its pages and call its functions: "public" (default), "members" (anyone logged in), or a
    /// condition on the member such as "member.kind == 'teacher'" (member.id, member.email, member.name and the
    /// attributes set with set_member_data; == != < <= > >=, and, or, not). The email and name are what the member
    /// typed when signing up, never checked: let people in by an attribute an admin set, not by these.
    pub(super) enter: Option<String>,
    /// The tags its people can carry, like ["销售", "仓库", "会计"]: the admin then has a People page under this
    /// surface (accounts made by hand, tags picked by a click). A member's tags are in the attribute `tag`, joined
    /// by 、: a function reads req.member.tag and decides what each tag may do. [] takes them away.
    pub(super) tags: Option<Vec<String>>,
    /// Whose accounts it takes: left out, its own (the usual: each surface has its own people, and an account of
    /// another surface is nobody here). Another surface's name, or "site" for the site's own, when the very same
    /// people use both, like a members' area of the site that logs in with the site's accounts. "" is the site's
    /// too, the same as "site". To give it its own accounts again, write this surface's own name.
    pub(super) accounts: Option<String>,
    /// true: visitors may make their own account on this surface (its people are not all handed out on its People
    /// page). Off unless said.
    pub(super) signup: Option<bool>,
    /// What this surface's People page is called in its 配置 folder, in the words its owner would use, like "员工"
    /// or "老师账号"; "" puts the admin's own word (人员) back.
    pub(super) people_title: Option<String>,
    /// What the tags are called on that page, like "职责" or "岗位"; "" puts the admin's own word (标签) back.
    pub(super) tags_title: Option<String>,
    pub(super) note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct DeleteEnd {
    pub(super) name: String,
    pub(super) note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct SetMemberData {
    pub(super) id: i64,
    /// The attributes to change: text, numbers or booleans by name; null removes one.
    pub(super) data: Value,
    pub(super) note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct ListMembers {
    /// active or disabled
    pub(super) status: Option<String>,
    /// Matches email or name.
    pub(super) query: Option<String>,
    pub(super) limit: Option<i64>,
    pub(super) offset: Option<i64>,
    /// Only the accounts of this surface (its name, as in set_end; "site" for the site's own). Left out: every
    /// account, each with the surface it belongs to as `end` ("" is the site).
    pub(super) end: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct CreateMember {
    /// What they log in with: an email, or a plain account name (2 to 40 characters, no spaces) for someone with
    /// no mailbox.
    pub(super) email: String,
    /// At least 6 characters. Tell it to them yourself: it is never shown again.
    pub(super) password: String,
    pub(super) name: Option<String>,
    /// Attributes to start with, like {"tag": "销售、仓库"}.
    pub(super) data: Option<Value>,
    /// The surface whose account it is (its name, as in set_end); left out or "site": the site's own. An account
    /// is that surface's only: it signs in there and is nobody on any other surface.
    pub(super) end: Option<String>,
    pub(super) note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct SetMemberPassword {
    pub(super) id: i64,
    /// At least 6 characters.
    pub(super) password: String,
    pub(super) note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct SetMemberTags {
    pub(super) id: i64,
    /// The surface whose tags these are (its name, as in set_end); left out in a system with one list of people,
    /// whose tags are the system's (set_people).
    #[serde(default)]
    pub(super) end: String,
    /// Which of that surface's tags the member carries from now on; [] is none of them.
    pub(super) tags: Vec<String>,
    pub(super) note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct MoveMember {
    pub(super) id: i64,
    /// The surface it goes to; site for the site itself.
    pub(super) end: String,
    pub(super) note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct DeleteMember {
    pub(super) id: i64,
    /// The account's own name (its email, or the name it signs in with), written out: it is deleted only when this
    /// is the account `id` names.
    pub(super) confirm: String,
    pub(super) note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct SetMemberStatus {
    pub(super) id: i64,
    /// active or disabled
    pub(super) status: String,
    pub(super) note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct SetSiteSettings {
    /// An import map object ({"imports": {...}}), or null for none. Leave out to keep it.
    #[serde(default, deserialize_with = "present")]
    pub(super) import_map: Option<Option<Value>>,
    /// Origins scripts may load from, like ["https://esm.sh"]; null for the default. Leave out to keep it.
    #[serde(default, deserialize_with = "present")]
    pub(super) script_origins: Option<Option<Value>>,
    /// The site's name, shown in page titles, the built-in pages and the admin; null for the default. Leave out to keep it.
    #[serde(default, deserialize_with = "present")]
    pub(super) name: Option<Option<Value>>,
    /// The site's languages, the default first: {"list": [{"code": "zh", "name": "Chinese"}, {"code": "en", "name": "English",
    /// "domain": "example.com"?, "fallback": []?}], "sync": true?}. null for a single-language site.
    #[serde(default, deserialize_with = "present")]
    pub(super) languages: Option<Option<Value>>,
    /// Template text per language, for `{{ "<text in the default language>"|t }}`: {"en": {"<that text>": "About us"}, "ja": {…}}. null to clear.
    #[serde(default, deserialize_with = "present")]
    pub(super) strings: Option<Option<Value>>,
    /// Site files kept but never served, like ["shop/config.json"]; null for none. Leave out to keep it.
    #[serde(default, deserialize_with = "present")]
    pub(super) held_back: Option<Option<Value>>,
    pub(super) note: String,
}

/// The site's front-end options as drafts see them (the draft if there is one), with each one's status.
pub(super) fn get_site_settings(conn: &Connection) -> Result<Value, String> {
    let get = |k: &str| -> Result<Value, String> {
        let target = Target::Setting(k.into());
        // One that was never set is not one that was taken away: the default holds.
        let status = if changes::has_setting(conn, k)? { changes::target_status(conn, &target)? } else { "unset" };
        Ok(json!({ "value": changes::setting(conn, k, true), "status": status }))
    };
    // What is held back is the list and every file a hold keeps until its un-hold goes live: all of them, so that a
    // list written from it un-holds only what it leaves out.
    let mut held_back = get(crate::site::HELD_BACK)?;
    held_back["value"] = json!(crate::site::held_list(conn, crate::site::Mode::Preview).ok_or("读不出哪些文件不对外。")?);
    Ok(json!({ "name": get("site_name")?, "languages": get("languages")?, "strings": get("strings")?,
        "import_map": get("import_map")?, "script_origins": get("script_origins")?, "held_back": held_back,
        "as_is": get(crate::site::AS_IS)?,
        "note": "status 是 unset 的没有设过，用的是默认值（value 为 null 时就是默认）。as_is 是原样包进来的前端（wrap_project）：键是端的名字，空名字是网站本身；它们的页面照原样发出去，不当模板读。" }))
}

pub(super) fn set_site_settings(conn: &Connection, actor: &Actor, a: SetSiteSettings) -> Result<Value, String> {
    let note = check_note(&a.note)?;
    let origin_ok = |o: &str| {
        let rest = o.strip_prefix("https://").or_else(|| o.strip_prefix("http://"));
        rest.is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_alphanumeric() || b".-:".contains(&b)))
    };
    let mut writes: Vec<(&str, Option<String>)> = vec![];
    if let Some(n) = a.name {
        match n.as_ref().map(|v| v.as_str().map(str::trim)) {
            Some(None) => return Err("name 要是一段文字，或者 null 恢复默认。".into()),
            None | Some(Some("")) => writes.push(("site_name", None)),
            Some(Some(n)) if n.chars().count() <= 60 => writes.push(("site_name", Some(json!(n).to_string()))),
            Some(Some(_)) => return Err("站点名称太长：最多 60 个字符。".into()),
        }
    }
    if let Some(l) = a.languages {
        match l {
            None | Some(Value::Null) => writes.push(("languages", None)),
            Some(v) => {
                let langs: crate::langs::Languages = serde_json::from_value(v.clone()).map_err(|e| format!("languages 的格式不对：{e}。要形如 {{\"list\": [{{\"code\": \"zh\", \"name\": \"中文\"}}, {{\"code\": \"en\", \"name\": \"English\"}}]}}。"))?;
                crate::langs::check(&langs)?;
                writes.push(("languages", Some(json!(langs).to_string())));
            }
        }
    }
    if let Some(s) = a.strings {
        match s {
            None | Some(Value::Null) => writes.push(("strings", None)),
            Some(Value::Object(o)) if o.values().all(|t| t.as_object().is_some_and(|t| t.values().all(Value::is_string))) => {
                writes.push(("strings", Some(Value::Object(o).to_string())))
            }
            Some(_) => return Err("strings 要形如 {\"en\": {\"关于我们\": \"About us\"}}。".into()),
        }
    }
    if let Some(m) = a.import_map {
        let m = m.unwrap_or(Value::Null);
        match m {
            Value::Null => writes.push(("import_map", None)),
            Value::Object(ref o) if o.get("imports").is_none_or(Value::is_object) && o.get("scopes").is_none_or(Value::is_object) => {
                writes.push(("import_map", Some(m.to_string())))
            }
            _ => return Err("import_map 要形如 {\"imports\": {\"react\": \"https://esm.sh/react@19\"}}。".into()),
        }
    }
    if let Some(l) = a.script_origins {
        match l.unwrap_or(Value::Null) {
            Value::Null => writes.push(("script_origins", None)),
            Value::Array(items) => {
                let mut list = vec![];
                for o in items {
                    let s = o.as_str().unwrap_or("").trim().trim_end_matches('/').to_string();
                    if !origin_ok(&s) {
                        return Err(format!("script_origins 里的 {o} 不是来源网址：要形如 https://esm.sh，不带路径。"));
                    }
                    list.push(s);
                }
                writes.push(("script_origins", Some(json!(list).to_string())));
            }
            _ => return Err("script_origins 要是一组网址，比如 [\"https://esm.sh\"]。".into()),
        }
    }
    if let Some(h) = a.held_back {
        let kept = match h.unwrap_or(Value::Null) {
            Value::Null => {
                writes.push((crate::site::HELD_BACK, None));
                vec![]
            }
            Value::Array(items) => {
                let mut list = vec![];
                for p in items {
                    let s = p.as_str().unwrap_or_default().trim().trim_start_matches('/');
                    crate::site::check_path(s)?;
                    list.push(s.to_string());
                }
                list.sort();
                list.dedup();
                writes.push((crate::site::HELD_BACK, Some(json!(list).to_string())));
                list
            }
            _ => return Err("held_back 要是一组站点文件路径，比如 [\"shop/config.json\"]。".into()),
        };
        // A file taken off the list is un-held (`site::UN_HELD`), a draft like the list: it opens the file's hold once
        // published, and nothing else does. One put back on the list is no longer un-held.
        let held = crate::site::held_list(conn, crate::site::Mode::Preview).ok_or("读不出现在哪些文件不对外：没有改。")?;
        let holds = crate::site::holds(conn)?;
        let now = changes::setting(conn, crate::site::UN_HELD, true);
        let mut un = now.as_object().cloned().unwrap_or_default();
        for p in held.iter().filter(|p| !kept.contains(*p)) {
            // A path on a list from before holds were kept gets hold 1 when the list goes live (`site::holds_land`).
            un.insert(p.clone(), holds.get(p).map_or(json!(1), |h| h["id"].clone()));
        }
        for p in &kept {
            if holds.get(p).is_some_and(|h| un.get(p) == Some(&h["id"])) {
                un.remove(p);
            }
        }
        if Value::Object(un.clone()) != now && !(now.is_null() && un.is_empty()) {
            writes.push((crate::site::UN_HELD, Some(Value::Object(un).to_string())));
        }
    }
    // Drafts like everything else: the live site changes only when a person publishes.
    for (k, v) in writes {
        let target = Target::Setting(k.into());
        match v {
            Some(v) => changes::save_draft(conn, actor, &target, &serde_json::from_str::<Value>(&v).map_err(|e| e.to_string())?, note)?,
            None if changes::target_status(conn, &target)? != "deleted" => changes::mark_deleted(conn, actor, &target, note)?,
            None => {}
        }
    }
    get_site_settings(conn)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct SetSiteNotes {
    pub(super) text: String,
    pub(super) note: String,
}

pub(super) fn list_views(conn: &Connection) -> Result<Value, String> {
    let fail = |e: crate::db::Error| format!("读取界面失败：{e}");
    let mut stmt = conn
        .prepare("SELECT name, published, draft, draft_deleted FROM views WHERE published IS NOT NULL OR draft IS NOT NULL ORDER BY name")
        .map_err(fail)?;
    let rows: Vec<(String, Option<String>, Option<String>, bool)> =
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).map_err(fail)?.collect::<Result<_, _>>().map_err(fail)?;
    let mut out = vec![];
    for (name, published, draft, deleting) in rows {
        let status = changes::status(published.is_some(), draft.is_some(), deleting);
        let json = draft.or(published).unwrap_or_default();
        let def: Value = serde_json::from_str(&json).map_err(|e| format!("界面“{name}”的定义已损坏：{e}"))?;
        out.push(json!({ "definition": def, "status": status }));
    }
    Ok(Value::Array(out))
}

pub(super) fn set_view(conn: &Connection, actor: &Actor, a: SetView) -> Result<Value, String> {
    let note = check_note(&a.note)?;
    let view = ViewDef {
        name: a.name,
        title: a.title,
        collection: a.collection,
        columns: a.columns,
        filters: a.filters,
        sort: a.sort,
        actions: a.actions,
        layout: a.layout,
        title_field: a.title_field,
        subtitle_field: a.subtitle_field,
        image_field: a.image_field,
        density: a.density,
        group_by: a.group_by,
    };
    let def = changes::effective_def(conn, &view.collection)?;
    check_view(&view, &def)?;
    let target = Target::View(view.name.clone());
    if changes::target_status(conn, &target)? == "deleting" {
        return Err(format!("界面“{}”正等待删除，不能修改：如要保留它，请先对 view:{} 调用 discard_draft 放弃删除。", view.name, view.name));
    }
    changes::save_draft(conn, actor, &target, &json!(view), note)?;
    Ok(json!({ "name": view.name, "status": changes::target_status(conn, &target)? }))
}

pub(super) fn delete_view(conn: &Connection, actor: &Actor, a: DeleteView) -> Result<Value, String> {
    let note = check_note(&a.note)?;
    let target = Target::parse(&format!("view:{}", a.name))?;
    if changes::target_status(conn, &target)? == "deleted" {
        return Err(format!("界面“{}”不存在或已删除，请先用 list_views 查看现有界面。", a.name));
    }
    changes::mark_deleted(conn, actor, &target, note)?;
    Ok(json!({ "name": a.name, "status": changes::target_status(conn, &target)? }))
}

pub(super) fn get_site_notes(conn: &Connection) -> Result<Value, String> {
    let row: Option<(Option<String>, Option<String>)> = conn
        .query_row("SELECT published, draft FROM notes WHERE id = 1", [], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()
        .map_err(|e| format!("读取站点说明失败：{e}"))?;
    let (published, draft) = row.unwrap_or_default();
    let status = if published.is_none() && draft.is_none() { "published" } else { changes::status(published.is_some(), draft.is_some(), false) };
    let text = match draft.or(published) {
        Some(json) => serde_json::from_str::<String>(&json).map_err(|e| format!("站点说明已损坏：{e}"))?,
        None => String::new(),
    };
    Ok(json!({ "text": text, "status": status }))
}

pub(super) fn set_site_notes(conn: &Connection, actor: &Actor, a: SetSiteNotes) -> Result<Value, String> {
    let note = check_note(&a.note)?;
    let n = a.text.chars().count();
    if n > MAX_NOTES {
        return Err(format!("站点说明太长：最多 {MAX_NOTES} 个字符，现在有 {n} 个，请缩短。"));
    }
    changes::save_draft(conn, actor, &Target::Notes, &json!(a.text), note)?;
    Ok(json!({ "status": changes::target_status(conn, &Target::Notes)? }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct SetPeople {
    /// What the people page is called (员工, 学员); "" puts the admin's own word back.
    pub(super) title: Option<String>,
    /// The tags a person of this system can carry, the whole list (["销售", "仓库"]).
    pub(super) tags: Option<Vec<String>>,
    /// What the tags are called on that page (岗位, 职责); "" puts the admin's own word back.
    pub(super) tags_title: Option<String>,
    pub(super) note: String,
}
