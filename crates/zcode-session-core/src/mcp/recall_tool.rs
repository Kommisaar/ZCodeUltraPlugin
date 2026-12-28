//! 任务续接召回工具：项目目录匹配、读取用户发言、召回与交接单。

use rusqlite::Connection;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;
use zcode_mcp_core::ToolError;

use crate::infra::args::{
    bool_arg, instant_ms_number, instant_ms_value, int_arg, parse_args, string_arg,
    string_array_arg,
};
use crate::infra::db::{read_task_titles, with_cli_db, QueryError};
use crate::infra::paths::{
    expand_home_path, io_error_code, path_belongs_to_project, resolve_real_path,
};
use crate::infra::text::{clipped, collapse_whitespace, js_trim, js_truthy, utf16_len};
use crate::infra::time::iso_time;
use crate::logic::recall::{
    choose_by_task, clean_user_text, is_confirmation_text, is_vague_text,
    recall_from_sessions, RecallOutcome, RecallQuote, RecallSession, RecallTurn,
};
use crate::mcp::visibility::is_visible_message;

const MAX_HANDOFF_BYTES: u64 = 32768;
const MAX_HANDOFF_CHARS: usize = 6400;
const RECALL_ECHO_QUERY_CHARS: usize = 1200;
const MAX_TASK_TEXT_CHARS: usize = 50000;
const MACHINE_FLAGS: &[&str] = &[
    "isMeta",
    "isSidechain",
    "isCompactSummary",
    "isSynthetic",
    "synthetic",
    "isApiErrorMessage",
    "toolUseResult",
    "isToolResult",
    "is_tool_result",
    "is_meta",
    "is_subagent",
    "ignored",
];

const USER_PARTS_SQL: &str = r#"
  SELECT m.id AS message_id, m.time_created AS message_time, m.data AS message_data, p.data AS part_data
  FROM message m
  JOIN part p ON p.message_id = m.id
  WHERE m.session_id = ?
    AND (CASE WHEN json_valid(p.data) THEN json_extract(p.data, '$.type') END) = 'text'
  ORDER BY m.sequence, m.time_created, m.id, p.sequence, p.time_created, p.id
"#;

fn push_warning(warnings: &mut Vec<String>, message: impl Into<String>) {
    let message = message.into();
    if !warnings.iter().any(|item| item == &message) {
        warnings.push(message);
    }
}

fn is_machine_object(value: &Value) -> bool {
    let Some(obj) = value.as_object() else {
        return false;
    };
    MACHINE_FLAGS
        .iter()
        .any(|key| obj.get(*key).map(js_truthy).unwrap_or(false))
}

fn is_user_turn_message(data: &Value) -> bool {
    let Some(obj) = data.as_object() else {
        return false;
    };
    if obj.get("role").and_then(Value::as_str) != Some("user") {
        return false;
    }
    if is_machine_object(data) {
        return false;
    }
    if matches!(
        obj.get("visibility").and_then(Value::as_str),
        Some("model-only") | Some("hidden")
    ) {
        return false;
    }
    if !is_visible_message(data) {
        return false;
    }
    if let Some(semantics) = obj.get("semantics").and_then(Value::as_object) {
        let origin = semantics
            .get("origin")
            .cloned()
            .unwrap_or_else(|| Value::String("real_user".to_string()));
        if origin.as_str() != Some("real_user") {
            return false;
        }
    }
    true
}

fn resolve_project_root(value: &str) -> Result<PathBuf, ToolError> {
    let raw_path = expand_home_path(value);
    if !raw_path.is_absolute() {
        return Err(ToolError::new(format!(
            "参数 project_path 必须是绝对路径（支持 ~ 开头），收到：{}。请传入当前项目目录的绝对路径。",
            serde_json::to_string(value).unwrap_or_else(|_| format!("\"{value}\""))
        )));
    }
    let metadata = match std::fs::metadata(&raw_path) {
        Ok(metadata) => metadata,
        Err(error) => {
            return Err(ToolError::new(format!(
                "项目目录不存在或无法访问：{}（{}）。请确认 project_path 指向当前项目目录。",
                raw_path.display(),
                io_error_code(&error)
            )));
        }
    };
    if !metadata.is_dir() {
        return Err(ToolError::new(format!(
            "参数 project_path 需要是目录，收到的是文件或其它类型：{}",
            raw_path.display()
        )));
    }
    let resolved = resolve_real_path(&raw_path);
    let mut cursor = resolved.clone();
    loop {
        if cursor.join(".git").exists() {
            return Ok(cursor);
        }
        match cursor.parent() {
            Some(parent) if parent != cursor => cursor = parent.to_path_buf(),
            _ => break,
        }
    }
    Ok(resolved)
}

fn read_handoff_note(root: &Path, warnings: &mut Vec<String>) -> Option<Value> {
    let dir = root.join(".handoff");
    let file = dir.join("latest.md");
    let dir_meta = match std::fs::symlink_metadata(&dir) {
        Ok(meta) => meta,
        Err(error) => {
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) {
                return None;
            }
            push_warning(
                warnings,
                format!("交接单无法读取（{}），已忽略。", io_error_code(&error)),
            );
            return None;
        }
    };
    if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() {
        return None;
    }
    let file_meta = match std::fs::symlink_metadata(&file) {
        Ok(meta) => meta,
        Err(error) => {
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) {
                return None;
            }
            push_warning(
                warnings,
                format!("交接单无法读取（{}），已忽略。", io_error_code(&error)),
            );
            return None;
        }
    };
    if file_meta.file_type().is_symlink() || !file_meta.is_file() {
        return None;
    }
    if !crate::infra::paths::is_path_inside(root, &file) {
        return None;
    }

    // 只打开一次文件，后续类型、大小校验与读取都基于同一句柄，避免检查后被替换。
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        const O_NOFOLLOW: i32 = 0o400000;
        options.custom_flags(O_NOFOLLOW);
    }
    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd"))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        const O_NOFOLLOW: i32 = 0x0100;
        options.custom_flags(O_NOFOLLOW);
    }
    let mut handle = match options.open(&file) {
        Ok(handle) => handle,
        Err(error) => {
            push_warning(
                warnings,
                format!("交接单无法读取（{}），已忽略。", io_error_code(&error)),
            );
            return None;
        }
    };
    let meta = match handle.metadata() {
        Ok(meta) => meta,
        Err(error) => {
            push_warning(
                warnings,
                format!("交接单无法读取（{}），已忽略。", io_error_code(&error)),
            );
            return None;
        }
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    if meta.len() > MAX_HANDOFF_BYTES {
        push_warning(warnings, "交接单超过 32KB，已忽略。");
        return None;
    }
    let mut bytes = Vec::new();
    if let Err(error) = handle
        .by_ref()
        .take(MAX_HANDOFF_BYTES + 1)
        .read_to_end(&mut bytes)
    {
        push_warning(
            warnings,
            format!("交接单无法读取（{}），已忽略。", io_error_code(&error)),
        );
        return None;
    }
    if bytes.len() as u64 > MAX_HANDOFF_BYTES {
        push_warning(warnings, "交接单超过 32KB，已忽略。");
        return None;
    }
    let decoded = String::from_utf8_lossy(&bytes);
    let text = js_trim(decoded.trim_start_matches('\u{feff}')).to_string();
    if text.is_empty() {
        return None;
    }
    let original_units = utf16_len(&text);
    let truncated = original_units > MAX_HANDOFF_CHARS;
    if truncated {
        push_warning(
            warnings,
            format!(
                "交接单正文超过 {MAX_HANDOFF_CHARS} 字符，handoff.text 已截断（truncated=true）；请直接查看 {} 获取完整内容。",
                file.display()
            ),
        );
    }
    let saved_at = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis() as i64)
        .and_then(iso_time);
    let body = if truncated {
        clipped(&text, MAX_HANDOFF_CHARS)
    } else {
        text
    };
    Some(json!({
        "path": file.to_string_lossy().to_string(),
        "savedAt": saved_at.map(Value::String).unwrap_or(Value::Null),
        "text": body,
        "truncated": truncated,
    }))
}

struct CurrentMessage {
    message_id: String,
    message_time: Option<i64>,
    time_value: Option<Value>,
    keep: bool,
    parts: Vec<String>,
}

fn flush_turn(
    message: CurrentMessage,
    turns: &mut Vec<RecallTurn>,
    approximate: &mut bool,
    fallback_ms: i64,
) {
    if !message.keep {
        return;
    }
    let text = clean_user_text(&message.parts.join("\n"));
    if text.is_empty() {
        return;
    }
    if is_vague_text(&text) && !(!turns.is_empty() && is_confirmation_text(&text)) {
        return;
    }
    let parsed_time = match &message.time_value {
        Some(value) => instant_ms_value(value).unwrap_or(0),
        None => message
            .message_time
            .and_then(|ms| instant_ms_number(ms as f64))
            .unwrap_or(0),
    };
    if parsed_time == 0 {
        *approximate = true;
    }
    let time_ms = if parsed_time != 0 { parsed_time } else { fallback_ms };
    let number = turns.len() + 1;
    turns.push(RecallTurn {
        text,
        time_ms,
        number,
        message_id: message.message_id,
    });
}

fn load_user_turns(
    conn: &Connection,
    session_id: &str,
    fallback_ms: i64,
) -> Result<(Vec<RecallTurn>, bool), QueryError> {
    let mut stmt = conn.prepare(USER_PARTS_SQL)?;
    let mut rows = stmt.query([session_id])?;
    let mut turns: Vec<RecallTurn> = Vec::new();
    let mut approximate = false;
    let mut current: Option<CurrentMessage> = None;
    while let Some(row) = rows.next()? {
        let message_id: String = row.get::<_, Option<String>>(0)?.unwrap_or_default();
        let message_time: Option<i64> = row.get(1)?;
        let message_data: Option<String> = row.get(2)?;
        let part_data: Option<String> = row.get(3)?;
        let is_new = match &current {
            Some(existing) => existing.message_id != message_id,
            None => true,
        };
        if is_new {
            if let Some(previous) = current.take() {
                flush_turn(previous, &mut turns, &mut approximate, fallback_ms);
            }
            let mut keep = false;
            let mut time_value = None;
            if let Some(raw) = message_data {
                if let Ok(data) = serde_json::from_str::<Value>(&raw) {
                    keep = is_user_turn_message(&data);
                    time_value = data
                        .get("time")
                        .and_then(Value::as_object)
                        .and_then(|time| time.get("created"))
                        .filter(|value| !value.is_null())
                        .cloned();
                }
            }
            current = Some(CurrentMessage {
                message_id,
                message_time,
                time_value,
                keep,
                parts: Vec::new(),
            });
        }
        let Some(message) = current.as_mut() else {
            continue;
        };
        if !message.keep {
            continue;
        }
        if let Some(raw) = part_data {
            if let Ok(part) = serde_json::from_str::<Value>(&raw) {
                if let Some(obj) = part.as_object() {
                    if obj.get("type").and_then(Value::as_str) == Some("text") {
                        if let Some(Value::String(text)) = obj.get("text") {
                            if !is_machine_object(&part) {
                                message.parts.push(text.clone());
                            }
                        }
                    }
                }
            }
        }
    }
    if let Some(previous) = current.take() {
        flush_turn(previous, &mut turns, &mut approximate, fallback_ms);
    }
    Ok((turns, approximate))
}

fn row_opt_string(row: &rusqlite::Row<'_>, index: &HashMap<&'static str, usize>, name: &str) -> Option<String> {
    index
        .get(name)
        .and_then(|idx| row.get::<_, Option<String>>(*idx).ok())
        .flatten()
}

fn row_opt_i64(row: &rusqlite::Row<'_>, index: &HashMap<&'static str, usize>, name: &str) -> Option<i64> {
    index
        .get(name)
        .and_then(|idx| row.get::<_, Option<i64>>(*idx).ok())
        .flatten()
}

fn discover_project_sessions(
    conn: &Connection,
    root: &Path,
    include_archived: bool,
    excluded: &HashSet<String>,
    task_clean: &str,
    explicit_selection: bool,
    only_session_ids: Option<&HashSet<String>>,
) -> Result<Vec<RecallSession>, QueryError> {
    let mut pragma = conn.prepare("PRAGMA table_info(session)")?;
    let fields: HashSet<String> = pragma
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .collect();
    if fields.is_empty() {
        return Err(QueryError::Tool(ToolError::new(
            "ZCode 会话数据库缺少 session 表或结构不兼容，无法按项目检索；请确认当前文件是 ZCode 会话库（~/.zcode/cli/db/db.sqlite），并确认 ZCode 版本与插件兼容。",
        )));
    }
    if !fields.contains("directory") {
        return Err(QueryError::Tool(ToolError::new(
            "ZCode 会话数据库的 session 表缺少 directory 字段，无法按项目检索；请确认 ZCode 版本与插件兼容。",
        )));
    }
    // 即使没有任何会话候选也先校验 message/part 结构，避免不兼容的库被静默当作“无历史”。
    conn.prepare(USER_PARTS_SQL)?;
    let mut columns: Vec<&'static str> = vec!["id", "directory"];
    for optional in [
        "title",
        "owner_project_path",
        "time_created",
        "time_updated",
        "time_archived",
        "time_deleted",
        "parent_id",
    ] {
        if fields.contains(optional) {
            columns.push(optional);
        }
    }
    let mut index: HashMap<&'static str, usize> = HashMap::new();
    for (idx, column) in columns.iter().enumerate() {
        index.insert(column, idx);
    }
    let sql = format!("SELECT {} FROM session", columns.join(", "));
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query([])?;
    let mut sessions: Vec<RecallSession> = Vec::new();
    let mut directory_cache: HashMap<String, bool> = HashMap::new();
    while let Some(row) = rows.next()? {
        if row_opt_i64(row, &index, "time_deleted").unwrap_or(0) != 0 {
            continue;
        }
        if row_opt_string(row, &index, "parent_id")
            .map(|parent| !parent.is_empty())
            .unwrap_or(false)
        {
            continue;
        }
        if !include_archived && row_opt_i64(row, &index, "time_archived").unwrap_or(0) != 0 {
            continue;
        }
        let session_id = row_opt_string(row, &index, "id").unwrap_or_default();
        if session_id.is_empty() {
            continue;
        }
        if excluded.contains(&session_id) || excluded.contains(&format!("zcode:{session_id}")) {
            continue;
        }
        if let Some(only) = only_session_ids {
            if !only.contains(&session_id) {
                continue;
            }
        }
        let directory = {
            let dir = row_opt_string(row, &index, "directory").unwrap_or_default();
            if !dir.is_empty() {
                dir
            } else {
                row_opt_string(row, &index, "owner_project_path").unwrap_or_default()
            }
        };
        let matched = match directory_cache.get(&directory) {
            Some(value) => *value,
            None => {
                let value = path_belongs_to_project(&directory, root);
                directory_cache.insert(directory.clone(), value);
                value
            }
        };
        if !matched {
            continue;
        }
        let fallback_ms = row_opt_i64(row, &index, "time_updated")
            .and_then(|ms| instant_ms_number(ms as f64))
            .or_else(|| {
                row_opt_i64(row, &index, "time_created")
                    .and_then(|ms| instant_ms_number(ms as f64))
            })
            .unwrap_or(0);
        let (mut turns, approximate) = load_user_turns(conn, &session_id, fallback_ms)?;
        if turns.is_empty() {
            continue;
        }
        if !explicit_selection
            && !task_clean.is_empty()
            && turns
                .last()
                .map(|turn| js_trim(&turn.text) == task_clean)
                .unwrap_or(false)
        {
            turns.pop();
            if turns.is_empty() {
                continue;
            }
        }
        let when_ms = turns.last().map(|turn| turn.time_ms).unwrap_or(0);
        let when_ms = if when_ms != 0 { when_ms } else { fallback_ms };
        sessions.push(RecallSession {
            session_id,
            title: row_opt_string(row, &index, "title").unwrap_or_default(),
            directory,
            when_ms,
            approximate,
            turns,
        });
    }
    Ok(sessions)
}

struct RecallRunResult {
    list_mode: bool,
    selected: Vec<RecallSession>,
    candidate_count: usize,
}

pub fn recall_task_context(raw: Value) -> Result<Value, ToolError> {
    let args = parse_args(
        raw,
        &[
            "project_path",
            "task_text",
            "session_ids",
            "list_candidates",
            "limit",
            "include_archived",
            "exclude_session_id",
            "include_handoff",
        ],
    )?;
    let project_path = string_arg(&args, "project_path", true, 1000)?
        .ok_or_else(|| ToolError::new("缺少必填参数 project_path"))?;
    let root = resolve_project_root(&project_path)?;
    let task_raw = string_arg(&args, "task_text", false, MAX_TASK_TEXT_CHARS)?;
    let task_clean = clean_user_text(task_raw.as_deref().unwrap_or(""));
    let session_ids = string_array_arg(&args, "session_ids", 20, 200)?;
    let list_candidates = bool_arg(&args, "list_candidates", false)?;
    let limit = int_arg(&args, "limit", 14, 1, 200)? as usize;
    let include_archived = bool_arg(&args, "include_archived", false)?;
    let exclude_session_id = string_arg(&args, "exclude_session_id", false, 200)?;
    let include_handoff = bool_arg(&args, "include_handoff", true)?;
    if list_candidates && !session_ids.is_empty() {
        return Err(ToolError::new(
            "list_candidates=true 不能与 session_ids 同时使用：请先列出候选，再在第二次调用中传入 session_ids。",
        ));
    }

    let mut warnings: Vec<String> = Vec::new();
    let handoff = if include_handoff && session_ids.is_empty() {
        read_handoff_note(&root, &mut warnings)
    } else {
        None
    };

    let mut excluded: HashSet<String> = HashSet::new();
    let add_excluded = |excluded: &mut HashSet<String>, value: &str| {
        let trimmed = js_trim(value);
        if trimmed.is_empty() {
            return;
        }
        let bare = trimmed.strip_prefix("zcode:").unwrap_or(trimmed);
        excluded.insert(trimmed.to_string());
        excluded.insert(bare.to_string());
        excluded.insert(format!("zcode:{bare}"));
    };
    if let Some(value) = &exclude_session_id {
        add_excluded(&mut excluded, value);
    }
    if let Ok(env_session) = std::env::var("ZCODE_SESSION_ID") {
        add_excluded(&mut excluded, &env_session);
    }

    let only_session_ids: Option<HashSet<String>> = if session_ids.is_empty() {
        None
    } else {
        Some(session_ids.iter().cloned().collect())
    };
    let task_clean_for_db = task_clean.clone();
    let excluded_for_db = excluded.clone();
    let root_for_db = root.clone();
    let session_ids_for_db = session_ids.clone();

    let run = with_cli_db(|conn| -> Result<RecallRunResult, QueryError> {
        let mut sessions = discover_project_sessions(
            conn,
            &root_for_db,
            include_archived,
            &excluded_for_db,
            &task_clean_for_db,
            !session_ids_for_db.is_empty(),
            only_session_ids.as_ref(),
        )?;
        sessions.sort_by(|a, b| b.when_ms.cmp(&a.when_ms));
        let candidate_count = sessions.len();

        if list_candidates {
            let listed: Vec<RecallSession> = sessions
                .iter()
                .take(limit)
                .cloned()
                .collect();
            if sessions.len() > limit {
                push_warning(
                    &mut warnings,
                    "候选列表已截断，可用更大的 limit 查看余下候选项。",
                );
            }
            if sessions.is_empty() && handoff.is_none() {
                push_warning(
                    &mut warnings,
                    "未找到与该项目匹配的有效用户发言。请检查 project_path 是否指向项目根目录，以及历史会话是否记录了该项目的用户发言。",
                );
            }
            return Ok(RecallRunResult {
                list_mode: true,
                selected: listed,
                candidate_count,
            });
        }

        let mut chosen: Vec<RecallSession> = Vec::new();
        if !session_ids_for_db.is_empty() {
            for id in &session_ids_for_db {
                let found = sessions.iter().find(|session| &session.session_id == id);
                let Some(found) = found else {
                    return Err(QueryError::Tool(ToolError::new(format!(
                        "会话 {id} 不在当前项目的候选会话中（可能不属于 {}、已归档、被排除或没有有效的用户发言）。请先用 list_candidates=true 查看可用会话 ID；若会话已归档，请同时传 include_archived=true。",
                        root.display()
                    ))));
                };
                if !chosen.iter().any(|session| session.session_id == found.session_id) {
                    chosen.push(found.clone());
                }
            }
        } else if sessions.is_empty() {
            if handoff.is_none() {
                push_warning(
                    &mut warnings,
                    "未找到与该项目匹配的有效用户发言。请检查 project_path 是否指向项目根目录，以及历史会话是否记录了该项目的用户发言。",
                );
            }
        } else if sessions.len() == 1 {
            chosen.push(sessions[0].clone());
        } else {
            let query_for_choose = if is_vague_text(&task_clean_for_db) {
                ""
            } else {
                task_clean_for_db.as_str()
            };
            let (picked, choose_warnings) = choose_by_task(&sessions, query_for_choose);
            for message in choose_warnings {
                push_warning(&mut warnings, message);
            }
            if let Some(index) = picked {
                if let Some(session) = sessions.get(index) {
                    chosen.push(session.clone());
                }
            }
        }
        Ok(RecallRunResult {
            list_mode: false,
            selected: chosen,
            candidate_count,
        })
    })?;

    let titles = read_task_titles(
        &run.selected
            .iter()
            .map(|session| session.session_id.clone())
            .collect::<Vec<_>>(),
    );
    let describe = |session: &RecallSession, with_preview: bool| -> Value {
        let mut item = Map::new();
        item.insert("sessionId".into(), Value::String(session.session_id.clone()));
        let title = titles
            .get(&session.session_id)
            .cloned()
            .or_else(|| {
                if session.title.is_empty() {
                    None
                } else {
                    Some(session.title.clone())
                }
            })
            .unwrap_or_default();
        item.insert("title".into(), Value::String(title));
        item.insert("directory".into(), Value::String(session.directory.clone()));
        item.insert(
            "lastUpdatedAt".into(),
            iso_time(session.when_ms)
                .map(Value::String)
                .unwrap_or(Value::Null),
        );
        item.insert("approximate".into(), Value::Bool(session.approximate));
        item.insert("turns".into(), json!(session.turns.len()));
        if with_preview {
            let last_text = session
                .turns
                .last()
                .map(|turn| turn.text.as_str())
                .unwrap_or("");
            item.insert(
                "preview".into(),
                Value::String(clipped(&collapse_whitespace(last_text), 90)),
            );
        }
        Value::Object(item)
    };

    let project_string = root.to_string_lossy().to_string();
    if run.list_mode {
        return Ok(json!({
            "project": project_string,
            "candidates": run.candidate_count,
            "returned": run.selected.len(),
            "sessions": run.selected.iter().map(|session| describe(session, true)).collect::<Vec<_>>(),
            "handoff": handoff.clone().unwrap_or(Value::Null),
            "warnings": warnings,
        }));
    }

    let chosen = run.selected;
    let query_input = if is_vague_text(&task_clean) {
        String::new()
    } else {
        task_clean.clone()
    };
    let mut recall = RecallOutcome {
        query: query_input.clone(),
        inferred: false,
        quotes: Vec::new(),
        warnings: Vec::new(),
    };
    if !chosen.is_empty() {
        recall = recall_from_sessions(&chosen, &query_input, limit);
        for message in &recall.warnings {
            push_warning(&mut warnings, message.clone());
        }
        if chosen.len() > 1 {
            push_warning(&mut warnings, "已合并多个会话，核实任务范围与决策先后再执行。");
        }
    }
    let quotes: Vec<Value> = if chosen.is_empty() {
        Vec::new()
    } else {
        recall
            .quotes
            .iter()
            .map(|quote: &RecallQuote| {
                json!({
                    "sessionId": quote.session_id,
                    "messageId": quote.message_id,
                    "turn": quote.turn,
                    "time": iso_time(quote.time_ms).map(Value::String).unwrap_or(Value::Null),
                    "reason": quote.reason,
                    "partial": quote.partial,
                    "text": quote.text,
                })
            })
            .collect()
    };
    let query = if chosen.is_empty() {
        Value::Null
    } else {
        Value::String(clipped(&recall.query, RECALL_ECHO_QUERY_CHARS))
    };
    Ok(json!({
        "project": project_string,
        "candidates": run.candidate_count,
        "inferred": if chosen.is_empty() { false } else { recall.inferred },
        "query": query,
        "sessions": chosen.iter().map(|session| describe(session, false)).collect::<Vec<_>>(),
        "quotes": quotes,
        "handoff": handoff.unwrap_or(Value::Null),
        "warnings": warnings,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_turn_filter_excludes_machine_hidden_and_non_user_origin() {
        assert!(is_user_turn_message(&json!({"role": "user"})));
        assert!(is_user_turn_message(&json!({"role": "user", "semantics": {"origin": "real_user"}})));
        assert!(!is_user_turn_message(&json!({"role": "assistant"})));
        assert!(!is_user_turn_message(&json!({"role": "user", "isMeta": true})));
        assert!(!is_user_turn_message(&json!({"role": "user", "visibility": "hidden"})));
        assert!(!is_user_turn_message(&json!({"role": "user", "semantics": {"origin": "tool"}})));
        assert!(!is_user_turn_message(&json!({"role": "user", "synthetic": true})));
    }

    #[test]
    fn timestamp_conversion_handles_seconds_and_milliseconds() {
        assert_eq!(instant_ms_number(1760000500.0), Some(1760000500000));
        assert_eq!(instant_ms_number(1760000500000.0), Some(1760000500000));
        assert_eq!(instant_ms_number(-1.0), None);
        assert_eq!(instant_ms_value(&json!("1760000500")), Some(1760000500000));
        assert_eq!(
            instant_ms_value(&json!("2026-12-01T00:00:00Z")),
            crate::infra::args::parse_date_ms("2026-12-01T00:00:00Z")
        );
        assert_eq!(instant_ms_value(&json!(null)), None);
    }

    #[test]
    fn handoff_note_is_read_once_and_reports_truncation() {
        let unique = format!(
            "zcode-handoff-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let root = std::env::temp_dir().join(unique);
        let dir = root.join(".handoff");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("latest.md");

        std::fs::write(&file, "# 交接单
任务：测试
").unwrap();
        let mut warnings = Vec::new();
        let small = read_handoff_note(&root, &mut warnings).expect("应读取到交接单");
        assert_eq!(small["truncated"], false);
        assert_eq!(small["text"], "# 交接单
任务：测试");
        assert!(small.get("savedAt").is_some());
        assert!(warnings.is_empty());

        let long = "a".repeat(MAX_HANDOFF_CHARS + 100);
        std::fs::write(&file, &long).unwrap();
        let mut warnings = Vec::new();
        let clipped_note = read_handoff_note(&root, &mut warnings).expect("应读取到截断后的交接单");
        assert_eq!(clipped_note["truncated"], true);
        assert_eq!(utf16_len(clipped_note["text"].as_str().unwrap()), MAX_HANDOFF_CHARS);
        assert!(warnings.iter().any(|warning| warning.contains("已截断")));

        std::fs::write(&file, vec![b'x'; (MAX_HANDOFF_BYTES + 1) as usize]).unwrap();
        let mut warnings = Vec::new();
        assert!(read_handoff_note(&root, &mut warnings).is_none());
        assert!(warnings.iter().any(|warning| warning.contains("超过 32KB")));

        let _ = std::fs::remove_dir_all(&root);
    }
}
