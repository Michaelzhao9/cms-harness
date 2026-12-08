//! Surfaces: the environment holds any number of them. The site at `/` is the first; every other one is a named folder
//! of site files (`teacher/…`, served under `/teacher/`) with a title and a rule for who may come in. The rule is
//! the kernel's: a page inside the folder never has to check for itself.
//!
//! The list lives in the drafted option `ends`, so making, changing and removing a surface are drafts like everything
//! else, and the live site changes only on a publish.

use crate::auth::Actor;
use crate::changes::{self, Target};
use crate::db::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// The drafted option holding the list.
pub const KEY: &str = "ends";

/// Who may open a surface when nothing else is said: anyone.
fn open_door() -> String {
    "public".into()
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct End {
    /// Its folder of site files and its address: `teacher` holds `teacher/…` and answers at `/teacher/`.
    pub name: String,
    pub title: String,
    /// Who may open its pages and call its functions: `public`, `members` (anyone logged in), or a condition on
    /// the member such as `member.kind == 'teacher'` (see `rules`).
    #[serde(default = "open_door")]
    pub enter: String,
    /// The tags its people can carry (`销售`, `仓库`): the kernel gives them no meaning, the surface's own functions
    /// read them off the member (`members::TAGS`). A surface that names some gets a People page in the admin.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// What its People page is called and what its tags are called there, as whoever built the surface named
    /// them (`Staff`, `Duties`); unset: the admin's own words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub people_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags_title: Option<String>,
    /// Whose accounts it takes: none, its own (the usual: a surface's people are its own, and an account of
    /// another surface is nobody here); or another surface's, when the same people use both (a members' area of
    /// the site takes the site's, `""`). One step only: a surface named here keeps accounts of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accounts: Option<String>,
    /// Visitors may make their own account here. Off unless said: a surface's accounts are handed out on its
    /// People page. (The site's own sign-up is `members::signup_enabled`.)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub signup: bool,
}

/// Whose accounts surface `name` takes (`""`: the site, which keeps its own), among `ends`: its own name, or the
/// surface it borrows from. A surface that is not there takes nobody's but its own.
pub fn accounts_in(ends: &[End], name: &str) -> String {
    ends.iter().find(|e| e.name == name).and_then(|e| e.accounts.clone()).unwrap_or_else(|| name.to_string())
}

/// Whose accounts the page or function at site path `rel` (no leading slash) takes, on the live site or the
/// drafts (`preview`): a member of any other surface is nobody there.
pub fn accounts_at(conn: &Connection, rel: &str, preview: bool) -> String {
    let ends = load(conn, preview);
    // Where a login goes back to comes with whatever follows the path: `shop?tab=1` is a page of `shop`.
    let rel = rel.split(['?', '#']).next().unwrap_or_default();
    // `/en/teacher/…` is `/teacher/…` in English: a language the site has in front of the path is not a folder.
    let first = rel.split('/').next().unwrap_or_default();
    let in_language = crate::langs::load(conn, preview).is_some_and(|l| l.list.iter().skip(1).any(|l| l.code == first));
    let rel = if in_language { rel[first.len()..].trim_start_matches('/') } else { rel };
    of(&ends, rel).map_or_else(String::new, |e| accounts_in(&ends, &e.name))
}

/// Whether visitors may make their own account among `owner`'s accounts (`""`: the site's).
pub fn signup_open(conn: &Connection, owner: &str) -> bool {
    signup_among(conn, owner, false)
}

/// `signup_open`, on the live site or the drafts (`preview`).
fn signup_among(conn: &Connection, owner: &str, preview: bool) -> bool {
    if owner.is_empty() {
        return crate::members::signup_enabled(conn, preview);
    }
    crate::members::login_enabled(conn, preview) && load(conn, preview).iter().any(|e| e.name == owner && e.signup)
}

/// Whether the built-in account pages offer signing up to someone on their way to `next` (as the page's address
/// has it, unchecked): whether the accounts that page takes are open to it, which is what the sign-up itself
/// asks (`web::members`). The site's own switch says nothing of a surface's accounts, nor a surface's of the site's.
pub fn signup_at(conn: &Connection, next: &str, preview: bool) -> bool {
    signup_among(conn, &accounts_at(conn, crate::pages::safe_next(next).trim_start_matches('/'), preview), preview)
}

/// An older environment had one list of accounts for every surface. At the upgrade each surface gets accounts of
/// its own wherever its people can be told apart: an account carrying the tags of exactly one surface becomes that
/// surface's, its number, sessions and records with it. A surface with no tags to tell its people by, or whose
/// tags some account carries together with another surface's (the same people use both, like teachers and
/// students), goes on taking the site's list (`accounts: ""`), so nobody is shut out; its people can be moved
/// later (`members::move_to`). Live and drafted alike, written straight into the option: it is how the site
/// already works, and nothing of it waits to be published.
pub fn split_old_list(conn: &Connection) -> Result<(), String> {
    let ends: Vec<End> = load(conn, false).into_iter().chain(load(conn, true)).collect();
    let rows: Vec<(i64, String)> = conn
        .prepare("SELECT id, data FROM members")
        .and_then(|mut q| q.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map(|rows| rows.flatten().collect()))
        .map_err(|e| e.to_string())?;
    let mut shared: std::collections::BTreeSet<String> = ends.iter().filter(|e| e.tags.is_empty()).map(|e| e.name.clone()).collect();
    let mut owned: Vec<(i64, String)> = vec![];
    for (id, data) in rows {
        let tags = crate::members::tags_of(&serde_json::from_str(&data).unwrap_or(Value::Null));
        let owners: std::collections::BTreeSet<String> = ends.iter().filter(|e| e.tags.iter().any(|t| tags.contains(t))).map(|e| e.name.clone()).collect();
        match owners.len() {
            0 => {}
            1 => owned.extend(owners.into_iter().map(|o| (id, o))),
            _ => shared.extend(owners),
        }
    }
    for (id, owner) in owned.into_iter().filter(|(_, o)| !shared.contains(o)) {
        conn.execute("UPDATE members SET surface = ?2 WHERE id = ?1", crate::db::params![id, owner]).map_err(|e| e.to_string())?;
    }
    for column in ["published", "draft"] {
        let kept: Option<String> = conn.query_row(&format!("SELECT {column} FROM options WHERE key = ?1"), [KEY], |r| r.get(0)).optional().map_err(|e| e.to_string())?.flatten();
        let Some(mut list) = kept.and_then(|text| serde_json::from_str::<Vec<End>>(&text).ok()) else { continue };
        for e in list.iter_mut().filter(|e| e.accounts.is_none() && shared.contains(&e.name)) {
            e.accounts = Some(String::new());
        }
        conn.execute(&format!("UPDATE options SET {column} = ?2 WHERE key = ?1"), crate::db::params![KEY, json!(list).to_string()]).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// A name the People page shows (the page's own, or what its tags are called): a few words, or none (`""` puts
/// the admin's own word back).
fn page_word(word: String) -> Result<Option<String>, String> {
    let word = word.trim().to_string();
    if word.chars().count() > 12 || crate::schema::unseen(&word) {
        return Err(format!("“{word}”不能用：人员页的名字和标签的叫法最多 12 个字，里面不能有看不见的字符。"));
    }
    Ok(Some(word).filter(|w| !w.is_empty()))
}

/// What `set` changes on a surface: each is left as it was when `None`.
#[derive(Default)]
pub struct Change {
    pub title: Option<String>,
    pub enter: Option<String>,
    pub tags: Option<Vec<String>>,
    pub people_title: Option<String>,
    pub tags_title: Option<String>,
    /// `""` gives the surface accounts of its own again.
    pub accounts: Option<String>,
    pub signup: Option<bool>,
}

/// The tags of a surface as they will be kept, or why one will not do. A tag is a short word: it is kept in a
/// list joined by `、`, so it holds none of what such a list is split on.
fn check_tags(tags: Vec<String>) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = vec![];
    for t in tags {
        let t = t.trim().to_string();
        if t.is_empty() || t.chars().count() > 20 || crate::schema::unseen(&t) || t.chars().any(|c| c.is_whitespace() || crate::members::TAG_BREAKS.contains(&c)) {
            return Err(format!("标签“{t}”不能用：标签是 1 到 20 个字的一个词，中间没有空格、顿号、逗号、分号、加号、斜杠和竖线。"));
        }
        if !out.contains(&t) {
            out.push(t);
        }
    }
    if out.len() > 20 {
        return Err("一个端最多 20 个标签。".into());
    }
    Ok(out)
}

/// What a surface answers someone at its door.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Door {
    Open,
    /// A visitor: log in first.
    Login,
    /// A member the door's condition does not let in.
    Refused,
}

/// Top-level paths the server or the site's own pages already answer on.
const TAKEN: [&str; 6] = ["admin", "api", "uploads", "mcp", "account", "sitemap"];

/// surfaces on subdomains: every live surface answers at its own name under the site's host (`teacher.example.com`), the site at
/// the host itself. `HC_END_SUBDOMAINS` decides when set, else what Settings → Address saved.
pub fn on_subdomains(app: &crate::App) -> bool {
    let ledger = app.ledger();
    match app.env_end_subdomains.get() {
        Some(on) => *on,
        // As this server last read it, never before the ledger's own last write (as `App::admin_address`).
        None => app.end_subdomains.last_or_wait(ledger.cache.writes(), || ledger.read_now().and_then(|ledger| saved_subdomains(&ledger)), || saved_subdomains(&ledger.read())).unwrap_or(false),
    }
}

/// What Settings → Address saved, in the ledger; `None` when it could not be read.
pub fn saved_subdomains(ledger: &Connection) -> Option<bool> {
    ledger.query_row("SELECT value FROM site_settings WHERE key = 'end_subdomains'", [], |r| r.get::<_, String>(0)).optional().ok().map(|v| v.as_deref() == Some("1"))
}

pub fn save_subdomains(ledger: &Connection, on: bool) -> Result<(), String> {
    let done = match on {
        true => ledger.execute("INSERT INTO site_settings(key, value) VALUES('end_subdomains', '1') ON CONFLICT(key) DO UPDATE SET value = '1'", []),
        false => ledger.execute("DELETE FROM site_settings WHERE key = 'end_subdomains'", []),
    };
    done.map(drop).map_err(|e| format!("保存网址设置失败：{e}"))
}

/// The host of an origin or a Host header, lowercase, without a default port. Here, not in the web layer: a wrap
/// asks it too, to tell an address on this site's own host from one elsewhere.
pub(crate) fn host_key(s: &str) -> String {
    let s = s.to_ascii_lowercase();
    let host = s.split_once("://").map_or(s.as_str(), |(_, h)| h);
    host.strip_suffix(":443").or_else(|| host.strip_suffix(":80")).unwrap_or(host).to_string()
}

/// The origin of surface `name` on its own subdomain: `https://teacher.example.com` beside `https://example.com`.
pub fn origin_of(app: &crate::App, name: &str) -> String {
    match app.origin.split_once("://") {
        Some((scheme, host)) => format!("{scheme}://{name}.{host}"),
        None => format!("http://{name}.{}", app.origin),
    }
}

/// Where surface `name` opens: its own subdomain under surfaces on subdomains, else its folder on the site.
pub fn url(app: &crate::App, name: &str) -> String {
    if on_subdomains(app) { format!("{}/", origin_of(app, name)) } else { format!("/{name}/") }
}

/// The surface of the live site, or of the drafts (`preview`).
// ponytail: read from the database on every site request, like the languages; keep them on the App behind the
// `ends` epoch if this ever shows up in a profile.
pub fn load(conn: &Connection, preview: bool) -> Vec<End> {
    let mut ends: Vec<End> = serde_json::from_value(changes::setting(conn, KEY, preview)).unwrap_or_default();
    // A system with one list of people (`systems::People::Shared`): every 端 that names no other takes the
    // system's accounts, the list with the empty name.
    if shared_people(conn) {
        // Its people are the system's: the tags they carry, and what the page and the tags are called, are one for
        // every 端 (`people`), whatever an 端 kept of its own from before.
        let people = people_from(conn, &ends);
        for e in ends.iter_mut().filter(|e| e.accounts.is_none()) {
            e.accounts = Some(String::new());
        }
        for e in ends.iter_mut() {
            e.tags = people.tags.clone();
            e.people_title = people.title.clone();
            e.tags_title = people.tags_title.clone();
        }
    }
    ends
}

/// The people of a system with one list of them (`shared_people`): what their page is called, the tags they can
/// carry, what those are called. Not a draft: like the accounts themselves, it holds as soon as it is set.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug, Default)]
pub struct People {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags_title: Option<String>,
}

const PEOPLE: &str = "people";

/// The system's people as set (`set_people`); before that, what its 端 had each set (`ends`, as stored): every tag
/// one of them named, the first names given.
fn people_from(conn: &Connection, ends: &[End]) -> People {
    let set: Option<String> = conn.query_row("SELECT value FROM site_settings WHERE key = ?1", [PEOPLE], |r| r.get(0)).optional().ok().flatten();
    if let Some(people) = set.and_then(|text| serde_json::from_str(&text).ok()) {
        return people;
    }
    let mut tags: Vec<String> = vec![];
    for t in ends.iter().flat_map(|e| e.tags.iter()) {
        if !tags.contains(t) {
            tags.push(t.clone());
        }
    }
    People { title: ends.iter().find_map(|e| e.people_title.clone()), tags, tags_title: ends.iter().find_map(|e| e.tags_title.clone()) }
}

/// The people of the system on `conn` (`People`); `None` for a system whose 端 keep people of their own.
pub fn people(conn: &Connection) -> Option<People> {
    shared_people(conn).then(|| {
        let stored: Vec<End> = serde_json::from_value(changes::setting(conn, KEY, true)).unwrap_or_default();
        people_from(conn, &stored)
    })
}

/// Makes the people of 端 `end`, the only 端 of the system on `conn`, the system's one list (`shared_people`): its
/// accounts become the list's, its tags and names the system's (`People`), and it keeps only its door. Left as it
/// is (each 端 its own people) when a rule of the system names an 端's accounts (`member.end`), which would then
/// mean nobody. Whether it was done.
pub fn share_people(conn: &Connection, end: &str) -> Result<bool, String> {
    let fail = |e: crate::db::Error| format!("把人员改成系统的一份名单失败：{e}");
    let named: i64 = conn.query_row("SELECT count(*) FROM collections WHERE coalesce(draft, '') LIKE '%member.end%' OR coalesce(published, '') LIKE '%member.end%'", [], |r| r.get(0)).map_err(fail)?;
    let ends: Vec<End> = serde_json::from_value(changes::setting(conn, KEY, true)).unwrap_or_default();
    if named > 0 || ends.len() != 1 || ends[0].name != end {
        return Ok(false);
    }
    let people = People { title: ends[0].people_title.clone(), tags: ends[0].tags.clone(), tags_title: ends[0].tags_title.clone() };
    conn.execute("UPDATE members SET surface = '' WHERE surface = ?1", [end]).map_err(fail)?;
    conn.execute("INSERT INTO site_settings(key, value) VALUES ('accounts', 'system') ON CONFLICT(key) DO UPDATE SET value = 'system'", []).map_err(fail)?;
    conn.execute("INSERT INTO site_settings(key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = ?2", crate::db::params![PEOPLE, json!(people).to_string()]).map_err(fail)?;
    // The 端 as stored, live and drafted: its door only.
    for column in ["published", "draft"] {
        let kept: Option<String> = conn.query_row(&format!("SELECT {column} FROM options WHERE key = ?1"), [KEY], |r| r.get(0)).optional().map_err(fail)?.flatten();
        let Some(mut list) = kept.and_then(|text| serde_json::from_str::<Vec<End>>(&text).ok()) else { continue };
        for e in list.iter_mut() {
            (e.tags, e.people_title, e.tags_title, e.accounts) = (vec![], None, None, None);
        }
        conn.execute(&format!("UPDATE options SET {column} = ?2 WHERE key = ?1"), crate::db::params![KEY, json!(list).to_string()]).map_err(fail)?;
    }
    Ok(true)
}

/// Sets what the system's people are called and which tags they can carry (`People`), at once. A tag taken away
/// stays on whoever carries it until changed (`set_member_tags`), as on an 端's.
pub fn set_people(conn: &Connection, title: Option<String>, tags: Option<Vec<String>>, tags_title: Option<String>) -> Result<Value, String> {
    let mut people = people(conn).ok_or("这个系统的每个端各有自己的人员：标签和人员页的名字在端上设（set_end 的 tags、people_title、tags_title）。")?;
    if let Some(t) = title {
        people.title = page_word(t)?;
    }
    if let Some(t) = tags {
        people.tags = check_tags(t)?;
    }
    if let Some(t) = tags_title {
        people.tags_title = page_word(t)?;
    }
    if !people.tags.is_empty() && !crate::members::login_enabled(conn, true) {
        return Err("有人员标签就要有会员账号：先用 set_member_login 打开会员登录。".into());
    }
    let text = json!(people).to_string();
    conn.execute("INSERT INTO site_settings(key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = ?2", crate::db::params![PEOPLE, text]).map_err(|e| format!("保存人员设置失败：{e}"))?;
    Ok(json!(people))
}

/// Whether the system on `conn` keeps one list of people for all its 端 (`systems::People::Shared`).
pub fn shared_people(conn: &Connection) -> bool {
    conn.query_row("SELECT value FROM site_settings WHERE key = 'accounts'", [], |r| r.get::<_, String>(0)).is_ok_and(|v| v == "system")
}

/// The live 端 called `name` and the system it belongs to, in whichever system has it: an 端's name is one across
/// the environment (`taken_elsewhere`).
/// Each system's list as that system last read it (`System::ends`), so a request costs no query for it; while
/// every reader of a system is out, as last read however long ago: no request waits for a busy system.
pub fn find(app: &crate::App, name: &str) -> Option<(std::sync::Arc<crate::System>, End)> {
    if name.is_empty() {
        return None;
    }
    app.systems().into_iter().find_map(|sys| {
        let live = sys.ends.last_or_wait(sys.cache.writes(), || sys.read_now().map(|c| load(&c, false)), || Some(load(&sys.read(), false))).unwrap_or_default();
        let found = live.into_iter().find(|e| e.name == name);
        found.map(|e| (sys, e))
    })
}

/// Why `name` cannot be an 端 of system `here`: another system has an 端 of that name, live or drafted.
/// Asked while `here`'s writer is held: the others are read on their readers.
pub fn taken_elsewhere(app: &crate::App, here: &str, name: &str) -> Result<(), String> {
    for sys in app.systems().into_iter().filter(|s| s.name != here) {
        let conn = sys.read();
        if load(&conn, false).iter().chain(load(&conn, true).iter()).any(|e| e.name == name) {
            return Err(format!("系统“{}”里已经有叫“{name}”的端了：端的名字在整个环境里只能用一次，换一个名字。", sys.name));
        }
    }
    Ok(())
}

/// The surface a site path (without its leading slash) is in, when it is in one. Read as the routes read a request:
/// `/%74eacher/…` is `/teacher/…`.
pub fn of<'a>(ends: &'a [End], rel: &str) -> Option<&'a End> {
    let first = crate::routes::decode(rel.split('/').next().unwrap_or_default());
    ends.iter().find(|e| e.name == first)
}

/// Whether a live path is inside a surface that is not open to everyone.
pub fn closed(ends: &[End], rel: &str) -> bool {
    of(ends, rel).is_some_and(|e| e.enter != "public")
}

/// What `member` (as `members::member_json` gives them; none: a visitor) meets at a live path. A condition is
/// only ever asked of a member: `member.kind == null` and `1 == 1` are true of nobody at all, and a visitor
/// still goes to log in. A condition that cannot be judged keeps the door shut.
pub fn door(conn: &Connection, ends: &[End], rel: &str, member: Option<&Value>) -> Door {
    let Some(end) = of(ends, rel).filter(|e| e.enter != "public") else { return Door::Open };
    let Some(member) = member else { return Door::Login };
    match crate::rules::member_allows(conn, &end.enter, Some(member)) {
        Ok(true) => Door::Open,
        _ => Door::Refused,
    }
}

fn check_name(conn: &Connection, name: &str) -> Result<(), String> {
    if !crate::schema::valid_name(name) {
        return Err(format!("端的名字（name）“{name}”不合法：它也是网址里的一段，只能用小写字母开头，后接小写字母、数字或下划线，最长 40 个字符。"));
    }
    if TAKEN.contains(&name) {
        return Err(format!("端的名字（name）不能是“{name}”：这个网址已经另有用处。"));
    }
    if crate::langs::load(conn, true).is_some_and(|l| l.list.iter().any(|l| l.code == name)) {
        return Err(format!("端的名字（name）不能是“{name}”：它是网站的一种语言，/{name}/ 已经是那种语言的网址。"));
    }
    Ok(())
}

fn save(conn: &Connection, actor: &Actor, ends: &[End], note: &str) -> Result<(), String> {
    let target = Target::Setting(KEY.into());
    // The system's people are kept once (`people`), not on each 端 that `load` laid them on.
    let mut ends = ends.to_vec();
    if let Some(people) = people(conn) {
        for e in ends.iter_mut() {
            (e.tags, e.people_title, e.tags_title) = (vec![], None, None);
            e.accounts = e.accounts.take().filter(|a| !a.is_empty());
        }
        // Kept once on the system before its 端 forget theirs.
        let set: bool = conn.query_row("SELECT count(*) FROM site_settings WHERE key = ?1", [PEOPLE], |r| r.get::<_, i64>(0)).map(|n| n > 0).unwrap_or(false);
        if !set {
            conn.execute("INSERT INTO site_settings(key, value) VALUES (?1, ?2)", crate::db::params![PEOPLE, json!(people).to_string()]).map_err(|e| format!("保存人员设置失败：{e}"))?;
        }
    }
    let ends = ends.as_slice();
    if !ends.is_empty() {
        changes::save_draft(conn, actor, &target, &json!(ends), note)
    } else if changes::target_status(conn, &target)? != "deleted" {
        changes::mark_deleted(conn, actor, &target, note)
    } else {
        Ok(())
    }
}

/// The site files of a surface (`name` empty: the site itself, everything outside the others' folders), drafts
/// included: (how many there are, whether any has a change waiting to be published).
fn files(conn: &Connection, name: &str, others: &[End]) -> Result<(i64, bool), String> {
    let fail = |e: crate::db::Error| format!("读取站点文件失败：{e}");
    let mut stmt = conn.prepare("SELECT path, draft IS NOT NULL OR draft_deleted <> 0, draft_deleted FROM site_files WHERE draft IS NOT NULL OR published IS NOT NULL").map_err(fail)?;
    let rows: Vec<(String, bool, bool)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(fail)?.collect::<Result<_, _>>().map_err(fail)?;
    let mine = |path: &str| match name {
        // The back end's folder is no 端's, the site's neither.
        _ if crate::site::is_server_path(path) => false,
        "" => of(others, path).is_none(),
        n => path.strip_prefix(n).is_some_and(|rest| rest.starts_with('/')),
    };
    let own: Vec<&(String, bool, bool)> = rows.iter().filter(|(p, _, _)| mine(p)).collect();
    Ok((own.iter().filter(|(_, _, deleting)| !deleting).count() as i64, own.iter().any(|(_, pending, _)| *pending)))
}

/// Why a system other than `site` has no site of its own: only `site` answers `/`, the rest answer under their 端.
pub fn no_root(system: &str) -> String {
    format!("系统“{system}”没有“网站本身”这个端：只有系统 site 回答网址 /，别的系统只有有名字的端。页面和函数写在端的文件夹里（<端>/index.html、<端>/_fn/…）；还没有端就先用 set_end 建一个。")
}

/// Whether `paths` may be written in system `system`: anywhere in `site`; elsewhere only inside a folder of one of
/// its 端, drafted or live (a file outside them would be served to nobody), or in its back end's folder
/// (`site::SERVER_DIR`), which every system has.
pub fn check_inside(system: &str, conn: &Connection, paths: &[String]) -> Result<(), String> {
    if system == crate::systems::SITE {
        return Ok(());
    }
    let ends: Vec<String> = load(conn, true).into_iter().chain(load(conn, false)).map(|e| e.name).collect();
    let inside = |p: &str| crate::site::is_server_path(p) || p.split_once('/').is_some_and(|(first, rest)| !rest.is_empty() && ends.iter().any(|e| e == first));
    match paths.iter().find(|p| !inside(p)) {
        Some(p) => Err(format!("“{p}”不在任何端的文件夹里：{}", no_root(system))),
        None => Ok(()),
    }
}

/// Every surface with its address, who may enter, how far along it is and how many files it holds; the site first
/// when there is one (`root`: system `site` alone has one).
pub fn list(conn: &Connection, site_name: &str, at: &dyn Fn(&str) -> String, root: bool) -> Result<Value, String> {
    let (live, now) = (load(conn, false), load(conn, true));
    let mut out = vec![];
    if root {
        let (n, pending) = files(conn, "", &now)?;
        out.push(json!({ "name": "", "title": site_name, "path": "/", "enter": "public", "status": "published", "files": n, "pending": pending }));
    }
    for e in &now {
        let status = match live.iter().find(|l| l.name == e.name) {
            None => "draft",
            Some(l) if l != e => "changed",
            Some(_) => "published",
        };
        let (n, pending) = files(conn, &e.name, &now)?;
        out.push(json!({ "name": e.name, "title": e.title, "path": format!("/{}/", e.name), "url": at(&e.name), "enter": e.enter, "tags": e.tags, "people_title": e.people_title, "tags_title": e.tags_title,
            "accounts": e.accounts, "signup": e.signup, "status": status, "files": n, "pending": pending || status != "published" }));
    }
    for e in live.iter().filter(|l| !now.iter().any(|e| e.name == l.name)) {
        let (n, _) = files(conn, &e.name, &live)?;
        out.push(json!({ "name": e.name, "title": e.title, "path": format!("/{}/", e.name), "url": at(&e.name), "enter": e.enter, "status": "deleting", "files": n, "pending": true }));
    }
    Ok(Value::Array(out))
}

/// Makes a surface or changes one: a draft.
pub fn set(conn: &Connection, actor: &Actor, name: &str, change: Change, note: &str) -> Result<Value, String> {
    let Change { title, enter, tags, people_title, tags_title, accounts, signup } = change;
    check_name(conn, name)?;
    if shared_people(conn) && (tags.is_some() || people_title.is_some() || tags_title.is_some() || accounts.is_some()) {
        return Err("这个系统只有一份人员名单，所有端共用：人员的标签和人员页的名字是整个系统的，用 set_people 设；端只管谁能进（enter）和能不能自己注册（signup）。".into());
    }
    let mut ends = load(conn, true);
    let title = title.map(|t| t.trim().to_string());
    if title.as_deref().is_some_and(|t| t.is_empty() || t.chars().count() > 40 || crate::schema::unseen(t)) {
        return Err("端的标题（title）要是 1 到 40 个字，里面不能有看不见的字符。".into());
    }
    let at = match ends.iter().position(|e| e.name == name) {
        Some(i) => i,
        None => {
            let title = title.clone().ok_or_else(|| format!("新建端“{name}”要给它一个标题（title），比如“老师端”。"))?;
            // A surface that was removed left its accounts where they were: nobody's way in while it is gone, and
            // everybody's way in again under a new surface of its name. The name is given out once none of them
            // can sign in: turned off, they are on the new surface's People page to see, and to turn on again.
            // (A surface still live, its removal only drafted, is put back with the accounts it has.)
            if !load(conn, false).iter().any(|e| e.name == name) {
                let left: i64 = conn.query_row("SELECT count(*) FROM members WHERE surface = ?1 AND status = 'active'", [name], |r| r.get(0)).map_err(|e| format!("读取数据库失败：{e}"))?;
                if left > 0 {
                    return Err(format!(
                        "以前有过一个叫“{name}”的端，它的 {left} 个账号还在、还能登录：新的端用这个名字，这些人就都能进来。换一个名字；或者先把这些账号停用（list_members 的 end 写 {name} 能看到它们，set_member_status 停用），再用这个名字。"
                    ));
                }
            }
            ends.push(End { name: name.into(), title, enter: open_door(), tags: vec![], people_title: None, tags_title: None, accounts: None, signup: false });
            ends.len() - 1
        }
    };
    if let Some(t) = title {
        ends[at].title = t;
    }
    if let Some(e) = enter {
        let e = e.trim().to_string();
        crate::rules::check_member(conn, &e).map_err(|why| format!("端的进门条件（enter）“{e}”写得不对：{why}"))?;
        ends[at].enter = e;
    }
    if let Some(t) = tags {
        // A tag says what someone does on this surface; whose people they are is the account's own (`Member::surface`).
        ends[at].tags = check_tags(t)?;
    }
    if let Some(from) = accounts.map(|a| a.trim().to_string()) {
        ends[at].accounts = match from.as_str() {
            f if f == name => None,
            "" | "site" | "网站" => Some(String::new()),
            f => {
                let other = ends.iter().find(|e| e.name == f).ok_or_else(|| format!("没有叫“{f}”的端：accounts 写另一个端的名字，网站本身写 site。"))?;
                if other.accounts.is_some() {
                    return Err(format!("“{f}”自己用的是别的端的账号：accounts 要写一个有自己账号的端。"));
                }
                Some(f.to_string())
            }
        };
        // A surface whose accounts another takes keeps its own.
        if ends[at].accounts.is_some() && ends.iter().any(|e| e.accounts.as_deref() == Some(name)) {
            return Err("别的端在用这个端的账号，它自己就不能再用别处的账号。".into());
        }
    }
    if let Some(on) = signup {
        ends[at].signup = on;
    }
    if let Some(t) = people_title {
        ends[at].people_title = page_word(t)?;
    }
    if let Some(t) = tags_title {
        ends[at].tags_title = page_word(t)?;
    }
    if (ends[at].enter != "public" || !ends[at].tags.is_empty()) && !crate::members::login_enabled(conn, true) {
        return Err("不是所有人都能进的端、有人员标签的端要先有会员账号：先用 set_member_login 打开会员登录。".into());
    }
    save(conn, actor, &ends, note)?;
    let all = list(conn, "", &|n| format!("/{n}/"), false)?;
    Ok(all.as_array().into_iter().flatten().find(|e| e["name"] == name).cloned().unwrap_or(Value::Null))
}

/// Removes a surface and, with it, every file in its folder: drafts, gone once published. Taking only the door away
/// would leave a members' pages open to everyone.
pub fn delete(conn: &Connection, actor: &Actor, name: &str, note: &str) -> Result<Value, String> {
    let mut ends = load(conn, true);
    let Some(at) = ends.iter().position(|e| e.name == name) else {
        let known: Vec<&str> = ends.iter().map(|e| e.name.as_str()).collect();
        return Err(format!("没有叫“{name}”的端。现有的端：{}。", if known.is_empty() { "只有网站本身".to_string() } else { known.join("、") }));
    };
    // Its accounts stay when it goes (nobody's accounts are deleted), and a surface that takes them would go on
    // letting those people in, with no People page left on which to turn one of them off.
    if let Some(other) = ends.iter().find(|e| e.accounts.as_deref() == Some(name)) {
        return Err(format!("“{0}”用的是“{name}”的账号：删掉“{name}”，“{0}”的人还照常登录，却没有地方管他们的账号了。先让“{0}”改用自己的账号或别的端的（set_end 的 accounts），再删“{name}”。", other.name));
    }
    ends.remove(at);
    let fail = |e: crate::db::Error| format!("读取站点文件失败：{e}");
    let mut stmt = conn
        .prepare("SELECT path FROM site_files WHERE path LIKE ?1 ESCAPE '\\' AND draft_deleted = 0 AND (draft IS NOT NULL OR published IS NOT NULL) ORDER BY path")
        .map_err(fail)?;
    // `_` is a wildcard to LIKE and a legal character of a name.
    let like = format!("{}/%", name.replace('_', "\\_"));
    let paths: Vec<String> = stmt.query_map([like], |r| r.get(0)).map_err(fail)?.collect::<Result<_, _>>().map_err(fail)?;
    for p in &paths {
        changes::mark_deleted(conn, actor, &Target::File(p.clone()), note)?;
    }
    // Its project's own server (`node`), kept beside the back end: left behind, a later 端 of this name would run it.
    let server = crate::node::bundle_path(name);
    if crate::site::exists(conn, crate::site::Mode::Preview, &server) {
        changes::mark_deleted(conn, actor, &Target::File(server), note)?;
    }
    // What a wrap said of it goes with it: left behind, a later 端 of this name would start as one wrapped as it came.
    let said = changes::setting(conn, crate::site::AS_IS, true);
    if let Some(mut all) = said.as_object().filter(|o| o.contains_key(name)).cloned() {
        all.remove(name);
        let target = Target::Setting(crate::site::AS_IS.into());
        // Left saying what is live already (nothing, when the wrap was never published): no draft, not one that
        // changes nothing and still waits to be published.
        let live = changes::setting(conn, crate::site::AS_IS, false);
        match live.as_object().map_or(all.is_empty(), |now| *now == all) {
            true => changes::discard_in(conn, &target)?,
            false => changes::save_draft(conn, actor, &target, &Value::Object(all), note)?,
        }
    }
    save(conn, actor, &ends, note)?;
    Ok(json!({ "name": name, "files": paths.len(), "status": "deleting" }))
}
