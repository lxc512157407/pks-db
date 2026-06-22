/// Bitcask 后端插入操作模块
use crate::error::{PksError, PksResult};
use crate::storage::binary_codec::zone_map::BlockIndex;
use crate::storage::bitcask_backend::open::BitcaskBackend;
use crate::storage::bitcask_backend::serialize::serialize_row;
use crate::storage::bitcask_backend::utils::get_field_names;
use crate::storage::pks_backend::{CompactValue, Row};
use serde_json::Value;
use smallvec::SmallVec;
use std::collections::HashMap;
use std::sync::Arc;

impl BitcaskBackend {
    /// 直接写入 Row
    pub(crate) fn insert_row_impl(&self, table: &str, row: &Row) -> PksResult<()> {
        self.insert_row_with_txn_impl(table, row, None)
    }

    /// 直接写入 Row，并将插入快照归属到指定事务
    pub(crate) fn insert_row_with_txn_impl(
        &self,
        table: &str,
        row: &Row,
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        let plain = serialize_row(row, table);
        let data = self.seal_value_bytes(&plain)?;
        let key_bytes = row.key.to_le_bytes();
        let offset = self
            .engine
            .insert(table, &key_bytes, &data)
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        if let Some(ns) = self.engine.get_ns_runtime_arc(table) {
            let di_guard = ns.direct_index.read();
            if let Some(ref di) = *di_guard {
                di.set(row.key, offset);
            }
        }
        // A65: 更新 block_indexes (ZoneMap)，为后续列存块级查询加速积累统计
        // P4.6: 逐列类型感知编码——数值列用有序 i64 编码，字符串列用前 8 字节前缀编码，
        //       Bool/null 列用常量编码。相比旧版统一 as_i64().unwrap_or(0)，
        //       字符串列的 ZoneMap 现在能做范围过滤（而非全部 min=max=0 失效）。
        {
            let mut bm = self.block_indexes.write();
            let zm = bm.entry(table.to_string()).or_default();
            let block = BlockIndex {
                min_key: row.key,
                max_key: row.key,
                min_values: row.values.iter().map(encode_value_for_zonemap).collect(),
                max_values: row.values.iter().map(encode_value_for_zonemap).collect(),
                offset,
                length: data.len() as u32,
                row_count: 1,
            };
            zm.add_block(block);
        }
        // A76: 为所属事务保存插入记录快照（rollback 时删除该行）
        self.save_insert_to_snapshot(table, row.key, txn_id)?;
        self.record_cache
            .write()
            .entry(table.to_string())
            .or_default()
            .insert(row.key, Arc::new(row.clone()));
        // A56: update field index for indexed fields
        let values_map: HashMap<String, Value> = row
            .field_names
            .iter()
            .zip(row.values.iter())
            .map(|(k, v)| (k.clone(), v.to_json_value()))
            .collect();
        self.update_index(table, row.key, &values_map);
        Ok(())
    }

    /// 直接批量写入 Row
    pub(crate) fn insert_many_rows_impl(&self, table: &str, rows: &[(i64, Row)]) -> PksResult<()> {
        self.insert_many_rows_with_txn_impl(table, rows, None)
    }

    /// A63: 批量写入并支持事务快照
    pub(crate) fn insert_many_rows_with_txn_impl(
        &self,
        table: &str,
        rows: &[(i64, Row)],
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        let pairs: Vec<(Vec<u8>, Vec<u8>)> = if rows.len() <= 1024 {
            rows.iter()
                .map(|(key, row)| {
                    let data = serialize_row(row, table);
                    (key.to_le_bytes().to_vec(), data)
                })
                .collect()
        } else {
            let num_threads = std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4)
                .min(rows.len());
            let chunk_size = rows.len().div_ceil(num_threads);
            std::thread::scope(|s| {
                let mut handles = Vec::with_capacity(num_threads);
                for chunk in rows.chunks(chunk_size) {
                    handles.push(s.spawn(move || {
                        let mut local = Vec::with_capacity(chunk.len());
                        for (key, row) in chunk {
                            let data = serialize_row(row, table);
                            local.push((key.to_le_bytes().to_vec(), data));
                        }
                        local
                    }));
                }
                let mut result = Vec::with_capacity(rows.len());
                for h in handles {
                    result.extend(h.join().unwrap());
                }
                result
            })
        };

        let pairs: Vec<(Vec<u8>, Vec<u8>)> = pairs
            .into_iter()
            .map(|(key, data)| Ok((key, self.seal_value_bytes(&data)?)))
            .collect::<PksResult<_>>()?;

        let offsets = self
            .engine
            .insert_many(table, &pairs)
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        if let Some(ns) = self.engine.get_ns_runtime_arc(table) {
            let di_guard = ns.direct_index.read();
            if let Some(ref di) = *di_guard {
                for (i, &off) in offsets.iter().enumerate() {
                    di.set(rows[i].0, off);
                }
                // A76: 批量路径也需为活跃事务保存插入记录快照（rollback 时删除该行）
                // A63: 传递 txn_id 而非 None，确保事务中的批量插入也能回滚
                for (key, _row) in rows {
                    self.save_insert_to_snapshot(table, *key, txn_id)?;
                }
            }
        }
        {
            let mut cache = self.record_cache.write();
            let table_cache = cache.entry(table.to_string()).or_default();
            for (key, row) in rows {
                table_cache.insert(*key, Arc::new(row.clone()));
            }
        }

        // A56: 批量更新字段索引（与单条路径 insert_row_impl 保持一致）
        let rows_with_values: Vec<(i64, HashMap<String, Value>)> = rows
            .iter()
            .map(|(key, row)| {
                let values_map: HashMap<String, Value> = row
                    .field_names
                    .iter()
                    .zip(row.values.iter())
                    .map(|(k, v)| (k.clone(), v.to_json_value()))
                    .collect();
                (*key, values_map)
            })
            .collect();
        self.update_index_batch(table, &rows_with_values);

        Ok(())
    }

    #[allow(dead_code)]
    pub(crate) fn insert_many_binary_impl(
        &self,
        table: &str,
        rows: &[(i64, SmallVec<[CompactValue; 32]>)],
    ) -> PksResult<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let field_names = get_field_names(table, &self.entity_graph_arc());
        let binary_rows: Vec<_> = rows
            .iter()
            .map(|(key, values)| {
                let values_vec: Vec<CompactValue> = values.clone().into_vec();
                let row = Row {
                    key: *key,
                    field_names: field_names.clone(),
                    values: values_vec.into(),
                };
                (*key, row)
            })
            .collect();
        BitcaskBackend::insert_many_rows_impl(self, table, &binary_rows)
    }
}

/// P4.6: ZoneMap 逐列类型感知编码
///
/// 相比旧版统一 `as_i64().unwrap_or(0)`：
/// - 数值列（I64/U64/F64）：用 encode_i64_ordered，ZoneMap 可做数值范围过滤
/// - 字符串列：用前 8 字节前缀编码（UTF-8 字节序 == 字典序），ZoneMap 可做字符串前缀过滤
/// - Bool 列：true→1, false→0
/// - Null/Json 列：常量 0（无法范围过滤，但保持一致性）
fn encode_value_for_zonemap(v: &CompactValue) -> [u8; 8] {
    use crate::storage::binary_codec::encoding::encode_i64_ordered;
    match v {
        CompactValue::I64(n) => encode_i64_ordered(*n).to_le_bytes(),
        CompactValue::U64(n) => encode_i64_ordered(*n as i64).to_le_bytes(),
        CompactValue::F64(f) => {
            // f64 → 有序 i64 映射（保留单调性）
            let bits = f.to_bits() as i64;
            let ordered = if bits >= 0 { bits ^ i64::MIN } else { !bits };
            encode_i64_ordered(ordered).to_le_bytes()
        }
        CompactValue::Bool(b) => encode_i64_ordered(if *b { 1 } else { 0 }).to_le_bytes(),
        CompactValue::SmallStr(s) => encode_str_prefix(s.as_bytes()),
        CompactValue::String(s) => encode_str_prefix(s.as_bytes()),
        CompactValue::Null => [0u8; 8],
        CompactValue::Json(_) => [0u8; 8],
    }
}

/// 字符串前缀编码：取前 8 字节，不足补 0
///
/// UTF-8 字节序与字典序一致，因此前缀编码可用于 ZoneMap 范围过滤。
fn encode_str_prefix(bytes: &[u8]) -> [u8; 8] {
    let mut buf = [0u8; 8];
    let len = bytes.len().min(8);
    buf[..len].copy_from_slice(&bytes[..len]);
    buf
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::pks_backend::SmallStr;

    /// P4.6: 数值列编码应保持有序性
    #[test]
    fn test_encode_numeric_ordered() {
        let a = encode_value_for_zonemap(&CompactValue::I64(100));
        let b = encode_value_for_zonemap(&CompactValue::I64(200));
        // a 应小于 b（ZoneMap 范围过滤依赖此性质）
        assert!(a < b, "数值列编码应保持有序");
    }

    /// P4.6: 字符串列前缀编码应可做范围过滤
    #[test]
    fn test_encode_string_prefix() {
        let a = encode_value_for_zonemap(&CompactValue::String("apple".into()));
        let b = encode_value_for_zonemap(&CompactValue::String("banana".into()));
        assert!(a < b, "字符串前缀编码应保持字典序");
    }

    /// P4.6: 字符串前缀不足 8 字节时补 0
    #[test]
    fn test_encode_short_string() {
        let encoded = encode_value_for_zonemap(&CompactValue::SmallStr(
            SmallStr::new("ab").expect("内部调用保证 ≤22 字节"),
        ));
        assert_eq!(encoded[0], b'a');
        assert_eq!(encoded[1], b'b');
        assert_eq!(encoded[2..], [0u8; 6]);
    }

    /// P4.6: Bool 列编码
    #[test]
    fn test_encode_bool() {
        let f = encode_value_for_zonemap(&CompactValue::Bool(false));
        let t = encode_value_for_zonemap(&CompactValue::Bool(true));
        assert!(f < t);
    }

    /// P4.6: Null 列编码为常量
    #[test]
    fn test_encode_null_constant() {
        let n = encode_value_for_zonemap(&CompactValue::Null);
        assert_eq!(n, [0u8; 8]);
    }
}
