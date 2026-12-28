fn main() {
    if std::env::args().nth(1).as_deref() == Some("--regex-worker") {
        std::process::exit(zcode_session_core::run_regex_worker());
    }
    if std::env::args().nth(1).as_deref() == Some("--context-guard") {
        std::process::exit(zcode_session_core::run_context_guard());
    }
    if std::env::args().nth(1).as_deref() == Some("--compact-reminder") {
        std::process::exit(zcode_session_core::run_compact_reminder());
    }
    let tools = zcode_session_core::tool_defs();
    let info = zcode_mcp_core::ServerInfo {
        name: zcode_session_core::server_name(),
        version: zcode_session_core::server_version(),
        instructions: zcode_session_core::server_instructions(),
    };
    zcode_mcp_core::serve(tools, info);
}
