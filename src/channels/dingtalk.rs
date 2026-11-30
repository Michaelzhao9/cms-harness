//! Not written yet: the connection kind exists, and Settings does not offer it while it asks for nothing.

use super::hooked::{Asked, Field, Received};
use super::link::Outgoing;
use super::Fault;
use serde_json::Value;

pub const FIELDS: &[Field] = &[];
pub const STEPS: &str = "";

pub async fn check(_secret: &Value) -> Result<Value, String> {
    Err("这种聊天软件还没有做好。".into())
}

pub fn receive(_secret: &Value, _asked: &Asked) -> Result<Received, u16> {
    Err(404)
}

pub async fn send(_secret: &Value, _to: &str, _context: &Value, _out: &Outgoing) -> Result<(), Fault> {
    Err(Fault::Other("这种聊天软件还没有做好。".into()))
}
