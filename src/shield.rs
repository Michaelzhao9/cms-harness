//! The shield: the kernel guards everything the environment serves, whoever built it and however. A page the AI wrote
//! a minute ago is behind the same door as the rest, and nothing a site file, a tool call or a setting can open
//! it. There is nothing to switch: the level is `Config::default()` below, and changing it means changing this
//! file. The operations page (`/admin/ops`) shows what it caught.
//!
//! What it does, cheapest first, all decided in memory before a request reaches a handler:
//! - the block list, and clients shut out for a while (a scanner's path, a request shaped like an attack, asking
//!   for one missing address after another, or going over the limit again and again);
//! - a count of requests per client per minute, the admin's own paths included (they are slowed, never shut out);
//! - crawlers that say who they are: search engines pass, and so do AI assistants reading a page for the person
//!   who asked them and the indexes AI search answers from (`AI_READERS`); crawlers that collect pages in bulk to
//!   train models on, and scripting tools, do not get pages. A name is only a name: everyone who gives one shares
//!   that name's pages for the minute, from however many addresses, so taking a crawler's name buys a scraper
//!   less than coming as a browser would;
//! - a proof-of-work challenge for a client that reads page after page (or for every visitor, in strict mode):
//!   a real browser pays a fraction of a second once, a crawler pays it on every address it comes from, and one
//!   that goes on reading fast is asked again, for more work each time;
//! - for crawlers that get past all that: counts by network beside those by address (an IPv4 /24, an IPv6 /48,
//!   where crawlers rotate their addresses), a budget of records the content API hands one client a minute
//!   (programs with a key are not counted), and a link on every page no person sees and robots are told to keep
//!   away from: whoever follows it is shut out;
//! - a surge: when pages are asked for faster than `Config::surge` a minute by visitors who never solved a
//!   challenge, every such visitor is challenged for a while, so a flood of clients that run no script gets a
//!   page of a few hundred bytes instead of the site.
//!
//! A client is its address; an IPv6 client is its /64, which is what one subscriber is given. One that is shut
//! out again is shut out for twice as long each time, a day at most. A call of a system's own (a function, a
//! route, the content API) made with a member's live session is the member's instead (`learn`): counted, struck
//! and shut out as that person wherever they call from, so an office behind one address is not one budget. The
//! address keeps a tally of all its people's calls, `PEOPLE` times one person's, so signing in again and again
//! does not buy an address more.
//!
//! One thing is kept in the database and read for it: the block list (`shield_blocked`), which the top admin
//! fills on the operations page from what was caught. It can only refuse more, never less, and never the admin.
//!
//! What it cannot do: a flood from thousands of addresses has to be stopped upstream (the host, a CDN), and a
//! crawler driving real browsers through many addresses gets through, slower and at a cost.

use crate::db::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS shield_events(id INTEGER PRIMARY KEY, at TEXT NOT NULL DEFAULT (datetime('now')), client TEXT NOT NULL,
  kind TEXT NOT NULL, path TEXT NOT NULL, ua TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS shield_events_at ON shield_events(at);
CREATE TABLE IF NOT EXISTS shield_blocked(client TEXT PRIMARY KEY, at TEXT NOT NULL DEFAULT (datetime('now')), note TEXT NOT NULL DEFAULT '');
";

/// Leading zero bits a challenge's hash needs: about 65,000 hashes, a fraction of a second in a browser.
pub const BITS: u32 = 16;
/// How long a solved challenge is good for.
pub const PASS_SECONDS: u64 = 12 * 3600;
pub const COOKIE: &str = "hc_pass";

const WINDOW: Duration = Duration::from_secs(60);
/// Windows over the limit before a client is shut out, and for how long.
const STRIKES: u32 = 3;
const SHUT_OUT: Duration = Duration::from_secs(10 * 60);
const PROBE_SHUT_OUT: Duration = Duration::from_secs(60 * 60);
/// The longest a client is shut out, however often it comes back, and how long its earlier times are remembered.
const LONGEST: Duration = Duration::from_secs(24 * 60 * 60);
/// Pages a minute for everyone who gives one crawler's name, together.
// ponytail: a name is taken on trust up to this many pages a minute from all addresses at once, so the real
// crawler can be made to wait a minute by someone using its name. Checking the address against what each crawler
// publishes (reverse DNS, address lists) is the upgrade.
pub const NAMED_PAGES: u32 = 300;
/// Events kept: a week, and no more than this many a minute however many clients misbehave.
const EVENTS_A_MINUTE: u32 = 60;
// ponytail: every client seen in the last hour is one small entry; past this many the ones not seen this minute
// are forgotten (then everyone not shut out) rather than the map growing without bound or new clients going
// uncounted. A front proxy that limits connections is the upgrade path.
pub const MAX_CLIENTS: usize = 200_000;
/// A page's stylesheets, scripts, images and fonts are fetched by the visitor's browser, many to a page: they
/// have a count of their own, this many times `per_minute`.
const ASSETS: u32 = 10;
/// The admin's own paths (previews, uploads) get this many times the count of the site's static files.
const OWN: u32 = 5;
/// Records the content API gives one client (without a key) a minute: an app's screens read a few dozen at a time;
/// copying a collection whole takes far more.
pub const RECORDS_PER_MINUTE: u32 = 3000;
/// A network (an IPv4 /24, an IPv6 /48) may do this many times what one address may: many people may share one
/// network, but one crawler spread across it may not.
const NETWORK: u32 = 10;
/// An address may make this many times `per_minute` calls counted per person (`learn`), all its people together.
const PEOPLE: u32 = 25;
/// A client that passed the challenge and reads more than this many times `pages_per_minute` is asked again,
/// with two more bits of work each time, up to `MAX_BITS` (a few seconds in a browser).
const AGAIN: u32 = 3;
pub const MAX_BITS: u32 = 22;
/// Requests shaped like an attack (`hostile`) or missing addresses a client may ask for in a minute before it is
/// shut out as a scanner.
const MISSES: u32 = 30;
/// How long everyone without a pass is challenged once a surge is seen.
const SURGE_HOLD: Duration = Duration::from_secs(5 * 60);
/// The trap: every live page links here, out of sight, and `robots.txt` keeps robots out of `/_hc/`.
pub const TRAP: &str = "/_hc/t/";

#[derive(Serialize, Deserialize, Clone, Copy, Default, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Off,
    #[default]
    Standard,
    /// Every visitor solves the challenge before the first page.
    Strict,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
#[serde(default)]
pub struct Config {
    pub mode: Mode,
    /// Requests one client may make in a minute.
    pub per_minute: u32,
    /// Pages one client may open in a minute before it is challenged.
    pub pages_per_minute: u32,
    /// Refuse pages to crawlers that collect text for AI models.
    pub block_ai: bool,
    /// Refuse pages to scripting tools and headless browsers.
    pub block_tools: bool,
    /// Client addresses that get nothing.
    pub blocked: Vec<String>,
    /// Pages a minute, from all visitors who have not solved a challenge, above which every one of them is
    /// challenged for `SURGE_HOLD`. 0: never.
    pub surge: u32,
}

impl Default for Config {
    /// The level every deployment runs at. This is the one place to change it.
    fn default() -> Self {
        Config { mode: Mode::Standard, per_minute: 240, pages_per_minute: 40, block_ai: true, block_tools: true, blocked: vec![], surge: 6000 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    /// Over the limit: try again in a minute.
    Limited,
    /// Refused, and why (an event kind).
    Blocked(&'static str),
    /// Solve the proof of work first.
    Challenge,
}

/// Crawlers that collect pages in bulk for AI models to be trained on, by the name they give: refused, and listed
/// in `robots.txt`.
pub const AI_CRAWLERS: [&str; 13] = [
    "GPTBot", "ClaudeBot", "Claude-Web", "anthropic-ai", "CCBot", "Bytespider", "Amazonbot", "meta-externalagent", "Diffbot", "cohere-ai", "omgili", "ImagesiftBot",
    "Timpibot",
];
/// AI assistants reading a page for the person who asked them, and the indexes AI search answers from: they read
/// on like search engines, so the site can be found and quoted by an assistant.
pub const AI_READERS: [&str; 10] = [
    "ChatGPT-User", "OAI-SearchBot", "Claude-User", "Claude-SearchBot", "PerplexityBot", "Perplexity-User", "DuckAssistBot", "MistralAI-User", "YouBot",
    "meta-externalfetcher",
];
const SEARCH_ENGINES: [&str; 9] = ["Googlebot", "bingbot", "Baiduspider", "YandexBot", "DuckDuckBot", "Sogou", "360Spider", "Applebot", "Slurp"];
const TOOLS: [&str; 16] = [
    "python-requests", "python-urllib", "aiohttp", "httpx", "Scrapy", "curl/", "Wget", "Go-http-client", "libwww-perl", "Java/", "node-fetch", "axios/",
    "HeadlessChrome", "PhantomJS", "Puppeteer", "Playwright",
];
/// Whether `path` is one only a vulnerability scanner asks this server for. Whole names between slashes, so a
/// page of the site whose own name begins like one (`/posts/phpmyadmin-tips`) is still a page.
pub(crate) fn probing(path: &str) -> bool {
    const NAMES: [&str; 11] = ["wp-admin", "wp-content", "wp-includes", "phpmyadmin", "xmlrpc", ".git", ".gitignore", ".aws", ".ssh", ".ds_store", ".env"];
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".php") || ["/cgi-bin/", "/actuator/", "/etc/passwd"].iter().any(|p| lower.contains(p)) || lower.split('/').any(|name| NAMES.contains(&name) || name.starts_with(".env."))
}

fn named(ua: &str, names: &[&str]) -> bool {
    let ua = ua.to_ascii_lowercase();
    names.iter().any(|n| ua.contains(&n.to_ascii_lowercase()))
}

/// The search engine or AI reader `ua` says it is.
fn reader(ua: &str) -> Option<&'static str> {
    let ua = ua.to_ascii_lowercase();
    SEARCH_ENGINES.iter().chain(&AI_READERS).find(|n| ua.contains(&n.to_ascii_lowercase())).copied()
}

#[derive(Clone, Copy)]
struct Client {
    since: Instant,
    seen: Instant,
    /// The last event written for this client: one of a kind a minute is enough.
    logged: Option<(&'static str, Instant)>,
    hits: u32,
    /// Static files, counted apart from `hits`.
    assets: u32,
    pages: u32,
    strikes: u32,
    out_until: Option<Instant>,
    /// The window was already counted as one over the limit.
    struck: bool,
    /// Records the content API gave it this window.
    records: u32,
    /// The work its next challenge asks for, in leading zero bits.
    level: u32,
    /// Addresses it asked for this window that are not there.
    misses: u32,
    /// Requests with a key, counted apart from `hits`: an agent at work from an address does not use up what a
    /// person browsing from the same address may ask for.
    keyed: u32,
    /// How many times it was shut out.
    outs: u8,
    /// The admin's own paths, previews and uploads, counted apart from the site's static files: an afternoon of
    /// previews does not use up what the live site's pages may load.
    own: u32,
    /// Calls from this address counted per person (`learn`), all of them together.
    people: u32,
}

impl Client {
    fn new(now: Instant) -> Client {
        Client { since: now, seen: now, logged: None, hits: 0, assets: 0, pages: 0, strikes: 0, out_until: None, struck: false, records: 0, level: BITS, misses: 0, keyed: 0, outs: 0, own: 0, people: 0 }
    }

    fn out(&self, now: Instant) -> bool {
        self.out_until.is_some_and(|until| now < until)
    }

    /// Shut out from `now`: for `base` the first time, twice as long each time after, `LONGEST` at most.
    fn shut(&mut self, base: Duration, now: Instant) {
        (self.strikes, self.out_until) = (0, Some(now + base.saturating_mul(1 << self.outs.min(8)).min(LONGEST)));
        self.outs = self.outs.saturating_add(1);
    }

    /// A new window once the last one is over.
    fn roll(&mut self, now: Instant) {
        if now.saturating_duration_since(self.since) >= WINDOW {
            (self.since, self.hits, self.assets, self.pages, self.struck, self.records, self.misses, self.keyed, self.own, self.people) = (now, 0, 0, 0, false, 0, 0, 0, 0, 0);
        }
    }
}

/// A network's counts this window, beside each of its addresses' own.
#[derive(Clone, Copy)]
struct Net {
    since: Instant,
    seen: Instant,
    hits: u32,
    pages: u32,
    records: u32,
}

impl Net {
    fn new(now: Instant) -> Net {
        Net { since: now, seen: now, hits: 0, pages: 0, records: 0 }
    }

    fn roll(&mut self, now: Instant) {
        self.seen = now;
        if now.saturating_duration_since(self.since) >= WINDOW {
            (self.since, self.hits, self.pages, self.records) = (now, 0, 0, 0);
        }
    }
}

/// How an address is counted: an IPv4 address as itself, an IPv6 one as its /64 (one subscriber holds all of it,
/// and could otherwise be a new client with every request), written as that network's first address.
pub fn key_of(ip: std::net::IpAddr) -> String {
    match ip {
        std::net::IpAddr::V4(a) => a.to_string(),
        std::net::IpAddr::V6(a) => match a.to_ipv4_mapped() {
            Some(v4) => v4.to_string(),
            None => {
                let s = a.segments();
                std::net::Ipv6Addr::new(s[0], s[1], s[2], s[3], 0, 0, 0, 0).to_string()
            }
        },
    }
}

/// Whether a request's target (path and query) is shaped like an attack: a way out of the folder, a NUL, or the
/// stock phrases of SQL, script and command injection. No handler here can be hurt by them (queries are bound,
/// pages escape, nothing runs a shell), so this is not what keeps them out: it tells a scanner from a visitor.
/// The list is short on purpose: text a person might type into a search box is not on it.
pub fn hostile(target: &str) -> bool {
    const SIGNS: [&str; 24] = [
        "../", "..\\", "\0", "<script", "union select", "union all select", "information_schema", "xp_cmdshell", "${jndi:", "<?php", "/bin/sh", "cmd.exe",
        "' or '1'='1", " or 1=1", "waitfor delay", "into outfile", "load_file(", "onerror=", "pg_sleep(", "/proc/self/", "php://", "<svg/onload", "<iframe",
        "javascript:",
    ];
    // Twice: `%252e%252e%252f` is `../` to whatever decodes once more.
    let once = percent_encoding::percent_decode_str(target).decode_utf8_lossy().into_owned();
    let twice = percent_encoding::percent_decode_str(&once).decode_utf8_lossy().replace('+', " ").to_ascii_lowercase();
    SIGNS.iter().any(|s| twice.contains(s))
}

/// The network a client address is in: an IPv4 /24 or an IPv6 /48. None for what is no address.
fn network(client: &str) -> Option<String> {
    match client.parse::<std::net::IpAddr>().ok()? {
        std::net::IpAddr::V4(a) => {
            let [x, y, z, _] = a.octets();
            Some(format!("{x}.{y}.{z}.0/24"))
        }
        std::net::IpAddr::V6(a) => {
            let s = a.segments();
            Some(format!("{:x}:{:x}:{:x}::/48", s[0], s[1], s[2]))
        }
    }
}

struct State {
    config: Config,
    clients: HashMap<String, Client>,
    networks: HashMap<String, Net>,
    swept: Option<Instant>,
    /// Events written this minute.
    logged: (Option<Instant>, u32),
    /// Pages asked for this window by visitors without a pass, and until when a surge has everyone challenged.
    surge: (Option<Instant>, u32),
    strict_until: Option<Instant>,
    /// Pages this window for each crawler's name, from everyone who gives it.
    named: HashMap<&'static str, (Instant, u32)>,
    /// Who each session is, by `session_key`, as `learn` was told: the person, or none when it is no live
    /// session; and when it was last used.
    sessions: HashMap<String, (Option<String>, Instant)>,
}

impl State {
    /// Counts one page asked for without a pass; whether everyone without one is to be challenged now.
    fn surging(&mut self, counted: bool, now: Instant) -> bool {
        if counted && self.config.surge > 0 {
            if self.surge.0.is_none_or(|s| now.saturating_duration_since(s) >= WINDOW) {
                self.surge = (Some(now), 0);
            }
            self.surge.1 += 1;
            if self.surge.1 > self.config.surge {
                self.strict_until = Some(now + SURGE_HOLD);
            }
        }
        self.strict_until.is_some_and(|until| now < until)
    }
}

pub struct Shield {
    state: Mutex<State>,
    /// Signs challenges. New on every start: a restart asks browsers to solve it once more.
    secret: [u8; 32],
}

impl Default for Shield {
    fn default() -> Self {
        Shield { state: Mutex::new(State { config: Config::default(), clients: HashMap::new(), networks: HashMap::new(), swept: None, logged: (None, 0), surge: (None, 0), strict_until: None, named: HashMap::new(), sessions: HashMap::new() }), secret: rand::random() }
    }
}

/// How a request counts.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    /// The admin's own stylesheet and script, and the challenge's: fixed bytes, nothing looked up.
    Free,
    /// The admin (its login limit and sessions guard it), preview frames (a token does) and uploads. Counted, as
    /// each looks something up before it knows who asks; slowed over the limit, never shut out, so the people
    /// who run the site keep their way in whatever else comes from their address.
    Own,
    /// The bearer-key API, called with a valid key: programs, in bursts. Called without one, it is `Other`.
    Keyed,
    /// A page a visitor opens.
    Page,
    /// A stylesheet, script, image or font of the site.
    Asset,
    Other,
}

/// What the shield keeps of a session token: a hash, so tokens are not kept in memory longer than a request.
fn session_key(token: &str) -> String {
    hex::encode(&Sha256::digest(token)[..16])
}

fn class(method: &str, path: &str) -> Class {
    let under = |p: &str| path == p || path.starts_with(&format!("{p}/"));
    // By name, not by folder: an address under `/admin/static/` that is none of these is looked up like any other.
    if matches!(path, "/admin/static/admin.css" | "/admin/static/admin.js" | "/admin/static/logo.svg" | "/admin/static/ops.css" | "/admin/static/ops.js" | "/_hc/shield.js" | "/_hc/preview.js" | "/_hc/preview.css") {
        Class::Free
    } else if under("/admin") || under("/_hc") || under("/uploads") {
        Class::Own
    } else if under("/api/v1/tools") || under("/api/v1/site") || under("/api/v1/media") || under("/api/v1/uploads") || under("/api/v1/ends") || path == "/mcp" {
        Class::Keyed
    } else if under("/api") || path.split('/').any(|seg| seg == crate::func::DIR) {
        Class::Other
    } else if method == "GET" && path.rsplit('/').next().is_none_or(|last| !last.contains('.') || last.ends_with(".html")) {
        Class::Page
    // A file of the site is what serving sends as bytes (`site::is_binary`, its extension in any case) or one of the
    // texts a page pulls in.
    } else if matches!(method, "GET" | "HEAD") && (crate::site::is_binary(&path.to_ascii_lowercase()) || [".css", ".js", ".mjs", ".jsx", ".ts", ".tsx", ".map", ".svg", ".webmanifest"].iter().any(|e| path.ends_with(e))) {
        Class::Asset
    } else {
        Class::Other
    }
}

impl Shield {
    pub fn config(&self) -> Config {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).config.clone()
    }

    pub fn set_config(&self, config: Config) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).config = config;
    }

    /// The block list as saved (`blocked`), read into what every request is checked against.
    pub fn load(&self, ledger: &Connection) {
        let listed = blocked(ledger).unwrap_or_default().iter().filter_map(|b| b["client"].as_str().map(String::from)).collect();
        self.state.lock().unwrap_or_else(|e| e.into_inner()).config.blocked = listed;
    }

    /// What the shield holds now, for the operations page: its level, how many clients it is counting, whether a
    /// surge has everyone challenged (seconds left), and who is shut out (the fifty with longest to go).
    pub fn status(&self, now: Instant) -> Value {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let left = |until: Instant| until.saturating_duration_since(now).as_secs();
        let mut out: Vec<(u64, &String, u8)> = st.clients.iter().filter(|(_, c)| c.out(now)).map(|(k, c)| (c.out_until.map_or(0, left), k, c.outs)).collect();
        out.sort_by_key(|o| std::cmp::Reverse(o.0));
        json!({
            "mode": st.config.mode, "per_minute": st.config.per_minute, "pages_per_minute": st.config.pages_per_minute,
            "clients": st.clients.len(), "networks": st.networks.len(), "surge": st.strict_until.map_or(0, left),
            "out_count": out.len(),
            "out": out.iter().take(50).map(|(left, client, times)| json!({ "client": client, "left": left, "times": times })).collect::<Vec<_>>(),
            "blocked": st.config.blocked,
        })
    }

    /// What to do with one request for `target` (its path, and its query when it has one). `passed`: the work of
    /// the solved challenge it carries, in bits. `page_made`: a browser says a page made it ask (another site's
    /// page, or a tag or script of any page), so its visitor did not choose to: such a request is refused like
    /// any other, but nobody is shut out for it. `session`: the member's session token the request carries.
    #[allow(clippy::too_many_arguments)]
    pub fn check(&self, client: &str, session: Option<&str>, method: &str, target: &str, ua: &str, passed: Option<u32>, page_made: bool, now: Instant) -> Verdict {
        self.check_routed(client, session, method, target, false, false, false, ua, passed, page_made, now)
    }

    /// `check`, told whether a route of a system's back end answers the address (`routed`): such a request is a
    /// call to an API wherever the address lies (`/session/me`, `/graphql`, `/v2/orders`), not a page a visitor
    /// opens. It is counted like any call; a program that is no browser may make it, and it is never sent a
    /// challenge to solve, which only a browser showing a page could. `unkeyed`: a call to the key API (`keyed`)
    /// carries no valid key. It is counted like any other call, as a wrong key on the content API is: in the
    /// address's minute, shut out with it, and refused while it is out. A wrong key is no reason to keep a way open.
    /// `own`: a route of the system this request is for, on a host that system answers, names this very address (no
    /// pattern), so it is that system's own even where it looks like a probe (a handed-over site's form posting to
    /// `/send.php`, `inbox`); an address only a pattern takes (`/api/*`), or one another system names, is not, and
    /// stays one (`web::own`).
    #[allow(clippy::too_many_arguments)]
    pub fn check_routed(&self, client: &str, session: Option<&str>, method: &str, target: &str, routed: bool, unkeyed: bool, own: bool, ua: &str, passed: Option<u32>, page_made: bool, now: Instant) -> Verdict {
        let path = target.split('?').next().unwrap_or_default();
        let cross_site = page_made;
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.config.mode == Mode::Off {
            return Verdict::Pass;
        }
        // Only what reads links no person sees, and robots are told to keep away from, comes here. A search
        // engine is turned away, not shut out; nor is a visitor whose browser was sent here by a page (an
        // `<img>` in someone's email or on another site would shut out everyone who opened it).
        if path.starts_with(TRAP) {
            if reader(ua).is_none() && !page_made {
                let c = st.clients.entry(client.to_string()).or_insert_with(|| Client::new(now));
                c.seen = now;
                // Once for a visit: one that goes on following the link while it is shut out stays out as long.
                if !c.out(now) {
                    c.shut(PROBE_SHUT_OUT, now);
                }
            }
            return Verdict::Blocked("trap");
        }
        let kind = match class(method, path) {
            Class::Page | Class::Asset if routed => Class::Other,
            Class::Keyed if unkeyed => Class::Other,
            kind => kind,
        };
        if kind == Class::Free {
            return Verdict::Pass;
        }
        // The block list keeps an address off the site, not its people out of their own admin.
        if kind != Class::Own && st.config.blocked.iter().any(|b| b == client) {
            return Verdict::Blocked("listed");
        }
        if st.swept.is_none_or(|s| now.saturating_duration_since(s) > WINDOW) {
            st.swept = Some(now);
            // One that was shut out is remembered for a day, so that coming back costs it more.
            st.clients.retain(|_, c| c.out(now) || now.saturating_duration_since(c.seen) < if c.outs > 0 { LONGEST } else { PROBE_SHUT_OUT });
            st.networks.retain(|_, n| now.saturating_duration_since(n.seen) < WINDOW);
            // A person is remembered for an hour of not calling; what is no session is looked up again next minute.
            st.sessions.retain(|_, (p, at)| now.saturating_duration_since(*at) < if p.is_some() { PROBE_SHUT_OUT } else { WINDOW });
        }
        if st.clients.len() >= MAX_CLIENTS && !st.clients.contains_key(client) {
            // Room is made rather than the newcomer going uncounted: whoever was not seen this minute is forgotten,
            // then everyone who is not shut out (their counts start again), and only then the shut out too.
            let out = |c: &Client| c.out(now);
            st.clients.retain(|_, c| out(c) || now.saturating_duration_since(c.seen) < WINDOW);
            if st.clients.len() >= MAX_CLIENTS {
                st.clients.retain(|_, c| out(c));
            }
            if st.clients.len() >= MAX_CLIENTS {
                st.clients.clear();
            }
        }
        if st.networks.len() >= MAX_CLIENTS {
            st.networks.clear();
        }
        let (per_minute, pages_per_minute, mode, block_ai, block_tools) = (st.config.per_minute, st.config.pages_per_minute, st.config.mode, st.config.block_ai, st.config.block_tools);
        // A call of the system's own with a session `learn` knows is that person's from here on; the address only
        // tallies it. A person has no network (`network` of a person is none): they are one budget from anywhere.
        let person = match (kind, session) {
            (Class::Other, Some(token)) => st.sessions.get_mut(&session_key(token)).and_then(|(p, at)| {
                *at = now;
                p.clone()
            }),
            _ => None,
        };
        let client = match &person {
            Some(person) => {
                let a = st.clients.entry(client.to_string()).or_insert_with(|| Client::new(now));
                a.seen = now;
                a.roll(now);
                a.people += 1;
                if a.people > per_minute.saturating_mul(PEOPLE) {
                    return Verdict::Limited;
                }
                person.as_str()
            }
            None => client,
        };
        // The paths that stay open to an address that is shut out: the people behind it may be running the site.
        let kept = matches!(kind, Class::Keyed | Class::Own);
        let c = st.clients.entry(client.to_string()).or_insert_with(|| Client::new(now));
        c.seen = now;
        // The bearer-key API with a valid key: an agent working fast there is slowed (429), never shut out, and a
        // shut-out address keeps it (its key's owner may be publishing). The admin likewise.
        if c.out(now) && !kept {
            return Verdict::Blocked("out");
        }
        if !kept {
            c.out_until = None;
        }
        let probe = !kept && !own && probing(path);
        // A request shaped like an attack is refused, and three of them shut the client out: one odd search does
        // not. The admin and the key API take any text (a page's source may hold all of these).
        // The same goes for the two attacks that travel in the browser's name instead (Log4Shell, Shellshock).
        if !kept && !probe && (hostile(target) || ua.contains("${jndi:") || ua.contains("() {")) {
            if !cross_site {
                c.strikes += 1;
                if c.strikes >= STRIKES {
                    c.shut(SHUT_OUT, now);
                }
            }
            return Verdict::Blocked("attack");
        }
        // A probe made by a visitor's browser for a page on another site (an `<img>` there) is refused below,
        // but the visitor is not shut out for what someone else's page made their browser ask. The header can be
        // forged, so such a request is counted like any other: a scanner that sends it gains only the usual limit.
        if probe && !cross_site {
            c.shut(PROBE_SHUT_OUT, now);
            return Verdict::Blocked("probe");
        }
        c.roll(now);
        let (count, limit) = match kind {
            Class::Asset if !probe => (&mut c.assets, per_minute.saturating_mul(ASSETS)),
            // A preview reloads a whole page with all its files after every change: room for that, and still a
            // bound on what one address can make the server look up.
            Class::Own => (&mut c.own, per_minute.saturating_mul(ASSETS).saturating_mul(OWN)),
            Class::Keyed => (&mut c.keyed, per_minute.saturating_mul(5)),
            _ => (&mut c.hits, per_minute),
        };
        *count += 1;
        if *count > limit && kept {
            return Verdict::Limited;
        }
        if kind == Class::Own {
            return Verdict::Pass;
        }
        if *count > limit {
            if !c.struck {
                c.struck = true;
                c.strikes += 1;
                if c.strikes >= STRIKES {
                    c.shut(SHUT_OUT, now);
                    return Verdict::Blocked("flood");
                }
            }
            return Verdict::Limited;
        }
        // The network's window: what all its addresses did together. Counted here, after the client's own limit:
        // what one address is refused does not count against its neighbours, nor (below) towards a surge.
        let (net_flooding, net_pages) = match network(client) {
            Some(key) => {
                let n = st.networks.entry(key).or_insert_with(|| Net::new(now));
                n.roll(now);
                if matches!(kind, Class::Page | Class::Other) {
                    n.hits += 1;
                }
                if kind == Class::Page {
                    n.pages += 1;
                }
                (n.hits > per_minute.saturating_mul(NETWORK), n.pages)
            }
            None => (false, 0),
        };
        // A network over its count waits a minute; none of its addresses is shut out for it (they may be many
        // people).
        if net_flooding {
            return Verdict::Limited;
        }
        if probe {
            return Verdict::Blocked("probe");
        }
        if kind != Class::Page {
            return Verdict::Pass;
        }
        if block_ai && named(ua, &AI_CRAWLERS) {
            return Verdict::Blocked("ai");
        }
        if block_tools && named(ua, &TOOLS) {
            return Verdict::Blocked("tool");
        }
        // A search engine or an AI reader is not asked to solve anything: it shares its name's pages for the minute
        // with everyone else who gives that name.
        if let Some(name) = reader(ua) {
            let n = st.named.entry(name).or_insert((now, 0));
            if now.saturating_duration_since(n.0) >= WINDOW {
                *n = (now, 0);
            }
            n.1 += 1;
            return if n.1 > NAMED_PAGES { Verdict::Limited } else { Verdict::Pass };
        }
        let surging = st.surging(passed.is_none(), now);
        let Some(c) = st.clients.get_mut(client) else { return Verdict::Pass };
        c.pages += 1;
        match passed {
            // Passed with enough work: on, unless it reads far faster than a person; then asked again, for more.
            Some(bits) if bits >= c.level => {
                if c.pages > pages_per_minute.saturating_mul(AGAIN) {
                    (c.level, c.pages) = ((c.level + 2).min(MAX_BITS), 0);
                    return Verdict::Challenge;
                }
                Verdict::Pass
            }
            // A pass for less work than is asked of it now.
            Some(_) => Verdict::Challenge,
            None if mode == Mode::Strict || surging || c.pages > pages_per_minute || net_pages > pages_per_minute.saturating_mul(NETWORK) => Verdict::Challenge,
            None => Verdict::Pass,
        }
    }

    /// Counts an address `client` asked for that is not there. A person meets a dead link now and then; whoever
    /// asks for one missing address after another is looking for what was left lying around, and is shut out.
    /// True when this one shut them out.
    pub fn missed(&self, client: &str, now: Instant) -> bool {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.config.mode == Mode::Off {
            return false;
        }
        let Some(c) = st.clients.get_mut(client) else { return false };
        c.roll(now);
        c.misses += 1;
        if c.misses <= MISSES {
            return false;
        }
        c.misses = 0;
        c.shut(SHUT_OUT, now);
        true
    }

    /// Whether a request for `path` counts towards `missed` when nothing is there: pages, and texts no page pulls
    /// in (`/backup.sql`). Not a file of the site, whatever its kind (one page with broken images would shut its
    /// own visitor out), not the content API or a function (an app asking for a record that is gone is no scanner),
    /// not the admin's paths.
    pub fn counts_misses(method: &str, path: &str) -> bool {
        let program = path.starts_with("/api/") || path.split('/').any(|seg| seg == crate::func::DIR);
        matches!(class(method, path), Class::Page | Class::Other) && !program
    }

    /// Whether `method` on `path` is a call to the bearer-key API, which `check_routed` is told has a valid key or not.
    pub fn keyed(method: &str, path: &str) -> bool {
        class(method, path) == Class::Keyed
    }

    /// Whether `method` on `path` is a call of the system's own, which a member's session makes theirs (`learn`).
    pub fn per_person(method: &str, path: &str) -> bool {
        class(method, path) == Class::Other
    }

    /// Whether `learn` has been told who `token` is. Only what got through is looked up, so an address sending
    /// made-up tokens costs no more lookups than its own limit lets through.
    pub fn knows(&self, token: &str) -> bool {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.config.mode == Mode::Off || st.sessions.contains_key(&session_key(token))
    }

    /// Who `token` is: a person (a system's name and the member's id), or none when it is no live session.
    pub fn learn(&self, token: &str, person: Option<String>, now: Instant) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.sessions.len() >= MAX_CLIENTS {
            st.sessions.clear();
        }
        st.sessions.insert(session_key(token), (person, now));
    }

    /// Counts `records` the content API is about to give `client` (who has no key): whether that keeps it, and its
    /// network, within their budget for the minute.
    pub fn spend(&self, client: &str, records: u32, now: Instant) -> bool {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.config.mode == Mode::Off {
            return true;
        }
        let net = network(client).map(|key| {
            let n = st.networks.entry(key).or_insert_with(|| Net::new(now));
            n.roll(now);
            n.records = n.records.saturating_add(records);
            n.records <= RECORDS_PER_MINUTE.saturating_mul(NETWORK)
        });
        let c = st.clients.entry(client.to_string()).or_insert_with(|| Client::new(now));
        c.seen = now;
        c.roll(now);
        c.records = c.records.saturating_add(records);
        c.records <= RECORDS_PER_MINUTE && net.unwrap_or(true)
    }

    /// Whether to write down that `client` was stopped for `kind`: once a minute for each client and kind, and
    /// only so many a minute in all.
    pub fn may_log(&self, client: &str, kind: &'static str, now: Instant) -> bool {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = st.clients.get_mut(client) {
            if c.logged.is_some_and(|(k, at)| k == kind && now.saturating_duration_since(at) < WINDOW) {
                return false;
            }
            c.logged = Some((kind, now));
        }
        if st.logged.0.is_none_or(|s| now.saturating_duration_since(s) >= WINDOW) {
            st.logged = (Some(now), 0);
        }
        st.logged.1 += 1;
        st.logged.1 <= EVENTS_A_MINUTE
    }

    fn sign(&self, text: &str) -> String {
        // HMAC-SHA256.
        let (mut inner, mut outer) = ([0x36u8; 64], [0x5cu8; 64]);
        for (i, k) in self.secret.iter().enumerate() {
            inner[i] ^= k;
            outer[i] ^= k;
        }
        let first = Sha256::new().chain_update(inner).chain_update(text.as_bytes()).finalize();
        hex::encode(&Sha256::new().chain_update(outer).chain_update(first).finalize()[..16])
    }

    fn who(client: &str, ua: &str) -> String {
        hex::encode(&Sha256::digest(format!("{client}\n{ua}"))[..8])
    }

    /// A challenge for this client and browser, for the work asked of it now: (`<expires>.<bits>.<who>.<signature>`,
    /// bits). The browser finds a number that gives `sha256("<seed>.<number>")` that many leading zero bits, and
    /// sends both back as the pass.
    pub fn issue(&self, client: &str, ua: &str, now_unix: u64) -> (String, u32) {
        let bits = self.state.lock().unwrap_or_else(|e| e.into_inner()).clients.get(client).map_or(BITS, |c| c.level);
        let body = format!("{}.{bits}.{}", now_unix + PASS_SECONDS, Self::who(client, ua));
        (format!("{body}.{}", self.sign(&body)), bits)
    }

    /// The work done for `pass` (`<seed>.<number>`), in bits, when it is a challenge we issued to this client,
    /// solved and not expired.
    pub fn passes(&self, pass: &str, client: &str, ua: &str, now_unix: u64) -> Option<u32> {
        let parts: Vec<&str> = pass.split('.').collect();
        let [expires, bits, who, signature, number] = parts.as_slice() else { return None };
        let body = format!("{expires}.{bits}.{who}");
        let bits: u32 = bits.parse().ok().filter(|b| (BITS..=MAX_BITS).contains(b))?;
        let ok = expires.parse::<u64>().is_ok_and(|e| e > now_unix)
            && *who == Self::who(client, ua)
            && *signature == self.sign(&body)
            && number.len() <= 20
            && number.bytes().all(|b| b.is_ascii_digit())
            && leading_zero_bits(&Sha256::digest(format!("{body}.{signature}.{number}"))) >= bits;
        ok.then_some(bits)
    }
}

pub fn leading_zero_bits(hash: &[u8]) -> u32 {
    let mut bits = 0;
    for b in hash {
        bits += b.leading_zeros();
        if *b != 0 {
            break;
        }
    }
    bits
}

/// Records one stopped request; a week of them is kept.
pub fn log(ledger: &Connection, client: &str, kind: &str, path: &str, ua: &str) {
    let short = |s: &str, n: usize| s.chars().take(n).collect::<String>();
    let _ = ledger.execute("INSERT INTO shield_events(client, kind, path, ua) VALUES (?1, ?2, ?3, ?4)", params![client, kind, short(path, 200), short(ua, 200)]);
    let _ = ledger.execute("DELETE FROM shield_events WHERE at < datetime('now', '-7 days')", []);
}

/// The newest stopped requests, as the operations page shows them.
pub fn events(ledger: &Connection, limit: i64) -> Result<Vec<Value>, String> {
    let fail = |e: crate::db::Error| format!("读取防护记录失败：{e}");
    let mut st = ledger.prepare("SELECT at, client, kind, path, ua FROM shield_events ORDER BY id DESC LIMIT ?1").map_err(fail)?;
    let rows = st
        .query_map([limit], |r| Ok(json!({ "at": r.get::<_, String>(0)?, "client": r.get::<_, String>(1)?, "kind": r.get::<_, String>(2)?, "path": r.get::<_, String>(3)?, "ua": r.get::<_, String>(4)? })))
        .map_err(fail)?;
    rows.collect::<Result<_, _>>().map_err(fail)
}

/// The clients that were stopped most in the last day: each with how often, when last, and for what.
pub fn offenders(ledger: &Connection, limit: i64) -> Result<Vec<Value>, String> {
    let fail = |e: crate::db::Error| format!("读取防护记录失败：{e}");
    let mut st = ledger.prepare("SELECT client, count(*) AS n, max(at) FROM shield_events WHERE at > datetime('now', '-1 days') GROUP BY client ORDER BY n DESC, client LIMIT ?1").map_err(fail)?;
    let mut top: Vec<Value> = st.query_map([limit], |r| Ok(json!({ "client": r.get::<_, String>(0)?, "n": r.get::<_, i64>(1)?, "last": r.get::<_, String>(2)?, "kinds": {} }))).map_err(fail)?.collect::<Result<_, _>>().map_err(fail)?;
    let mut st = ledger.prepare("SELECT client, kind, count(*) FROM shield_events WHERE at > datetime('now', '-1 days') GROUP BY client, kind").map_err(fail)?;
    let kinds: Vec<(String, String, i64)> = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(fail)?.collect::<Result<_, _>>().map_err(fail)?;
    for (client, kind, n) in kinds {
        if let Some(o) = top.iter_mut().find(|o| o["client"] == client.as_str()) {
            o["kinds"][kind] = json!(n);
        }
    }
    Ok(top)
}

/// An address as the shield counts it (`key_of`), when `text` is one.
pub fn address(text: &str) -> Option<String> {
    text.trim().parse::<std::net::IpAddr>().ok().map(key_of)
}

/// The block list: addresses that get nothing from the site, newest first.
pub fn blocked(ledger: &Connection) -> Result<Vec<Value>, String> {
    let fail = |e: crate::db::Error| format!("读取封禁名单失败：{e}");
    let mut st = ledger.prepare("SELECT client, at, note FROM shield_blocked ORDER BY at DESC, client").map_err(fail)?;
    let rows = st.query_map([], |r| Ok(json!({ "client": r.get::<_, String>(0)?, "at": r.get::<_, String>(1)?, "note": r.get::<_, String>(2)? }))).map_err(fail)?;
    rows.collect::<Result<_, _>>().map_err(fail)
}

/// The most addresses the block list holds: it is looked through on every request.
pub const MAX_BLOCKED: i64 = 2000;

/// Puts `client` (an address) on the block list, or takes it off. The caller reads the list in again (`Shield::load`).
pub fn block(ledger: &Connection, client: &str, on: bool, note: &str) -> Result<String, String> {
    let fail = |e: crate::db::Error| format!("保存封禁名单失败：{e}");
    let key = address(client).ok_or_else(|| format!("“{}”不是一个 IP 地址：填 203.0.113.7 或 2001:db8::1 这样的地址。", client.chars().take(60).collect::<String>()))?;
    if !on {
        ledger.execute("DELETE FROM shield_blocked WHERE client = ?1", params![key]).map_err(fail)?;
        return Ok(key);
    }
    let held: i64 = ledger.query_row("SELECT count(*) FROM shield_blocked", [], |r| r.get(0)).map_err(fail)?;
    if held >= MAX_BLOCKED {
        return Err(format!("封禁名单最多 {MAX_BLOCKED} 个地址：先解封不再需要的。"));
    }
    ledger.execute("INSERT INTO shield_blocked(client, note) VALUES (?1, ?2) ON CONFLICT(client) DO NOTHING", params![key, note.chars().take(200).collect::<String>()]).map_err(fail)?;
    Ok(key)
}

/// `robots.txt` lines that turn AI crawlers away, for the ones that ask first.
pub fn robots(config: &Config) -> String {
    if config.mode == Mode::Off || !config.block_ai {
        return String::new();
    }
    AI_CRAWLERS.iter().map(|b| format!("User-agent: {b}\nDisallow: /\n\n")).collect()
}

/// The script of the challenge page: finds the number, keeps the pass in a cookie, asks for the page again.
/// SHA-256 is written out because `crypto.subtle` is missing on plain http.
pub const SCRIPT: &str = r#"(function () {
  // A browser driven by a program says so (WebDriver, Puppeteer, Playwright): it is given no pass.
  if (navigator.webdriver) return;
  var el = document.currentScript, seed = el.getAttribute('data-seed'), bits = +el.getAttribute('data-bits');
  var K = new Int32Array(64), H0 = new Int32Array(8), n = 2, i = 0, d, p;
  function frac(x) { return ((x - Math.floor(x)) * 4294967296) | 0; }
  for (; i < 64; n++) { p = true; for (d = 2; d * d <= n; d++) if (n % d === 0) { p = false; break; } if (p) { if (i < 8) H0[i] = frac(Math.pow(n, 1 / 2)); K[i++] = frac(Math.pow(n, 1 / 3)); } }
  // One buffer for every try: only the number at the end changes.
  var w = new Int32Array(64), h = new Int32Array(8), buf = new Uint8Array(256), prefix = seed + '.', pl = prefix.length;
  for (i = 0; i < pl; i++) buf[i] = prefix.charCodeAt(i) & 255;
  // The leading zero bits of sha256(prefix + k).
  function zeros(k) {
    var s = String(k), l = pl + s.length, total = ((l + 72) >> 6) << 6, j, o, x, y, t1, t2, a, b, c, dd, e, f, g, hh;
    for (j = 0; j < s.length; j++) buf[pl + j] = s.charCodeAt(j);
    buf[l] = 128;
    for (j = l + 1; j < total; j++) buf[j] = 0;
    buf[total - 4] = (l * 8) >>> 24; buf[total - 3] = (l * 8) >>> 16 & 255; buf[total - 2] = (l * 8) >>> 8 & 255; buf[total - 1] = (l * 8) & 255;
    for (j = 0; j < 8; j++) h[j] = H0[j];
    for (o = 0; o < total; o += 64) {
      for (j = 0; j < 16; j++) w[j] = buf[o + j * 4] << 24 | buf[o + j * 4 + 1] << 16 | buf[o + j * 4 + 2] << 8 | buf[o + j * 4 + 3];
      for (; j < 64; j++) { x = w[j - 15]; y = w[j - 2]; w[j] = (w[j - 16] + ((x >>> 7 | x << 25) ^ (x >>> 18 | x << 14) ^ x >>> 3) + w[j - 7] + ((y >>> 17 | y << 15) ^ (y >>> 19 | y << 13) ^ y >>> 10)) | 0; }
      a = h[0]; b = h[1]; c = h[2]; dd = h[3]; e = h[4]; f = h[5]; g = h[6]; hh = h[7];
      for (j = 0; j < 64; j++) {
        t1 = (hh + ((e >>> 6 | e << 26) ^ (e >>> 11 | e << 21) ^ (e >>> 25 | e << 7)) + (e & f ^ ~e & g) + K[j] + w[j]) | 0;
        t2 = (((a >>> 2 | a << 30) ^ (a >>> 13 | a << 19) ^ (a >>> 22 | a << 10)) + (a & b ^ a & c ^ b & c)) | 0;
        hh = g; g = f; f = e; e = (dd + t1) | 0; dd = c; c = b; b = a; a = (t1 + t2) | 0;
      }
      h[0] += a; h[1] += b; h[2] += c; h[3] += dd; h[4] += e; h[5] += f; h[6] += g; h[7] += hh;
    }
    for (x = 0, j = 0; j < 8; j++) { if (h[j] === 0) { x += 32; continue; } return x + Math.clz32(h[j]); }
    return x;
  }
  var k = 0;
  // In slices of a fifth of a second: a hidden tab runs timers once a second, so each slice has to count.
  function work() {
    var stop = Date.now() + 200, end;
    do {
      for (end = k + 2000; k < end; k++) if (zeros(k) >= bits) {
        document.cookie = 'hc_pass=' + seed + '.' + k + '; Path=/; Max-Age=43200; SameSite=Lax';
        location.reload();
        return;
      }
    } while (Date.now() < stop);
    setTimeout(work, 0);
  }
  setTimeout(work, 30);
})();
"#;

/// The page a challenged visitor gets. Plain text in two languages: it is shown before the site's own pages.
pub fn challenge_page(seed: &str, bits: u32) -> String {
    format!(
        "<!doctype html><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><meta name=\"robots\" content=\"noindex\"><title>…</title>\
         <body style=\"margin:0;min-height:100vh;display:grid;place-items:center;font:16px/1.6 system-ui,-apple-system,'PingFang SC',sans-serif;color:#1d1d1f;background:#f5f5f7\">\
         <main style=\"max-width:22em;padding:24px;text-align:center\"><p>正在确认这是一次正常的访问，马上就好。</p><p style=\"color:#6e6e73;font-size:14px\">Checking that this is a normal visit. One moment.</p>\
         <noscript><p>这一步需要浏览器运行 JavaScript。<br>This step needs JavaScript.</p></noscript></main>\
         <script src=\"/_hc/shield.js\" data-seed=\"{seed}\" data-bits=\"{bits}\"></script>"
    )
}
