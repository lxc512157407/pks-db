//! 原子计数更新（$inc/$set 等，自 update/mod.rs impl 块 1:1 下沉）。

use pks_common::error::PksResult;
use pks_common::protocol_types::parse_update_operation;
use pks_common::value::CompactValue;
use pks_common::value::Row;
use pks_common::backend_utils::apply_update_operation_to_value;
use serde_json::Value;
use smallvec::SmallVec;
use std::collections::HashMap;
use std::sync::Arc;

use crate::bitcask_backend::open::BitcaskBackend;
use crate::bitcask_backend::serialize::deserialize_row_with_graph;

impl BitcaskBackend {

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
            // wire_compare v11 fail-closed：deserialize 失败曾 fallback 空 values
            // 行照常写回（全列 Null 覆盖原行 = 静默数据破坏；线上实锤 count(aid)
            // 9999/10000、点查 0 行）。现在显式报错——半安全失败优于静默脏数据。
            let old_row =
                deserialize_row_with_graph(&plain, table, &self.entity_graph_arc()).ok_or_else(
                    || {
                        pks_common::error::PksError::Internal(format!(
                            "update_atomic: existing row at key {key} failed to deserialize (refusing to overwrite)"
                        ))
                    },
                )?;
            old_row
        } else {
            // 行不存在时按 schema 构造空行：field_names 与 values 必须等长，
            // 否则后续 Row::set/Row::get_mut 按索引访问 values 会越界 panic。
            let names = self.cached_field_names(table);
            let values = names.iter().map(|_| CompactValue::Null).collect();
            Row {
                key,
                field_names: names,
                values,
                system_values: std::collections::HashMap::new(),
             }
        };

        // AI 原生系统列（`$vector*`）：并入 `system_values` 并跳过位置循环（理由同
        // `update_with_txn_impl`——`Row::set` 对非 schema 字段会追加进位置数组）。
        // `_pks_*` 剥除同 v11.8 收紧：只剥 schema 外泄漏列（is_meta_leak_column），
        // schema 内 `_pks_uid`（uid 回填 patch）放行。
        let schema_names = self.cached_field_names(table);
        crate::bitcask_backend::utils::merge_system_columns(&mut row, atomic_data);
        for (k, v) in atomic_data {
            if pks_common::value::is_vector_system_column(k)
                || crate::bitcask_backend::utils::is_meta_leak_column(k, &schema_names)
            {
                continue;
            }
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
