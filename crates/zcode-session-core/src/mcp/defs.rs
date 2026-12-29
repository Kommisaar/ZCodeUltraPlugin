//! MCP 服务与工具的描述文案（纯数据，不引用 handler）。

pub const SERVER_NAME: &str = "zcode-session-context";
pub const SERVER_VERSION: &str = "0.7.2";

pub const SERVER_INSTRUCTIONS: &str = "ZCode 历史会话检索与任务续接（只读）。数据来自当前用户本机 ~/.zcode 下的任务索引与会话库。\n推荐流程：先用 search_sessions（关键词）或 list_sessions（最近会话）定位会话，再用 get_session 读取对话内容；在已知会话内定位具体消息用 search_messages（支持关键词或 regex=true 的 JavaScript 正则；scope=text 搜可见正文（默认），scope=tools 搜工具调用内容，scope=all 两者都搜；仅限该会话内），再用 get_message 读取消息全文，或用 get_session 的 message_id 参数读取该消息的前后文。\n续接历史任务、恢复中断任务或查找用户改过/撤回过的要求时，用 recall_task_context（project_path 传当前项目绝对路径，task_text 尽量原样传用户当前要求；仅检索该项目历史会话中的用户原话，附 relevant/revision/recent 候选片段）；它只提供候选证据，不判定最终有效需求，需结合原话上下文与项目实际状态核实，并用 messageId 交给 get_message 读取完整原文或用 get_session 回查上下文。\n检索范围：search_sessions 覆盖会话标题与可见正文；search_messages 的 text 范围覆盖用户/助手的可见正文，tools 范围覆盖工具调用的名称、输入与输出/错误，均不含思考过程与隐藏/合成消息；recall_task_context 只覆盖用户可见发言。关键词模式为不区分英文大小写的纯文本子串，多个关键词（空格分隔）需全部命中；正则模式按 JavaScript RegExp 语法，可用 flags 指定 i/m/s/u/v（默认区分大小写）。\nget_session 的 session.textMessageCount 与 session.toolOnlyMessageCount 为与参数无关的分类计数；total 是当前渲染模式（renderMode）下的消息数。\n所有工具均为只读，不会修改任何会话数据；时间参数接受 ISO 8601 字符串或毫秒时间戳，返回时间为 ISO 8601（UTC）。";

pub(crate) const SEARCH_SESSIONS_DESCRIPTION: &str =
    "在 ZCode 历史会话中按关键词检索，匹配会话标题与用户/助手可见文本。多个关键词用空格分隔时要求全部命中；返回会话元数据、匹配次数与上下文片段。结果中的 matchScope 标明命中位置：title（仅标题命中，此时 textMatched=false、matchCount=0、snippets 为空）、text（仅正文命中）、title_and_text（两者都命中）。适合回答“之前在哪里聊过某个话题”。";

pub(crate) const LIST_SESSIONS_DESCRIPTION: &str =
    "按最近更新时间倒序列出 ZCode 历史会话（默认包含归档会话），可按工作区、更新时间范围与标题关键词过滤。适合浏览某个项目最近的会话或发现会话 ID。";

pub(crate) const GET_SESSION_DESCRIPTION: &str =
    "读取指定 ZCode 历史会话的对话记录：默认只含用户与助手的可见文本；可选包含工具调用摘要/输出。支持 offset/limit 分页，或传 message_id 读取该消息及前后文。响应中的 session.textMessageCount 与 session.toolOnlyMessageCount 是与参数无关的分类计数；total 为当前渲染模式（renderMode）下的消息数：默认模式（text-only）只计文本消息，include_tool_calls/include_tool_output 时（text-and-tools）还会把仅含工具调用的消息计入 total 与序号。若只需单条消息的完整正文与工具内容（不截断），用 get_message。";

pub(crate) const GET_MESSAGE_DESCRIPTION: &str =
    "按消息 ID 读取单条 ZCode 历史消息的完整内容：返回消息元数据、完整可见正文，以及该消息中工具调用的完整输入/输出/错误（不生成摘要、不截断）。适用于 search_messages、get_session 或 recall_task_context 只给出片段、摘要或截断内容时查看原文。隐藏/合成消息不可读取；可选传 session_id 校验消息归属。";

pub(crate) const SEARCH_MESSAGES_DESCRIPTION: &str =
    "在指定 ZCode 会话内部检索消息（仅在单条会话内检索，不跨会话扫描）：默认按空格分隔的关键词（需全部出现在同一条消息的检索范围内），设置 regex=true 时把 query 作为 JavaScript 正则表达式匹配。scope 决定检索范围：text（默认，用户/助手可见正文）、tools（工具调用的名称、输入字符串值、输出/错误）、all（两者）。返回命中的消息 ID、角色、时间与上下文片段；工具命中时附带 matchedTools（每项含 tool、status、matchedFields（取值为 tool / input / output，其中 output 也包含错误文本）、matchCount），片段带 [工具 字段] 前缀。可把返回的 messageId 交给 get_message 读取完整消息内容，或作为 get_session 的 message_id 参数读取前后文（查看工具输出也可用 include_tool_output=true）。";

pub(crate) const RECALL_TASK_CONTEXT_DESCRIPTION: &str =
    "面向任务续接的召回工具：在指定项目目录的 ZCode 历史会话中，只对用户可见发言做离线 BM25 检索，并补充命中变更/撤回词的原话与最近几轮发言。返回 quotes（每条含 sessionId、messageId、轮次 turn、时间 time、reason（relevant 相关命中 / revision 命中变更或撤回词 / recent 近期发言）、partial、text），用于回答“之前定过什么、改过什么、撤回什么要求”；可用 messageId 传给 get_message 读取完整原文或用 get_session 查看前后文，partial=true 表示原文被截断。不索引助手回复、工具调用或思考过程；不调用模型判定最终有效需求，结果只是候选证据（revision 只说明命中变更词，不代表已生效，需回看原话与上下文）。会话范围：只匹配 session.directory（或 owner_project_path）属于该项目的会话；Git 仓库按最近仓库根目录及子目录匹配并排除嵌套仓库，普通目录精确匹配；默认排除归档、已删除、子会话与无有效用户发言的会话，可用 include_archived=true 纳入归档。默认读取项目根目录 .handoff/latest.md（显式传 session_ids 时不读；返回 handoff 含 truncated 标志，正文超过 6400 字符时截断）；可用 list_candidates=true 先列候选（含 preview）再决定是否用 session_ids 指定/合并；多会话时默认只取最相关或最近一条。适合“继续上次工作”“恢复中断任务”“之前改过的需求”等场景；一般关键词检索用 search_sessions/search_messages，查看单条消息全文用 get_message，查看完整对话用 get_session。响应字段：candidates（候选会话数）、inferred、query、sessions、quotes、handoff、warnings。";

pub(crate) const LIST_WORKSPACES_DESCRIPTION: &str =
    "列出 ZCode 历史会话涉及的工作区（项目目录）、会话数量与最近更新时间，便于发现 workspace 过滤条件。";
