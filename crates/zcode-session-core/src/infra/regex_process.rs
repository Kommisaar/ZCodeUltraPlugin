//! 正则扫描的进程隔离：子进程看门狗、超时/内存上限监控与父进程侧调度。
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};
use zcode_mcp_core::ToolError;

use crate::logic::regex_scan::{UnitScanResult, MAX_REGEX_MATCHES_PER_UNIT};

const DEFAULT_REGEX_TIMEOUT_MS: u64 = 10000;
const DEFAULT_REGEX_MEMORY_MB: u64 = 512;
const WORKER_FLAG: &str = "--regex-worker";
const MEMORY_CHECK_INTERVAL: Duration = Duration::from_millis(25);
const WORKER_WATCHDOG_GRACE_MS: u64 = 2000;

#[cfg(windows)]
mod worker_job {
    use std::ffi::c_void;
    use std::mem::{size_of, zeroed};
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;
    use std::ptr::{null, null_mut};

    type Handle = *mut c_void;
    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;
    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS: u32 = 9;

    #[repr(C)]
    struct JobObjectBasicLimitInformation {
        per_process_user_time_limit: i64,
        per_job_user_time_limit: i64,
        limit_flags: u32,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    struct IoCounters {
        read_operation_count: u64,
        write_operation_count: u64,
        other_operation_count: u64,
        read_transfer_count: u64,
        write_transfer_count: u64,
        other_transfer_count: u64,
    }

    #[repr(C)]
    struct JobObjectExtendedLimitInformation {
        basic_limit_information: JobObjectBasicLimitInformation,
        io_info: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateJobObjectW(attributes: *mut c_void, name: *const u16) -> Handle;
        fn SetInformationJobObject(
            job: Handle,
            info_class: u32,
            info: *mut c_void,
            info_length: u32,
        ) -> i32;
        fn AssignProcessToJobObject(job: Handle, process: Handle) -> i32;
        fn CloseHandle(handle: Handle) -> i32;
    }

    /// 父进程持有的 Job Object：父进程（即使被强杀）退出时句柄关闭，
    /// 由 Windows 终止其中的正则工作进程，避免留下灾难性回溯的孤儿进程。
    pub struct WorkerJob {
        handle: Handle,
    }

    impl WorkerJob {
        pub fn new() -> Option<Self> {
            unsafe {
                let handle = CreateJobObjectW(null_mut(), null());
                if handle.is_null() {
                    return None;
                }
                let mut info: JobObjectExtendedLimitInformation = zeroed();
                info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let ok = SetInformationJobObject(
                    handle,
                    JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS,
                    &mut info as *mut _ as *mut c_void,
                    size_of::<JobObjectExtendedLimitInformation>() as u32,
                );
                if ok == 0 {
                    CloseHandle(handle);
                    return None;
                }
                Some(Self { handle })
            }
        }

        pub fn assign(&self, child: &Child) -> bool {
            unsafe { AssignProcessToJobObject(self.handle, child.as_raw_handle() as Handle) != 0 }
        }
    }

    impl Drop for WorkerJob {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.handle);
            }
        }
    }
}

#[cfg(windows)]
use worker_job::WorkerJob;

#[cfg(not(windows))]
#[allow(dead_code)]
struct WorkerJob;

#[cfg(not(windows))]
#[allow(dead_code)]
impl WorkerJob {
    fn new() -> Option<Self> {
        None
    }

    fn assign(&self, _child: &Child) -> bool {
        false
    }
}

/// 子进程自身也设置看门狗：正常由父进程超时/内存监控终止；

/// 子进程自身也设置看门狗：正常由父进程超时/内存监控终止；
/// 若父进程被强杀且平台清理机制未生效，工作进程也会在超时宽限后自行退出。
pub(crate) fn start_worker_watchdog() {
    let exit_after = regex_timeout_ms().saturating_add(WORKER_WATCHDOG_GRACE_MS);
    let _ = thread::Builder::new()
        .name("regex-watchdog".to_string())
        .spawn(move || {
            thread::sleep(Duration::from_millis(exit_after));
            eprintln!(
                "[zcode-session-context] 正则工作进程超过 {exit_after} ms 未收到父进程终止信号，自行退出。"
            );
            std::process::exit(124);
        });
}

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
    let job = WorkerJob::new();
    let mut child = Command::new(exe)
        .arg(WORKER_FLAG)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| ToolError::new(format!("无法启动正则检索工作进程：{error}")))?;
    if let Some(job) = &job {
        if !job.assign(&child) {
            eprintln!(
                "[zcode-session-context] 警告：无法将正则工作进程加入 Job Object，父进程异常退出时将依赖工作进程看门狗。"
            );
        }
    }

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
