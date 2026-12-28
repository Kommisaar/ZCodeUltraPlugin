//! 通用工具：时间、路径、文本、关键词片段与 BM25 相关的小工具。

use chrono::{DateTime, Utc};
use serde_json::Value;
use std::env;
use std::path::{Component, Path, PathBuf};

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

pub fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// 对应 JavaScript 的 String.prototype.trim（额外把 U+FEFF 视为空白）。
pub fn js_is_whitespace(ch: char) -> bool {
    ch.is_whitespace() || ch == '\u{feff}'
}

pub fn js_trim(text: &str) -> &str {
    text.trim_matches(js_is_whitespace)
}

/// 按 UTF-16 code unit 区间切片（对应 JavaScript 的 slice）。
/// Rust 字符串不能保存半个代理对，因此边界落在代理对中间时保留完整字符。
pub fn utf16_slice(text: &str, start: usize, end: usize) -> String {
    if start >= end {
        return String::new();
    }
    let mut result = String::new();
    let mut pos = 0usize;
    for ch in text.chars() {
        if pos >= end {
            break;
        }
        let len = ch.len_utf16();
        if pos + len > start {
            result.push(ch);
        }
        pos += len;
    }
    result
}

pub fn take_utf16(text: &str, max_units: usize) -> String {
    utf16_slice(text, 0, max_units)
}

pub fn collapse_whitespace(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        if js_is_whitespace(ch) {
            if !out.is_empty() && !out.ends_with(' ') {
                out.push(' ');
            }
        } else {
            out.push(ch);
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

pub fn truncate_line(value: &str, max_units: usize) -> String {
    let text = collapse_whitespace(value);
    if utf16_len(&text) > max_units {
        format!("{}…", take_utf16(&text, max_units))
    } else {
        text
    }
}

pub fn normalize_workspace(value: &str) -> String {
    let replaced = js_trim(value).replace('\\', "/");
    let trimmed = replaced.trim_end_matches('/');
    trimmed.to_lowercase()
}

pub fn escape_like(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

pub fn count_occurrences(haystack: &str, needle: &str, cap: usize) -> usize {
    if needle.is_empty() {
        return 0;
    }
    let mut count = 0usize;
    let mut from = 0usize;
    while count < cap {
        let Some(found) = haystack[from..].find(needle) else {
            break;
        };
        count += 1;
        from += found + needle.len().max(1);
        if from > haystack.len() {
            break;
        }
    }
    count
}

pub fn iso_time(ms: i64) -> Option<String> {
    if ms <= 0 {
        return None;
    }
    DateTime::<Utc>::from_timestamp_millis(ms).map(|dt| dt.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
}

pub fn iso_time_opt(ms: Option<i64>) -> Option<String> {
    ms.and_then(iso_time)
}

/// JS Number(value) 的常见行为（用于工具输出裁剪与字符串描述）。
pub fn js_value_to_string(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => {
            if let Some(integer) = number.as_i64() {
                integer.to_string()
            } else if let Some(float) = number.as_f64() {
                if float.fract() == 0.0 {
                    format!("{}", float as i64)
                } else {
                    format!("{float}")
                }
            } else {
                number.to_string()
            }
        }
        Value::String(text) => text.clone(),
        Value::Array(_) | Value::Object(_) => {
            serde_json::to_string(value).unwrap_or_else(|_| "null".to_string())
        }
    }
}

pub fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().map(|v| v != 0.0).unwrap_or(false),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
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

// ── 片段窗口 ──

#[derive(Clone, Copy, Debug)]
pub struct Hit {
    pub index: usize,
    pub length: usize,
}

pub fn pick_snippet_windows(
    text_length: usize,
    hits: &[Hit],
    max_snippets: usize,
    radius: usize,
) -> Vec<(usize, usize)> {
    if text_length == 0 || hits.is_empty() || max_snippets == 0 {
        return Vec::new();
    }
    let mut windows: Vec<(usize, usize)> = Vec::new();
    let overlaps = |start: usize, end: usize, windows: &[(usize, usize)]| {
        windows.iter().any(|(w_start, w_end)| start < *w_end && end > *w_start)
    };
    let try_add = |hit: &Hit, windows: &mut Vec<(usize, usize)>| {
        if windows.len() >= max_snippets {
            return;
        }
        let start = hit.index.saturating_sub(radius);
        let end = (hit.index + hit.length + radius).min(text_length);
        if overlaps(start, end, windows) {
            return;
        }
        windows.push((start, end));
    };
    let stride = ((hits.len() as f64) / (max_snippets as f64)).ceil().max(1.0) as usize;
    let mut i = 0;
    while i < hits.len() && windows.len() < max_snippets {
        try_add(&hits[i], &mut windows);
        i += stride;
    }
    for hit in hits {
        if windows.len() >= max_snippets {
            break;
        }
        try_add(hit, &mut windows);
    }
    windows.sort_by_key(|(start, _)| *start);
    windows
}

pub fn format_snippets(text: &str, windows: &[(usize, usize)]) -> Vec<String> {
    let total = utf16_len(text);
    windows
        .iter()
        .map(|(start, end)| {
            let body = collapse_whitespace(&utf16_slice(text, *start, *end));
            format!(
                "{}{}{}",
                if *start > 0 { "…" } else { "" },
                body,
                if *end < total { "…" } else { "" }
            )
        })
        .collect()
}

#[derive(Clone, Copy)]
struct LowerSegment {
    lower_end: usize,
    origin_start: usize,
    origin_end: usize,
}

/// 计算小写文本，并记录每个原字符的小写展开区间到原文 UTF-16 范围的映射。
/// 小写转换可能扩展字符（如 İ → i + 组合点），不能直接用 lower 的偏移切原文。
fn lower_with_origin_map(text: &str) -> (String, Vec<LowerSegment>) {
    let canonical = text.to_lowercase();
    let mut segments = Vec::with_capacity(text.chars().count());
    let mut lower_byte = 0usize;
    let mut origin_utf16 = 0usize;
    for ch in text.chars() {
        let lower_len: usize = ch.to_lowercase().map(char::len_utf8).sum();
        let origin_len = ch.len_utf16();
        segments.push(LowerSegment {
            lower_end: lower_byte + lower_len,
            origin_start: origin_utf16,
            origin_end: origin_utf16 + origin_len,
        });
        lower_byte += lower_len;
        origin_utf16 += origin_len;
    }
    if lower_byte == canonical.len() {
        return (canonical, segments);
    }
    // 极少数上下文相关的大小写映射可能与逐字符长度不一致；回退到逐字符映射，
    // 保证片段偏移始终与使用的 lower 文本一致。
    let mut lower = String::with_capacity(text.len());
    let mut segments = Vec::with_capacity(text.chars().count());
    let mut origin_utf16 = 0usize;
    for ch in text.chars() {
        for mapped in ch.to_lowercase() {
            lower.push(mapped);
        }
        let origin_len = ch.len_utf16();
        segments.push(LowerSegment {
            lower_end: lower.len(),
            origin_start: origin_utf16,
            origin_end: origin_utf16 + origin_len,
        });
        origin_utf16 += origin_len;
    }
    (lower, segments)
}

fn origin_range_for_lower_hit(
    segments: &[LowerSegment],
    lower_start: usize,
    lower_end: usize,
) -> Option<(usize, usize)> {
    if lower_start >= lower_end {
        return None;
    }
    let start_index = segments.partition_point(|seg| seg.lower_end <= lower_start);
    let end_index = segments.partition_point(|seg| seg.lower_end < lower_end);
    let start_seg = segments.get(start_index)?;
    let end_seg = segments.get(end_index)?;
    let origin_start = start_seg.origin_start;
    let origin_end = end_seg.origin_end;
    (origin_end > origin_start).then_some((origin_start, origin_end - origin_start))
}

/// 关键词模式的上下文片段：围绕每个词的出现位置截取（偏移与窗口均按 UTF-16 code unit 计算）。
pub fn build_snippets(
    text: &str,
    token_lowers: &[String],
    max_snippets: usize,
    radius: usize,
) -> Vec<String> {
    if text.is_empty() || token_lowers.is_empty() || max_snippets == 0 {
        return Vec::new();
    }
    let (lower, segments) = lower_with_origin_map(text);
    let mut hits: Vec<Hit> = Vec::new();
    for token in token_lowers {
        if token.is_empty() {
            continue;
        }
        let mut from = 0usize;
        let mut found = 0usize;
        while found < 40 {
            let Some(relative) = lower[from..].find(token.as_str()) else {
                break;
            };
            let index = from + relative;
            let end = index + token.len();
            if let Some((origin_start, origin_length)) =
                origin_range_for_lower_hit(&segments, index, end)
            {
                hits.push(Hit {
                    index: origin_start,
                    length: origin_length,
                });
            }
            from = end.max(index + 1);
            found += 1;
            if from > lower.len() {
                break;
            }
        }
    }
    if hits.is_empty() {
        return Vec::new();
    }
    hits.sort_by_key(|hit| hit.index);
    let windows = pick_snippet_windows(utf16_len(text), &hits, max_snippets, radius);
    format_snippets(text, &windows)
}

/// 正则模式的上下文片段：matches 为 worker 返回的 UTF-16 偏移 {index,length}。
pub fn build_snippets_from_matches(
    text: &str,
    matches: &[(usize, usize)],
    max_snippets: usize,
    radius: usize,
) -> Vec<String> {
    if text.is_empty() || matches.is_empty() || max_snippets == 0 {
        return Vec::new();
    }
    let hits: Vec<Hit> = matches
        .iter()
        .map(|(index, length)| Hit {
            index: *index,
            length: *length,
        })
        .collect();
    let windows = pick_snippet_windows(utf16_len(text), &hits, max_snippets, radius);
    format_snippets(text, &windows)
}

pub fn clipped(text: &str, width: usize) -> String {
    let total = utf16_len(text);
    if total <= width {
        return text.to_string();
    }
    let left = (width * 2) / 3;
    let right_length = width as isize - left as isize - 3;
    let left_part = utf16_slice(text, 0, left);
    let right_part = if right_length > 0 {
        let take = right_length as usize;
        utf16_slice(text, total.saturating_sub(take), total)
    } else {
        String::new()
    };
    format!("{left_part} … {right_part}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_slicing_keeps_valid_characters() {
        assert_eq!(utf16_len("a😀b"), 4);
        assert_eq!(utf16_slice("a😀b", 1, 3), "😀");
        // 边界落在代理对中间时保留完整字符，不产生损坏文本
        assert_eq!(utf16_slice("a😀b", 1, 2), "😀");
        assert_eq!(utf16_slice("a😀b", 2, 4), "😀b");
        assert_eq!(utf16_slice("a😀b", 4, 99), "");
        assert_eq!(take_utf16("a😀b", 2), "a😀");
    }

    #[test]
    fn whitespace_and_trim_follow_js_behavior() {
        assert_eq!(js_trim("\u{feff}  hi \t\n"), "hi");
        assert_eq!(collapse_whitespace(" \u{feff}a\t\n b  c "), "a b c");
        assert_eq!(truncate_line("a   b   c", 3), "a b…");
    }

    #[test]
    fn clipping_uses_utf16_units() {
        assert_eq!(clipped("short", 10), "short");
        assert_eq!(clipped("abcdefghijklmnop", 12), "abcdefgh … p");
        assert_eq!(clipped("😀😀😀😀", 6), "😀😀 … ");
    }

    #[test]
    fn snippets_locate_keywords_and_regex_matches() {
        let keyword = build_snippets("前😀 alpha 后", &["alpha".to_string()], 1, 5);
        assert_eq!(keyword.len(), 1);
        assert!(keyword[0].contains("alpha"));

        let regex = build_snippets_from_matches("0123456789 alpha 0123456789", &[(11, 5)], 1, 5);
        assert_eq!(regex.len(), 1);
        assert!(regex[0].starts_with('…') && regex[0].ends_with('…'));
        assert!(regex[0].contains("alpha"));
    }

    #[test]
    fn keyword_snippets_survive_casefold_expansion() {
        let text = format!("{} needle", "İ".repeat(140));
        let snippets = build_snippets(&text, &["needle".to_string()], 1, 130);
        assert_eq!(snippets.len(), 1);
        assert!(snippets[0].contains("needle"), "snippet was {:?}", snippets);

        let dotted_i = build_snippets("İ", &["i".to_string()], 1, 5);
        assert_eq!(dotted_i, vec!["İ"]);

        let greek = build_snippets("ΟΣ", &["ος".to_string()], 1, 5);
        assert_eq!(greek, vec!["ΟΣ"]);
    }

    #[test]
    fn occurrence_count_stops_at_cap() {
        assert_eq!(count_occurrences("aaaa", "aa", 100), 2);
        assert_eq!(count_occurrences("aaaa", "aa", 1), 1);
        assert_eq!(count_occurrences("abc", "", 10), 0);
    }
}
