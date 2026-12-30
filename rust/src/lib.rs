pub mod app;
pub mod approval;
pub mod audit;
pub mod binding;
pub mod browser;
pub mod clipboard;
pub mod contract;
pub mod cursor_guardian;
pub mod desktop_icons;
pub mod estop;
pub mod freeze_card;
pub mod freeze_ui;
pub mod host_approval;
pub mod input;
pub mod janitor;
pub mod monitor;
pub mod native;
pub mod ocr;
pub mod operations;
pub mod policy;
pub mod protocol;
pub mod request;
pub mod screenshot;
pub mod sentinel;
pub mod sentinel_platform;
pub mod service;
pub mod uia;
pub mod vision;
pub mod write;

use serde_json::{Value, json};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn response(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

pub fn rpc_error(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message.into()}})
}

pub fn tool_result(ok: bool, error_code: &str, message: impl Into<String>, data: Value) -> Value {
    json!({"ok": ok, "error_code": error_code, "message": message.into(), "data": data})
}
