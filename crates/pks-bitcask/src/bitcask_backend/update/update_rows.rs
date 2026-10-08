//! 行更新与批量更新（自 update/mod.rs impl 块 1:1 下沉）。

use pks_common::error::PksResult;
use pks_common::value::CompactValue;
use pks_common::value::Row;
use serde_json::Value;
use smallvec::SmallVec;
use std::collections::HashMap;
use std::sync::Arc;

use crate::bitcask_backend::open::BitcaskBackend;
use crate::bitcask_backend::serialize::{deserialize_row_with_graph, serialize_row_safe};

use super::PreparedUpdateRow;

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
    pub fn update_with_txn_impl(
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
        if let Some(deleted) = self.deleted_keys.read().get(table)
            && deleted.contains(&key)
        {
            return Ok(());
        }

        // 一次读取，复用于快照 + 反序列化（原来调用了两次 engine.get）
        let old_bytes = self
            .engine
            .get(table, &key_bytes)
            ?;

        if let Some(ref old) = old_bytes {
            self.save_to_snapshot(table, key, old, txn_id)?;
        }

        let mut row = if let Some(ref bytes) = old_bytes {
            let plain = self.open_value_bytes(bytes)?;
            // wire_compare v11 fail-closed（与 update_atomic 同款）：deserialize
            // 失败曾 fallback 空 values 行照常写回——后续 row.set 按 field 索引
            // 找不到槽位会 push 到 values 尾部，serialize 后列错位（线上实锤
            // aid=null 行）。现在显式报错，拒绝覆盖。
            let old_row =
                deserialize_row_with_graph(&plain, table, &self.entity_graph_arc()).ok_or_else(
                    || {
                        pks_common::error::PksError::Internal(format!(
                            "update: existing row at key {key} failed to deserialize (refusing to overwrite)"
                        ))
                    },
                )?;
            old_row
        } else {
            // 行不存在时按 schema 构造空行：field_names 与 values 必须等长，
            // 否则后续 Row::set 会按 field 索引写入 values 导致越界 panic。
            let names = self.cached_field_names(table);
            let values = names.iter().map(|_| CompactValue::Null).collect();
            Row {
                key,
                field_names: names,
                values,
                system_values: std::collections::HashMap::new(),
             }
        };

        // AI 原生系统列（`$vector*`）：必须在位置列循环前并入 `system_values` 并从
        // 位置循环剔除——`Row::set` 对 `field_names` 未含字段会**追加**进位置数组
        // （value_impl.rs:134），既污染位置契约，又使向量无法随行耐久/回读。
        // wire_compare v11.7：`_pks_*` 元数据列（_pks_uid/_pks_owner，pax 层
        // system_values sidecar 承载）同理剥除——backfill_uids 的单列 patch
        // 带此列写 bitcask 时，追加的第 5 列经 4 列 field_types 序列化 →
        // 列位错乱成「单列残行」（探针实锤）。
        crate::bitcask_backend::utils::merge_system_columns(&mut row, &values);
        for (k, v) in values {
            if pks_common::value::is_vector_system_column(&k) || k.starts_with("_pks_") {
                continue; // 系统列不进位置数组
            }
            row.set(&k, CompactValue::from_json_value(v));
        }

        row.key = key;
        let plain = self.serialize_row_for_table(&row, table);
        let data = self.seal_value_bytes(&plain)?;
        self.engine
            .insert(table, &key_bytes, &data)
            ?;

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
    /// BATCH14-🟠-2 排除备注：阶段1 逐行读取旧值期间若其他事务并发修改同一 key，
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
        let field_names = self.cached_field_names(table);
        let schema_available = self.is_schema_registered(table);

        // 阶段1：批量读取旧行 + 应用更新 + 序列化
        let mut pairs: Vec<PreparedUpdateRow> = Vec::with_capacity(keys.len());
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
        let pairs_ref: Vec<(Vec<u8>, Vec<u8>)> = pairs
            .iter()
            .map(|(k, d, _)| (k.clone(), d.clone()))
            .collect();

        let offsets = self
            .engine
            .insert_many(table, &pairs_ref)
            ?;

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
    /// 返回 `(PreparedUpdateRow, row)`，分别用于 insert_many 与 record_cache。
    fn prepare_update_row(
        &self,
        table: &str,
        key: i64,
        values: &HashMap<String, Value>,
        txn_id: Option<&str>,
        field_names: &Arc<Vec<String>>,
        schema_available: bool,
    ) -> PksResult<(PreparedUpdateRow, Row)> {
        let key_bytes = key.to_le_bytes();

        // 一次读取，复用于快照 + 反序列化（原来调用了两次 engine.get）
        let old_bytes = self
            .engine
            .get(table, &key_bytes)
            ?;

        // 保存事务快照
        self.maybe_save_snapshot(table, key, &old_bytes, txn_id)?;

        // 反序列化旧行（无旧行则构造全 Null 行）。
        // wire_compare v11 fail-closed：旧行存在但 open/deserialize 失败时
        // 曾静默回 null_row——后续 row.set 只填更新字段，序列化出
        // 「全 Null + 单字段」的错位行（线上实锤：count(aid)=9999、
        // 坏行 = `||-200|`）。现在显式报错，拒绝覆盖。
        let mut row = self.deserialize_or_null_row(&old_bytes, table, key, field_names)?;

        // 应用更新（系统列先并入 system_values 并跳过位置循环，理由同
        // `update_with_txn_impl`；批量路径经本函数，故此处为唯一必改点）
        crate::bitcask_backend::utils::merge_system_columns(&mut row, values);
        for (k, v) in values {
            if pks_common::value::is_vector_system_column(k) || k.starts_with("_pks_") {
                continue;
            }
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
        if let Some(old) = old_bytes
            && txn_id.is_some()
        {
            self.save_to_snapshot(table, key, old, txn_id)?;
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
    ) -> PksResult<Row> {
        let Some(bytes) = old_bytes else {
            return Ok(Self::null_row(key, field_names));
        };
        let plain = self.open_value_bytes(bytes).map_err(|e| {
            pks_common::error::PksError::Internal(format!(
                "update: existing row at key {key} open failed (refusing to overwrite): {e:?}"
            ))
        })?;
        match deserialize_row_with_graph(&plain, table, &self.entity_graph_arc()) {
            Some(row) => Ok(row),
            None => Err(pks_common::error::PksError::Internal(format!(
                "update: existing row at key {key} failed to deserialize (refusing to overwrite)"
            ))),
        }
    }

    /// 构造全 Null 占位行（字段名共享同一 Arc，零拷贝）。
    fn null_row(key: i64, field_names: &Arc<Vec<String>>) -> Row {
        Row {
            key,
            field_names: field_names.clone(),
            values: field_names.iter().map(|_| CompactValue::Null).collect(),
         system_values: std::collections::HashMap::new()}
    }

    /// 阶段3：批量刷新 DirectIndex（keys[i] → offsets[i]）。
    fn refresh_direct_index_update(
        engine: &crate::bitcask::engine::PksEngine,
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
}
