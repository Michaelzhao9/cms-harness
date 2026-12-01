//! The wall around a surface's assistant: it is one member of one surface, and reaches only that surface's own
//! published functions that say so, as that member, through the door a page's request comes through. The surface
//! here is made up (`common::assistant::shelf`); the model is a script.
mod common;
use axum::http::{Request, StatusCode};
use cms_harness::assistant::tools::{self, Kind};
use cms_harness::func::Call;
use cms_harness::site::Mode;
use cms_harness::web::func::{as_member, rehearse_as};
use common::assistant::*;
use common::*;
use serde_json::json;

fn post(path: &str, body: serde_json::Value) -> Call {
    Call { method: "POST".into(), path: path.into(), raw: body.to_string(), body, assistant: true, ..Default::default() }
}

fn get(path: &str) -> Call {
    Call { method: "GET".into(), path: path.into(), assistant: true, ..Default::default() }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_for_a_member_meets_what_that_members_own_request_meets() {
    let app = app();
    let (three_body, _) = shelf(&app);
    let (reader, _) = member(&app, "shelf", "xiaoli", "读者").await;
    let (keeper, _) = member(&app, "shelf", "laowang", "管理员").await;
    let (outsider, _) = member(&app, "club", "zhang", "").await;

    // A read, as the function answers that member; the function is told it is their assistant asking.
    let (status, body) = as_member(app.clone(), get("/shelf/_fn/books"), reader).await;
    assert_eq!((status, body["assistant"] == true, body["books"].as_array().unwrap().len()), (200, true, 2), "{body}");
    // What the function refuses the person, it refuses their assistant, in the function's own words.
    let add = json!({ "action": "add", "title": "围城", "stock": 1 });
    assert_eq!(as_member(app.clone(), post("/shelf/_fn/books", add.clone()), reader).await, (403, json!({ "error": "只有管理员能上架。" })));
    assert_eq!(as_member(app.clone(), post("/shelf/_fn/books", add), keeper).await.0, 200);
    // A member of another surface is nobody at this one's door, as their page's request would be; so is nobody.
    for nobody in [outsider, 999_999] {
        assert_eq!(as_member(app.clone(), get("/shelf/_fn/books"), nobody).await.0, 401);
    }
    // A function that is not published, and a module, are not there.
    for path in ["/shelf/_fn/draft", "/shelf/_fn/_lib"] {
        assert_eq!(as_member(app.clone(), get(path), reader).await.0, 404, "{path}");
    }
    // What such a call writes says in its history whose assistant did it.
    assert_eq!(as_member(app.clone(), post("/shelf/_fn/books", json!({ "action": "borrow", "id": three_body })), reader).await.0, 200);
    assert_eq!(stock(&app, three_body), (1, 1));
    let marked: i64 = app.conn().query_row("SELECT count(*) FROM versions WHERE note LIKE ?1", [format!("%会员 #{reader} 的助理代办%")], |r| r.get(0)).unwrap();
    assert!(marked >= 2, "the book and the loan: {marked}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_that_tries_to_write_leaves_nothing_behind_and_a_rehearsal_sees_no_draft() {
    let app = app();
    let (three_body, _) = shelf(&app);
    let (reader, _) = member(&app, "shelf", "xiaoli", "读者").await;
    // A read, as the assistant makes it: a trial. The function answers, and what it wrote is gone.
    let (status, body) = rehearse_as(app.clone(), get("/shelf/_fn/peek"), reader).await;
    assert_eq!((status, body, stock(&app, three_body)), (200, json!({ "peeked": true }), (2, 0)));
    // The same address asked by a page is the function's own business.
    let (status, _) = as_member(app.clone(), Call { assistant: false, ..get("/shelf/_fn/peek") }, reader).await;
    assert_eq!((status, stock(&app, three_body).1), (200, 1));

    // A rehearsal answers what the function would, and leaves everything as it was.
    let borrow = json!({ "action": "borrow", "id": three_body });
    let (status, would) = rehearse_as(app.clone(), post("/shelf/_fn/books", borrow.clone()), reader).await;
    assert_eq!((status, &would["left"], stock(&app, three_body)), (200, &json!(1), (2, 1)), "{would}");
    // It reads what is live: a draft an admin left on the book is not shown to a member.
    ok(&app, &builder(), "update_record", json!({ "id": three_body, "data": { "stock": 99 }, "note": "n" }));
    assert_eq!(rehearse_as(app.clone(), post("/shelf/_fn/books", borrow), reader).await.1["left"], 1);
    // And meets the same door: nobody is refused before anything runs.
    assert_eq!(rehearse_as(app.clone(), post("/shelf/_fn/books", json!({})), 999_999).await.0, 401);
}

#[tokio::test(flavor = "multi_thread")]
async fn every_published_function_of_its_own_surface_is_a_tool_unless_it_opts_out() {
    let app = app();
    shelf(&app);
    let model = Scripted::new(vec![]);
    let names = |surface: &'static str, mode: Mode| {
        let (app, model) = (app.clone(), model.clone());
        async move {
            let listed = tools::of(&app.conn(), surface, mode);
            tools::offered(&app, model, surface, &listed).await.into_iter().map(|t| t.tool).collect::<Vec<_>>()
        }
    };
    assert_eq!(names("shelf", Mode::Live).await, ["read_books", "change_books", "read_hours", "change_hours", "read_peek"], "not the one that opted out, no module, no draft, none of another surface");
    assert_eq!(names("club", Mode::Live).await, ["change_notes"], "a file's own word says which ways");
    assert_eq!(names("", Mode::Live).await, ["read_hello"], "the site's own are those in no surface's folder");
    assert!(names("shelf", Mode::Preview).await.contains(&"read_draft".to_string()), "whoever builds it sees the drafts");
    let conn = app.conn();
    let listed = tools::of(&conn, "shelf", Mode::Live);
    assert_eq!((listed.count, listed.functions.len(), listed.opted_out), (4, 3, 1), "books, hours, peek; secret kept out");
    assert!(listed.about.contains("图书角") && listed.faults.is_empty(), "{listed:?}");
    drop(conn);
    let offered = tools::offered(&app, model.clone(), "shelf", &listed).await;
    let (books, hours) = (&offered[1], &offered[2]);
    assert_eq!((books.kind, books.function.as_str(), books.path.as_str()), (Kind::Change, "books", "/shelf/_fn/books"));
    assert!(books.says.contains("borrow"), "the file's own word");
    assert!(hours.says.starts_with("写好的说明（读）") && hours.says.contains("开放时间"), "written from its source: {}", hours.says);
    // The model is given each as a read with a query, or a change with a summary and a body.
    let defs = tools::defs(&offered);
    assert!(defs[0].description.starts_with("读取") && defs[0].input_schema["properties"]["query"].is_object());
    assert_eq!(defs[1].input_schema["required"], json!(["summary", "body"]));
    // Ready or not, as the settings page and `check_end` say it.
    let conn = app.conn();
    let ready = tools::ready(&conn, "shelf", Mode::Live);
    assert_eq!((ready["functions"].as_i64(), ready["usable"].as_i64(), ready["opted_out"].as_i64()), (Some(4), Some(3), Some(1)));
    assert_eq!((&ready["about"], &ready["calls_api"]), (&json!(true), &json!(true)));
    assert_eq!(tools::ready(&conn, "club", Mode::Live)["calls_api"], false);
    drop(conn);
    // Words for the assistant that are not what they should be are named, and the function is offered all the same.
    ok(&app, &builder(), "write_site_file", json!({ "path": "club/_fn/odd.js", "content": "export const assistant = { read: 42 };\nexport default () => 1;", "note": "n" }));
    publish_all(&app);
    let listed = tools::of(&app.conn(), "club", Mode::Live);
    assert_eq!(listed.functions.len(), 2);
    assert!(listed.faults[0].0 == "club/_fn/odd.js" && listed.faults[0].1.contains("assistant.read"), "{:?}", listed.faults);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_assistant_keeps_up_with_the_surface_by_itself() {
    let app = app();
    shelf(&app);
    let (_, reader) = member(&app, "shelf", "xiaoli", "读者").await;
    let model = Scripted::new(vec![]);
    turn_on(&app, "shelf", model.clone());
    let notes = |app: &cms_harness::Shared| app.conn().query_row("SELECT count(*) FROM assistant_notes WHERE surface = 'shelf'", [], |r| r.get::<_, i64>(0)).unwrap();
    let said_of = |model: &Scripted, tool: &str| model.tools.lock().unwrap().last().unwrap().iter().find(|t| t.name == tool).map(|t| t.description.clone());
    says(&app, "/shelf/", &reader, "你好").await;
    // Only what says nothing for itself was written about, once; a file's own word is never sent to be described.
    let described = model.described.lock().unwrap().clone();
    assert_eq!(described.len(), 1, "hours alone");
    assert!(described[0].contains("shelf/_fn/hours.js") && !described.iter().any(|s| s.contains("books.js") || s.contains("secret.js")));
    assert!(said_of(&model, "change_books").unwrap().contains("借书和上架"), "a file's own word wins");
    assert_eq!(notes(&app), 1);

    // A function published after the assistant was turned on is offered on the next turn, with nothing written
    // for it. What is kept is not written again.
    let file = |content: &str| ok(&app, &builder(), "write_site_file", json!({ "path": "shelf/_fn/returns.js", "content": content, "note": "n" }));
    file("// 还书：POST { id } 把一本书还回来。\nexport default (req) => ({ back: req.body && req.body.id });");
    publish_all(&app);
    says(&app, "/shelf/", &reader, "还书怎么弄").await;
    assert!(said_of(&model, "change_returns").unwrap().contains("还书：POST"), "{:?}", said_of(&model, "change_returns"));
    assert_eq!(model.described.lock().unwrap().len(), 2, "returns, and hours not again");
    says(&app, "/shelf/", &reader, "再说一次").await;
    assert_eq!(model.described.lock().unwrap().len(), 2, "kept");

    // A changed file is written about again, and its old description let go.
    file("// 还书和续借：POST { id, renew }。\nexport default (req) => ({ back: req.body && req.body.id });");
    publish_all(&app);
    says(&app, "/shelf/", &reader, "改了吗").await;
    assert!(said_of(&model, "change_returns").unwrap().contains("还书和续借"));
    assert_eq!((model.described.lock().unwrap().len(), notes(&app)), (3, 2));

    // The model cannot be reached: the top of the file stands in, nothing is kept, and it is written next time.
    model.describe_fails.store(true, std::sync::atomic::Ordering::Relaxed);
    ok(&app, &builder(), "write_site_file", json!({ "path": "shelf/_fn/wish.js", "content": "// 想读的书：POST { title } 记一本想读的书。\nexport default (req) => ({ wished: true });", "note": "n" }));
    publish_all(&app);
    says(&app, "/shelf/", &reader, "我想读一本书").await;
    let stood_in = said_of(&model, "change_wish").unwrap();
    assert!(stood_in.contains("还没有写好的说明") && stood_in.contains("想读的书：POST { title }"), "{stood_in}");
    assert_eq!(notes(&app), 2);
    model.describe_fails.store(false, std::sync::atomic::Ordering::Relaxed);
    says(&app, "/shelf/", &reader, "现在呢").await;
    assert!(said_of(&model, "change_wish").unwrap().starts_with("改动") && said_of(&model, "change_wish").unwrap().contains("写好的说明（改）"));
    assert_eq!(notes(&app), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn whatever_the_model_asks_for_it_reaches_nothing_beyond_the_wall() {
    let app = app();
    let (three_body, _) = shelf(&app);
    let (_, reader) = member(&app, "shelf", "xiaoli", "读者").await;
    let (_, outsider) = member(&app, "club", "zhang", "").await;
    let state = Request::get("/api/v1/assistant");

    // No assistant on this surface yet: there is nothing here, for anyone.
    assert_eq!(ask(&app, Request::get("/api/v1/assistant"), "/shelf/", Some(&reader), None).await.0, StatusCode::NOT_FOUND);
    let model = Scripted::new(vec![]);
    turn_on(&app, "shelf", model.clone());
    // On for the shelf, not for the club or the site.
    assert_eq!(ask(&app, Request::get("/api/v1/assistant"), "/club/", Some(&outsider), None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(ask(&app, Request::get("/api/v1/assistant"), "/", Some(&reader), None).await.0, StatusCode::NOT_FOUND);
    // Nobody, and a member of another surface asking from this one's page, are not signed in here.
    for (who, cookie) in [("nobody", None), ("another surface's member", Some(outsider.as_str()))] {
        assert_eq!(ask(&app, Request::get("/api/v1/assistant"), "/shelf/", cookie, None).await.0, StatusCode::UNAUTHORIZED, "{who}");
        assert_eq!(ask(&app, Request::post("/api/v1/assistant/say"), "/shelf/", cookie, Some(json!({ "text": "你好" }))).await.0, StatusCode::UNAUTHORIZED, "{who}");
    }
    let (status, first) = ask(&app, state, "/shelf/", Some(&reader), None).await;
    assert_eq!((status, &first["on"], &first["busy"], first["messages"].as_array().map(Vec::len), &first["pending"]), (StatusCode::OK, &json!(true), &json!(false), Some(0), &json!(null)));

    // The model asks for everything it can think of: another surface's function, an undeclared one, a draft, a
    // module, the site's, the back office's tools. Each is no tool at all; only its own surface's reads run.
    model.then(vec![
        calls(&[
            ("a", "change_notes", json!({ "summary": "记一条", "body": { "text": "x" } })),
            ("b", "read_secret", json!({})),
            ("c", "read_draft", json!({})),
            ("d", "read__lib", json!({})),
            ("e", "read_hello", json!({})),
            ("f", "list_members", json!({})),
            ("g", "publish", json!({ "targets": ["records:books"], "note": "n" })),
            ("h", "write_site_file", json!({ "path": "shelf/x.html", "content": "x", "note": "n" })),
            ("i", "read_books", json!({})),
            ("j", "read_peek", json!({})),
        ]),
        // What the person may not do, their assistant may not: said in the function's own words, nobody is asked.
        call("k", "change_books", json!({ "summary": "上架《围城》", "body": { "action": "add", "title": "围城", "stock": 1 } })),
        done("这里只能看书架和借书；上架要管理员。"),
    ]);
    let after = says(&app, "/shelf/", &reader, "把你能做的都做一遍").await;
    assert_eq!(model.offered(), ["read_books", "change_books", "read_hours", "change_hours", "read_peek"]);
    let heard = model.heard.lock().unwrap();
    let results: Vec<(String, bool)> = heard[1].last().unwrap().content.iter().filter_map(|b| match b {
        cms_harness::llm::Block::ToolResult { content, is_error, .. } => Some((content.clone(), *is_error)),
        _ => None,
    }).collect();
    assert_eq!(results.len(), 10);
    for (said, refused) in &results[..8] {
        assert!(*refused && said.starts_with("没有叫“"), "{said}");
    }
    assert!(!results[8].1 && results[8].0.contains("三体"), "its own read runs: {:?}", results[8]);
    assert!(!results[9].1 && results[9].0.contains("peeked"), "a read that writes runs as a trial: {:?}", results[9]);
    drop(heard);
    let (refused, is_error) = model.last_results().remove(0);
    assert!(is_error && refused.contains("只有管理员能上架") && refused.contains("403"), "{refused}");
    assert_eq!((&after["pending"], stock(&app, three_body)), (&json!(null), (2, 0)), "nothing was asked of the person and nothing changed");
    assert_eq!(after["messages"].as_array().unwrap().last().unwrap(), &json!({ "role": "assistant", "text": "这里只能看书架和借书；上架要管理员。", "html": "<p>这里只能看书架和借书；上架要管理员。</p>" }));
    let files: i64 = app.conn().query_row("SELECT count(*) FROM site_files WHERE path = 'shelf/x.html'", [], |r| r.get(0)).unwrap();
    assert_eq!(files, 0);

    // The model was told who this is and what the surface says of itself, and never the key or the address.
    let saw = model.all_it_saw();
    assert!(saw.contains("xiaoli") && saw.contains("读者") && saw.contains("大家在这里借书"), "{}", &saw[..saw.len().min(600)]);
    assert!(!saw.contains(KEY) && !saw.contains("127.0.0.1:9"));
    assert!(!after.to_string().contains(KEY));
    // Nor is the key kept as it is.
    let row: String = app.conn().query_row("SELECT coalesce(api_key_sealed, '') || base_url || model FROM surface_assistants WHERE surface = 'shelf'", [], |r| r.get(0)).unwrap();
    assert!(!row.contains(KEY) && row.contains("shelf-model"));
}
