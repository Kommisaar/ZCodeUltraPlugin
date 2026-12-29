# zcode-session-context

ZCode 历史会话检索与任务续接插件：通过 MCP（stdio）向 agent 提供只读检索与召回工具，用于在 ZCode 历史会话中查找讨论内容、读取对话记录、定位具体消息，以及续接任务时按项目召回用户原话、变更/撤回候选与读取交接单。

## 数据来源

插件只读访问当前用户本机 ZCode 默认数据目录：

| 文件 | 用途 |
|---|---|
| `~/.zcode/v2/tasks-index.sqlite` | 任务索引：标题、工作区、时间、归档状态与可见文本 `searchable_text`，用于关键词检索、会话列表与标题补充 |
| `~/.zcode/cli/db/db.sqlite` | 会话库（`session` / `message` / `part`）：读取完整对话、消息定位、工具调用摘要，以及按项目目录召回用户发言 |

运行时要求：**无需 Node.js**。插件包内置 Windows x64 原生二进制 `bin/win32-x64/zcode-session-context.exe`（Rust 实现，内置静态编译的 SQLite）。数据目录可通过环境变量 `ZCODE_SESSION_CONTEXT_TASKS_INDEX`、`ZCODE_SESSION_CONTEXT_CLI_DB` 覆盖（可选）。

## 项目结构与构建

本仓库采用 Cargo workspace + 插件市场布局：

| 路径 | 说明 |
|---|---|
| `crates/zcode-mcp-core` | 通用 MCP stdio 服务骨架（JSON-RPC 2.0、工具分发、协议错误与 panic 捕获） |
| `crates/zcode-session-core` | ZCode 会话检索与任务续接核心（SQLite 只读访问、7 个工具、BM25 召回、正则子进程） |
| `crates/zcode-session-context` | 插件入口二进制；正则扫描时以内部参数 `--regex-worker` 启动子进程隔离超时；上下文提醒 hook 以内部参数 `--context-guard` 运行；压缩后提醒 hook 以内部参数 `--compact-reminder` 运行 |
| `plugins/zcode-session-context` | ZCode 插件清单、`.mcp.json`、`skills/task-handoff`、`commands/task-handoff`、`hooks/hooks.json`（上下文提醒与压缩后提醒 hook，复用同一预编译二进制 `--context-guard` / `--compact-reminder`）、预编译二进制 |
| `plugins/marketplace.json` | 本地测试市场目录 |
| `marketplace.json`（仓库根） | 远程市场清单：插件条目使用 GitHub Release 的 zip 源 |
| `.github/workflows/ci.yml` | CI：`push` 到 `main` 或 PR 时在 `windows-latest` 运行测试与 release 构建 |
| `.github/workflows/release.yml` | GitHub Actions 发布流程：测试、release 构建、打包上传 Release、更新根清单 |
| `scripts/build-plugin-bins.ps1` | PowerShell 构建脚本：构建 release 二进制并复制到 `bin/<platform>-<arch>/` |
| `scripts/build-plugin-bins.sh` | Bash 构建脚本（Git Bash / WSL / Linux / macOS）：同样构建并复制二进制 |
| `scripts/package-plugin.ps1` | 将插件目录打包为 `dist/zcode-session-context.zip` 并生成 SHA-256 校验文件 |
| `scripts/update-marketplace-release.ps1` | 按 Release 版本与 SHA-256 更新根 `marketplace.json` |

`crates/zcode-session-core/src/` 按「入口 → 工具 → 纯逻辑 → 基础层」分层，采用 Rust 2018+ 模块风格（`foo.rs` + `foo/`，不使用 `mod.rs`）：

```text
src/
├── lib.rs
├── entry.rs / entry/          # 子命令入口：context_guard（--context-guard）、compact_reminder（--compact-reminder）、regex_worker（--regex-worker）
├── mcp.rs / mcp/              # MCP 工具层：defs（schema/文案）、registry（绑定）、session_query、session_read、recall_tool、common、visibility
├── logic.rs / logic/          # 纯逻辑（不碰 I/O）：recall、regex_scan、guard/{thresholds,state,message}
└── infra.rs / infra/          # 基础设施：args、db、guard_io、paths、regex_process、text、time
```

构建与更新插件二进制（仅开发/发布时需要 Rust 工具链，不再依赖 Node.js；当前环境为 Rust 1.89 MSVC）：

```powershell
# PowerShell（Windows PowerShell 5.1 或 PowerShell 7）
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/build-plugin-bins.ps1
# 在 PowerShell 会话中（已允许执行本地脚本时也可直接运行）
.\scripts\build-plugin-bins.ps1
```

```bash
# Bash（Git Bash / WSL / Linux / macOS）
bash scripts/build-plugin-bins.sh
# 或
./scripts/build-plugin-bins.sh
```

两个脚本等价：都会执行 `cargo build --release -p zcode-session-context`，并复制到 `plugins/zcode-session-context/bin/win32-x64/zcode-session-context.exe`。

`plugins/zcode-session-context/bin/` 是构建产物，不纳入 Git 跟踪（已在 `.gitignore` 中忽略）；`build-plugin-bins` 脚本与发布 CI 会生成/注入该二进制，发布 zip 中始终包含对应平台的最新构建。

```bash
# 运行 Rust 单元测试
cargo test --workspace
```

当前 `.mcp.json` 按 `win32-x64` 配置；其他平台构建后需同步调整入口路径。

## 远程发布（GitHub Release）

仓库根的 [`marketplace.json`](../../marketplace.json) 是远程市场清单，插件条目使用 `source.type = "zip"` 指向 GitHub Release 资产 `zcode-session-context.zip`，并用 `sha256` 校验下载内容。

推送版本标签（例如 `v0.6.3`）会触发 [`.github/workflows/release.yml`](../../.github/workflows/release.yml)：

1. 在 `windows-latest` 上运行 `cargo test --workspace --locked` 与 `cargo build --release -p zcode-session-context --locked`。
2. 将整个 `plugins/zcode-session-context` 目录和本次构建的二进制打包为 `dist/zcode-session-context.zip`，同时生成 `.sha256`。
3. 创建（或复用）同名 GitHub Release，并上传 zip 与校验文件。
4. 把实际版本、tag 和 SHA-256 写回根 `marketplace.json`，再提交并推送到 `main`。

标签必须与 `.zcode-plugin/plugin.json` 的 `version`、`Cargo.toml` 的 workspace `version` 以及 `SERVER_VERSION` 一致，且对应提交需位于 `main` 历史中。首次发布前根清单中的 `sha256` 为全 0 占位值，成功运行发布工作流后会被替换为真实值。远程订阅要求仓库和 Release 资产可被 ZCode 无认证访问（即公开仓库）。

## MCP 工具

| 工具 | 说明 |
|---|---|
| `search_sessions` | 按关键词检索会话标题与可见文本（多个关键词需全部命中），返回会话元数据、匹配次数与上下文片段；`matchScope` 标明命中位置（`title` / `text` / `title_and_text`） |
| `list_sessions` | 按更新时间倒序列出会话，可按工作区、时间范围、标题关键词、是否包含归档过滤 |
| `get_session` | 读取会话对话：默认仅用户/助手的可见文本；支持 `offset`/`limit` 分页，或用 `message_id` 读取前后文；可选包含工具调用摘要与输出；返回与参数无关的 `textMessageCount` / `toolOnlyMessageCount` 计数与 `renderMode` |
| `get_message` | 按消息 ID 读取单条消息完整内容：返回完整可见正文与工具调用的完整输入/输出/错误（不摘要、不截断）；可选传 `session_id` 校验消息归属；隐藏/合成消息不可读取 |
| `search_messages` | 在指定会话内检索消息（`scope`：`text` 正文 / `tools` 工具调用内容 / `all` 两者；关键词或 `regex=true` 时的 JavaScript 正则，仅限该会话内），返回命中的消息 ID 与片段，工具命中附带 `matchedTools` |
| `recall_task_context` | 任务续接召回：按 `project_path` 匹配该项目的 ZCode 历史会话，只对用户可见发言做离线 BM25 检索，并补充命中变更/撤回词的原话与最近发言，返回带轮次、消息 ID、时间与原因（`relevant` / `revision` / `recent`）的原文片段；可选列出候选会话、读取 `.handoff/latest.md` |
| `list_workspaces` | 列出历史会话涉及的工作区、会话数量与最近更新时间 |

## 行为约定

- 全部工具只读，不修改任何会话数据。
- `search_sessions` 检索会话标题与用户/助手的可见文本。每条结果带 `titleMatched`、`textMatched` 与 `matchScope`（`title` 仅标题命中 / `text` 仅正文命中 / `title_and_text` 两者）；仅标题命中时 `textMatched=false`、`matchCount=0`、`snippets=[]`，需要查看正文可再用 `get_session`。
- `search_messages` 的 `scope` 决定检索范围：`text`（默认，用户/助手可见正文）、`tools`（工具调用的工具名称、输入中的字符串值、输出或错误文本）、`all`（两者）。所有 `scope` 都不包含隐藏/合成消息（系统提醒、todo 提醒等）；思考过程始终不检索。工具命中时消息附 `matchedTools: [{ tool, status, matchedFields, matchCount }]`，其中 `matchedFields` 取值为 `tool` / `input` / `output`（`output` 也包含工具错误文本），片段带 `[工具 字段]` 前缀；可用 `get_message` 读取该条消息的完整正文与工具内容，或用 `get_session` 的 `include_tool_output=true` 查看截断后的工具输出。加载并解析大会话的全部工具内容约 1–2 秒（tool part 可达数十 MB），属于显式开启 `tools`/`all` 的代价。
- `get_session` 计数字段：`session.messageCount` 为原始消息行数（含隐藏/合成）；`session.textMessageCount` 为有文本的可见消息数；`session.toolOnlyMessageCount` 为仅有工具调用的可见消息数；`session.visibleMessageCount` 为两者之和，这些计数与调用参数无关。`total` 为当前 `renderMode`（`text-only` 或 `text-and-tools`）下的消息数：默认模式等于 `textMessageCount`，开启工具后等于 `textMessageCount + toolOnlyMessageCount`，`offset`/`limit`/`index` 与此口径一致。
- `get_message` 返回单条消息的完整内容，不做摘要或截断：顶层包含 `sessionId`、`messageId`、`role`、`timestamp`、`text`、`textLength`；正文由该消息的 `text` part 按存储顺序以换行拼接；若消息含工具调用，还会返回 `tools: [{ tool, status, input?, output?, error? }]`，其中 `input`/`output`/`error` 保留原始结构且不截断。传入 `session_id` 时会校验归属；隐藏/合成消息、无正文且无工具内容的消息返回错误。
- `get_session` 的响应内容预算约 100,000 字符（按消息文本与工具摘要的 UTF-16 长度估算，不含 MCP 返回包装；同一结果同时写入 `content[].text` 与 `structuredContent` 时实际报文约再翻一倍）。传 `message_id` 时会优先保留锚点消息，再在预算内向两侧扩展前后文；预算导致部分上下文未返回时带 `budgetTruncated=true`，分页字段 `offset`/`nextOffset` 指向实际返回的窗口。单条消息超过预算时仍至少返回该消息（或锚点）。
- `recall_task_context` 是面向任务续接的召回工具，不调用模型、不联网：
  - **项目匹配**：`project_path` 需为绝对路径（支持 `~` 开头）；若位于 Git 仓库内，按最近的仓库根目录匹配（包含其子目录，排除嵌套仓库），否则按该目录本身精确匹配。只取 `session.directory` 属于该项目的会话，跳过已删除、子会话与归档会话（默认跳过归档，可用 `include_archived=true` 纳入）；可用 `exclude_session_id` 排除当前会话。服务进程若能读取环境变量 `ZCODE_SESSION_ID`（如直接运行二进制）也会自动排除其指向的会话；ZCode 宿主当前启动插件 MCP 进程时不注入该变量，因此在宿主内请从 Bash 工具读取 `$ZCODE_SESSION_ID` 后显式传入 `exclude_session_id`（或手动查看候选并排除当前会话）。
  - **只使用用户发言**：仅取可见的 `role=user` 真实用户文本消息（排除助手回复、工具调用、思考过程、合成/隐藏/`model-only` 消息以及 `semantics.origin` 非 `real_user` 的消息）；按 task-handoff 规则去除命令包装与注入噪声、遮盖常见密钥格式、跳过空洞续接词（“继续”等）；若新会话最后一条发言与传入的 `task_text` 相同则去重。
  - **排序与召回**：中文按相邻 2/3 字切片、英文/数字按整词，按句（≤240 字符）建立 BM25 索引；`task_text` 非空时按相关性选会话（未指定且仅说“继续”时取最近会话并从其近期发言推断检索词，可通过 `list_candidates=true` 先查看候选再用 `session_ids` 指定）；每条引文带 `reason`：`relevant`（BM25 命中）、`revision`（命中变更/撤回词表，如撤回/撤销/改为/改成/最终确定/保持不变等）、`recent`（最近发言）；窗口为命中前后各 80 字符并合并重叠窗口。`partial=true` 表示原文被截断，可用 `messageId` 交给 `get_message` 读取完整原文，或交给 `get_session` 回查前后文。
  - **定位与边界**：结果只是候选证据，不是“最终有效需求”的判定；`revision` 不代表变更已生效，需回看原话上下文。未命中不能证明没有改动（变更词表覆盖不到隐性修改）。单次最多返回 `limit`（默认 14，最大 200）条片段；`candidates` 为该项目筛选后的候选会话总数（显式传入 `session_ids` 时只扫描指定会话，`candidates` 为其中有效的会话数）。在包含上百个会话的项目上首次调用可能需要数秒（需读取各会话的用户文本 part）。与 `search_sessions`/`search_messages`/`get_session` 不同，本工具不含助手正文与工具内容，其它会话来源（Claude Code/Codex/Cline）也不在检索范围内。
  - **交接单**：内置技能流程直接用宿主文件工具读写项目根目录 `.handoff/latest.md`，不依赖插件 MCP 工具，也不限制交接单字数（调用 `recall_task_context` 时传 `include_handoff=false` 避免重复返回）。`recall_task_context` 仍保留可选兼容：当 `include_handoff=true`（默认）且未显式传 `session_ids` 时读取该文件（≤32KB，拒绝符号链接与目录外路径；超过 32KB 或读取失败会在 `warnings` 中提示并忽略），以 `handoff: { path, savedAt, text, truncated }` 返回。`text` 最多返回 6400 字符（按 UTF-16 code unit 估算并做首尾省略）；文件正文更长时 `truncated=true` 并在 `warnings` 中提示。插件只读该文件，不负责写入，保存方式由内置 `task-handoff` 技能指导 agent 用宿主文件工具完成。
- 关键词模式匹配为不区分英文大小写的纯文本子串，多个关键词之间是 AND 关系（需在同一消息的检索范围内全部出现）。
- 正则检索（`search_messages` 的 `regex=true`+`flags`）：按 JavaScript RegExp 语法，`flags` 支持 `i`/`m`/`s`/`u`/`v`，默认区分大小写；仅在所选 `scope` 的该会话内容内匹配（不跨会话）。每个检索单元（正文整体或单个工具字段）最多记录 200 个命中（超出时 `matchCountCapped: true`）；扫描在独立子进程（`--regex-worker`）执行，默认 10 秒超时（可用环境变量 `ZCODE_SESSION_CONTEXT_REGEX_TIMEOUT_MS` 调整，最小 50ms）后终止并返回错误，避免灾难性回溯卡住服务。
  - 父进程同时监视子进程内存占用（约每 25ms 采样一次；Windows 取工作集与提交内存的较大值，Linux 读 `/proc/<pid>/status` 的 VmRSS），超过上限默认 **512 MB** 时立即终止子进程并返回错误；可用 `ZCODE_SESSION_CONTEXT_REGEX_MEMORY_MB` 调整（单位 MB，`0` 表示关闭该限制）。注意：请求数据由 MCP 服务父进程加载与序列化，超大 `scope=tools` 会话在启动子进程前仍会占用父进程内存，建议尽量缩窄 `scope` 或使用 `limit`/`snippets` 控制返回，不要在内存紧张时扫描数百 MB 的会话。
  - 正则引擎为 Rust `regress`（ECMAScript 语法，匹配索引按 UTF-16 code unit 计算；`u`/`v` 模式按 Unicode 码点处理代理对并启用 Unicode 大小写折叠与严格语法检查，`v` 还支持字符类集合运算；非 `u`/`v` 模式按代理项处理以对齐 JavaScript 语义）。常见语法错误文案映射为 V8 风格，但极少数边缘语法或报错细节可能与 V8 不同。
  - 文本截断与片段窗口按 UTF-16 code unit 计算以对齐 JavaScript 语义。由于 Rust 字符串不能保存未配对的代理项，若截断边界恰好落在 emoji 等非 BMP 字符中间，会保留完整字符（长度可能比旧 Node 输出多 1 个 UTF-16 单元），不会输出损坏的半个字符。
- `tasks-index.sqlite` 中单个任务的 `searchable_text` 最多保留 200,000 字符，超长会话更靠后的内容可能未被索引；可用 `search_messages` 在会话内继续定位。
- 归档会话默认包含在检索与列表中；已删除任务不返回。
- 时间输入支持 ISO 8601 字符串或毫秒时间戳，输出统一为 ISO 8601（UTC）。

## 内置技能

插件通过 `skills/task-handoff/SKILL.md` 内置 `task-handoff` 技能（在 `plugin.json` 中以 `"skills": "./skills"` 声明），用于：

- **新会话接手**：用户说“继续上次的工作”“恢复中断的任务”“按之前改过的需求接着做”“resume the previous session”等时，指导 agent 调用 `recall_task_context` 召回项目历史中的用户原话与变更/撤回候选，用 `get_message` 读取单条完整原文，或用 `get_session`/`search_messages` 回查前后文与临近原话，再用宿主工具核实 Git 状态、文件与测试后继续未完成的工作。
- **计划换会话**：用户要求保存或准备交接时，或在收到上下文用量提醒 hook 注入的 85%/90% 提醒时，由 agent 使用宿主文件工具按 `task / decision / state / check` 四字段写入项目根目录 `.handoff/latest.md`（不通过插件写入；不写入密钥、个人信息或完整日志，不自动提交）。

工具本身只提供证据，不判断哪条要求最终有效；具体核实纪律与边界见该 `SKILL.md`。

### 斜杠命令

插件声明 `commands/task-handoff/` 下的两个命令，分别明确恢复与保存意图；命令正文会按需加载 `task-handoff` 技能（已加载时不重复加载）：

| 命令 | 用途 |
|---|---|
| `/task-handoff:restore` | 恢复上次工作、继续中断任务或核对历史要求；走“在新会话接手”流程，不写交接单 |
| `/task-handoff:save` | 整理当前任务进度并写入 `.handoff/latest.md`；走“计划换会话”流程，不执行恢复流程 |

两个命令都接受可选的补充说明参数；无需用参数表达“恢复还是保存”。

### 上下文用量提醒 hook

插件通过约定路径 `hooks/hooks.json` 自动发现 hook，在 `UserPromptSubmit` 与 `PostToolUse` 事件以 `type: "process"` 运行同一预编译二进制的内部子命令 `bin/win32-x64/zcode-session-context.exe --context-guard`（无需 Node.js；`--context-guard` 在入口处早退，不初始化 MCP 服务）。不要在 `plugin.json` 中再声明相同的 `"hooks": "./hooks/hooks.json"`，否则 ZCode 会将其判为重复文件并报 `Duplicate plugin hooks file ignored`。它只读会话库与配置，不修改会话数据，也不改动宿主程序：

- **阈值**：复刻 ZCode 宿主的自动压缩公式——`outputReserve = min(maxOutputTokens ?? 32000, max(21000, floor(contextWindow * 0.08)))`，`T_auto = max(0, (contextWindow ?? 200000) - outputReserve - 13000)`。对 `contextWindow=500000`、默认 `maxOutputTokens=32000` 的模型，`T_auto=455000`。
- **触发**：`used`（会话库最新 assistant 消息的 `tokens.input + tokens.output`）≥ `0.85 × T_auto` 时通过 `hookSpecificOutput.additionalContext` 注入 `[zcode-session-context]` 提醒，让 agent 按 `task-handoff` 把交接单写入 `.handoff/latest.md`；已达 `0.90 × T_auto` 且未检测到 `.handoff/latest.md` 内容变化（FNV-1a 64-bit 指纹）时再发一次 90% 兜底提醒（若首次跨过 0.85 时已 ≥ 0.90，则直接发 90% 提醒、不连发两条）；`used < 0.80 × T_auto`（如压缩/清上下文后）重置本次提醒状态。
- **数据来源**：`contextWindow` 取自 `~/.zcode/v2/provider_config.json` 的 `modelConfigRules.providerModelRules`（找不到时回退默认 200000）；`used` 取自 `~/.zcode/cli/db/db.sqlite` 的 `message` 表。
- **状态文件**：按 `session_id` 存于 `%TEMP%/zcode-session-context/guard/<session_id>.json`（记录 85%/90% 提醒时间与 `.handoff/latest.md` 的基线指纹）。
- **调试**：设置 `ZCODE_CONTEXT_GUARD_DEBUG=1` 时，会把读取到的 `used`、阈值与判定结果以 JSON 写到 stderr。
- Hook 首次运行可能需要在 ZCode 的“设置 → Hooks”中信任/启用；出错时静默 `exit 0`，不阻塞对话或工具调用。

### 压缩后交接提醒 hook

`hooks/hooks.json` 另声明 `SessionStart` 事件的 `matcher: "compact"`，在上下文压缩后（自动压缩或 `/compact`）以 `type: "process"` 运行同一二进制的内部子命令 `bin/win32-x64/zcode-session-context.exe --compact-reminder`（`timeoutMs: 5000`）：

- 读取 stdin hook JSON，仅在 `hook_event_name = "SessionStart"` 且 `source = "compact"` 时处理；仅使用其中的 `cwd`（缺失时回退当前目录），不访问会话库或 guard 状态文件。
- 检查项目根目录 `.handoff/latest.md` 是否为普通文件（拒绝 `.handoff` 目录或文件为符号链接的情况），不读取交接单正文。
- 存在时通过 `hookSpecificOutput.additionalContext` 注入一条 `[zcode-session-context]` 提醒，让 agent 在不确定压缩前讨论、决定或进度时先读取交接单并核对 Git 状态、相关文件和测试；不存在、事件不匹配或出错时静默 `exit 0`，不阻塞对话。
- 不匹配 `startup` / `resume` / `clear` 等其他 `SessionStart` 来源，不影响新会话启动。

## 错误与诊断

- 参数错误、会话/消息不存在、项目目录不存在或不是绝对路径、非法正则、正则超时或内存占用超限、数据文件缺失/锁定/损坏等，均以工具错误（`isError: true`）返回中文说明与处理建议；参数错误会回显收到的值并列出支持的参数名。
- 单条损坏的消息或 part JSON 会被静默跳过（不参与渲染/检索），不会导致整个调用失败。
- 只有 SQLite 错误会被翻译成“读取数据库失败 + 处理建议”；其他未预期异常按内部错误处理：详情写入 stderr，返回说明中带有工具名并提示查看 MCP 服务日志。
- 协议层问题（未知方法、非法请求、缺少工具名、未知工具）返回标准 JSON-RPC 错误；未知工具会附带可用工具列表。
- 工具调用参数问题（`arguments` 不是 JSON 对象、缺少/非法参数、未知参数等）作为工具结果返回 `isError: true` 与中文说明，便于模型自行纠正。
- 所有查询只读；SQLite 锁库时最长等待约 3 秒（`busy_timeout`）。

## 配置

`.mcp.json` 声明 stdio 服务：`command` 通过 `${CLAUDE_PLUGIN_ROOT}` 定位内置二进制 `bin/win32-x64/zcode-session-context.exe`，无需 Node.js 或额外配置。安装后在“设置 → 插件”中可启用/禁用。上下文用量提醒 hook（`--context-guard`）与压缩后交接提醒 hook（`--compact-reminder`）和 MCP 服务共用同一预编译二进制，同样无需 Node.js；不需要这些提醒时可在“设置 → Hooks”中禁用或移除 `hooks/hooks.json` 中的对应声明。

相关环境变量（均可选）：

| 变量 | 作用 |
|---|---|
| `ZCODE_SESSION_CONTEXT_TASKS_INDEX` | 覆盖任务索引路径（默认 `~/.zcode/v2/tasks-index.sqlite`） |
| `ZCODE_SESSION_CONTEXT_CLI_DB` | 覆盖会话库路径（默认 `~/.zcode/cli/db/db.sqlite`） |
| `ZCODE_SESSION_CONTEXT_REGEX_TIMEOUT_MS` | 正则扫描超时毫秒数，默认 10000，最小 50 |
| `ZCODE_SESSION_CONTEXT_REGEX_MEMORY_MB` | 正则工作子进程内存上限（MB），默认 512；`0` 表示关闭该限制 |
| `ZCODE_SESSION_ID` | 当前会话 ID；仅当插件 MCP 服务进程能继承该变量时（如直接运行时）`recall_task_context` 自动排除该会话。ZCode 插件宿主不注入该变量，请在宿主 Bash 中读取后通过 `exclude_session_id` 显式排除 |
| `ZCODE_CONTEXT_GUARD_DEBUG` | 设为 `1` 时，上下文用量提醒 hook（`--context-guard`）将读取的用量、阈值与判定结果以 JSON 打印到 stderr |
