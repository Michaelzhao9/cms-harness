pub mod auth;
pub mod db;
pub mod store;
pub mod schema;
pub mod changes;
pub mod check;
pub mod query;
pub mod api;
pub mod appdata;
pub mod appforms;
pub mod owndb;
pub mod owncoll;
pub mod media;
pub mod attach;
pub mod tools;
pub mod rehearse;
pub mod render;
pub mod requests;
pub mod routines;
pub mod rules;
pub mod site;
pub mod llm;
pub mod channels;
pub mod chatgpt;
// Claude Code is reached over a Unix socket; where there are none, a stand-in says so.
#[cfg(unix)]
pub mod claude_code;
#[cfg(not(unix))]
#[path = "claude_code_other.rs"]
pub mod claude_code;
pub mod chat;
pub mod assistant;
pub mod skills;
pub mod websearch;
pub mod members;
pub mod node;
pub mod ops;
pub mod pages;
pub mod reach;
pub mod inbox;
pub mod recognize;
pub mod relay;
pub mod release;
pub mod access;
pub mod backup;
pub mod blobs;
pub mod cache;
pub mod convert;
pub mod ends;
pub mod canvas;
pub mod export;
pub mod feed;
pub mod func;
mod heap;
pub mod calls;
pub mod hand;
pub mod hooks;
pub mod i18n;
pub mod langs;
pub mod routes;
pub mod schedule;
pub mod search;
pub mod serve;
#[cfg(test)]
#[path = "../tests/common/scratch.rs"]
pub(crate) mod scratch;
pub mod services;
pub mod shield;
pub mod systems;
pub mod timers;
pub mod tls;
pub mod upgrade;
pub mod web;
pub mod wrap;


use crate::db::Connection;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::Instant;

pub use systems::{Paused, Read, System, Writer};

pub type Shared = Arc<App>;

/// The harness: its ledger, the systems it holds, and what the server keeps in memory for all of them.
pub struct App {
    pub data_dir: PathBuf,
    pub origin: String,
    pub site_name: String,
    /// The origin is https: cookies get `Secure` and responses get HSTS.
    pub secure_cookies: bool,
    /// The harness's own database, always SQLite: admins, keys, the shield and the rest that is no system's
    /// (`ledger`). Its page cache is never asked for a page; its count of writes is what readings of the ledger
    /// kept in memory go by (`admin_address`, `ends::on_subdomains`).
    ledger: System,
    /// System `site`, also in `systems`: what `App` derefs to, so code written before systems reaches it unchanged.
    site: Arc<System>,
    /// Every system the harness holds, by name (`system`).
    systems: RwLock<BTreeMap<String, Arc<System>>>,
    /// Admin chat conversations, in memory only.
    pub chat: chat::Store,
    /// The surfaces' assistants: each member's conversation, and what else they keep in memory. Nothing in it is
    /// the back office's assistant's, and nothing of that one's is in it.
    pub assistant: assistant::Store,
    model: RwLock<Option<Arc<dyn llm::Model>>>,
    /// This environment's own name, made once and kept in its ledger: a copy of the ledger (a restore) has it too.
    /// What tells its notes in a system's own database from another environment's there (`System::harness`).
    pub harness_id: String,
    /// The chat model the server's environment sets (`LLM_*`), set once at startup; Settings shows it read-only.
    pub env_model: OnceLock<llm::Settings>,
    /// `HC_ADMIN_ORIGIN` from the environment, set once at startup: `Some(origin)` forces separate addresses, `None`
    /// (`off`) forces one address. Unset, the choice saved in Settings → Address applies.
    pub env_admin_origin: OnceLock<Option<String>>,
    /// After a switch made here, admin requests on other hosts are still answered (GETs redirect) until then.
    pub old_admin_until: Mutex<Option<Instant>>,
    /// The one-time answer `/_hc/ping` gives while a switch checks that the new admin address reaches us.
    pub ping_nonce: Mutex<Option<String>>,
    /// The workers waiting for chat-app connections' messages, by connection (`channels::link`).
    pub channels: Mutex<std::collections::HashMap<i64, tokio::task::AbortHandle>>,
    /// The ChatGPT sign-in a builder has been offered and has not come back from.
    pub chatgpt: Mutex<chatgpt::Attempt>,
    /// The admin origin saved in Settings → Address, as last read (`App::admin_address`).
    pub admin_origin: cache::Recent<Option<String>>,
    /// `HC_END_SUBDOMAINS` from the environment, set once at startup: it decides surfaces on subdomains when set.
    pub env_end_subdomains: OnceLock<bool>,
    /// surfaces on subdomains as saved in Settings → Address, as last read (`ends::on_subdomains`).
    pub end_subdomains: cache::Recent<bool>,
    /// The shield: who is asking how often, and the settings that decide what they get.
    pub shield: shield::Shield,
    /// What the server has been doing, for the page that shows it (`/admin/ops`). Decides nothing.
    pub ops: ops::Ops,
    /// The harness itself, for work a call leaves running behind it (`shared`).
    me: std::sync::Weak<App>,
}

/// `app.conn()`, `app.read()`, `app.cache` and the rest of a system's are system `site`'s: for the tests written
/// before systems. Nothing under `src/` goes through it any more (checked by building without it, phase 1 task 6).
// ponytail: an implicit default system kept for the tests' `app.conn()`; give them `app.site()` and drop it.
impl std::ops::Deref for App {
    type Target = System;

    fn deref(&self) -> &System {
        &self.site
    }
}

/// The environment's own name in `ledger` (`App::harness_id`), made the first time. Empty when it can be neither
/// read nor made: its notes in a system's own database are then taken for any environment's, as before there were
/// names.
fn harness_id(ledger: &db::Connection) -> String {
    let _ = ledger.execute("INSERT OR IGNORE INTO site_settings(key, value) VALUES ('harness_id', lower(hex(randomblob(4))))", []);
    ledger.query_row("SELECT value FROM site_settings WHERE key = 'harness_id'", [], |r| r.get::<_, String>(0)).unwrap_or_default()
}

impl App {
    /// The admin's own origin when separate addresses is on: the environment's, else the one saved in Settings →
    /// Address.
    pub fn admin_address(&self) -> Option<String> {
        use crate::db::OptionalExtension;
        let ledger = self.ledger();
        let saved = |c: &db::Connection| c.query_row("SELECT value FROM site_settings WHERE key = 'admin_origin'", [], |r| r.get::<_, String>(0)).optional().ok();
        match self.env_admin_origin.get() {
            Some(env) => env.clone(),
            // Asked on every request: as this server last read it, at most `cache::FRESH` ago and never before its
            // own last write, so a request does not wait on the database for it; as last read when it cannot be
            // read now (every reader of the ledger out, or an error), and waited for only the first time.
            None => self
                .admin_origin
                .last_or_wait(ledger.cache.writes(), || ledger.read_now().and_then(|c| saved(&c)), || saved(&ledger.read()))
                .flatten(),
        }
    }

    /// The site's name: the published `site_name` setting (the draft with `draft`), else `HC_SITE_NAME`.
    pub fn name(&self, conn: &Connection, draft: bool) -> String {
        crate::changes::setting(conn, "site_name", draft).as_str().map_or_else(|| self.site_name.clone(), String::from)
    }

    /// The harness over its `ledger` and system `site`, with the files under `data_dir` (both set up:
    /// `store::setup_ledger`, `store::setup`; `store::open_environment` opens a data folder's).
    pub fn new(ledger: Connection, site: Connection, data_dir: PathBuf, origin: String, site_name: String) -> Shared {
        // Where the server's own key is, for the parts that seal a secret with only a connection in hand.
        services::home(&data_dir);
        let shield = shield::Shield::default();
        shield.load(&ledger);
        if let Err(e) = systems::register_site(&ledger, &site_name) {
            eprintln!("没能把系统 site 记进系统列表：{e}");
        }
        let site = Arc::new(System::new("site", data_dir.clone(), data_dir.clone(), site));
        let _ = site.me.set(Arc::downgrade(&site));
        let harness_id = harness_id(&ledger);
        let _ = site.harness.set(harness_id.clone());
        appdata::named(&data_dir, &harness_id);
        Arc::new_cyclic(|me| App {
            me: me.clone(),
            harness_id,
            ledger: System::new("ledger", data_dir.clone(), data_dir.clone(), ledger),
            systems: RwLock::new(BTreeMap::from([(site.name.clone(), site.clone())])),
            site,
            shield,
            data_dir,
            secure_cookies: origin.starts_with("https://"),
            origin,
            site_name,
            chat: chat::Store::default(),
            assistant: assistant::Store::default(),
            model: RwLock::new(None),
            env_model: OnceLock::new(),
            env_admin_origin: OnceLock::new(),
            old_admin_until: Mutex::new(None),
            ping_nonce: Mutex::new(None),
            chatgpt: Mutex::default(),
            channels: Mutex::default(),
            ops: Default::default(),
            admin_origin: Default::default(),
            env_end_subdomains: OnceLock::new(),
            end_subdomains: Default::default(),
        })
    }

    /// The harness's own database, apart from every system's data. A connection to it is called `ledger` in the
    /// code (`tests/ledger_apart.rs`). Taking both writers, a system's comes first: never wait for a system's
    /// connection while holding the ledger's writer (a restore takes them in that order).
    pub fn ledger(&self) -> &System {
        &self.ledger
    }

    /// The harness as it is shared, for a thread that goes on after the call that started it (`recognize::behind`).
    pub fn shared(&self) -> Option<Shared> {
        self.me.upgrade()
    }

    /// System `site`: the one every environment has, and the one a request or a call that names none is for.
    pub fn site(&self) -> Arc<System> {
        self.site.clone()
    }

    /// The system called `name`, if the harness holds one.
    pub fn system(&self, name: &str) -> Option<Arc<System>> {
        self.systems.read().unwrap_or_else(|e| e.into_inner()).get(name).cloned()
    }

    /// Every system the harness holds: `site` first, then the others by name.
    pub fn systems(&self) -> Vec<Arc<System>> {
        let mut all: Vec<Arc<System>> = self.systems.read().unwrap_or_else(|e| e.into_inner()).values().cloned().collect();
        all.sort_by_key(|s| s.name != systems::SITE);
        all
    }

    /// Holds `system` from now on (`systems::create`, `systems::open_all`).
    pub(crate) fn add_system(&self, system: Arc<System>) {
        let _ = system.harness.set(self.harness_id.clone());
        let _ = system.me.set(Arc::downgrade(&system));
        self.systems.write().unwrap_or_else(|e| e.into_inner()).insert(system.name.clone(), system);
    }

    /// Holds system `name` no longer: what still has it finishes on it (`systems::delete`).
    pub(crate) fn remove_system(&self, name: &str) -> Option<Arc<System>> {
        self.systems.write().unwrap_or_else(|e| e.into_inner()).remove(name)
    }

    /// The chat model, when one is configured.
    pub fn model(&self) -> Option<Arc<dyn llm::Model>> {
        self.model.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn set_model(&self, model: Arc<dyn llm::Model>) {
        *self.model.write().unwrap_or_else(|e| e.into_inner()) = Some(model);
    }
}
