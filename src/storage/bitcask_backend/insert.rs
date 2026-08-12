/// Bitcask 后端插入操作模块
use crate::entity::FieldType;
use crate::error::{PksError, PksResult};
use crate::storage::bitcask::cpu_cache::optimal_workset_per_thread;
use crate::storage::bitcask_backend::open::BitcaskBackend;
use crate::storage::bitcask_backend::serialize::{serialize_row_safe, serialize_values_safe};
use crate::storage::bitcask_backend::utils::get_field_names;
use crate::storage::pks_backend::{CompactValue, Row};
use smallvec::SmallVec;
use std::sync::Arc;

/// 根据 schema 字段定义估算单条记录的序列化字节数
///
/// 有 schema：按字段类型精确计算，建表后固定不变
/// 无 schema：返回 0（由调用方序列化第一条数据兜底）
fn estimate_record_size_from_schema(
    table: &str,
    entity_graph: &dashmap::DashMap<String, crate::entity::EntityDef>,
) -> usize {
    let entity = match crate::entity::registry::get_entity(entity_graph, table) {
        Some(e) => e,
        None => return 0,
    };
    if entity.fields.is_empty() {
        return 0;
    }

    let mut size = 9usize; // format byte(1) + key(8)

    // V2 bitmap 格式：bitmap(8) + 各非 null 字段值
    size += 8; // bitmap
    for field in &entity.fields {
        size += field_type_value_size(&field.field_type);
    }

    size
}

/// 估算单个字段值的序列化字节数（V2 紧凑格式）
fn field_type_value_size(ft: &FieldType) -> usize {
    match ft {
        FieldType::I64 | FieldType::F64 | FieldType::Timestamp | FieldType::Date | FieldType::Serial => 1 + 8,
        FieldType::Bool => 1 + 1,
        FieldType::Uuid => 1 + 16,
        FieldType::Decimal { .. } => 1 + 16,  // tag + i128
        // 变长类型：tag + u32 len + 平均数据
        FieldType::String => 1 + 4 + 24,      // 平均 24B（name/email/phone 等）
        FieldType::Bytes => 1 + 4 + 32,
        FieldType::Json => 1 + 4 + 64,
        FieldType::Enum { values } => {
            let avg = values.iter().map(|v| v.len()).next().unwrap_or(8);
            1 + 4 + avg
        }
        FieldType::Array { element_type, length } => {
            let elem = field_type_value_size(element_type);
            let count = length.unwrap_or(8);
            1 + 4 + elem * count
        }
        FieldType::Struct { fields } => {
            let inner: usize = fields.iter().map(|f| field_type_value_size(&f.field_type)).sum();
            1 + inner
        }
    }
}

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
        let plain = self.serialize_row_for_table(row, table);
        let data = self.seal_value_bytes(&plain)?;
        let key_bytes = row.key.to_le_bytes();
        // DirectIndex 由 engine.insert 内部 refresh_direct_index 自动维护（engine/insert.rs:122），
        // 无需 backend 层重复 di.set。
        self.engine
            .insert(table, &key_bytes, &data)
            .map_err(|e| PksError::StorageError(e.to_string()))?;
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
        let pairs: Vec<(Vec<u8>, Vec<u8>)> = rows
            .iter()
            .map(|(key, row)| {
                let data = serialize_row_safe(row, schema_available);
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
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        // 快路径：txn_id 为 None 时跳过事务快照（save_insert_to_snapshot 内部也会短路）
        if txn_id.is_some() {
            for (key, _row) in rows {
                self.save_insert_to_snapshot(table, *key, txn_id)?;
            }
        }
        // record_cache 仅对小批量有意义；大批量写入时跳过缓存更新，
        // 避免全局写锁成为多线程瓶颈。读取时会从 engine lazy-load。
        if rows.len() <= 1024 {
            let mut cache = self.record_cache.write();
            let table_cache = cache.entry(table.to_string()).or_default();
            for (key, row) in rows {
                table_cache.insert(*key, Arc::new(row.clone()));
            }
            // Layer 5：插入新行时清除 deleted_keys tombstone，保证后续 get_impl
            // 不因 tombstone 误判行已删除。
            self.deleted_keys
                .write()
                .entry(table.to_string())
                .or_default()
                .clear();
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
                let field_names = get_field_names(table, &self.entity_graph_arc());
                let sample = serialize_values_safe(
                    rows[0].0,
                    &field_names,
                    rows[0].1,
                    schema_available,
                );
                sample.len() + 8
            } else {
                128
            }
        };
        let l3_batch = (target_workset / avg_record_size.max(1)).max(500).min(50_000);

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
        let field_names = get_field_names(table, &self.entity_graph_arc());

        // 零 clone 快路径：直接序列化 CompactValue → bytes，跳过 Row 构造
        let pairs: Vec<(Vec<u8>, Vec<u8>)> = rows
            .iter()
            .map(|(key, values)| {
                let data = serialize_values_safe(*key, &field_names, values, schema_available);
                let sealed = self.seal_value_bytes(&data)?;
                Ok((key.to_le_bytes().to_vec(), sealed))
            })
            .collect::<PksResult<_>>()?;

        // DirectIndex 由 engine.insert_many 内部 refresh_direct_index 自动维护，
        // 无需 backend 层重复 di.set/set_batch。
        self.engine
            .insert_many(table, &pairs)
            .map_err(|e| PksError::StorageError(e.to_string()))?;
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
        let field_names = get_field_names(table, &self.entity_graph_arc());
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
            .map_err(|e| PksError::StorageError(e.to_string()))?;

        Ok(count)
    }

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
        let plain = self.serialize_row_for_table(row, table);
        let data = self.seal_value_bytes(&plain)?;
        let key_bytes = row.key.to_le_bytes();

        // 读取旧值（用于事务快照）
        let old_bytes = self
            .engine
            .get(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?;

        if let Some(ref old) = old_bytes {
            // 覆盖已有行：保存旧值快照（rollback 还原）
            self.save_to_snapshot(table, row.key, old, txn_id)?;
        } else {
            // 新插入行：保存插入快照（rollback 删除）
            self.save_insert_to_snapshot(table, row.key, txn_id)?;
        }

        self.engine
            .insert(table, &key_bytes, &data)
            .map_err(|e| PksError::StorageError(e.to_string()))?;

        // record_cache 直接覆盖（PUT 语义允许主键相同）
        self.record_cache
            .write()
            .entry(table.to_string())
            .or_default()
            .insert(row.key, Arc::new(row.clone()));
        Ok(())
    }

    /// 直接批量写入 Row（全量替换，PUT 语义）
    pub(crate) fn replace_many_rows_impl(
        &self,
        table: &str,
        rows: &[(i64, Row)],
    ) -> PksResult<()> {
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
        let field_names = get_field_names(table, &self.entity_graph_arc());

        // 阶段1：批量序列化 + 保存事务快照
        let mut pairs: Vec<(Vec<u8>, Vec<u8>)> = Vec::with_capacity(rows.len());
        for (key, row) in rows {
            let key_bytes = key.to_le_bytes();

            // 读取旧值（用于事务快照）
            let old_bytes = self
                .engine
                .get(table, &key_bytes)
                .map_err(|e| PksError::StorageError(e.to_string()))?;

            if let Some(ref old) = old_bytes {
                self.save_to_snapshot(table, *key, old, txn_id)?;
            } else {
                self.save_insert_to_snapshot(table, *key, txn_id)?;
            }

            let data = serialize_row_safe(row, schema_available);
            let sealed = self.seal_value_bytes(&data)?;
            pairs.push((key_bytes.to_vec(), sealed));
        }

        // 阶段2：一次 journal append（DirectIndex 自动维护）
        self.engine
            .insert_many(table, &pairs)
            .map_err(|e| PksError::StorageError(e.to_string()))?;

        // 阶段3：更新 record_cache
        if txn_id.is_some() || !self.transactions.read().is_ok_and(|t| t.is_empty()) {
            // 有活跃事务时逐行保存快照（上面已在循环中处理）
        }
        for (key, row) in rows {
            self.record_cache
                .write()
                .entry(table.to_string())
                .or_default()
                .insert(*key, Arc::new(row.clone()));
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
        let field_names = get_field_names(table, &self.entity_graph_arc());

        let avg_record_size = {
            let from_schema = estimate_record_size_from_schema(table, &self.entity_graph_arc());
            if from_schema > 0 {
                from_schema
            } else if !rows.is_empty() {
                let sample = serialize_values_safe(
                    rows[0].0,
                    &field_names,
                    rows[0].1,
                    schema_available,
                );
                sample.len() + 8
            } else {
                128
            }
        };
        let l3_batch = (target_workset / avg_record_size.max(1)).max(500).min(50_000);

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
        let field_names = get_field_names(table, &self.entity_graph_arc());

        // 零 clone 快路径：直接序列化 CompactValue → bytes，跳过 Row 构造
        let pairs: Vec<(Vec<u8>, Vec<u8>)> = rows
            .iter()
            .map(|(key, values)| {
                let data = serialize_values_safe(*key, &field_names, values, schema_available);
                let sealed = self.seal_value_bytes(&data)?;
                Ok((key.to_le_bytes().to_vec(), sealed))
            })
            .collect::<PksResult<_>>()?;

        self.engine
            .insert_many(table, &pairs)
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        Ok(())
    }
}
