//! ZCode 历史会话检索与任务续接核心逻辑。

mod args;
mod db;
mod defs;
mod recall;
mod regex_scan;
mod tools_recall;
mod tools_search;
mod util;

pub use zcode_mcp_core::{Tool, ToolError};

pub use defs::{tool_defs, SERVER_INSTRUCTIONS, SERVER_NAME, SERVER_VERSION};
pub use regex_scan::run_regex_worker;

pub fn server_name() -> &'static str {
    SERVER_NAME
}

pub fn server_version() -> &'static str {
    SERVER_VERSION
}

pub fn server_instructions() -> &'static str {
    SERVER_INSTRUCTIONS
}
