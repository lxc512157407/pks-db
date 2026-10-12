//! BitcaskBackend REPLACE 方法组（自 insert/mod.rs impl 块 1:1 下沉）。

use pks_common::error::PksResult;
use pks_common::value::CompactValue;
use pks_common::value::Row;
use std::sync::Arc;

use crate::bitcask::cpu_cache::optimal_workset_per_thread;
use crate::bitcask_backend::open::BitcaskBackend;
use crate::bitcask_backend::serialize::{serialize_row_safe, serialize_values_safe};

use super::estimate_record_size_from_schema;

impl BitcaskBackend {

    /// 直接写入 Row（全量替换，PUT 语义）
    pub(crate) fn replace_row_impl(&self, table: &str, row: &Row) -> PksResult<()> {
        self.replace_row_with_txn_impl(table, row, None)
    }

    /// 直接写入 Row，支持事务快照（PUT 语义）
    ///
    /// 与 insert_row_with_txn_impl 的区别：
    /// - 允许覆盖已有主键（PUT 语义）
    /// - 覆盖时保存旧值快照（rollback 可还原），插入时保存插入快照（rollback 可删除）
    pub(crate) fn replace_row_with_txn_impl(
        &self,
        table: &str,
        row: &Row,
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        // plan64：replace 落盘行打戳（PUT 覆盖 = 新版本）
        let plain = self.serialize_row_stamped(row, table);
        let data = self.seal_value_bytes(&plain)?;
        let key_bytes = row.key.to_le_bytes();

        // 读取旧值（用于事务快照）
        let old_bytes = self
            .engine
            .get(table, &key_bytes)
            ?;

        if let Some(ref old) = old_bytes {
            // 覆盖已有行：保存旧值快照（rollback 还原）
            self.save_to_snapshot(table, row.key, old, txn_id)?;
        } else {
            // 新插入行：保存插入快照（rollback 删除）
            self.save_insert_to_snapshot(table, row.key, txn_id)?;
        }

        self.engine
            .insert(table, &key_bytes, &data)
            ?;

        // record_cache 直接覆盖（PUT 语义允许主键相同）；
        // plan43 M3（2026-09-12 重设计）：超限时拒绝准入，零清理成本
        if self.record_cache_admit() {
            self.record_cache
                .write()
                .entry(table.to_string())
                .or_default()
                .insert(row.key, Arc::new(row.clone()));
        }
        Ok(())
    }

    /// 直接批量写入 Row（全量替换，PUT 语义）
    #[allow(dead_code)] // 无事务便捷包装：调用方当前统一走 with_txn 版本
    pub(crate) fn replace_many_rows_impl(&self, table: &str, rows: &[(i64, Row)]) -> PksResult<()> {
        self.replace_many_rows_with_txn_impl(table, rows, None)
    }

    /// 批量写入 Row，支持事务快照（PUT 语义）
    pub(crate) fn replace_many_rows_with_txn_impl(
        &self,
        table: &str,
        rows: &[(i64, Row)],
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let schema_available = self.is_schema_registered(table);
        let _field_names = self.cached_field_names(table);
        // plan64：批量同戳
        let batch_ts = self.next_commit_ts();

        // 阶段1：批量序列化 + 保存事务快照
        let mut pairs: Vec<(Vec<u8>, Vec<u8>)> = Vec::with_capacity(rows.len());
        for (key, row) in rows {
            let key_bytes = key.to_le_bytes();

            // 读取旧值（用于事务快照）
            let old_bytes = self
                .engine
                .get(table, &key_bytes)
                ?;

            if let Some(ref old) = old_bytes {
                self.save_to_snapshot(table, *key, old, txn_id)?;
            } else {
                self.save_insert_to_snapshot(table, *key, txn_id)?;
            }

            let mut data = serialize_row_safe(row, schema_available);
            crate::bitcask_backend::serialize::append_commit_stamp(&mut data, batch_ts);
            let sealed = self.seal_value_bytes(&data)?;
            pairs.push((key_bytes.to_vec(), sealed));
        }

        // 阶段2：一次 journal append（DirectIndex 自动维护）
        self.engine
            .insert_many(table, &pairs)
            ?;

        // 阶段3：更新 record_cache
        if txn_id.is_some() || !self.transactions.read().is_ok_and(|t| t.is_empty()) {
            // 有活跃事务时逐行保存快照（上面已在循环中处理）
        }
        // 阶段3：更新 record_cache（plan43 M3 2026-09-12 重设计：超限拒绝准入）
        if self.record_cache_admit() {
            for (key, row) in rows {
                self.record_cache
                    .write()
                    .entry(table.to_string())
                    .or_default()
                    .insert(*key, Arc::new(row.clone()));
            }
        }
        Ok(())
    }

    /// 零 clone 批量全量替换入口（PUT 语义）
    ///
    /// 与 insert_many_binary 的区别：允许覆盖已有主键，不检查重复键。
    pub(crate) fn replace_many_binary_refs_impl(
        &self,
        table: &str,
        rows: &[(i64, &[CompactValue])],
    ) -> PksResult<()> {
        if rows.is_empty() {
            return Ok(());
        }

        let target_workset = optimal_workset_per_thread();
        let schema_available = self.is_schema_registered(table);
        let field_names = self.cached_field_names(table);

        let avg_record_size = {
            let from_schema = estimate_record_size_from_schema(table, &self.entity_graph_arc());
            if from_schema > 0 {
                from_schema
            } else if !rows.is_empty() {
                let sample =
                    serialize_values_safe(rows[0].0, &field_names, rows[0].1, schema_available);
                sample.len() + 8
            } else {
                128
            }
        };
        let l3_batch = (target_workset / avg_record_size.max(1)).clamp(500, 50_000);

        if rows.len() <= l3_batch {
            self.replace_many_binary_refs_single(table, rows)?;
        } else {
            for chunk in rows.chunks(l3_batch) {
                self.replace_many_binary_refs_single(table, chunk)?;
            }
        }
        Ok(())
    }

    /// 单批次零 clone 批量全量替换（PUT 语义）
    fn replace_many_binary_refs_single(
        &self,
        table: &str,
        rows: &[(i64, &[CompactValue])],
    ) -> PksResult<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let schema_available = self.is_schema_registered(table);
        let field_names = self.cached_field_names(table);
        // plan64：批量同戳
        let batch_ts = self.next_commit_ts();

        // 零 clone 快路径：直接序列化 CompactValue → bytes，跳过 Row 构造
        let pairs: Vec<(Vec<u8>, Vec<u8>)> = rows
            .iter()
            .map(|(key, values)| {
                let mut data = serialize_values_safe(*key, &field_names, values, schema_available);
                crate::bitcask_backend::serialize::append_commit_stamp(&mut data, batch_ts);
                let sealed = self.seal_value_bytes(&data)?;
                Ok((key.to_le_bytes().to_vec(), sealed))
            })
            .collect::<PksResult<_>>()?;

        self.engine
            .insert_many(table, &pairs)
            ?;
        Ok(())
    }
}
