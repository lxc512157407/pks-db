/// Bitcask 后端更新操作模块
///
/// BATCH14-🟡-3.7 排除备注：重复的 `map_err(|e| PksError::StorageError(e.to_string()))` 是
/// Rust 错误处理的惯用模式，每个 engine 调用都需要将底层错误
/// 转换为 PksError::StorageError。当前重复量在可接受范围（update.rs 约 10 处），
/// 提取为宏或 trait 会降低代码可读性（调用链变深、错误位置不直观）。
/// 若未来新增 20+ 处类似转换，再考虑 `map_storage_err!()` 宏。
use pks_common::error::PksResult;
use pks_common::protocol_types::parse_update_operation;
use crate::bitcask_backend::open::BitcaskBackend;
use crate::bitcask_backend::serialize::{deserialize_row_with_graph, serialize_row_safe};
use pks_common::value::CompactValue;
use pks_common::value::Row;
use pks_common::backend_utils::apply_update_operation_to_value;
use serde_json::Value;
use smallvec::SmallVec;
use std::collections::HashMap;
use std::sync::Arc;

/// `prepare_update_row` 的产出：(key_bytes, sealed_data, key)——
/// 分别供 engine.insert_many 与 record_cache 消费。
type PreparedUpdateRow = (Vec<u8>, Vec<u8>, i64);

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
            deserialize_row_with_graph(&plain, table, &self.entity_graph_arc()).unwrap_or_else(
                || Row {
                    key,
                    field_names: self.cached_field_names(table),
                    values: SmallVec::new(),
                },
            )
        } else {
            // 行不存在时按 schema 构造空行：field_names 与 values 必须等长，
            // 否则后续 Row::set 会按 field 索引写入 values 导致越界 panic。
            let names = self.cached_field_names(table);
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

        // 反序列化旧行（无旧行则构造全 Null 行）
        let mut row = self.deserialize_or_null_row(&old_bytes, table, key, field_names);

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
        if let Some(deleted) = self.deleted_keys.read().get(table)
            && deleted.contains(&key)
        {
            return Ok(());
        }

        let old_bytes = self
            .engine
            .get(table, &key_bytes)
            ?;

        let (row, data) = self.assemble_binary_row(table, key, updates, &old_bytes)?;

        // 新旧值相同则跳过 WAL 空更新（Plan 3 S3.2：禁止无意义的 WAL 写入）
        // BATCH14-🟡-5 排除备注：save_to_snapshot 在 insert 之前已调用（第 233-235 行），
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
            deserialize_row_with_graph(&plain, table, &self.entity_graph_arc()).unwrap_or_else(
                || Row {
                    key,
                    field_names: self.cached_field_names(table),
                    values: SmallVec::new(),
                },
            )
        } else {
            // 行不存在时按 schema 构造空行：field_names 与 values 必须等长，
            // 否则后续 Row::set/Row::get_mut 按索引访问 values 会越界 panic。
            let names = self.cached_field_names(table);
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
            ?;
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

// ═══════════════════════════════════════════════════════════════════════
// R5 全量批（plan41-coverage-closure，2026-09-17）：update 部分字段合并 /
// tombstone 拒复活（Layer5）/ no-op 空更新跳过（Plan3 S3.2）/ atomic 8 算子
// / rollback 快照还原 / update_many 批量 + DirectIndex 刷新。
// ═══════════════════════════════════════════════════════════════════════
#[cfg(test)]
mod update_deep_tests {
    use super::*;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use pks_common::storage_backend::StorageBackend as _;

    fn backend() -> BitcaskBackend {
        BitcaskBackend::open_memory().unwrap()
    }

    fn entity(name: &str) -> EntityDef {
        EntityDef {
            table_name: name.into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "v".into(), field_type: FieldType::I64, ..Default::default() },
                FieldDef { name: "s".into(), field_type: FieldType::String, nullable: true, ..Default::default() },
            ],
            ..Default::default()
        }
    }

    fn seed_row(b: &BitcaskBackend, table: &str, key: i64, v: i64, s: &str) {
        let mut m = HashMap::new();
        m.insert("id".to_string(), serde_json::json!(key));
        m.insert("v".to_string(), serde_json::json!(v));
        m.insert("s".to_string(), serde_json::json!(s));
        b.insert(table, key, m).unwrap();
    }

    fn get_v(b: &BitcaskBackend, table: &str, key: i64) -> Option<i64> {
        b.get(table, key)
            .unwrap()
            .and_then(|r| r.values.iter().zip(r.field_names.iter()).find(|(val, name)| name.as_str() == "v").map(|(val, _)| val.to_json_value().as_i64()).flatten())
    }

    #[test]
    fn update_merges_partial_fields_keeps_others() {
        let b = backend();
        b.create_table(&entity("um")).unwrap();
        seed_row(&b, "um", 1, 100, "hello");
        // 只改 s：v 保持 100
        b.update("um", 1, HashMap::from([("s".to_string(), serde_json::json!("world"))])).unwrap();
        let row = b.get("um", 1).unwrap().unwrap();
        let by_name = |name: &str| {
            row.values
                .iter()
                .zip(row.field_names.iter())
                .find(|(_, n)| n.as_str() == name)
                .map(|(v, _)| v.to_json_value())
        };
        assert_eq!(by_name("v"), Some(serde_json::json!(100)), "未更新字段保留");
        assert_eq!(by_name("s"), Some(serde_json::json!("world")));
    }

    #[test]
    fn update_nonexistent_key_creates_null_based_row() {
        // 行不存在 → 全 Null 占位行 + 应用更新（field_names/values 等长防越界）
        let b = backend();
        b.create_table(&entity("un")).unwrap();
        b.update("un", 9, HashMap::from([("v".to_string(), serde_json::json!(42))])).unwrap();
        assert_eq!(get_v(&b, "un", 9), Some(42), "占位行更新生效");
        // 其余字段为 Null
        let row = b.get("un", 9).unwrap().unwrap();
        let s = row.values.iter().zip(row.field_names.iter()).find(|(_, n)| n.as_str() == "s").map(|(v, _)| v.to_json_value());
        assert_eq!(s, Some(serde_json::Value::Null));
    }

    #[test]
    fn update_after_delete_tombstone_rejects() {
        // Layer 5：deleted key 的 update 直接 Ok 短路——不复活
        let b = backend();
        b.create_table(&entity("ut")).unwrap();
        seed_row(&b, "ut", 1, 100, "x");
        b.delete("ut", 1).unwrap();
        b.update("ut", 1, HashMap::from([("v".to_string(), serde_json::json!(999))])).unwrap();
        assert!(b.get("ut", 1).unwrap().is_none(), "tombstone 后 update 不复活");
    }

    #[test]
    fn update_binary_noop_skip_identical_values() {
        // Plan3 S3.2：新旧值相同 → 跳过 engine.insert（noop_skip_count 计数）
        let b = backend();
        b.create_table(&entity("ub")).unwrap();
        seed_row(&b, "ub", 1, 100, "same");
        let before = b.noop_skip_count.load(std::sync::atomic::Ordering::Relaxed);
        let values: Vec<CompactValue> = vec![
            CompactValue::I64(1),
            CompactValue::I64(100),
            CompactValue::from_json_value(serde_json::json!("same")),
        ];
        b.update_binary("ub", 1, &values).unwrap();
        let after = b.noop_skip_count.load(std::sync::atomic::Ordering::Relaxed);
        assert_eq!(after, before + 1, "相同值更新计入 noop 跳过");
        assert_eq!(get_v(&b, "ub", 1), Some(100));
    }

    #[test]
    fn update_binary_changed_value_writes() {
        let b = backend();
        b.create_table(&entity("ub0")).unwrap();
        seed_row(&b, "ub0", 1, 100, "old");
        let values: Vec<CompactValue> = vec![
            CompactValue::I64(1),
            CompactValue::I64(200),
            CompactValue::from_json_value(serde_json::json!("new")),
        ];
        b.update_binary("ub0", 1, &values).unwrap();
        assert_eq!(get_v(&b, "ub0", 1), Some(200), "变化值真正写入");
    }

    #[test]
    fn update_atomic_inc_adds_and_set_assigns() {
        // atomic 路径：算子对象走 apply_update_operation_to_value
        let b = backend();
        b.create_table(&entity("ua")).unwrap();
        seed_row(&b, "ua", 1, 100, "x");
        // {"v": {"$inc": 5}} → v = 105
        b.update_atomic("ua", 1, &HashMap::from([("v".to_string(), serde_json::json!({"$inc": 5}))])).unwrap();
        assert_eq!(get_v(&b, "ua", 1), Some(105), "$inc 加 5");
        // {"v": {"$inc": null}} → +1（MongoDB 兼容语义）
        b.update_atomic("ua", 1, &HashMap::from([("v".to_string(), serde_json::json!({"$inc": null}))])).unwrap();
        assert_eq!(get_v(&b, "ua", 1), Some(106), "$inc null = +1");
        // 非算子对象 = 直接 set
        b.update_atomic("ua", 1, &HashMap::from([("v".to_string(), serde_json::json!(7))])).unwrap();
        assert_eq!(get_v(&b, "ua", 1), Some(7), "裸值 set");
    }

    #[test]
    fn update_with_txn_rollback_restores_old_value() {
        let b = backend();
        b.create_table(&entity("ur")).unwrap();
        seed_row(&b, "ur", 1, 100, "x");
        b.begin("txn-u").unwrap();
        b.update_with_txn("ur", 1, HashMap::from([("v".to_string(), serde_json::json!(555))]), Some("txn-u")).unwrap();
        assert_eq!(get_v(&b, "ur", 1), Some(555));
        b.rollback("txn-u").unwrap();
        assert_eq!(get_v(&b, "ur", 1), Some(100), "rollback 还原旧值 100");
    }

    #[test]
    fn update_many_batch_equivalence_and_rollback() {
        let b = backend();
        b.create_table(&entity("umm")).unwrap();
        seed_row(&b, "umm", 1, 10, "a");
        seed_row(&b, "umm", 2, 20, "b");
        seed_row(&b, "umm", 3, 30, "c");
        // 语义实锤：update_many = 普通 set（row.set 直接赋值），算子解析仅在
        // update_atomic 路径——此处用裸值，rollback 全还原
        b.begin("txn-m").unwrap();
        let updates = HashMap::from([("v".to_string(), serde_json::json!(1000))]);
        b.update_many_with_txn("umm", &[1, 2, 3], &updates, Some("txn-m")).unwrap();
        assert_eq!(get_v(&b, "umm", 1), Some(1000));
        assert_eq!(get_v(&b, "umm", 3), Some(1000), "三行同 set 1000");
        b.rollback("txn-m").unwrap();
        assert_eq!(get_v(&b, "umm", 1), Some(10), "批量 rollback 还原");
        assert_eq!(get_v(&b, "umm", 3), Some(30));
        // 空 keys → Ok no-op
        b.update_many_with_txn("umm", &[], &updates, None).unwrap();
    }
}

// R27 补测：txn 深臂——insert rollback 删行 / binary txn rollback / atomic txn rollback
// 填补 insert.rs / update.rs 的 txn 快照路径
#[cfg(test)]
mod txn_deep_tests {
    use crate::bitcask_backend::open::BitcaskBackend;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use pks_common::storage_backend::StorageBackend;
    use pks_common::value::{CompactValue, Row};
    use std::collections::HashMap;
    use std::sync::Arc;

    fn backend() -> BitcaskBackend {
        BitcaskBackend::open_memory().unwrap()
    }

    fn entity(name: &str) -> EntityDef {
        EntityDef {
            table_name: name.into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "v".into(), field_type: FieldType::I64, ..Default::default() },
                FieldDef { name: "s".into(), field_type: FieldType::String, ..Default::default() },
            ],
            ..Default::default()
        }
    }

    fn full_row(key: i64, v: i64, s: &str) -> Row {
        Row {
            key,
            field_names: Arc::new(vec!["id".into(), "v".into(), "s".into()]),
            values: vec![
                CompactValue::I64(key),
                CompactValue::I64(v),
                CompactValue::String(s.into()),
            ]
            .into(),
        }
    }

    fn get_v(b: &BitcaskBackend, table: &str, key: i64) -> Option<i64> {
        b.get(table, key).unwrap().map(|row| {
            row.values
                .iter()
                .zip(row.field_names.iter())
                .find(|(_, n)| n.as_str() == "v")
                .and_then(|(v, _)| v.to_json_value().as_i64())
        })
        .flatten()
    }

    /// A76: insert_row_with_txn_impl 的 rollback 语义——回滚删除插入的行
    #[test]
    fn insert_with_txn_rollback_deletes_row() {
        let b = backend();
        b.create_table(&entity("txn_ins")).unwrap();
        b.begin("txn-ins-1").unwrap();
        b.insert_row_with_txn_impl("txn_ins", &full_row(1, 100, "a"), Some("txn-ins-1")).unwrap();
        // 事务内可见
        assert_eq!(get_v(&b, "txn_ins", 1), Some(100));
        // 回滚 → 行被删除（A76 快照删除契约）
        b.rollback("txn-ins-1").unwrap();
        assert!(
            b.get("txn_ins", 1).unwrap().is_none() || get_v(&b, "txn_ins", 1).is_none(),
            "rollback 后插入行应不可见"
        );
    }

    /// insert_row_with_txn_impl commit 语义——提交后行持久
    #[test]
    fn insert_with_txn_commit_persists() {
        let b = backend();
        b.create_table(&entity("txn_com")).unwrap();
        b.begin("txn-com-1").unwrap();
        b.insert_row_with_txn_impl("txn_com", &full_row(1, 100, "a"), Some("txn-com-1")).unwrap();
        b.commit("txn-com-1").unwrap();
        assert_eq!(get_v(&b, "txn_com", 1), Some(100), "commit 后行存在");
    }

    /// update_binary_with_txn rollback——二进制路径的 txn 回滚
    #[test]
    fn update_binary_with_txn_rollback_restores() {
        let b = backend();
        b.create_table(&entity("txn_ub")).unwrap();
        b.insert_row_impl("txn_ub", &full_row(1, 100, "x")).unwrap();

        b.begin("txn-ub-1").unwrap();
        let updates = vec![
            CompactValue::I64(1),
            CompactValue::I64(555),
            CompactValue::String("changed".into()),
        ];
        b.update_binary_with_txn_impl("txn_ub", 1, &updates, Some("txn-ub-1")).unwrap();
        assert_eq!(get_v(&b, "txn_ub", 1), Some(555), "txn 内新值可见");
        b.rollback("txn-ub-1").unwrap();
        assert_eq!(get_v(&b, "txn_ub", 1), Some(100), "rollback 还原旧值");
    }

    /// update_atomic_with_txn rollback——原子算子路径的 txn 回滚
    #[test]
    fn update_atomic_with_txn_rollback_restores() {
        let b = backend();
        b.create_table(&entity("txn_ua")).unwrap();
        b.insert_row_impl("txn_ua", &full_row(1, 100, "x")).unwrap();

        b.begin("txn-ua-1").unwrap();
        b.update_atomic_with_txn(
            "txn_ua",
            1,
            &HashMap::from([("v".to_string(), serde_json::json!({"$inc": 50}))]),
            Some("txn-ua-1"),
        )
        .unwrap();
        assert_eq!(get_v(&b, "txn_ua", 1), Some(150), "txn 内 $inc 生效");
        b.rollback("txn-ua-1").unwrap();
        assert_eq!(get_v(&b, "txn_ua", 1), Some(100), "rollback 还原 $inc 前值");
    }
}

