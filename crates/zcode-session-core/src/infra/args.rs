//! MCP 工具参数解析与中文校验错误（对齐原 Node 实现的行为与文案）。

use serde_json::{Map, Value};
use std::collections::HashSet;
use zcode_mcp_core::ToolError;

use crate::infra::text::{js_trim, take_utf16, utf16_len};

pub fn describe_value(value: Option<&Value>) -> String {
    match value {
        None => "收到 undefined".to_string(),
        Some(Value::Null) => "收到 null".to_string(),
        Some(Value::String(text)) => {
            let trimmed = js_trim(text);
            let preview: String = if utf16_len(trimmed) > 60 {
                let mut cut = take_utf16(trimmed, 60);
                cut.push('…');
                cut
            } else {
                trimmed.to_string()
            };
            format!(
                "收到字符串 {}",
                serde_json::to_string(&preview).unwrap_or_else(|_| "\"\"".to_string())
            )
        }
        Some(Value::Number(number)) => format!("收到 {number}"),
        Some(Value::Bool(flag)) => format!("收到 {flag}"),
        Some(Value::Array(_)) => "收到数组".to_string(),
        Some(Value::Object(_)) => "收到 object".to_string(),
    }
}

pub fn parse_object_args(
    raw: Option<&Value>,
    allowed: &[&str],
) -> Result<Map<String, Value>, ToolError> {
    match raw {
        None | Some(Value::Null) => Ok(Map::new()),
        Some(Value::Object(map)) => {
            let mut unknown: Vec<&str> = map
                .keys()
                .map(String::as_str)
                .filter(|key| !allowed.contains(key))
                .collect();
            unknown.sort_unstable();
            if !unknown.is_empty() {
                return Err(ToolError::new(format!(
                    "不支持的参数：{}。可用参数：{}。",
                    unknown.join("、"),
                    allowed.join("、")
                )));
            }
            Ok(map.clone())
        }
        Some(_) => Err(ToolError::new("工具参数（arguments）必须是一个 JSON 对象。")),
    }
}

pub fn string_arg(
    args: &Map<String, Value>,
    name: &str,
    required: bool,
    max_length: usize,
) -> Result<Option<String>, ToolError> {
    match args.get(name) {
        None | Some(Value::Null) => {
            if required {
                Err(ToolError::new(format!("缺少必填参数 {name}")))
            } else {
                Ok(None)
            }
        }
        Some(Value::String(value)) => {
            let trimmed = js_trim(value);
            if trimmed.is_empty() {
                if required {
                    Err(ToolError::new(format!("参数 {name} 不能为空")))
                } else {
                    Ok(None)
                }
            } else if utf16_len(trimmed) > max_length {
                Err(ToolError::new(format!(
                    "参数 {name} 过长（{} 个字符，最多 {max_length} 个）",
                    utf16_len(trimmed)
                )))
            } else {
                Ok(Some(trimmed.to_string()))
            }
        }
        Some(other) => Err(ToolError::new(format!(
            "参数 {name} 必须是字符串（{}）",
            describe_value(Some(other))
        ))),
    }
}

pub fn int_arg(
    args: &Map<String, Value>,
    name: &str,
    def: i64,
    min: i64,
    max: i64,
) -> Result<i64, ToolError> {
    let Some(value) = args.get(name) else {
        return Ok(def);
    };
    if value.is_null() {
        return Ok(def);
    }
    let number: f64 = match value {
        Value::Number(n) => match n.as_f64() {
            Some(v) if v.is_finite() => v,
            _ => {
                return Err(ToolError::new(format!(
                    "参数 {name} 必须是整数（{}）",
                    describe_value(Some(value))
                )));
            }
        },
        Value::String(s) => {
            let trimmed = js_trim(s);
            if trimmed.is_empty() {
                return Err(ToolError::new(format!(
                    "参数 {name} 必须是整数（{}）",
                    describe_value(Some(value))
                )));
            }
            match trimmed.parse::<f64>() {
                Ok(v) if v.is_finite() => v,
                _ => {
                    return Err(ToolError::new(format!(
                        "参数 {name} 必须是整数（{}）",
                        describe_value(Some(value))
                    )));
                }
            }
        }
        _ => {
            return Err(ToolError::new(format!(
                "参数 {name} 必须是整数（{}）",
                describe_value(Some(value))
            )));
        }
    };
    if !number.is_finite() || number.fract() != 0.0 || number.abs() > 9_007_199_254_740_991.0 {
        return Err(ToolError::new(format!(
            "参数 {name} 必须是整数（{}）",
            describe_value(Some(value))
        )));
    }
    if number < min as f64 || number > max as f64 {
        return Err(ToolError::new(format!(
            "参数 {name} 必须在 {min}–{max} 之间（收到 {}）",
            if number.fract() == 0.0 {
                format!("{}", number as i64)
            } else {
                format!("{number}")
            }
        )));
    }
    Ok(number as i64)
}

pub fn bool_arg(args: &Map<String, Value>, name: &str, def: bool) -> Result<bool, ToolError> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(def),
        Some(Value::Bool(flag)) => Ok(*flag),
        Some(other) => Err(ToolError::new(format!(
            "参数 {name} 必须是布尔值（{}）",
            describe_value(Some(other))
        ))),
    }
}

pub fn string_array_arg(
    args: &Map<String, Value>,
    name: &str,
    max_items: usize,
    max_length: usize,
) -> Result<Vec<String>, ToolError> {
    let Some(value) = args.get(name) else {
        return Ok(Vec::new());
    };
    if value.is_null() {
        return Ok(Vec::new());
    }
    let Value::Array(items) = value else {
        return Err(ToolError::new(format!(
            "参数 {name} 必须是字符串数组（{}）",
            describe_value(Some(value))
        )));
    };
    if items.len() > max_items {
        return Err(ToolError::new(format!(
            "参数 {name} 最多 {max_items} 项（收到 {} 项）",
            items.len()
        )));
    }
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for item in items {
        let Value::String(text) = item else {
            return Err(ToolError::new(format!(
                "参数 {name} 的每一项都必须是非空字符串（{}）",
                describe_value(Some(item))
            )));
        };
        let trimmed = js_trim(text);
        if trimmed.is_empty() {
            return Err(ToolError::new(format!(
                "参数 {name} 的每一项都必须是非空字符串（{}）",
                describe_value(Some(item))
            )));
        }
        if utf16_len(trimmed) > max_length {
            return Err(ToolError::new(format!(
                "参数 {name} 中的单项过长（{} 个字符，最多 {max_length} 个）",
                utf16_len(trimmed)
            )));
        }
        if seen.insert(trimmed.to_string()) {
            result.push(trimmed.to_string());
        }
    }
    Ok(result)
}

/// 将数值时间戳统一为毫秒：大于 1e11 视为毫秒，否则视为秒。
/// 阈值与召回模块共用，避免 2000-01-01（946684800000 ms）等较早毫秒时间戳被误当作秒。
pub fn instant_ms_number(value: f64) -> Option<i64> {
    if !value.is_finite() || value <= 0.0 {
        return None;
    }
    let ms = if value > 1e11 { value } else { value * 1000.0 };
    if ms > 0.0 && ms < 253402300799000.0 {
        Some(ms.round() as i64)
    } else {
        None
    }
}

pub fn instant_ms_value(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => number.as_f64().and_then(instant_ms_number),
        Value::String(text) => {
            let trimmed = js_trim(text);
            if trimmed.is_empty() {
                return None;
            }
            if is_numeric_string(trimmed) {
                return trimmed
                    .parse::<f64>()
                    .ok()
                    .and_then(instant_ms_number);
            }
            parse_date_ms(trimmed)
        }
        _ => None,
    }
}

pub fn parse_time_bound(value: Option<&Value>, name: &str) -> Result<Option<i64>, ToolError> {
    let Some(value) = value else {
        return Ok(None);
    };
    if value.is_null() || matches!(value, Value::String(s) if s.is_empty()) {
        return Ok(None);
    }
    if let Some(number) = value.as_f64() {
        if let Some(ms) = instant_ms_number(number) {
            return Ok(Some(ms));
        }
    }
    if let Value::String(text) = value {
        let trimmed = js_trim(text);
        if trimmed.is_empty() {
            return Ok(None);
        }
        if is_numeric_string(trimmed) {
            if let Ok(number) = trimmed.parse::<f64>() {
                if let Some(ms) = instant_ms_number(number) {
                    return Ok(Some(ms));
                }
                return Err(ToolError::new(format!(
                    "参数 {name} 需要 ISO 8601 时间字符串或毫秒时间戳，收到：{}",
                    serde_json::to_string(value).unwrap_or_else(|_| "null".to_string())
                )));
            }
        }
        if let Some(ms) = parse_date_ms(trimmed) {
            return Ok(Some(ms));
        }
    }
    Err(ToolError::new(format!(
        "参数 {name} 需要 ISO 8601 时间字符串或毫秒时间戳，收到：{}",
        serde_json::to_string(value).unwrap_or_else(|_| "null".to_string())
    )))
}

fn is_numeric_string(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    let mut seen_dot = false;
    let mut seen_digit = false;
    for &byte in bytes {
        if byte.is_ascii_digit() {
            seen_digit = true;
        } else if byte == b'.' && !seen_dot {
            seen_dot = true;
        } else {
            return false;
        }
    }
    seen_digit
}

pub fn parse_date_ms(text: &str) -> Option<i64> {
    use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
    let mut normalized = js_trim(text).to_string();
    if normalized.is_empty() {
        return None;
    }
    // 末尾时区检测只涉及 ASCII 字节；检查长度后再切片，避免切到非字符边界
    let bytes = normalized.as_bytes();
    let ends_with_offset = bytes.len() >= 6
        && matches!(bytes[bytes.len() - 6], b'+' | b'-')
        && bytes[bytes.len() - 5].is_ascii_digit()
        && bytes[bytes.len() - 4].is_ascii_digit()
        && bytes[bytes.len() - 3] == b':'
        && bytes[bytes.len() - 2].is_ascii_digit()
        && bytes[bytes.len() - 1].is_ascii_digit();
    let ends_with_compact_offset = bytes.len() >= 5
        && matches!(bytes[bytes.len() - 5], b'+' | b'-')
        && bytes[bytes.len() - 4].is_ascii_digit()
        && bytes[bytes.len() - 3].is_ascii_digit()
        && bytes[bytes.len() - 2].is_ascii_digit()
        && bytes[bytes.len() - 1].is_ascii_digit();
    let has_zone = normalized.ends_with('Z')
        || normalized.ends_with('z')
        || ends_with_offset
        || ends_with_compact_offset;
    if let Some(pos) = normalized.find(' ') {
        normalized.replace_range(pos..=pos, "T");
    }
    if !has_zone && normalized.len() >= 16 && normalized.as_bytes().get(10) == Some(&b'T') {
        normalized.push('Z');
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(&normalized) {
        return Some(dt.timestamp_millis());
    }
    for format in [
        "%Y-%m-%dT%H:%M:%S%.f%:z",
        "%Y-%m-%dT%H:%M:%S%:z",
        "%Y-%m-%dT%H:%M%:z",
    ] {
        if let Ok(dt) = DateTime::parse_from_str(&normalized, format) {
            return Some(dt.timestamp_millis());
        }
    }
    let naive_formats = [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%dT%H:%M",
    ];
    for format in naive_formats {
        if let Ok(dt) = NaiveDateTime::parse_from_str(&normalized, format) {
            return Some(dt.and_utc().timestamp_millis());
        }
    }
    if let Ok(date) = NaiveDate::parse_from_str(&normalized, "%Y-%m-%d") {
        return date
            .and_hms_opt(0, 0, 0)
            .map(|dt| DateTime::<Utc>::from_naive_utc_and_offset(dt, Utc).timestamp_millis());
    }
    None
}

pub fn split_tokens(query: &str) -> Result<Vec<String>, ToolError> {
    let mut seen = HashSet::new();
    let mut tokens = Vec::new();
    for raw in query.split_whitespace() {
        if raw.is_empty() {
            continue;
        }
        let key = raw.to_lowercase();
        if !seen.insert(key) {
            continue;
        }
        tokens.push(raw.to_string());
    }
    if tokens.len() > 12 {
        return Err(ToolError::new("关键词过多：最多支持 12 个以空格分隔的关键词"));
    }
    Ok(tokens)
}

pub fn normalize_regex_flags(value: Option<&Value>) -> Result<String, ToolError> {
    let Some(value) = value else {
        return Ok(String::new());
    };
    if value.is_null() {
        return Ok(String::new());
    }
    let Value::String(text) = value else {
        return Err(ToolError::new(format!(
            "参数 flags 必须是字符串（{}）",
            describe_value(Some(value))
        )));
    };
    let trimmed = js_trim(text);
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    let mut seen = HashSet::new();
    for ch in trimmed.chars() {
        if !matches!(ch, 'i' | 'm' | 's' | 'u' | 'v') {
            return Err(ToolError::new(format!(
                "参数 flags 含不支持的标志 “{ch}”；仅支持 i、m、s、u、v（g 由工具内部处理，无需传入）。"
            )));
        }
        if !seen.insert(ch) {
            return Err(ToolError::new(format!("参数 flags 中标志 “{ch}” 重复。")));
        }
    }
    if seen.contains(&'u') && seen.contains(&'v') {
        return Err(ToolError::new("参数 flags 不能同时包含 u 与 v。"));
    }
    // 保持用户传入的标志顺序；regress Flags 解析不依赖顺序
    Ok(trimmed.to_string())
}

pub fn search_scope_arg(value: Option<&Value>) -> Result<String, ToolError> {
    match value {
        None | Some(Value::Null) => Ok("text".to_string()),
        Some(Value::String(text)) => {
            let trimmed = js_trim(text);
            if trimmed.is_empty() {
                return Ok("text".to_string());
            }
            if !matches!(trimmed, "text" | "tools" | "all") {
                return Err(ToolError::new(format!(
                    "参数 scope 无效（收到 {}）；可选值：text（可见正文，默认）、tools（工具调用内容）、all（两者）。",
                    serde_json::to_string(trimmed).unwrap_or_else(|_| "\"\"".to_string())
                )));
            }
            Ok(trimmed.to_string())
        }
        Some(other) => Err(ToolError::new(format!(
            "参数 scope 必须是字符串（{}）",
            describe_value(Some(other))
        ))),
    }
}

pub fn parse_args(raw: Value, allowed: &[&str]) -> Result<Map<String, Value>, ToolError> {
    parse_object_args(Some(&raw), allowed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn time_bounds_accept_iso_and_timestamps() {
        assert_eq!(parse_time_bound(Some(&json!("1760000500")), "updated_after").unwrap(), Some(1760000500000));
        assert_eq!(parse_time_bound(Some(&json!("1760000500000")), "updated_after").unwrap(), Some(1760000500000));
        assert_eq!(parse_time_bound(Some(&json!(1760000500)), "updated_after").unwrap(), Some(1760000500000));
        // 2000-01-01T00:00:00Z 的毫秒时间戳小于 1e12，不能被误判为秒
        assert_eq!(parse_time_bound(Some(&json!("946684800000")), "updated_after").unwrap(), Some(946684800000));
        assert_eq!(parse_time_bound(Some(&json!(946684800000i64)), "updated_after").unwrap(), Some(946684800000));
        assert_eq!(parse_time_bound(Some(&json!("946684800")), "updated_after").unwrap(), Some(946684800000));
        assert_eq!(instant_ms_value(&json!("2026-12-01T00:00:00Z")).unwrap(), parse_date_ms("2026-12-01T00:00:00Z").unwrap());
        let iso = parse_date_ms("2026-12-01T00:00:00Z").unwrap();
        assert_eq!(parse_time_bound(Some(&json!("2026-12-01T00:00:00Z")), "updated_after").unwrap(), Some(iso));
        assert_eq!(parse_time_bound(Some(&json!("")), "updated_after").unwrap(), None);
        assert_eq!(parse_time_bound(Some(&Value::Null), "updated_after").unwrap(), None);
        let error = parse_time_bound(Some(&json!("bad-time")), "updated_after").unwrap_err();
        assert!(error.message.contains("参数 updated_after 需要 ISO 8601"));
    }

    #[test]
    fn integer_and_boolean_arguments_are_strict() {
        let args = json!({"limit": "5", "flag": true});
        let map = args.as_object().unwrap();
        assert_eq!(int_arg(map, "limit", 10, 1, 50).unwrap(), 5);
        assert_eq!(bool_arg(map, "flag", false).unwrap(), true);
        assert!(int_arg(map, "limit", 10, 1, 4).unwrap_err().message.contains("参数 limit 必须在 1–4 之间"));
        assert!(int_arg(&json!({"x": 2.5}).as_object().unwrap().clone(), "x", 1, 0, 10)
            .unwrap_err()
            .message
            .contains("必须是整数"));
        assert!(bool_arg(&json!({"x": "yes"}).as_object().unwrap().clone(), "x", false)
            .unwrap_err()
            .message
            .contains("必须是布尔值"));
    }

    #[test]
    fn tokens_and_flags_validate_limits() {
        assert_eq!(split_tokens("Alpha alpha BETA").unwrap(), vec!["Alpha", "BETA"]);
        let too_many = (0..13).map(|i| format!("t{i}")).collect::<Vec<_>>().join(" ");
        assert!(split_tokens(&too_many).unwrap_err().message.contains("最多支持 12 个"));
        assert_eq!(normalize_regex_flags(Some(&json!("im"))).unwrap(), "im");
        assert!(normalize_regex_flags(Some(&json!("ii"))).unwrap_err().message.contains("重复"));
        assert!(normalize_regex_flags(Some(&json!("uv"))).unwrap_err().message.contains("不能同时包含 u 与 v"));
        assert!(normalize_regex_flags(Some(&json!("w"))).unwrap_err().message.contains("不支持的标志"));
        assert_eq!(search_scope_arg(Some(&json!(" tools "))).unwrap(), "tools");
        assert!(search_scope_arg(Some(&json!("bad"))).unwrap_err().message.contains("参数 scope 无效"));
    }
}
