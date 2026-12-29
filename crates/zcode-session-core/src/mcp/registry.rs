//! MCP 工具注册表：把工具 schema（defs）与各 handler 绑定成 Tool 列表。

use serde_json::json;
use zcode_mcp_core::Tool;

use crate::mcp::defs::*;
use crate::mcp::recall_tool::recall_task_context;
use crate::mcp::session_query::{list_sessions, list_workspaces, search_sessions};
use crate::mcp::session_read::{get_message, get_session, search_messages};

pub fn tool_defs() -> Vec<Tool> {
    vec![
        Tool {
            name: "search_sessions",
            description: SEARCH_SESSIONS_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "搜索关键词。多个词用空格分隔且需全部命中；中文按完整子串匹配，英文不区分大小写。"
                    },
                    "workspace": {
                        "type": "string",
                        "description": "可选：按工作区路径过滤（不区分大小写的子串匹配，可传项目目录名或完整路径）。"
                    },
                    "updated_after": {
                        "type": "string",
                        "description": "可选：只返回该时间之后更新过的会话。ISO 8601（如 2026-12-01 或 2026-12-01T00:00:00Z）或毫秒时间戳。"
                    },
                    "updated_before": {
                        "type": "string",
                        "description": "可选：只返回该时间之前更新过的会话。格式同 updated_after。"
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 50,
                        "default": 10,
                        "description": "最多返回的会话数，默认 10，最大 50。"
                    },
                    "snippets": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": 6,
                        "default": 3,
                        "description": "每个会话最多返回的上下文片段数，默认 3；0 表示不返回片段。"
                    }
                },
                "required": ["query"]
            }),
            handler: search_sessions,
        },
        Tool {
            name: "list_sessions",
            description: LIST_SESSIONS_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "workspace": {
                        "type": "string",
                        "description": "可选：按工作区路径过滤（不区分大小写的子串匹配）。"
                    },
                    "query": {
                        "type": "string",
                        "description": "可选：只在会话标题中做子串过滤；全文检索请用 search_sessions。"
                    },
                    "updated_after": {
                        "type": "string",
                        "description": "可选：只列出该时间之后更新过的会话（ISO 8601 或毫秒时间戳）。"
                    },
                    "updated_before": {
                        "type": "string",
                        "description": "可选：只列出该时间之前更新过的会话（ISO 8601 或毫秒时间戳）。"
                    },
                    "include_archived": {
                        "type": "boolean",
                        "default": true,
                        "description": "是否包含已归档会话，默认 true。"
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 100,
                        "default": 20,
                        "description": "最多返回的会话数，默认 20，最大 100。"
                    }
                }
            }),
            handler: list_sessions,
        },
        Tool {
            name: "get_session",
            description: GET_SESSION_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "session_id": {
                        "type": "string",
                        "description": "会话 ID（sess_ 开头），可由 search_sessions / list_sessions 获得。"
                    },
                    "offset": {
                        "type": "integer",
                        "minimum": 0,
                        "default": 0,
                        "description": "分页起始位置（当前渲染模式下的可见消息序号：默认模式只计文本消息；include_tool_calls 或 include_tool_output 为 true 时仅含工具调用的消息也占序号），默认 0。"
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 100,
                        "default": 20,
                        "description": "每次返回的消息条数，默认 20，最大 100（按当前渲染模式计数）。若返回文本超过大小预算会提前结束，此时 hasMore=true 并给出 nextOffset 供续读。"
                    },
                    "message_id": {
                        "type": "string",
                        "description": "可选：锚定消息 ID（如 search_messages 的结果）。提供时忽略 offset/limit，返回该消息及 context_before/context_after 范围内的前后文。若该消息仅含工具调用，需同时开启 include_tool_calls=true。"
                    },
                    "context_before": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": 20,
                        "default": 2,
                        "description": "配合 message_id：返回锚点消息之前的消息条数，默认 2。"
                    },
                    "context_after": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": 20,
                        "default": 2,
                        "description": "配合 message_id：返回锚点消息之后的消息条数，默认 2。"
                    },
                    "include_tool_calls": {
                        "type": "boolean",
                        "default": false,
                        "description": "是否包含工具调用摘要（工具名、状态、输入摘要），默认 false。开启后仅含工具调用的助手消息也会计入 total 与分页序号；这些消息的数量由 session.toolOnlyMessageCount 给出。"
                    },
                    "include_tool_output": {
                        "type": "boolean",
                        "default": false,
                        "description": "是否包含工具输出（自动包含工具调用），默认 false；输出按 max_tool_output_chars 截断。开启后 total 同样包含仅含工具调用的消息。"
                    },
                    "max_tool_output_chars": {
                        "type": "integer",
                        "minimum": 50,
                        "maximum": 5000,
                        "default": 600,
                        "description": "单条工具输出最多返回的字符数，默认 600。"
                    },
                    "max_message_chars": {
                        "type": "integer",
                        "minimum": 200,
                        "maximum": 200000,
                        "default": 12000,
                        "description": "单条消息文本最多返回的字符数，默认 12000；超出会截断并提示。若需单条消息完整正文，请用 get_message。"
                    }
                },
                "required": ["session_id"]
            }),
            handler: get_session,
        },
        Tool {
            name: "get_message",
            description: GET_MESSAGE_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "message_id": {
                        "type": "string",
                        "description": "要读取的消息 ID（全局唯一，如 search_messages / get_session / recall_task_context 返回的 messageId）。"
                    },
                    "session_id": {
                        "type": "string",
                        "description": "可选：会话 ID；传入时校验该消息确实属于此会话。"
                    }
                },
                "required": ["message_id"]
            }),
            handler: get_message,
        },
        Tool {
            name: "search_messages",
            description: SEARCH_MESSAGES_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "session_id": {
                        "type": "string",
                        "description": "要检索的会话 ID（sess_ 开头）。"
                    },
                    "query": {
                        "type": "string",
                        "description": "搜索关键词（默认模式：多个词用空格分隔且需全部出现在同一条消息的检索范围内）或 JavaScript 正则表达式源码（regex=true 时；不要带两侧斜杠，如 file\\d+\\.ts）。"
                    },
                    "regex": {
                        "type": "boolean",
                        "default": false,
                        "description": "是否按 JavaScript 正则表达式匹配 query，默认 false（关键词模式）。正则仅在所选 scope 的该会话内容内匹配，不检索思考过程。"
                    },
                    "flags": {
                        "type": "string",
                        "default": "",
                        "description": "仅正则模式使用：JavaScript 正则标志，可选 i、m、s、u、v 的任意组合（如 \"i\" 忽略大小写、\"im\" 多行且忽略大小写）；默认区分大小写。g 由工具内部处理，无需传入。"
                    },
                    "scope": {
                        "type": "string",
                        "enum": ["text", "tools", "all"],
                        "default": "text",
                        "description": "检索范围：text 仅用户/助手可见正文（默认）；tools 仅工具调用内容（工具名称、输入中的字符串值、输出/错误）；all 两者都检索。工具内容不包含思考过程。"
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 50,
                        "default": 10,
                        "description": "最多返回的命中消息数，默认 10。"
                    },
                    "snippets": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": 5,
                        "default": 2,
                        "description": "每条消息最多返回的上下文片段数，默认 2；工具命中的片段带 [工具 字段] 前缀。"
                    }
                },
                "required": ["session_id", "query"]
            }),
            handler: search_messages,
        },
        Tool {
            name: "recall_task_context",
            description: RECALL_TASK_CONTEXT_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_path": {
                        "type": "string",
                        "description": "当前项目目录的绝对路径（支持 ~ 开头），必须是已存在的目录。若位于 Git 仓库内会按最近的仓库根目录匹配该项目的历史会话；普通目录按该目录本身精确匹配。"
                    },
                    "task_text": {
                        "type": "string",
                        "description": "可选：当前任务或用户本次要求，尽量原样传入。省略、留空或仅说“继续”时，会从最近一条会话的近期发言推断检索词（最多 50000 字符）。"
                    },
                    "session_ids": {
                        "type": "array",
                        "items": { "type": "string" },
                        "maxItems": 20,
                        "description": "可选：显式指定一个或多个会话 ID（来自 list_candidates=true 或 list_sessions），只在这些会话中召回；最多 20 个。不能与 list_candidates=true 同时使用；归档会话仍需 include_archived=true 才会入选。"
                    },
                    "list_candidates": {
                        "type": "boolean",
                        "default": false,
                        "description": "可选：true 时只列出当前项目匹配到的候选会话（含最近一条用户发言的 preview），不返回原话片段；最多返回 limit 条，超出时 warnings 会提示截断。"
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 200,
                        "default": 14,
                        "description": "最多返回的原话片段数（list_candidates=true 时为候选会话数），默认 14，最大 200。"
                    },
                    "include_archived": {
                        "type": "boolean",
                        "default": false,
                        "description": "是否把已归档会话纳入候选，默认 false（注意与 list_sessions 默认包含归档不同）。"
                    },
                    "exclude_session_id": {
                        "type": "string",
                        "description": "可选：要跳过的会话 ID（例如当前会话）。服务进程环境变量 ZCODE_SESSION_ID 指向的会话也会自动排除，但 ZCode 宿主启动插件 MCP 时通常不注入该变量；当前会话 ID 可在宿主 Bash 工具中读取后显式传入。"
                    },
                    "include_handoff": {
                        "type": "boolean",
                        "default": true,
                        "description": "是否读取项目根目录下的 .handoff/latest.md 并通过 handoff 字段返回（文件最多 32KB；handoff.text 最多 6400 字符，超出时截断并置 truncated=true，同时在 warnings 中提示；文件超过 32KB 或无法读取则忽略并在 warnings 中提示；显式传入 session_ids 时不读取），默认 true。"
                    }
                },
                "required": ["project_path"]
            }),
            handler: recall_task_context,
        },
        Tool {
            name: "list_workspaces",
            description: LIST_WORKSPACES_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 200,
                        "default": 30,
                        "description": "最多返回的工作区数，默认 30，最大 200。"
                    }
                }
            }),
            handler: list_workspaces,
        },
    ]
}


    #[test]
    fn tool_definitions_expose_seven_unique_tools() {
        let defs = crate::tool_defs();
        let names: Vec<&str> = defs.iter().map(|tool| tool.name).collect();
        assert_eq!(
            names,
            vec![
                "search_sessions",
                "list_sessions",
                "get_session",
                "get_message",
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

