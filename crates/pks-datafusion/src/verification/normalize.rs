use super::*;
/// 将一行 JSON 规范化为可比较的字符串（字段名排序后序列化，消除字段顺序差异）。
///
/// 规范化时剔除系统/物理字段：
/// - `id`/`_id`：源侧作为字段、目标侧作为 Row.key 存储，两侧形态不同会导致误判
/// - `_pks_*`：系统注入列（如 `_pks_uid`），非用户业务数据
pub(crate) fn normalize_row(row: &serde_json::Value) -> String {
    let mut obj = match row.as_object() {
        Some(o) => o.clone(),
        None => return row.to_string(),
    };
    // 剔除物理键/系统列（源里有 id 字段、目标里是 Row.key，系统列两侧可能不一致）
    obj.retain(|k, _| k != "id" && k != "_id" && !k.starts_with("_pks_"));
    // 数值规范化：100.0 和 100 视为相等（转字符串后统一）
    for (_, v) in obj.iter_mut() {
        if let Some(f) = v.as_f64()
            && f.fract() == 0.0 && f.abs() < i64::MAX as f64 {
                *v = serde_json::json!(f as i64);
            }
    }
    // BTreeMap 自动按键排序
    let sorted: std::collections::BTreeMap<&String, &serde_json::Value> = obj.iter().collect();
    serde_json::to_string(&sorted).unwrap_or_default()
}

/// 将行列表转为「规范化行 → 出现次数」的 multiset。
pub(crate) fn rows_to_normalized_set(rows: &[serde_json::Value]) -> std::collections::HashMap<String, usize> {
    let mut set: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for row in rows {
        let key = normalize_row(row);
        *set.entry(key).or_insert(0) += 1;
    }
    set
}

/// 比较两个 JSON 值，返回状态 + 差异说明。
///
/// 判定规则：
/// - 完全相等 → Consistent
/// - 数字近似相等（如 100.0 == 100）→ Consistent
/// - 小数位差异（如 100.5 vs 100）→ Warning（精度差异）
/// - 其余 → Mismatch
#[allow(dead_code)] // 抽样比对助手：当前由测试与人工核验路径消费
pub(crate) fn compare_values(
    source: &serde_json::Value,
    target: &serde_json::Value,
) -> (SampleStatus, String) {
    // Null 处理
    if source.is_null() && target.is_null() {
        return (SampleStatus::Consistent, String::new());
    }
    if source.is_null() || target.is_null() {
        return (
            SampleStatus::Mismatch,
            format!(
                "null difference: source={} target={}",
                value_brief(source),
                value_brief(target)
            ),
        );
    }

    // 完全相等
    if source == target {
        return (SampleStatus::Consistent, String::new());
    }

    // 数字比较（int vs float 等）
    if let (Some(s), Some(t)) = (source.as_f64(), target.as_f64()) {
        if (s - t).abs() < f64::EPSILON {
            return (SampleStatus::Consistent, String::new());
        }
        let diff = (s - t).abs();
        // 小数位差异（如 100.5 vs 100）→ 精度警告
        if diff < 1.0 && (s.fract() != 0.0 || t.fract() != 0.0) {
            return (
                SampleStatus::Warning,
                format!("numeric precision difference: source={s} target={t} (diff {diff})"),
            );
        }
        return (
            SampleStatus::Mismatch,
            format!("numeric mismatch: source={s} target={t}"),
        );
    }

    // 类型不同但值不同
    (
        SampleStatus::Mismatch,
        format!(
            "value difference: source={} target={}",
            value_brief(source),
            value_brief(target)
        ),
    )
}

/// 取 JSON 值的简短表示（用于差异说明，避免超长）。
#[allow(dead_code)] // compare_values 的输出格式化助手（同上）
pub(crate) fn value_brief(v: &serde_json::Value) -> String {
    let s = v.to_string();
    if s.len() > 50 {
        format!("{}...", &s[..50])
    } else {
        s
    }
}

// ===== 单元测试 =====

