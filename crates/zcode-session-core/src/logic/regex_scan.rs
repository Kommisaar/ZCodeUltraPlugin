//! 正则扫描核心：ECMAScript 语法（regress）校验、编译与单元扫描（不含进程/IO）。

use serde_json::{json, Value};
use zcode_mcp_core::ToolError;

use crate::infra::text::utf16_len;

pub const MAX_REGEX_LENGTH: usize = 500;
pub const MAX_REGEX_MATCHES_PER_UNIT: usize = 200;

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
    let mut parsed_flags = regress::Flags::new(flags.chars().map(u32::from));
    if flags.contains('v') {
        // regress 0.12 的 Flags::new 对 v 只设置 unicode_sets，但 JavaScript 的 v
        // 隐含 u 的 Unicode 语义（Unicode 大小写折叠与严格语法检查）。
        parsed_flags.unicode = true;
    }
    if unicode_mode(flags) {
        regress::Regex::with_flags(source, parsed_flags)
    } else {
        let pattern: Vec<u32> = source.encode_utf16().map(u32::from).collect();
        regress::Regex::from_unicode(pattern.into_iter(), parsed_flags)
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

/// 零宽匹配后推进到下一个搜索起点：与 JavaScript 全局匹配一致，
/// u/v 模式跳过完整代理对，非 u/v 模式按单个 UTF-16 code unit 推进。
fn advance_after_zero_length(text_units: &[u16], position: usize, unicode: bool) -> usize {
    if unicode && position + 1 < text_units.len() {
        let high = text_units[position];
        let low = text_units[position + 1];
        if (0xD800..=0xDBFF).contains(&high) && (0xDC00..=0xDFFF).contains(&low) {
            return position + 2;
        }
    }
    position + 1
}

pub(crate) fn scan_units(source: &str, flags: &str, units: &[Value], max_matches: usize) -> Result<Value, ToolError> {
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
                let probe_start = if start == end {
                    if start >= text_units.len() {
                        None
                    } else {
                        Some(advance_after_zero_length(&text_units, start, unicode))
                    }
                } else {
                    Some(end)
                };
                if let Some(probe_start) = probe_start {
                    if probe_start <= text_units.len() {
                        capped = find_range(&regex, &text_units, probe_start, unicode).is_some();
                    }
                }
                break;
            }
            if start == end {
                if start >= text_units.len() {
                    break;
                }
                next_start = advance_after_zero_length(&text_units, start, unicode);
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

        // 零宽匹配在精确达到上限且已位于文本末尾时，不应误报 capped
        let trailing_zero = scan("x?", "", &"x".repeat(199), 200);
        let trailing = &trailing_zero["results"][0];
        assert_eq!(trailing["matches"].as_array().unwrap().len(), 200);
        assert_eq!(trailing["capped"], false);
    }

    #[test]
    fn unicode_zero_length_matches_do_not_split_surrogate_pairs() {
        let unicode = scan("x?", "u", "😀", 200);
        let matches = unicode["results"][0]["matches"].as_array().unwrap();
        let positions: Vec<u64> = matches
            .iter()
            .map(|item| item["index"].as_u64().unwrap())
            .collect();
        assert_eq!(positions, vec![0, 2]);

        let non_unicode = scan("x?", "", "😀", 200);
        let matches = non_unicode["results"][0]["matches"].as_array().unwrap();
        let positions: Vec<u64> = matches
            .iter()
            .map(|item| item["index"].as_u64().unwrap())
            .collect();
        assert_eq!(positions, vec![0, 1, 2]);

        let many = "😀".repeat(250);
        let unicode_many = scan("x?", "u", &many, 200);
        let result = &unicode_many["results"][0];
        let matches = result["matches"].as_array().unwrap();
        assert_eq!(matches.len(), 200);
        assert!(matches
            .iter()
            .all(|item| item["index"].as_u64().unwrap() % 2 == 0));
        assert_eq!(result["capped"], true);
    }

    #[test]
    fn v_flag_enables_unicode_semantics() {
        let invalid = validate_regex("{", "v").unwrap_err();
        assert!(invalid.message.contains("无效的正则表达式"));
        assert!(validate_regex("a{2}", "v").is_ok());
        assert!(validate_regex("[[a-z]&&[^aeiou]]", "v").is_ok());

        let unicode_icase = scan("k", "iv", "K k", 200);
        let matches = unicode_icase["results"][0]["matches"].as_array().unwrap();
        assert_eq!(matches.len(), 2);
        assert_eq!(matches[0]["index"], 0);
        assert_eq!(matches[1]["index"], 2);

        let class_set = scan("[[a-z]&&[^aeiou]]", "v", "abcde", 200);
        let indices: Vec<u64> = class_set["results"][0]["matches"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["index"].as_u64().unwrap())
            .collect();
        assert_eq!(indices, vec![1, 2, 3]);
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
}
