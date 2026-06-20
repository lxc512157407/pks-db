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
        {
            let mut bm = self.block_indexes.write();
            let zm = bm.entry(table.to_string()).or_default();
            let block = BlockIndex {
                min_key: row.key,
                max_key: row.key,
                min_values: row
                    .values
                    .iter()
                    .map(|v| {
                        crate::storage::binary_codec::encoding::encode_i64_ordered(
                            v.as_i64().unwrap_or(0),
                        )
                        .to_le_bytes()
                        .to_vec()
                    })
                    .collect(),
                max_values: row
                    .values
                    .iter()
                    .map(|v| {
                        crate::storage::binary_codec::encoding::encode_i64_ordered(
                            v.as_i64().unwrap_or(0),
                        )
                        .to_le_bytes()
                        .to_vec()
                    })
                    .collect(),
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
        let field_names = get_field_names(table);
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
