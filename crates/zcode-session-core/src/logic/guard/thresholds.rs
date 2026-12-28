//! 自动压缩阈值公式（复刻宿主 glm/zcode.cjs 的 getAutoCompactThreshold）。
//!
//! outputReserve = min(maxOutputTokens ?? 32000, max(21000, floor(contextWindow * 0.08)))
//! effective     = max(0, (contextWindow ?? 200000) - outputReserve)
//! T_auto        = max(0, effective - (bufferTokens ?? 13000))
//! 触发档位：notify = 0.85 * T_auto；urgent = 0.90 * T_auto；reset = 0.80 * T_auto。
//! 注：官方 shouldAutoCompact 比较本地估算（oO(messages)），hook 用最近一次请求的
//! provider 上报 input+output（q2t 口径）近似；13k buffer 与 15% 提前量足以覆盖差异。

const DEFAULT_CONTEXT_WINDOW: u64 = 200_000;
const DEFAULT_MAX_OUTPUT_TOKENS: u64 = 32_000;
const OUTPUT_RESERVE_MIN: u64 = 21_000;
const OUTPUT_RESERVE_RATIO: f64 = 0.08;
const DEFAULT_BUFFER_TOKENS: u64 = 13_000;
const RATIO_NOTIFY: f64 = 0.85;
const RATIO_URGENT: f64 = 0.90;
const RATIO_RESET: f64 = 0.80;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Thresholds {
    pub context_window: u64,
    pub max_output_tokens: u64,
    pub buffer_tokens: u64,
    pub auto_compact_threshold: u64,
    pub notify_at: u64,
    pub urgent_at: u64,
    pub reset_at: u64,
}

pub fn compute_thresholds(
    context_window: Option<u64>,
    max_output_tokens: Option<u64>,
    buffer_tokens: Option<u64>,
) -> Thresholds {
    let w = context_window
        .filter(|v| *v > 0)
        .unwrap_or(DEFAULT_CONTEXT_WINDOW);
    let m = max_output_tokens
        .filter(|v| *v > 0)
        .unwrap_or(DEFAULT_MAX_OUTPUT_TOKENS);
    let b = buffer_tokens.unwrap_or(DEFAULT_BUFFER_TOKENS);
    let reserve = m.min(OUTPUT_RESERVE_MIN.max(((w as f64) * OUTPUT_RESERVE_RATIO).floor() as u64));
    let auto_compact_threshold = w.saturating_sub(reserve).saturating_sub(b);
    Thresholds {
        context_window: w,
        max_output_tokens: m,
        buffer_tokens: b,
        auto_compact_threshold,
        notify_at: ((auto_compact_threshold as f64) * RATIO_NOTIFY).floor() as u64,
        urgent_at: ((auto_compact_threshold as f64) * RATIO_URGENT).floor() as u64,
        reset_at: ((auto_compact_threshold as f64) * RATIO_RESET).floor() as u64,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thresholds_match_official_formula() {
        let t = compute_thresholds(Some(500_000), None, None);
        assert_eq!(t.context_window, 500_000);
        assert_eq!(t.max_output_tokens, 32_000);
        assert_eq!(t.buffer_tokens, 13_000);
        assert_eq!(t.auto_compact_threshold, 455_000);
        assert_eq!(t.notify_at, 386_750);
        assert_eq!(t.urgent_at, 409_500);
        assert_eq!(t.reset_at, 364_000);

        let fallback = compute_thresholds(None, None, None);
        assert_eq!(fallback.context_window, 200_000);
        assert_eq!(fallback.auto_compact_threshold, 166_000);
    }

    #[test]
    fn extreme_small_windows_saturate_safely() {
        // 窗口小到连输出预留 + buffer 都兜不住：saturating_sub 归零，不 panic、不下溢
        let zero = compute_thresholds(Some(1), None, None);
        assert_eq!(zero.auto_compact_threshold, 0);
        assert_eq!(zero.notify_at, 0);
        assert_eq!(zero.urgent_at, 0);
        assert_eq!(zero.reset_at, 0);

        // 34,000 = 输出预留 21,000 + buffer 13,000：正好为 0
        assert_eq!(compute_thresholds(Some(34_000), None, None).auto_compact_threshold, 0);

        // 刚过门槛：T_auto = 6,000，档位按比例缩放
        let tiny = compute_thresholds(Some(40_000), None, None);
        assert_eq!(tiny.auto_compact_threshold, 6_000);
        assert_eq!(tiny.notify_at, 5_100);
        assert_eq!(tiny.urgent_at, 5_400);
        assert_eq!(tiny.reset_at, 4_800);

        // 极大窗口：不溢出（f64 转换与 saturating_sub 都安全）
        let huge = compute_thresholds(Some(u64::MAX), None, None);
        assert!(huge.auto_compact_threshold > 0);
        assert!(huge.auto_compact_threshold < u64::MAX);
    }
}
