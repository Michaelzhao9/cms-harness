//! What the assistant can do about chat apps from the admin's own chat in the back office: start a connection
//! (the admin scans the code or types the token on a card; no secret passes through the model), say which
//! connections there are, and take one away.

use super::link::{self, Kind};
use super::signin;
use crate::chat::Card;
use crate::llm::ToolDef;
use crate::Shared;
use serde_json::{json, Value};

pub const CONNECT: &str = "connect_chat_app";
pub const LIST: &str = "list_chat_apps";
pub const DISCONNECT: &str = "disconnect_chat_app";

pub fn is(name: &str) -> bool {
    [CONNECT, LIST, DISCONNECT].contains(&name)
}

pub fn tools() -> Vec<ToolDef> {
    let none = json!({"type": "object", "properties": {}});
    vec![
        ToolDef {
            name: CONNECT.into(),
            description: "把管理员的微信或 Telegram 连到这个助手上，连上以后他在那个软件里发消息就和在这里说话一样。app 写 weixin 或 telegram。调用后对话里出现一张卡片：微信是一个二维码，他用手机微信扫一下、在手机上点确认；Telegram 是一个填口令的框，他先在 Telegram 里找 @BotFather 发 /newbot 建一个机器人，把得到的口令填进卡片（口令只填在卡片里，不要让他发到对话里，他发了你也不要用），然后扫卡片上出现的配对码。卡片会自己跟着进度变，连没连上用 list_chat_apps 看。".into(),
            input_schema: json!({"type": "object", "properties": {"app": {"type": "string", "enum": ["weixin", "telegram"]}}, "required": ["app"]}),
        },
        ToolDef { name: LIST.into(), description: "列出已经连上的聊天软件：是哪一种、是哪位管理员的、现在通不通、上一条消息是什么时候，还有正在进行的微信扫码走到哪一步。".into(), input_schema: none },
        ToolDef {
            name: DISCONNECT.into(),
            description: "断开一个聊天软件的连接（id 来自 list_chat_apps）。断开前先用 ask_user 问管理员。".into(),
            input_schema: json!({"type": "object", "properties": {"id": {"type": "integer"}}, "required": ["id"]}),
        },
    ]
}

/// Runs one of these for the admin at the chat: what to tell the model, and a card to show when there is one.
pub async fn call(app: &Shared, admin: i64, name: &str, input: &Value) -> Result<(String, Option<Card>), String> {
    let a = app.clone();
    let listed = move || link::list(&a.conn());
    match name {
        CONNECT => match input["app"].as_str() {
            Some("weixin") => {
                signin::begin(app, admin).await?;
                Ok(("二维码已经显示在对话里的卡片上。请管理员用手机微信扫码，并在手机上点确认；手机上如果显示几位数字，填进卡片。卡片会自己变成“连上了”，不用他再回来告诉你。".into(), Some(Card::Connect { app: "weixin".into(), admin })))
            }
            Some("telegram") => Ok(("对话里出现了一张填口令的卡片。告诉管理员：在 Telegram 里找 @BotFather，发 /newbot，照它说的起名字，把它给的口令填进卡片，再扫卡片上出现的配对码、在 Telegram 里按「开始」。口令只填在卡片里。".into(), Some(Card::Connect { app: "telegram".into(), admin }))),
            _ => Err("app 写 weixin 或 telegram。".into()),
        },
        LIST => {
            let list = tokio::task::spawn_blocking(listed).await.map_err(|e| e.to_string())??;
            let rows: Vec<Value> = list
                .iter()
                .map(|c| json!({ "id": c.id, "app": c.kind.as_str(), "admin_id": c.admin_id, "yours": c.admin_id == admin, "working": c.state == "on", "note": c.note,
                    "waiting_for_pairing": c.kind == Kind::Telegram && c.peer.is_empty(), "last_message_at": c.last_at }))
                .collect();
            let signing = signin::shown(app, admin).map(|s| s["stage"].clone());
            Ok((json!({ "connections": rows, "weixin_sign_in": signing }).to_string(), None))
        }
        DISCONNECT => {
            let id = input["id"].as_i64().ok_or("id 要是 list_chat_apps 里的编号。")?;
            let a = app.clone();
            match tokio::task::spawn_blocking(move || link::disconnect(&a, id)).await.map_err(|e| e.to_string())?? {
                true => Ok(("断开了。".into(), None)),
                false => Err(format!("没有编号是 {id} 的连接：用 list_chat_apps 看有哪些。")),
            }
        }
        _ => Err(format!("没有工具“{name}”。")),
    }
}
