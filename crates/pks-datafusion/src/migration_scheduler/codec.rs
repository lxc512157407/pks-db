use super::*;
pub fn hash_key(s: &str) -> i64 {
    s.bytes()
        .map(|b| b as i64)
        .fold(0i64, |a, b| a.wrapping_add(b))
}

pub fn rule_to_values(rule: &ScheduleRule) -> HashMap<String, serde_json::Value> {
    use serde_json::json;
    HashMap::from([
        ("rule_id".into(), json!(rule.rule_id)),
        ("name".into(), json!(rule.name)),
        ("cron".into(), json!(rule.cron)),
        ("source".into(), json!(rule.source)),
        ("format".into(), json!(rule.format)),
        ("target_table".into(), json!(rule.target_table)),
        ("write_mode".into(), json!(rule.write_mode)),
        ("enabled".into(), json!(rule.enabled)),
        ("incremental".into(), json!(rule.incremental)),
        (
            "timestamp_field".into(),
            rule.timestamp_field
                .clone()
                .map(serde_json::Value::String)
                .unwrap_or(serde_json::Value::Null),
        ),
        (
            "last_sync_time".into(),
            rule.last_sync_time
                .clone()
                .map(serde_json::Value::String)
                .unwrap_or(serde_json::Value::Null),
        ),
        ("max_retries".into(), json!(rule.max_retries)),
        ("retry_backoff_secs".into(), json!(rule.retry_backoff_secs)),
        (
            "notify_url".into(),
            rule.notify_url
                .clone()
                .map(serde_json::Value::String)
                .unwrap_or(serde_json::Value::Null),
        ),
        (
            "last_run_at".into(),
            rule.last_run_at
                .clone()
                .map(serde_json::Value::String)
                .unwrap_or(serde_json::Value::Null),
        ),
        ("created_at".into(), json!(rule.created_at)),
    ])
}

pub fn values_to_rule(map: &HashMap<String, CompactValue>) -> PksResult<ScheduleRule> {
    let get_str = |k: &str| {
        map.get(k)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string()
    };
    let get_opt_str = |k: &str| {
        map.get(k).and_then(|v| {
            if v.is_null() {
                None
            } else {
                v.as_str().map(|s| s.to_string())
            }
        })
    };
    let get_bool = |k: &str| map.get(k).and_then(|v| v.as_bool()).unwrap_or(true);
    let get_i64 = |k: &str| map.get(k).and_then(|v| v.as_i64()).unwrap_or(0);

    Ok(ScheduleRule {
        rule_id: get_str("rule_id"),
        name: get_str("name"),
        cron: get_str("cron"),
        source: get_str("source"),
        format: get_str("format"),
        target_table: get_str("target_table"),
        write_mode: get_str("write_mode"),
        enabled: get_bool("enabled"),
        incremental: get_bool("incremental"),
        timestamp_field: get_opt_str("timestamp_field"),
        last_sync_time: get_opt_str("last_sync_time"),
        max_retries: get_i64("max_retries") as i32,
        retry_backoff_secs: get_i64("retry_backoff_secs") as i32,
        notify_url: get_opt_str("notify_url"),
        last_run_at: get_opt_str("last_run_at"),
        created_at: get_str("created_at"),
    })
}

pub fn row_to_map(row: &crate::storage::pks_backend::Row) -> HashMap<String, CompactValue> {
    row.field_names
        .iter()
        .zip(row.values.iter())
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

// ===== 测试 =====

