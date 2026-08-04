/// 过滤扫描实现
use crate::error::{PksError, PksResult};
use crate::protocol::FilterOp;
use crate::storage::bitcask_backend::open::BitcaskBackend;
use crate::storage::bitcask_backend::serialize::{
    deserialize_row_shared, raw_field_matches_binary,
};
use crate::storage::bitcask_backend::utils::get_field_names;
use crate::storage::pks_backend::{CompactValue, Row, filter_rows};
use serde_json::Value;
use std::collections::HashMap;

#[allow(dead_code)]
impl BitcaskBackend {
    #[doc(hidden)]
    pub fn scan_filtered_impl(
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

    #[doc(hidden)]
    pub fn scan_filtered_binary_impl(
        &self,
        table: &str,
        filters: &[(String, CompactValue)],
    ) -> PksResult<Vec<Row>> {
        if filters.is_empty() {
            return self.scan_impl(table);
        }

        let shared_fn = get_field_names(table, &self.entity_graph_arc());
        let capacity = self.engine.count(table).unwrap_or(0) as usize;
        // Bug修复：并发下 record_count 虚高可能触发 capacity overflow，限制预分配上限。
        let safe_capacity = capacity.min(1_048_576);
        let mut rows: Vec<Row> = Vec::with_capacity(safe_capacity);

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
