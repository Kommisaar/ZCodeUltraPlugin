---
description: 恢复上次工作、继续中断任务或核对历史要求
argument-hint: "[可选：补充任务目标]"
---

若当前会话尚未加载 `task-handoff` 技能，先调用 Skill 工具加载；已加载则直接按技能执行，不要重复加载。

当前意图是恢复上次工作（在新会话接手）：按技能中的“在新会话接手”流程，先用宿主文件工具直接读取项目根目录的 `.handoff/latest.md`（若存在且不是符号链接），再用 `recall_task_context`（传 `include_handoff=false`）召回项目历史用户原话与变更候选，核对原话上下文、Git 状态、文件和测试后继续未完成工作。不要写入或修改 `.handoff/latest.md`。

用户补充说明：
$ARGUMENTS
