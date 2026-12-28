//! 单会话正则检索：使用 regress（ECMAScript 语法）扫描，并由父进程以子进程隔离；
//! 父进程同时监视子进程的耗时与内存占用，超时或超限时终止扫描。

use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};
use zcode_mcp_core::ToolError;

use crate::util::utf16_len;

pub const MAX_REGEX_LENGTH: usize = 500;
pub const MAX_REGEX_MATCHES_PER_UNIT: usize = 200;
const DEFAULT_REGEX_TIMEOUT_MS: u64 = 10000;
const DEFAULT_REGEX_MEMORY_MB: u64 = 512;
const WORKER_FLAG: &str = "--regex-worker";
const MEMORY_CHECK_INTERVAL: Duration = Duration::from_millis(25);

pub fn regex_timeout_ms() -> u64 {
    match std::env::var("ZCODE_SESSION_CONTEXT_REGEX_TIMEOUT_MS") {
        Ok(raw) => match raw.trim().parse::<f64>() {
            Ok(value) if value.is_finite() && value >= 50.0 => value.round() as u64,
            _ => DEFAULT_REGEX_TIMEOUT_MS,
        },
        Err(_) => DEFAULT_REGEX_TIMEOUT_MS,
    }
}

fn parse_memory_limit_mb(raw: Option<&str>) -> Option<u64> {
    match raw {
        None => Some(DEFAULT_REGEX_MEMORY_MB),
        Some(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return Some(DEFAULT_REGEX_MEMORY_MB);
            }
            match trimmed.parse::<u64>() {
                Ok(0) => None,
                Ok(mb) => Some(mb),
                Err(_) => Some(DEFAULT_REGEX_MEMORY_MB),
            }
        }
    }
}

/// 子进程内存上限（字节）；None 表示通过环境变量设为 0 关闭。
pub fn regex_memory_limit_bytes() -> Option<u64> {
    let raw = std::env::var("ZCODE_SESSION_CONTEXT_REGEX_MEMORY_MB").ok();
    parse_memory_limit_mb(raw.as_deref()).map(|mb| mb.saturating_mul(1024 * 1024))
}

#[cfg(windows)]
#[allow(dead_code)]
#[repr(C)]
struct ProcessMemoryCountersEx {
    cb: u32,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
    private_usage: usize,
}

#[cfg(windows)]
fn process_memory_bytes(pid: u32) -> Option<u64> {
    use std::ffi::c_void;
    use std::mem::{size_of, zeroed};

    type Handle = *mut c_void;
    const PROCESS_QUERY_INFORMATION: u32 = 0x0400;
    const PROCESS_VM_READ: u32 = 0x0010;

    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(desired_access: u32, inherit_handle: i32, process_id: u32) -> Handle;
        fn CloseHandle(handle: Handle) -> i32;
    }
    #[link(name = "psapi")]
    extern "system" {
        fn GetProcessMemoryInfo(
            process: Handle,
            counters: *mut ProcessMemoryCountersEx,
            cb: u32,
        ) -> i32;
    }

    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, 0, pid);
        if handle.is_null() {
            return None;
        }
        let mut counters: ProcessMemoryCountersEx = zeroed();
        counters.cb = size_of::<ProcessMemoryCountersEx>() as u32;
        let ok = GetProcessMemoryInfo(handle, &mut counters, counters.cb);
        CloseHandle(handle);
        if ok == 0 {
            return None;
        }
        Some(counters.working_set_size.max(counters.private_usage) as u64)
    }
}

#[cfg(target_os = "linux")]
fn process_memory_bytes(pid: u32) -> Option<u64> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            let kb: u64 = rest.split_whitespace().next()?.parse().ok()?;
            return Some(kb.saturating_mul(1024));
        }
    }
    None
}

#[cfg(not(any(windows, target_os = "linux")))]
fn process_memory_bytes(_pid: u32) -> Option<u64> {
    None
}

/// 将 regress 的解析错误包装为与 Node/V8 风格接近的中文错误；常见语法错误翻译为 V8 文案。
fn invalid_regex_message(source: &str, flags: &str, detail: &str) -> String {
    let mapped = match detail {
        "Unbalanced bracket" => "Unterminated character class",
        "Unbalanced parenthesis" => "Unterminated group",
        "Unterminated escape" => "\\ at end of pattern",
        "Invalid character range" | "Invalid class set range" => {
            "Range out of order in character class"
        }
        other => other,
    };
    format!("无效的正则表达式：Invalid regular expression: /{source}/{flags}g: {mapped}")
}

fn unicode_mode(flags: &str) -> bool {
    flags.contains('u') || flags.contains('v')
}

/// 构造与 JavaScript RegExp 更一致的正则：
/// - u/v 模式按 Unicode 码点解析 pattern，配合 UTF-16 输入合并代理对；
/// - 非 u/v 模式按 UTF-16 code unit 解析 pattern 与输入（如 emoji 拆成两个代理项）。
fn compile_regex(source: &str, flags: &str) -> Result<regress::Regex, regress::Error> {
    if unicode_mode(flags) {
        regress::Regex::with_flags(source, flags)
    } else {
        let pattern: Vec<u32> = source.encode_utf16().map(u32::from).collect();
        regress::Regex::from_unicode(pattern.into_iter(), flags)
    }
}

fn find_range(
    regex: &regress::Regex,
    text_units: &[u16],
    start: usize,
    unicode: bool,
) -> Option<std::ops::Range<usize>> {
    let found = if unicode {
        regex.find_from_utf16(text_units, start).next()
    } else {
        regex.find_from_ucs2(text_units, start).next()
    };
    found.map(|matched| matched.range())
}

pub fn validate_regex(source: &str, flags: &str) -> Result<(), ToolError> {
    if utf16_len(source) > MAX_REGEX_LENGTH {
        return Err(ToolError::new(format!(
            "正则表达式过长（最多 {MAX_REGEX_LENGTH} 个字符）"
        )));
    }
    compile_regex(source, flags)
        .map(|_| ())
        .map_err(|error| ToolError::new(invalid_regex_message(source, flags, &error.text)))
}

#[derive(Clone, Debug)]
pub struct UnitScanResult {
    pub matches: Vec<(usize, usize)>,
    pub capped: bool,
}

fn scan_units(source: &str, flags: &str, units: &[Value], max_matches: usize) -> Result<Value, ToolError> {
    let unicode = unicode_mode(flags);
    let regex = compile_regex(source, flags)
        .map_err(|error| ToolError::new(invalid_regex_message(source, flags, &error.text)))?;
    let mut results = Vec::new();
    for unit in units {
        let unit_id = unit.get("unitId").and_then(Value::as_u64).unwrap_or(0);
        let text = unit.get("text").and_then(Value::as_str).unwrap_or("");
        // 按 UTF-16 code unit 扫描，与 JavaScript RegExp 的 index/length 及非 u 模式下
        // 对代理对（如 emoji）的处理保持一致。
        let text_units: Vec<u16> = text.encode_utf16().collect();
        let mut matches: Vec<Value> = Vec::new();
        let mut capped = false;
        let mut next_start = 0usize;
        loop {
            if next_start > text_units.len() {
                break;
            }
            let Some(range) = find_range(&regex, &text_units, next_start, unicode) else {
                break;
            };
            let (start, end) = (range.start, range.end);
            matches.push(json!({ "index": start, "length": end - start }));
            if matches.len() >= max_matches {
                let probe_start = if start == end && start < text_units.len() {
                    end + 1
                } else {
                    end
                };
                if probe_start <= text_units.len() {
                    capped = find_range(&regex, &text_units, probe_start, unicode).is_some();
                }
                break;
            }
            if start == end {
                if start >= text_units.len() {
                    break;
                }
                next_start = end + 1;
            } else {
                next_start = end;
            }
        }
        if !matches.is_empty() {
            results.push(json!({
                "unitId": unit_id,
                "matches": matches,
                "capped": capped,
            }));
        }
    }
    Ok(json!({ "results": results }))
}

/// 子进程入口：从 stdin 读取一个 JSON 扫描任务并写出结果 JSON。
pub fn run_regex_worker() -> i32 {
    let mut input = String::new();
    if let Err(error) = std::io::stdin().read_to_string(&mut input) {
        let _ = writeln!(
            std::io::stdout(),
            "{}",
            json!({ "error": format!("读取任务失败：{error}") })
        );
        return 1;
    }
    let payload: Value = match serde_json::from_str(&input) {
        Ok(value) => value,
        Err(error) => {
            let _ = writeln!(
                std::io::stdout(),
                "{}",
                json!({ "error": format!("解析任务失败：{error}") })
            );
            return 1;
        }
    };
    // 输入 JSON 字符串在解析完成后即可释放，避免与解析后的字符串表同时驻留。
    drop(input);
    let source = payload.get("source").and_then(Value::as_str).unwrap_or("");
    let flags = payload.get("flags").and_then(Value::as_str).unwrap_or("");
    let max_matches = payload
        .get("maxMatchesPerUnit")
        .and_then(Value::as_u64)
        .unwrap_or(MAX_REGEX_MATCHES_PER_UNIT as u64) as usize;
    let units = payload
        .get("units")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let output = match scan_units(source, flags, units, max_matches) {
        Ok(value) => value,
        Err(error) => json!({ "error": error.message }),
    };
    let stdout = std::io::stdout();
    let mut lock = stdout.lock();
    if let Err(error) = writeln!(&mut lock, "{output}") {
        eprintln!("[zcode-session-context] 正则工作进程写入 stdout 失败：{error}");
        return 1;
    }
    0
}

fn read_all_thread<R: Read + Send + 'static>(mut reader: R) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut buffer = Vec::new();
        let _ = reader.read_to_end(&mut buffer);
        buffer
    })
}

enum WorkerStop {
    Exited(std::process::ExitStatus),
    TimedOut,
    MemoryExceeded,
    WaitFailed(String),
}

/// 在独立子进程中执行正则扫描；超时或内存超限时终止子进程并返回可读错误。
pub fn run_regex_scan(
    source: &str,
    flags: &str,
    units: Vec<(usize, String)>,
) -> Result<HashMap<usize, UnitScanResult>, ToolError> {
    let payload_text = {
        let payload = json!({
            "source": source,
            "flags": flags,
            "maxMatchesPerUnit": MAX_REGEX_MATCHES_PER_UNIT,
            "units": units.into_iter().map(|(unit_id, text)| json!({ "unitId": unit_id, "text": text })).collect::<Vec<_>>(),
        });
        serde_json::to_string(&payload)
            .map_err(|error| ToolError::new(format!("无法序列化正则检索任务：{error}")))?
    };
    let exe = std::env::current_exe()
        .map_err(|error| ToolError::new(format!("无法启动正则检索工作进程：{error}")))?;
    let mut child = Command::new(exe)
        .arg(WORKER_FLAG)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| ToolError::new(format!("无法启动正则检索工作进程：{error}")))?;

    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| ToolError::new("无法启动正则检索工作进程：stdin 不可用"))?;
    let writer = thread::spawn(move || {
        let _ = stdin.write_all(payload_text.as_bytes());
    });
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| ToolError::new("无法启动正则检索工作进程：stdout 不可用"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| ToolError::new("无法启动正则检索工作进程：stderr 不可用"))?;
    let stdout_handle = read_all_thread(stdout);
    let stderr_handle = read_all_thread(stderr);

    let timeout_ms = regex_timeout_ms();
    let memory_limit = regex_memory_limit_bytes();
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let mut last_memory_check: Option<Instant> = None;
    let stop = loop {
        match child.try_wait() {
            Ok(Some(status)) => break WorkerStop::Exited(status),
            Ok(None) => {
                let now = Instant::now();
                if now >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break WorkerStop::TimedOut;
                }
                if let Some(limit) = memory_limit {
                    let should_check = last_memory_check
                        .map_or(true, |last| now.duration_since(last) >= MEMORY_CHECK_INTERVAL);
                    if should_check {
                        last_memory_check = Some(now);
                        if let Some(used) = process_memory_bytes(child.id()) {
                            if used > limit {
                                let _ = child.kill();
                                let _ = child.wait();
                                break WorkerStop::MemoryExceeded;
                            }
                        }
                    }
                }
                thread::sleep(Duration::from_millis(5));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                break WorkerStop::WaitFailed(error.to_string());
            }
        }
    };

    let _ = writer.join();
    let stdout_bytes = stdout_handle.join().unwrap_or_default();
    let stderr_bytes = stderr_handle.join().unwrap_or_default();
    let stderr_text = String::from_utf8_lossy(&stderr_bytes).trim().to_string();

    let status = match stop {
        WorkerStop::Exited(status) => status,
        WorkerStop::TimedOut => {
            let timeout_label = if timeout_ms >= 1000 {
                format!("{} 秒", (timeout_ms as f64 / 1000.0).round() as i64)
            } else {
                format!("{timeout_ms} 毫秒")
            };
            return Err(ToolError::new(format!(
                "正则检索超时（超过 {timeout_label}），可能存在灾难性回溯；请简化或收紧正则表达式后重试。"
            )));
        }
        WorkerStop::MemoryExceeded => {
            let limit_mb = memory_limit
                .map(|bytes| bytes / (1024 * 1024))
                .unwrap_or(DEFAULT_REGEX_MEMORY_MB);
            return Err(ToolError::new(format!(
                "正则检索内存占用超过上限（{limit_mb} MB），已终止扫描；请缩小 scope、缩窄会话范围或简化正则表达式后重试。可通过环境变量 ZCODE_SESSION_CONTEXT_REGEX_MEMORY_MB 调整上限（0 表示关闭）。"
            )));
        }
        WorkerStop::WaitFailed(detail) => {
            return Err(ToolError::new(format!(
                "正则检索失败：等待工作进程失败：{detail}"
            )));
        }
    };

    let stdout_text = String::from_utf8_lossy(&stdout_bytes).trim().to_string();
    let parsed: Option<Value> = serde_json::from_str(&stdout_text).ok();
    if let Some(value) = parsed {
        if let Some(error) = value.get("error").and_then(Value::as_str) {
            return Err(ToolError::new(format!("正则检索失败：{error}")));
        }
        if let Some(results) = value.get("results").and_then(Value::as_array) {
            let mut map = HashMap::new();
            for item in results {
                let unit_id = item.get("unitId").and_then(Value::as_u64).unwrap_or(0) as usize;
                let mut matches = Vec::new();
                if let Some(list) = item.get("matches").and_then(Value::as_array) {
                    for entry in list {
                        let index = entry.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                        let length = entry.get("length").and_then(Value::as_u64).unwrap_or(0) as usize;
                        matches.push((index, length));
                    }
                }
                let capped = item.get("capped").and_then(Value::as_bool).unwrap_or(false);
                map.insert(unit_id, UnitScanResult { matches, capped });
            }
            return Ok(map);
        }
    }

    let code = status.code();
    if let Some(code) = code {
        if code != 0 {
            let detail = if stderr_text.is_empty() {
                format!("正则检索工作进程意外退出（code={code}）")
            } else {
                format!("正则检索工作进程意外退出（code={code}）：{stderr_text}")
            };
            return Err(ToolError::new(detail));
        }
    }
    Err(ToolError::new(if stderr_text.is_empty() {
        "正则检索失败：正则工作进程未返回有效结果".to_string()
    } else {
        format!("正则检索失败：{stderr_text}")
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan(source: &str, flags: &str, text: &str, max_matches: usize) -> Value {
        let units = vec![json!({ "unitId": 7, "text": text })];
        scan_units(source, flags, &units, max_matches).unwrap()
    }

    #[test]
    fn javascript_regex_features_work() {
        let lookbehind = scan("(?<=a)b", "", "ab cb", 200);
        let matches = lookbehind["results"][0]["matches"].as_array().unwrap();
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0]["index"], 1);

        let backreference = scan("(a)\\1", "", "aa ab baa", 200);
        assert_eq!(backreference["results"][0]["matches"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn utf16_and_ucs2_modes_follow_javascript_surrogate_rules() {
        let no_u = scan(".", "", "a😀b", 200);
        let matches = no_u["results"][0]["matches"].as_array().unwrap();
        assert_eq!(matches.len(), 4);
        let u = scan(".", "u", "a😀b", 200);
        let matches = u["results"][0]["matches"].as_array().unwrap();
        assert_eq!(matches.len(), 3);
        assert_eq!(matches[1]["index"], 1);
        assert_eq!(matches[1]["length"], 2);
    }

    #[test]
    fn zero_length_matches_advance_and_cap_is_reported() {
        let anchors = scan("^|$", "", "abc", 200);
        assert!(anchors["results"][0]["matches"].as_array().unwrap().len() >= 2);

        let capped = scan("x", "", &"x".repeat(250), 200);
        let result = &capped["results"][0];
        assert_eq!(result["matches"].as_array().unwrap().len(), 200);
        assert_eq!(result["capped"], true);

        let exact = scan("x", "", &"x".repeat(200), 200);
        assert_eq!(exact["results"][0]["capped"], false);
    }

    #[test]
    fn invalid_patterns_and_oversize_regex_return_clear_errors() {
        let error = validate_regex("[", "").unwrap_err();
        assert!(error.message.contains("无效的正则表达式"));
        assert!(error.message.contains("Unterminated character class"));
        let too_long = validate_regex(&"a".repeat(MAX_REGEX_LENGTH + 1), "").unwrap_err();
        assert!(too_long.message.contains("正则表达式过长"));
        assert!(validate_regex("a", "u").is_ok());
    }

    #[test]
    fn memory_limit_configuration_parses_and_disables_with_zero() {
        assert_eq!(parse_memory_limit_mb(None), Some(DEFAULT_REGEX_MEMORY_MB));
        assert_eq!(parse_memory_limit_mb(Some("")), Some(DEFAULT_REGEX_MEMORY_MB));
        assert_eq!(parse_memory_limit_mb(Some("  256 ")), Some(256));
        assert_eq!(parse_memory_limit_mb(Some("0")), None);
        assert_eq!(parse_memory_limit_mb(Some("bad")), Some(DEFAULT_REGEX_MEMORY_MB));
    }

    #[test]
    fn process_memory_reading_returns_positive_bytes_when_supported() {
        let pid = std::process::id();
        if cfg!(any(windows, target_os = "linux")) {
            let used = process_memory_bytes(pid).expect("读取自身进程内存应成功");
            assert!(used > 1024 * 1024, "unexpected memory usage: {used}");
        } else {
            assert_eq!(process_memory_bytes(pid), None);
        }
    }
}
