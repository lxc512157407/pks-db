/// 全表扫描和投影扫描实现
use crate::error::{PksError, PksResult};
use crate::storage::bitcask_backend::open::BitcaskBackend;
use crate::storage::bitcask_backend::serialize::{deserialize_row_projected_opt, fast_scan_row};
use crate::storage::bitcask_backend::utils::get_field_names;
use crate::storage::pks_backend::Row;
use std::sync::Arc;

#[allow(dead_code)]
impl BitcaskBackend {
    pub(crate) fn scan_impl(&self, table: &str) -> PksResult<Vec<Row>> {
        if let Some(table_cache) = self.record_cache.read().get(table)
            && !table_cache.is_empty()
        {
            let mut rows: Vec<Row> = table_cache.values().map(|row| (**row).clone()).collect();
            rows.sort_unstable_by_key(|r| r.key);
            return Ok(rows);
        }
        let shared_fn = get_field_names(table, &self.entity_graph_arc());
        let capacity = self.engine.count(table).unwrap_or(0) as usize;
        if capacity == 0 {
            return Ok(Vec::new());
        }
        let mut rows: Vec<Row> = Vec::with_capacity(capacity);

        // 正确性优先：顺序扫描 live value 视图，避免 direct index 残留旧 offset 导致漏读。
        self.engine
            .for_each_value(table, |value_bytes| {
                if let Ok(plain) = self.open_value_bytes(value_bytes)
                    && let Some(row) = fast_scan_row(&plain, &shared_fn)
                {
                    rows.push(row);
                }
            })
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        rows.sort_unstable_by_key(|r| r.key);
        Ok(rows)
    }

    pub(crate) fn scan_projected_impl(
        &self,
        table: &str,
        fields: &[String],
    ) -> PksResult<Vec<Row>> {
        if fields.is_empty() {
            return self.scan_impl(table);
        }
        let shared_fn = get_field_names(table, &self.entity_graph_arc());
        let field_indices: Vec<usize> = fields
            .iter()
            .filter_map(|f| shared_fn.iter().position(|s| s == f))
            .collect();
        if field_indices.is_empty() {
            return Ok(Vec::new());
        }
        let projected_fn: Arc<Vec<String>> = Arc::new(
            field_indices
                .iter()
                .map(|&i| shared_fn[i].clone())
                .collect(),
        );
        let capacity = self.engine.count(table).unwrap_or(0) as usize;
        if capacity == 0 {
            return Ok(Vec::new());
        }
        let mut rows: Vec<Row> = Vec::with_capacity(capacity);
        let pf = &projected_fn;
        let fi = &field_indices;
        let sf = &shared_fn;

        // 与 scan_impl 保持一致，基于 live value 视图投影，避免 direct index 旧 offset 漏读。
        self.engine
            .for_each_value(table, |value_bytes| {
                if let Ok(plain) = self.open_value_bytes(value_bytes)
                    && let Some(row) = deserialize_row_projected_opt(&plain, sf, fi, pf)
                {
                    rows.push(row);
                }
            })
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        rows.sort_unstable_by_key(|r| r.key);
        Ok(rows)
    }

    pub(crate) fn scan_raw_impl(&self, table: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
        if self.secure_provider.is_none()
            && let Ok(result) = self.engine.scan_raw_direct(table)
        {
            return Ok(result);
        }
        let mut result: Vec<(i64, Vec<u8>)> = Vec::new();
        self.engine
            .for_each_value(table, |value_bytes| {
                let opened = self.open_value_bytes(value_bytes);
                let value_bytes = opened.as_deref().unwrap_or(value_bytes);
                // 铁律 9 修复：必须同时识别 FORMAT_BINCODE 与 FORMAT_V2。
                // 两种格式的物理布局一致：[format 1B][key 8B][payload]，因此 key/raw
                // 提取逻辑相同。此前仅检查 FORMAT_BINCODE，导致所有 schema-aware 写入
                // （serialize_row_safe 在 schema 已注册时产出 FORMAT_V2）被静默丢弃，
                // scan_raw 对含数据表恒返回空。与 scan_direct_foreach 的快路径
                // （process_inline_insert/process_vlog_insert）保持格式覆盖一致。
                if !value_bytes.is_empty()
                    && (value_bytes[0] == crate::storage::bitcask::format::FORMAT_BINCODE
                        || value_bytes[0] == crate::storage::bitcask::format::FORMAT_V2)
                    && value_bytes.len() > 9
                {
                    if let Ok(key_bytes) = value_bytes[1..9].try_into() {
                        let key = i64::from_le_bytes(key_bytes);
                        let raw = value_bytes[9..].to_vec();
                        result.push((key, raw));
                    }
                } else if !value_bytes.is_empty()
                    && let Ok(val) = serde_json::from_slice::<serde_json::Value>(value_bytes)
                    && let Some(key) = val.get("key").and_then(|k| k.as_i64())
                {
                    result.push((key, value_bytes.to_vec()));
                }
            })
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        result.sort_unstable_by_key(|(k, _)| *k);
        Ok(result)
    }
}
