//! How the back office is divided. Its accounts are three roles, each managing the next: the top admin (the
//! account that made the environment), admins, and editors. An admin or an editor may be given surfaces: they
//! are then shown those and the content their pages use, and are offered nothing of the rest.
//!
//! What is theirs follows from the site's own files: a file is of the surface whose folder it is in, and a
//! collection is within reach when a file of one of their surfaces uses it.
//!
//! For an admin this is what the back office shows and offers, not a wall around data. An admin writes the
//! templates and the server functions of their surfaces, and a template or a function can read any collection:
//! making someone an admin is trusting them with that. The wall is the editor's role, which writes no template,
//! no function and no structure (`auth::role_scopes`), so an editor with surfaces reaches only what the pages of
//! those surfaces already use, and is not told that anything else is there.

use crate::auth::{Actor, Scope};
use crate::changes::Target;
use crate::db::{Connection, OptionalExtension};
use std::collections::BTreeSet;

/// What a scoped actor is told about something outside their surfaces: the same as when a thing does not exist.
pub const NOT_THEIRS: &str = "这件事不在你管理的范围里：需要的话请找最高管理员。";

/// The site's text files as the preview sees them (drafts over live ones): what the site is made of.
pub fn site_texts(conn: &Connection) -> Vec<(String, String)> {
    let Ok(mut stmt) = conn.prepare("SELECT path, coalesce(draft, published) FROM site_files WHERE draft_deleted = 0") else { return vec![] };
    stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)))
        .map(|rows| {
            rows.filter_map(|r| r.ok())
                .filter(|(p, _)| !crate::site::is_binary(p))
                .map(|(p, j)| (p, j.and_then(|j| serde_json::from_str::<String>(&j).ok()).unwrap_or_default()))
                .collect()
        })
        .unwrap_or_default()
}

/// Whether the site shows a collection anywhere: a site file names it (`collection("news")`, `record('news', …)`,
/// a form posting to `/news/new`, a link under `/news/`) or lives under `news/` (its record pages). `texts` may be
/// one surface's files, their paths taken relative to its folder.
pub fn site_uses(texts: &[(String, String)], name: &str) -> bool {
    let quoted = [format!("\"{name}\""), format!("'{name}'"), format!("/{name}/"), format!("/{name}\""), format!("/{name}'")];
    texts.iter().any(|(path, text)| path.starts_with(&format!("{name}/")) || { let text = besides_our_own(text); quoted.iter().any(|q| text.contains(q.as_str())) })
}

/// The harness's own addresses a page may call or link to: the accounts' API, the built-in account pages, its own
/// files. Naming one is not using a collection that carries the same word: a page that signs people in at
/// `/api/v1/members/login` says nothing of a collection called `members`, nor of one called `login`. (The content
/// API is not among them: `/api/v1/content/news` does read `news`.)
const OUR_OWN: [&str; 4] = ["/api/v1/members", "/api/v1/assistant", "/account/", "/_hc/"];

/// A file's text without the harness's own addresses in it, each taken out whole, to the end of its path.
fn besides_our_own(text: &str) -> std::borrow::Cow<'_, str> {
    if !OUR_OWN.iter().any(|own| text.contains(own)) {
        return text.into();
    }
    let (mut out, mut rest) = (String::with_capacity(text.len()), text);
    while let Some((at, own)) = OUR_OWN.iter().filter_map(|own| rest.find(own).map(|at| (at, own))).min_by_key(|(at, _)| *at) {
        out.push_str(&rest[..at]);
        let after = &rest[at + own.len()..];
        rest = &after[after.find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '/' | '_' | '-' | '.'))).unwrap_or(after.len())..];
    }
    out.push_str(rest);
    out.into()
}

/// Every surface there is, drafted or live, by name; the site itself is not among them (its name is empty).
pub fn surfaces(conn: &Connection) -> Vec<String> {
    let mut all: Vec<String> = crate::ends::load(conn, true).into_iter().chain(crate::ends::load(conn, false)).map(|e| e.name).collect();
    all.sort();
    all.dedup();
    all
}

/// Which surface a site file is in: the one whose folder it is under, else the site itself (the empty name).
pub fn surface_of<'a>(all: &'a [String], path: &str) -> &'a str {
    let path = path.trim_start_matches('/');
    let first = path.split('/').next().unwrap_or_default();
    all.iter().find(|n| n.as_str() == first && path.len() > first.len()).map_or("", String::as_str)
}

/// A file's path inside its surface's folder.
pub fn inside<'a>(surface: &str, path: &'a str) -> &'a str {
    if surface.is_empty() { path } else { path.get(surface.len() + 1..).unwrap_or_default() }
}

/// What a scoped actor may see and manage.
pub struct Reach {
    /// The surfaces they were given, by name (the site itself is the empty name).
    ends: Vec<String>,
    /// Every surface there is, to tell whose folder a file is in.
    all: Vec<String>,
    /// The collections their surfaces' files use; for an admin also those no surface's file uses yet.
    collections: BTreeSet<String>,
    /// Whether they are an admin: one who changes templates, functions and structure inside their surfaces.
    builds: bool,
    /// The site's languages other than its first, as drafted (what the preview and a check read): an address
    /// may begin with one (`/en/…`), and what follows is the address itself.
    langs: Vec<String>,
}

impl Reach {
    /// `None` for an actor who has the whole environment: nothing is checked for them.
    pub fn of(conn: &Connection, actor: &Actor) -> Option<Reach> {
        let ends = actor.ends.clone()?;
        let all = surfaces(conn);
        let builds = actor.can(Scope::Structure);
        // Every surface's files, by surface, with the path as that surface has it.
        let mut texts: std::collections::BTreeMap<String, Vec<(String, String)>> = Default::default();
        for (path, text) in site_texts(conn) {
            let surface = surface_of(&all, &path);
            texts.entry(surface.to_string()).or_default().push((inside(surface, &path).to_string(), text));
        }
        let names: Vec<String> = conn
            .prepare("SELECT name FROM collections WHERE deleted = 0 OR draft IS NOT NULL")
            .and_then(|mut q| q.query_map([], |r| r.get(0)).map(|rows| rows.flatten().collect()))
            .unwrap_or_default();
        // A collection is theirs when a file of one of their surfaces uses it. One that no file of any surface
        // uses belongs to no surface yet: every admin has it, so that the collection an admin has just made does
        // not vanish from its maker before a page uses it. It becomes a surface's with the first file that uses
        // it. An editor is never shown one: nothing of theirs uses it. Nor is an admin who has no surface at all.
        let mine = |n: &str| ends.iter().any(|e| texts.get(e).is_some_and(|t| site_uses(t, n)));
        let nobodys = |n: &str| builds && !ends.is_empty() && !texts.values().any(|t| site_uses(t, n));
        let collections = names.into_iter().filter(|n| mine(n) || nobodys(n)).collect();
        let langs = crate::langs::load(conn, true).into_iter().flat_map(|l| l.list.into_iter().skip(1).map(|l| l.code)).collect();
        Some(Reach { ends, all, collections, langs, builds })
    }

    pub fn end(&self, name: &str) -> bool {
        self.ends.iter().any(|e| e == name)
    }

    /// Whether they are an admin, who builds inside their surfaces, and not an editor.
    pub fn builds(&self) -> bool {
        self.builds
    }

    /// A surface of theirs that is there: the site, or one that has been made. Making a surface and removing one
    /// are for those who have the whole environment.
    pub fn owns(&self, name: &str) -> bool {
        self.end(name) && (name.is_empty() || self.all.iter().any(|a| a == name))
    }

    /// The surfaces are kept as one list (`ends`), drafted and published as one thing. For an admin it is theirs
    /// to publish, or to drop the draft of, when every surface that differs between the draft and what is live is
    /// one of theirs; a draft that also carries another surface's change waits for whoever has that surface.
    fn surfaces_changed(&self, conn: &Connection) -> bool {
        let (draft, live) = (crate::ends::load(conn, true), crate::ends::load(conn, false));
        let differs = |name: &String| draft.iter().find(|e| e.name == *name) != live.iter().find(|e| e.name == *name);
        let mut changed = draft.iter().chain(&live).map(|e| &e.name).filter(|n| differs(n)).peekable();
        self.builds && changed.peek().is_some() && changed.all(|n| self.owns(n))
    }

    /// The surfaces they were given, as named when given.
    pub fn ends(&self) -> &[String] {
        &self.ends
    }

    /// A site file, by the folder it is in.
    pub fn file(&self, path: &str) -> bool {
        self.end(surface_of(&self.all, path))
    }

    /// An address without the language it begins with, as the site reads it (`pages::Visit::respond`): `/en/x`
    /// is `/x` in English, and the surface is whatever `x` is under.
    pub fn plain<'a>(&self, path: &'a str) -> &'a str {
        let rel = path.trim_start_matches('/');
        let first = rel.split('/').next().unwrap_or_default();
        if self.langs.iter().any(|code| code == first) { rel[first.len()..].trim_start_matches('/') } else { rel }
    }

    /// The surface an address is in: the one its first folder names, else the site itself.
    fn surface(&self, path: &str) -> &str {
        let first = crate::routes::decode(self.plain(path).split('/').next().unwrap_or_default());
        self.all.iter().find(|n| **n == first).map_or("", String::as_str)
    }

    /// A page of the site, by its address: under a surface's name it is that surface's, else the site's own.
    pub fn page(&self, path: &str) -> bool {
        self.end(self.surface(path))
    }

    /// Whether an address is in no surface's folder: the site's own files, which every surface's pages may load.
    pub fn in_no_surface(&self, path: &str) -> bool {
        self.surface(path).is_empty()
    }

    /// An address the preview or a check is asked for: a page of theirs, or a link by a record's number
    /// (`/_r/<id>`, which answers with where that record's page is) to a record of theirs.
    pub fn address(&self, conn: &Connection, path: &str) -> bool {
        match self.plain(path).trim_end_matches('/').split('/').collect::<Vec<_>>().as_slice() {
            ["_r", id] => id.parse().is_ok_and(|id| self.record(conn, id)),
            _ => self.page(path),
        }
    }

    /// Where their first surface opens, for a page that has to show one of theirs.
    pub fn first_page(&self) -> String {
        match self.ends.iter().find(|e| e.is_empty() || self.all.contains(e)) {
            Some(name) if !name.is_empty() => format!("/{name}/"),
            _ => "/".into(),
        }
    }

    pub fn collection(&self, name: &str) -> bool {
        self.collections.contains(name)
    }

    /// A request to publish, when everything it would publish is within reach.
    pub fn request(&self, conn: &Connection, targets: &[String]) -> bool {
        !targets.is_empty() && targets.iter().all(|t| self.named(conn, t))
    }

    pub fn record(&self, conn: &Connection, id: i64) -> bool {
        conn.query_row("SELECT collection FROM records WHERE id = ?1", [id], |r| r.get::<_, String>(0)).optional().ok().flatten().is_some_and(|c| self.collection(&c))
    }

    /// A screen, by the collection it shows.
    pub fn view(&self, conn: &Connection, name: &str) -> bool {
        conn.query_row("SELECT coalesce(draft, published) FROM views WHERE name = ?1", [name], |r| r.get::<_, Option<String>>(0))
            .optional()
            .ok()
            .flatten()
            .flatten()
            .and_then(|json| serde_json::from_str::<serde_json::Value>(&json).ok())
            .is_some_and(|def| def["collection"].as_str().is_some_and(|c| self.collection(c)))
    }

    /// Something that is drafted and published. The site's notes and its settings belong to the whole environment,
    /// but for the list of surfaces while only theirs differ in it (`surfaces_changed`).
    pub fn target(&self, conn: &Connection, target: &Target) -> bool {
        match target {
            Target::Setting(key) if key == crate::ends::KEY => self.surfaces_changed(conn),
            Target::Collection(name) => self.collection(name),
            Target::Record(id) => self.record(conn, *id),
            Target::View(name) => self.view(conn, name),
            Target::File(path) => self.file(path),
            Target::Notes | Target::Setting(_) => false,
        }
    }

    /// A target as publishing names it, `records:<collection>` among them.
    pub fn named(&self, conn: &Connection, target: &str) -> bool {
        match target.strip_prefix("records:") {
            Some(collection) => self.collection(collection),
            None => Target::parse(target).is_ok_and(|t| self.target(conn, &t)),
        }
    }

    /// Something as it was published, for its history and for taking a release back: as `named`, but never a
    /// setting. A setting is one document for many surfaces, and an older one would bring back what the others had.
    pub fn kept(&self, conn: &Connection, target: &str) -> bool {
        !target.starts_with("setting:") && self.named(conn, target)
    }

    /// A release, when everything it changed is within reach: one that also changed something else is not theirs
    /// to see or to take back.
    pub fn release(&self, conn: &Connection, id: i64) -> bool {
        let targets: Vec<String> =
            conn.prepare("SELECT target FROM versions WHERE release_id = ?1").and_then(|mut q| q.query_map([id], |r| r.get(0)).map(|rows| rows.flatten().collect())).unwrap_or_default();
        !targets.is_empty() && targets.iter().all(|t| self.kept(conn, t))
    }
}

/// The surfaces an admin's row gives them: `None` for the whole environment. Anything that is not a list of names
/// is read as no surface at all, never as all of them.
pub fn parse(ends: Option<String>) -> Option<Vec<String>> {
    ends.map(|json| serde_json::from_str::<Vec<String>>(&json).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_in_the_surface_whose_folder_it_is_under() {
        let all = vec!["student".to_string(), "teacher".to_string()];
        assert_eq!(surface_of(&all, "teacher/index.html"), "teacher");
        assert_eq!(surface_of(&all, "/teacher/_fn/grade.js"), "teacher");
        // A file that only starts like a surface's name, and the surface's name alone, are the site's.
        assert_eq!(surface_of(&all, "teachers.html"), "");
        assert_eq!(surface_of(&all, "teacher"), "");
        assert_eq!(surface_of(&all, "index.html"), "");
        assert_eq!((inside("teacher", "teacher/index.html"), inside("", "index.html")), ("index.html", "index.html"));
    }

    #[test]
    fn calling_the_harness_own_addresses_is_not_using_a_collection() {
        let files = |text: &str| vec![("app.js".to_string(), text.to_string())];
        // A page that signs people in, on a site that also has a collection called `members` (a band's players):
        // the sign-in is not a use of it, nor of a collection called `login`.
        let door = files("await fetch('/api/v1/members/login', { method: 'POST' }); fetch(\"/api/v1/members/logout\")");
        assert!(!site_uses(&door, "members"));
        assert!(!site_uses(&door, "login") && !site_uses(&door, "logout"));
        // The built-in account pages and the harness's own files, likewise.
        let links = files("<a href=\"/account/login\">登录</a> <script src='/_hc/members'></script>");
        assert!(!site_uses(&links, "login") && !site_uses(&links, "account") && !site_uses(&links, "members"));
        // What does use a collection still does: its name, a link to its pages, the content API, also beside a
        // call of the harness's own.
        assert!(site_uses(&files("{% for m in collection(\"members\") %}"), "members"));
        assert!(site_uses(&files("<a href=\"/members/li-lei\">"), "members"));
        assert!(site_uses(&files("fetch('/api/v1/content/members')"), "members"));
        assert!(site_uses(&files("fetch('/api/v1/members/me'); location = '/members/'"), "members"));
    }

    #[test]
    fn a_row_that_is_not_a_list_gives_no_surface() {
        assert_eq!(parse(None), None, "no word about surfaces: the whole environment");
        assert_eq!(parse(Some("[\"\",\"teacher\"]".into())), Some(vec![String::new(), "teacher".into()]));
        assert_eq!(parse(Some("garbage".into())), Some(vec![]), "never read as everything");
        assert_eq!(parse(Some("null".into())), Some(vec![]));
    }
}
