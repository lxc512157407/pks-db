/// 过滤扫描实现
use crate::entity;
use crate::error::{PksError, PksResult};
use crate::protocol::{parse_filter, FilterOp};
use crate::storage::bitcask_backend::open::BitcaskBackend;
use crate::storage::bitcask_backend::serialize::{
    deserialize_row_shared, raw_field_matches_binary,
};
use crate::storage::bitcask_backend::utils::get_field_names;
use crate::storage::pks_backend::{filter_rows, CompactValue, Row};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;

#[allow(dead_code)]
impl BitcaskBackend {
    pub(crate) fn scan_filtered_impl(
        &self,
        table: &str,
        filters: &[(&str, &Value)],
    ) -> PksResult<Vec<Row>> {
        if filters.is_empty() {
            return self.scan_impl(table);
        }

        let single_filters: HashMap<String, Value> = filters
            .iter()
            .map(|(k, v)| (k.to_string(), (*v).clone()))
            .collect();

        BitcaskBackend::scan_filtered_hashmap_impl(self, table, &single_filters)
    }

    pub(crate) fn scan_filtered_hashmap_impl(
        &self,
        table: &str,
        filters: &HashMap<String, Value>,
    ) -> PksResult<Vec<Row>> {
        if filters.is_empty() {
            return self.scan_impl(table);
        }
        if self.secure_provider.is_some() {
            return Ok(filter_rows(self.scan_impl(table)?, filters));
        }

        // B68: FieldIndex 命中后直接按候选 key 读取并精确过滤，避免丢弃候选集后全表扫描
        if let Some(candidate_keys) = self.index_lookup(table, filters) {
            tracing::debug!(candidates = candidate_keys.len(), "FieldIndex 命中");
            let mut rows = Vec::with_capacity(candidate_keys.len());
            for key in candidate_keys {
                if let Some(row) = self.get_impl(table, key)? {
                    rows.push((*row).clone());
                }
            }
            let mut rows = filter_rows(rows, filters);
            rows.sort_unstable_by_key(|r| r.key);
            return Ok(rows);
        }

        let shared_fn = get_field_names(table);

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

        if let Some((idx_field, idx_val)) = indexed_field {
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

            let entries = self
                .engine
                .query_by_field(table, idx_field, idx_val)
                .map_err(|e| PksError::StorageError(e.to_string()))?;

            let mut rows: Vec<Row> = if remaining_filters.is_empty() {
                entries
                    .into_iter()
                    .filter_map(|(_, value_bytes)| deserialize_row_shared(&value_bytes, &shared_fn))
                    .collect()
            } else {
                entries
                    .into_iter()
                    .filter_map(|(_, value_bytes)| {
                        let passes = remaining_filters.iter().all(|(field, cv_val, op)| {
                            raw_field_matches_binary(&value_bytes, field, cv_val, op, &shared_fn)
                        });
                        if passes {
                            deserialize_row_shared(&value_bytes, &shared_fn)
                        } else {
                            None
                        }
                    })
                    .collect()
            };

            rows.sort_by_key(|r| r.key);
            return Ok(rows);
        }

        // 学习索引范围查找：封存 Region 的排序索引加速范围查询
        // 当过滤条件包含数值范围（$gt/$gte/$lt/$lte/$between）时，
        // 先用 find_range_sorted 获取候选指针集，再精确过滤
        if let Some((field, low, high)) = extract_range_condition(filters) {
            let candidate_ptrs = self.engine.find_range_sorted(&field, low, high);
            if candidate_ptrs.is_empty() {
                // B69: 区分"索引不存在"和"索引存在但范围内无数据"
                // 如果字段有排序索引但结果为空，说明范围内确实无匹配记录，直接返回空
                if self.engine.has_sorted_index(&field) {
                    return Ok(Vec::new());
                }
                // 索引不存在，继续全表扫描
            } else {
                return self.scan_candidates_filtered(table, &candidate_ptrs, filters, &shared_fn);
            }
        }

        let binary_filters: Vec<(String, CompactValue, FilterOp)> = filters
            .iter()
            .map(|(field, val)| {
                let cv = CompactValue::from_json_value(val.clone());
                let op = parse_filter(field, val);
                (field.clone(), cv, op)
            })
            .collect();

        // A65: ZoneMap block pruning - skip blocks that cannot contain matching data
        let zone_ptrs: Vec<u64> = {
            let bm = self.block_indexes.read().unwrap();
            match bm.get(table) {
                Some(zm) if !zm.is_empty() => {
                    // 从已解析的 binary_filters 中提取首个数值条件，
                    // 将 FilterOp 映射到 ZoneMap op 编码（0=EQ,2=GT,3=GTE,4=LT,5=LTE）
                    let mut found: Option<(f64, u8)> = None;
                    for (_field, cv, op) in &binary_filters {
                        if let Some(num) = cv.as_f64() {
                            let zm_op = match op {
                                FilterOp::Eq(_) => 0,
                                FilterOp::Gt(_) => 2,
                                FilterOp::Gte(_) => 3,
                                FilterOp::Lt(_) => 4,
                                FilterOp::Lte(_) => 5,
                                _ => continue,
                            };
                            found = Some((num, zm_op));
                            break;
                        }
                    }
                    match found {
                        Some((num, zm_op)) => {
                            let encoded =
                                crate::storage::binary_codec::encoding::encode_i64_ordered(
                                    num as i64,
                                );
                            zm.candidate_offsets(&encoded.to_le_bytes(), zm_op)
                        }
                        None => Vec::new(),
                    }
                }
                _ => Vec::new(),
            }
        };

        if !zone_ptrs.is_empty() {
            let mut rows: Vec<Row> = Vec::with_capacity(zone_ptrs.len());
            self.engine
                .for_each_value_at_ptrs(table, &zone_ptrs, |value_bytes| {
                    let passes = binary_filters.iter().all(|(field, cv_val, op)| {
                        raw_field_matches_binary(value_bytes, field, cv_val, op, &shared_fn)
                    });
                    if passes {
                        if let Some(row) = deserialize_row_shared(value_bytes, &shared_fn) {
                            rows.push(row);
                        }
                    }
                })
                .map_err(|e| PksError::StorageError(e.to_string()))?;
            rows.sort_unstable_by_key(|r| r.key);
            return Ok(rows);
        }

        let capacity = self.engine.count(table).unwrap_or(0) as usize;
        let mut rows: Vec<Row> = Vec::with_capacity(capacity);

        self.engine
            .for_each_value_direct(table, |value_bytes| {
                let passes = binary_filters.iter().all(|(field, cv_val, op)| {
                    raw_field_matches_binary(value_bytes, field, cv_val, op, &shared_fn)
                });
                if passes {
                    if let Some(row) = deserialize_row_shared(value_bytes, &shared_fn) {
                        rows.push(row);
                    }
                }
            })
            .map_err(|e| PksError::StorageError(e.to_string()))?;

        rows.sort_unstable_by_key(|r| r.key);
        Ok(rows)
    }

    /// 学习索引候选集精确过滤
    ///
    /// 对 find_range_sorted 返回的候选指针集逐个读取值，
    /// 应用全部过滤条件做精确筛选。
    fn scan_candidates_filtered(
        &self,
        table: &str,
        ptrs: &[u64],
        filters: &HashMap<String, Value>,
        shared_fn: &Arc<Vec<String>>,
    ) -> PksResult<Vec<Row>> {
        tracing::debug!(
            table = %table,
            candidates = ptrs.len(),
            "学习索引范围查找命中候选集"
        );

        let binary_filters: Vec<(String, CompactValue, FilterOp)> = filters
            .iter()
            .map(|(field, val)| {
                let cv = CompactValue::from_json_value(val.clone());
                let op = parse_filter(field, val);
                (field.clone(), cv, op)
            })
            .collect();

        let mut rows: Vec<Row> = Vec::with_capacity(ptrs.len());
        self.engine
            .for_each_value_at_ptrs(table, ptrs, |value_bytes| {
                let passes = binary_filters.iter().all(|(field, cv_val, op)| {
                    raw_field_matches_binary(value_bytes, field, cv_val, op, shared_fn)
                });
                if passes {
                    if let Some(row) = deserialize_row_shared(value_bytes, shared_fn) {
                        rows.push(row);
                    }
                }
            })
            .map_err(|e| PksError::StorageError(e.to_string()))?;

        rows.sort_unstable_by_key(|r| r.key);
        Ok(rows)
    }

    pub(crate) fn scan_filtered_binary_impl(
        &self,
        table: &str,
        filters: &[(String, CompactValue)],
    ) -> PksResult<Vec<Row>> {
        if filters.is_empty() {
            return self.scan_impl(table);
        }

        let shared_fn = get_field_names(table);
        let capacity = self.engine.count(table).unwrap_or(0) as usize;
        let mut rows: Vec<Row> = Vec::with_capacity(capacity);

        self.engine
            .for_each_value_direct(table, |value_bytes| {
                let passes = filters.iter().all(|(field, cv_val)| {
                    let op = FilterOp::Eq(cv_val.clone().into());
                    raw_field_matches_binary(value_bytes, field, cv_val, &op, &shared_fn)
                });
                if passes {
                    if let Some(row) = deserialize_row_shared(value_bytes, &shared_fn) {
                        rows.push(row);
                    }
                }
            })
            .map_err(|e| PksError::StorageError(e.to_string()))?;

        rows.sort_unstable_by_key(|r| r.key);
        Ok(rows)
    }
}

/// 从过滤条件中提取首个数值范围条件
///
/// 返回 (字段名, 候选下界, 候选上界)，用于 find_range_sorted。
/// 候选范围为闭区间的超集，精确过滤由调用方完成。
///
/// 支持的操作符：$gt, $gte, $lt, $lte, $between
/// - $lte/$between 的上界做 +1.0 扩展，确保候选集是精确匹配集的超集
fn extract_range_condition(filters: &HashMap<String, Value>) -> Option<(String, f64, f64)> {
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
        // $lte 包含上界，find_range 返回 [low, high) 半开区间，
        // 故 +1.0 确保等于上界的值也在候选集中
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
