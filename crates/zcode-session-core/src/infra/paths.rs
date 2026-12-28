//! 路径解析与安全判断：数据目录、项目归属、路径规范化与 I/O 错误码。
use std::env;
use std::path::{Component, Path, PathBuf};

use crate::infra::text::js_trim;

pub fn homedir() -> PathBuf {
    if let Ok(profile) = env::var("USERPROFILE") {
        if !js_trim(&profile).is_empty() {
            return PathBuf::from(profile);
        }
    }
    if let Ok(home) = env::var("HOME") {
        if !js_trim(&home).is_empty() {
            return PathBuf::from(home);
        }
    }
    PathBuf::from(".")
}

pub fn resolve_tasks_index_path() -> PathBuf {
    env_path_or_default(
        "ZCODE_SESSION_CONTEXT_TASKS_INDEX",
        join_home(&[".zcode", "v2", "tasks-index.sqlite"]),
    )
}

pub fn resolve_cli_db_path() -> PathBuf {
    env_path_or_default(
        "ZCODE_SESSION_CONTEXT_CLI_DB",
        join_home(&[".zcode", "cli", "db", "db.sqlite"]),
    )
}

fn join_home(parts: &[&str]) -> PathBuf {
    // 先做词法规范化，保证与 Node path.join 一样使用平台分隔符并去掉多余分隔符。
    let mut path = lexical_normalize(&homedir());
    for part in parts {
        path.push(part);
    }
    path
}

fn env_path_or_default(env_name: &str, default: PathBuf) -> PathBuf {
    match env::var(env_name) {
        Ok(value) if !js_trim(&value).is_empty() => PathBuf::from(js_trim(&value)),
        _ => default,
    }
}

pub fn normalize_workspace(value: &str) -> String {
    let replaced = js_trim(value).replace('\\', "/");
    let trimmed = replaced.trim_end_matches('/');
    trimmed.to_lowercase()
}

pub fn expand_home_path(value: &str) -> PathBuf {
    if value == "~" {
        return homedir();
    }
    if let Some(rest) = value.strip_prefix("~/").or_else(|| value.strip_prefix("~\\")) {
        return homedir().join(rest);
    }
    PathBuf::from(value)
}

#[cfg(windows)]
fn strip_windows_verbatim(path: PathBuf) -> PathBuf {
    if let Some(text) = path.to_str() {
        if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = text.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    path
}

#[cfg(not(windows))]
fn strip_windows_verbatim(path: PathBuf) -> PathBuf {
    path
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        env::current_dir().unwrap_or_else(|_| PathBuf::from(".")).join(path)
    };
    let mut out = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// 对齐 Node 的 realpathSync.native + resolve 回退；Windows 下用于比较时转小写。
pub fn canonical_path(path: &Path) -> PathBuf {
    let resolved = std::fs::canonicalize(path)
        .map(strip_windows_verbatim)
        .unwrap_or_else(|_| lexical_normalize(path));
    #[cfg(windows)]
    {
        PathBuf::from(resolved.to_string_lossy().to_lowercase())
    }
    #[cfg(not(windows))]
    {
        resolved
    }
}

/// 展示用规范化路径：保留真实大小写（仅去除 Windows verbatim 前缀）。
pub fn resolve_real_path(path: &Path) -> PathBuf {
    std::fs::canonicalize(path)
        .map(strip_windows_verbatim)
        .unwrap_or_else(|_| lexical_normalize(path))
}

fn path_key(path: &Path) -> String {
    let resolved = resolve_real_path(path);
    #[cfg(windows)]
    {
        resolved.to_string_lossy().to_lowercase()
    }
    #[cfg(not(windows))]
    {
        resolved.to_string_lossy().to_string()
    }
}

pub fn is_path_inside(base: &Path, target: &Path) -> bool {
    let base_key = path_key(base);
    let target_key = path_key(target);
    if target_key == base_key {
        return true;
    }
    let base_prefix = if base_key.ends_with(std::path::MAIN_SEPARATOR) {
        base_key
    } else {
        format!("{}{}", base_key, std::path::MAIN_SEPARATOR)
    };
    target_key.starts_with(&base_prefix)
}

pub fn path_belongs_to_project(directory: &str, root: &Path) -> bool {
    let trimmed = js_trim(directory);
    if trimmed.is_empty() {
        return false;
    }
    let expanded = expand_home_path(trimmed);
    if !expanded.is_absolute() {
        return false;
    }
    let canonical_dir = canonical_path(&expanded);
    let canonical_root = canonical_path(root);
    let dir_key = canonical_dir.to_string_lossy().to_string();
    let root_key = canonical_root.to_string_lossy().to_string();
    if dir_key == root_key {
        return true;
    }
    if !root.join(".git").exists() {
        return false;
    }
    let root_prefix = if root_key.ends_with(std::path::MAIN_SEPARATOR) {
        root_key.clone()
    } else {
        format!("{}{}", root_key, std::path::MAIN_SEPARATOR)
    };
    if !dir_key.starts_with(&root_prefix) {
        return false;
    }
    let root_real_key = path_key(root);
    let mut cursor = resolve_real_path(&expanded);
    loop {
        let cursor_key = path_key(&cursor);
        if cursor_key == root_real_key {
            return true;
        }
        if cursor.join(".git").exists() {
            return false;
        }
        match cursor.parent() {
            Some(parent) if parent != cursor => cursor = parent.to_path_buf(),
            _ => return false,
        }
    }
}

pub fn io_error_code(error: &std::io::Error) -> String {
    #[cfg(windows)]
    if let Some(code) = error.raw_os_error() {
        return match code {
            2 | 3 => "ENOENT".to_string(),
            5 | 32 => "EACCES".to_string(),
            _ => format!("OS-{code}"),
        };
    }
    #[cfg(not(windows))]
    if let Some(code) = error.raw_os_error() {
        return match code {
            2 => "ENOENT".to_string(),
            21 => "EISDIR".to_string(),
            13 => "EACCES".to_string(),
            _ => format!("OS-{code}"),
        };
    }
    error.to_string()
}
