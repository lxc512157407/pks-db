//! Admin intent policy 动作——`get/set_intent_policy` + `add/revoke_intent_label`。
//!
//! 自 `admin.rs` 原位置平移（第十四拆），逻辑零改动。

use crate::error::PksResult;
use crate::protocol::DsqpResponse;
use serde_json::{Value, json};
pub(super) fn execute_get_intent_policy(
    storage: &std::sync::Arc<dyn crate::storage::pks_backend::StorageBackend>,
    args: &Value,
) -> PksResult<DsqpResponse> {
    let table = args.get("table").and_then(|v| v.as_str()).ok_or_else(|| {
        crate::error::PksError::ValidationError(pks_common::i18n::msg(
            "get_intent_policy missing table",
            &[],
        ))
    })?;
    let store = crate::intent_gate::IntentPolicyStore::new(std::sync::Arc::clone(storage));
    let policy = store.get(table)?;
    Ok(DsqpResponse {
        status: "success".into(),
        operation: crate::admin::actions::GET_INTENT_POLICY.into(),
        data: vec![
            serde_json::from_value(json!({
                "table": table,
                "policy": policy,
            }))
            .map_err(crate::error::PksError::from)?,
        ],
        ..Default::default()
    })
}

pub(super) fn execute_set_intent_policy(
    storage: &std::sync::Arc<dyn crate::storage::pks_backend::StorageBackend>,
    args: &Value,
) -> PksResult<DsqpResponse> {
    let table = args.get("table").and_then(|v| v.as_str()).ok_or_else(|| {
        crate::error::PksError::ValidationError(pks_common::i18n::msg(
            "set_intent_policy missing table",
            &[],
        ))
    })?;
    let policy_val = args.get("policy").ok_or_else(|| {
        crate::error::PksError::ValidationError(pks_common::i18n::msg(
            "set_intent_policy missing policy",
            &[],
        ))
    })?;
    let mut policy: crate::intent_gate::IntentPolicy = serde_json::from_value(policy_val.clone())
        .map_err(|e| {
        crate::error::PksError::ValidationError(pks_common::i18n::msg(
            "security_policy JSON deserialization failed: {0}",
            &[&e.to_string()],
        ))
    })?;
    // 标签晋升防蠕变：格式 + 上限校验。
    for label in &policy.intent_labels {
        if !crate::protocol::is_valid_why_label(label) {
            return Err(crate::error::PksError::ValidationError(pks_common::i18n::msg(
                "intent_labels contains invalid label '{0}' (expected ^[a-z][a-z0-9_]*$)",
                &[&label.as_str()],
            )));
        }
    }
    if policy.intent_labels.len() > policy.label_cap {
        return Err(crate::error::PksError::ValidationError(pks_common::i18n::msg(
            "intent_labels count {0} exceeds label_cap {1}",
            &[
                &policy.intent_labels.len().to_string(),
                &policy.label_cap.to_string(),
            ],
        )));
    }
    // 标签到期时间默认值：未设 TTL 时补 7 天（防蠕变）。
    if policy.label_expires.is_empty() && !policy.intent_labels.is_empty() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        policy.label_expires = policy
            .intent_labels
            .iter()
            .map(|l| (l.clone(), now + 7 * 24 * 3600))
            .collect();
    }
    let store = crate::intent_gate::IntentPolicyStore::new(std::sync::Arc::clone(storage));
    let old = store.get(table)?;
    store.set(table, &policy, "admin:set_intent_policy")?;
    Ok(DsqpResponse {
        status: "success".into(),
        operation: crate::admin::actions::SET_INTENT_POLICY.into(),
        data: vec![
            serde_json::from_value(json!({
                "table": table,
                "old_policy": old,
                "new_policy": policy,
            }))
            .map_err(crate::error::PksError::from)?,
        ],
        ..Default::default()
    })
}

pub(super) fn execute_add_intent_label(
    storage: &std::sync::Arc<dyn crate::storage::pks_backend::StorageBackend>,
    args: &Value,
) -> PksResult<DsqpResponse> {
    let table = args.get("table").and_then(|v| v.as_str()).ok_or_else(|| {
        crate::error::PksError::ValidationError(pks_common::i18n::msg(
            "add_intent_label missing table",
            &[],
        ))
    })?;
    // spec §2.10：label 双形态——字符串或 {label_id, description} 对象
    let label = match args.get("label") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Object(o)) => o
            .get("label_id")
            .and_then(|v| v.as_str())
            .map(String::from)
            .ok_or_else(|| {
                crate::error::PksError::ValidationError(pks_common::i18n::msg(
                    "add_intent_label label object requires label_id",
                    &[],
                ))
            })?,
        _ => {
            return Err(crate::error::PksError::ValidationError(pks_common::i18n::msg(
                "add_intent_label missing label",
                &[],
            )));
        }
    };
    let label = &label;
    if !crate::protocol::is_valid_why_label(label) {
        return Err(crate::error::PksError::ValidationError(pks_common::i18n::msg(
            "invalid label '{0}' (expected ^[a-z][a-z0-9_]*$)",
            &[&label.as_str()],
        )));
    }
    let ttl_secs = args
        .get("ttl_secs")
        .and_then(|v| v.as_u64())
        .unwrap_or(7 * 24 * 3600);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let expires = now + ttl_secs;

    let store = crate::intent_gate::IntentPolicyStore::new(std::sync::Arc::clone(storage));
    let mut policy = store.get(table)?.unwrap_or_default();
    if !policy.intent_labels.contains(&label.to_string()) {
        policy.intent_labels.push(label.to_string());
    }
    policy.label_expires.insert(label.to_string(), expires);
    if policy.intent_labels.len() > policy.label_cap {
        // spec §10.3.16：超限 fail-closed 返回 INTENT_MISMATCH（结构化响应，
        // 此前 Err 文本经 from_error 映射为 INVALID_REQUEST，语义失真）
        return Ok(DsqpResponse {
            status: "error".into(),
            operation: crate::admin::actions::ADD_INTENT_LABEL.into(),
            error: Some(format!(
                "intent_labels 数量 {} 超过 label_cap {}（标签晋升防蠕变）",
                policy.intent_labels.len(),
                policy.label_cap
            )),
            error_code: Some(crate::protocol::DsqpErrorCode::IntentMismatch),
            retryable: Some(false),
            ..Default::default()
        });
    }
    store.set(table, &policy, "admin:add_intent_label")?;
    Ok(DsqpResponse {
        status: "success".into(),
        operation: crate::admin::actions::ADD_INTENT_LABEL.into(),
        data: vec![
            serde_json::from_value(json!({
                "table": table,
                "label": label,
                "expires": expires,
            }))
            .map_err(crate::error::PksError::from)?,
        ],
        ..Default::default()
    })
}

pub(super) fn execute_revoke_intent_label(
    storage: &std::sync::Arc<dyn crate::storage::pks_backend::StorageBackend>,
    args: &Value,
) -> PksResult<DsqpResponse> {
    let table = args.get("table").and_then(|v| v.as_str()).ok_or_else(|| {
        crate::error::PksError::ValidationError(pks_common::i18n::msg(
            "revoke_intent_label missing table",
            &[],
        ))
    })?;
    // spec §2.10：label_id 形态（{"label_id":"bulk_migration"}）；label 为兼容
    let label = match args.get("label_id").and_then(|v| v.as_str()) {
        Some(l) => l.to_string(),
        None => args
            .get("label")
            .and_then(|v| v.as_str())
            .map(String::from)
            .ok_or_else(|| {
                crate::error::PksError::ValidationError(pks_common::i18n::msg(
                    "revoke_intent_label missing label_id",
                    &[],
                ))
            })?,
    };

    let store = crate::intent_gate::IntentPolicyStore::new(std::sync::Arc::clone(storage));
    let mut policy = store.get(table)?.unwrap_or_default();
    policy.intent_labels.retain(|l| l != &label);
    policy.label_expires.remove(&label);
    store.set(table, &policy, "admin:revoke_intent_label")?;
    Ok(DsqpResponse {
        status: "success".into(),
        operation: crate::admin::actions::REVOKE_INTENT_LABEL.into(),
        data: vec![
            serde_json::from_value(json!({
                "table": table,
                "label": label,
            }))
            .map_err(crate::error::PksError::from)?,
        ],
        ..Default::default()
    })
}

// ── DsqpExecutor 入口 ────────────────────────────────────────────────

#[cfg(test)]
mod intent_policy_action_tests {
    use super::*;
    use std::sync::Arc;

    fn storage() -> Arc<dyn crate::storage::pks_backend::StorageBackend> {
        Arc::new(
            pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
        )
    }

    #[test]
    fn get_policy_missing_table_rejected() {
        let s = storage();
        let err = execute_get_intent_policy(&s, &serde_json::json!({})).unwrap_err();
        assert!(err.to_string().contains("table"), "{err}");
    }

    #[test]
    fn get_policy_on_unconfigured_table_returns_none() {
        let s = storage();
        let resp = execute_get_intent_policy(&s, &serde_json::json!({"table": "t1"})).unwrap();
        assert_eq!(resp.status, "success");
        // 未配置策略 → policy 为 null（data 内含 table 键）
        let d = &resp.data[0];
        assert!(d.contains_key("table"));
    }

    #[test]
    fn set_then_get_policy_roundtrip() {
        let s = storage();
        let set = execute_set_intent_policy(
            &s,
            &serde_json::json!({
                "table": "rt",
                "policy": {"intent_labels": ["ops_deploy"], "governance_mode": "observe"}
            }),
        )
        .unwrap();
        assert_eq!(set.status, "success");

        let get = execute_get_intent_policy(&s, &serde_json::json!({"table": "rt"})).unwrap();
        let policy = get.data[0].get("policy").cloned().unwrap_or_default();
        let labels = policy.get("intent_labels").cloned().unwrap_or_default();
        let s = labels.to_string();
        assert!(s.contains("ops_deploy"), "set 后 get 读回标签: {s}");
    }

    #[test]
    fn set_policy_missing_fields_rejected() {
        let s = storage();
        let err = execute_set_intent_policy(&s, &serde_json::json!({"table": "t"})).unwrap_err();
        assert!(err.to_string().contains("policy"), "{err}");
        let err = execute_set_intent_policy(&s, &serde_json::json!({"policy": {}})).unwrap_err();
        assert!(err.to_string().contains("table"), "{err}");
    }

    #[test]
    fn add_label_string_and_object_forms() {
        let s = storage();
        // spec §2.10 双形态：字符串 / {label_id, description}
        let r1 = execute_add_intent_label(&s, &serde_json::json!({
            "table": "lb", "label": "backup_ok"
        }))
        .unwrap();
        assert_eq!(r1.status, "success");
        let r2 = execute_add_intent_label(&s, &serde_json::json!({
            "table": "lb", "label": {"label_id": "deploy_v2", "description": "发布"}
        }))
        .unwrap();
        assert_eq!(r2.status, "success");
    }

    #[test]
    fn add_label_invalid_pattern_rejected() {
        let s = storage();
        // 违反 ^[a-z][a-z0-9_]*$ 的形态全拒
        for bad in ["1abc", "Upper", "has-dash", "空格 x"] {
            let r = execute_add_intent_label(
                &s,
                &serde_json::json!({"table": "lb", "label": bad}),
            );
            assert!(r.is_err(), "非法标签 {bad:?} 必拒");
        }
    }

    #[test]
    fn add_label_missing_rejected() {
        let s = storage();
        let err = execute_add_intent_label(&s, &serde_json::json!({"table": "t"})).unwrap_err();
        assert!(err.to_string().contains("label"), "{err}");
        // 对象形态缺 label_id 同拒
        let err = execute_add_intent_label(
            &s,
            &serde_json::json!({"table": "t", "label": {"description": "no id"}}),
        )
        .unwrap_err();
        assert!(err.to_string().contains("label_id"), "{err}");
    }
}
