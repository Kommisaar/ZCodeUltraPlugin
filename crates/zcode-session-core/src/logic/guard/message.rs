//! 注入模型的上下文用量提醒文案。

use super::state::Band;
use super::thresholds::Thresholds;

pub fn build_message(band: Band, used: u64, thresholds: &Thresholds) -> String {
    let percent = match band {
        Band::Notify => "85%",
        Band::Urgent => "90%",
    };
    let head = format!(
        "[zcode-session-context] 上下文用量已达自动压缩阈值的 {percent}：约 {used} / {} tokens（窗口 {}）。",
        thresholds.auto_compact_threshold, thresholds.context_window
    );
    let tail = match band {
        Band::Notify => "请按 task-handoff 的「计划换会话」流程，用宿主文件工具把交接单写入项目根目录 .handoff/latest.md（四字段：任务与交付 / 最新确认原话 / 核实进度与剩余步骤 / 验收与待确认），然后继续当前任务，并用一句话告知用户已保存交接单。若本任务状态已保存且无新进展，可忽略此提醒。",
        Band::Urgent => "已接近自动压缩线。请立即按 task-handoff 流程写入或更新交接单（四字段：任务与交付 / 最新确认原话 / 核实进度与剩余步骤 / 验收与待确认），避免自动压缩丢失进度，并告知用户已保存。若本任务状态已保存且无新进展，可忽略此提醒。",
    };
    format!("{head}{tail}")
}
