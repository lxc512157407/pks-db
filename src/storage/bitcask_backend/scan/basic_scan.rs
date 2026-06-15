/// 全表扫描和投影扫描实现
use crate::error::{PksError, PksResult};
use crate::storage::binary_codec::FORMAT_V2;
use crate::storage::bitcask_backend::open::BitcaskBackend;
use crate::storage::bitcask_backend::serialize::{
    decode_self_describing_payload, deserialize_row_projected_opt, fast_scan_row,
    fast_scan_values_v1_projected, fast_scan_values_v2, fast_scan_values_v2_projected,
};
use crate::storage::bitcask_backend::utils::get_field_names;
use crate::storage::pks_backend::Row;
use std::sync::Arc;

#[allow(dead_code)]
impl BitcaskBackend {
    pub(crate) fn scan_impl(&self, table: &str) -> PksResult<Vec<Row>> {
        let shared_fn = get_field_names(table);
        let has_direct = self.secure_provider.is_none()
            && self
                .engine
                .get_ns_runtime_arc(table)
                .and_then(|ns| ns.direct_index.read().as_ref().map(|_| true))
                .unwrap_or(false);
        let capacity = self.engine.count(table).unwrap_or(0) as usize;
        if capacity == 0 {
            return Ok(Vec::new());
        }
        let mut rows: Vec<Row> = Vec::with_capacity(capacity);
        let used_direct = if has_direct {
            let ptr = rows.as_mut_ptr();
            let mut count = 0usize;
            let result = self.engine.scan_direct_foreach(table, |key, fmt, data| {
                if count >= capacity {
                    return;
                }
                let row = if fmt == FORMAT_V2 {
                    fast_scan_values_v2(key, data, &shared_fn)
                } else {
                    decode_self_describing_payload(key, data, &shared_fn)
                };
                if let Some(row) = row {
                    unsafe {
                        std::ptr::write(ptr.add(count), row);
                    }
                    count += 1;
                }
            });
            if result.is_ok() {
                unsafe {
                    rows.set_len(count);
                }
                true
            } else {
                false
            }
        } else {
            false
        };
        if !used_direct {
            self.engine
                .for_each_value_direct(table, |value_bytes| {
                    if let Ok(plain) = self.open_value_bytes(value_bytes) {
                        if let Some(row) = fast_scan_row(&plain, &shared_fn) {
                            rows.push(row);
                        }
                    }
                })
                .map_err(|e| PksError::StorageError(e.to_string()))?;
        }
        if !has_direct {
            rows.sort_unstable_by_key(|r| r.key);
        }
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
        let shared_fn = get_field_names(table);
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
        let has_direct = self.secure_provider.is_none()
            && self
                .engine
                .get_ns_runtime_arc(table)
                .and_then(|ns| ns.direct_index.read().as_ref().map(|_| true))
                .unwrap_or(false);
        let capacity = self.engine.count(table).unwrap_or(0) as usize;
        if capacity == 0 {
            return Ok(Vec::new());
        }
        let mut rows: Vec<Row> = Vec::with_capacity(capacity);
        let used_direct = if has_direct {
            let pf = &projected_fn;
            let fi = &field_indices;
            let sf = &shared_fn;
            let ptr = rows.as_mut_ptr();
            let mut count = 0usize;
            let result = self.engine.scan_direct_foreach(table, |key, fmt, data| {
                if count >= capacity {
                    return;
                }
                let row = if fmt == FORMAT_V2 {
                    fast_scan_values_v2_projected(key, data, sf, fi, pf)
                } else {
                    fast_scan_values_v1_projected(key, data, fi, pf)
                };
                if let Some(row) = row {
                    unsafe {
                        std::ptr::write(ptr.add(count), row);
                    }
                    count += 1;
                }
            });
            if result.is_ok() {
                unsafe {
                    rows.set_len(count);
                }
                true
            } else {
                false
            }
        } else {
            false
        };
        if !used_direct {
            let pf = &projected_fn;
            let fi = &field_indices;
            let sf = &shared_fn;
            self.engine
                .for_each_value_direct(table, |value_bytes| {
                    if let Ok(plain) = self.open_value_bytes(value_bytes) {
                        if let Some(row) = deserialize_row_projected_opt(&plain, sf, fi, pf) {
                            rows.push(row);
                        }
                    }
                })
                .map_err(|e| PksError::StorageError(e.to_string()))?;
        }
        if !has_direct {
            rows.sort_unstable_by_key(|r| r.key);
        }
        Ok(rows)
    }

    pub(crate) fn scan_raw_impl(&self, table: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
        if self.secure_provider.is_none() {
            if let Ok(result) = self.engine.scan_raw_direct(table) {
                return Ok(result);
            }
        }
        let mut result: Vec<(i64, Vec<u8>)> = Vec::new();
        self.engine
            .for_each_value(table, |value_bytes| {
                let opened = self.open_value_bytes(value_bytes);
                let value_bytes = opened.as_deref().unwrap_or(value_bytes);
                if !value_bytes.is_empty()
                    && value_bytes[0] == crate::storage::bitcask::format::FORMAT_BINCODE
                    && value_bytes.len() > 9
                {
                    let key = i64::from_le_bytes(value_bytes[1..9].try_into().unwrap());
                    let raw = value_bytes[9..].to_vec();
                    result.push((key, raw));
                } else if !value_bytes.is_empty() {
                    if let Ok(val) = serde_json::from_slice::<serde_json::Value>(value_bytes) {
                        if let Some(key) = val.get("key").and_then(|k| k.as_i64()) {
                            result.push((key, value_bytes.to_vec()));
                        }
                    }
                }
            })
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        result.sort_unstable_by_key(|(k, _)| *k);
        Ok(result)
    }
}
