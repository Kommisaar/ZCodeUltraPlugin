# ZCodeUltraPlugins

ZCode 插件集合与发布市场仓库。当前包含插件：

- [**zcode-session-context**](plugins/zcode-session-context/README.md) — ZCode 历史会话检索与任务续接：MCP 工具（关键词/正则检索会话与消息、单条消息全文读取、按项目召回用户原话）、`task-handoff` 技能、上下文用量提醒与压缩后提醒 hook。

## 仓库结构

| 路径 | 说明 |
|---|---|
| `crates/zcode-mcp-core` | 通用 MCP stdio 服务骨架（JSON-RPC 2.0、工具分发） |
| `crates/zcode-session-core` | 会话检索与任务续接核心，分 `entry` / `mcp` / `logic` / `infra` 四层 |
| `crates/zcode-session-context` | 插件入口二进制（MCP 服务 + `--regex-worker` / `--context-guard` / `--compact-reminder` 子命令） |
| `plugins/zcode-session-context` | 插件包（清单、`.mcp.json`、`skills/`、`commands/`、`hooks/`、README）；`bin/` 为构建产物，不入库 |
| `scripts/` | 构建、打包与更新市场清单的脚本 |
| `.github/workflows/` | CI（测试 + release 构建）与 Release（tag 发布） |
| `marketplace.json` | 远程插件市场清单（由发布流程自动更新） |
| `plugins/marketplace.json` | 本地测试市场清单 |

## 构建与测试

需要 Rust 工具链（插件当前面向 Windows x64）：

```bash
cargo test --workspace
cargo build --release -p zcode-session-context
```

把 release 二进制放入插件目录（本地直接加载插件目录时需要；`bin/` 不入库）：

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/build-plugin-bins.ps1
```

Bash 等价脚本：`bash scripts/build-plugin-bins.sh`。

## 发布

1. 同步提升版本号：`Cargo.toml`（workspace）、`plugins/zcode-session-context/.zcode-plugin/plugin.json`、`crates/zcode-session-core/src/mcp/defs.rs`（`SERVER_VERSION`）、`plugins/marketplace.json`
2. 提交并推送到 `main`
3. 推送标签 `vX.Y.Z` 触发 `.github/workflows/release.yml`：运行测试、构建 release 二进制、打包 `zcode-session-context.zip`（注入最新二进制）、上传 GitHub Release，并把版本与 SHA-256 写回根 `marketplace.json`

插件级细节（MCP 工具、task-handoff 技能、上下文提醒 hook、环境变量等）见 [zcode-session-context README](plugins/zcode-session-context/README.md)。

## License

MIT
