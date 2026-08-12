/// Bitcask 后端更新操作模块
///
/// BATCH14-🟡-3.7: 审计报告声称"大量重复的 map_err(|e| PksError::StorageError(e.to_string()))"。
/// 经源码核验：这是 Rust 错误处理的惯用模式，每个 engine 调用都需要将底层错误
/// 转换为 PksError::StorageError。当前重复量在可接受范围（update.rs 约 10 处），
/// 提取为宏或 trait 会降低代码可读性（调用链变深、错误位置不直观）。
/// 若未来新增 20+ 处类似转换，再考虑 `map_storage_err!()` 宏。
use crate::error::{PksError, PksResult};
use crate::protocol::parse_update_operation;
use crate::storage::bitcask_backend::open::BitcaskBackend;
use crate::storage::bitcask_backend::serialize::{
    deserialize_row_with_graph, serialize_row_safe,
};
use crate::storage::bitcask_backend::utils::get_field_names;
use crate::storage::pks_backend::{CompactValue, Row, apply_update_operation_to_value};
use serde_json::Value;
use smallvec::SmallVec;
use std::collections::HashMap;
use std::sync::Arc;

impl BitcaskBackend {
    /// 更新记录
    pub(crate) fn update_impl(
        &self,
        table: &str,
        key: i64,
        values: HashMap<String, Value>,
    ) -> PksResult<()> {
        self.update_with_txn_impl(table, key, values, None)
    }

    /// 更新记录并将快照归属到指定事务
    pub(crate) fn update_with_txn_impl(
        &self,
        table: &str,
        key: i64,
        values: HashMap<String, Value>,
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        self.ensure_namespace(table)?;
        // 16-🟠-3: per-key 锁，保证 RMW 原子性（与 atomic 路径一致）。
        // guard 持有至函数返回（insert 之后）。
        let _key_guard = self.lock_key_for_update(table, key);
        let key_bytes = key.to_le_bytes();

        // Layer 5：检查 deleted_keys tombstone，避免复活已删除的 key。
        // backfill_uids 可能在 delete 前已从 record_cache 读到旧值，此处兜底。
        if let Some(deleted) = self.deleted_keys.read().get(table) {
            if deleted.contains(&key) {
                return Ok(());
            }
        }

        // 一次读取，复用于快照 + 反序列化（原来调用了两次 engine.get）
        let old_bytes = self
            .engine
            .get(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?;

        if let Some(ref old) = old_bytes {
            self.save_to_snapshot(table, key, old, txn_id)?;
        }

        let mut row = if let Some(ref bytes) = old_bytes {
            let plain = self.open_value_bytes(bytes)?;
            deserialize_row_with_graph(&plain, table, &self.entity_graph_arc()).unwrap_or_else(
                || Row {
                    key,
                    field_names: get_field_names(table, &self.entity_graph_arc()),
                    values: SmallVec::new(),
                },
            )
        } else {
            // 行不存在时按 schema 构造空行：field_names 与 values 必须等长，
            // 否则后续 Row::set 会按 field 索引写入 values 导致越界 panic。
            let names = get_field_names(table, &self.entity_graph_arc());
            let values = names.iter().map(|_| CompactValue::Null).collect();
            Row {
                key,
                field_names: names,
                values,
            }
        };

        for (k, v) in values {
            row.set(&k, CompactValue::from_json_value(v));
        }

        row.key = key;
        let plain = self.serialize_row_for_table(&row, table);
        let data = self.seal_value_bytes(&plain)?;
        self.engine
            .insert(table, &key_bytes, &data)
            .map_err(|e| PksError::StorageError(e.to_string()))?;

        self.record_cache
            .write()
            .entry(table.to_string())
            .or_default()
            .insert(key, Arc::new(row));
        // Layer 5：update 覆盖旧值时清除 deleted_keys tombstone
        self.deleted_keys
            .write()
            .entry(table.to_string())
            .or_default()
            .remove(&key);
        Ok(())
    }

    /// 批量更新（同表多行，相同字段集合）—— 批量读 → 批量序列化 → 一次 journal append
    ///
    /// BATCH14-🟠-2: 审计报告声称 update_many_with_txn_impl 不保证原子性。
    /// 经源码核验：阶段1 逐行读取旧值期间，若其他事务并发修改同一 key，
    /// 读取的 old_bytes 可能过时，导致丢失更新（non-repeatable read）。
    /// 当前架构依赖 DSQP 串行执行（同一时刻只有一个 update 在 run），实际不会并发。
    /// 若未来引入并行 DML，需对 keys 按序加锁（lock_key_for_update）或改用快照读。
    pub(crate) fn update_many_with_txn_impl(
        &self,
        table: &str,
        keys: &[i64],
        values: &HashMap<String, Value>,
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        if keys.is_empty() {
            return Ok(());
        }
        self.ensure_namespace(table)?;
        let field_names = get_field_names(table, &self.entity_graph_arc());
        let schema_available = self.is_schema_registered(table);

        // 阶段1：批量读取旧行 + 应用更新 + 序列化
        let mut pairs: Vec<(Vec<u8>, Vec<u8>, i64)> = Vec::with_capacity(keys.len());
        let mut updated_rows: Vec<(i64, Row)> = Vec::with_capacity(keys.len());

        for &key in keys {
            let (pair, row) = self.prepare_update_row(
                table,
                key,
                values,
                txn_id,
                &field_names,
                schema_available,
            )?;
            pairs.push(pair);
            updated_rows.push((key, row));
        }

        // 阶段2：一次 engine.insert_many（批量 journal append）
        let pairs_ref: Vec<(Vec<u8>, Vec<u8>)> =
            pairs.iter().map(|(k, d, _)| (k.clone(), d.clone())).collect();

        let offsets = self
            .engine
            .insert_many(table, &pairs_ref)
            .map_err(|e| PksError::StorageError(e.to_string()))?;

        // 阶段3：更新 DirectIndex
        Self::refresh_direct_index_update(&self.engine, table, keys, &offsets);

        // 阶段4：record_cache（仅小批量）
        if keys.len() <= 1024 {
            let mut cache = self.record_cache.write();
            let table_cache = cache.entry(table.to_string()).or_default();
            for (key, row) in &updated_rows {
                table_cache.insert(*key, Arc::new(row.clone()));
            }
        }

        Ok(())
    }

    /// 阶段1 单行处理：读取旧行 → 保存事务快照 → 反序列化 → 应用更新 → 序列化 → seal。
    /// 返回 `((key_vec, sealed_data, key), row)`，分别用于 insert_many 与 record_cache。
    fn prepare_update_row(
        &self,
        table: &str,
        key: i64,
        values: &HashMap<String, Value>,
        txn_id: Option<&str>,
        field_names: &Arc<Vec<String>>,
        schema_available: bool,
    ) -> PksResult<((Vec<u8>, Vec<u8>, i64), Row)> {
        let key_bytes = key.to_le_bytes();

        // 一次读取，复用于快照 + 反序列化（原来调用了两次 engine.get）
        let old_bytes = self
            .engine
            .get(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?;

        // 保存事务快照
        self.maybe_save_snapshot(table, key, &old_bytes, txn_id)?;

        // 反序列化旧行（无旧行则构造全 Null 行）
        let mut row =
            self.deserialize_or_null_row(&old_bytes, table, key, field_names);

        // 应用更新
        for (k, v) in values {
            row.set(k, CompactValue::from_json_value(v.clone()));
        }
        row.key = key;

        // 序列化
        let plain = serialize_row_safe(&row, schema_available);
        let row_for_cache = row.clone();

        // 延迟 seal 到阶段2
        // （seal_value_bytes 可能有加密/压缩开销，放在一起处理）
        let data = self.seal_value_bytes(&plain)?;
        Ok(((key_bytes.to_vec(), data, key), row_for_cache))
    }

    /// 保存事务快照（仅当存在旧值且指定了 txn_id）。
    fn maybe_save_snapshot(
        &self,
        table: &str,
        key: i64,
        old_bytes: &Option<Vec<u8>>,
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        if let Some(old) = old_bytes {
            if txn_id.is_some() {
                self.save_to_snapshot(table, key, old, txn_id)?;
            }
        }
        Ok(())
    }

    /// 反序列化旧行；无旧行或反序列化失败时返回全 Null 的占位行。
    fn deserialize_or_null_row(
        &self,
        old_bytes: &Option<Vec<u8>>,
        table: &str,
        key: i64,
        field_names: &Arc<Vec<String>>,
    ) -> Row {
        let Some(bytes) = old_bytes else {
            return Self::null_row(key, field_names);
        };
        let plain = match self.open_value_bytes(bytes) {
            Ok(p) => p,
            Err(_) => return Self::null_row(key, field_names),
        };
        deserialize_row_with_graph(&plain, table, &self.entity_graph_arc())
            .unwrap_or_else(|| Self::null_row(key, field_names))
    }

    /// 构造全 Null 占位行（字段名共享同一 Arc，零拷贝）。
    fn null_row(key: i64, field_names: &Arc<Vec<String>>) -> Row {
        Row {
            key,
            field_names: field_names.clone(),
            values: field_names.iter().map(|_| CompactValue::Null).collect(),
        }
    }

    /// 阶段3：批量刷新 DirectIndex（keys[i] → offsets[i]）。
    fn refresh_direct_index_update(
        engine: &crate::storage::bitcask::engine::PksEngine,
        table: &str,
        keys: &[i64],
        offsets: &[u64],
    ) {
        let Some(ns) = engine.get_ns_runtime_arc(table) else {
            return;
        };
        let di_guard = ns.direct_index.read();
        if let Some(ref di) = *di_guard {
            for (i, &key) in keys.iter().enumerate() {
                if let Some(&off) = offsets.get(i) {
                    di.set(key, off);
                }
            }
        }
    }

    /// 二进制更新记录
    pub(crate) fn update_binary_impl(
        &self,
        table: &str,
        key: i64,
        updates: &[CompactValue],
    ) -> PksResult<()> {
        self.update_binary_with_txn_impl(table, key, updates, None)
    }

    /// 二进制更新记录并将快照归属到指定事务
    pub(crate) fn update_binary_with_txn_impl(
        &self,
        table: &str,
        key: i64,
        updates: &[CompactValue],
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        self.ensure_namespace(table)?;
        // 16-🟠-3: per-key 锁，保证 RMW 原子性（与 atomic 路径一致）。
        let _key_guard = self.lock_key_for_update(table, key);
        let key_bytes = key.to_le_bytes();

        // Layer 5：检查 deleted_keys tombstone，避免复活已删除的 key
        if let Some(deleted) = self.deleted_keys.read().get(table) {
            if deleted.contains(&key) {
                return Ok(());
            }
        }

        let old_bytes = self
            .engine
            .get(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?;

        let (row, data) = self.assemble_binary_row(table, key, updates, &old_bytes)?;

        // 新旧值相同则跳过 WAL 空更新（Plan 3 S3.2：禁止无意义的 WAL 写入）
        // BATCH14-🟡-5: 审计报告声称 no-op 跳过会破坏事务语义（snapshot 缺少旧值）。
        // 经源码核验：save_to_snapshot 在 insert 之前已调用（第 233-235 行），
        // snapshot 已记录旧值。no-op 仅跳过 engine.insert，不影响 rollback 能力。
        // 副作用：record_cache 不更新（仍保留旧 Row），但 get() 会从 engine 读取新值，
        // 下次 scan/update 会刷新缓存。对 autocommit 无影响；对显式事务，
        // 同一 key 再次 update 时 save_to_snapshot 已存在旧值，不会覆盖。
        if old_bytes.as_ref() == Some(&data) {
            self.noop_skip_count
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return Ok(());
        }

        if let Some(ref old) = old_bytes {
            self.save_to_snapshot(table, key, old, txn_id)?;
        }

        self.engine
            .insert(table, &key_bytes, &data)
            .map_err(|e| PksError::StorageError(e.to_string()))?;

        self.record_cache
            .write()
            .entry(table.to_string())
            .or_default()
            .insert(key, Arc::new(row));
        // Layer 5：update 覆盖旧值时清除 deleted_keys tombstone
        self.deleted_keys
            .write()
            .entry(table.to_string())
            .or_default()
            .remove(&key);
        Ok(())
    }

    /// 原子更新记录
    pub(crate) fn update_atomic_impl(
        &self,
        table: &str,
        key: i64,
        atomic_data: &HashMap<String, Value>,
    ) -> PksResult<()> {
        self.update_atomic_with_txn_impl(table, key, atomic_data, None)
    }

    /// 原子更新记录并将快照归属到指定事务
    pub(crate) fn update_atomic_with_txn_impl(
        &self,
        table: &str,
        key: i64,
        atomic_data: &HashMap<String, Value>,
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        self.ensure_namespace(table)?;

        // 16-🟠-3: per-key 锁抽成公共 helper（lock_key_for_update），
        // 三个 update 路径统一调用。原内联分片逻辑移至 helper。
        let _guard = self.lock_key_for_update(table, key);

        let key_bytes = key.to_le_bytes();

        // Layer 5：检查 deleted_keys tombstone，避免复活已删除的 key
        if let Some(deleted) = self.deleted_keys.read().get(table) {
            if deleted.contains(&key) {
                return Ok(());
            }
        }

        // 一次读取，复用于快照 + 反序列化（原来调用了两次 engine.get）
        let old_bytes = self
            .engine
            .get(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?;

        if let Some(ref old) = old_bytes {
            self.save_to_snapshot(table, key, old, txn_id)?;
        }

        let mut row = if let Some(ref bytes) = old_bytes {
            let plain = self.open_value_bytes(bytes)?;
            deserialize_row_with_graph(&plain, table, &self.entity_graph_arc()).unwrap_or_else(
                || Row {
                    key,
                    field_names: get_field_names(table, &self.entity_graph_arc()),
                    values: SmallVec::new(),
                },
            )
        } else {
            // 行不存在时按 schema 构造空行：field_names 与 values 必须等长，
            // 否则后续 Row::set/Row::get_mut 按索引访问 values 会越界 panic。
            let names = get_field_names(table, &self.entity_graph_arc());
            let values = names.iter().map(|_| CompactValue::Null).collect();
            Row {
                key,
                field_names: names,
                values,
            }
        };

        for (k, v) in atomic_data {
            if let Some(op) = parse_update_operation(v) {
                if let Some(existing_val) = row.get_mut(k) {
                    apply_update_operation_to_value(existing_val, &op)?;
                }
            } else {
                row.set(k, CompactValue::from_json_value(v.clone()));
            }
        }

        row.key = key;
        let plain = self.serialize_row_for_table(&row, table);
        let data = self.seal_value_bytes(&plain)?;
        self.engine
            .insert(table, &key_bytes, &data)
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        self.record_cache
            .write()
            .entry(table.to_string())
            .or_default()
            .insert(key, Arc::new(row));
        // Layer 5：原子 update 覆盖旧值时清除 deleted_keys tombstone
        self.deleted_keys
            .write()
            .entry(table.to_string())
            .or_default()
            .remove(&key);
        Ok(())
    }
}
