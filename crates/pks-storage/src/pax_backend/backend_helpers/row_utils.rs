use super::*;

/// 将 Row 转换为回滚快照二进制
pub(crate) fn row_snapshot_bytes(row: &Row, table: &str) -> Vec<u8> {
    pks_bitcask::bitcask_backend::serialize::serialize_row(row, table)
}

// ========================================================================
// 数据转换辅助
// ========================================================================

/// CompactValue 数组转 HashMap（字段名由 entity 定义）
///
/// P4.R1：接收实例级 entity_graph 参数，避免依赖全局 static ENTITY_GRAPH。
/// 保留原 unwrap_or_default 行为：schema 未注册时返回空 map（CompactValue
/// 不携带字段名，无法 fallback 到值自带字段名）。
pub(crate) fn compact_values_to_map(
    table: &str,
    values: &[CompactValue],
    entity_graph: &dashmap::DashMap<String, pks_common::entity::EntityDef>,
) -> HashMap<String, Value> {
    let field_names = pks_common::entity::registry::get_entity(entity_graph, table)
        .map(|e| e.fields.iter().map(|f| f.name.clone()).collect::<Vec<_>>())
        .unwrap_or_default();
    let mut map = HashMap::new();
    for (i, val) in values.iter().enumerate() {
        if i < field_names.len() {
            map.insert(field_names[i].clone(), val.to_json_value());
        }
    }
    map
}

/// 对已旋转 ColumnBlock 执行原子列更新
///
/// 算子校验失败（非数值字段上的数值算子/除零/结果为负）返回 ValidationError，
/// 调用方（update_atomic_with_txn）中止本次更新——恢复 Plan34 拆分前
/// 旧巨石 utils/update.rs 的拒绝语义（2026-08-25）。
pub(crate) fn apply_atomic_column_update(
    table: &mut PaxTable,
    key: i64,
    atomic_data: &HashMap<String, Value>,
) -> PksResult<()> {
    // key 所在块被降级 Warm 时先 force 回提（同 update_row：否则空壳块上
    // deleted[offset] 越界 panic / 原子更新静默丢失）。
    if let Some((block_idx, _)) = table.key_index.get(key)
        && table.blocks.get(block_idx).is_some_and(|b| b.evicted)
    {
        table.ensure_block_hot_force(block_idx);
    }
    if let Some((block_idx, offset)) = table.key_index.get(key)
        && let Some(block) = table.blocks.get_mut(block_idx)
        && offset < block.row_count
        && !block.deleted[offset]
    {
        for (field_name, op_value) in atomic_data {
            if let Some(&col_idx) = table.field_index.get(field_name)
                && col_idx < block.columns.len()
                && offset < block.columns[col_idx].row_count
            {
                let current = block.columns[col_idx]
                    .get(offset)
                    .unwrap_or(ColumnValue::Null);
                let new_cv = utils::apply_atomic_op(&current, op_value)?;
                block.columns[col_idx].set(offset, new_cv);
                block.columns[col_idx].compute_zone_map();
            }
        }
    }
    Ok(())
}
