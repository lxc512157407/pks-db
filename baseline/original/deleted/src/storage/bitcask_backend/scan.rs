/// Bitcask 鍚庣鎵弿鎿嶄綔妯″潡
use crate::entity;
use crate::error::{PksError, PksResult};
use crate::protocol::{parse_filter, FilterOp};
use crate::storage::bitcask::format::FORMAT_BINCODE;
use crate::storage::bitcask_backend::open::BitcaskBackend;
use crate::storage::bitcask_backend::serialize::{
    bincode_row_to_row_shared, deserialize_row_json,
    fast_scan_row, fast_scan_values, fast_scan_values_v2_projected,
    fast_scan_values_v1_projected, deserialize_row_projected_opt, raw_field_matches_binary,
};
use crate::storage::bitcask_backend::utils::get_field_names;
use crate::storage::binary_codec::{
    decode_value_from_bytes, FORMAT_V2,
};
use crate::storage::pks_backend::{CompactValue, Row};
use serde_json::Value;
use smallvec::SmallVec;
use std::collections::HashMap;
use std::sync::Arc;

/// V2 鏍煎紡蹇€?scan 瑙ｇ爜
fn fast_scan_values_v2_for_scan(
    key: i64,
    data: &[u8],
    shared_fn: &Arc<Vec<String>>,
) -> Option<Row> {
    if data.len() < 8 {
        return None;
    }
    let bitmap = u64::from_le_bytes(data[0..8].try_into().unwrap());
    let num_fields = shared_fn.len();
    let mut pos = 8;
    let mut values = SmallVec::with_capacity(num_fields);

    for i in 0..num_fields {
        if (bitmap >> i) & 1 == 1 {
            let (val, consumed) = decode_value_from_bytes(&data[pos..])?;
            pos += consumed;
            values.push(val);
        } else {
            values.push(CompactValue::Null);
        }
    }

    Some(Row::with_shared_fields(
        key,
        shared_fn.clone(),
        values.into(),
    ))
}

/// 鍏变韩瀛楁鍚嶅弽搴忓垪鍖栵紙鍐呴儴鐢級
fn deserialize_row_shared_internal(
    bytes: &[u8],
    shared_fn: &Arc<Vec<String>>,
) -> Option<Row> {
    if bytes.is_empty() {
        return None;
    }
    if bytes[0] == FORMAT_V2 && bytes.len() > 17 {
        let key = i64::from_le_bytes(bytes[1..9].try_into().unwrap());
        return fast_scan_values_v2_for_scan(key, &bytes[9..], shared_fn);
    }
    if bytes[0] == FORMAT_BINCODE && bytes.len() > 1 {
        if let Ok(bc) = bincode::deserialize::<crate::storage::bitcask_backend::serialize::BincodeRow>(&bytes[1..]) {
            return Some(bincode_row_to_row_shared(bc, shared_fn));
        }
    }
    deserialize_row_json(bytes)
}

#[allow(dead_code)]
impl BitcaskBackend {
    pub(crate) fn scan_impl(&self, table: &str) -> PksResult<Vec<Row>> {
        let shared_fn = get_field_names(table);
        let has_direct = self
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
                    fast_scan_values_v2_for_scan(key, data, &shared_fn)
                } else {
                    fast_scan_values(key, data, &shared_fn)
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
                    if let Some(row) = fast_scan_row(value_bytes, &shared_fn) {
                        rows.push(row);
                    }
                })
                .map_err(|e| PksError::StorageError(e.to_string()))?;
        }
        if !has_direct {
            rows.sort_unstable_by_key(|r| r.key);
        }
        Ok(rows)
    }

    pub(crate) fn scan_projected_impl(&self, table: &str, fields: &[String]) -> PksResult<Vec<Row>> {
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
        let has_direct = self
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
                    if let Some(row) = deserialize_row_projected_opt(value_bytes, sf, fi, pf) {
                        rows.push(row);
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
        if let Ok(result) = self.engine.scan_raw_direct(table) {
            return Ok(result);
        }
        let mut result: Vec<(i64, Vec<u8>)> = Vec::new();
        self.engine
            .for_each_value(table, |value_bytes| {
                if !value_bytes.is_empty()
                    && value_bytes[0] == FORMAT_BINCODE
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

    pub(crate) fn find_range_sorted_impl(&self, field: &str, low: f64, high: f64) -> Vec<u64> {
        self.engine.find_range_sorted(field, low, high)
    }

    pub(crate) fn scan_filtered_impl(&self, table: &str, filters: &[(&str, &Value)]) -> PksResult<Vec<Row>> {
        if filters.is_empty() {
            return self.scan_impl(table);
        }

        let single_filters: HashMap<String, Value> = filters
            .iter()
            .map(|(k, v)| (k.to_string(), (*v).clone()))
            .collect();

        BitcaskBackend::scan_filtered_hashmap_impl(self, table, &single_filters)
    }

    pub(crate) fn scan_filtered_hashmap_impl(&self, table: &str, filters: &HashMap<String, Value>) -> PksResult<Vec<Row>> {
        if filters.is_empty() {
            return self.scan_impl(table);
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
                    .filter_map(|(_, value_bytes)| {
                        deserialize_row_shared_internal(&value_bytes, &shared_fn)
                    })
                    .collect()
            } else {
                entries
                    .into_iter()
                    .filter_map(|(_, value_bytes)| {
                        let passes = remaining_filters
                            .iter()
                            .all(|(field, cv_val, op)| {
                                raw_field_matches_binary(&value_bytes, field, cv_val, op, &shared_fn)
                            });
                        if passes {
                            deserialize_row_shared_internal(&value_bytes, &shared_fn)
                        } else {
                            None
                        }
                    })
                    .collect()
            };

            rows.sort_by_key(|r| r.key);
            return Ok(rows);
        }

        let binary_filters: Vec<(String, CompactValue, FilterOp)> = filters
            .iter()
            .map(|(field, val)| {
                let cv = CompactValue::from_json_value(val.clone());
                let op = parse_filter(field, val);
                (field.clone(), cv, op)
            })
            .collect();

        let capacity = self.engine.count(table).unwrap_or(0) as usize;
        let mut rows: Vec<Row> = Vec::with_capacity(capacity);

        self.engine
            .for_each_value_direct(table, |value_bytes| {
                let passes = binary_filters
                    .iter()
                    .all(|(field, cv_val, op)| raw_field_matches_binary(value_bytes, field, cv_val, op, &shared_fn));
                if passes {
                    if let Some(row) = deserialize_row_shared_internal(value_bytes, &shared_fn) {
                        rows.push(row);
                    }
                }
            })
            .map_err(|e| PksError::StorageError(e.to_string()))?;

        rows.sort_unstable_by_key(|r| r.key);
        Ok(rows)
    }

    pub(crate) fn scan_filtered_binary_impl(&self, table: &str, filters: &[(String, CompactValue)]) -> PksResult<Vec<Row>> {
        if filters.is_empty() {
            return self.scan_impl(table);
        }

        let shared_fn = get_field_names(table);
        let capacity = self.engine.count(table).unwrap_or(0) as usize;
        let mut rows: Vec<Row> = Vec::with_capacity(capacity);

        self.engine
            .for_each_value_direct(table, |value_bytes| {
                let passes = filters
                    .iter()
                    .all(|(field, cv_val)| {
                        let op = FilterOp::Eq(cv_val.clone().into());
                        raw_field_matches_binary(value_bytes, field, cv_val, &op, &shared_fn)
                    });
                if passes {
                    if let Some(row) = deserialize_row_shared_internal(value_bytes, &shared_fn) {
                        rows.push(row);
                    }
                }
            })
            .map_err(|e| PksError::StorageError(e.to_string()))?;

        rows.sort_unstable_by_key(|r| r.key);
        Ok(rows)
    }

    pub(crate) fn scan_range_impl(&self, table: &str, start: i64, end: i64) -> PksResult<Vec<Row>> {
        let values = self
            .engine
            .iter_values_where(table, |key| {
                if key.len() != 8 {
                    return false;
                }
                let key = i64::from_le_bytes(key.try_into().unwrap());
                key >= start && key < end
            })
            .map_err(|e| PksError::StorageError(e.to_string()))?;

        let shared_fn = get_field_names(table);
        let mut rows: Vec<Row> = Vec::with_capacity(values.len());
        for value_bytes in &values {
            if let Some(row) = deserialize_row_shared_internal(value_bytes, &shared_fn) {
                rows.push(row);
            }
        }
        rows.sort_unstable_by_key(|row| row.key);
        Ok(rows)
    }

    pub(crate) fn count_impl(&self, table: &str) -> PksResult<u64> {
        self.engine
            .count(table)
            .map_err(|e| PksError::StorageError(e.to_string()))
    }

    pub(crate) fn clear_table_impl(&self, _table: &str) -> PksResult<()> {
        Ok(())
    }

    pub(crate) fn list_tables_impl(&self) -> PksResult<Vec<String>> {
        Ok(self.engine.namespace_names())
    }
}
