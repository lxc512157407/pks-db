use super::*;

// ========================================================================
// 18-🔴-2: 增量检查点回放（自由函数，供 open_path 在基线加载后调用）
// ========================================================================

/// 把 `<pax_path>.pax_delta` 中的脏块覆盖回内存表，重建 key_index / aeris / total_rows。
///
/// 设计要点：
/// - 与 `save_incremental` 的 `write_delta` 回调（`utils::write_pax_block`）对称，
///   这里用 `utils::read_pax_block_from_slice` 反序列化每个脏块，按 `block_idx`
///   覆盖到 `table.blocks[block_idx]`。脏块在写入时总是整块完整序列化，故直接替换。
/// - 回放完成后 `key_index`/`aeris`/`total_rows` 可能与覆盖后的块不一致
///   （基线加载已建过索引，但被覆盖块改了键），故整体重建。
/// - delta 文件缺失或损坏时**静默降级**：保留基线 + 继续走 WAL replay。
///   不把 delta 损坏升级为 open 失败，因为基线 + WAL 已是可恢复的一致状态
///   （delta 只是省 checkpoint 之间全量刷盘的优化）。
/// - 成功回放后删除 `.pax_delta`：避免下次 open 重复回放过期脏块。
pub(crate) fn apply_incremental_delta(
    table: &mut PaxTable,
    incremental: &IncrementalCheckpoint,
    pax_path: &std::path::Path,
    entity: &pks_common::entity::EntityDef,
) {
    let num_columns = entity.fields.len();
    let replay_result = incremental.read_delta(pax_path, |block_idx, payload| {
        // payload 是已 decode 的单块字节流（read_delta_blocks 内部已调 decode_delta_payload）。
        // batch-1：delta 块切 v5 块帧（[crc][block_len][...]），读取走 read_pax_block_v5_from_slice
        //（v1.13 历史注释：🔴 18-🔴-2 曾误用无 CRC 的 read_pax_block_parallel 导致回放全断——
        //  v5 读函数自带 CRC/长度校验，语义覆盖）。
        match crate::pax_backend::utils::pax_io_v5::read_pax_block_v5_from_slice(payload, num_columns, None) {
            Ok((block, consumed)) => {
                if block_idx < table.blocks.len() {
                    table.blocks[block_idx] = block;
                } else if block_idx == table.blocks.len() {
                    // append 场景：增量期间新加了块
                    table.blocks.push(block);
                } else {
                    // block_idx 跳过中间索引 → 稀疏块表，回放无法保证一致性，
                    // 让调用方按 Err 路径降级。
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!(
                            "delta block_idx {block_idx} > blocks.len() {} (sparse delta unsupported)",
                            table.blocks.len()
                        ),
                    ));
                }
                Ok(consumed)
            }
            Err(e) => Err(e),
        }
    });

    match replay_result {
        Ok(dirty_indices) if !dirty_indices.is_empty() => {
            // 脏块已覆盖成功；整体重建索引（被覆盖块可能换了键集）。
            rebuild_table_indices(table);
            // 回放成功后删除 delta 文件，避免下次 open 重复回放。
            let _ = incremental.remove_delta(pax_path);
            tracing::debug!(
                "delta replayed {} dirty blocks for {}",
                dirty_indices.len(),
                pax_path.display()
            );
        }
        Ok(_) => {
            // 空 delta（无脏块）或 delta 文件本就不存在：无需重建。
        }
        Err(e) => {
            // delta 损坏：保留已加载的基线，不升级为 open 失败。
            // WAL replay 会补上 checkpoint 之后的写入，因此一致性不依赖 delta。
            tracing::warn!(
                "delta replay failed for {}, keeping baseline: {}",
                pax_path.display(),
                e
            );
        }
    }
}

/// 整体重建 PaxTable 的 key_index / aeris / total_rows。
///
/// `key_index` 用 `std::mem::take` 清空（ShardedKeyIndex 实现 Default）后重插；
/// `aeris` 直接换新实例（AerisFilter::new）后逐块 add_block；
/// `total_rows` 累加各块 row_count。
pub(crate) fn rebuild_table_indices(table: &mut PaxTable) {
    // key_index：ShardedKeyIndex 的 insert 是 &self（内部分片锁），无 clear()。
    // 用 Default 直接换一个全新空实例，再逐块重插。
    table.key_index = Default::default();
    for (block_idx, block) in table.blocks.iter().enumerate() {
        for (offset, &key) in block.keys.iter().enumerate() {
            table.key_index.insert(key, (block_idx, offset));
        }
    }

    // aeris：换新实例逐块添加区间。
    table.aeris = crate::aeris_filter::AerisFilter::new();
    for block in &table.blocks {
        if let (Some(&min_key), Some(&max_key)) = (block.keys.iter().min(), block.keys.iter().max())
        {
            table.aeris.add_block(min_key, max_key);
        }
    }

    // total_rows：累加各块行数。
    table.total_rows = table.blocks.iter().map(|b| b.row_count).sum();
}

impl Default for PaxBackend {
    fn default() -> Self {
        Self::new()
    }
}

