//! JOIN 辅助函数模块 - 路径验证、行投影、Hash map 构建等 JOIN 操作辅助函数

use crate::entity::{JoinHop, RelationGraph};
use crate::error::{PksError, PksResult};
use crate::protocol::DsqpResponse;
use crate::storage::pks_backend::Row;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// 验证所有关联表都有可达的 JOIN 路径，返回路径映射
///
/// 接收实例级 `relation_graph` 以查询 JOIN 路径（Plan 4 P4.R1：替代全局 RELATION_GRAPH）。
pub(super) fn validate_join_paths(
    source_table: &str,
    join_tables: &[String],
    via: &HashMap<String, String>,
    relation_graph: &RelationGraph,
) -> PksResult<HashMap<String, Vec<JoinHop>>> {
    let paths =
        crate::entity::find_join_paths(relation_graph, source_table, join_tables, Some(via));
    for t in join_tables {
        if !paths.contains_key(t) {
            return Err(PksError::ValidationError(format!(
                "no association path found from {} to {}",
                source_table, t
            )));
        }
    }
    Ok(paths)
}

/// 收集所有 JOIN key 字段名（取每条路径第一跳的 source_key）
pub(super) fn collect_join_keys(paths: &HashMap<String, Vec<JoinHop>>) -> HashSet<String> {
    paths
        .values()
        .filter_map(|p| p.first())
        .map(|hop| hop.source_key.clone())
        .collect()
}

/// 将主表行投影为初始结果行（保留用户指定字段和 JOIN key）
pub(super) fn build_initial_result_rows(
    main_rows: &[Row],
    main_fields: Option<&Vec<String>>,
    join_keys: &HashSet<String>,
) -> Vec<HashMap<String, Value>> {
    main_rows
        .iter()
        .map(|r| {
            if let Some(fields) = main_fields {
                r.iter()
                    .filter(|(k, _)| {
                        fields.iter().any(|f| f.as_str() == *k)
                            || join_keys.iter().any(|j| j.as_str() == *k)
                    })
                    .map(|(k, v)| (k.to_string(), v.to_json_value()))
                    .collect()
            } else {
                r.iter()
                    .map(|(k, v)| (k.to_string(), v.to_json_value()))
                    .collect()
            }
        })
        .collect()
}

/// 解析多跳路径中某一跳的 JOIN key 在结果行中的字段名
pub(super) fn resolve_hop_join_key_field(path: &[JoinHop], hop_idx: usize) -> String {
    if hop_idx == 0 {
        // get(0) 防御性访问：path 为空时回退空串（调用方本应保证非空）
        path.first()
            .map(|h| h.source_key.clone())
            .unwrap_or_default()
    } else {
        // get(hop_idx-1) / get(hop_idx) 防御性访问，越界时回退空串
        match (path.get(hop_idx - 1), path.get(hop_idx)) {
            (Some(prev), Some(cur)) => format!("{}.{}", prev.table, cur.source_key),
            _ => String::new(),
        }
    }
}

/// 从结果行中收集指定字段的值列表
pub(super) fn collect_join_values(
    result_rows: &[HashMap<String, Value>],
    join_key_field: &str,
) -> Vec<Value> {
    result_rows
        .iter()
        .filter_map(|row| row.get(join_key_field).cloned())
        .collect()
}

/// 构建 JOIN 操作的响应
///
/// BATCH10-🟡-1: 增加 `truncated` 标记，当结果集因 MAX_JOIN_RESULT_ROWS 上限被截断时设为 true。
pub(super) fn build_join_response(
    result_rows: Vec<HashMap<String, Value>>,
    table: &str,
    truncated: bool,
) -> PksResult<DsqpResponse> {
    let total = result_rows.len() as u64;
    let mut response = DsqpResponse {
        status: "success".into(),
        data: result_rows,
        total: Some(total),
        operation: "join".into(),
        table: table.to_string(),
        error: None,
        error_code: None,
        ..Default::default()
    };
    if truncated {
        response.truncated = Some(true);
    }
    Ok(response)
}

/// 批量提取目标表 join key 列并构建 hash map（FFX 向量化 JOIN 阶段 1）
pub(super) fn build_target_hash_map(
    target_rows: &[HashMap<String, Value>],
    target_key: &str,
    target_prefix: &str,
    target_fields: Option<&Vec<String>>,
) -> HashMap<Value, Vec<HashMap<String, Value>>> {
    let estimated_cap = (target_rows.len() * 4 / 3).max(64);
    let mut target_map: HashMap<Value, Vec<HashMap<String, Value>>> =
        HashMap::with_capacity(estimated_cap);

    for row in target_rows {
        if let Some(key_val) = row.get(target_key) {
            // P2x：跳过 NULL join key——SQL 连接语义 NULL 与任何值（含 NULL）不
            // 相等。原实现 Null 键照常入 map，主表 Null 行探测经 value.rs
            // eq_json 的 (Null,Null)=>true 命中 → 两侧含 NULL 时多出行（INNER
            // 出假匹配、LEFT 出匹配行而非 null 扩展行）。
            if key_val.is_null() {
                continue;
            }
            let projected: HashMap<String, Value> = match target_fields {
                Some(fields) => row
                    .iter()
                    .filter(|(k, _)| fields.iter().any(|f| f.as_str() == *k))
                    .map(|(k, v)| (format!("{}.{}", target_prefix, k), v.clone()))
                    .collect(),
                None => row
                    .iter()
                    .map(|(k, v)| (format!("{}.{}", target_prefix, k), v.clone()))
                    .collect(),
            };
            target_map
                .entry(key_val.clone())
                .or_default()
                .push(projected);
        }
    }
    target_map
}

/// 构建 null row 模板（LEFT JOIN 使用，将未匹配行填充为 Null）
///
/// P2x 修复（schema 抖动）：原实现纯数据驱动——target_map 为空（目标表空/
/// 过滤后无行）时返回空 map，未匹配行整体丢失目标列，同一查询的列集随
/// "目标侧有无匹配行"变化。增加 schema 兜底：无样本行时按 target_fields
/// 构造全 Null 目标列（命名与 hash map 投影的 `prefix.field` 口径一致）。
pub(super) fn build_null_row_template(
    target_map: &HashMap<Value, Vec<HashMap<String, Value>>>,
    target_prefix: &str,
    target_fields: Option<&Vec<String>>,
    is_left_join: bool,
) -> HashMap<String, Value> {
    if !is_left_join {
        return HashMap::new();
    }
    if let Some(sample) = target_map.values().flatten().next() {
        return sample.keys().map(|k| (k.clone(), Value::Null)).collect();
    }
    match target_fields {
        Some(fields) => fields
            .iter()
            .map(|f| (format!("{}.{}", target_prefix, f), Value::Null))
            .collect(),
        None => HashMap::new(),
    }
}

/// JOIN 结果集行数上限（防止笛卡尔积爆炸）
///
/// M13 修复：之前无结果集限制，大表 JOIN 的笛卡尔积可能导致 OOM。
/// 超过此上限时截断并返回已匹配的结果（调用方可通过 total 字段感知截断）。
pub(super) const MAX_JOIN_RESULT_ROWS: usize = 100_000;

/// 向量化匹配主表行与目标 hash map（FFX 向量化 JOIN 阶段 3）
///
/// M13 修复：添加结果集上限保护，超过 MAX_JOIN_RESULT_ROWS 时停止追加，
/// 避免笛卡尔积爆炸导致 OOM。
pub(super) fn match_and_merge_rows(
    main_rows: &[HashMap<String, Value>],
    target_map: &HashMap<Value, Vec<HashMap<String, Value>>>,
    null_row: &HashMap<String, Value>,
    join_key: &str,
    is_left_join: bool,
) -> Vec<HashMap<String, Value>> {
    let mut result = Vec::with_capacity(main_rows.len());
    for row in main_rows {
        if let Some(kv) = row.get(join_key) {
            if let Some(matching) = target_map.get(kv) {
                for matched in matching {
                    // M13: 结果集上限保护
                    if result.len() >= MAX_JOIN_RESULT_ROWS {
                        return result;
                    }
                    let mut merged = row.clone();
                    merged.extend(matched.clone());
                    result.push(merged);
                }
            } else if is_left_join {
                if result.len() >= MAX_JOIN_RESULT_ROWS {
                    return result;
                }
                let mut merged = row.clone();
                merged.extend(null_row.clone());
                result.push(merged);
            }
        } else if is_left_join {
            if result.len() >= MAX_JOIN_RESULT_ROWS {
                return result;
            }
            let mut merged = row.clone();
            merged.extend(null_row.clone());
            result.push(merged);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// P2x 回归（join NULL 键）：原实现 Null join key 照常入 hash map，
    /// 主表 Null 行经 eq_json 的 (Null,Null)=>true 命中，导致 INNER JOIN
    /// 出假匹配行。修复后 Null 键跳过不入 map。
    #[test]
    fn build_target_hash_map_skips_null_keys() {
        let target_rows: Vec<HashMap<String, Value>> = vec![
            HashMap::from([
                ("id".to_string(), json!(1)),
                ("name".to_string(), json!("a")),
            ]),
            HashMap::from([
                ("id".to_string(), Value::Null),
                ("name".to_string(), json!("null_key")),
            ]),
            HashMap::from([
                ("id".to_string(), json!(2)),
                ("name".to_string(), json!("b")),
            ]),
        ];

        let result = build_target_hash_map(&target_rows, "id", "t", None);

        assert_eq!(result.len(), 2, "Null key should be skipped");
        assert!(result.contains_key(&json!(1)));
        assert!(result.contains_key(&json!(2)));
        assert!(!result.contains_key(&Value::Null));
    }

    /// P2x 回归（schema 抖动）：LEFT JOIN 目标表为空时，原实现返回空 map，
    /// 导致未匹配行的目标列整体丢失。修复后按 target_fields 兜底构造全 Null 列集。
    #[test]
    fn build_null_row_template_schema_stability_with_fields() {
        let empty_map: HashMap<Value, Vec<HashMap<String, Value>>> = HashMap::new();
        let target_fields = vec!["id".to_string(), "name".to_string()];

        let template = build_null_row_template(&empty_map, "t", Some(&target_fields), true);

        assert_eq!(template.len(), 2);
        assert_eq!(template.get("t.id"), Some(&Value::Null));
        assert_eq!(template.get("t.name"), Some(&Value::Null));
    }

    /// 无 target_fields 时返回空 map（旧行为）
    #[test]
    fn build_null_row_template_without_fields_returns_empty() {
        let empty_map: HashMap<Value, Vec<HashMap<String, Value>>> = HashMap::new();

        let template = build_null_row_template(&empty_map, "t", None, true);

        assert!(template.is_empty());
    }
}
