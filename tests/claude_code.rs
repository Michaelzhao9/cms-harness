//! The chat through Claude Code, against a stand-in for the `claude` program (tests/fake_claude.py): one test
//! walks a turn with tools, the next message of the same conversation, and what goes wrong.
#![cfg(unix)]
mod common;
use cms_harness::claude_code::{models, Client};
use cms_harness::llm::{Block, Message, Model, Role, Stop, ToolDef};
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;
use std::sync::{Arc, Mutex};

fn tools() -> Vec<ToolDef> {
    ["get_record", "list_records"].map(|name| ToolDef { name: name.into(), description: "读记录".into(), input_schema: json!({"type": "object"}) }).to_vec()
}

fn log(path: &std::path::Path) -> Vec<Value> {
    std::fs::read_to_string(path).unwrap_or_default().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_chat_runs_through_claude_code_and_keeps_its_own_tools() {
    if std::process::Command::new("python3").arg("--version").output().is_err() {
        eprintln!("python3 is not here: the stand-in for claude cannot run, so this test checks nothing");
        return;
    }
    let dir = common::scratch::root().join(format!("hc-fake-claude-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let fake = dir.join("claude");
    std::fs::write(&fake, format!("#!/bin/sh\nexec python3 -I {}/tests/fake_claude.py \"$@\"\n", env!("CARGO_MANIFEST_DIR"))).unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let said = dir.join("log.jsonl");
    // Set before anything reads them; this file's one test is the only one that does.
    std::env::set_var("HC_CLAUDE_BIN", &fake);
    std::env::set_var("FAKE_LOG", &said);
    // What must not reach the program: a key, or the session of an app the server was started from.
    std::env::set_var("ANTHROPIC_API_KEY", "sk-not-for-claude-code");
    std::env::set_var("CLAUDE_CODE_SESSION_ID", "someone-elses");

    assert_eq!(models().await.unwrap().iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["opus", "sonnet", "haiku"]);
    std::env::set_var("FAKE_SIGNED_OUT", "1");
    assert!(models().await.unwrap_err().contains("claude auth login"), "not signed in says how to sign in");
    std::env::remove_var("FAKE_SIGNED_OUT");

    let data = dir.join("data");
    let model = Client { model: "sonnet".into(), data_dir: data.clone(), files_as_text: false.into() };
    let heard = Arc::new(Mutex::new(String::new()));
    let h = heard.clone();
    let sink: cms_harness::llm::TextSink = Arc::new(move |t: &str| h.lock().unwrap().push_str(t));

    // ---- a turn: the model calls two tools, and neither runs inside Claude Code ----
    let mut history = vec![Message::user_text("第 7 条和第 8 条写了什么")];
    let reply = model.stream("你是后台的助手", &tools(), &history, sink.clone()).await.unwrap();
    assert_eq!(reply.stop, Stop::ToolUse);
    assert_eq!(*heard.lock().unwrap(), "我查一下");
    let calls: Vec<(String, String, Value)> = reply.tool_uses().map(|(id, name, input)| (id.to_string(), name.to_string(), input.clone())).collect();
    assert_eq!(calls.iter().map(|c| (c.1.as_str(), &c.2)).collect::<Vec<_>>(), [("get_record", &json!({"id": 7})), ("list_records", &json!({"id": 8}))], "the chat's own names, no prefix");
    let started = log(&said);
    let args: Vec<&str> = started[0]["args"].as_array().unwrap().iter().map(|a| a.as_str().unwrap()).collect();
    let after = |flag: &str| args[args.iter().position(|a| *a == flag).unwrap_or_else(|| panic!("{flag} in {args:?}")) + 1];
    assert_eq!((after("--tools"), after("--setting-sources"), after("--model"), after("--allowedTools")), ("", "", "sonnet", "mcp__harness"), "none of its own tools or settings");
    assert!(args.contains(&"--strict-mcp-config") && args.contains(&"--session-id") && !args.contains(&"--resume"));
    assert_eq!(started[0]["system"], "你是后台的助手");
    assert_eq!(started[0]["env"], json!([]), "no key and no other app's session reach it");
    assert!(started[0]["cwd"].as_str().unwrap().ends_with("data/claude-code"));
    let session = after("--session-id").to_string();

    // The chat ran the tools; the results go back to the process that is waiting, which finishes the turn.
    history.push(reply.into_message());
    history.push(Message { role: Role::User, content: vec![
        Block::ToolResult { tool_use_id: calls[0].0.clone(), content: "标题：开业".into(), is_error: false },
        Block::ToolResult { tool_use_id: calls[1].0.clone(), content: "没有这个集合".into(), is_error: true },
    ] });
    let reply = model.stream("你是后台的助手", &tools(), &history, sink.clone()).await.unwrap();
    assert_eq!((reply.text().as_str(), &reply.stop), ("查到了：标题：开业；没有这个集合（出错：True）", &Stop::EndTurn));
    assert_eq!(log(&said).len(), 1, "the same process, not a new one");

    // ---- the next message of the conversation goes on in the same Claude Code session ----
    history.push(reply.into_message());
    history.push(Message::user_text("再说一遍"));
    let reply = model.send("你是后台的助手", &tools(), &history).await.unwrap();
    assert_eq!(reply.text(), "接着说：再说一遍");
    let again = log(&said);
    assert!(again[1]["args"].as_array().unwrap().windows(2).any(|w| w[0] == "--resume" && w[1] == session.as_str()), "{}", again[1]["args"]);
    assert_eq!(again[1]["user"], "再说一遍", "only the new message: the session holds the rest");

    // ---- a conversation Claude Code does not hold (after a restart) is written out for a new session ----
    let other = vec![Message::user_text("加一条新闻"), Message { role: Role::Assistant, content: vec![Block::Text("加好了".into())] }, Message::user_text("标题改短")];
    let reply = model.send("", &tools(), &other).await.unwrap();
    assert_eq!(reply.stop, Stop::ToolUse, "a new session, started on the record");
    let fresh = log(&said);
    let user = fresh[2]["user"].as_str().unwrap();
    assert!(user.contains("[The admin] 加一条新闻") && user.contains("[You] 加好了") && user.ends_with("标题改短"), "{user}");
    assert!(fresh[2]["system"].is_null());

    // ---- a PDF goes in as the file itself; one Claude Code does not take is said again as its text ----
    let pdf = |name: &str| Block::Document { name: name.into(), media_type: "application/pdf".into(), data_base64: "JVBERi0=".into(), note: "（上面是附件）".into(), text: "（附件的文字）「报价单」".into() };
    assert!(model.reads_pdf());
    model.send("", &tools(), &[Message { role: Role::User, content: vec![pdf("报价.pdf"), Block::Text("照着改".into())] }]).await.unwrap();
    assert_eq!(log(&said)[3]["user"], "[document] （上面是附件） 照着改");
    model.send("", &tools(), &[Message { role: Role::User, content: vec![pdf("refuse.pdf"), Block::Text("照着改".into())] }]).await.unwrap();
    let retried = log(&said);
    assert_eq!(retried[4]["user"], "[document] （上面是附件） 照着改", "tried as the file");
    let user = retried[5]["user"].as_str().unwrap();
    assert!(user.contains("（附件的文字）「报价单」") && user.contains("照着改") && !user.contains("[document]"), "{user}: then as what was read out of it");
    assert!(!model.reads_pdf(), "and files go as text from then on");

    // ---- not signed in any more: said plainly ----
    let e = model.send("", &tools(), &[Message::user_text("fail")]).await.unwrap_err();
    assert!(e.contains("claude auth login"), "{e}");
    // No program at all.
    std::env::set_var("HC_CLAUDE_BIN", dir.join("nowhere"));
    assert!(model.send("", &tools(), &[Message::user_text("x")]).await.unwrap_err().contains("找不到 Claude Code"));
    assert!(models().await.unwrap_err().contains("找不到 Claude Code"));
}
