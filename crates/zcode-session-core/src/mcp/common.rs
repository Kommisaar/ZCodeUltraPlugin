//! MCP handler 共享的 JSON 辅助：可选字符串、ISO 时间与任务元数据映射。

use serde_json::{Map, Value};

use crate::infra::db::TaskRow;
use crate::infra::time::iso_time_opt;

pub(crate) fn opt_string_json(opt: Option<String>) -> Value {
    opt.map(Value::String).unwrap_or(Value::Null)
}

pub(crate) fn iso_json(ms: Option<i64>) -> Value {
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
