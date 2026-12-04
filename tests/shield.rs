//! The shield: the kernel guards everything the environment serves. Rate limits, crawlers, probes and the
//! proof-of-work challenge; what was stopped is on record for the admin.

mod common;

use axum::http::{header, Request, StatusCode};
use cms_harness::shield::{self, Config, Mode, Shield, Verdict};
use common::*;
use sha2::{Digest, Sha256};
use std::time::{Duration, Instant};
use tower::ServiceExt;

const CHROME: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0 Safari/537.36";

/// A visitor's GET of `path`.
fn get(s: &Shield, client: &str, path: &str, ua: &str, at: Instant) -> Verdict {
    s.check(client, None, "GET", path, ua, None, false, at)
}

/// The nonce a browser would find for a challenge.
fn solve(seed: &str) -> String {
    (0u64..).map(|n| n.to_string()).find(|n| shield::leading_zero_bits(&Sha256::digest(format!("{seed}.{n}"))) >= shield::BITS).unwrap()
}

#[test]
fn a_client_gets_so_many_requests_a_minute_and_a_fresh_count_the_next() {
    let (s, t) = (Shield::default(), Instant::now());
    let limit = Config::default().per_minute;
    for i in 0..limit {
        assert_eq!(get(&s, "1.1.1.1", "/api/v1/content/news", CHROME, t), Verdict::Pass, "request {i}");
    }
    assert_eq!(get(&s, "1.1.1.1", "/api/v1/content/news", CHROME, t), Verdict::Limited);
    assert_eq!(get(&s, "2.2.2.2", "/api/v1/content/news", CHROME, t), Verdict::Pass, "each client has its own count");
    assert_eq!(get(&s, "1.1.1.1", "/api/v1/content/news", CHROME, t + Duration::from_secs(61)), Verdict::Pass);
}

#[test]
fn a_client_that_keeps_going_over_is_shut_out_for_a_while() {
    let (s, mut t) = (Shield::default(), Instant::now());
    let limit = Config::default().per_minute;
    for _minute in 0..3 {
        for _ in 0..=limit {
            get(&s, "1.1.1.1", "/api/v1/content/news", CHROME, t);
        }
        t += Duration::from_secs(61);
    }
    assert!(matches!(get(&s, "1.1.1.1", "/api/v1/content/news", CHROME, t), Verdict::Blocked(_)), "three minutes over the limit");
    assert_eq!(get(&s, "1.1.1.1", "/api/v1/content/news", CHROME, t + Duration::from_secs(11 * 60)), Verdict::Pass, "and let back in later");
}

#[test]
fn asking_for_a_scanners_path_shuts_the_client_out_at_once() {
    for probe in ["/wp-login.php", "/.env", "/.git/config", "/phpmyadmin/index.php", "/cgi-bin/luci", "/vendor/phpunit/phpunit/src/Util/PHP/eval-stdin.php"] {
        let (s, t) = (Shield::default(), Instant::now());
        assert!(matches!(get(&s, "1.1.1.1", probe, CHROME, t), Verdict::Blocked(_)), "{probe}");
        assert!(matches!(get(&s, "1.1.1.1", "/", CHROME, t), Verdict::Blocked(_)), "{probe}: the next page too");
        assert_eq!(get(&s, "2.2.2.2", "/", CHROME, t), Verdict::Pass);
    }
}

#[test]
fn declared_crawlers_are_sorted_search_engines_in_ai_crawlers_and_tools_out() {
    let (s, t) = (Shield::default(), Instant::now());
    for ua in ["Mozilla/5.0 (compatible; GPTBot/1.2; +https://openai.com/gptbot)", "Mozilla/5.0 (compatible; ClaudeBot/1.0)", "CCBot/2.0", "Mozilla/5.0 (compatible; Bytespider)"] {
        assert!(matches!(get(&s, ua, "/news/first", ua, t), Verdict::Blocked(_)), "{ua}");
    }
    for ua in ["python-requests/2.32", "Scrapy/2.11 (+https://scrapy.org)", "curl/8.4.0", "Mozilla/5.0 HeadlessChrome/130.0"] {
        assert!(matches!(get(&s, ua, "/news/first", ua, t), Verdict::Blocked(_)), "{ua} on a page");
        assert_eq!(get(&s, ua, "/api/v1/content/news", ua, t), Verdict::Pass, "{ua}: the API is for programs");
    }
    for ua in ["Mozilla/5.0 (compatible; Googlebot/2.1; +http://www.google.com/bot.html)", "Mozilla/5.0 (compatible; Baiduspider/2.0)", "Mozilla/5.0 (compatible; bingbot/2.0)"] {
        assert_eq!(get(&s, ua, "/news/first", ua, t), Verdict::Pass, "{ua}");
    }
}

#[test]
fn reading_page_after_page_brings_the_challenge_and_solving_it_lets_the_client_through() {
    let (s, t) = (Shield::default(), Instant::now());
    let pages = Config::default().pages_per_minute;
    for i in 0..pages {
        assert_eq!(get(&s, "1.1.1.1", &format!("/news/{i}"), CHROME, t), Verdict::Pass, "page {i}");
    }
    assert_eq!(get(&s, "1.1.1.1", "/news/more", CHROME, t), Verdict::Challenge);
    assert_eq!(get(&s, "1.1.1.1", "/style.css", CHROME, t), Verdict::Pass, "a page's own files are not pages");
    assert_eq!(s.check("1.1.1.1", None, "GET", "/news/more", CHROME, Some(shield::BITS), false, t), Verdict::Pass, "with the challenge solved");
    let google = "Mozilla/5.0 (compatible; Googlebot/2.1)";
    for i in 0..pages + 5 {
        assert_eq!(get(&s, "66.249.1.1", &format!("/news/{i}"), google, t), Verdict::Pass, "search engines are not challenged");
    }
}

#[test]
fn a_solved_challenge_is_good_for_that_client_until_it_expires() {
    let s = Shield::default();
    let (seed, bits) = s.issue("1.1.1.1", CHROME, 1_000);
    assert_eq!(bits, shield::BITS);
    let pass = format!("{seed}.{}", solve(&seed));
    assert_eq!(s.passes(&pass, "1.1.1.1", CHROME, 1_000 + 3600), Some(shield::BITS));
    assert!(s.passes(&pass, "2.2.2.2", CHROME, 1_000 + 3600).is_none(), "another client cannot use it");
    assert!(s.passes(&pass, "1.1.1.1", "curl/8", 1_000 + 3600).is_none(), "nor another browser");
    assert!(s.passes(&pass, "1.1.1.1", CHROME, 1_000 + shield::PASS_SECONDS + 1).is_none(), "expired");
    assert!(s.passes(&format!("{seed}.0"), "1.1.1.1", CHROME, 1_000 + 3600).is_none(), "the work was not done");
    let forged = format!("9{}", &pass[1..]);
    assert!(s.passes(&forged, "1.1.1.1", CHROME, 1_000 + 3600).is_none(), "a seed we did not sign");
    assert!(Shield::default().passes(&pass, "1.1.1.1", CHROME, 1_000 + 3600).is_none(), "another server's seed");
    assert!(s.passes("", "1.1.1.1", CHROME, 1_000).is_none() && s.passes("a.b", "1.1.1.1", CHROME, 1_000).is_none());
    // The work it says it asks for is signed with it: a pass cannot claim less.
    let cheaper = pass.replacen(&format!(".{}.", shield::BITS), ".8.", 1);
    assert!(s.passes(&cheaper, "1.1.1.1", CHROME, 1_000 + 3600).is_none());
}

#[test]
fn the_modes_and_the_block_list() {
    let t = Instant::now();
    let off = Shield::default();
    off.set_config(Config { mode: Mode::Off, ..Config::default() });
    assert_eq!(get(&off, "1.1.1.1", "/.env", "GPTBot", t), Verdict::Pass, "off stops nothing");

    let strict = Shield::default();
    strict.set_config(Config { mode: Mode::Strict, ..Config::default() });
    assert_eq!(get(&strict, "1.1.1.1", "/", CHROME, t), Verdict::Challenge, "strict: every visitor proves they run a browser");
    assert_eq!(get(&strict, "1.1.1.1", "/api/v1/content/news", CHROME, t), Verdict::Pass);
    assert_eq!(get(&strict, "1.1.1.1", "/admin/login", CHROME, t), Verdict::Pass, "the admin stays reachable");

    let listed = Shield::default();
    listed.set_config(Config { blocked: vec!["9.9.9.9".into()], ..Config::default() });
    assert!(matches!(get(&listed, "9.9.9.9", "/", CHROME, t), Verdict::Blocked(_)));
    assert_eq!(get(&listed, "9.9.9.9", "/admin/login", CHROME, t), Verdict::Pass, "a blocked admin is not locked out of the admin");
    assert_eq!(get(&listed, "9.9.9.8", "/", CHROME, t), Verdict::Pass);
}

async fn fetch(app: &cms_harness::Shared, path: &str, ua: &str) -> (StatusCode, String) {
    let req = Request::get(path).header(header::USER_AGENT, ua).body(axum::body::Body::empty()).unwrap();
    let resp = cms_harness::api::router(app.clone()).oneshot(req).await.unwrap();
    let s = resp.status();
    let b = http_body_util::BodyExt::collect(resp.into_body()).await.unwrap().to_bytes();
    (s, String::from_utf8_lossy(&b).into_owned())
}

#[tokio::test]
async fn the_site_refuses_ai_crawlers_and_says_so_in_robots_txt() {
    let app = app();
    assert_eq!(fetch(&app, "/", CHROME).await.0, StatusCode::OK);
    assert_eq!(fetch(&app, "/", "Mozilla/5.0 (compatible; GPTBot/1.2)").await.0, StatusCode::FORBIDDEN);
    let robots = fetch(&app, "/robots.txt", CHROME).await.1;
    assert!(robots.contains("User-agent: GPTBot\nDisallow: /"), "{robots}");
    assert!(robots.contains("User-agent: *\nAllow: /"), "everyone else is still welcome: {robots}");
}

#[tokio::test]
async fn a_probe_is_refused_and_recorded_and_the_admin_shows_nothing_of_it() {
    let app = app();
    assert_eq!(fetch(&app, "/wp-login.php", CHROME).await.0, StatusCode::FORBIDDEN);
    assert_eq!(fetch(&app, "/", CHROME).await.0, StatusCode::FORBIDDEN, "the same client's next request");
    let events = shield::events(&app.ledger().conn(), 10).unwrap();
    assert_eq!((events[0]["kind"].as_str(), events[0]["path"].as_str()), (Some("probe"), Some("/wp-login.php")), "{events:?}");

    // Protection is not something the admin shows or sets: it is on, as the code says.
    let session = admin_session(&app, "builder").await;
    let cookie = session.0.clone();
    assert_eq!(get_with(&app, "/admin/shield", Some(&cookie)).await.0, StatusCode::NOT_FOUND);
    assert!(post_form(&app, "/admin/shield", Some(&session), &[("mode", "off")]).await.0.is_client_error());
    for path in ["/admin", "/admin/settings"] {
        let (s, _, page) = get_with(&app, path, Some(&cookie)).await;
        assert_eq!(s, StatusCode::OK, "the admin is not shut out with the visitor");
        for word in ["防护", "反爬", "爬虫", "封禁", "/admin/shield"] {
            assert!(!page.contains(word), "{path} mentions {word}");
        }
    }
}

#[tokio::test]
async fn strict_mode_serves_the_challenge_and_a_solved_one_lets_the_visitor_in() {
    let app = app();
    assert_eq!(fetch(&app, "/", CHROME).await.0, StatusCode::OK);
    // Only code changes the level.
    app.shield.set_config(Config { mode: Mode::Strict, ..Config::default() });

    let (s, page) = fetch(&app, "/", CHROME).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert!(page.contains("/_hc/shield.js") && page.contains("data-seed="), "{page}");
    let (s, js) = fetch(&app, "/_hc/shield.js", CHROME).await;
    assert_eq!(s, StatusCode::OK);
    assert!(js.contains("hc_pass"));

    // What the page's script does: find the nonce, keep it in a cookie, ask again.
    let seed = page.split("data-seed=\"").nth(1).unwrap().split('"').next().unwrap().to_string();
    let req = Request::get("/").header(header::USER_AGENT, CHROME).header(header::COOKIE, format!("hc_pass={seed}.{}", solve(&seed))).body(axum::body::Body::empty()).unwrap();
    assert_eq!(cms_harness::api::router(app.clone()).oneshot(req).await.unwrap().status(), StatusCode::OK);
}

#[test]
fn the_level_out_of_the_box_is_the_full_one() {
    let c = Config::default();
    assert_eq!(c.mode, Mode::Standard);
    assert!(c.block_ai && c.block_tools && c.per_minute <= 240 && c.pages_per_minute <= 40);
    // Nothing saved in the database turns it down.
    let app = app();
    app.ledger().conn().execute("INSERT INTO site_settings(key, value) VALUES ('shield', '{\"mode\":\"off\"}')", []).unwrap();
    let again = cms_harness::App::new(common::ledger(), common::store(), common::scratch::dir(), "http://127.0.0.1:4200".into(), "x".into());
    assert_eq!(again.shield.config().mode, Mode::Standard);
}

#[test]
fn the_trap_shuts_out_what_follows_it_and_turns_a_search_engine_away() {
    let (s, t) = (Shield::default(), Instant::now());
    assert_eq!(get(&s, "1.1.1.1", "/news/1", CHROME, t), Verdict::Pass);
    assert_eq!(get(&s, "1.1.1.1", "/_hc/t/0123456789", CHROME, t), Verdict::Blocked("trap"));
    assert!(matches!(get(&s, "1.1.1.1", "/news/2", CHROME, t), Verdict::Blocked(_)), "shut out after");
    let google = "Mozilla/5.0 (compatible; Googlebot/2.1)";
    assert_eq!(get(&s, "66.249.1.1", "/_hc/t/0123456789", google, t), Verdict::Blocked("trap"));
    assert_eq!(get(&s, "66.249.1.1", "/news/2", google, t), Verdict::Pass, "a search engine is turned away, not shut out");
}

#[test]
fn a_network_counts_together_what_its_addresses_do() {
    let (s, t) = (Shield::default(), Instant::now());
    let limit = Config::default().per_minute;
    // Eleven addresses of one /24, each under its own limit, are over the network's.
    let mut limited = 0;
    for host in 1..=11 {
        for _ in 0..limit - 1 {
            if get(&s, &format!("5.6.7.{host}"), "/api/v1/content/news", CHROME, t) == Verdict::Limited {
                limited += 1;
            }
        }
    }
    assert_eq!(limited, 11 * (limit - 1) - 10 * limit, "everything past ten addresses' worth waits");
    assert_eq!(get(&s, "5.6.8.1", "/api/v1/content/news", CHROME, t), Verdict::Pass, "another network is not held up");
    assert_eq!(get(&s, "5.6.7.12", "/api/v1/content/news", CHROME, t + Duration::from_secs(61)), Verdict::Pass, "the next minute");
}

#[test]
fn the_content_api_hands_one_client_so_many_records_a_minute() {
    let (s, t) = (Shield::default(), Instant::now());
    assert!(s.spend("1.1.1.1", shield::RECORDS_PER_MINUTE, t));
    assert!(!s.spend("1.1.1.1", 1, t), "one more is too many");
    assert!(s.spend("1.1.1.2", 100, t), "another address has its own");
    assert!(s.spend("1.1.1.1", 100, t + Duration::from_secs(61)), "the next minute");
}

#[test]
fn a_client_that_reads_on_fast_after_passing_is_asked_again_for_more_work() {
    let (s, t) = (Shield::default(), Instant::now());
    let pages = Config::default().pages_per_minute;
    let passed = Some(shield::BITS);
    let mut asked = None;
    for i in 0..pages * 4 {
        if s.check("1.1.1.1", None, "GET", &format!("/news/{i}"), CHROME, passed, false, t) == Verdict::Challenge {
            asked = Some(i);
            break;
        }
    }
    assert_eq!(asked, Some(pages * 3), "a person reads nowhere near this fast");
    assert_eq!(s.check("1.1.1.1", None, "GET", "/news/x", CHROME, passed, false, t), Verdict::Challenge, "the old pass is not enough now");
    let (_, bits) = s.issue("1.1.1.1", CHROME, 1_000);
    assert_eq!(bits, shield::BITS + 2);
    assert_eq!(s.check("1.1.1.1", None, "GET", "/news/y", CHROME, Some(bits), false, t), Verdict::Pass);
}

#[tokio::test]
async fn every_live_page_carries_the_trap_and_robots_keep_out_of_it() {
    let app = app();
    ok(&app, &builder(), "write_site_file", serde_json::json!({"path": "index.html", "content": "<html><body><h1>首页</h1></body></html>", "note": "x"}));
    publish_all(&app);
    let (_, page) = fetch(&app, "/", CHROME).await;
    let at = page.find("/_hc/t/").expect("the trap is on the page");
    assert!(page[at..].find("</body>").is_some(), "inside the body: {page}");
    assert!(fetch(&app, "/robots.txt", CHROME).await.1.contains("Disallow: /_hc/"));
}

#[tokio::test]
async fn copying_a_collection_through_the_api_is_held_to_a_budget_a_key_is_not() {
    let app = app();
    ok(&app, &builder(), "create_collection", serde_json::json!({"name": "news", "title": "新闻", "read": "public", "note": "x",
        "fields": [{"name": "title", "title": "标题", "type": "text"}]}));
    ok(&app, &builder(), "write_site_file", serde_json::json!({"path": "_fn/fill.js", "note": "x",
        "content": "export default function () { db.create('news', Array.from({ length: 100 }, (_, i) => ({ title: 't' + i }))); return {}; }"}));
    publish_all(&app);
    assert!(post_json(&app, "/_fn/fill", None, serde_json::json!({})).await.0.is_success());
    let page = "/api/v1/content/news?limit=100&total=false";
    let rounds = shield::RECORDS_PER_MINUTE / 100;
    for i in 0..rounds {
        assert_eq!(common::get(&app, page, None).await.0, StatusCode::OK, "page {i}");
    }
    let (s, _, v) = common::get(&app, page, None).await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS, "{v}");
    let k = key(&app, &[]);
    assert_eq!(common::get(&app, page, Some(&k)).await.0, StatusCode::OK, "a program with a key is not counted");
    assert_eq!(common::get(&app, page, Some("not-a-key")).await.0, StatusCode::TOO_MANY_REQUESTS, "a key that is not one counts as none");
}

#[test]
fn an_ipv6_client_is_its_slash_64_and_a_mapped_ipv4_is_itself() {
    let key = |s: &str| shield::key_of(s.parse().unwrap());
    assert_eq!(key("2001:db8:1:2:aaaa:bbbb:cccc:dddd"), key("2001:db8:1:2::1"), "one subscriber, one client");
    assert_ne!(key("2001:db8:1:2::1"), key("2001:db8:1:3::1"));
    assert_eq!(key("::ffff:203.0.113.9"), "203.0.113.9");
    assert_eq!(key("203.0.113.9"), "203.0.113.9");
    // The address the proxy in front wrote is the last entry of the last line; what is no address is not believed.
    let mut h = axum::http::HeaderMap::new();
    h.append("x-forwarded-for", "6.6.6.6".parse().unwrap());
    h.append("x-forwarded-for", "7.7.7.7, 2001:db8:1:2:9::9".parse().unwrap());
    let peer = Some("10.0.0.1:1".parse().unwrap());
    assert_eq!(cms_harness::web::client_key(&h, peer, true), key("2001:db8:1:2::"));
    h.append("x-forwarded-for", "not an address".parse().unwrap());
    assert_eq!(cms_harness::web::client_key(&h, peer, true), "10.0.0.1");
}

#[test]
fn a_page_that_makes_a_browser_follow_the_trap_shuts_nobody_out() {
    let (s, t) = (Shield::default(), Instant::now());
    // An <img> on another site, in an email, or in a visitor's text: refused, and the visitor reads on.
    assert_eq!(s.check("1.1.1.1", None, "GET", "/_hc/t/x", CHROME, None, true, t), Verdict::Blocked("trap"));
    assert_eq!(get(&s, "1.1.1.1", "/about", CHROME, t), Verdict::Pass);
    // Going there oneself is what a crawler does.
    assert_eq!(get(&s, "1.1.1.1", "/_hc/t/x", CHROME, t), Verdict::Blocked("trap"));
    assert_eq!(get(&s, "1.1.1.1", "/about", CHROME, t), Verdict::Blocked("out"));
}

#[test]
fn requests_shaped_like_an_attack_are_refused_and_three_shut_the_client_out() {
    for target in ["/search?q=1%27%20UNION%20SELECT%20password", "/p?file=..%2f..%2fetc/shadow", "/p?x=%253Cscript%253Ealert(1)", "/a?id=1+or+1=1", "/x?c=${jndi:ldap://e}", "/p?f=a%00.html"] {
        assert!(shield::hostile(target), "{target}");
    }
    for target in ["/search?q=how+to+select+a+union+rep", "/news/2026-11?page=2", "/about", "/search?q=C%2B%2B+script+ideas", "/p?next=/a/b/../c"] {
        assert_eq!(shield::hostile(target), target.contains("../"), "{target}");
    }
    let (s, t) = (Shield::default(), Instant::now());
    assert_eq!(get(&s, "1.1.1.1", "/search?q=<script>alert(1)</script>", CHROME, t), Verdict::Blocked("attack"));
    assert_eq!(get(&s, "1.1.1.1", "/search?q=drums", CHROME, t), Verdict::Pass, "one odd search shuts nobody out");
    assert_eq!(get(&s, "1.1.1.1", "/x?id=1 union select 1", CHROME, t), Verdict::Blocked("attack"));
    assert_eq!(get(&s, "1.1.1.1", "/x?id=../../etc", CHROME, t), Verdict::Blocked("attack"));
    assert_eq!(get(&s, "1.1.1.1", "/search?q=drums", CHROME, t), Verdict::Blocked("out"));
    // The admin takes any text: a page's source may hold all of it.
    assert_eq!(get(&s, "2.2.2.2", "/admin/tools?content=<script>x</script>", CHROME, t), Verdict::Pass);
}

#[test]
fn asking_for_one_missing_address_after_another_is_a_scan() {
    let (s, t) = (Shield::default(), Instant::now());
    assert!(Shield::counts_misses("GET", "/old-page") && Shield::counts_misses("GET", "/backup.sql") && Shield::counts_misses("GET", "/notes.txt"));
    assert!(!Shield::counts_misses("GET", "/img/gone.png") && !Shield::counts_misses("GET", "/api/v1/content/news/9") && !Shield::counts_misses("GET", "/admin/x"));
    // Any kind of file serving sends as bytes, its extension in any case, is a file of the site: every extension
    // that is not a text one, a scanner's guesses at archives and configs included.
    for file in ["/gallery/IMG_0001.JPG", "/docs/Guide.PDF", "/audio/a.mp3", "/backup.zip", "/site.tar.gz", "/db.bak", "/config.yml", "/web.config"] {
        assert!(!Shield::counts_misses("GET", file), "{file}");
    }
    get(&s, "1.1.1.1", "/a", CHROME, t);
    for i in 0..30 {
        assert!(!s.missed("1.1.1.1", t), "miss {i}: a dead link now and then is no scan");
    }
    assert!(s.missed("1.1.1.1", t));
    assert_eq!(get(&s, "1.1.1.1", "/about", CHROME, t), Verdict::Blocked("out"));
    assert_eq!(get(&s, "1.1.1.1", "/about", CHROME, t + Duration::from_secs(11 * 60)), Verdict::Pass);
}

#[test]
fn the_admins_own_paths_are_counted_and_slowed_but_never_shut_out() {
    let (s, t) = (Shield::default(), Instant::now());
    let most = Config::default().per_minute * 50;
    for i in 0..most {
        assert_eq!(get(&s, "1.1.1.1", "/admin/login", CHROME, t), Verdict::Pass, "request {i}");
    }
    assert_eq!(get(&s, "1.1.1.1", "/_hc/preview/0123/", CHROME, t), Verdict::Limited, "what looks something up is counted");
    assert_eq!(get(&s, "1.1.1.1", "/admin/static/admin.css", CHROME, t), Verdict::Pass, "fixed bytes are not");
    // Shut out of the site, an address keeps its way into the admin.
    assert_eq!(get(&s, "2.2.2.2", "/.env", CHROME, t), Verdict::Blocked("probe"));
    assert_eq!(get(&s, "2.2.2.2", "/about", CHROME, t), Verdict::Blocked("out"));
    assert_eq!(get(&s, "2.2.2.2", "/admin", CHROME, t), Verdict::Pass);
}

#[test]
fn a_surge_of_pages_has_every_visitor_without_a_pass_challenged_for_a_while() {
    let (s, t) = (Shield::default(), Instant::now());
    s.set_config(Config { surge: 50, ..Config::default() });
    // Many addresses, a page each: no single one is over anything.
    for i in 0..50u32 {
        assert_eq!(get(&s, &format!("10.{}.{}.1", i / 200, i % 200), "/", CHROME, t), Verdict::Pass, "visitor {i}");
    }
    assert_eq!(get(&s, "172.16.0.1", "/", CHROME, t), Verdict::Challenge, "the flood is asked to do work");
    assert_eq!(get(&s, "172.16.0.2", "/style.css", CHROME, t), Verdict::Pass, "only pages");
    assert_eq!(get(&s, "172.16.0.3", "/", "Googlebot/2.1", t), Verdict::Pass, "search engines read on");
    // A visitor who solved it reads on, and the surge passes.
    let unix = 1_800_000_000;
    let (seed, _) = s.issue("172.16.0.1", CHROME, unix);
    let passed = s.passes(&format!("{seed}.{}", solve(&seed)), "172.16.0.1", CHROME, unix);
    assert_eq!(s.check("172.16.0.1", None, "GET", "/", CHROME, passed, false, t), Verdict::Pass);
    assert_eq!(get(&s, "172.16.0.4", "/", CHROME, t + Duration::from_secs(6 * 60)), Verdict::Pass);
}

#[test]
fn an_agent_at_work_with_a_key_does_not_use_up_the_same_addresss_visits() {
    let (s, t) = (Shield::default(), Instant::now());
    let limit = Config::default().per_minute;
    // An owner's agent builds through the keyed API while the owner looks at the site from the same machine.
    for i in 0..limit * 4 {
        assert_eq!(s.check("1.1.1.1", None, "POST", "/mcp", "python-urllib/3.9", None, false, t), Verdict::Pass, "keyed call {i}");
    }
    assert_eq!(get(&s, "1.1.1.1", "/api/v1/content/news", CHROME, t), Verdict::Pass, "their own count");
    assert_eq!(get(&s, "1.1.1.1", "/about", CHROME, t), Verdict::Pass);
    // The keyed paths still have a limit of their own.
    for _ in 0..limit * 2 {
        s.check("1.1.1.1", None, "POST", "/mcp", "python-urllib/3.9", None, false, t);
    }
    assert_eq!(s.check("1.1.1.1", None, "POST", "/mcp", "python-urllib/3.9", None, false, t), Verdict::Limited);
    assert_eq!(get(&s, "1.1.1.1", "/about", CHROME, t), Verdict::Pass, "and going over it is not the visitor's doing");
}

/// A member's call of the system's own, with their session.
fn call(s: &Shield, client: &str, token: &str, at: Instant) -> Verdict {
    s.check(client, Some(token), "POST", "/_fn/orders", CHROME, None, false, at)
}

#[test]
fn people_behind_one_address_each_have_their_own_count() {
    let (s, mut t) = (Shield::default(), Instant::now());
    let limit = Config::default().per_minute;
    let office = "203.0.113.7";
    for i in 0..20 {
        s.learn(&format!("token-{i}"), Some(format!("site#{i}")), t);
    }
    // Twenty people in one office, each as busy as one client may be: nobody waits.
    for i in 0..20 {
        for n in 0..limit {
            assert_eq!(call(&s, office, &format!("token-{i}"), t), Verdict::Pass, "member {i}, call {n}");
        }
    }
    // One goes over: only they wait, and three minutes of it shut only them out.
    assert_eq!(call(&s, office, "token-0", t), Verdict::Limited);
    assert_eq!(call(&s, office, "token-1", t), Verdict::Limited, "everyone's count is used up this minute");
    for _minute in 0..3 {
        t += Duration::from_secs(61);
        for _ in 0..=limit {
            call(&s, office, "token-0", t);
        }
    }
    assert!(matches!(call(&s, office, "token-0", t), Verdict::Blocked(_)), "the person is shut out");
    assert_eq!(call(&s, office, "token-1", t), Verdict::Pass, "the others go on");
    assert_eq!(get(&s, office, "/api/v1/content/news", CHROME, t), Verdict::Pass, "and so does the address");
    // The same session from another address is the same person.
    assert!(matches!(call(&s, "198.51.100.1", "token-0", t), Verdict::Blocked(_)));
}

#[test]
fn an_address_cannot_sign_in_again_and_again_to_escape_its_limit() {
    let (s, t) = (Shield::default(), Instant::now());
    let limit = Config::default().per_minute;
    // A session nobody learnt is no person: counted under the address, as before.
    for _ in 0..limit {
        assert_eq!(call(&s, "1.1.1.1", "made-up", t), Verdict::Pass);
    }
    assert_eq!(call(&s, "1.1.1.1", "made-up", t), Verdict::Limited);
    // Many sessions from one address share a count far above one person's, and no more.
    let mut limited = 0;
    for i in 0..30 {
        s.learn(&format!("again-{i}"), Some(format!("site#{i}")), t);
        for _ in 0..limit {
            if call(&s, "2.2.2.2", &format!("again-{i}"), t) == Verdict::Limited {
                limited += 1;
            }
        }
    }
    assert_eq!(limited, 30 * limit - 25 * limit, "everything past twenty-five people's worth waits");
    assert_eq!(call(&s, "3.3.3.3", "again-29", t), Verdict::Pass, "the person, from another address, is not held up");
    // Pages are the address's, session or not.
    s.learn("page-token", Some("site#99".into()), t);
    assert_eq!(s.check("1.1.1.1", Some("page-token"), "GET", "/api/v1/content/news", CHROME, None, false, t), Verdict::Pass, "a call is the person's");
    assert_eq!(get(&s, "1.1.1.1", "/api/v1/content/news", CHROME, t), Verdict::Limited, "the address is still over");
}

#[tokio::test]
async fn twenty_members_in_one_office_call_their_functions_through_the_door() {
    use cms_harness::members;
    let app = app();
    ok(&app, &builder(), "write_site_file", serde_json::json!({"path": "_fn/ping.js", "content": "export default () => 'pong'", "note": "写函数"}));
    publish_all(&app);
    let hash = cms_harness::auth::hash_password("long-enough-1");
    let tokens: Vec<String> = (0..20).map(|i| members::signup_finish(&app.site().conn(), &format!("m{i}@example.com"), &hash, "", "").unwrap()).collect();
    let call = |token: &str| {
        let req = Request::post("/_fn/ping").header(header::USER_AGENT, CHROME).header(header::AUTHORIZATION, format!("Bearer {token}")).body(axum::body::Body::empty()).unwrap();
        let app = app.clone();
        async move { cms_harness::api::router(app).oneshot(req).await.unwrap().status() }
    };
    // Every request here comes from one address: together far more than one client's minute.
    let per = Config::default().per_minute / 8;
    for (i, token) in tokens.iter().enumerate() {
        for n in 0..per {
            assert_eq!(call(token).await, StatusCode::OK, "member {i}, call {n}");
        }
    }
    // One member keeps going: only they are refused.
    let mut refused = false;
    for _ in 0..Config::default().per_minute {
        refused |= call(&tokens[0]).await == StatusCode::TOO_MANY_REQUESTS;
    }
    assert!(refused);
    assert_eq!(call(&tokens[1]).await, StatusCode::OK, "the others go on");
}

// ---- an address a system's back end answers is a call, wherever it lies ----

#[test]
fn an_address_a_route_answers_is_a_call_and_not_a_page() {
    let (s, t) = (Shield::default(), Instant::now());
    let routed = |client: &str, ua: &str, at: Instant| s.check_routed(client, None, "GET", "/session/me", true, false, false, ua, None, false, at);
    // A program may ask it, as it may ask anything under /api: an app, another server, a script.
    for ua in ["curl/8.4.0", "python-requests/2.32", "axios/1.7.2", "okhttp/4.12.0", "Go-http-client/2.0"] {
        assert!(matches!(get(&s, ua, "/session/me", ua, t), Verdict::Blocked(_)) || ua.starts_with("okhttp"), "{ua}: unrouted, the same address is a page");
        assert_eq!(routed(&format!("r-{ua}"), ua, t), Verdict::Pass, "{ua}");
    }
    // It is never answered with a challenge, which only a browser showing a page could solve.
    let pages = Config::default().pages_per_minute;
    for i in 0..pages + 20 {
        assert_eq!(routed("9.9.9.9", CHROME, t), Verdict::Pass, "call {i}");
    }
    // And it is counted like any call: the limit of a minute holds.
    let limit = Config::default().per_minute;
    let mut over = Verdict::Pass;
    for _ in 0..=limit {
        over = routed("8.8.8.8", "curl/8.4.0", t);
    }
    assert_eq!(over, Verdict::Limited);
}

#[tokio::test]
async fn a_route_outside_api_answers_a_program_as_soon_as_it_is_published() {
    let app = app();
    let b = builder();
    ok(&app, &b, "write_site_file", serde_json::json!({ "path": "_server/_fn/me.js", "content": "export default () => ({ me: 1 })", "note": "t" }));
    ok(&app, &b, "write_site_file", serde_json::json!({ "path": "about.html", "content": "<h1>关于</h1>", "note": "t" }));
    publish_all(&app);
    // No route yet: the address is a page that is not there, and a program is turned away from pages.
    assert_eq!(fetch(&app, "/session/me", "curl/8.4.0").await.0, StatusCode::FORBIDDEN);
    write_routes(&app, "site", r#"[{"method": "GET", "path": "/session/me", "fn": "me"}, {"method": "GET", "path": "/v2/orders/:id", "fn": "me"}]"#);
    publish_all(&app);
    // Published, the very next request finds it: the shield goes by the routes the system holds now.
    for path in ["/session/me", "/v2/orders/12"] {
        let (status, body) = fetch(&app, path, "okhttp/4.12.0").await;
        assert_eq!((status, body.as_str()), (StatusCode::OK, r#"{"me":1}"#), "{path}");
        assert_eq!(fetch(&app, path, "curl/8.4.0").await.0, StatusCode::OK, "{path}");
    }
    // A page stays a page: programs that read pages are still turned away from it.
    assert_eq!(fetch(&app, "/about", "curl/8.4.0").await.0, StatusCode::FORBIDDEN);
    assert_eq!(fetch(&app, "/about", CHROME).await.0, StatusCode::OK);
    // Taken out of the routes, the address is a page again.
    ok(&app, &b, "write_site_file", serde_json::json!({ "path": "_server/routes.json", "content": "[]", "note": "t" }));
    publish_all(&app);
    assert_eq!(fetch(&app, "/session/me", "curl/8.4.0").await.0, StatusCode::FORBIDDEN);
}

#[test]
fn a_zip_sent_in_parts_through_the_key_api_is_not_taken_for_a_flood() {
    let (s, now) = (Shield::default(), Instant::now());
    let id = "0123456789abcdef0123456789abcdef";
    // A big zip on a fast line: hundreds of 16 MiB parts in a minute, then the wrap.
    for at in 0..600u64 {
        let v = s.check("203.0.113.9", None, "PUT", &format!("/api/v1/uploads/{id}?at={}", at << 24), "", None, false, now);
        assert_eq!(v, Verdict::Pass, "part {at}");
    }
    assert_eq!(s.check("203.0.113.9", None, "POST", "/api/v1/ends/wrap?upload=x", "", None, false, now), Verdict::Pass);
    // The site's pages are still open to the one who sent them.
    assert_eq!(get(&s, "203.0.113.9", "/", CHROME, now), Verdict::Pass);
}

#[test]
fn a_gallery_of_pictures_in_capitals_is_counted_as_the_sites_files() {
    let (s, t) = (Shield::default(), Instant::now());
    // Five pages of 50 pictures in a minute, each revalidated: over a page's 240, well under a file's 2,400.
    for i in 0..300 {
        assert_eq!(get(&s, "3.3.3.3", &format!("/gallery/IMG_{i:04}.JPG"), CHROME, t), Verdict::Pass, "picture {i}");
    }
}

/// A request from `peer` through the whole door, with `key` as its bearer key (or none).
async fn from(app: &cms_harness::Shared, peer: &str, req: axum::http::request::Builder, key: Option<&str>) -> StatusCode {
    let req = match key {
        Some(k) => req.header(header::AUTHORIZATION, format!("Bearer {k}")),
        None => req,
    };
    let mut req = req.header(header::USER_AGENT, CHROME).body(axum::body::Body::from("{}")).unwrap();
    req.extensions_mut().insert(axum::extract::ConnectInfo(format!("{peer}:50000").parse::<std::net::SocketAddr>().unwrap()));
    cms_harness::api::router(app.clone()).oneshot(req).await.unwrap().status()
}

#[tokio::test]
async fn a_call_to_the_key_api_without_a_valid_key_counts_as_any_other_and_can_shut_the_address_out() {
    let limit = Config::default().per_minute;
    // A minute of wrong and missing keys is the address's minute, as on the content API: not the key API's five.
    let (one, two) = (app(), app());
    let app = one;
    let k = key(&app, &[cms_harness::auth::Scope::Structure]);
    let peer = "203.0.113.7";
    for i in 0..limit {
        let key = if i % 2 == 0 { Some("hc_not_a_key") } else { None };
        assert_eq!(from(&app, peer, Request::post("/api/v1/ends/wrap?end=x&note=x"), key).await, StatusCode::UNAUTHORIZED, "call {i}");
    }
    assert_eq!(from(&app, peer, Request::post("/api/v1/uploads"), Some("hc_not_a_key")).await, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(from(&app, peer, Request::get("/"), None).await, StatusCode::TOO_MANY_REQUESTS, "the pages share that minute");
    assert_eq!(from(&app, peer, Request::get("/api/v1/tools"), Some(&k)).await, StatusCode::OK, "a valid key keeps its own count");
    // Shaped like an attack, three of them shut the address out, as anywhere else.
    let app = two;
    let k = key(&app, &[cms_harness::auth::Scope::Structure]);
    let peer = "203.0.113.8";
    for _ in 0..3 {
        assert_eq!(from(&app, peer, Request::post("/api/v1/ends/wrap?end=x&note=%3Cscript%3E"), Some("hc_not_a_key")).await, StatusCode::FORBIDDEN);
    }
    assert_eq!(from(&app, peer, Request::get("/"), None).await, StatusCode::FORBIDDEN, "shut out");
    assert_eq!(from(&app, peer, Request::get("/api/v1/tools"), None).await, StatusCode::FORBIDDEN, "the key API too, without a key");
    assert_eq!(from(&app, peer, Request::get("/api/v1/tools"), Some(&k)).await, StatusCode::OK, "a valid key still gets through");
    assert_eq!(from(&app, "203.0.113.9", Request::get("/"), None).await, StatusCode::OK, "nobody else is");
}

/// A POST from `client` to `path` on `host`, as a browser sends a form.
async fn posted(app: &cms_harness::Shared, host: &str, path: &str, client: u8) -> (StatusCode, String) {
    posted_from(app, host, path, client, &[]).await
}

/// `posted`, with `headers` besides.
async fn posted_from(app: &cms_harness::Shared, host: &str, path: &str, client: u8, headers: &[(&str, &str)]) -> (StatusCode, String) {
    let peer = std::net::SocketAddr::from(([198, 51, 100, client], 4000));
    let mut req = Request::post(path).header(header::HOST, host).header(header::USER_AGENT, CHROME).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    for (name, value) in headers {
        req = req.header(*name, *value);
    }
    let req = req.extension(axum::extract::ConnectInfo(peer)).body(axum::body::Body::from("name=a")).unwrap();
    let resp = cms_harness::api::router(app.clone()).oneshot(req).await.unwrap();
    let s = resp.status();
    let b = http_body_util::BodyExt::collect(resp.into_body()).await.unwrap().to_bytes();
    (s, String::from_utf8_lossy(&b).into_owned())
}

/// A route lets an address that looks like a probe through only for its own system, on the hosts that system
/// answers: system b's `POST /b.php` is b's on its 端's address and still a probe on the site's; the site's
/// `POST /a.php` is the site's on its own address and still a probe on b's. A refused one shuts its sender out,
/// as any probe does.
#[tokio::test]
async fn a_route_opens_a_probe_shaped_address_only_on_its_own_systems_hosts() {
    let app = app_at("https://example.com");
    let _ = app.env_end_subdomains.set(true);
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    ok(&app, &builder(), "create_system", serde_json::json!({ "name": "b", "title": "B", "note": "建" }));
    ok(&app, &builder(), "set_end", serde_json::json!({ "system": "b", "name": "bend", "title": "B 端", "note": "建" }));
    for (system, path) in [("site", "/a.php"), ("b", "/b.php")] {
        let file = |name: &str, content: String| ok(&app, &builder(), "write_site_file", serde_json::json!({ "system": system, "path": name, "content": content, "note": "写" }));
        file("_server/_fn/hello.js", format!("export default () => 'answered by {system}'"));
        file("_server/routes.json", format!(r#"[{{"method": "POST", "path": "{path}", "fn": "hello"}}]"#));
        file("_server/interface.md", format!("- POST {path}：回答 {system}\n"));
        ok(&app, &builder(), "publish", serde_json::json!({ "system": system, "note": "发布" }));
    }
    let (s, body) = posted(&app, "example.com", "/a.php", 1).await;
    assert!(s == StatusCode::OK && body.contains("answered by site"), "{s} {body}");
    let (s, body) = posted(&app, "bend.example.com", "/b.php", 2).await;
    assert!(s == StatusCode::OK && body.contains("answered by b"), "{s} {body}");

    assert_eq!(posted(&app, "example.com", "/b.php", 3).await.0, StatusCode::FORBIDDEN, "b's route, the site's host");
    assert_eq!(fetch_from(&app, "example.com", "/", 3).await, StatusCode::FORBIDDEN, "shut out");
    assert_eq!(posted(&app, "bend.example.com", "/a.php", 4).await.0, StatusCode::FORBIDDEN, "the site's route, b's host");
    assert_eq!(fetch_from(&app, "bend.example.com", "/", 4).await, StatusCode::FORBIDDEN, "shut out");
    // On the site's own host a request is the surface's whose page it says it came from (`X-HC-End`, a Referer under
    // its folder), as the front door hands it on: there b's route answers it, so it is b's own address.
    for (n, from) in [(7, ("x-hc-end", "bend")), (8, ("referer", "https://example.com/bend/contact"))] {
        let (s, body) = posted_from(&app, "example.com", "/b.php", n, &[from]).await;
        assert!(s == StatusCode::OK && body.contains("answered by b"), "{from:?}: {s} {body}");
    }
    // An address neither names stays a probe on both.
    assert_eq!(posted(&app, "example.com", "/c.php", 5).await.0, StatusCode::FORBIDDEN);
    assert_eq!(posted(&app, "bend.example.com", "/c.php", 6).await.0, StatusCode::FORBIDDEN);
}

/// A visitor's GET of `path` on `host` from `client`, by its status.
async fn fetch_from(app: &cms_harness::Shared, host: &str, path: &str, client: u8) -> StatusCode {
    let peer = std::net::SocketAddr::from(([198, 51, 100, client], 4000));
    let req = Request::get(path).header(header::HOST, host).header(header::USER_AGENT, CHROME).extension(axum::extract::ConnectInfo(peer));
    cms_harness::api::router(app.clone()).oneshot(req.body(axum::body::Body::empty()).unwrap()).await.unwrap().status()
}
