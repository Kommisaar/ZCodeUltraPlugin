//! 消息可见性规则：用户/助手可见文本，排除隐藏、合成与非可见来源。

use serde_json::Value;

pub(crate) fn is_visible_message(data: &Value) -> bool {
    let Some(obj) = data.as_object() else {
        return false;
    };
    if obj.get("synthetic").map(|v| v == &Value::Bool(true)).unwrap_or(false) {
        return false;
    }
    if matches!(
        obj.get("visibility").and_then(Value::as_str),
        Some("model-only") | Some("hidden")
    ) {
        return false;
    }
    if let Some(semantics) = obj.get("semantics").and_then(Value::as_object) {
        let ui = semantics.get("uiVisibility").and_then(Value::as_str);
        let transcript = semantics.get("transcriptVisibility").and_then(Value::as_str);
        if ui == Some("hidden") || transcript == Some("hidden") {
            return false;
        }
        if ui == Some("visible") || transcript == Some("visible") {
            return true;
        }
    }
    matches!(
        obj.get("role").and_then(Value::as_str),
        Some("user") | Some("assistant")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn visibility_rules_match_compact_contract() {
        let user = json!({"role": "user"});
        assert!(is_visible_message(&user));
        assert!(is_visible_message(&json!({"role": "assistant"})));
        assert!(!is_visible_message(&json!({"role": "system"})));
        assert!(!is_visible_message(&json!({"role": "user", "synthetic": true})));
        assert!(!is_visible_message(&json!({"role": "user", "visibility": "model-only"})));
        assert!(!is_visible_message(&json!({"role": "user", "visibility": "hidden"})));
        assert!(!is_visible_message(&json!({"role": "user", "semantics": {"uiVisibility": "hidden"}})));
        assert!(is_visible_message(&json!({"role": "system", "semantics": {"transcriptVisibility": "visible"}})));
    }
}
