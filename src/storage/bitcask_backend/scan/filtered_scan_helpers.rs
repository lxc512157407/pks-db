/// 过滤扫描辅助函数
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
            if let Some(entity) = self.entity_graph_arc().get(table) {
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
                if let Some(entity) = self.entity_graph_arc().get(table) {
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

        let shared_fn = get_field_names(table, &self.entity_graph_arc());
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
