//! Settings → 管理员: the top account appoints the admins and gives each the surfaces they manage. Nobody else
//! does, and an admin with surfaces of their own is given their own two rows of Settings and no word of the rest.
mod common;
use axum::http::{header, HeaderMap, StatusCode};
use cms_harness::auth::{self, Scope};
use cms_harness::channels::link::{self, Kind};
use cms_harness::web::session;
use cms_harness::{chat, Shared};
use common::*;
use serde_json::json;

type Session = (String, String);

/// Signs in to an account there already is.
async fn log_in(app: &Shared, email: &str, password: &str) -> Session {
    let (status, headers, body) = post_form(app, "/admin/login", None, &[("email", email), ("password", password)]).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "login failed: {body}");
    let cookie = headers[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap().to_string();
    let csrf = user(app, &cookie).csrf;
    (cookie, csrf)
}

/// Makes an admin and signs in as them. The first one made in a test is the top account.
async fn sign_in(app: &Shared, email: &str, role: &str) -> Session {
    auth::create_admin(&app.conn(), email, role, Some("secret-pass")).unwrap();
    log_in(app, email, "secret-pass").await
}

fn user(app: &Shared, cookie: &str) -> session::AdminUser {
    let mut h = HeaderMap::new();
    h.insert(header::COOKIE, cookie.parse().unwrap());
    session::from_cookie(&app.conn(), &h).expect("the session is still there")
}

fn id_of(app: &Shared, email: &str) -> i64 {
    app.conn().query_row("SELECT id FROM admins WHERE email = ?1", [email], |r| r.get(0)).unwrap()
}

fn ends_of(app: &Shared, email: &str) -> Option<Vec<String>> {
    let id = id_of(app, email);
    auth::ends_of(&app.conn(), id)
}

/// Gives an admin surfaces as the kernel does, without the screen.
fn give(app: &Shared, email: &str, list: &[&str]) {
    let id = id_of(app, email);
    auth::set_ends(&app.conn(), id, names(list).as_deref()).unwrap();
}

fn names(list: &[&str]) -> Option<Vec<String>> {
    Some(list.iter().map(|s| s.to_string()).collect())
}

fn surface(app: &Shared, name: &str, title: &str) {
    ok(app, &builder(), "set_end", json!({ "name": name, "title": title, "note": "建" }));
}

async fn settings(app: &Shared, s: &Session) -> String {
    let (status, _, page) = get_with(app, "/admin/settings", Some(&s.0)).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_only_admin_js(&page);
    page
}

/// The admins row of the page.
fn section(page: &str) -> &str {
    let start = page.find("id=\"s-admins\"").expect("the admins row");
    &page[start..start + page[start..].find("</details>\n\n").unwrap_or(page.len() - start)]
}

/// One admin's line in the list.
fn line<'a>(page: &'a str, email: &str) -> &'a str {
    let at = page.find(&format!("<strong>{email}</strong>")).unwrap_or_else(|| panic!("{email} is not listed: {}", section(page)));
    &page[at..at + page[at..].find("</li>").unwrap()]
}

/// Every admin as the table has them, the password and the surfaces included, and how many sessions there are.
fn accounts(app: &Shared) -> (Vec<String>, i64, i64) {
    let conn = app.conn();
    let rows = conn
        .prepare("SELECT email || ' ' || role || ' ' || password_hash || ' ' || coalesce(ends, 'whole') FROM admins ORDER BY id")
        .unwrap()
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    (rows, conn.query_row("SELECT count(*) FROM admins WHERE top = 1", [], |r| r.get(0)).unwrap(), conn.query_row("SELECT count(*) FROM admin_sessions", [], |r| r.get(0)).unwrap())
}

fn location(h: &HeaderMap) -> &str {
    h[header::LOCATION].to_str().unwrap()
}

#[tokio::test]
async fn the_top_account_gives_an_admin_surfaces_and_takes_them_back() {
    let app = app();
    let boss = sign_in(&app, "boss@test", "builder").await;
    let second = sign_in(&app, "second@test", "builder").await;
    assert!(user(&app, &boss.0).top, "whoever made the environment");
    assert!(!user(&app, &second.0).top && user(&app, &second.0).whole(), "a later admin: not top, the whole environment until told otherwise");
    surface(&app, "teacher", "老师端");
    surface(&app, "student", "学生端");
    let to = format!("/admin/settings/admins/{}/ends", id_of(&app, "second@test"));

    let page = settings(&app, &boss).await;
    let mine = line(&page, "boss@test");
    assert!(mine.contains("最高管理员") && mine.contains("管理整个环境"), "{mine}");
    assert!(!mine.contains("<form"), "nothing to do to the top account: {mine}");
    let theirs = line(&page, "second@test");
    assert!(theirs.contains("搭建者") && theirs.contains("管理整个环境") && !theirs.contains("最高管理员"), "{theirs}");
    assert!(theirs.contains(&format!("action=\"{to}\"")) && theirs.contains("value=\"whole\" checked"), "{theirs}");
    for offered in ["value=\"\">网站<", "value=\"teacher\">老师端<", "value=\"student\">学生端<"] {
        assert!(theirs.contains(offered), "{offered} in {theirs}");
    }
    assert!(section(&page).contains("也不会知道后台里还有别的东西"), "what picking surfaces means is said on the screen");

    // Given two: the row says so, and their very next request is within them.
    let (status, headers, _) = post_form(&app, &to, Some(&boss), &[("reach", "ends"), ("end", ""), ("end", "teacher")]).await;
    assert_eq!((status, location(&headers)), (StatusCode::SEE_OTHER, "/admin/settings?saved=ends#s-admins"));
    assert_eq!(ends_of(&app, "second@test"), names(&["", "teacher"]));
    let now = user(&app, &second.0);
    assert_eq!(now.ends, names(&["", "teacher"]), "the session is the same one, and already theirs alone");
    assert!(!now.actor().can(Scope::Structure) && now.actor().can(Scope::Publish), "no structure, whatever the role");
    let (_, _, page) = get_with(&app, "/admin/settings?saved=ends", Some(&boss.0)).await;
    let theirs = line(&page, "second@test");
    assert!(theirs.contains("只管理 网站、老师端") && !theirs.contains("管理整个环境"), "{theirs}");
    assert!(theirs.contains("value=\"ends\" checked") && theirs.contains("value=\"\" checked") && theirs.contains("value=\"teacher\" checked") && theirs.contains("value=\"student\">"), "{theirs}");
    assert!(section(&page).contains("已保存。这位管理员下次打开页面") && page.contains("id=\"s-admins\" name=\"set\" open"), "{}", section(&page));

    // A choice that says nothing, or names no surface there is, changes nothing.
    for (fields, said) in [
        (vec![("reach", "ends")], "请至少勾选一个端"),
        (vec![("reach", "ends"), ("end", "nowhere")], "没有“nowhere”这个端"),
        (vec![("end", "student")], "请选“整个环境”"),
    ] {
        let (status, _, page) = post_form(&app, &to, Some(&boss), &fields).await;
        assert!(status == StatusCode::BAD_REQUEST && page.contains(said), "{said}: {status}");
        assert_eq!(ends_of(&app, "second@test"), names(&["", "teacher"]), "{said}");
    }
    let (status, _, page) = post_form(&app, "/admin/settings/admins/999/ends", Some(&boss), &[("reach", "whole")]).await;
    assert!(status == StatusCode::BAD_REQUEST && page.contains("管理员 999 不存在"), "{status}");

    // And back to the whole environment.
    assert_eq!(post_form(&app, &to, Some(&boss), &[("reach", "whole"), ("end", "student")]).await.0, StatusCode::SEE_OTHER);
    assert_eq!(ends_of(&app, "second@test"), None);
    assert!(user(&app, &second.0).whole() && user(&app, &second.0).actor().can(Scope::Structure));
    assert!(line(&settings(&app, &boss).await, "second@test").contains("管理整个环境"));
}

#[tokio::test]
async fn nobody_but_the_top_account_manages_admins() {
    let app = app();
    let boss = sign_in(&app, "boss@test", "builder").await;
    let second = sign_in(&app, "second@test", "builder").await;
    let editor = sign_in(&app, "editor@test", "editor").await;
    let desk = sign_in(&app, "desk@test", "builder").await;
    surface(&app, "teacher", "老师端");
    give(&app, "desk@test", &["teacher"]);
    auth::create_admin(&app.conn(), "other@test", "editor", Some("secret-pass")).unwrap();
    let before = accounts(&app);

    for target in ["other@test", "boss@test"] {
        let id = id_of(&app, target);
        let routes: Vec<(String, Vec<(&str, &str)>)> = vec![
            ("/admin/settings/admins".into(), vec![("email", "new@test"), ("role", "editor")]),
            (format!("/admin/settings/admins/{id}/reset"), vec![]),
            (format!("/admin/settings/admins/{id}/delete"), vec![("confirm", "1")]),
            (format!("/admin/settings/admins/{id}/ends"), vec![("reach", "ends"), ("end", "teacher")]),
        ];
        for (path, fields) in &routes {
            for (who, s) in [("a builder who is not top", &second), ("an editor", &editor)] {
                let (status, _, body) = post_form(&app, path, Some(s), fields).await;
                assert!(status == StatusCode::FORBIDDEN && body.starts_with("只有最高管理员可以"), "{path} as {who}: {status} {body}");
            }
            // An admin with surfaces of their own is refused whatever their role, and before the handler is
            // reached: to them the page is not there (the guard in `web::mod`).
            assert_eq!(post_form(&app, path, Some(&desk), fields).await.0, StatusCode::NOT_FOUND, "{path} as an admin with surfaces");
            // The top account without its form's token is nobody.
            assert_eq!(post_form(&app, path, Some(&(boss.0.clone(), second.1.clone())), fields).await.0, StatusCode::FORBIDDEN, "{path} with another session's token");
            assert_eq!(post_form(&app, path, None, fields).await.0, StatusCode::UNAUTHORIZED, "{path} without a session");
        }
    }
    assert_eq!(accounts(&app), before, "nobody added, reset, removed or given surfaces");
    // The password still opens the account.
    log_in(&app, "other@test", "secret-pass").await;
}

#[tokio::test]
async fn the_top_account_cannot_be_removed_reset_by_another_or_given_surfaces() {
    let app = app();
    let boss = sign_in(&app, "boss@test", "builder").await;
    let second = sign_in(&app, "second@test", "builder").await;
    let me = id_of(&app, "boss@test");
    let before = accounts(&app);

    // Not removed, by itself either, with a second builder there or not: asked or confirmed.
    for fields in [vec![], vec![("confirm", "1")]] {
        let (status, _, page) = post_form(&app, &format!("/admin/settings/admins/{me}/delete"), Some(&boss), &fields).await;
        assert!(status == StatusCode::BAD_REQUEST && page.contains("最高管理员的账号不能删除") && !page.contains("确认删除"), "{status}");
    }
    // Not given surfaces: it has everything, always.
    let (status, _, page) = post_form(&app, &format!("/admin/settings/admins/{me}/ends"), Some(&boss), &[("reach", "ends"), ("end", "")]).await;
    assert!(status == StatusCode::BAD_REQUEST && page.contains("最高管理员管理整个环境"), "{status}");
    // Its password is changed with the old one, by itself; another builder resets nothing.
    let (status, _, page) = post_form(&app, &format!("/admin/settings/admins/{me}/reset"), Some(&boss), &[]).await;
    assert!(status == StatusCode::BAD_REQUEST && page.contains("修改密码") && !page.contains("class=\"secret\""), "{status}");
    assert_eq!(post_form(&app, &format!("/admin/settings/admins/{me}/reset"), Some(&second), &[]).await.0, StatusCode::FORBIDDEN);

    assert_eq!(accounts(&app), before);
    let now = user(&app, &boss.0);
    assert!(now.top && now.whole() && now.role == "builder", "still signed in, still everything's");
    log_in(&app, "boss@test", "secret-pass").await;
}

#[tokio::test]
async fn the_last_builder_stays_when_the_top_account_is_an_editor() {
    let app = app();
    let boss = sign_in(&app, "boss@test", "editor").await;
    auth::create_admin(&app.conn(), "only@test", "builder", Some("secret-pass")).unwrap();
    let only = id_of(&app, "only@test");
    // The top account appoints whatever its role: the list is on its page.
    assert!(line(&settings(&app, &boss).await, "only@test").contains("搭建者"));

    let (status, _, page) = post_form(&app, &format!("/admin/settings/admins/{only}/delete"), Some(&boss), &[("confirm", "1")]).await;
    assert!(status == StatusCode::BAD_REQUEST && page.contains("至少要留一位搭建者"), "{status}");
    assert_eq!(id_of(&app, "only@test"), only);

    assert_eq!(post_form(&app, "/admin/settings/admins", Some(&boss), &[("email", "next@test"), ("role", "builder")]).await.0, StatusCode::OK);
    let (status, headers, _) = post_form(&app, &format!("/admin/settings/admins/{only}/delete"), Some(&boss), &[("confirm", "1")]).await;
    assert_eq!((status, location(&headers)), (StatusCode::SEE_OTHER, "/admin/settings"));
    assert_eq!(accounts(&app).0.len(), 2);
}

#[tokio::test]
async fn changing_an_admins_surfaces_ends_what_they_had_under_way() {
    let app = app();
    let boss = sign_in(&app, "boss@test", "builder").await;
    let second = sign_in(&app, "second@test", "builder").await;
    surface(&app, "teacher", "老师端");
    let (mine, theirs) = (user(&app, &boss.0), user(&app, &second.0));
    let to = format!("/admin/settings/admins/{}/ends", theirs.id);
    // A conversation in each of their sessions, and a chat app each, with a conversation of its own.
    let connect = |admin: i64| {
        let id = link::create(&app.conn(), Kind::Telegram, admin, "peer", &json!({ "token": "t" })).unwrap();
        chat::notice(&app, &format!("channel:{id}"), "x".into());
        id
    };
    let talking = |token: &str| app.chat.version(token).0 != 0;
    let begin = || {
        chat::notice(&app, &mine.token_hash, "x".into());
        chat::notice(&app, &theirs.token_hash, "x".into());
        (connect(mine.id), connect(theirs.id))
    };

    for (step, fields) in [
        ("given", vec![("reach", "ends"), ("end", "")]),
        ("widened", vec![("reach", "ends"), ("end", ""), ("end", "teacher")]),
        ("narrowed", vec![("reach", "ends"), ("end", "teacher")]),
        ("the whole environment again", vec![("reach", "whole")]),
    ] {
        let (my_app, their_app) = begin();
        assert!(talking(&theirs.token_hash) && talking(&format!("channel:{their_app}")), "{step}");
        assert_eq!(post_form(&app, &to, Some(&boss), &fields).await.0, StatusCode::SEE_OTHER, "{step}");
        assert!(!talking(&theirs.token_hash), "{step}: their conversation is over");
        assert!(link::get(&app.conn(), their_app).is_none() && !talking(&format!("channel:{their_app}")), "{step}: their chat app is disconnected");
        // They stay signed in, on the same session; nobody else is touched.
        assert_eq!(user(&app, &second.0).token_hash, theirs.token_hash, "{step}");
        assert_eq!(get_with(&app, "/admin/settings", Some(&second.0)).await.0, StatusCode::OK, "{step}");
        assert!(talking(&mine.token_hash) && link::get(&app.conn(), my_app).is_some() && talking(&format!("channel:{my_app}")), "{step}: the top account's own goes on");
    }

    // Saved as it already is: nothing is interrupted.
    assert_eq!(post_form(&app, &to, Some(&boss), &[("reach", "ends"), ("end", "teacher"), ("end", "")]).await.0, StatusCode::SEE_OTHER);
    let (_, their_app) = begin();
    assert_eq!(post_form(&app, &to, Some(&boss), &[("reach", "ends"), ("end", ""), ("end", "teacher")]).await.0, StatusCode::SEE_OTHER);
    assert!(talking(&theirs.token_hash) && link::get(&app.conn(), their_app).is_some());
}

#[tokio::test]
async fn a_builder_who_is_not_the_top_account_sees_no_admins_list() {
    let app = app();
    sign_in(&app, "boss@test", "builder").await;
    let second = sign_in(&app, "second@test", "builder").await;
    let editor = sign_in(&app, "editor@test", "editor").await;
    let page = settings(&app, &second).await;
    assert!(!page.contains("id=\"s-admins\"") && !page.contains("/admin/settings/admins") && !page.contains("boss@test") && !page.contains("editor@test"), "who else there is is the top account's to know");
    // The rest of Settings is theirs as before.
    for row in ["s-model", "s-skills", "s-notes", "s-name", "s-langs", "s-access", "s-channels", "s-hooks", "s-services", "s-look", "s-account", "s-database", "s-address", "s-ends-address"] {
        assert!(page.contains(&format!("id=\"{row}\"")), "{row}");
    }
    // But not the backup: it is the whole database, every admin's account in it, and whoever could take one and
    // put an edited one back would be appointing themselves.
    assert!(!page.contains("id=\"s-backup\"") && !page.contains("/admin/settings/restore"));
    for path in ["/admin/settings/backup", "/admin/settings/restore"] {
        let (status, _, body) = post_form(&app, path, Some(&second), &[("confirm", "yes")]).await;
        assert!(status == StatusCode::FORBIDDEN && body.starts_with("只有最高管理员可以备份和恢复"), "{path}: {status} {body}");
    }
    assert!(page.contains("搭建者，可以改结构和发布"));
    let page = settings(&app, &editor).await;
    assert!(!page.contains("id=\"s-admins\"") && !page.contains("boss@test") && !page.contains("second@test"));
}

#[tokio::test]
async fn an_admin_with_surfaces_is_given_only_their_own_rows_of_settings() {
    let app = app();
    let boss = sign_in(&app, "boss@test", "builder").await;
    surface(&app, "teacher", "老师端");
    surface(&app, "student", "学生端");
    // Things of the whole environment that the page would show a builder.
    auth::create_key(&app.conn(), "仓库的钥匙", &[Scope::Read]).unwrap();
    ok(&app, &builder(), "set_site_notes", json!({ "text": "这是给对话看的规矩", "note": "写说明" }));
    ok(&app, &builder(), "set_site_settings", json!({ "name": "新站名草稿", "note": "改名" }));
    cms_harness::hooks::add(&app.conn(), "https://hooks.example.com/in", "", &["publish".to_string()]).unwrap();

    for (email, role, given) in [("desk@test", "builder", vec!["teacher"]), ("pen@test", "editor", vec![""])] {
        let s = sign_in(&app, email, role).await;
        give(&app, email, &given);
        let page = settings(&app, &s).await;
        // Their look and their account, as they are for anyone.
        assert!(page.contains("id=\"s-look\"") && page.contains("id=\"s-publish\"") && page.contains("id=\"s-account\"") && page.contains(email), "{email}");
        assert!(page.contains("action=\"/admin/settings/appearance\"") && page.contains("action=\"/admin/settings/password\"") && page.contains("action=\"/admin/logout\""), "{email}");
        assert!(page.contains("管理分给你的端，可以改内容和发布") && !page.contains("可以改结构"), "{email}: what they may do, not what the role would");
        // And none of the rest: not a row, not a form, not a word.
        for row in ["s-model", "s-web", "s-skills", "s-notes", "s-name", "s-langs", "s-access", "s-channels", "s-hooks", "s-services", "s-admins", "s-backup", "s-database", "s-address", "s-ends-address"] {
            assert!(!page.contains(&format!("id=\"{row}\"")), "{row} shown to {email}");
        }
        assert_eq!(page.matches("<details class=\"set\"").count(), 3, "{email}");
        // The headings of what is the environment's and the server's are not there to hint at it.
        assert_eq!(page.matches("class=\"set-g\"").count(), 1, "{email}");
        // Nothing that is the whole environment's, anywhere on the page.
        for text in ["boss@test", "新站名草稿", "这是给对话看的规矩", "仓库的钥匙", "hooks.example.com", "SQLite", "Postgres"] {
            assert!(!page.contains(text), "{text} shown to {email}");
        }
        // Nor, among the settings themselves, what the other rows are called, that there is more than was given, or
        // who gives it.
        let rows = &page[page.find("class=\"settings\"").unwrap()..page.find("class=\"set-more\"").unwrap()];
        for text in ["站点名称", "网站语言", "对话用的模型", "联网搜索", "技能", "给对话的说明", "接入你自己的 AI", "MCP 地址", "密钥", "连接聊天软件", "通知", "外部服务", "备份", "数据库", "网址", "整个环境", "管理员", "学生端", "老师端"] {
            assert!(!rows.contains(text), "{text} shown to {email}: {rows}");
        }
        // Nowhere on the page, the sidebar included: the surface that is not theirs, by name or by folder.
        assert!(!page.contains("学生端") && !page.contains("/student/"), "another surface shown to {email}");
        for action in ["keys", "notes", "name", "admins", "model", "backup", "restore", "languages", "web-search", "skills", "address", "subdomains", "channels", "hooks", "services"] {
            assert!(!page.contains(&format!("action=\"/admin/settings/{action}")), "{action} offered to {email}");
        }
        // The top account still sees them all.
        assert!(line(&settings(&app, &boss).await, email).contains("只管理"));
    }
}

#[tokio::test]
async fn an_admin_is_added_with_surfaces_chosen() {
    let app = app();
    let boss = sign_in(&app, "boss@test", "builder").await;
    surface(&app, "teacher", "老师端");
    let page = settings(&app, &boss).await;
    let form = &page[page.find("action=\"/admin/settings/admins\"").unwrap()..];
    assert!(form.contains("value=\"whole\" checked") && form.contains("value=\"\">网站<") && form.contains("value=\"teacher\">老师端<"), "the same choice as an admin's own form");

    let (status, _, page) = post_form(&app, "/admin/settings/admins", Some(&boss), &[("email", "desk@test"), ("role", "builder"), ("reach", "ends"), ("end", "teacher")]).await;
    assert_eq!(status, StatusCode::OK);
    let password = &page[page.find("<code class=\"secret\">").unwrap() + 21..];
    let password = &password[..password.find('<').unwrap()];
    assert!(line(&page, "desk@test").contains("只管理 老师端"), "{}", line(&page, "desk@test"));
    assert_eq!(ends_of(&app, "desk@test"), names(&["teacher"]));
    // From their first sign-in they are within their surfaces, and not the top account.
    let desk = user(&app, &log_in(&app, "desk@test", password).await.0);
    assert!(!desk.top && desk.ends == names(&["teacher"]) && !desk.actor().can(Scope::Structure));

    // A choice that is refused adds nobody.
    for (email, fields, said) in [
        ("none@test", vec![("reach", "ends")], "请至少勾选一个端"),
        ("lost@test", vec![("reach", "ends"), ("end", "nowhere")], "没有“nowhere”这个端"),
        ("odd@test", vec![("reach", "some")], "请选“整个环境”"),
    ] {
        let mut all = vec![("email", email), ("role", "editor")];
        all.extend(fields);
        let (status, _, page) = post_form(&app, "/admin/settings/admins", Some(&boss), &all).await;
        assert!(status == StatusCode::BAD_REQUEST && page.contains(said), "{email}: {status}");
    }
    assert_eq!(accounts(&app).0.len(), 2);

    // The whole environment, chosen or not said.
    for (email, fields) in [("all@test", vec![("reach", "whole"), ("end", "teacher")]), ("plain@test", vec![])] {
        let mut all = vec![("email", email), ("role", "editor")];
        all.extend(fields);
        assert_eq!(post_form(&app, "/admin/settings/admins", Some(&boss), &all).await.0, StatusCode::OK, "{email}");
        assert_eq!(ends_of(&app, email), None, "{email}");
    }
}

#[tokio::test]
async fn the_admins_row_reads_in_english() {
    let app = app();
    let boss = sign_in(&app, "boss@test", "builder").await;
    ok(&app, &builder(), "set_end", json!({ "name": "teacher", "title": "Teachers", "note": "n" }));
    sign_in(&app, "desk@test", "editor").await;
    let to = format!("/admin/settings/admins/{}/ends", id_of(&app, "desk@test"));
    assert_eq!(post_form(&app, &to, Some(&boss), &[("reach", "ends"), ("end", ""), ("end", "teacher")]).await.0, StatusCode::SEE_OTHER);
    assert_eq!(post_form(&app, "/admin/settings/appearance", Some(&boss), &[("lang", "en")]).await.0, StatusCode::SEE_OTHER);
    let chinese = |text: &str| text.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c));

    let (_, _, page) = get_with(&app, "/admin/settings?saved=ends", Some(&boss.0)).await;
    assert!(line(&page, "desk@test").contains("Manages only Site, Teachers"), "{}", line(&page, "desk@test"));
    assert!(!chinese(section(&page)), "{}", section(&page));
    // What a refusal says, on the page and as a plain answer.
    for fields in [vec![("reach", "ends")], vec![("reach", "ends"), ("end", "x")], vec![]] {
        let (status, _, page) = post_form(&app, &to, Some(&boss), &fields).await;
        let said = &page[page.find("role=\"alert\"").unwrap()..];
        assert!(status == StatusCode::BAD_REQUEST && !chinese(&said[..said.find("</p>").unwrap()]), "{said}");
    }
    let me = id_of(&app, "boss@test");
    for path in [format!("/admin/settings/admins/{me}/ends"), format!("/admin/settings/admins/{me}/delete")] {
        let (_, _, page) = post_form(&app, &path, Some(&boss), &[("reach", "whole")]).await;
        let said = &page[page.find("role=\"alert\"").unwrap()..];
        assert!(!chinese(&said[..said.find("</p>").unwrap()]), "{said}");
    }
    let desk = log_in(&app, "desk@test", "secret-pass").await;
    post_form(&app, "/admin/settings/appearance", Some(&desk), &[("lang", "en")]).await;
    let (status, _, body) = post_form(&app, &to, Some(&desk), &[("reach", "whole")]).await;
    assert!(status == StatusCode::NOT_FOUND && !chinese(&body), "{body}");
    let (_, _, page) = get_with(&app, "/admin/settings", Some(&desk.0)).await;
    let account = &page[page.find("id=\"s-account\"").unwrap()..];
    assert!(account.contains("Manages the surfaces given to you"), "what their account's row says they may do");
}
