//! The canvas beyond the first few things: every kind the pen adds, blocks that join the page's flow, markup put
//! in as written, pictures of the library, what an image says of itself, and all of how an element may look.
mod common;
use axum::http::{header, Request, StatusCode};
use common::*;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

const PAGE: &str = "<!doctype html><html><head><title>首页</title></head><body><main><section><h1>春季新品</h1><p>第一段</p></section><p>页尾的话</p></main></body></html>";

async fn setup() -> (cms_harness::Shared, (String, String), String) {
    let app = app();
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "content": PAGE, "note": "首页" }));
    publish_all(&app);
    let s = admin_session(&app, "builder").await;
    let base = preview_base(&app, &s.0).await;
    (app, s, base)
}

fn draft(app: &cms_harness::Shared) -> String {
    ok(app, &reader(), "get_site_file", json!({ "path": "index.html" }))["content"].as_str().unwrap().to_string()
}

fn png() -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::RgbImage::new(4, 3).write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

/// A multipart POST to the canvas's image route with the admin session: fields only, no file.
async fn post_picture(app: &cms_harness::Shared, s: &(String, String), fields: &[(&str, &str)]) -> (StatusCode, String) {
    let b = "XBOUNDARYX";
    let mut body = vec![];
    for (name, value) in fields.iter().chain([("csrf", s.1.as_str())].iter()) {
        body.extend(format!("--{b}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").as_bytes());
    }
    body.extend(format!("--{b}--\r\n").as_bytes());
    let req = Request::post("/admin/canvas/image").header(header::CONTENT_TYPE, format!("multipart/form-data; boundary={b}")).header(header::COOKIE, s.0.as_str());
    let resp = cms_harness::api::router(app.clone()).oneshot(req.body(axum::body::Body::from(body)).unwrap()).await.unwrap();
    let status = resp.status();
    (status, String::from_utf8_lossy(&resp.into_body().collect().await.unwrap().to_bytes()).into_owned())
}

// Start tags of PAGE: html head title body main section h1 p p → the h1 is #7, its paragraph #8, the last one #9.

#[tokio::test]
async fn all_of_how_an_element_looks_can_be_set_and_goes_live() {
    let (app, s, base) = setup().await;
    let good = [
        ("font-family", cms_harness::canvas::FONTS[1], cms_harness::canvas::FONTS[1]),
        ("rotate", "-12.5deg", "-12.5deg"),
        ("margin-top", "-8px", "-8px"),
        ("margin-bottom", "40px", "40px"),
        ("padding-block", "12px", "12px"),
        ("padding-inline", "24px", "24px"),
        ("gap", "16px", "16px"),
        ("overflow", "hidden", "hidden"),
        ("border-width", "2px", "2px"),
        ("border-style", "dashed", "dashed"),
        ("background-image", "linear-gradient(135deg, #FF9A8B, #ff6a88)", "linear-gradient(135deg,#ff9a8b,#ff6a88)"),
        ("object-fit", "cover", "cover"),
        ("object-position", "0% 100%", "0% 100%"),
        ("aspect-ratio", "16/9", "16 / 9"),
        ("height", "auto", "auto"),
        ("filter", "brightness(1.2)  grayscale(1) blur(2px)", "brightness(1.2) grayscale(1) blur(2px)"),
    ];
    for (prop, value, _) in good {
        let (status, _, body) = post_form(&app, "/admin/canvas/style", Some(&s), &[("src", "index.html#7"), ("prop", prop), ("value", value)]).await;
        assert_eq!(status, StatusCode::OK, "{prop}: {body}");
    }
    let (_, _, preview) = get_with(&app, &format!("{base}/"), Some(&s.0)).await;
    for (prop, _, kept) in good {
        assert!(preview.contains(&format!("{prop}:{kept} !important")), "{prop}:{kept} is not in {preview}");
    }
    // A border that was given a style of its own is not made solid again.
    assert!(!preview.contains("border-style:solid"), "{preview}");

    for (prop, value) in [
        ("font-family", "Comic Sans MS"),
        ("font-family", "x;}body{display:none"),
        ("rotate", "900deg"),
        ("border-style", "solid"),
        ("background-image", "url(https://example.com/a.png)"),
        ("background-image", "linear-gradient(135deg,#fff)"),
        ("background-image", "linear-gradient(135deg,#fff,red)"),
        ("filter", "brightness(1.2) brightness(1.4)"),
        ("filter", "url(#x)"),
        ("filter", "blur(400px)"),
        ("object-position", "0px 0px"),
        ("aspect-ratio", "0/0"),
        ("overflow", "scroll"),
        ("width", "auto"),
    ] {
        let (status, _, body) = post_form(&app, "/admin/canvas/style", Some(&s), &[("src", "index.html#7"), ("prop", prop), ("value", value)]).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{prop}: {value}: {body}");
    }

    // Published, the page carries them itself, and they are read back from it as they were written.
    publish_all(&app);
    let live = get_text(&app, "/").await;
    for (prop, _, kept) in good {
        assert!(live.contains(&format!("{prop}:{kept} !important")), "{prop}:{kept} is not in {live}");
    }
    let file = draft(&app);
    assert_eq!(cms_harness::canvas::bake(&json!({}), "index.html", &file, true), None);
    // An edit made after that is written over what the file has, and the rest stays. (What was written into the
    // file is an element of it: the heading is one further on.)
    post_form(&app, "/admin/canvas/style", Some(&s), &[("src", "index.html#8"), ("prop", "rotate"), ("value", "3deg")]).await;
    publish_all(&app);
    let live = get_text(&app, "/").await;
    assert!(live.contains("rotate:3deg !important") && !live.contains("rotate:-12.5deg"), "{live}");
    assert!(live.contains("filter:brightness(1.2) grayscale(1) blur(2px) !important") && live.contains("border-style:dashed !important"), "{live}");
}

#[tokio::test]
async fn the_pen_adds_every_kind_it_offers() {
    let (app, s, _) = setup().await;
    for kind in cms_harness::canvas::kinds() {
        let (status, _, body) = post_form(&app, "/admin/canvas/add", Some(&s), &[("src", "index.html#6"), ("kind", kind)]).await;
        assert_eq!(status, StatusCode::OK, "{kind}: {body}");
        let src = serde_json::from_str::<Value>(&body).unwrap()["src"].as_str().unwrap().to_string();
        let n: usize = src.rsplit('#').next().unwrap().parse().unwrap();
        let file = draft(&app);
        let tag = &cms_harness::canvas::tags(&file)[n - 1];
        let markup = cms_harness::canvas::new_element(kind, false).unwrap();
        assert!(file[tag.start..].starts_with(markup), "{kind} is not at {src} of {file}");
        // Each is one element, whole.
        assert_eq!(cms_harness::canvas::element_range(markup, &cms_harness::canvas::tags(markup)[0]), Some((0, markup.len())), "{kind}");
    }
    let (status, _, _) = post_form(&app, "/admin/canvas/add", Some(&s), &[("src", "index.html#6"), ("kind", "nothing")]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // What was added is checked like the rest of the page when it is published.
    publish_all(&app);
    let live = get_text(&app, "/").await;
    assert!(live.contains("grid-template-columns:repeat(auto-fit") && live.contains("clip-path:polygon(50% 0,100% 100%,0 100%)"), "{live}");
}

#[tokio::test]
async fn a_block_joins_the_flow_after_the_one_pointed_at_and_edits_below_move_with_theirs() {
    let (app, s, _) = setup().await;
    // The last paragraph is moved, by hand.
    post_form(&app, "/admin/canvas/style", Some(&s), &[("src", "index.html#9"), ("prop", "translate"), ("value", "10px 20px"), ("tier", "desktop")]).await;
    // Three columns, after the section: seven elements of their own.
    let (status, _, body) = post_form(&app, "/admin/canvas/add", Some(&s), &[("src", "index.html#6"), ("kind", "columns3"), ("place", "after")]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["src"], "index.html#9");
    let file = draft(&app);
    let after = file.split("</section>").nth(1).unwrap();
    assert!(after.starts_with("<div style=\"display:grid;"), "{file}");
    assert!(after.ends_with("</div></div><p>页尾的话</p></main></body></html>"), "{file}");
    let added = cms_harness::canvas::tags(cms_harness::canvas::new_element("columns3", false).unwrap()).len();
    assert_eq!(added, 10);
    let canvas = cms_harness::changes::setting(&app.conn(), "canvas", true);
    assert!(canvas["els"].get(format!("index.html#{}", 9 + added)).is_some(), "{canvas}");
    assert!(canvas["els"].get("index.html#9").is_none(), "{canvas}");

    // Taking the block back puts the paragraph's edit back where it was.
    let hand = cms_harness::hand::list(&app.conn()).unwrap();
    let entry = hand.iter().find(|e| e.entry.what["kind"] == "add").unwrap().entry.id;
    let (status, _, body) = post_form(&app, &format!("/admin/hand/{entry}/undo"), Some(&s), &[]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(draft(&app), PAGE);
    let canvas = cms_harness::changes::setting(&app.conn(), "canvas", true);
    assert!(canvas["els"].get("index.html#9").is_some(), "{canvas}");
}

#[tokio::test]
async fn markup_is_put_in_as_written_one_element_or_many() {
    let (app, s, _) = setup().await;
    let one = "<iframe src=\"https://example.com/embed\" width=\"320\" height=\"180\"></iframe>";
    let (status, _, body) = post_form(&app, "/admin/canvas/add", Some(&s), &[("src", "index.html#6"), ("kind", "embed"), ("markup", one), ("place", "after")]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(draft(&app).contains(&format!("</section>{one}<p>页尾的话</p>")), "{}", draft(&app));
    // More than one element, or bare words, go in inside a block of their own.
    let many = "<b>甲</b> 和 <i>乙</i>";
    let (status, _, body) = post_form(&app, "/admin/canvas/add", Some(&s), &[("src", "index.html#6"), ("kind", "embed"), ("markup", many)]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(draft(&app).contains(&format!("<div>{many}</div></section>")), "{}", draft(&app));
    // Braces in what was pasted are not template code: the page still draws, and a script reads the same.
    let script = "<script>const a = {{b: 1}}; /* {% raw %} */</script>";
    let (status, _, body) = post_form(&app, "/admin/canvas/add", Some(&s), &[("src", "index.html#6"), ("kind", "embed"), ("markup", script)]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(draft(&app).contains("<script>const a = { {b: 1}}; /* { % raw %} */</script>"), "{}", draft(&app));
    let base = preview_base(&app, &s.0).await;
    let (status, _, _) = get_with(&app, &format!("{base}/"), Some(&s.0)).await;
    assert_eq!(status, StatusCode::OK);
    for markup in ["", "   ", &"x".repeat(cms_harness::canvas::MAX_EMBED + 1)] {
        let (status, _, _) = post_form(&app, "/admin/canvas/add", Some(&s), &[("src", "index.html#6"), ("kind", "embed"), ("markup", markup)]).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{}", markup.len());
    }
    // It is the writing of a page: an editor, who may not change pages, may not.
    let editor = admin_session(&app, "editor").await;
    let (status, _, _) = post_form(&app, "/admin/canvas/add", Some(&editor), &[("src", "index.html#6"), ("kind", "embed"), ("markup", one)]).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn a_picture_of_the_library_is_added_and_put_in_place_of_another() {
    let (app, s, _) = setup().await;
    use base64::Engine;
    let stored = ok(&app, &builder(), "upload_media", json!({ "filename": "a.png", "data_base64": base64::engine::general_purpose::STANDARD.encode(png()) }));
    let url = stored["path"].as_str().unwrap().to_string();
    let (status, _, list) = get_with(&app, "/admin/canvas/library", Some(&s.0)).await;
    assert_eq!(status, StatusCode::OK);
    let list: Value = serde_json::from_str(&list).unwrap();
    assert_eq!(list["files"], json!([{ "url": url, "width": 4, "height": 3 }]));

    let (status, body) = post_picture(&app, &s, &[("src", "index.html#6"), ("mode", "add"), ("url", &url)]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(draft(&app).contains(&format!("<img src=\"{url}\" alt=\"\" style=\"width:240px;height:auto\"></section>")), "{}", draft(&app));
    // Only what the library has.
    for bad in ["/uploads/00000000000000000000000000000000.png", "/uploads/../data.db", "https://example.com/a.png", "/index.html"] {
        let (status, body) = post_picture(&app, &s, &[("src", "index.html#6"), ("mode", "add"), ("url", bad)]).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}: {body}");
    }
    let (status, _) = post_picture(&app, &s, &[("src", "index.html#6"), ("mode", "add")]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn an_image_says_what_it_shows_and_one_from_data_is_left_to_its_record() {
    let app = app();
    let page = "<!doctype html><html><head><title>t</title></head><body><img src=\"/a.png\" alt=\"旧的\"><img src=\"{{ site.logo }}\" alt=\"{{ site.name }}\"></body></html>";
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "content": page, "note": "首页" }));
    publish_all(&app);
    let s = admin_session(&app, "builder").await;
    // html head title body img img → the images are #5 and #6.
    let (_, _, info) = get_with(&app, "/admin/canvas/info?src=index.html%235&page=/", Some(&s.0)).await;
    assert_eq!(serde_json::from_str::<Value>(&info).unwrap()["alt"], "旧的");
    let (status, _, body) = post_form(&app, "/admin/canvas/alt", Some(&s), &[("src", "index.html#5"), ("alt", " 一片 \"春\" 茶园 <1> ")]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(draft(&app).contains("<img alt=\"一片 &quot;春&quot; 茶园 &lt;1> \" src=\"/a.png\">") || draft(&app).contains("<img alt=\"一片 &quot;春&quot; 茶园 &lt;1>\" src=\"/a.png\">"), "{}", draft(&app));
    let (_, _, info) = get_with(&app, "/admin/canvas/info?src=index.html%235&page=/", Some(&s.0)).await;
    assert_eq!(serde_json::from_str::<Value>(&info).unwrap()["alt"], "一片 \"春\" 茶园 <1>");
    // It can be taken back like any hand edit.
    let hand = cms_harness::hand::list(&app.conn()).unwrap();
    assert_eq!(hand[0].entry.what["kind"], "alt");

    for alt in ["{{ secret }}", &"字".repeat(301), "两\n行"] {
        let (status, _, _) = post_form(&app, "/admin/canvas/alt", Some(&s), &[("src", "index.html#5"), ("alt", alt)]).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{alt}");
    }
    // The second image is each record's own: neither its words nor its picture are set for all of them here.
    let (_, _, info) = get_with(&app, "/admin/canvas/info?src=index.html%236&page=/", Some(&s.0)).await;
    assert_eq!(serde_json::from_str::<Value>(&info).unwrap()["alt"], Value::Null);
    let (status, _, _) = post_form(&app, "/admin/canvas/alt", Some(&s), &[("src", "index.html#6"), ("alt", "x")]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    use base64::Engine;
    let url = ok(&app, &builder(), "upload_media", json!({ "filename": "a.png", "data_base64": base64::engine::general_purpose::STANDARD.encode(png()) }))["path"].as_str().unwrap().to_string();
    let (status, body) = post_picture(&app, &s, &[("src", "index.html#6"), ("mode", "replace"), ("url", &url)]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(draft(&app).contains("<img src=\"{{ site.logo }}\""), "{}", draft(&app));
    let (status, body) = post_picture(&app, &s, &[("src", "index.html#5"), ("mode", "replace"), ("url", &url)]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(draft(&app).contains(&format!("<img src=\"{url}\" alt=")), "{}", draft(&app));
    // A paragraph is no image (the preview asked for one: the page changed under it).
    let (status, _, _) = post_form(&app, "/admin/canvas/alt", Some(&s), &[("src", "index.html#4"), ("alt", "x")]).await;
    assert_eq!(status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn the_workbench_offers_the_panel_the_palette_and_the_sheets_in_both_languages() {
    let (app, s, _) = setup().await;
    let (_, _, page) = get_with(&app, "/admin", Some(&s.0)).await;
    for kind in cms_harness::canvas::kinds() {
        assert!(page.contains(&format!("data-tool=\"{kind}\"")), "the palette has no {kind}");
    }
    for piece in ["data-insp", "data-ctxmenu", "data-lib", "data-embed", "data-imged", "data-tool=\"library\"", "data-tool=\"embed\"", "data-i-num=\"rotate\"", "data-i-filter=\"grayscale\"", "data-c-askform"] {
        assert!(page.contains(piece), "{piece}");
    }
    for font in cms_harness::canvas::FONTS {
        assert!(page.contains(&font.replace('\'', "&#x27;")) || page.contains(font), "{font}");
    }
    for g in cms_harness::canvas::GRADIENTS {
        assert!(page.contains(g) && cms_harness::canvas::check("background-image", g).as_deref() == Ok(g), "{g}");
    }
    // An editor writes content: the tools that change pages are not theirs.
    let editor = admin_session(&app, "editor").await;
    let (_, _, page) = get_with(&app, "/admin", Some(&editor.0)).await;
    assert!(!page.contains("data-insp") && !page.contains("data-pen-toggle") && !page.contains("data-imged"), "an editor is offered the canvas's tools");
}
