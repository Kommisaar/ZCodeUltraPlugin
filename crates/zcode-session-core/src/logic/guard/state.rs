//! 提醒状态机（GuardState / Band / decide）与交接单指纹。
use serde_json::{json, Value};

use super::thresholds::Thresholds;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fingerprint {
    pub exists: bool,
    pub size: u64,
    pub mtime_ms: u64,
    pub hash: String,
}

impl Fingerprint {
    pub(crate) fn none() -> Self {
        Fingerprint {
            exists: false,
            size: 0,
            mtime_ms: 0,
            hash: String::new(),
        }
    }

    pub(crate) fn to_json(&self) -> Value {
        if !self.exists {
            return json!({ "exists": false });
        }
        json!({
            "exists": true,
            "size": self.size,
            "mtime_ms": self.mtime_ms,
            "hash": self.hash,
        })
    }

    pub(crate) fn from_json(value: &Value) -> Option<Self> {
        let exists = value.get("exists").and_then(|v| v.as_bool()).unwrap_or(false);
        if !exists {
            return Some(Self::none());
        }
        Some(Fingerprint {
            exists: true,
            size: value.get("size").and_then(|v| v.as_u64()).unwrap_or(0),
            mtime_ms: value.get("mtime_ms").and_then(|v| v.as_u64()).unwrap_or(0),
            hash: value.get("hash").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        })
    }
}

/// 跨版本稳定的 FNV-1a 64-bit 指纹（替代 sha256，避免新增依赖）。
pub(crate) fn fnv1a64_hex(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GuardState {
    pub epoch: u64,
    pub band85_notified_at: Option<u64>,
    pub baseline_fp: Option<Fingerprint>,
    pub saved: bool,
    pub saved_at: Option<u64>,
    pub band90_notified_at: Option<u64>,
    pub last_seen_fp: Option<Fingerprint>,
    pub last_used: Option<u64>,
}

impl GuardState {
    pub(crate) fn to_json(&self) -> Value {
        json!({
            "epoch": self.epoch.max(1),
            "band85_notified_at": self.band85_notified_at,
            "baseline_fp": self.baseline_fp.as_ref().map(|fp| fp.to_json()),
            "saved": self.saved,
            "saved_at": self.saved_at,
            "band90_notified_at": self.band90_notified_at,
            "last_seen_fp": self.last_seen_fp.as_ref().map(|fp| fp.to_json()),
            "last_used": self.last_used,
        })
    }

    pub(crate) fn from_json(value: &Value) -> Self {
        GuardState {
            epoch: value
                .get("epoch")
                .and_then(|v| v.as_u64())
                .filter(|v| *v > 0)
                .unwrap_or(1),
            band85_notified_at: value.get("band85_notified_at").and_then(|v| v.as_u64()),
            baseline_fp: value.get("baseline_fp").and_then(Fingerprint::from_json),
            saved: value.get("saved").and_then(|v| v.as_bool()).unwrap_or(false),
            saved_at: value.get("saved_at").and_then(|v| v.as_u64()),
            band90_notified_at: value.get("band90_notified_at").and_then(|v| v.as_u64()),
            last_seen_fp: value.get("last_seen_fp").and_then(Fingerprint::from_json),
            last_used: value.get("last_used").and_then(|v| v.as_u64()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Band {
    Notify,
    Urgent,
}

/// 状态机：输入当前 used/thresholds/文件指纹，返回新 state 和要注入的档位。
pub fn decide(
    used: u64,
    thresholds: &Thresholds,
    prev: &GuardState,
    fp: &Fingerprint,
    now: u64,
) -> (GuardState, Option<Band>) {
    let mut s = prev.clone();
    if s.epoch == 0 {
        s.epoch = 1;
    }

    // 上下文明显回落（压缩或清上下文）→ 进入新一轮，允许再次提醒
    if (s.band85_notified_at.is_some() || s.saved || s.band90_notified_at.is_some())
        && used < thresholds.reset_at
    {
        s.epoch = s.epoch.saturating_add(1);
        s.band85_notified_at = None;
        s.baseline_fp = None;
        s.saved = false;
        s.saved_at = None;
        s.band90_notified_at = None;
        s.last_seen_fp = None;
    }

    // 0.85 提醒后，.handoff/latest.md 指纹变化即视为已写（saved 单调保持；baseline_fp 不覆盖）
    if s.band85_notified_at.is_some() && !s.saved && fp.exists {
        let changed = match &s.baseline_fp {
            None => true,
            Some(base) => !base.exists || base.hash != fp.hash,
        };
        if changed {
            s.saved = true;
            s.saved_at = Some(now);
            s.last_seen_fp = Some(fp.clone());
        }
    }

    let mut output = None;
    if used >= thresholds.notify_at && s.band85_notified_at.is_none() {
        s.band85_notified_at = Some(now);
        s.baseline_fp = Some(fp.clone());
        s.saved = false;
        s.saved_at = None;
        if used >= thresholds.urgent_at {
            // 一次跳过 0.85 直接到 0.90 以上：直接发 90 档提醒，避免连续两次提醒
            s.band90_notified_at = Some(now);
            output = Some(Band::Urgent);
        } else {
            s.band90_notified_at = None;
            output = Some(Band::Notify);
        }
    } else if used >= thresholds.urgent_at
        && s.band85_notified_at.is_some()
        && s.band90_notified_at.is_none()
        && !s.saved
    {
        s.band90_notified_at = Some(now);
        output = Some(Band::Urgent);
    }
    s.last_used = Some(used);
    (s, output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::logic::guard::thresholds::compute_thresholds;

    fn fp_missing() -> Fingerprint {
        Fingerprint::none()
    }

    fn fp_with_hash(hash: &str) -> Fingerprint {
        Fingerprint {
            exists: true,
            size: 10,
            mtime_ms: 1,
            hash: hash.to_string(),
        }
    }

    #[test]
    fn state_machine_lifecycle() {
        let t = compute_thresholds(Some(500_000), None, None);
        let mut state = GuardState {
            epoch: 1,
            ..GuardState::default()
        };

        let (s, out) = decide(300_000, &t, &state, &fp_missing(), 1);
        state = s;
        assert_eq!(out, None);

        let (s, out) = decide(386_750, &t, &state, &fp_missing(), 2);
        state = s;
        assert_eq!(out, Some(Band::Notify));
        assert!(!state.saved);

        let (s, out) = decide(390_000, &t, &state, &fp_missing(), 3);
        state = s;
        assert_eq!(out, None);
        assert!(!state.saved);

        let (s, out) = decide(392_000, &t, &state, &fp_with_hash("aaa"), 4);
        state = s;
        assert_eq!(out, None);
        assert!(state.saved);

        let (s, out) = decide(410_000, &t, &state, &fp_with_hash("aaa"), 5);
        state = s;
        assert_eq!(out, None);
        assert_eq!(state.band90_notified_at, None);

        // 压缩/清上下文回落 → 重置进入新一轮
        let (s, out) = decide(300_000, &t, &state, &fp_with_hash("aaa"), 6);
        state = s;
        assert_eq!(out, None);
        assert_eq!(state.epoch, 2);
        assert_eq!(state.band85_notified_at, None);
        assert!(!state.saved);
        assert_eq!(state.last_seen_fp, None);

        // 新一轮正常 85 → 未写 → 90
        let (s, out) = decide(386_750, &t, &state, &fp_with_hash("aaa"), 7);
        state = s;
        assert_eq!(out, Some(Band::Notify));
        let (s, out) = decide(409_500, &t, &state, &fp_with_hash("aaa"), 8);
        state = s;
        assert_eq!(out, Some(Band::Urgent));
        let (s, out) = decide(420_000, &t, &state, &fp_with_hash("aaa"), 9);
        assert_eq!(out, None);
        assert_eq!(s.band90_notified_at, Some(8));
    }

    #[test]
    fn jump_to_urgent_emits_only_90_once() {
        let t = compute_thresholds(Some(500_000), None, None);
        let state = GuardState {
            epoch: 1,
            ..GuardState::default()
        };
        let (s, out) = decide(420_000, &t, &state, &fp_missing(), 1);
        assert_eq!(out, Some(Band::Urgent));
        assert_eq!(s.band85_notified_at, Some(1));
        assert_eq!(s.band90_notified_at, Some(1));
        let (_, out) = decide(430_000, &t, &s, &fp_missing(), 2);
        assert_eq!(out, None);
    }

    #[test]
    fn state_json_round_trip() {
        let state = GuardState {
            epoch: 2,
            band85_notified_at: Some(100),
            baseline_fp: Some(fp_with_hash("abc")),
            saved: true,
            saved_at: Some(200),
            band90_notified_at: None,
            last_seen_fp: Some(fp_missing()),
            last_used: Some(400_000),
        };
        let parsed = GuardState::from_json(&state.to_json());
        assert_eq!(parsed, state);
    }

    #[test]
    fn fnv_hash_is_stable() {
        assert_eq!(fnv1a64_hex(b""), "cbf29ce484222325");
        assert_eq!(fnv1a64_hex(b"a"), "af63dc4c8601ec8c");
        assert_ne!(fnv1a64_hex(b"abc"), fnv1a64_hex(b"abd"));
    }

    #[test]
    fn tiny_threshold_emits_once_and_does_not_loop() {
        // contextWindow=35,000 → T_auto=1,000 → notify=850 / urgent=900 / reset=800
        let t = crate::logic::guard::thresholds::compute_thresholds(Some(35_000), None, None);
        assert_eq!(t.auto_compact_threshold, 1_000);
        let state = GuardState { epoch: 1, ..GuardState::default() };
        let (s, out) = decide(1_000, &t, &state, &fp_missing(), 1);
        assert_eq!(out, Some(Band::Urgent)); // 首次跨过就 ≥ urgent，只发 90 档
        let (s, out) = decide(1_500, &t, &s, &fp_missing(), 2);
        assert_eq!(out, None); // 不重复
        // 极端退化：T_auto=1 → notify/urgent/reset 全为 0 时仍不 panic，只发一次
        let t1 = crate::logic::guard::thresholds::compute_thresholds(Some(34_001), None, None);
        assert_eq!(t1.auto_compact_threshold, 1);
        let (s1, out1) = decide(100, &t1, &GuardState { epoch: 1, ..GuardState::default() }, &fp_missing(), 1);
        assert_eq!(out1, Some(Band::Urgent));
        let (_, out2) = decide(100, &t1, &s1, &fp_missing(), 2);
        assert_eq!(out2, None);
    }
}
