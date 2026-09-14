/// 过滤扫描实现
use pks_common::error::PksResult;
use pks_common::protocol_types::FilterOp;
use crate::bitcask_backend::open::BitcaskBackend;
use crate::bitcask_backend::serialize::{
    deserialize_row_shared, deserialize_row_with_graph, raw_field_matches_binary,
};
use crate::bitcask_backend::utils::{get_field_names, get_field_types};
use pks_common::value::CompactValue;
use pks_common::value::Row;
use pks_common::backend_utils::filter_rows;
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

        // BATCH14-🟠-3 处置备注（确认属实）：当前实现确实调用 scan_impl 获取全量 live rows，再用 filter_rows
        // 内存过滤。对 10 万行以上大表，这会产生 10 万+ Row 物化 + sort 开销。
        // 正确路径应是 scan_filtered_binary_impl（for_each_value_direct + raw_field_matches_binary），
        // 避免 Row 物化，直接在密封字节上过滤。hashmap 版本保留的原因是：
        //   1. FilterOp 支持 Eq/Ne/Gt/Lt 等复杂谓词，raw_field_matches_binary 仅支持 Eq
        //   2. 上层调用方（DSQP）目前只传 Eq，可切换
        // 3. 历史兼容性
        // 后续优化：统一到 binary 过滤路径，或利用二级索引下推。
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
        let field_types = get_field_types(table, &self.entity_graph_arc());
        let capacity = self.engine.count(table).unwrap_or(0) as usize;
        // Bug修复：并发下 record_count 虚高可能触发 capacity overflow，限制预分配上限。
        let safe_capacity = capacity.min(1_048_576);
        let mut rows: Vec<Row> = Vec::with_capacity(safe_capacity);

        // 加密兼容修复：启用加密后，engine 返回的 value_bytes 是密文（首字节 0x50 = 'P'），
        // 直接做 raw_field_matches_binary 会因首字节不匹配 FORMAT_V2(0x02)/BINCODE(0x01)
        // 而落入 JSON 解析分支，对密文解析必失败 → 静默返回空结果。
        // 修复：先 open_value_bytes 解密再匹配。无 provider 时 open 原样返回（快路径不变）。
        self.engine
            .for_each_value_direct(table, |value_bytes| {
                // 解密（无 provider 时原样返回，零开销）
                let plain = match self.open_value_bytes(value_bytes) {
                    Ok(p) => p,
                    Err(_) => return, // 解密失败跳过该行
                };
                let plain_ref = plain.as_slice();
                let passes = filters.iter().all(|(field, cv_val)| {
                    let op = FilterOp::Eq(cv_val.clone().into());
                    raw_field_matches_binary(plain_ref, field, cv_val, &op, &shared_fn, &field_types)
                });
                // Bug修复：V3 格式行用 graph 版反序列化（与 get_impl 一致）
                if passes && let Some(row) = deserialize_row_with_graph(plain_ref, table, &self.entity_graph_arc())
                    .or_else(|| deserialize_row_shared(plain_ref, &shared_fn))
                {
                    rows.push(row);
                }
            })?;

        rows.sort_unstable_by_key(|r| r.key);
        Ok(rows)
    }
}
