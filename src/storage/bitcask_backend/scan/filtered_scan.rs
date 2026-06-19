/// 过滤扫描实现
use super::filtered_scan_helpers::{
    extract_filter_cv, extract_range_condition, is_binary_supported_op,
};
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

        // B68: FieldIndex 命中后直接按候选 key 读取并精确过滤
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

        // 索引字段加速路径
        if let Some(rows) = self.find_and_scan_by_index(table, filters)? {
            return Ok(rows);
        }

        // 学习索引范围查找
        if let Some((field, low, high)) = extract_range_condition(filters) {
            let candidate_ptrs = self.engine.find_range_sorted(&field, low, high);
            if !candidate_ptrs.is_empty() {
                return self.scan_candidates_filtered(table, &candidate_ptrs, filters, &shared_fn);
            }
        }

        let binary_filters: Vec<(String, CompactValue, FilterOp)> = filters
            .iter()
            .map(|(field, val)| {
                let op = parse_filter(field, val);
                let cv = extract_filter_cv(val, &op);
                (field.clone(), cv, op)
            })
            .collect();

        let all_binary_supported = binary_filters
            .iter()
            .all(|(_, _, op)| is_binary_supported_op(op));

        // A65: ZoneMap block pruning
        let zone_ptrs: Vec<u64> = {
            let bm = self.block_indexes.read();
            match bm.get(table) {
                Some(zm) if !zm.is_empty() => {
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

        if !zone_ptrs.is_empty() && all_binary_supported {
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
            if !rows.is_empty() {
                return Ok(rows);
            }
        }

        if all_binary_supported {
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
        } else {
            let all_rows = self.scan_impl(table)?;
            Ok(filter_rows(all_rows, filters))
        }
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
                let op = parse_filter(field, val);
                let cv = extract_filter_cv(val, &op);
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
