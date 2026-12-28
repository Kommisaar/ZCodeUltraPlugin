//! 会话检索类工具：search_sessions / list_sessions / list_workspaces。

use rusqlite::params_from_iter;
use rusqlite::types::Value as SqlValue;
use serde_json::{json, Value};
use zcode_mcp_core::ToolError;

use crate::infra::args::{bool_arg, int_arg, parse_args, parse_time_bound, split_tokens, string_arg};
use crate::infra::db::{
    read_message_counts, row_to_task, with_tasks_index, QueryError, TaskRow, TASK_META_COLUMNS,
};
use crate::infra::paths::normalize_workspace;
use crate::infra::text::{build_snippets, count_occurrences, escape_like};
use crate::mcp::common::{iso_json, task_meta_map};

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
