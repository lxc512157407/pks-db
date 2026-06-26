/// 过滤扫描辅助函数
use crate::entity;
use crate::error::{PksError, PksResult};
use crate::protocol::{parse_filter, FilterOp};
use crate::storage::bitcask_backend::open::BitcaskBackend;
use crate::storage::bitcask_backend::serialize::{
    deserialize_row_shared, raw_field_matches_binary,
};
use crate::storage::bitcask_backend::utils::get_field_names;
use crate::storage::pks_backend::{CompactValue, Row};
use serde_json::Value;
use std::collections::HashMap;

/// 判断过滤操作是否支持二进制匹配
pub(super) fn is_binary_supported_op(op: &FilterOp) -> bool {
    matches!(
        op,
        FilterOp::Eq(_)
            | FilterOp::Ne(_)
            | FilterOp::Gt(_)
            | FilterOp::Gte(_)
            | FilterOp::Lt(_)
            | FilterOp::Lte(_)
            | FilterOp::IsNull(_)
    )
}

/// 从过滤值和 FilterOp 中提取用于二进制比较的 CompactValue
///
/// 对范围运算符（$gt/$gte/$lt/$lte/$between），提取内部数值而非整个 JSON 对象。
/// 对简单值（Eq/In 等），保持原始 from_json_value 转换。
pub(super) fn extract_filter_cv(val: &Value, op: &FilterOp) -> CompactValue {
    match op {
        FilterOp::Gt(v) | FilterOp::Gte(v) | FilterOp::Lt(v) | FilterOp::Lte(v) => {
            CompactValue::I64(*v as i64)
        }
        FilterOp::Between(lo, _hi) => CompactValue::I64(*lo as i64),
        _ => CompactValue::from_json_value(val.clone()),
    }
}

/// 从过滤条件中提取首个数值范围条件
///
/// 返回 (字段名, 候选下界, 候选上界)，用于 find_range_sorted。
/// 候选范围为闭区间的超集，精确过滤由调用方完成。
///
/// 支持的操作符：$gt, $gte, $lt, $lte, $between
/// - $lte/$between 的上界做 +1.0 扩展，确保候选集是精确匹配集的超集
pub(super) fn extract_range_condition(
    filters: &HashMap<String, Value>,
) -> Option<(String, f64, f64)> {
    for (field, val) in filters {
        let obj = match val.as_object() {
            Some(o) => o,
            None => continue,
        };
        let mut low = f64::MIN;
        let mut high = f64::MAX;
        let mut found = false;

        if let Some(v) = obj.get("$gt").and_then(|v| v.as_f64()) {
            low = low.max(v);
            found = true;
        }
        if let Some(v) = obj.get("$gte").and_then(|v| v.as_f64()) {
            low = low.max(v);
            found = true;
        }
        if let Some(v) = obj.get("$lt").and_then(|v| v.as_f64()) {
            high = high.min(v);
            found = true;
        }
        if let Some(v) = obj.get("$lte").and_then(|v| v.as_f64()) {
            high = high.min(v + 1.0);
            found = true;
        }
        if let Some(arr) = obj.get("$between").and_then(|v| v.as_array()) {
            if arr.len() >= 2 {
                low = low.max(arr[0].as_f64().unwrap_or(f64::MIN));
                high = high.min(arr[1].as_f64().unwrap_or(f64::MAX) + 1.0);
                found = true;
            }
        }

        if found {
            return Some((field.clone(), low, high));
        }
    }
    None
}

#[allow(dead_code)]
impl BitcaskBackend {
    /// 按索引字段查找并扫描
    ///
    /// B68: 当过滤条件包含 indexed 字段时，使用 query_by_field 加速查询。
    /// 返回 Some(结果) 或 None（无索引字段时回退全表扫描）。
    pub(super) fn find_and_scan_by_index(
        &self,
        table: &str,
        filters: &HashMap<String, Value>,
    ) -> PksResult<Option<Vec<Row>>> {
        let indexed_field = filters.iter().find(|(field, val)| {
            let is_primitive = matches!(
                val,
                Value::Number(_) | Value::String(_) | Value::Bool(_) | Value::Null
            );
            if !is_primitive {
                return false;
            }
            if let Some(entity) = entity::get_entity(table) {
                entity.fields.iter().any(|f| f.indexed && f.name == **field)
            } else {
                false
            }
        });

        let (idx_field, idx_val) = match indexed_field {
            Some(pair) => pair,
            None => return Ok(None),
        };

        let remaining_filters: Vec<(String, CompactValue, FilterOp)> = filters
            .iter()
            .filter(|(field, _val)| {
                if let Some(entity) = entity::get_entity(table) {
                    !entity.fields.iter().any(|f| f.indexed && f.name == **field)
                } else {
                    true
                }
            })
            .map(|(field, val)| {
                let cv_val = CompactValue::from_json_value(val.clone());
                let op = parse_filter(field, val);
                (field.clone(), cv_val, op)
            })
            .collect();

        let shared_fn = get_field_names(table);
        let entries = self
            .engine
            .query_by_field(table, idx_field, idx_val)
            .map_err(|e| PksError::StorageError(e.to_string()))?;

        let mut rows: Vec<Row> = if remaining_filters.is_empty() {
            entries
                .into_iter()
                .filter_map(|(_, vb)| deserialize_row_shared(&vb, &shared_fn))
                .collect()
        } else {
            entries
                .into_iter()
                .filter_map(|(_, vb)| {
                    let passes = remaining_filters.iter().all(|(field, cv_val, op)| {
                        raw_field_matches_binary(&vb, field, cv_val, op, &shared_fn)
                    });
                    if passes {
                        deserialize_row_shared(&vb, &shared_fn)
                    } else {
                        None
                    }
                })
                .collect()
        };

        rows.sort_by_key(|r| r.key);
        Ok(Some(rows))
    }
}
