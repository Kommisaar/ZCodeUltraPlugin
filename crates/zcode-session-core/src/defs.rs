//! MCP 工具定义、描述文案与服务说明（与 Node 版保持逐字一致）。

use serde_json::json;
use zcode_mcp_core::Tool;

use crate::tools_recall::recall_task_context;
use crate::tools_search::{
    get_session, list_sessions, list_workspaces, search_messages, search_sessions,
};

pub const SERVER_NAME: &str = "zcode-session-context";
pub const SERVER_VERSION: &str = "0.6.3";

pub const SERVER_INSTRUCTIONS: &str = "ZCode 历史会话检索与任务续接（只读）。数据来自当前用户本机 ~/.zcode 下的任务索引与会话库。\n推荐流程：先用 search_sessions（关键词）或 list_sessions（最近会话）定位会话，再用 get_session 读取对话内容；在已知会话内定位具体消息用 search_messages（支持关键词或 regex=true 的 JavaScript 正则；scope=text 搜可见正文（默认），scope=tools 搜工具调用内容，scope=all 两者都搜；仅限该会话内），再用 get_session 的 message_id 参数读取该消息的前后文。\n续接历史任务、恢复中断任务或查找用户改过/撤回过的要求时，用 recall_task_context（project_path 传当前项目绝对路径，task_text 尽量原样传用户当前要求；仅检索该项目历史会话中的用户原话，附 relevant/revision/recent 候选片段）；它只提供候选证据，不判定最终有效需求，需结合原话上下文与项目实际状态核实，并用 messageId 交给 get_session 回查完整上下文。\n检索范围：search_sessions 覆盖会话标题与可见正文；search_messages 的 text 范围覆盖用户/助手的可见正文，tools 范围覆盖工具调用的名称、输入与输出/错误，均不含思考过程与隐藏/合成消息；recall_task_context 只覆盖用户可见发言。关键词模式为不区分英文大小写的纯文本子串，多个关键词（空格分隔）需全部命中；正则模式按 JavaScript RegExp 语法，可用 flags 指定 i/m/s/u/v（默认区分大小写）。\nget_session 的 session.textMessageCount 与 session.toolOnlyMessageCount 为与参数无关的分类计数；total 是当前渲染模式（renderMode）下的消息数。\n所有工具均为只读，不会修改任何会话数据；时间参数接受 ISO 8601 字符串或毫秒时间戳，返回时间为 ISO 8601（UTC）。";

const SEARCH_SESSIONS_DESCRIPTION: &str =
    "在 ZCode 历史会话中按关键词检索，匹配会话标题与用户/助手可见文本。多个关键词用空格分隔时要求全部命中；返回会话元数据、匹配次数与上下文片段。结果中的 matchScope 标明命中位置：title（仅标题命中，此时 textMatched=false、matchCount=0、snippets 为空）、text（仅正文命中）、title_and_text（两者都命中）。适合回答“之前在哪里聊过某个话题”。";

const LIST_SESSIONS_DESCRIPTION: &str =
    "按最近更新时间倒序列出 ZCode 历史会话（默认包含归档会话），可按工作区、更新时间范围与标题关键词过滤。适合浏览某个项目最近的会话或发现会话 ID。";

const GET_SESSION_DESCRIPTION: &str =
    "读取指定 ZCode 历史会话的对话记录：默认只含用户与助手的可见文本；可选包含工具调用摘要/输出。支持 offset/limit 分页，或传 message_id 读取该消息及前后文。响应中的 session.textMessageCount 与 session.toolOnlyMessageCount 是与参数无关的分类计数；total 为当前渲染模式（renderMode）下的消息数：默认模式（text-only）只计文本消息，include_tool_calls/include_tool_output 时（text-and-tools）还会把仅含工具调用的消息计入 total 与序号。";

const SEARCH_MESSAGES_DESCRIPTION: &str =
    "在指定 ZCode 会话内部检索消息（仅在单条会话内检索，不跨会话扫描）：默认按空格分隔的关键词（需全部出现在同一条消息的检索范围内），设置 regex=true 时把 query 作为 JavaScript 正则表达式匹配。scope 决定检索范围：text（默认，用户/助手可见正文）、tools（工具调用的名称、输入字符串值、输出/错误）、all（两者）。返回命中的消息 ID、角色、时间与上下文片段；工具命中时附带 matchedTools（每项含 tool、status、matchedFields（取值为 tool / input / output，其中 output 也包含错误文本）、matchCount），片段带 [工具 字段] 前缀。可把返回的 messageId 作为 get_session 的 message_id 参数读取前后文（查看工具输出需 include_tool_output=true）。";

const RECALL_TASK_CONTEXT_DESCRIPTION: &str =
    "面向任务续接的召回工具：在指定项目目录的 ZCode 历史会话中，只对用户可见发言做离线 BM25 检索，并补充命中变更/撤回词的原话与最近几轮发言。返回 quotes（每条含 sessionId、messageId、轮次 turn、时间 time、reason（relevant 相关命中 / revision 命中变更或撤回词 / recent 近期发言）、partial、text），用于回答“之前定过什么、改过什么、撤回什么要求”；可用 messageId 传给 get_session 查看前后文，partial=true 表示原文被截断。不索引助手回复、工具调用或思考过程；不调用模型判定最终有效需求，结果只是候选证据（revision 只说明命中变更词，不代表已生效，需回看原话与上下文）。会话范围：只匹配 session.directory（或 owner_project_path）属于该项目的会话；Git 仓库按最近仓库根目录及子目录匹配并排除嵌套仓库，普通目录精确匹配；默认排除归档、已删除、子会话与无有效用户发言的会话，可用 include_archived=true 纳入归档。默认读取项目根目录 .handoff/latest.md（显式传 session_ids 时不读；返回 handoff 含 truncated 标志，正文超过 6400 字符时截断）；可用 list_candidates=true 先列候选（含 preview）再决定是否用 session_ids 指定/合并；多会话时默认只取最相关或最近一条。适合“继续上次工作”“恢复中断任务”“之前改过的需求”等场景；一般关键词检索用 search_sessions/search_messages，查看完整对话用 get_session。响应字段：candidates（候选会话数）、inferred、query、sessions、quotes、handoff、warnings。";

const LIST_WORKSPACES_DESCRIPTION: &str =
    "列出 ZCode 历史会话涉及的工作区（项目目录）、会话数量与最近更新时间，便于发现 workspace 过滤条件。";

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
                        "description": "单条消息文本最多返回的字符数，默认 12000；超出会截断并提示。"
                    }
                },
                "required": ["session_id"]
            }),
            handler: get_session,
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

