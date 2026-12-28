//! `--regex-worker` 子命令入口：从 stdin 读取扫描任务 JSON，向 stdout 写出结果 JSON。
//! 由父进程通过 `run_regex_scan` 启动，进程隔离保证超时/内存监控可生效。
use serde_json::{json, Value};
use std::io::{Read, Write};

use crate::infra::regex_process::start_worker_watchdog;
use crate::logic::regex_scan::{scan_units, MAX_REGEX_MATCHES_PER_UNIT};

pub fn run_regex_worker() -> i32 {
    start_worker_watchdog();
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
