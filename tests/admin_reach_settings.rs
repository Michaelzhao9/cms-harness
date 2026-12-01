//! Settings → 管理员和编辑: one layer manages the next. The top admin appoints admins and editors and gives each
//! the surfaces they manage; an admin looks after the editors within their own reach; an editor manages nobody.
//! An account with surfaces of its own is given its own rows of Settings and no word of the rest.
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
    auth::create_admin(&app.ledger().conn(), email, role, Some("secret-pass")).unwrap();
    log_in(app, email, "secret-pass").await
}

fn user(app: &Shared, cookie: &str) -> session::AdminUser {
    let mut h = HeaderMap::new();
    h.insert(header::COOKIE, cookie.parse().unwrap());
    session::from_cookie(&app.ledger().conn(), &h).expect("the session is still there")
}

fn id_of(app: &Shared, email: &str) -> i64 {
    app.ledger().conn().query_row("SELECT id FROM admins WHERE email = ?1", [email], |r| r.get(0)).unwrap()
}

fn ends_of(app: &Shared, email: &str) -> Option<Vec<String>> {
    let id = id_of(app, email);
    auth::ends_of(&app.ledger().conn(), id)
}

/// Gives an admin surfaces as the kernel does, without the screen.
fn give(app: &Shared, email: &str, list: &[&str]) {
    let id = id_of(app, email);
    auth::set_ends(&app.ledger().conn(), id, names(list).as_deref()).unwrap();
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
    let conn = app.ledger().conn();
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
    assert!(theirs.contains("管理员 · 管理整个环境") && !theirs.contains("最高管理员") && !theirs.contains("搭建者"), "{theirs}");
    assert!(theirs.contains(&format!("action=\"{to}\"")) && theirs.contains("value=\"whole\" checked"), "{theirs}");
    for offered in ["value=\"\">网站<", "value=\"teacher\">老师端<", "value=\"student\">学生端<"] {
        assert!(theirs.contains(offered), "{offered} in {theirs}");
    }
    assert!(section(&page).contains("管理员：在自己管理的范围里改页面、结构和内容") && section(&page).contains("编辑：只改内容和发布"), "what each role means is said on the screen");

    // Given two: the row says so, and their very next request is within them.
    let (status, headers, _) = post_form(&app, &to, Some(&boss), &[("reach", "ends"), ("end", ""), ("end", "teacher")]).await;
    assert_eq!((status, location(&headers)), (StatusCode::SEE_OTHER, "/admin/settings?saved=ends#s-admins"));
    assert_eq!(ends_of(&app, "second@test"), names(&["", "teacher"]));
    let now = user(&app, &second.0);
    assert_eq!(now.ends, names(&["", "teacher"]), "the session is the same one, and already theirs alone");
    assert!(now.actor().can(Scope::Structure) && now.actor().can(Scope::Publish), "an admin still, inside those surfaces");
    let (_, _, page) = get_with(&app, "/admin/settings?saved=ends", Some(&boss.0)).await;
    let theirs = line(&page, "second@test");
    assert!(theirs.contains("只管理 网站、老师端") && !theirs.contains("管理整个环境"), "{theirs}");
    assert!(theirs.contains("value=\"ends\" checked") && theirs.contains("value=\"\" checked") && theirs.contains("value=\"teacher\" checked") && theirs.contains("value=\"student\">"), "{theirs}");
    assert!(section(&page).contains("已保存。他下次打开页面") && page.contains("id=\"s-admins\" name=\"set\" open"), "{}", section(&page));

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
    assert!(status == StatusCode::BAD_REQUEST && page.contains("账号 999 不存在"), "{status}");

    // And back to the whole environment.
    assert_eq!(post_form(&app, &to, Some(&boss), &[("reach", "whole"), ("end", "student")]).await.0, StatusCode::SEE_OTHER);
    assert_eq!(ends_of(&app, "second@test"), None);
    assert!(user(&app, &second.0).whole() && user(&app, &second.0).actor().can(Scope::Structure));
    assert!(line(&settings(&app, &boss).await, "second@test").contains("管理整个环境"));
}

/// The school's accounts: the top admin, an admin of everything, an admin of the teacher surface, and editors of
/// everything, of the teacher surface, of the student surface, and of both.
async fn staff(app: &Shared) -> (Session, Session, Session, Session) {
    let boss = sign_in(app, "boss@test", "builder").await;
    let second = sign_in(app, "second@test", "builder").await;
    let desk = sign_in(app, "desk@test", "builder").await;
    let pen = sign_in(app, "pen@test", "editor").await;
    surface(app, "teacher", "老师端");
    surface(app, "student", "学生端");
    give(app, "desk@test", &["teacher"]);
    for (email, ends) in [("marks@test", vec!["teacher"]), ("pupils@test", vec!["student"]), ("both@test", vec!["teacher", "student"])] {
        auth::create_admin(&app.ledger().conn(), email, "editor", Some("secret-pass")).unwrap();
        give(app, email, &ends);
    }
    (boss, second, desk, pen)
}

fn listed(page: &str) -> Vec<String> {
    section(page).split("<strong>").skip(1).map(|s| s[..s.find("</strong>").unwrap()].to_string()).collect()
}

#[tokio::test]
async fn an_admin_manages_the_editors_within_their_reach() {
    let app = app();
    let (_, second, desk, _) = staff(&app).await;
    // An admin of everything sees every editor, and no admin: not the top one, not a fellow, not themselves.
    let page = settings(&app, &second).await;
    assert_eq!(listed(&page), ["pen@test", "marks@test", "pupils@test", "both@test"]);
    assert!(section(&page).contains(">编辑账号<") && !section(&page).contains("最高管理员") && !section(&page).contains("name=\"role\" value=\"admin\"") && !section(&page).contains("/role\""), "{}", section(&page));
    // An admin of one surface sees the editors of that surface alone, and is offered that surface to give.
    let page = settings(&app, &desk).await;
    assert_eq!(listed(&page), ["marks@test"]);
    let rows = section(&page);
    assert!(rows.contains("value=\"teacher\"") && !rows.contains("value=\"student\"") && !rows.contains("value=\"\"") && !rows.contains("value=\"whole\"") && !rows.contains("学生端"), "{rows}");
    assert!(rows.contains("name=\"reach\" value=\"ends\"") && rows.contains("你管理哪些端，就能把哪些端分给编辑"), "{rows}");

    // They make one, with a surface of theirs.
    let (status, _, page) = post_form(&app, "/admin/settings/admins", Some(&desk), &[("email", "new@test"), ("role", "editor"), ("reach", "ends"), ("end", "teacher")]).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let password = &page[page.find("<code class=\"secret\">").unwrap() + 21..];
    let password = password[..password.find('<').unwrap()].to_string();
    let new = user(&app, &log_in(&app, "new@test", &password).await.0);
    assert!(new.role == "editor" && new.ends == names(&["teacher"]) && !new.top);
    assert_eq!(listed(&settings(&app, &desk).await), ["marks@test", "new@test"]);
    // They reset the password: the old one opens nothing, the new one does.
    let (status, _, page) = post_form(&app, &format!("/admin/settings/admins/{}/reset", new.id), Some(&desk), &[]).await;
    assert!(status == StatusCode::OK && page.contains("class=\"secret\""), "{status}");
    assert_eq!(post_form(&app, "/admin/login", None, &[("email", "new@test"), ("password", &password)]).await.0, StatusCode::UNAUTHORIZED);
    // An admin of everything narrows an editor and gives the whole environment back.
    let pen = id_of(&app, "pen@test");
    assert_eq!(post_form(&app, &format!("/admin/settings/admins/{pen}/ends"), Some(&second), &[("reach", "ends"), ("end", "student")]).await.0, StatusCode::SEE_OTHER);
    assert_eq!(ends_of(&app, "pen@test"), names(&["student"]));
    assert_eq!(post_form(&app, &format!("/admin/settings/admins/{pen}/ends"), Some(&second), &[("reach", "whole")]).await.0, StatusCode::SEE_OTHER);
    assert_eq!(ends_of(&app, "pen@test"), None);
    // And they remove one: asked first, then gone, its sessions with it.
    let to = format!("/admin/settings/admins/{}/delete", new.id);
    let (status, _, page) = post_form(&app, &to, Some(&desk), &[]).await;
    assert!(status == StatusCode::OK && page.contains("删除账号 new@test？"), "{status}");
    assert_eq!(post_form(&app, &to, Some(&desk), &[("confirm", "1")]).await.0, StatusCode::SEE_OTHER);
    assert_eq!(listed(&settings(&app, &desk).await), ["marks@test"]);
}

#[tokio::test]
async fn an_admin_gives_only_what_they_have_and_makes_only_editors() {
    let app = app();
    let (_, second, desk, _) = staff(&app).await;
    let before = accounts(&app);
    let marks = id_of(&app, "marks@test");
    // A surface they lack is answered as one that is not there; the whole environment is not theirs to give; a
    // form that says nothing of surfaces gives nothing.
    for (fields, said) in [
        (vec![("reach", "ends"), ("end", "student")], "没有“student”这个端"),
        (vec![("reach", "ends"), ("end", "nowhere")], "没有“nowhere”这个端"),
        (vec![("reach", "ends"), ("end", "teacher"), ("end", "student")], "没有“student”这个端"),
        (vec![("reach", "ends"), ("end", "")], "没有“”这个端"),
        (vec![("reach", "whole")], "不能把整个环境分给别人"),
        (vec![], "请选“整个环境”"),
    ] {
        let mut new = vec![("email", "new@test"), ("role", "editor")];
        new.extend(fields.clone());
        let (status, _, page) = post_form(&app, "/admin/settings/admins", Some(&desk), &new).await;
        assert!(status == StatusCode::BAD_REQUEST && page.contains(said), "adding, {said}: {status}");
        let (status, _, page) = post_form(&app, &format!("/admin/settings/admins/{marks}/ends"), Some(&desk), &fields).await;
        assert!(status == StatusCode::BAD_REQUEST && page.contains(said), "re-scoping, {said}: {status}");
    }
    // An admin, of everything or not, makes no admin and turns no editor into one.
    for who in [&second, &desk] {
        for role in ["builder", "admin", "owner"] {
            let (status, _, page) = post_form(&app, "/admin/settings/admins", Some(who), &[("email", "new@test"), ("role", role), ("reach", "ends"), ("end", "teacher")]).await;
            assert!(status == StatusCode::BAD_REQUEST && page.contains("只有最高管理员可以添加管理员"), "{role}: {status}");
        }
        let status = post_form(&app, &format!("/admin/settings/admins/{marks}/role"), Some(who), &[("role", "admin")]).await.0;
        assert!(status == StatusCode::FORBIDDEN || status == StatusCode::NOT_FOUND, "{status}");
    }
    assert_eq!(accounts(&app), before, "nobody added, nobody changed");
}

#[tokio::test]
async fn an_account_beyond_reach_is_answered_as_one_that_does_not_exist() {
    let app = app();
    let (boss, second, desk, pen) = staff(&app).await;
    let marks = log_in(&app, "marks@test", "secret-pass").await;
    let before = accounts(&app);
    let gone = |id: i64| format!("账号 {id} 不存在");
    // For an admin of one surface: the top admin, a fellow admin, themselves, and every editor who has more than
    // they do. For an admin of everything: the top admin and the other admins.
    let beyond = [(&desk, vec!["boss@test", "second@test", "pen@test", "pupils@test", "both@test"]), (&second, vec!["boss@test", "desk@test"])];
    for (who, targets) in beyond {
        for target in targets {
            let id = id_of(&app, target);
            for (path, fields) in [
                (format!("/admin/settings/admins/{id}/reset"), vec![]),
                (format!("/admin/settings/admins/{id}/delete"), vec![]),
                (format!("/admin/settings/admins/{id}/delete"), vec![("confirm", "1")]),
                (format!("/admin/settings/admins/{id}/ends"), vec![("reach", "ends"), ("end", "teacher")]),
            ] {
                let (status, _, there) = post_form(&app, &path, Some(who), &fields).await;
                let (_, _, nowhere) = post_form(&app, &path.replace(&format!("/{id}/"), "/999/"), Some(who), &fields).await;
                assert!(status == StatusCode::BAD_REQUEST && there.contains(&gone(id)) && !there.contains(target), "{path} about {target}: {status}");
                let said = |page: &str| page[page.find("role=\"alert\"").unwrap()..].split("</p>").next().unwrap().replace("999", "N").replace(&id.to_string(), "N");
                assert_eq!(said(&there), said(&nowhere), "{path}: the same words as for nobody");
            }
        }
    }
    // Their own account is not theirs to reset here, re-scope or remove.
    let me = id_of(&app, "desk@test");
    assert!(post_form(&app, &format!("/admin/settings/admins/{me}/reset"), Some(&desk), &[]).await.2.contains("修改密码"));
    for (path, fields) in [("ends", vec![("reach", "ends"), ("end", "teacher")]), ("delete", vec![("confirm", "1")])] {
        let (status, _, page) = post_form(&app, &format!("/admin/settings/admins/{me}/{path}"), Some(&desk), &fields).await;
        assert!(status == StatusCode::BAD_REQUEST && page.contains(&gone(me)), "{path}: {status}");
    }
    // An editor manages nobody, and sees no list: with the whole environment refused in words, with surfaces of
    // their own answered as a page that is not there.
    for (who, expect) in [(&pen, StatusCode::FORBIDDEN), (&marks, StatusCode::NOT_FOUND)] {
        let page = settings(&app, who).await;
        assert!(!page.contains("id=\"s-admins\"") && !page.contains("/admin/settings/admins") && !page.contains("boss@test") && !page.contains("both@test"));
        let id = id_of(&app, "both@test");
        for (path, fields) in [
            ("/admin/settings/admins".to_string(), vec![("email", "new@test"), ("role", "editor"), ("reach", "ends"), ("end", "teacher")]),
            (format!("/admin/settings/admins/{id}/reset"), vec![]),
            (format!("/admin/settings/admins/{id}/delete"), vec![("confirm", "1")]),
            (format!("/admin/settings/admins/{id}/ends"), vec![("reach", "ends"), ("end", "teacher")]),
            (format!("/admin/settings/admins/{id}/role"), vec![("role", "admin")]),
        ] {
            let (status, _, body) = post_form(&app, &path, Some(who), &fields).await;
            assert_eq!(status, expect, "{path}: {body}");
        }
    }
    // Nobody without the form's token, or without a session.
    let path = format!("/admin/settings/admins/{}/reset", id_of(&app, "marks@test"));
    assert_eq!(post_form(&app, &path, Some(&(boss.0.clone(), second.1.clone())), &[]).await.0, StatusCode::FORBIDDEN);
    assert_eq!(post_form(&app, &path, None, &[]).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(accounts(&app), before, "nobody added, reset, removed or given surfaces");
}

#[tokio::test]
async fn the_top_admin_manages_everyone_and_alone_changes_a_role() {
    let app = app();
    let (boss, second, _, _) = staff(&app).await;
    let page = settings(&app, &boss).await;
    assert_eq!(listed(&page), ["boss@test", "second@test", "desk@test", "pen@test", "marks@test", "pupils@test", "both@test"]);
    assert!(line(&page, "desk@test").contains("管理员 · 只管理 老师端") && line(&page, "desk@test").contains("改成编辑"), "{}", line(&page, "desk@test"));
    assert!(line(&page, "pen@test").contains("编辑 · 管理整个环境") && line(&page, "pen@test").contains("改成管理员"), "{}", line(&page, "pen@test"));
    assert!(!line(&page, "boss@test").contains("<form"));
    // An editor made an admin, with the surfaces they had; what they had under way ends, the session stays.
    let marks = log_in(&app, "marks@test", "secret-pass").await;
    chat::notice(&app, &user(&app, &marks.0).token_hash, "x".into());
    let to = format!("/admin/settings/admins/{}/role", id_of(&app, "marks@test"));
    let (status, headers, _) = post_form(&app, &to, Some(&boss), &[("role", "admin")]).await;
    assert_eq!((status, location(&headers)), (StatusCode::SEE_OTHER, "/admin/settings?saved=role#s-admins"));
    let now = user(&app, &marks.0);
    assert!(now.role == "builder" && now.ends == names(&["teacher"]) && now.actor().can(Scope::Structure));
    assert_eq!(app.chat.version(&now.token_hash).0, 0, "their conversation is over");
    // And back; the same role again changes nothing.
    assert_eq!(post_form(&app, &to, Some(&boss), &[("role", "editor")]).await.0, StatusCode::SEE_OTHER);
    assert_eq!(post_form(&app, &to, Some(&boss), &[("role", "editor")]).await.0, StatusCode::SEE_OTHER);
    assert!(user(&app, &marks.0).role == "editor" && !user(&app, &marks.0).actor().can(Scope::Structure));
    let (status, _, page) = post_form(&app, &to, Some(&boss), &[("role", "owner")]).await;
    assert!(status == StatusCode::BAD_REQUEST && page.contains("未知角色"), "{status}");
    // Never its own, and never a role for someone who is not there.
    let (status, _, page) = post_form(&app, &format!("/admin/settings/admins/{}/role", id_of(&app, "boss@test")), Some(&boss), &[("role", "editor")]).await;
    assert!(status == StatusCode::BAD_REQUEST && page.contains("最高管理员的角色不能改"), "{status}");
    assert!(post_form(&app, "/admin/settings/admins/999/role", Some(&boss), &[("role", "editor")]).await.2.contains("账号 999 不存在"));
    assert!(user(&app, &boss.0).role == "builder" && user(&app, &boss.0).top);
    // It resets, re-scopes and removes an admin as it does an editor.
    let id = id_of(&app, "second@test");
    assert!(post_form(&app, &format!("/admin/settings/admins/{id}/reset"), Some(&boss), &[]).await.2.contains("class=\"secret\""));
    assert_eq!(post_form(&app, &format!("/admin/settings/admins/{id}/ends"), Some(&boss), &[("reach", "ends"), ("end", "student")]).await.0, StatusCode::SEE_OTHER);
    assert_eq!(post_form(&app, &format!("/admin/settings/admins/{id}/delete"), Some(&boss), &[("confirm", "1")]).await.0, StatusCode::SEE_OTHER);
    assert!(!listed(&settings(&app, &boss).await).contains(&"second@test".to_string()));
    let _ = second;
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
    // Its password is changed with the old one, by itself; another admin resets nothing: to them it is not there.
    let (status, _, page) = post_form(&app, &format!("/admin/settings/admins/{me}/reset"), Some(&boss), &[]).await;
    assert!(status == StatusCode::BAD_REQUEST && page.contains("修改密码") && !page.contains("class=\"secret\""), "{status}");
    let (status, _, page) = post_form(&app, &format!("/admin/settings/admins/{me}/reset"), Some(&second), &[]).await;
    assert!(status == StatusCode::BAD_REQUEST && page.contains("不存在") && !page.contains("class=\"secret\""), "{status}");

    assert_eq!(accounts(&app), before);
    let now = user(&app, &boss.0);
    assert!(now.top && now.whole() && now.role == "builder", "still signed in, still everything's");
    log_in(&app, "boss@test", "secret-pass").await;
}

#[tokio::test]
async fn the_top_account_is_an_admin_whatever_role_is_asked() {
    let app = app();
    // The first account made is the top one, and the top one may do anything: it is never kept as an editor.
    let boss = sign_in(&app, "boss@test", "editor").await;
    assert!(user(&app, &boss.0).top && user(&app, &boss.0).role == "builder");
    auth::create_admin(&app.ledger().conn(), "boss@test", "editor", Some("secret-pass")).unwrap();
    let boss = log_in(&app, "boss@test", "secret-pass").await;
    assert!(user(&app, &boss.0).role == "builder", "a reset does not make it one either");
    // `admin` is the role's name; `builder`, its name from before, is still read.
    auth::create_admin(&app.ledger().conn(), "only@test", "admin", Some("secret-pass")).unwrap();
    auth::create_admin(&app.ledger().conn(), "old@test", "builder", Some("secret-pass")).unwrap();
    assert!(auth::create_admin(&app.ledger().conn(), "odd@test", "owner", Some("secret-pass")).unwrap_err().contains("admin（管理员）或 editor（编辑）"));
    let page = settings(&app, &boss).await;
    assert!(line(&page, "only@test").contains("管理员 · ") && line(&page, "old@test").contains("管理员 · "));
    // With the top account always there, another admin can always go.
    let only = id_of(&app, "only@test");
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
        let id = link::create(&app.ledger().conn(), Kind::Telegram, admin, "peer", &json!({ "token": "t" })).unwrap();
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
        assert!(link::get(&app.ledger().conn(), their_app).is_none() && !talking(&format!("channel:{their_app}")), "{step}: their chat app is disconnected");
        // They stay signed in, on the same session; nobody else is touched.
        assert_eq!(user(&app, &second.0).token_hash, theirs.token_hash, "{step}");
        assert_eq!(get_with(&app, "/admin/settings", Some(&second.0)).await.0, StatusCode::OK, "{step}");
        assert!(talking(&mine.token_hash) && link::get(&app.ledger().conn(), my_app).is_some() && talking(&format!("channel:{my_app}")), "{step}: the top account's own goes on");
    }

    // Saved as it already is: nothing is interrupted.
    assert_eq!(post_form(&app, &to, Some(&boss), &[("reach", "ends"), ("end", "teacher"), ("end", "")]).await.0, StatusCode::SEE_OTHER);
    let (_, their_app) = begin();
    assert_eq!(post_form(&app, &to, Some(&boss), &[("reach", "ends"), ("end", ""), ("end", "teacher")]).await.0, StatusCode::SEE_OTHER);
    assert!(talking(&theirs.token_hash) && link::get(&app.ledger().conn(), their_app).is_some());
}

#[tokio::test]
async fn an_admin_of_everything_has_the_settings_but_not_the_other_admins_or_the_backup() {
    let app = app();
    sign_in(&app, "boss@test", "builder").await;
    let second = sign_in(&app, "second@test", "builder").await;
    let third = sign_in(&app, "third@test", "builder").await;
    let editor = sign_in(&app, "editor@test", "editor").await;
    let page = settings(&app, &second).await;
    assert_eq!(listed(&page), ["editor@test"], "the editors are theirs; who else there is is the top admin's to know");
    assert!(!page.contains("boss@test") && !page.contains("third@test"));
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
    assert!(page.contains("管理员，可以改页面、结构和内容") && !page.contains("搭建者"));
    let page = settings(&app, &editor).await;
    assert!(!page.contains("id=\"s-admins\"") && !page.contains("boss@test") && !page.contains("second@test") && page.contains("编辑，可以改内容和发布"));
    let _ = third;
}

#[tokio::test]
async fn an_admin_with_surfaces_is_given_only_their_own_rows_of_settings() {
    let app = app();
    let boss = sign_in(&app, "boss@test", "builder").await;
    surface(&app, "teacher", "老师端");
    surface(&app, "student", "学生端");
    // Things of the whole environment that the page would show a builder.
    auth::create_key(&app.ledger().conn(), "仓库的钥匙", &[Scope::Read]).unwrap();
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
        let admin = role == "builder";
        assert!(page.contains(if admin { "管理员，管理分给你的端：可以改页面、结构和内容" } else { "编辑，管理分给你的端：可以改内容和发布" }), "{email}: what they may do");
        // And none of the rest: not a row, not a form, not a word. An admin has the editors row besides.
        for row in ["s-model", "s-web", "s-skills", "s-notes", "s-name", "s-langs", "s-access", "s-channels", "s-hooks", "s-services", "s-backup", "s-database", "s-address", "s-ends-address"] {
            assert!(!page.contains(&format!("id=\"{row}\"")), "{row} shown to {email}");
        }
        assert_eq!(page.contains("id=\"s-admins\""), admin, "{email}");
        assert_eq!(page.matches("<details class=\"set\"").count(), if admin { 4 } else { 3 }, "{email}");
        // The headings of what is the server's are not there to hint at it.
        assert_eq!(page.matches("class=\"set-g\"").count(), if admin { 2 } else { 1 }, "{email}");
        // Nothing that is the whole environment's, anywhere on the page.
        for text in ["boss@test", "新站名草稿", "这是给对话看的规矩", "仓库的钥匙", "hooks.example.com", "SQLite", "Postgres"] {
            assert!(!page.contains(text), "{text} shown to {email}");
        }
        // Nor, among the settings themselves, what the other rows are called, that there is more than was given, or
        // who gives it.
        let rows = &page[page.find("class=\"settings\"").unwrap()..page.find("class=\"set-more\"").unwrap()];
        for text in ["站点名称", "网站语言", "对话用的模型", "联网搜索", "技能", "给对话的说明", "接入你自己的 AI", "MCP 地址", "密钥", "连接聊天软件", "通知", "外部服务", "备份", "数据库", "网址", "整个环境", "最高管理员", "学生端"] {
            assert!(!rows.contains(text), "{text} shown to {email}: {rows}");
        }
        // Nowhere on the page, the sidebar included: the surface that is not theirs, by name or by folder.
        assert!(!page.contains("学生端") && !page.contains("/student/"), "another surface shown to {email}");
        assert_eq!(page.contains("action=\"/admin/settings/admins\""), admin, "{email}");
        for action in ["keys", "notes", "name", "model", "backup", "restore", "languages", "web-search", "skills", "address", "subdomains", "channels", "hooks", "services"] {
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
    assert!(!desk.top && desk.ends == names(&["teacher"]) && desk.role == "builder" && desk.actor().can(Scope::Structure));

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
    assert!(account.contains("Editor, for the surfaces given to you"), "what their account's row says they may do");
}

#[tokio::test]
async fn two_top_admins_each_have_everything_and_neither_changes_the_other() {
    let app = app();
    let first = sign_in(&app, "first@test", "builder").await;
    let second = sign_in(&app, "second@test", "builder").await;
    sign_in(&app, "pen@test", "editor").await;
    // A second top account is made outside the back office; nothing here assumes there is only one.
    app.ledger().conn().execute("UPDATE admins SET top = 1 WHERE email = 'second@test'", []).unwrap();
    let before = accounts(&app);
    assert_eq!(before.1, 2);
    for (me, other) in [(&first, "second@test"), (&second, "first@test")] {
        let now = user(&app, &me.0);
        assert!(now.top && now.whole() && now.role == "builder");
        // Everything is theirs: every account listed, both marked as top, and the backup.
        let page = settings(&app, me).await;
        assert_eq!(listed(&page), ["first@test", "second@test", "pen@test"]);
        assert!(line(&page, other).contains("最高管理员") && !line(&page, other).contains("<form"), "{}", line(&page, other));
        assert!(page.contains("id=\"s-backup\"") && line(&page, "pen@test").contains("改成管理员"));
        // Neither changes the other, by any form posted by hand.
        let id = id_of(&app, other);
        for (path, fields, said) in [
            ("reset", vec![], "最高管理员的密码只能由他自己改"),
            ("delete", vec![("confirm", "1")], "最高管理员的账号不能删除"),
            ("ends", vec![("reach", "ends"), ("end", "")], "最高管理员管理整个环境"),
            ("role", vec![("role", "editor")], "最高管理员的角色不能改"),
        ] {
            let (status, _, page) = post_form(&app, &format!("/admin/settings/admins/{id}/{path}"), Some(me), &fields).await;
            assert!(status == StatusCode::BAD_REQUEST && page.contains(said) && !page.contains("class=\"secret\""), "{path}: {status}");
        }
        // And each manages the rest as the one top admin does.
        let pen = id_of(&app, "pen@test");
        assert_eq!(post_form(&app, &format!("/admin/settings/admins/{pen}/ends"), Some(me), &[("reach", "whole")]).await.0, StatusCode::SEE_OTHER);
    }
    assert_eq!(accounts(&app), before);
    // A reset on the command line keeps both top and both admins.
    auth::create_admin(&app.ledger().conn(), "second@test", "editor", Some("secret-pass")).unwrap();
    let again = user(&app, &log_in(&app, "second@test", "secret-pass").await.0);
    assert!(again.top && again.role == "builder");
}
