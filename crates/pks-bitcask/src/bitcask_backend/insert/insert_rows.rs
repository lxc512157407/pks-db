//! BitcaskBackend 行插入方法组（自 insert/mod.rs impl 块 1:1 下沉）。

use pks_common::error::PksResult;
use pks_common::value::CompactValue;
use pks_common::value::Row;
use smallvec::SmallVec;
use std::sync::Arc;

use crate::bitcask::cpu_cache::optimal_workset_per_thread;
use crate::bitcask_backend::open::BitcaskBackend;
use crate::bitcask_backend::serialize::{serialize_row_safe, serialize_values_safe};

use super::estimate_record_size_from_schema;

impl BitcaskBackend {
    /// 直接写入 Row
    pub fn insert_row_impl(&self, table: &str, row: &Row) -> PksResult<()> {
        self.insert_row_with_txn_impl(table, row, None)
    }

    /// 直接写入 Row，并将插入快照归属到指定事务
    pub fn insert_row_with_txn_impl(
        &self,
        table: &str,
        row: &Row,
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        // plan64：打戳后落盘（戳在 seal 层之内，open 后可 peek）
        let plain = self.serialize_row_stamped(row, table);
        let data = self.seal_value_bytes(&plain)?;
        let key_bytes = row.key.to_le_bytes();
        // DirectIndex 由 engine.insert 内部 refresh_direct_index 自动维护（engine/insert.rs:122），
        // 无需 backend 层重复 di.set。
        self.engine
            .insert(table, &key_bytes, &data)
            ?;
        // A76: 为所属事务保存插入记录快照（rollback 时删除该行）
        self.save_insert_to_snapshot(table, row.key, txn_id)?;
        self.record_cache
            .write()
            .entry(table.to_string())
            .or_default()
            .insert(row.key, Arc::new(row.clone()));
        // Layer 5：插入新行时清除 deleted_keys tombstone
        self.deleted_keys
            .write()
            .entry(table.to_string())
            .or_default()
            .remove(&row.key);
        // plan64：行复活，同步清墓碑时刻
        self.clear_deleted_stamp(table, row.key);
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
        let schema_available = self.is_schema_registered(table);
        // 同步序列化：不再 spawn 嵌套线程池
        //
        // 此前每 batch spawn available_parallelism()（32核=32线程）做序列化，
        // 与外层写入线程叠加后（8×32=256线程挤32核）→ context switch 爆炸，
        // 多核扩展性急剧退化。序列化是 CPU-bound 轻量操作，
        // spawn + join 的开销（~10μs/线程）远大于序列化收益。
        // 改为调用线程内同步完成，让真正的并行度交由外层写入线程控制。
        // plan64：批量取一次戳（同批同戳——批内原子序，AS OF 语义足够）
        let batch_ts = self.next_commit_ts();
        let pairs: Vec<(Vec<u8>, Vec<u8>)> = rows
            .iter()
            .map(|(key, row)| {
                let mut data = serialize_row_safe(row, schema_available);
                crate::bitcask_backend::serialize::append_commit_stamp(&mut data, batch_ts);
                (key.to_le_bytes().to_vec(), data)
            })
            .collect();

        let pairs: Vec<(Vec<u8>, Vec<u8>)> = pairs
            .into_iter()
            .map(|(key, data)| Ok((key, self.seal_value_bytes(&data)?)))
            .collect::<PksResult<_>>()?;

        // DirectIndex 由 engine.insert_many 内部 refresh_direct_index 自动维护，
        // 无需 backend 层重复 di.set。
        self.engine
            .insert_many(table, &pairs)
            ?;
        // 快路径：txn_id 为 None 时跳过事务快照（save_insert_to_snapshot 内部也会短路）
        if txn_id.is_some() {
            for (key, _row) in rows {
                self.save_insert_to_snapshot(table, *key, txn_id)?;
            }
        }
        // record_cache 仅对小批量有意义；大批量写入时跳过缓存更新，
        // 避免全局写锁成为多线程瓶颈。读取时会从 engine lazy-load。
        if rows.len() <= 1024 {
            // plan43 M3（2026-09-12 重设计）：超限时拒绝准入，零清理成本
            let admit = self.record_cache_admit();
            let mut cache = self.record_cache.write();
            let table_cache = cache.entry(table.to_string()).or_default();
            for (key, row) in rows {
                if admit {
                    table_cache.insert(*key, Arc::new(row.clone()));
                }
            }
            // Layer 5：插入新行时清除 deleted_keys tombstone，保证后续 get_impl
            // 不因 tombstone 误判行已删除。
            self.deleted_keys
                .write()
                .entry(table.to_string())
                .or_default()
                .clear();
            // plan64：行复活，同步清本表墓碑时刻
            self.deleted_stamps.write().remove(table);
        }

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
        // 转换为引用切片，复用同一个零 clone 内部路径
        let refs: Vec<(i64, &[CompactValue])> =
            rows.iter().map(|(k, v)| (*k, v.as_slice())).collect();
        self.insert_many_binary_refs_impl(table, &refs)
    }

    /// 零 clone 批量写入入口：直接接受 (i64, &[CompactValue]) 切片
    ///
    /// 避免 backend_impl.rs 里 insert_many_binary 的 `.cloned()` 开销。
    /// 每个 CompactValue 只借用，不复制。
    pub(crate) fn insert_many_binary_refs_impl(
        &self,
        table: &str,
        rows: &[(i64, &[CompactValue])],
    ) -> PksResult<()> {
        if rows.is_empty() {
            return Ok(());
        }

        // L3 缓存友好的自适应分批
        //
        // 策略：workset = min(L2, L3 / 逻辑核数)
        //   - L2 每核独占，不随线程数变化（典型 1MB）
        //   - L3 所有核共享，按逻辑核数分摊（32核 32MB → 1MB/核）
        //   - 取较小值保证工作集不溢出
        //
        // CPUID 实时探测缓存大小，适配不同硬件。
        let target_workset = optimal_workset_per_thread();

        let schema_available = self.is_schema_registered(table);

        // 有 schema → 按字段类型精确估算（建表后固定不变，O(1)）
        // 无 schema → 序列化第一条数据兜底
        let avg_record_size = {
            let from_schema = estimate_record_size_from_schema(table, &self.entity_graph_arc());
            if from_schema > 0 {
                from_schema
            } else if !rows.is_empty() {
                let field_names = self.cached_field_names(table);
                let sample =
                    serialize_values_safe(rows[0].0, &field_names, rows[0].1, schema_available);
                sample.len() + 8
            } else {
                128
            }
        };
        let l3_batch = (target_workset / avg_record_size.max(1)).clamp(500, 50_000);

        if rows.len() <= l3_batch {
            return self.insert_many_binary_refs_single(table, rows);
        }
        for chunk in rows.chunks(l3_batch) {
            self.insert_many_binary_refs_single(table, chunk)?;
        }
        Ok(())
    }

    fn insert_many_binary_refs_single(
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

        // DirectIndex 由 engine.insert_many 内部 refresh_direct_index 自动维护，
        // 无需 backend 层重复 di.set/set_batch。
        self.engine
            .insert_many(table, &pairs)
            ?;
        // 案3 修复（2026-10-23）：Layer 5 墓碑清理补齐——本路径（自动提交 insert 的
        // 二进制直灌）此前写完 engine 直接返回，不清 deleted_keys，与
        // insert_rows_impl / insert_many_rows_with_txn_impl 的 Layer 5 语义不对称。
        // 后果链：delete(key) 填墓碑 → 同 key 再 insert（本路径）数据进 engine 但墓碑
        // 残留 → get_impl 第一层查墓碑直接返回 None → ensure_pk_unique 误判"键不存在"
        // → 后续同 key insert 全部静默吞掉（executor 层 case3 探针实锤：ins→del→ins
        // →ins 序列第 4 插不拒、scan 可见 get 不可见）。精准按批内 key 清理（不全表
        // clear——避免误清并发事务对其他键的墓碑）。record_cache 不登记：直灌路径
        // 手里是 CompactValue 列而非 Row，构造 Row 需 schema 反查不划算——get_impl
        // 的 cache miss → engine.get → 反序列化 → 回填 cache 链路天然兜底。
        {
            let mut deleted = self.deleted_keys.write();
            let tombstones = deleted.entry(table.to_string()).or_default();
            for (key, _) in rows {
                tombstones.remove(key);
            }
        }
        Ok(())
    }

    /// Shared-nothing 快路径批量插入（IoT/日志场景最优解）
    ///
    /// 与 insert_many_binary_impl 的区别：走 engine.insert_many_raw，
    /// 绕过 field_indexes 全局写锁，仅更新分片化 index + ShardedKeySet。
    /// 写入后可通过 build_secondary_indexes 异步补建字段索引。
    #[allow(dead_code)]
    pub(crate) fn insert_many_binary_raw_impl(
        &self,
        table: &str,
        rows: &[(i64, SmallVec<[CompactValue; 32]>)],
    ) -> PksResult<u64> {
        if rows.is_empty() {
            return Ok(0);
        }
        let schema_available = self.is_schema_registered(table);
        let field_names = self.cached_field_names(table);
        // 零 clone 快路径：直接序列化，跳过 Row 构造
        let pairs: Vec<(Vec<u8>, Vec<u8>)> = rows
            .iter()
            .map(|(key, values)| {
                let data = serialize_values_safe(*key, &field_names, values, schema_available);
                Ok((key.to_le_bytes().to_vec(), self.seal_value_bytes(&data)?))
            })
            .collect::<PksResult<_>>()?;

        // DirectIndex 由 engine.insert_many_raw 内部 refresh_direct_index 自动维护（engine/insert.rs:346-349），
        // 无需 backend 层重复 di.set。
        let count = self
            .engine
            .insert_many_raw(table, &pairs)
            ?;

        Ok(count)
    }
}
