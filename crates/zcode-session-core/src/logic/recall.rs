//! 任务续接召回的纯逻辑：用户发言清洗、BM25 索引、变更/撤回词与片段选择。
//! 与 Node 版 recall.mjs 行为对齐；不访问数据库或文件系统。

use regex::Regex;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::LazyLock;

use crate::infra::text::{clipped, js_is_whitespace, js_trim, utf16_len, utf16_slice};

const WRAPPER_TAGS: &[&str] = &[
    "system-reminder",
    "system_reminder",
    "environment_context",
    "environment_details",
    "turn_aborted",
    "permissions instructions",
    "local-command-stdout",
    "local-command-stderr",
    "local-command-caveat",
    "ide_opened_file",
    "ide_selection",
    "tool_result",
    "tool_response",
    "command-name",
    "command-message",
    "command-args",
    "skill",
    "skills_instructions",
    "subagent_notification",
    "teammate-message",
    "task-notification",
    "user_instructions",
    "mode_notice",
];

static WRAPPER_RES: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    WRAPPER_TAGS
        .iter()
        .map(|tag| {
            Regex::new(&format!(
                r"(?is)<{tag}(?:\s[^>]*)?>.*?</{tag}\s*>"
            ))
            .expect("wrapper regex")
        })
        .collect()
});

static COMMAND_ARGS_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)<command-args>([\s\S]*?)</command-args>").expect("command args"));
static NOISE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^(?:# AGENTS\.md instructions for |# (?:project |repo )?instructions for |Base directory for this skill:|This session is being continued from |You are being returned to |<command-|<local-command-|<system-reminder|<skill[ >]|<turn_aborted>|<environment_context>|<subagent_notification|\[tool_result\]|\[Request interrupted by user|<task-notification|<user_instructions>|<permissions instructions|<INSTRUCTIONS>|<system_instruction>|<teammate-message)",
    )
    .expect("noise regex")
});
static TASK_PREFIX_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^[/$]task-handoff(?:\s+|$)").expect("task prefix"));
static USER_TAG_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)</?(?:task|feedback|user_query|user_message|answer|user_input)(?:\s[^>]*)?>")
        .expect("user tags")
});
static CONTROL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[\x00-\x08\x0b-\x1f\x7f\u{202a}-\u{202e}\u{2066}-\u{2069}]").expect("control")
});
static SECRET_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\b(?:sk-[A-Za-z0-9_-]{16,}|gh[pousr]_[A-Za-z0-9_-]{18,}|bearer\s+[A-Za-z0-9_/+=.-]{12,}|(?:api[_-]?key|access[_-]?token|password|secret[_-]?key)\s*[:=]\s*["']?[^\s,;]{5,})"#)
        .expect("secret regex")
});

static RESUME_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:请你|请|麻烦|帮我|那|好[的吧]?|现在)?(?:继续|接着|接上|恢复|接续|续接|接手|延续|从上次继续)")
        .expect("resume")
});
static FILLER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"上一步|上一个|剩余|上次|上回|上一|刚才|之前|前面|昨天|会话|那个|进度|项目|任务|工作|开发|内容|未完成|没做完|中断|上文|往下|吧|一下|帮我|还|没|把|的|我|并|先|按照|按|最新|修改过|修改|改过|确认|要求|需求|处理|完成|剩下|步骤|执行|接着|做下去|做完|做|完|干|写|跑|测试")
        .expect("filler")
});
static VAGUE_FULL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:(?:please)?(?:continue|resume|carryon|keepgoing|pickup)(?:the|my|our|last|previous|prior|this|session|task|project|work|from|where|we|you|leftoff|off|please|coding|development)*|好[的吧]?|可以|收到|嗯+|ok(?:ay)?|yes|goon|goahead|下一步|没问题)$")
        .expect("vague full")
});
static CONFIRM_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:可以|好[的吧]?|没问题|是的|ok(?:ay)?|yes)$").expect("confirm")
});

static REVISION_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)撤回|撤销|撤掉|收回|作废|取消之前|改为|改成|变更为|改主意|替换|不再|最终确定|确定为|维持原|保持不变|缩到|压到|改回|换成|取消|改用|不算了|不要再|按新口径|\b(?:instead|replace|revert|cancel|change[ds]? to|no longer|switch to)\b")
        .expect("revision")
});

pub fn is_revision_text(text: &str) -> bool {
    REVISION_RE.is_match(text)
}

pub fn clean_user_text(value: &str) -> String {
    let mut text = js_trim(value).to_string();
    if text.starts_with("<command-message>") || text.starts_with("<command-name>") {
        let head = text.split("<command-args>").next().unwrap_or("");
        let args = COMMAND_ARGS_RE
            .captures(&text)
            .and_then(|captures| captures.get(1))
            .map(|m| js_trim(m.as_str()).to_string());
        if !head.contains("task-handoff") {
            return String::new();
        }
        match args {
            Some(args) => text = args,
            None => return String::new(),
        }
    }
    for re in WRAPPER_RES.iter() {
        text = re.replace_all(&text, "").into_owned();
    }
    text = js_trim(&text).to_string();
    if NOISE_RE.is_match(&text) {
        return String::new();
    }
    text = TASK_PREFIX_RE.replace(&text, "").into_owned();
    text = USER_TAG_RE.replace_all(&text, "").into_owned();
    text = CONTROL_RE.replace_all(&text, "").into_owned();
    text = SECRET_RE.replace_all(&text, "[已遮盖]").into_owned();
    js_trim(&text).to_string()
}

fn compact_vague_text(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .filter(|ch| {
            !(ch.is_whitespace()
                || matches!(
                    ch,
                    '。' | '.' | '!' | '！' | '?' | '？' | ',' | '，' | '、' | ':' | '：' | '~' | '～'
                ))
        })
        .collect()
}

pub fn is_vague_text(text: &str) -> bool {
    if utf16_len(text) > 120 {
        return false;
    }
    let compact = compact_vague_text(text);
    if let Some(found) = RESUME_RE.find(&compact) {
        let rest = &compact[found.end()..];
        return FILLER_RE.replace_all(rest, "").is_empty();
    }
    compact.is_empty() || VAGUE_FULL_RE.is_match(&compact)
}

pub fn is_confirmation_text(text: &str) -> bool {
    let trimmed = text
        .trim_matches(|ch| matches!(ch, ' ' | '。' | '.' | '！' | '!'));
    CONFIRM_RE.is_match(trimmed)
}

/// 索引词项：英文/数字按整词，连续中文切成所有相邻 2 字与 3 字片段。
pub fn tokenize(text: &str) -> Vec<String> {
    let lower = text.to_lowercase();
    let chars: Vec<char> = lower.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        if ch.is_ascii_alphabetic() {
            let start = i;
            i += 1;
            while i < chars.len()
                && (chars[i].is_ascii_alphanumeric()
                    || matches!(chars[i], '_' | '.' | '-'))
            {
                i += 1;
            }
            tokens.push(chars[start..i].iter().collect());
        } else if ch.is_ascii_digit() {
            let start = i;
            i += 1;
            while i < chars.len() && chars[i].is_ascii_digit() {
                i += 1;
            }
            if i + 1 < chars.len() && chars[i] == '.' && chars[i + 1].is_ascii_digit() {
                i += 1;
                while i < chars.len() && chars[i].is_ascii_digit() {
                    i += 1;
                }
            }
            if i < chars.len() && chars[i] == '%' {
                i += 1;
            }
            tokens.push(chars[start..i].iter().collect());
        } else if ('\u{4e00}'..='\u{9fff}').contains(&ch) {
            let start = i;
            i += 1;
            while i < chars.len() && ('\u{4e00}'..='\u{9fff}').contains(&chars[i]) {
                i += 1;
            }
            let run = &chars[start..i];
            for n in [2usize, 3usize] {
                if run.len() >= n {
                    for window in run.windows(n) {
                        tokens.push(window.iter().collect());
                    }
                }
            }
        } else {
            i += 1;
        }
    }
    tokens
}

fn term_counts(text: &str) -> HashMap<String, u32> {
    let mut counts = HashMap::new();
    for term in tokenize(text) {
        *counts.entry(term).or_insert(0) += 1;
    }
    counts
}

#[derive(Clone, Debug)]
pub struct Passage {
    pub turn: usize,
    pub start: usize,
    pub length: usize,
    pub content: String,
}

pub struct Bm25Index<'a> {
    pub docs: Vec<Passage>,
    _marker: std::marker::PhantomData<&'a str>,
    freq: Vec<HashMap<String, u32>>,
    lengths: Vec<usize>,
    avg: f64,
    idf: HashMap<String, f64>,
}

impl<'a> Bm25Index<'a> {
    pub fn new(texts: Vec<&'a str>) -> Self {
        let mut docs = Vec::new();
        for (turn_idx, text) in texts.iter().enumerate() {
            // 与 JavaScript 一致：句子边界、240 单位分段与后续窗口全部按 UTF-16 code unit 计。
            let mut units: Vec<(usize, char)> = Vec::new();
            let mut total_units = 0usize;
            for ch in text.chars() {
                units.push((total_units, ch));
                total_units += ch.len_utf16();
            }
            let mut i = 0usize;
            while i < units.len() {
                if matches!(units[i].1, '\n' | '。' | '！' | '？') {
                    i += 1;
                    continue;
                }
                let line_start_unit = units[i].0;
                while i < units.len() && !matches!(units[i].1, '\n' | '。' | '！' | '？') {
                    i += 1;
                }
                if i < units.len() && matches!(units[i].1, '。' | '！' | '？') {
                    i += 1;
                }
                let line_end_unit = if i < units.len() { units[i].0 } else { total_units };
                let mut offset = line_start_unit;
                while offset < line_end_unit {
                    let end = line_end_unit.min(offset + 240);
                    let content = utf16_slice(text, offset, end);
                    if !content.trim_matches(js_is_whitespace).is_empty() {
                        docs.push(Passage {
                            turn: turn_idx + 1,
                            start: offset,
                            length: end - offset,
                            content,
                        });
                    }
                    offset += 240;
                }
            }
        }
        let freq: Vec<HashMap<String, u32>> =
            docs.iter().map(|doc| term_counts(&doc.content)).collect();
        let lengths: Vec<usize> = freq
            .iter()
            .map(|map| map.values().map(|v| *v as usize).sum())
            .collect();
        let doc_count = docs.len();
        let avg = lengths.iter().sum::<usize>() as f64 / (doc_count.max(1) as f64);
        let mut df: HashMap<String, usize> = HashMap::new();
        for map in &freq {
            for term in map.keys() {
                *df.entry(term.clone()).or_insert(0) += 1;
            }
        }
        let idf: HashMap<String, f64> = df
            .into_iter()
            .map(|(term, count)| {
                (
                    term,
                    (((doc_count as f64) + 1.0) / ((count as f64) + 0.5)).ln(),
                )
            })
            .collect();
        Bm25Index {
            docs,
            _marker: std::marker::PhantomData,
            freq,
            lengths,
            avg,
            idf,
        }
    }

    pub fn rank(&self, query: &str) -> Vec<Passage> {
        // 保持词项首次出现的顺序，使浮点累加顺序与 Node 的 Set 迭代顺序一致。
        let mut wanted: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for term in tokenize(query) {
            if seen.insert(term.clone()) {
                wanted.push(term);
            }
        }
        if wanted.is_empty() {
            return Vec::new();
        }
        let mut hits: Vec<(f64, usize, Passage)> = Vec::new();
        for (index, doc) in self.docs.iter().enumerate() {
            let freq = &self.freq[index];
            let common: Vec<&String> = wanted.iter().filter(|term| freq.contains_key(*term)).collect();
            if common.is_empty() {
                continue;
            }
            let normalizer =
                1.2 * (0.4 + 0.6 * (self.lengths[index] as f64) / self.avg.max(1.0));
            let mut score = 0.0f64;
            for term in common {
                let term_freq = *freq.get(term).unwrap_or(&0) as f64;
                let idf = *self.idf.get(term).unwrap_or(&0.0);
                score += idf * term_freq * 2.2 / (term_freq + normalizer);
            }
            hits.push((score, index, doc.clone()));
        }
        hits.sort_by(|a, b| {
            b.0.partial_cmp(&a.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.1.cmp(&b.1))
        });
        hits.into_iter().map(|(_, _, doc)| doc).collect()
    }
}

#[derive(Clone, Debug)]
pub struct RecallTurn {
    pub text: String,
    pub time_ms: i64,
    pub number: usize,
    pub message_id: String,
}

#[derive(Clone, Debug)]
pub struct RecallSession {
    pub session_id: String,
    pub title: String,
    pub directory: String,
    pub when_ms: i64,
    pub approximate: bool,
    pub turns: Vec<RecallTurn>,
}

#[derive(Clone, Debug)]
pub struct RecallQuote {
    pub session_id: String,
    pub message_id: String,
    pub turn: usize,
    pub time_ms: i64,
    pub reason: Vec<String>,
    pub partial: bool,
    pub text: String,
}

#[derive(Clone, Debug, Default)]
pub struct RecallOutcome {
    pub query: String,
    pub inferred: bool,
    pub quotes: Vec<RecallQuote>,
    pub warnings: Vec<String>,
}

pub fn choose_by_task(sessions: &[RecallSession], task_text: &str) -> (Option<usize>, Vec<String>) {
    let mut warnings = Vec::new();
    if sessions.is_empty() {
        return (None, warnings);
    }
    if sessions.len() == 1 {
        return (Some(0), warnings);
    }
    if task_text.is_empty() {
        warnings.push(
            "存在多条会话，默认取最近一条。任务不符时可先用 list_candidates=true 查看候选，再用 session_ids 指定。".to_string(),
        );
        return (Some(0), warnings);
    }
    let mut turns: Vec<(&RecallTurn, usize)> = Vec::new();
    for (session_index, session) in sessions.iter().enumerate() {
        for turn in &session.turns {
            turns.push((turn, session_index));
        }
    }
    let texts: Vec<&str> = turns.iter().map(|(turn, _)| turn.text.as_str()).collect();
    let index = Bm25Index::new(texts);
    let hits = index.rank(task_text);
    if hits.is_empty() {
        warnings.push("任务词未命中任何会话，请核对最近会话是否相关。".to_string());
        return (Some(0), warnings);
    }
    let owner = turns
        .get(hits[0].turn.saturating_sub(1))
        .map(|(_, session_index)| *session_index)
        .unwrap_or(0);
    warnings.push("已按任务相关性选择一条会话，可用 list_candidates=true 核对其他候选。".to_string());
    (Some(owner), warnings)
}

struct Window {
    n: usize,
    left: usize,
    right: usize,
    reasons: HashSet<&'static str>,
}

fn add_window(
    windows: &mut Vec<Window>,
    texts: &[&str],
    passage: &Passage,
    why: &'static str,
    limit: usize,
) {
    let n = passage.turn.saturating_sub(1);
    let Some(text) = texts.get(n) else {
        return;
    };
    let text_len = utf16_len(text);
    let left = passage.start.saturating_sub(80);
    let right = (passage.start + passage.length + 80).min(text_len);
    for window in windows.iter_mut() {
        if window.n == n
            && left <= window.right
            && window.left <= right
            && (right.max(window.right) - left.min(window.left)) <= 620
        {
            window.left = window.left.min(left);
            window.right = window.right.max(right);
            window.reasons.insert(why);
            return;
        }
    }
    if windows.len() < limit {
        let mut reasons = HashSet::new();
        reasons.insert(why);
        windows.push(Window {
            n,
            left,
            right,
            reasons,
        });
    }
}

pub fn recall_from_sessions(sessions: &[RecallSession], query: &str, limit: usize) -> RecallOutcome {
    let mut warnings: Vec<String> = Vec::new();
    let warn_once = |warnings: &mut Vec<String>, message: &str| {
        if !warnings.iter().any(|item| item == message) {
            warnings.push(message.to_string());
        }
    };

    let mut ordered: Vec<&RecallSession> = sessions.iter().collect();
    ordered.sort_by_key(|session| session.when_ms);

    #[derive(Clone, Copy)]
    struct TurnView<'a> {
        session_id: &'a str,
        turn: &'a RecallTurn,
    }
    let mut views: Vec<TurnView> = Vec::new();
    for session in &ordered {
        for turn in &session.turns {
            views.push(TurnView {
                session_id: &session.session_id,
                turn,
            });
        }
    }
    if ordered.len() > 1 {
        if ordered.iter().any(|session| session.approximate) {
            warn_once(
                &mut warnings,
                "部分记录没有时间，按会话时间和原顺序排列。请核实跨会话变更顺序。",
            );
        } else {
            views.sort_by_key(|view| view.turn.time_ms);
        }
    }

    let texts: Vec<&str> = views.iter().map(|view| view.turn.text.as_str()).collect();
    let index = Bm25Index::new(texts.clone());

    let mut final_query = query.to_string();
    let inferred = final_query.is_empty();
    if inferred {
        let mut latest: Option<&RecallSession> = None;
        for session in &ordered {
            if latest.map_or(true, |best| session.when_ms > best.when_ms) {
                latest = Some(session);
            }
        }
        if let Some(latest) = latest {
            let substantive: Vec<&RecallTurn> = latest
                .turns
                .iter()
                .filter(|turn| !is_vague_text(&turn.text))
                .collect();
            let start = substantive.len().saturating_sub(3);
            let parts: Vec<String> = substantive[start..]
                .iter()
                .map(|turn| clipped(&turn.text, 360))
                .collect();
            final_query = parts.join("\n");
        }
    }

    let mut matched: Vec<Passage> = Vec::new();
    if !final_query.is_empty() {
        let lines: Vec<&str> = final_query.lines().collect();
        let start = lines.len().saturating_sub(12);
        for line in &lines[start..] {
            if line.trim_matches(js_is_whitespace).is_empty() {
                continue;
            }
            matched.extend(index.rank(line).into_iter().take(5));
        }
    }
    if matched.is_empty() && !final_query.is_empty() {
        warn_once(&mut warnings, "未命中任务词，列出近期原话和可能的变更。");
    }

    let changes: Vec<&Passage> = index
        .docs
        .iter()
        .filter(|passage| is_revision_text(&passage.content))
        .collect();

    let mut windows: Vec<Window> = Vec::new();
    let mut recent: BTreeMap<usize, usize> = BTreeMap::new();
    for (doc_index, passage) in index.docs.iter().enumerate() {
        recent.insert(passage.turn, doc_index);
    }
    let tail: Vec<&Passage> = recent
        .values()
        .rev()
        .take(3)
        .map(|doc_index| &index.docs[*doc_index])
        .collect();
    if let Some(first) = tail.first() {
        add_window(&mut windows, &texts, first, "recent", limit);
    }
    let change_tail_count = std::cmp::max(1, limit / 2);
    let change_start = changes.len().saturating_sub(change_tail_count);
    for passage in changes[change_start..].iter().rev() {
        add_window(&mut windows, &texts, passage, "revision", limit);
    }
    for passage in matched.iter().take(2) {
        add_window(&mut windows, &texts, passage, "relevant", limit);
    }
    for passage in &tail {
        add_window(&mut windows, &texts, passage, "recent", limit);
    }
    for passage in &matched {
        add_window(&mut windows, &texts, passage, "relevant", limit);
    }
    for passage in changes.iter().rev() {
        add_window(&mut windows, &texts, passage, "revision", limit);
    }

    let truncated = changes.iter().any(|passage| {
        !windows.iter().any(|window| {
            window.n == passage.turn - 1
                && window.left <= passage.start
                && window.right >= passage.start + passage.length
        })
    });
    if truncated {
        warn_once(
            &mut warnings,
            "变更候选有截断，可用更大的 limit 或更精确的 session_ids 重试。",
        );
    }

    windows.sort_by_key(|window| (window.n, window.left, window.right));
    let mut quotes = Vec::new();
    for window in windows {
        let view = views[window.n];
        let text_full = &view.turn.text;
        let text_len = utf16_len(text_full);
        let reasons: Vec<String> = ["relevant", "revision", "recent"]
            .iter()
            .filter(|reason| window.reasons.contains(*reason))
            .map(|reason| (*reason).to_string())
            .collect();
        quotes.push(RecallQuote {
            session_id: view.session_id.to_string(),
            message_id: view.turn.message_id.clone(),
            turn: view.turn.number,
            time_ms: view.turn.time_ms,
            reason: reasons,
            partial: window.left > 0 || window.right < text_len,
            text: utf16_slice(text_full, window.left, window.right),
        });
    }

    RecallOutcome {
        query: final_query,
        inferred,
        quotes,
        warnings,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(text: &str, time_ms: i64, number: usize, message_id: &str) -> RecallTurn {
        RecallTurn {
            text: text.to_string(),
            time_ms,
            number,
            message_id: message_id.to_string(),
        }
    }

    fn session(id: &str, when_ms: i64, turns: Vec<RecallTurn>) -> RecallSession {
        RecallSession {
            session_id: id.to_string(),
            title: String::new(),
            directory: "/tmp/proj".to_string(),
            when_ms,
            approximate: false,
            turns,
        }
    }

    #[test]
    fn clean_user_text_strips_wrappers_and_secrets() {
        assert_eq!(
            clean_user_text("<system-reminder>secret</system-reminder> 真正的需求 "),
            "真正的需求"
        );
        assert_eq!(
            clean_user_text("<command-message>task-handoff</command-message><command-args>恢复任务</command-args>"),
            "恢复任务"
        );
        assert_eq!(clean_user_text("# AGENTS.md instructions for test"), "");
        let masked = clean_user_text("key=sk-abcdefghijklmnop1234 请保留前文");
        assert!(masked.contains("[已遮盖]") && !masked.contains("sk-abcdef"));
    }

    #[test]
    fn vague_and_confirmation_detection() {
        assert!(is_vague_text("继续上次的工作"));
        assert!(is_vague_text("继续"));
        assert!(is_vague_text("好的。"));
        assert!(!is_vague_text("继续修改 src/foo.rs 的编译错误"));
        assert!(is_confirmation_text("好的！"));
        assert!(!is_confirmation_text("好的，顺便改一下"));
    }

    #[test]
    fn tokenize_splits_chinese_bigrams_and_english_terms() {
        let tokens = tokenize("插件重构 SSE tool_call 3.14%");
        for expected in ["插件", "件重", "重构", "插件重", "件重构", "sse", "tool_call", "3.14%"] {
            assert!(tokens.iter().any(|token| token == expected), "missing {expected}");
        }
    }

    #[test]
    fn bm25_ranks_more_relevant_document_first() {
        let texts = vec!["讨论部署脚本", "插件检索与续接需要 BM25 检索 support", "无关内容"];
        let index = Bm25Index::new(texts);
        let hits = index.rank("插件 检索");
        assert!(!hits.is_empty());
        assert_eq!(hits[0].turn, 2);
        assert_eq!(hits[0].start, 0);
    }

    #[test]
    fn recall_windows_include_relevant_revision_and_recent_reasons() {
        let text = format!("{}alpha 方案{}", "甲".repeat(300), "乙".repeat(300));
        let s = session(
            "sess_1",
            5000,
            vec![
                turn(&text, 1000, 1, "m1"),
                turn("改成 Rust 实现，撤回旧方案", 2000, 2, "m2"),
                turn("最近确认使用 cargo", 3000, 3, "m3"),
            ],
        );
        let outcome = recall_from_sessions(&[s], "alpha", 10);
        assert_eq!(outcome.query, "alpha");
        assert!(!outcome.inferred);
        assert!(outcome.quotes.iter().any(|quote| quote.reason.contains(&"relevant".to_string())));
        assert!(outcome.quotes.iter().any(|quote| quote.reason.contains(&"revision".to_string())));
        assert!(outcome.quotes.iter().any(|quote| quote.reason.contains(&"recent".to_string())));
        assert!(outcome.quotes.iter().any(|quote| quote.partial));
    }

    #[test]
    fn revision_detection_matches_chinese_and_english_words() {
        assert!(is_revision_text("之前的要求作废，改为本地处理"));
        assert!(is_revision_text("Please revert this decision"));
        assert!(is_revision_text("保持不变，继续使用旧接口"));
        assert!(!is_revision_text("普通进度说明"));
    }
}
