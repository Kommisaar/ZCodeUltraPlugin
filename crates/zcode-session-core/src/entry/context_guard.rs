//! `--context-guard` 子命令入口：从 stdin 读 hook 事件 JSON，按阈值状态机向 stdout 输出
//! `hookSpecificOutput.additionalContext`。始终返回 0，不阻塞对话或工具调用。

use serde_json::{json, Value};
use std::env;
use std::io::{self, Read, Write};
use std::path::PathBuf;

use crate::infra::guard_io::{
    fingerprint_handoff, latest_usage, load_state, now_ms, read_model_config, save_state,
    state_path,
};
use crate::logic::guard::message::build_message;
use crate::logic::guard::state::{decide, Band};
use crate::logic::guard::thresholds::compute_thresholds;

const DEBUG_ENV: &str = "ZCODE_CONTEXT_GUARD_DEBUG";

fn read_hook_input() -> Option<Value> {
    let mut buf = String::new();
    io::stdin().read_to_string(&mut buf).ok()?;
    serde_json::from_str(&buf).ok()
}

fn run_inner() -> Option<()> {
    let input = read_hook_input()?;
    let event = input.get("hook_event_name").and_then(|v| v.as_str())?;
    if event != "UserPromptSubmit" && event != "PostToolUse" {
        return None;
    }
    let session_id = input
        .get("session_id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())?;

    let usage = latest_usage(session_id)?;
    let (context_window, max_output_tokens) =
        read_model_config(usage.provider_id.as_deref(), usage.model_id.as_deref());
    let thresholds = compute_thresholds(context_window, max_output_tokens, None);
    if thresholds.auto_compact_threshold == 0 {
        return None;
    }

    let cwd = input
        .get("cwd")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));
    let fp = fingerprint_handoff(&cwd);
    let sp = state_path(session_id);
    let prev = load_state(&sp);
    let (state, band) = decide(usage.used, &thresholds, &prev, &fp, now_ms());
    save_state(&sp, &state);

    if env::var(DEBUG_ENV).ok().as_deref() == Some("1") {
        let debug = json!({
            "event": event,
            "used": usage.used,
            "contextWindow": thresholds.context_window,
            "autoCompactThreshold": thresholds.auto_compact_threshold,
            "notifyAt": thresholds.notify_at,
            "urgentAt": thresholds.urgent_at,
            "resetAt": thresholds.reset_at,
            "handoffExists": fp.exists,
            "band": band.map(|b| match b { Band::Notify => "85", Band::Urgent => "90" }),
        });
        eprintln!("{debug}");
    }

    if let Some(band) = band {
        let additional_context = build_message(band, usage.used, &thresholds);
        let output = json!({
            "hookSpecificOutput": {
                "hookEventName": event,
                "additionalContext": additional_context,
            }
        });
        let mut stdout = io::stdout().lock();
        let _ = writeln!(stdout, "{output}");
        let _ = stdout.flush();
    }
    Some(())
}

/// `--context-guard` 模式入口：始终静默返回 0，不阻塞对话或工具调用。
pub fn run_context_guard() -> i32 {
    let _ = run_inner();
    0
}
