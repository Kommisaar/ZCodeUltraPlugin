//! SQLite 只读访问与错误翻译。

use rusqlite::{params_from_iter, Connection, ErrorCode, OpenFlags, Row};
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;
use zcode_mcp_core::ToolError;

use crate::infra::paths::{resolve_cli_db_path, resolve_tasks_index_path};

pub const TASKS_INDEX_ENV: &str = "ZCODE_SESSION_CONTEXT_TASKS_INDEX";
pub const CLI_DB_ENV: &str = "ZCODE_SESSION_CONTEXT_CLI_DB";

pub enum QueryError {
    Tool(ToolError),
    Sqlite(rusqlite::Error),
}

impl From<ToolError> for QueryError {
    fn from(error: ToolError) -> Self {
        QueryError::Tool(error)
    }
}

impl From<rusqlite::Error> for QueryError {
    fn from(error: rusqlite::Error) -> Self {
        QueryError::Sqlite(error)
    }
}

pub fn sqlite_hint(error: &rusqlite::Error) -> String {
    let message = error.to_string().to_lowercase();
    let code = match error {
        rusqlite::Error::SqliteFailure(code, _) => Some(code.code),
        _ => None,
    };
    if matches!(code, Some(ErrorCode::DatabaseBusy) | Some(ErrorCode::DatabaseLocked))
        || message.contains("database is locked")
        || message.contains("table is locked")
    {
        return "ZCode 正在写入该数据库，请稍后重试。".to_string();
    }
    if matches!(
        code,
        Some(ErrorCode::DatabaseCorrupt) | Some(ErrorCode::NotADatabase)
    ) || message.contains("malformed")
        || message.contains("not a database")
    {
        return "数据文件可能已损坏或不是有效的 SQLite 数据库；请确认数据目录正确，或让 ZCode 重新生成该文件。"
            .to_string();
    }
    if message.contains("no such table") || message.contains("no such column") {
        return "数据库结构可能与当前插件版本不匹配（ZCode 数据结构已变化）；请更新插件或确认 ZCode 版本。"
            .to_string();
    }
    if matches!(code, Some(ErrorCode::ReadOnly))
        || message.contains("readonly")
        || message.contains("read-only")
    {
        return "数据库为只读或权限不足；请检查文件权限。".to_string();
    }
    if message.contains("unable to open") {
        return "无法打开数据库文件；请确认文件存在且可读，并确认 ZCode 未独占该文件。".to_string();
    }
    "请稍后重试；若问题持续，请检查 ZCode 会话数据是否完整。".to_string()
}

/// 提取 SQLite 的纯错误信息（不附带 SQL 语句和偏移量），与 Node 的 error.message 对齐。
fn sqlite_error_message(error: &rusqlite::Error) -> String {
    match error {
        rusqlite::Error::SqlInputError { msg, .. } => msg.clone(),
        rusqlite::Error::SqliteFailure(_, Some(msg)) => msg.clone(),
        _ => error.to_string(),
    }
}

pub fn describe_sqlite_failure(error: &rusqlite::Error, label: &str) -> String {
    format!(
        "读取“{label}”失败：{}。{}",
        sqlite_error_message(error),
        sqlite_hint(error)
    )
}

fn open_database(path: &Path, label: &str, env_name: &str) -> Result<Connection, ToolError> {
    if !path.exists() {
        return Err(ToolError::new(format!(
            "未找到“{label}”：{}。请确认当前用户下 ZCode 已产生会话数据，或通过环境变量 {env_name} 指定实际路径。",
            path.display()
        )));
    }
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|error| {
            ToolError::new(format!(
                "无法以只读方式打开“{label}”（{}）：{error}。{}",
                path.display(),
                sqlite_hint(&error)
            ))
        })?;
    conn.busy_timeout(Duration::from_millis(3000))
        .map_err(|error| {
            ToolError::new(format!(
                "无法以只读方式打开“{label}”（{}）：{error}。{}",
                path.display(),
                sqlite_hint(&error)
            ))
        })?;
    Ok(conn)
}

pub fn with_database<T>(
    path: &Path,
    label: &str,
    env_name: &str,
    callback: impl FnOnce(&Connection) -> Result<T, QueryError>,
) -> Result<T, ToolError> {
    let conn = open_database(path, label, env_name)?;
    match callback(&conn) {
        Ok(value) => Ok(value),
        Err(QueryError::Tool(error)) => Err(error),
        Err(QueryError::Sqlite(error)) => Err(ToolError::new(describe_sqlite_failure(&error, label))),
    }
}

pub fn with_tasks_index<T>(
    callback: impl FnOnce(&Connection) -> Result<T, QueryError>,
) -> Result<T, ToolError> {
    with_database(
        &resolve_tasks_index_path(),
        "ZCode 任务索引",
        TASKS_INDEX_ENV,
        callback,
    )
}

pub fn with_cli_db<T>(
    callback: impl FnOnce(&Connection) -> Result<T, QueryError>,
) -> Result<T, ToolError> {
    with_database(
        &resolve_cli_db_path(),
        "ZCode 会话数据库",
        CLI_DB_ENV,
        callback,
    )
}

/// 可选打开：失败（文件不存在、锁、结构不兼容）时返回 None，不影响主结果。
pub fn open_optional(path: &Path) -> Option<Connection> {
    if !path.exists() {
        return None;
    }
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    let _ = conn.busy_timeout(Duration::from_millis(3000));
    Some(conn)
}

pub fn placeholders(count: usize) -> String {
    (0..count).map(|_| "?").collect::<Vec<_>>().join(", ")
}

pub fn read_message_counts(session_ids: &[String]) -> HashMap<String, i64> {
    let mut counts = HashMap::new();
    if session_ids.is_empty() {
        return counts;
    }
    let Some(conn) = open_optional(&resolve_cli_db_path()) else {
        return counts;
    };
    let sql = format!(
        "SELECT session_id, COUNT(*) AS count FROM message WHERE session_id IN ({}) GROUP BY session_id",
        placeholders(session_ids.len())
    );
    let result = (|| -> Result<(), rusqlite::Error> {
        let mut stmt = conn.prepare(&sql)?;
        let mut rows = stmt.query(params_from_iter(session_ids.iter()))?;
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            let count: i64 = row.get(1)?;
            counts.insert(id, count);
        }
        Ok(())
    })();
    if result.is_err() {
        return HashMap::new();
    }
    counts
}

#[derive(Clone, Debug)]
pub struct TaskRow {
    pub task_id: String,
    pub title: Option<String>,
    pub workspace_path: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub mode: Option<String>,
    pub task_status: Option<String>,
    pub pinned: Option<i64>,
    pub archived: Option<i64>,
    pub created_at: Option<i64>,
    pub updated_at: Option<i64>,
}

pub const TASK_META_COLUMNS: &str =
    "task_id, title, workspace_path, provider, model, mode, task_status, pinned, archived, created_at, updated_at";

pub fn row_to_task(row: &Row<'_>) -> rusqlite::Result<TaskRow> {
    Ok(TaskRow {
        task_id: row.get(0)?,
        title: row.get(1)?,
        workspace_path: row.get(2)?,
        provider: row.get(3)?,
        model: row.get(4)?,
        mode: row.get(5)?,
        task_status: row.get(6)?,
        pinned: row.get(7)?,
        archived: row.get(8)?,
        created_at: row.get(9)?,
        updated_at: row.get(10)?,
    })
}

pub fn read_task_meta(task_id: &str) -> Option<TaskRow> {
    let conn = open_optional(&resolve_tasks_index_path())?;
    let sql = format!(
        "SELECT {TASK_META_COLUMNS} FROM tasks WHERE task_id = ? ORDER BY deleted ASC, archived ASC LIMIT 1"
    );
    let mut stmt = conn.prepare(&sql).ok()?;
    let mut rows = stmt.query([task_id]).ok()?;
    match rows.next().ok()? {
        Some(row) => row_to_task(row).ok(),
        None => None,
    }
}

pub fn read_task_titles(task_ids: &[String]) -> HashMap<String, String> {
    let mut titles = HashMap::new();
    if task_ids.is_empty() {
        return titles;
    }
    let Some(conn) = open_optional(&resolve_tasks_index_path()) else {
        return titles;
    };
    let sql = format!(
        "SELECT task_id, title FROM tasks WHERE task_id IN ({}) ORDER BY deleted ASC, archived ASC",
        placeholders(task_ids.len())
    );
    let result = (|| -> Result<(), rusqlite::Error> {
        let mut stmt = conn.prepare(&sql)?;
        let mut rows = stmt.query(params_from_iter(task_ids.iter()))?;
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            let title: Option<String> = row.get(1)?;
            let title = title.unwrap_or_default();
            let trimmed = crate::infra::text::js_trim(&title).to_string();
            if !trimmed.is_empty() && !titles.contains_key(&id) {
                titles.insert(id, trimmed);
            }
        }
        Ok(())
    })();
    if result.is_err() {
        return HashMap::new();
    }
    titles
}

pub fn similar_session_hint(conn: &Connection, session_id: &str) -> String {
    let query = (|| -> Result<Option<String>, rusqlite::Error> {
        let pattern = format!("{}%", crate::infra::text::escape_like(session_id));
        let mut stmt = conn.prepare(
            "SELECT id FROM session WHERE id LIKE ? ESCAPE '\\' ORDER BY time_updated DESC LIMIT 5",
        )?;
        let ids: Vec<String> = stmt
            .query_map([pattern], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        if ids.is_empty() {
            Ok(None)
        } else {
            Ok(Some(format!("相近的会话 ID：{}", ids.join(", "))))
        }
    })();
    match query {
        Ok(Some(hint)) => hint,
        _ => "请先用 search_sessions 或 list_sessions 查找以 sess_ 开头的会话 ID。".to_string(),
    }
}
