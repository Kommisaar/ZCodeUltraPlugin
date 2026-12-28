//! ZCode 历史会话检索与任务续接核心逻辑。
//!
//! 分层：`entry`（子命令入口）→ `mcp`（MCP 工具）→ `logic`（纯逻辑）→ `infra`（I/O 基础）。

mod entry;
mod infra;
mod logic;
mod mcp;

pub use zcode_mcp_core::{Tool, ToolError};

pub use entry::context_guard::run_context_guard;
pub use entry::compact_reminder::run_compact_reminder;
pub use entry::regex_worker::run_regex_worker;
pub use mcp::defs::{SERVER_INSTRUCTIONS, SERVER_NAME, SERVER_VERSION};
pub use mcp::registry::tool_defs;

pub fn server_name() -> &'static str {
    SERVER_NAME
}

pub fn server_version() -> &'static str {
    SERVER_VERSION
}

pub fn server_instructions() -> &'static str {
    SERVER_INSTRUCTIONS
}
