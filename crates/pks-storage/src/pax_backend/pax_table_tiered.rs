/// PaxTable TieredStore 集成方法
///
/// 三层内存管理：Hot/Warm/Cold 的晋升、降级和预算控制
impl super::PaxTable {
    /// 估算单个块的内存大小
    /// M2: 优先使用 register 时缓存的 estimated_size，避免每次全列扫描
    pub fn estimate_block_size(&self, block_idx: usize) -> usize {
        if let Some(block) = self.blocks.get(block_idx) {
            if block.estimated_size > 0 {
                return block.estimated_size;
            }
            // fallback：首次未缓存时（如反序列化加载的 block）
            let col_size: usize = block
                .columns
                .iter()
                .map(|c| c.data.len() * 12 + c.null_bitmap.len() + 64)
                .sum();
            col_size + block.keys.len() * 8 + block.deleted.len()
        } else {
            0
        }
    }

    /// 审计 AUDIT-2026-08-10-BATCH5-1.1：ensure_block_hot 冷层恢复静默降级
    /// 状态：✅ 已修复（2026-08-21）
    /// 原因：非 force 版原本只做 Warm 晋升，Cold 块 promote 返回 None 后直接结束，
    ///       块永久滞留 evicted 空壳——flush 落盘路径（pax_io.rs）用本方法恢复
    ///       evicted 块，空壳被写成空块 = 检查点静默丢数据。
    /// 修复：size 门槛只保留在 Warm 晋升快路径；Cold 块统一走 recover_from_cold
    ///       （与 force 版共用），读回 + 晋升 + 清 handle。
    /// 确保块在 Hot 层
    pub fn ensure_block_hot(&mut self, block_idx: usize) {
        if self.blocks.get(block_idx).is_some_and(|b| !b.evicted) {
            self.tiered.touch_hot(block_idx);
            return;
        }

        // Fast path: warm -> hot promotion（size-aware 门槛仍生效）
        if let Some(promoted) = self.tiered.promote_block(block_idx) {
            self.finish_promotion(block_idx, Some(promoted));
            return;
        }
        self.recover_from_cold(block_idx);
    }

    /// force 版：绕过 size-aware 晋升门槛（扫描前完整性回提专用）。
    ///
    /// 读路径必须用本方法——被门槛拒绝的块永久滞留 evicted 空壳态，
    /// scan 丢行/panic。cold recovery 路径同样用 force 重试。
    pub fn ensure_block_hot_force(&mut self, block_idx: usize) {
        if self.blocks.get(block_idx).is_some_and(|b| !b.evicted) {
            self.tiered.touch_hot(block_idx);
            return;
        }

        if let Some(promoted) = self.tiered.promote_block_force(block_idx) {
            self.finish_promotion(block_idx, Some(promoted));
            return;
        }
        self.recover_from_cold(block_idx);
    }

    /// Cold 层恢复（两版 ensure_block_hot 的公共尾部）。
    ///
    /// Cold 块不在 warm_blocks，任何 promote 都返回 None——不恢复就永久滞留
    /// evicted 空壳。读回后用 force 晋升（读路径正确性优先）。
    fn recover_from_cold(&mut self, block_idx: usize) {
        if !self.tiered.is_cold(block_idx) {
            return;
        }
        let Some(ref persistence) = self.persistence else {
            return;
        };

        // 优先用 evict 时记录的真实 handle（ObjectStore/LocalFile/SharedWal 通用）；
        // 兼容回退：SharedWal 后端（handle = LSN bytes，经 lsn_for 取）。
        let handle: Option<Vec<u8>> = self
            .tiered
            .get_cold_handle(block_idx)
            .filter(|(h, _)| !h.is_empty())
            .map(|(h, _)| h.clone())
            .or_else(|| {
                persistence
                    .lsn_for(&self.table_name, block_idx)
                    .map(|lsn| lsn.to_le_bytes().to_vec())
            });
        if let Some(handle) = handle
            && let Some(warm) = persistence
                .read_block(&self.table_name, block_idx, &handle)
                .unwrap_or(None)
        {
            // Cold block 被访问，更新 last_access 避免 GC 误删
            let now_secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            self.tiered.touch_cold(block_idx, now_secs);

            // Add back to warm store, then retry promotion（force：读路径正确性优先）
            self.tiered.add_warm(block_idx, warm);
            let retry = self.tiered.promote_block_force(block_idx);
            if let Some((columns, keys, deleted, row_count)) = retry {
                if let Some(block) = self.blocks.get_mut(block_idx) {
                    block.columns = columns;
                    block.keys = keys;
                    block.deleted = deleted;
                    block.row_count = row_count;
                    block.evicted = false;
                }
                // Clean up cold persistence index
                let _ = persistence.delete_block(&self.table_name, block_idx, &handle);
            }
        }
    }

    /// 晋升结果写回块（两版 ensure_block_hot 的公共尾部）
    /// 复杂度来自多层级晋升结果的匹配分发，属热路径不宜拆分。
#[allow(clippy::cognitive_complexity, clippy::type_complexity)]
fn finish_promotion(
        &mut self,
        block_idx: usize,
        promoted: Option<(
            Vec<crate::columnar_store::ColumnBlock>,
            Vec<i64>,
            Vec<bool>,
            usize,
        )>,
    ) {
        if let Some((columns, keys, deleted, row_count)) = promoted
            && let Some(block) = self.blocks.get_mut(block_idx)
        {
            block.columns = columns;
            block.keys = keys;
            block.deleted = deleted;
            block.row_count = row_count;
            block.evicted = false;
        }
    }

    /// 自动整理
    ///
    /// Hot→Warm 降级与 Warm→Cold 淘汰一样，仅在有冷存 persistence 后端时执行
    /// （与下方 evict_over_budget 的 `persistence.is_some()` 门对齐）：
    /// 无 persistence 的内存引擎数据全在 RAM，降级只省压缩率，却让块变成
    /// evicted 空壳（row_count 保留、keys/deleted/columns 被 take）——读路径
    /// 若回提失败即 panic/静默丢行（2026-08-20 诊断测试：600K 行少 71K +
    /// pax_blocks.rs scan_rows 越界 panic）。内存引擎宁可不降级。
    pub fn maybe_rebalance(&mut self) {
        if self.persistence.is_none() {
            return;
        }
        let to_demote = self.tiered.needs_demotion();
        for block_idx in to_demote {
            // M1: mem::take 替代 clone——demote 后原 block 数据不再需要
            // 避免 keys.clone() + deleted.clone() + columns.clone() 三次深拷贝
            let Some(block) = self.blocks.get_mut(block_idx) else {
                continue;
            };
            if block.evicted {
                continue;
            }

            let keys = std::mem::take(&mut block.keys);
            let deleted = std::mem::take(&mut block.deleted);
            let row_count = block.row_count;
            let columns = std::mem::take(&mut block.columns);

            self.tiered
                .demote_block(block_idx, keys, deleted, row_count, &columns);

            // columns 已 take，只需标记 evicted（demote_block 内部已 clone 了 columns 的引用）
            block.evicted = true;
            // 把 columns 放回（demote_block 需要 &columns，但 block 仍需持有空壳）
            block.columns = columns;
            block.columns.clear();
        }

        // 🔴-1 修复（审计报告 24）：Warm→Cold 淘汰必须在持久化成功后才生效。
        // 原实现 evict_over_budget 先把块移出 warm 并标 cold，随后：
        //   - persistence == None → 整个 Vec 被 drop，数据静默永久丢失；
        //   - write_block 返回 Err → warm 被消费、仅 warn 日志，数据丢失，且
        //     cold_blocks 仍记录为 cold → 后续 cold→hot 读取吞错返回空/陈旧数据。
        // 修复：(a) 没有 cold 持久化后端时不淘汰（宁可 warm 超预算，不可丢数据）；
        //       (b) write_block 失败时用 add_warm 回滚淘汰（add_warm 会移除 cold 标记）。
        if self.persistence.is_some() {
            let evicted = self.tiered.evict_over_budget();
            let mut rollback = Vec::new();
            if let Some(ref persistence) = self.persistence {
                for warm in evicted {
                    match persistence.write_block(&self.table_name, warm.block_idx, &warm) {
                        Ok(handle) => {
                            // 把真实 handle 记入 cold_blocks，供 ensure_block_hot
                            // cold recovery 用 read_block 恢复（ObjectStore/LocalFile
                            // 后端不认 lsn_for，只认 handle）。
                            self.tiered.record_cold_handle(
                                warm.block_idx,
                                handle,
                                std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH)
                                    .map(|d| d.as_secs())
                                    .unwrap_or(0),
                            );
                        }
                        Err(e) => {
                            tracing::warn!(
                                block = warm.block_idx,
                                error = %e,
                                "persist cold block failed; rolling back eviction, block kept in warm tier"
                            );
                            rollback.push(warm);
                        }
                    }
                }
            }
            // 回滚：write_block 失败的块重新放回 warm 层并移除 cold 标记。
            // （延迟到 persistence 借用释放后再可变借用 self.tiered。）
            for warm in rollback {
                self.tiered.add_warm(warm.block_idx, warm);
            }
        }
    }

    /// 获取分层存储统计
    pub fn tiered_stats(&self) -> crate::tiered_store::TieredStats {
        self.tiered.stats()
    }
}
