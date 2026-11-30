//! Claude Code where the real thing cannot run (Windows). The chat reaches Claude Code's tools over a Unix socket
//! (`claude_code.rs`), which this system does not have: the choice is still listed, and says so when picked.
//! Everything else in the environment is the same here.

use crate::llm::{BoxFut, Message, Model, ModelInfo, Reply, ToolDef};
use std::path::PathBuf;

const NOT_HERE: &str = "这台服务器是 Windows，还不能通过 Claude Code 跑对话：请换一种模型服务，或者把环境装在 Linux 或 macOS 上。";

pub async fn models() -> Result<Vec<ModelInfo>, String> {
    Err(NOT_HERE.into())
}

pub struct Client {
    pub model: String,
    pub data_dir: PathBuf,
    pub files_as_text: std::sync::atomic::AtomicBool,
}

impl Model for Client {
    fn send<'a>(&'a self, _: &'a str, _: &'a [ToolDef], _: &'a [Message]) -> BoxFut<'a, Result<Reply, String>> {
        Box::pin(async { Err(NOT_HERE.to_string()) })
    }
}

/// The other end of the socket: there is none here.
pub fn bridge(_socket: &str) -> std::io::Result<()> {
    Err(std::io::Error::new(std::io::ErrorKind::Unsupported, NOT_HERE))
}
