//! 会话检索、读取与消息检索工具。

use rusqlite::types::Value as SqlValue;
use rusqlite::{params_from_iter, Connection};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use zcode_mcp_core::ToolError;

use crate::args::{
    bool_arg, int_arg, normalize_regex_flags, parse_object_args, parse_time_bound,
    search_scope_arg, split_tokens, string_arg,
};
use crate::db::{
    placeholders, read_message_counts, read_task_meta, row_to_task, similar_session_hint,
    with_cli_db, with_tasks_index, QueryError, TaskRow, TASK_META_COLUMNS,
};
use crate::regex_scan::{run_regex_scan, validate_regex};
use crate::util::{
    build_snippets, build_snippets_from_matches, collapse_whitespace, count_occurrences,
    escape_like, iso_time, iso_time_opt, js_trim, js_value_to_string, normalize_workspace,
    take_utf16, truncate_line, utf16_len,
};

pub fn parse_args(raw: Value, allowed: &[&str]) -> Result<Map<String, Value>, ToolError> {
    parse_object_args(Some(&raw), allowed)
}

fn opt_string_json(opt: Option<String>) -> Value {
    opt.map(Value::String).unwrap_or(Value::Null)
}

fn iso_json(ms: Option<i64>) -> Value {
    iso_time_opt(ms).map(Value::String).unwrap_or(Value::Null)
}

pub fn task_meta_map(row: &TaskRow) -> Map<String, Value> {
    let mut map = Map::new();
    map.insert("sessionId".into(), Value::String(row.task_id.clone()));
    map.insert(
        "title".into(),
        Value::String(row.title.clone().unwrap_or_default()),
    );
    map.insert(
        "workspace".into(),
        Value::String(row.workspace_path.clone().unwrap_or_default()),
    );
    map.insert("provider".into(), opt_string_json(row.provider.clone()));
    map.insert("model".into(), opt_string_json(row.model.clone()));
    map.insert("mode".into(), opt_string_json(row.mode.clone()));
    map.insert("status".into(), opt_string_json(row.task_status.clone()));
    map.insert(
        "pinned".into(),
        Value::Bool(row.pinned.unwrap_or(0) != 0),
    );
    map.insert(
        "archived".into(),
        Value::Bool(row.archived.unwrap_or(0) != 0),
    );
    map.insert("createdAt".into(), iso_json(row.created_at));
    map.insert("updatedAt".into(), iso_json(row.updated_at));
    map
}

pub fn search_sessions(raw: Value) -> Result<Value, ToolError> {
    let args = parse_args(
        raw,
        &["query", "workspace", "updated_after", "updated_before", "limit", "snippets"],
    )?;
    let query = string_arg(&args, "query", true, 500)?
        .ok_or_else(|| ToolError::new("缺少必填参数 query"))?;
    let workspace = string_arg(&args, "workspace", false, 500)?;
    let updated_after = parse_time_bound(args.get("updated_after"), "updated_after")?;
    let updated_before = parse_time_bound(args.get("updated_before"), "updated_before")?;
    let limit = int_arg(&args, "limit", 10, 1, 50)?;
    let snippet_count = int_arg(&args, "snippets", 3, 0, 6)?;
    let tokens = split_tokens(&query)?;
    if tokens.is_empty() {
        return Err(ToolError::new("参数 query 不能为空"));
    }
    let token_lowers: Vec<String> = tokens.iter().map(|t| t.to_lowercase()).collect();
    let workspace_filter = workspace
        .as_deref()
        .map(normalize_workspace)
        .unwrap_or_default();

    with_tasks_index(|conn| -> Result<Value, QueryError> {
        let mut clauses: Vec<String> = vec!["deleted = 0".to_string()];
        let mut params: Vec<SqlValue> = Vec::new();
        if let Some(after) = updated_after {
            clauses.push("updated_at >= ?".to_string());
            params.push(SqlValue::Integer(after));
        }
        if let Some(before) = updated_before {
            clauses.push("updated_at <= ?".to_string());
            params.push(SqlValue::Integer(before));
        }
        for token in &tokens {
            clauses.push(
                "(title LIKE ? ESCAPE '\\' OR searchable_text LIKE ? ESCAPE '\\')".to_string(),
            );
            let pattern = format!("%{}%", escape_like(token));
            params.push(SqlValue::Text(pattern.clone()));
            params.push(SqlValue::Text(pattern));
        }
        let sql = format!(
            "SELECT {TASK_META_COLUMNS}, searchable_text FROM tasks WHERE {}",
            clauses.join(" AND ")
        );
        let mut stmt = conn.prepare(&sql)?;
        let mapped = stmt.query_map(params_from_iter(params.iter()), |row| {
            let task = row_to_task(row)?;
            let searchable: Option<String> = row.get(11)?;
            Ok((task, searchable.unwrap_or_default()))
        })?;
        let rows: Vec<(TaskRow, String)> = mapped.collect::<Result<Vec<_>, _>>()?;

        struct MatchRow {
            row: TaskRow,
            title: String,
            text: String,
            title_lower: String,
            text_lower: String,
            match_count: usize,
            title_matched: bool,
        }
        let mut matches: Vec<MatchRow> = Vec::new();
        for (row, text) in rows {
            if !workspace_filter.is_empty()
                && !normalize_workspace(row.workspace_path.as_deref().unwrap_or(""))
                    .contains(&workspace_filter)
            {
                continue;
            }
            let title = row.title.clone().unwrap_or_default();
            let title_lower = title.to_lowercase();
            let text_lower = text.to_lowercase();
            let mut title_matched = false;
            let mut match_count = 0usize;
            for token in &token_lowers {
                if title_lower.contains(token.as_str()) {
                    title_matched = true;
                }
                match_count += count_occurrences(&text_lower, token, 500);
            }
            if match_count == 0 && !title_matched {
                continue;
            }
            matches.push(MatchRow {
                row,
                title,
                text,
                title_lower,
                text_lower,
                match_count,
                title_matched,
            });
        }
        matches.sort_by(|a, b| {
            let score_a = (if a.title_matched { 20 } else { 0 }) + a.match_count.min(50);
            let score_b = (if b.title_matched { 20 } else { 0 }) + b.match_count.min(50);
            score_b
                .cmp(&score_a)
                .then(b.row.updated_at.unwrap_or(0).cmp(&a.row.updated_at.unwrap_or(0)))
        });
        let total_matches = matches.len();
        let selected: Vec<MatchRow> = matches.into_iter().take(limit as usize).collect();
        let selected_ids: Vec<String> = selected.iter().map(|item| item.row.task_id.clone()).collect();
        let counts = read_message_counts(&selected_ids);
        let mut results = Vec::new();
        for item in selected {
            let mut meta = task_meta_map(&item.row);
            if let Some(count) = counts.get(&item.row.task_id) {
                meta.insert("messageCount".into(), json!(count));
            }
            meta.insert("titleMatched".into(), Value::Bool(item.title_matched));
            meta.insert("textMatched".into(), Value::Bool(item.match_count > 0));
            let scope = if item.title_matched && item.match_count > 0 {
                "title_and_text"
            } else if item.title_matched {
                "title"
            } else {
                "text"
            };
            meta.insert("matchScope".into(), Value::String(scope.to_string()));
            meta.insert("matchCount".into(), json!(item.match_count));
            let snippets = if snippet_count > 0 {
                build_snippets(&item.text, &token_lowers, snippet_count as usize, 130)
            } else {
                Vec::new()
            };
            meta.insert("snippets".into(), json!(snippets));
            let _ = (&item.title, &item.title_lower, &item.text_lower);
            results.push(Value::Object(meta));
        }
        Ok(json!({
            "query": query,
            "tokens": tokens,
            "totalMatches": total_matches,
            "returned": results.len(),
            "results": results,
        }))
    })
}

pub fn list_sessions(raw: Value) -> Result<Value, ToolError> {
    let args = parse_args(
        raw,
        &["workspace", "query", "updated_after", "updated_before", "include_archived", "limit"],
    )?;
    let workspace = string_arg(&args, "workspace", false, 500)?;
    let query = string_arg(&args, "query", false, 500)?;
    let updated_after = parse_time_bound(args.get("updated_after"), "updated_after")?;
    let updated_before = parse_time_bound(args.get("updated_before"), "updated_before")?;
    let include_archived = bool_arg(&args, "include_archived", true)?;
    let limit = int_arg(&args, "limit", 20, 1, 100)?;
    let workspace_filter = workspace
        .as_deref()
        .map(normalize_workspace)
        .unwrap_or_default();

    with_tasks_index(|conn| -> Result<Value, QueryError> {
        let mut clauses: Vec<String> = vec![
            "deleted = 0".to_string(),
            "(title <> '' OR searchable_text <> '')".to_string(),
        ];
        let mut params: Vec<SqlValue> = Vec::new();
        if !include_archived {
            clauses.push("archived = 0".to_string());
        }
        if let Some(after) = updated_after {
            clauses.push("updated_at >= ?".to_string());
            params.push(SqlValue::Integer(after));
        }
        if let Some(before) = updated_before {
            clauses.push("updated_at <= ?".to_string());
            params.push(SqlValue::Integer(before));
        }
        if let Some(query) = &query {
            clauses.push("title LIKE ? ESCAPE '\\'".to_string());
            params.push(SqlValue::Text(format!("%{}%", escape_like(query))));
        }
        let sql = format!(
            "SELECT {TASK_META_COLUMNS} FROM tasks WHERE {} ORDER BY updated_at DESC",
            clauses.join(" AND ")
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows: Vec<TaskRow> = stmt
            .query_map(params_from_iter(params.iter()), row_to_task)?
            .collect::<Result<Vec<_>, _>>()?;
        let filtered: Vec<TaskRow> = if workspace_filter.is_empty() {
            rows
        } else {
            rows.into_iter()
                .filter(|row| {
                    normalize_workspace(row.workspace_path.as_deref().unwrap_or(""))
                        .contains(&workspace_filter)
                })
                .collect()
        };
        let total = filtered.len();
        let selected: Vec<TaskRow> = filtered.into_iter().take(limit as usize).collect();
        let ids: Vec<String> = selected.iter().map(|row| row.task_id.clone()).collect();
        let counts = read_message_counts(&ids);
        let sessions: Vec<Value> = selected
            .iter()
            .map(|row| {
                let mut meta = task_meta_map(row);
                if let Some(count) = counts.get(&row.task_id) {
                    meta.insert("messageCount".into(), json!(count));
                }
                Value::Object(meta)
            })
            .collect();
        Ok(json!({
            "total": total,
            "returned": sessions.len(),
            "sessions": sessions,
        }))
    })
}

// ── get_session ──

pub(crate) fn is_visible_message(data: &Value) -> bool {
    let Some(obj) = data.as_object() else {
        return false;
    };
    if obj.get("synthetic").map(|v| v == &Value::Bool(true)).unwrap_or(false) {
        return false;
    }
    if obj.get("visibility").and_then(Value::as_str) == Some("model-only") {
        return false;
    }
    if let Some(semantics) = obj.get("semantics").and_then(Value::as_object) {
        let ui = semantics.get("uiVisibility").and_then(Value::as_str);
        let transcript = semantics.get("transcriptVisibility").and_then(Value::as_str);
        if ui == Some("hidden") || transcript == Some("hidden") {
            return false;
        }
        if ui == Some("visible") || transcript == Some("visible") {
            return true;
        }
    }
    matches!(
        obj.get("role").and_then(Value::as_str),
        Some("user") | Some("assistant")
    )
}

fn read_part_stats(
    conn: &Connection,
    session_id: &str,
) -> Result<HashMap<String, (i64, i64)>, QueryError> {
    let mut stmt = conn.prepare(
        "SELECT message_id, type, COUNT(*) AS count FROM (
           SELECT message_id,
                  CASE WHEN json_valid(data) THEN json_extract(data, '$.type') END AS type
           FROM part WHERE session_id = ?
         ) WHERE type IN ('text', 'tool') GROUP BY message_id, type",
    )?;
    let mut rows = stmt.query([session_id])?;
    let mut stats: HashMap<String, (i64, i64)> = HashMap::new();
    while let Some(row) = rows.next()? {
        let message_id: String = row.get(0)?;
        let kind: String = row.get(1)?;
        let count: i64 = row.get(2)?;
        let entry = stats.entry(message_id).or_insert((0, 0));
        if kind == "text" {
            entry.0 = count;
        } else if kind == "tool" {
            entry.1 = count;
        }
    }
    Ok(stats)
}

fn read_parts_for_messages(
    conn: &Connection,
    message_ids: &[String],
) -> Result<HashMap<String, Vec<String>>, QueryError> {
    let mut map: HashMap<String, Vec<String>> = HashMap::new();
    if message_ids.is_empty() {
        return Ok(map);
    }
    let sql = format!(
        "SELECT message_id, data FROM part WHERE message_id IN ({}) ORDER BY message_id, sequence, time_created, id",
        placeholders(message_ids.len())
    );
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query(params_from_iter(message_ids.iter()))?;
    while let Some(row) = rows.next()? {
        let message_id: String = row.get(0)?;
        let data: Option<String> = row.get(1)?;
        if let Some(data) = data {
            map.entry(message_id).or_default().push(data);
        }
    }
    Ok(map)
}

fn summarize_tool_input(input: Option<&Value>) -> String {
    let Some(input) = input else {
        return String::new();
    };
    if input.is_null() {
        return String::new();
    }
    if let Value::String(text) = input {
        return truncate_line(text, 300);
    }
    if !matches!(input, Value::Object(_) | Value::Array(_)) {
        return truncate_line(&js_value_to_string(input), 300);
    }
    let mut parts: Vec<String> = Vec::new();
    if let Value::Object(obj) = input {
        let preferred_keys = [
            "command",
            "file_path",
            "filePath",
            "path",
            "pattern",
            "query",
            "url",
            "description",
            "subagent_type",
            "skill",
        ];
        for key in preferred_keys {
            if let Some(Value::String(value)) = obj.get(key) {
                if !js_trim(value).is_empty() {
                    parts.push(format!("{key}: {}", collapse_whitespace(value)));
                }
            }
        }
        if let Some(Value::Array(todos)) = obj.get("todos") {
            parts.push(format!("todos: {} 项", todos.len()));
        }
    }
    if !parts.is_empty() {
        return truncate_line(&parts.join(" | "), 400);
    }
    truncate_line(&js_value_to_string(input), 400)
}

fn extract_tool_output(state: &Value) -> String {
    let Some(obj) = state.as_object() else {
        return String::new();
    };
    for key in ["output", "error"] {
        match obj.get(key) {
            Some(Value::String(text)) if !text.is_empty() => return text.clone(),
            Some(value @ Value::Object(_)) | Some(value @ Value::Array(_)) => {
                return serde_json::to_string(value).unwrap_or_default();
            }
            _ => {}
        }
    }
    String::new()
}

struct RenderOptions {
    include_tools: bool,
    include_output: bool,
    max_tool_output_chars: usize,
    max_message_chars: usize,
}

fn summarize_tool_part(part: &Value, options: &RenderOptions) -> Value {
    let state = part
        .get("state")
        .filter(|value| value.is_object())
        .cloned()
        .unwrap_or_else(|| json!({}));
    let tool = part
        .get("tool")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .unwrap_or("unknown")
        .to_string();
    let status = state
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_string();
    let mut summary = Map::new();
    summary.insert("tool".into(), Value::String(tool));
    summary.insert("status".into(), Value::String(status));
    summary.insert(
        "input".into(),
        Value::String(summarize_tool_input(state.get("input"))),
    );
    if options.include_output {
        let output = extract_tool_output(&state);
        if !output.is_empty() {
            let length = utf16_len(&output);
            if length > options.max_tool_output_chars {
                let prefix = take_utf16(&output, options.max_tool_output_chars);
                summary.insert(
                    "output".into(),
                    Value::String(format!(
                        "{prefix}\n…[输出已截断，原文共 {length} 字符]"
                    )),
                );
                summary.insert("outputTruncated".into(), Value::Bool(true));
                summary.insert("outputLength".into(), json!(length));
            } else {
                summary.insert("output".into(), Value::String(output));
            }
        }
    }
    Value::Object(summary)
}

fn message_timestamp(data: &Value, fallback: Option<i64>) -> Value {
    let created = data
        .get("time")
        .and_then(Value::as_object)
        .and_then(|time| time.get("created"))
        .filter(|value| !value.is_null());
    let chosen: Option<Value> = created
        .cloned()
        .or_else(|| fallback.map(|ms| json!(ms)));
    let iso = chosen
        .as_ref()
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite() && *value > 0.0)
        .and_then(|value| iso_time(value as i64));
    iso.map(Value::String).unwrap_or(Value::Null)
}

fn render_message(
    index: usize,
    id: &str,
    data: &Value,
    time_created: Option<i64>,
    raw_parts: &[String],
    options: &RenderOptions,
) -> Map<String, Value> {
    let mut texts: Vec<String> = Vec::new();
    let mut tools: Vec<Value> = Vec::new();
    for raw in raw_parts {
        let Ok(part) = serde_json::from_str::<Value>(raw) else {
            continue;
        };
        let Some(obj) = part.as_object() else {
            continue;
        };
        if obj.get("type").and_then(Value::as_str) == Some("text") {
            if let Some(Value::String(text)) = obj.get("text") {
                texts.push(text.clone());
            }
        } else if obj.get("type").and_then(Value::as_str) == Some("tool") && options.include_tools {
            tools.push(summarize_tool_part(&part, options));
        }
    }
    let joined_raw = texts.join("\n");
    let joined = js_trim(&joined_raw).to_string();
    let mut message = Map::new();
    message.insert("index".into(), json!(index));
    message.insert("id".into(), Value::String(id.to_string()));
    let role = data
        .get("role")
        .filter(|value| !value.is_null())
        .cloned()
        .unwrap_or_else(|| Value::String("unknown".to_string()));
    message.insert("role".into(), role);
    message.insert("timestamp".into(), message_timestamp(data, time_created));
    let length = utf16_len(&joined);
    if length > options.max_message_chars {
        let body = take_utf16(&joined, options.max_message_chars);
        message.insert(
            "text".into(),
            Value::String(format!(
                "{body}\n…[文本已截断，原文共 {length} 字符；可提高 max_message_chars 或用 message_id 重新读取]"
            )),
        );
        message.insert("textTruncated".into(), Value::Bool(true));
        message.insert("textLength".into(), json!(length));
    } else {
        message.insert("text".into(), Value::String(joined));
    }
    if options.include_tools && !tools.is_empty() {
        message.insert("tools".into(), Value::Array(tools));
    }
    message
}

struct SessionMetaRow {
    id: String,
    parent_id: Option<String>,
    directory: Option<String>,
    title: Option<String>,
    time_created: Option<i64>,
    time_updated: Option<i64>,
    task_type: Option<String>,
    last_outcome: Option<String>,
}

struct RawMessageRow {
    id: String,
    data: Option<String>,
    time_created: Option<i64>,
}

fn build_session_meta(
    session: &SessionMetaRow,
    task: Option<&TaskRow>,
    raw_message_count: usize,
    text_message_count: i64,
    tool_only_message_count: i64,
) -> Value {
    let task_title = task
        .and_then(|row| row.title.as_deref())
        .map(js_trim)
        .filter(|title| !title.is_empty());
    let title = task_title
        .or(session.title.as_deref())
        .unwrap_or("")
        .to_string();
    let workspace = task
        .and_then(|row| row.workspace_path.as_deref())
        .filter(|value| !value.is_empty())
        .or(session.directory.as_deref())
        .unwrap_or("")
        .to_string();
    let status = task
        .and_then(|row| row.task_status.clone())
        .or_else(|| session.last_outcome.clone());
    let created_at = task
        .and_then(|row| row.created_at)
        .or(session.time_created);
    let updated_at = task
        .and_then(|row| row.updated_at)
        .or(session.time_updated);
    json!({
        "sessionId": session.id,
        "title": title,
        "workspace": workspace,
        "directory": session.directory.clone().unwrap_or_default(),
        "taskType": opt_string_json(session.task_type.clone()),
        "status": opt_string_json(status),
        "provider": task.and_then(|row| row.provider.clone()).map(Value::String).unwrap_or(Value::Null),
        "model": task.and_then(|row| row.model.clone()).map(Value::String).unwrap_or(Value::Null),
        "mode": task.and_then(|row| row.mode.clone()).map(Value::String).unwrap_or(Value::Null),
        "pinned": task.map(|row| Value::Bool(row.pinned.unwrap_or(0) != 0)).unwrap_or(Value::Null),
        "archived": task.map(|row| Value::Bool(row.archived.unwrap_or(0) != 0)).unwrap_or(Value::Null),
        "parentSessionId": session.parent_id.clone().map(Value::String).unwrap_or(Value::Null),
        "createdAt": iso_json(created_at),
        "updatedAt": iso_json(updated_at),
        "messageCount": raw_message_count,
        "visibleMessageCount": text_message_count + tool_only_message_count,
        "textMessageCount": text_message_count,
        "toolOnlyMessageCount": tool_only_message_count,
    })
}

pub fn get_session(raw: Value) -> Result<Value, ToolError> {
    let args = parse_args(
        raw,
        &[
            "session_id",
            "offset",
            "limit",
            "message_id",
            "context_before",
            "context_after",
            "include_tool_calls",
            "include_tool_output",
            "max_tool_output_chars",
            "max_message_chars",
        ],
    )?;
    let session_id = string_arg(&args, "session_id", true, 200)?
        .ok_or_else(|| ToolError::new("缺少必填参数 session_id"))?;
    let message_id = string_arg(&args, "message_id", false, 200)?;
    let offset = int_arg(&args, "offset", 0, 0, 1_000_000)? as usize;
    let limit = int_arg(&args, "limit", 20, 1, 100)? as usize;
    let context_before = int_arg(&args, "context_before", 2, 0, 20)? as usize;
    let context_after = int_arg(&args, "context_after", 2, 0, 20)? as usize;
    let include_tool_calls = bool_arg(&args, "include_tool_calls", false)?;
    let include_tool_output = bool_arg(&args, "include_tool_output", false)?;
    let max_tool_output_chars = int_arg(&args, "max_tool_output_chars", 600, 50, 5000)? as usize;
    let max_message_chars = int_arg(&args, "max_message_chars", 12000, 200, 200_000)? as usize;
    let include_tools = include_tool_calls || include_tool_output;

    with_cli_db(|conn| -> Result<Value, QueryError> {
        let session = conn
            .query_row(
                "SELECT id, parent_id, directory, title, time_created, time_updated, time_archived, task_type, time_deleted, last_outcome FROM session WHERE id = ?",
                [&session_id],
                |row| {
                    Ok(SessionMetaRow {
                        id: row.get(0)?,
                        parent_id: row.get(1)?,
                        directory: row.get(2)?,
                        title: row.get(3)?,
                        time_created: row.get(4)?,
                        time_updated: row.get(5)?,
                        task_type: row.get(7)?,
                        last_outcome: row.get(9)?,
                    })
                },
            )
            .optional()?;
        let Some(session) = session else {
            return Err(QueryError::Tool(ToolError::new(format!(
                "未找到会话 {session_id}。{}",
                similar_session_hint(conn, &session_id)
            ))));
        };

        let mut stmt = conn.prepare(
            "SELECT id, data, time_created FROM message WHERE session_id = ? ORDER BY sequence, time_created, id",
        )?;
        let raw_messages: Vec<RawMessageRow> = stmt
            .query_map([&session_id], |row| {
                Ok(RawMessageRow {
                    id: row.get(0)?,
                    data: row.get(1)?,
                    time_created: row.get(2)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let part_stats = read_part_stats(conn, &session_id)?;

        let mut text_message_count: i64 = 0;
        let mut tool_only_message_count: i64 = 0;
        let mut visible: Vec<(usize, usize)> = Vec::new();
        for (row_index, row) in raw_messages.iter().enumerate() {
            let Some(raw_data) = &row.data else {
                continue;
            };
            let Ok(data) = serde_json::from_str::<Value>(raw_data) else {
                continue;
            };
            if !is_visible_message(&data) {
                continue;
            }
            let (has_text, has_tools) = match part_stats.get(&row.id) {
                Some((text, tool)) => (*text > 0, *tool > 0),
                None => (false, false),
            };
            if !has_text && !has_tools {
                continue;
            }
            if has_text {
                text_message_count += 1;
            } else {
                tool_only_message_count += 1;
            }
            if has_text || (include_tools && has_tools) {
                visible.push((row_index, 0));
            }
        }

        let total = visible.len();
        let (start, end, anchor_index): (usize, usize, Option<usize>) = if let Some(message_id) = &message_id {
            if let Some(found) = visible
                .iter()
                .position(|(row_index, _)| raw_messages[*row_index].id == *message_id)
            {
                (
                    found.saturating_sub(context_before),
                    (found + context_after + 1).min(total),
                    Some(found),
                )
            } else {
                let is_known = raw_messages.iter().any(|row| row.id == *message_id);
                if !is_known {
                    return Err(QueryError::Tool(ToolError::new(format!(
                        "消息 {message_id} 不属于会话 {session_id}。"
                    ))));
                }
                let tool_hint = if !include_tools
                    && part_stats.get(message_id).map(|(_, tool)| *tool > 0).unwrap_or(false)
                {
                    "该消息可能仅含工具调用，可尝试 include_tool_calls=true。"
                } else {
                    ""
                };
                return Err(QueryError::Tool(ToolError::new(format!(
                    "消息 {message_id} 不在当前渲染的可见消息中（可能是隐藏/合成消息、时间线事件或仅含附件的消息）。{tool_hint}"
                ))));
            }
        } else {
            let start = offset.min(total);
            (start, (start + limit).min(total), None)
        };

        let slice_indices: Vec<usize> = visible[start..end].iter().map(|(row_index, _)| *row_index).collect();
        let slice_ids: Vec<String> = slice_indices.iter().map(|idx| raw_messages[*idx].id.clone()).collect();
        let parts_by_message = read_parts_for_messages(conn, &slice_ids)?;
        let options = RenderOptions {
            include_tools,
            include_output: include_tool_output,
            max_tool_output_chars,
            max_message_chars,
        };
        let mut rendered: Vec<Value> = Vec::new();
        let mut used_chars: usize = 0;
        for (offset_in_slice, row_index) in slice_indices.iter().enumerate() {
            let row = &raw_messages[*row_index];
            let data: Value = serde_json::from_str(row.data.as_deref().unwrap_or("null")).unwrap_or(Value::Null);
            let empty = Vec::new();
            let parts = parts_by_message.get(&row.id).unwrap_or(&empty);
            let message = render_message(start + offset_in_slice, &row.id, &data, row.time_created, parts, &options);
            let mut size = message
                .get("text")
                .and_then(Value::as_str)
                .map(utf16_len)
                .unwrap_or(0);
            if let Some(tools) = message.get("tools") {
                size += utf16_len(&serde_json::to_string(tools).unwrap_or_default());
            }
            if !rendered.is_empty() && used_chars + size > 100_000 {
                break;
            }
            rendered.push(Value::Object(message));
            used_chars += size;
        }

        let consumed = rendered.len();
        let has_more = start + consumed < total;
        let task_row = read_task_meta(&session_id);
        let meta = build_session_meta(
            &session,
            task_row.as_ref(),
            raw_messages.len(),
            text_message_count,
            tool_only_message_count,
        );
        let mut payload = Map::new();
        payload.insert("session".into(), meta);
        payload.insert(
            "renderMode".into(),
            Value::String(if include_tools { "text-and-tools" } else { "text-only" }.to_string()),
        );
        payload.insert("total".into(), json!(total));
        payload.insert("offset".into(), json!(start));
        payload.insert("returned".into(), json!(consumed));
        payload.insert("hasMore".into(), json!(has_more));
        if has_more {
            payload.insert("nextOffset".into(), json!(start + consumed));
        }
        if let Some(anchor) = anchor_index {
            payload.insert(
                "anchor".into(),
                json!({ "messageId": message_id.clone().unwrap_or_default(), "index": anchor }),
            );
        }
        payload.insert("messages".into(), Value::Array(rendered));
        Ok(Value::Object(payload))
    })
}

// 用于 Option 查询的辅助 trait（避免额外依赖）
trait OptionalExt<T> {
    fn optional(self) -> rusqlite::Result<Option<T>>;
}
impl<T> OptionalExt<T> for rusqlite::Result<T> {
    fn optional(self) -> rusqlite::Result<Option<T>> {
        match self {
            Ok(value) => Ok(Some(value)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(error) => Err(error),
        }
    }
}

// ── search_messages ──

#[derive(Clone, Copy, PartialEq, Eq)]
enum UnitKind {
    Text,
    Tool,
}

#[derive(Clone)]
struct SearchUnit {
    kind: UnitKind,
    text: String,
    tool: String,
    status: String,
    part_index: usize,
    field: String,
    unit_id: usize,
}

struct SearchEntry {
    message_id: String,
    role: Value,
    timestamp: Value,
    units: Vec<SearchUnit>,
}

struct UnitHit {
    unit_index: usize,
    match_count: usize,
    matches: Vec<(usize, usize)>,
}

struct MatchedMessage {
    entry_index: usize,
    position: usize,
    match_count: usize,
    capped: bool,
    unit_hits: Vec<UnitHit>,
}

fn collect_input_strings(value: &Value, out: &mut Vec<String>, depth: usize) {
    if depth > 6 || out.len() >= 2000 {
        return;
    }
    match value {
        Value::String(text) => {
            if !text.is_empty() {
                out.push(text.clone());
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_input_strings(item, out, depth + 1);
                if out.len() >= 2000 {
                    break;
                }
            }
        }
        Value::Object(map) => {
            for item in map.values() {
                collect_input_strings(item, out, depth + 1);
                if out.len() >= 2000 {
                    break;
                }
            }
        }
        _ => {}
    }
}

fn flatten_tool_input(input: Option<&Value>) -> String {
    let Some(input) = input else {
        return String::new();
    };
    if input.is_null() {
        return String::new();
    }
    if let Value::String(text) = input {
        return text.clone();
    }
    let mut parts = Vec::new();
    collect_input_strings(input, &mut parts, 0);
    parts.join("\n")
}

fn tool_field_label(field: &str) -> &'static str {
    match field {
        "tool" => "tool name",
        "input" => "input",
        _ => "output",
    }
}

fn load_visible_search_units(
    conn: &Connection,
    session_id: &str,
    include_text: bool,
    include_tools: bool,
) -> Result<Vec<SearchEntry>, QueryError> {
    let exists = conn
        .query_row("SELECT id FROM session WHERE id = ?", [session_id], |row| {
            row.get::<_, String>(0)
        })
        .optional()?;
    if exists.is_none() {
        return Err(QueryError::Tool(ToolError::new(format!(
            "未找到会话 {session_id}。{}",
            similar_session_hint(conn, session_id)
        ))));
    }

    let mut message_stmt = conn.prepare(
        "SELECT id, data, time_created FROM message WHERE session_id = ? ORDER BY sequence, time_created, id",
    )?;
    let message_rows: Vec<(String, Option<String>, Option<i64>)> = message_stmt
        .query_map([session_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<Result<Vec<_>, _>>()?;

    struct VisibleInfo {
        role: Value,
        timestamp: Value,
    }
    let mut visible_info: HashMap<String, VisibleInfo> = HashMap::new();
    for (id, data_opt, time_created) in &message_rows {
        let Some(raw) = data_opt else {
            continue;
        };
        let Ok(data) = serde_json::from_str::<Value>(raw) else {
            continue;
        };
        if !is_visible_message(&data) {
            continue;
        }
        let role = data
            .get("role")
            .filter(|value| !value.is_null())
            .cloned()
            .unwrap_or_else(|| Value::String("unknown".to_string()));
        let timestamp = message_timestamp(&data, *time_created);
        visible_info.insert(
            id.clone(),
            VisibleInfo {
                role,
                timestamp,
            },
        );
    }

    let type_filter = if include_tools { "'text', 'tool'" } else { "'text'" };
    let part_sql = format!(
        "SELECT message_id, data FROM part WHERE session_id = ? AND (CASE WHEN json_valid(data) THEN json_extract(data, '$.type') END) IN ({type_filter}) ORDER BY message_id, sequence, time_created, id"
    );
    let mut part_stmt = conn.prepare(&part_sql)?;
    let mut parts_by_message: HashMap<String, Vec<String>> = HashMap::new();
    let mut rows = part_stmt.query([session_id])?;
    while let Some(row) = rows.next()? {
        let message_id: String = row.get(0)?;
        if !visible_info.contains_key(&message_id) {
            continue;
        }
        let data: Option<String> = row.get(1)?;
        if let Some(data) = data {
            parts_by_message.entry(message_id).or_default().push(data);
        }
    }

    let mut entries = Vec::new();
    for (message_id, _data, _time) in &message_rows {
        let Some(info) = visible_info.get(message_id) else {
            continue;
        };
        let Some(raw_parts) = parts_by_message.get(message_id) else {
            continue;
        };
        if raw_parts.is_empty() {
            continue;
        }
        let mut text_parts: Vec<String> = Vec::new();
        let mut units: Vec<SearchUnit> = Vec::new();
        let mut tool_part_index = 0usize;
        for raw in raw_parts {
            let Ok(part) = serde_json::from_str::<Value>(raw) else {
                continue;
            };
            let Some(obj) = part.as_object() else {
                continue;
            };
            let part_type = obj.get("type").and_then(Value::as_str);
            if part_type == Some("text") {
                if let Some(Value::String(text)) = obj.get("text") {
                    if include_text {
                        text_parts.push(text.clone());
                    }
                }
                continue;
            }
            if part_type == Some("tool") && include_tools {
                let state = obj
                    .get("state")
                    .filter(|value| value.is_object())
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let tool = obj
                    .get("tool")
                    .and_then(Value::as_str)
                    .filter(|value| !value.is_empty())
                    .unwrap_or("unknown")
                    .to_string();
                let status = state
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
                    .to_string();
                units.push(SearchUnit {
                    kind: UnitKind::Tool,
                    text: tool.clone(),
                    tool: tool.clone(),
                    status: status.clone(),
                    part_index: tool_part_index,
                    field: "tool".to_string(),
                    unit_id: 0,
                });
                let input_text = flatten_tool_input(state.get("input"));
                if !input_text.is_empty() {
                    units.push(SearchUnit {
                        kind: UnitKind::Tool,
                        text: input_text,
                        tool: tool.clone(),
                        status: status.clone(),
                        part_index: tool_part_index,
                        field: "input".to_string(),
                        unit_id: 0,
                    });
                }
                let output_text = extract_tool_output(&state);
                if !output_text.is_empty() {
                    units.push(SearchUnit {
                        kind: UnitKind::Tool,
                        text: output_text,
                        tool,
                        status,
                        part_index: tool_part_index,
                        field: "output".to_string(),
                        unit_id: 0,
                    });
                }
                tool_part_index += 1;
            }
        }
        if include_text && !text_parts.is_empty() {
            units.insert(
                0,
                SearchUnit {
                    kind: UnitKind::Text,
                    text: text_parts.join("\n"),
                    tool: String::new(),
                    status: String::new(),
                    part_index: 0,
                    field: String::new(),
                    unit_id: 0,
                },
            );
        }
        if units.is_empty() {
            continue;
        }
        entries.push(SearchEntry {
            message_id: message_id.clone(),
            role: info.role.clone(),
            timestamp: info.timestamp.clone(),
            units,
        });
    }
    Ok(entries)
}

fn collect_matched_tools(entry: &SearchEntry, unit_hits: &[UnitHit]) -> Vec<Value> {
    struct PartAgg {
        part_index: usize,
        tool: String,
        status: String,
        matched_fields: Vec<String>,
        match_count: usize,
    }
    let mut agg_list: Vec<PartAgg> = Vec::new();
    for hit in unit_hits {
        let Some(unit) = entry.units.get(hit.unit_index) else {
            continue;
        };
        if unit.kind != UnitKind::Tool || hit.match_count == 0 {
            continue;
        }
        let existing = agg_list.iter_mut().find(|agg| agg.part_index == unit.part_index);
        match existing {
            Some(agg) => {
                if !agg.matched_fields.contains(&unit.field) {
                    agg.matched_fields.push(unit.field.clone());
                }
                agg.match_count += hit.match_count;
            }
            None => agg_list.push(PartAgg {
                part_index: unit.part_index,
                tool: unit.tool.clone(),
                status: unit.status.clone(),
                matched_fields: vec![unit.field.clone()],
                match_count: hit.match_count,
            }),
        }
    }
    agg_list
        .into_iter()
        .map(|agg| {
            json!({
                "tool": agg.tool,
                "status": agg.status,
                "matchedFields": agg.matched_fields,
                "matchCount": agg.match_count,
            })
        })
        .collect()
}

fn gather_snippets(
    entry: &SearchEntry,
    unit_hits: &[UnitHit],
    max_snippets: usize,
    regex: bool,
    tokens: &[String],
) -> Vec<String> {
    let mut snippets: Vec<String> = Vec::new();
    for hit in unit_hits {
        if snippets.len() >= max_snippets {
            break;
        }
        let Some(unit) = entry.units.get(hit.unit_index) else {
            continue;
        };
        let remaining = max_snippets - snippets.len();
        let built = if regex {
            build_snippets_from_matches(&unit.text, &hit.matches, remaining, 130)
        } else {
            build_snippets(&unit.text, tokens, remaining, 130)
        };
        let prefix = if unit.kind == UnitKind::Tool {
            format!("[{} {}] ", unit.tool, tool_field_label(&unit.field))
        } else {
            String::new()
        };
        for snippet in built {
            if snippets.len() >= max_snippets {
                break;
            }
            snippets.push(format!("{prefix}{snippet}"));
        }
    }
    snippets
}

fn build_match_json(
    entry: &SearchEntry,
    item: &MatchedMessage,
    snippet_count: usize,
    regex: bool,
    tokens: &[String],
) -> Value {
    let mut result = Map::new();
    result.insert("messageId".into(), Value::String(entry.message_id.clone()));
    result.insert("role".into(), entry.role.clone());
    result.insert("timestamp".into(), entry.timestamp.clone());
    result.insert("matchCount".into(), json!(item.match_count));
    if regex && item.capped {
        result.insert("matchCountCapped".into(), Value::Bool(true));
    }
    let snippets = if snippet_count > 0 {
        gather_snippets(entry, &item.unit_hits, snippet_count, regex, tokens)
    } else {
        Vec::new()
    };
    result.insert("snippets".into(), json!(snippets));
    let tools = collect_matched_tools(entry, &item.unit_hits);
    if !tools.is_empty() {
        result.insert("matchedTools".into(), Value::Array(tools));
    }
    Value::Object(result)
}

pub fn search_messages(raw: Value) -> Result<Value, ToolError> {
    let args = parse_args(
        raw,
        &["session_id", "query", "regex", "flags", "scope", "limit", "snippets"],
    )?;
    let session_id = string_arg(&args, "session_id", true, 200)?
        .ok_or_else(|| ToolError::new("缺少必填参数 session_id"))?;
    let regex_mode = bool_arg(&args, "regex", false)?;
    let scope = search_scope_arg(args.get("scope"))?;
    let max_query_len = if regex_mode { 100_000 } else { 500 };
    let query = string_arg(&args, "query", true, max_query_len)?
        .ok_or_else(|| ToolError::new("缺少必填参数 query"))?;
    let limit = int_arg(&args, "limit", 10, 1, 50)? as usize;
    let snippet_count = int_arg(&args, "snippets", 2, 0, 5)? as usize;
    let flags_provided = match args.get("flags") {
        None | Some(Value::Null) => false,
        Some(Value::String(text)) => !js_trim(text).is_empty(),
        Some(_) => true,
    };
    if !regex_mode && flags_provided {
        return Err(ToolError::new(
            "参数 flags 仅用于正则模式；如需按正则检索请同时传 regex=true，否则请移除 flags。",
        ));
    }
    let flags = if regex_mode {
        normalize_regex_flags(args.get("flags"))?
    } else {
        String::new()
    };
    if regex_mode {
        validate_regex(&query, &flags)?;
    }

    let entries = with_cli_db(|conn| {
        load_visible_search_units(
            conn,
            &session_id,
            scope != "tools",
            scope != "text",
        )
    })?;

    if !regex_mode {
        let tokens = split_tokens(&query)?;
        if tokens.is_empty() {
            return Err(ToolError::new("参数 query 不能为空"));
        }
        let token_lowers: Vec<String> = tokens.iter().map(|token| token.to_lowercase()).collect();
        let mut matched: Vec<MatchedMessage> = Vec::new();
        for (position, entry) in entries.iter().enumerate() {
            let lowers: Vec<String> = entry.units.iter().map(|unit| unit.text.to_lowercase()).collect();
            let mut counts = vec![0usize; entry.units.len()];
            let mut all_matched = true;
            for token in &token_lowers {
                let mut token_total = 0usize;
                for (index, lower) in lowers.iter().enumerate() {
                    let count = count_occurrences(lower, token, 500);
                    if count > 0 {
                        counts[index] += count;
                        token_total += count;
                    }
                }
                if token_total == 0 {
                    all_matched = false;
                    break;
                }
            }
            if !all_matched {
                continue;
            }
            let unit_hits: Vec<UnitHit> = counts
                .iter()
                .enumerate()
                .filter(|(_, count)| **count > 0)
                .map(|(index, count)| UnitHit {
                    unit_index: index,
                    match_count: *count,
                    matches: Vec::new(),
                })
                .collect();
            let match_count: usize = unit_hits.iter().map(|hit| hit.match_count).sum();
            if match_count == 0 {
                continue;
            }
            matched.push(MatchedMessage {
                entry_index: position,
                position,
                match_count,
                capped: false,
                unit_hits,
            });
        }
        matched.sort_by(|a, b| {
            b.match_count
                .cmp(&a.match_count)
                .then(a.position.cmp(&b.position))
        });
        let total_matched = matched.len();
        let selected: Vec<MatchedMessage> = matched.into_iter().take(limit).collect();
        let matches: Vec<Value> = selected
            .iter()
            .map(|item| {
                build_match_json(
                    &entries[item.entry_index],
                    item,
                    snippet_count,
                    false,
                    &token_lowers,
                )
            })
            .collect();
        return Ok(json!({
            "sessionId": session_id,
            "query": query,
            "tokens": tokens,
            "regex": false,
            "scope": scope,
            "totalMatched": total_matched,
            "returned": matches.len(),
            "matches": matches,
        }));
    }

    // 正则模式：扁平化全部检索单元，交给独立进程扫描
    let mut entries = entries;
    let mut flat_units: Vec<(usize, String)> = Vec::new();
    let mut next_unit_id = 1usize;
    for entry in entries.iter_mut() {
        for unit in entry.units.iter_mut() {
            unit.unit_id = next_unit_id;
            flat_units.push((next_unit_id, unit.text.clone()));
            next_unit_id += 1;
        }
    }
    let scan = if flat_units.is_empty() {
        HashMap::new()
    } else {
        run_regex_scan(&query, &flags, flat_units)?
    };

    let mut matched: Vec<MatchedMessage> = Vec::new();
    for (position, entry) in entries.iter().enumerate() {
        let mut unit_hits: Vec<UnitHit> = Vec::new();
        let mut match_count = 0usize;
        let mut capped = false;
        for (unit_index, unit) in entry.units.iter().enumerate() {
            let Some(result) = scan.get(&unit.unit_id) else {
                continue;
            };
            if result.matches.is_empty() {
                continue;
            }
            match_count += result.matches.len();
            if result.capped {
                capped = true;
            }
            unit_hits.push(UnitHit {
                unit_index,
                match_count: result.matches.len(),
                matches: result.matches.clone(),
            });
        }
        if unit_hits.is_empty() {
            continue;
        }
        matched.push(MatchedMessage {
            entry_index: position,
            position,
            match_count,
            capped,
            unit_hits,
        });
    }
    matched.sort_by(|a, b| {
        b.match_count
            .cmp(&a.match_count)
            .then(a.position.cmp(&b.position))
    });
    let total_matched = matched.len();
    let selected: Vec<MatchedMessage> = matched.into_iter().take(limit).collect();
    let matches: Vec<Value> = selected
        .iter()
        .map(|item| {
            build_match_json(
                &entries[item.entry_index],
                item,
                snippet_count,
                true,
                &[],
            )
        })
        .collect();
    Ok(json!({
        "sessionId": session_id,
        "query": query,
        "regex": true,
        "flags": flags,
        "scope": scope,
        "totalMatched": total_matched,
        "returned": matches.len(),
        "matches": matches,
    }))
}

pub fn list_workspaces(raw: Value) -> Result<Value, ToolError> {
    let args = parse_args(raw, &["limit"])?;
    let limit = int_arg(&args, "limit", 30, 1, 200)?;
    with_tasks_index(|conn| -> Result<Value, QueryError> {
        let mut stmt = conn.prepare(
            "SELECT workspace_path AS workspace,
                    COUNT(*) AS sessions,
                    SUM(CASE WHEN archived = 0 THEN 1 ELSE 0 END) AS active,
                    MAX(updated_at) AS last_updated
             FROM tasks
             WHERE deleted = 0 AND (title <> '' OR searchable_text <> '')
             GROUP BY workspace_path
             ORDER BY last_updated DESC
             LIMIT ?",
        )?;
        let rows: Vec<(Option<String>, i64, Option<i64>, Option<i64>)> = stmt
            .query_map([limit], |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let workspaces: Vec<Value> = rows
            .into_iter()
            .map(|(workspace, sessions, active, last_updated)| {
                json!({
                    "workspace": workspace.map(Value::String).unwrap_or(Value::Null),
                    "sessions": sessions,
                    "active": active.unwrap_or(0),
                    "lastUpdatedAt": iso_json(last_updated),
                })
            })
            .collect();
        Ok(json!({
            "returned": workspaces.len(),
            "workspaces": workspaces,
        }))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visibility_rules_match_compact_contract() {
        let user = json!({"role": "user"});
        assert!(is_visible_message(&user));
        assert!(is_visible_message(&json!({"role": "assistant"})));
        assert!(!is_visible_message(&json!({"role": "system"})));
        assert!(!is_visible_message(&json!({"role": "user", "synthetic": true})));
        assert!(!is_visible_message(&json!({"role": "user", "visibility": "model-only"})));
        assert!(!is_visible_message(&json!({"role": "user", "semantics": {"uiVisibility": "hidden"}})));
        assert!(is_visible_message(&json!({"role": "system", "semantics": {"transcriptVisibility": "visible"}})));
    }

    #[test]
    fn tool_definitions_expose_six_unique_tools() {
        let defs = crate::tool_defs();
        let names: Vec<&str> = defs.iter().map(|tool| tool.name).collect();
        assert_eq!(
            names,
            vec![
                "search_sessions",
                "list_sessions",
                "get_session",
                "search_messages",
                "recall_task_context",
                "list_workspaces"
            ]
        );
        let mut unique = names.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), names.len());
        for tool in &defs {
            assert_eq!(tool.input_schema["type"], "object");
            assert!(!tool.description.is_empty());
        }
    }

    #[test]
    fn tool_input_summaries_keep_key_order_and_todos_count() {
        let input = json!({"pattern": "SSE", "path": "src", "todos": [{}, {}]});
        assert_eq!(flatten_tool_input(Some(&input)), "SSE\nsrc");
        assert!(summarize_tool_input(Some(&input)).contains("todos: 2 项"));
        assert_eq!(summarize_tool_input(Some(&json!("  a   b  "))), "a b");
    }
}
