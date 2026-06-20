/// 过滤扫描实现
use super::filtered_scan_helpers::extract_filter_cv;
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

        // 正确性优先：过滤扫描必须基于 live row 视图，避免 value log 中旧版本/墓碑影响。
        // 后续可在确保索引候选只指向当前 live 指针后，再恢复二进制快路径。
        let all_rows = self.scan_impl(table)?;
        Ok(filter_rows(all_rows, filters))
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

        let shared_fn = get_field_names(table, &self.entity_graph_arc());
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
