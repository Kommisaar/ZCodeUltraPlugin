//! 上下文提醒 hook 的 I/O：读取会话用量与模型窗口、交接单指纹、状态文件读写。

use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::infra::db::open_optional;
use crate::infra::paths::{homedir, resolve_cli_db_path};
use crate::logic::guard::state::{fnv1a64_hex, Fingerprint, GuardState};

pub struct Usage {
    pub used: u64,
    pub provider_id: Option<String>,
    pub model_id: Option<String>,
}

pub fn latest_usage(session_id: &str) -> Option<Usage> {
    let db_path = resolve_cli_db_path();
    let conn = open_optional(&db_path)?;
    let mut stmt = conn
        .prepare("select data from message where session_id = ?1 order by time_created desc limit 200")
        .ok()?;
    let rows = stmt.query_map([session_id], |row| row.get::<_, String>(0)).ok()?;
    for data in rows.flatten() {
        let Ok(msg) = serde_json::from_str::<Value>(&data) else {
            continue;
        };
        if msg.get("role").and_then(|v| v.as_str()) != Some("assistant") {
            continue;
        }
        let Some(tokens) = msg.get("tokens") else {
            continue;
        };
        let input = tokens.get("input").and_then(|v| v.as_u64()).unwrap_or(0);
        let output = tokens.get("output").and_then(|v| v.as_u64()).unwrap_or(0);
        let total = tokens.get("total").and_then(|v| v.as_u64()).unwrap_or(0);
        let context_usage = if output > 0 {
            input.saturating_add(output)
        } else if total >= input {
            total
        } else {
            0
        };
        if context_usage > 0 {
            return Some(Usage {
                used: context_usage,
                provider_id: msg.get("providerId").and_then(|v| v.as_str()).map(str::to_string),
                model_id: msg.get("modelId").and_then(|v| v.as_str()).map(str::to_string),
            });
        }
    }
    None
}

pub fn read_model_config(provider_id: Option<&str>, model_id: Option<&str>) -> (Option<u64>, Option<u64>) {
    let Some(model_id) = model_id else {
        return (None, None);
    };
    let path = homedir().join(".zcode").join("v2").join("provider_config.json");
    let Ok(text) = fs::read_to_string(&path) else {
        return (None, None);
    };
    let Ok(cfg) = serde_json::from_str::<Value>(&text) else {
        return (None, None);
    };
    let Some(rules) = cfg
        .pointer("/config/modelConfigRules/providerModelRules")
        .and_then(|v| v.as_array())
    else {
        return (None, None);
    };
    let hit = rules
        .iter()
        .find(|rule| {
            rule.get("modelId").and_then(|v| v.as_str()) == Some(model_id)
                && provider_id.map_or(true, |p| {
                    rule.get("providerId").and_then(|v| v.as_str()) == Some(p)
                })
        })
        .or_else(|| {
            rules
                .iter()
                .find(|rule| rule.get("modelId").and_then(|v| v.as_str()) == Some(model_id))
        });
    let Some(hit) = hit else {
        return (None, None);
    };
    let props = hit
        .pointer("/config/properties")
        .or_else(|| hit.get("config"));
    let read = |key: &str| -> Option<u64> {
        props
            .and_then(|p| p.get(key))
            .and_then(|v| v.as_u64())
            .or_else(|| hit.pointer(&format!("/config/{key}")).and_then(|v| v.as_u64()))
            .filter(|v| *v > 0)
    };
    (read("contextWindow"), read("maxOutputTokens"))
}

/// 判断项目根目录是否存在可作为交接单读取的 `.handoff/latest.md`（拒绝符号链接，不读取正文）。
pub fn handoff_exists(cwd: &Path) -> bool {
    let dir = cwd.join(".handoff");
    let Ok(dir_meta) = fs::symlink_metadata(&dir) else {
        return false;
    };
    if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() {
        return false;
    }
    match fs::symlink_metadata(dir.join("latest.md")) {
        Ok(meta) => !meta.file_type().is_symlink() && meta.is_file(),
        Err(_) => false,
    }
}

pub fn fingerprint_handoff(cwd: &Path) -> Fingerprint {
    let file = cwd.join(".handoff").join("latest.md");
    let Ok(meta) = fs::symlink_metadata(&file) else {
        return Fingerprint::none();
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Fingerprint::none();
    }
    let Ok(bytes) = fs::read(&file) else {
        return Fingerprint::none();
    };
    let mtime_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    Fingerprint {
        exists: true,
        size: bytes.len() as u64,
        mtime_ms,
        hash: fnv1a64_hex(&bytes),
    }
}

pub fn state_path(session_id: &str) -> PathBuf {
    let safe: String = session_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    std::env::temp_dir()
        .join("zcode-session-context")
        .join("guard")
        .join(format!("{safe}.json"))
}

pub fn load_state(path: &Path) -> GuardState {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .map(|value| GuardState::from_json(&value))
        .unwrap_or_else(|| GuardState {
            epoch: 1,
            ..GuardState::default()
        })
}

pub fn save_state(path: &Path, state: &GuardState) {
    if let Some(parent) = path.parent() {
        if fs::create_dir_all(parent).is_err() {
            return;
        }
    }
    let _ = fs::write(path, state.to_json().to_string());
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
