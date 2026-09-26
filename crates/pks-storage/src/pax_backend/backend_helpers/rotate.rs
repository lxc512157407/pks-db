use super::*;
impl PaxBackend {
    /// 将 bitcask 热区数据旋转成 pax 列存。
    ///
    /// 零拷贝路径：直接调 engine.scan_direct_foreach，callback 里就地解码 V2 payload
    /// 到 per-column accumulator，省掉 10 万次 to_vec 堆分配。
    /// scan + build 合并成单遍，然后串行 register。
    ///
    /// 返回旋转的行数。
    pub fn rotate_hot_to_cold(&self, table: &str) -> PksResult<usize> {
        self.rotate_hot_to_cold_inner(table, false)
    }
    /// 强制旋转：跳过 is_table_hot 守卫。
    ///
    /// save/save_incremental 是强制落盘语义，必须把所有 bitcask 热区数据旋转到列存再写 .pax，
    /// 不能因为表"刚写入所以热"就跳过。否则重启后 count/zone_map 等列存只读路径读不到数据。
    pub fn rotate_hot_to_cold_force(&self, table: &str) -> PksResult<usize> {
        self.rotate_hot_to_cold_inner(table, true)
    }
    /// 将 bitcask 热区数据旋转成 pax 列存（内部实现）。
    ///
    /// `force=true` 时跳过 is_table_hot 守卫（save 强制落盘用）。
    pub(crate) fn rotate_hot_to_cold_inner(&self, table: &str, force: bool) -> PksResult<usize> {
        use pks_common::binary_codec::FORMAT_V2;

        // 后台 TTL 扫描只在表"冷"了才旋转（热表留 bitcask 性能更高）。
        // save() 强制旋转时跳过此守卫——save 语义要求所有数据落盘。
        if !force && self.is_table_hot(table) {
            return Ok(0);
        }

        // B48（BATCH-47 🔴-3）纪元护栏·首：记录旋转起点的表纪元。
        // scan→register 窗口内若发生 DROP+重建（纪元已变），尾校验拦截，
        // 防止【旧表】行注册进【新表】成幽灵行（COUNT 可见/判重撞键/
        // 万行双向撕裂——BATCH-47 差集铁证：多留 1479 + 多删 1445）。
        let epoch_start = self.table_epochs.get(table).map(|e| *e).unwrap_or(0);
        // B48 尾校验闭包：注册前纪元已变 = 表经历 DROP/重建 → 本轮旋转产物
        // 属旧世界，全部作废（数据仍在 bitcask 墓碑清理链上，丢弃安全）
        let epoch_intact = |start: u64| -> bool {
            self.table_epochs.get(table).map(|e| *e).unwrap_or(0) == start
        };

        // 1. 扫描原始二进制（带格式标识，含 fallback 路径兼容 in-memory）
        let raw_rows = self.scan_raw_fmt_bitcask(table)?;
        if raw_rows.is_empty() {
            return Ok(0);
        }
        let count = raw_rows.len();
        if std::env::var("B48_PROBE").is_ok() {
            let mut mn = i64::MAX;
            let mut mx = i64::MIN;
            for (k, _, _) in &raw_rows {
                if *k < mn { mn = *k; }
                if *k > mx { mx = *k; }
            }
            eprintln!("B48-PROBE rotate-scan table={table} rows={count} key_range=[{mn},{mx}] hashview={}", pks_common::storage_backend::StorageBackend::count(&self.bitcask, table).unwrap_or(0));
        }

        // 1.5 投机列拼装消费：尝试用预拼好的 blocks 跳过 V2/V3 处理
        //    集合校验：keys(投机器) == keys(热区) → 命中白捡；不等 → 丢弃回退
        let raw_keys: std::collections::HashSet<i64> = raw_rows.iter().map(|(k, _, _)| *k).collect();
        if let Some((mut spec_blocks, staging)) = self.speculative_columns.take(table) {
            let spec_keys: std::collections::HashSet<i64> = spec_blocks
                .iter()
                .flat_map(|b| b.keys.iter().copied())
                .chain(staging.iter().map(|(k, _)| *k))
                .collect();
            if spec_keys == raw_keys && !spec_keys.is_empty() {
                // B48 尾校验（投机命中路径）：scan→此处窗口内表被 DROP/重建则作废。
                // take 已移走投机数据所有权，作废 = 直接丢弃（不注册不回插）
                if !epoch_intact(epoch_start) {
                    tracing::warn!(table, "rotate aborted (epoch changed): speculative path");
                    return Ok(0);
                }
                use rayon::prelude::*;
                let Some(table_arc) = self.tables.get(table) else {
                    return Err(PksError::TableNotFound(table.to_string()));
                };
                let mut t = table_arc.lock();
                // staging 剩余行（未攒满 chunk）也要拼成 block——遗漏即数据丢失
                if !staging.is_empty() {
                    let tail_block = super::PaxTable::build_block_generic(
                        &staging,
                        &t.field_names,
                        &t.field_types,
                    );
                    spec_blocks.push(tail_block);
                }
                // 审计 AUDIT-2026-09-20-BATCH8-8.3：rotate 重复注册防护（投机命中路径）
                // 异步 cleanup 滞后时，本次 scan 会重扫到上轮已旋转的旧行——
                // key 已在 key_index = 重复搬运，软删本块对应行（与 delete_row 同语义）。
                Self::drop_duplicate_rows_in_blocks(&mut t, &mut spec_blocks);
                // 命中：直接注册投机器的 blocks，跳过 V2/V3 扫描+解码+rebuild
                t.dirty.mark_all_dirty();
                let base_idx = t.blocks.len();
                t.key_index.reserve(spec_keys.len());
                let key_index = &t.key_index;
                spec_blocks.par_iter().enumerate().for_each(|(i, block)| {
                    key_index.insert_block_keys(&block.keys, base_idx + i);
                });
                t.register_blocks_batch(spec_blocks);
                drop(t);
                // 热区清理（命中路径同样要清理 bitcask 热区行）
                self.spawn_hot_region_cleanup(table, &raw_rows);
                return Ok(count);
            }
            // 集合不等：投机器数据失效，丢弃走原路径（死时间产物，不亏）
        }

        // 2. 分离 V2/V3 行和 fallback 行
        let (v2_rows, v3_rows, fallback_keys) = Self::split_raw_rows_by_fmt(&raw_rows, FORMAT_V2);
        // B48 尾校验（主注册路径）：scan→此处窗口内表被 DROP/重建则作废
        if !epoch_intact(epoch_start) {
            tracing::warn!(table, "rotate aborted (epoch changed): main register path");
            return Ok(0);
        }

        // 自适应 block 大小：数据量越大 block 越大，减少 register 次数
        let total_binary_rows = v2_rows.len() + v3_rows.len();
        let adaptive_bs = super::pax_table_write::adaptive_block_size(total_binary_rows);

        // V2/V3 行：并行构建 block + 串行 register
        self.register_binary_blocks(table, &v2_rows, &v3_rows, adaptive_bs);

        // 非 V2/V3 行走旧路径（少量自描述格式数据）
        self.register_fallback_rows(table, &fallback_keys)?;

        // 3. 异步清理 bitcask 热区（P5: rayon 线程池替代每次 thread::spawn）
        //    A4 修复 🔴 删除竞态：跳过有活跃 reader 的 key（ref_count > 0）
        self.spawn_hot_region_cleanup(table, &raw_rows);

        Ok(count)
    }
    /// 异步清理 bitcask 热区已旋转的 key（P5: rayon 线程池替代每次 thread::spawn）。
    ///
    /// A4 修复 🔴 删除竞态：跳过有活跃 reader 的 key（ref_count > 0）。
    pub(crate) fn spawn_hot_region_cleanup(&self, table: &str, raw_rows: &[(i64, u8, Vec<u8>)]) {
        let table_name = table.to_string();

        // ref_count == 0 才安全删除；>0 跳过（有 reader 在用）
        let delete_keys: Vec<i64> = raw_rows
            .iter()
            .map(|(k, _, _)| *k)
            .filter(|&k| self.key_safe_to_delete(&table_name, k))
            .collect();
        let key_count = delete_keys.len();
        if key_count == 0 {
            tracing::debug!("table {table_name}: all keys have active readers, skipping this rotate");
            return;
        }
        tracing::debug!("async delete: table {table_name} has {key_count} keys to clean");

        // 清理已旋转 key 的热区元数据
        // TOCTOU 安全：try_remove_if_no_readers 在同一个 write lock 内检查 ref_count + 删除，
        // 消除 has_readers 检查到 remove 之间的竞态窗口。
        // 如果 reader 在此期间 acquire 了（ref>0），跳过删除，下次 rotate 再处理。
        let mut actually_deleted = Vec::new();
        for &k in &delete_keys {
            if self.hot_region.try_remove_if_no_readers(&table_name, k) {
                actually_deleted.push(k);
            }
        }
        // 只删除通过 CAS 检查的 key
        let delete_keys = actually_deleted;
        // 审计 AUDIT-2026-08-10-BATCH5-1.2：异步删除热区数据失败产生孤儿
        // 状态：⚠️ 已确认（低概率）
        // 原因：rayon::spawn 内执行 engine.remove，catch_unwind 只捕获 panic，
        //       普通 IO 错误被忽略。但 try_remove_if_no_readers 已从 hot_region
        //       移除元数据，若 remove 失败则 bitcask 残留孤儿数据。
        // 修复方向：当前 bitcask remove IO 错误概率极低；如需强一致，可改为同步删除
        //       或增加后台重试队列。
        let engine = self.bitcask.engine.clone();
        let keys_n = delete_keys.len();
        if std::env::var("B48_PROBE").is_ok() {
            eprintln!("B48-PROBE sync-clean table={table_name} keys={keys_n}");
        }
        // B48 同步化收尾：remove 是 journal tombstone 追加（微秒级），同步执行
        // 消除"rotate 完成 ≠ 热区清空"的不确定窗口——DROP 撞进窗口时残留行
        // 会被下一轮 rotate 注册进重建的新表（幽灵行，BATCH-48 §8.2）。
        // remove 幂等（index.get 前置），失败仅 warn 留痕（原异步版吞错面等价，
        // 但窗口从"不确定"变"零"）。reader 活跃跳过的 key 保持原语义（下轮再清）。
        let mut failed = 0u32;
        for key in delete_keys {
            if let Err(e) = engine.remove(&table_name, &key.to_le_bytes()) {
                failed += 1;
                tracing::warn!(table = %table_name, key, error = %e, "rotate cleanup remove failed");
            }
        }
        if failed > 0 {
            tracing::warn!(table = %table_name, failed, "rotate cleanup 部分失败（journal append 错误？）——残留 key 将被下轮 rotate 或 DROP 清理");
        }
    }
    /// key 是否可安全删除：无活跃 reader（ref_count == 0）才安全，否则跳过并记日志。
    pub(crate) fn key_safe_to_delete(&self, table_name: &str, k: i64) -> bool {
        let safe = !self.hot_region.has_readers(table_name, k);
        if !safe {
            tracing::debug!(
                table = %table_name, key = k,
                "rotate skipped keys with active readers (ref+TTL protection)"
            );
        }
        safe
    }
    /// 旋转所有表的热区数据到列存（后台 TTL 扫描用，受 is_table_hot 守卫）
    pub fn rotate_all_hot_to_cold(&self) -> PksResult<usize> {
        let names: Vec<String> = self.tables.iter().map(|e| e.key().clone()).collect();

        let mut total = 0;
        for name in &names {
            total += self.rotate_hot_to_cold(name)?;
        }
        Ok(total)
    }
    /// 强制旋转所有表（save/save_incremental 用，跳过 is_table_hot 守卫）
    pub fn rotate_all_hot_to_cold_force(&self) -> PksResult<usize> {
        let names: Vec<String> = self.tables.iter().map(|e| e.key().clone()).collect();

        let mut total = 0;
        for name in &names {
            total += self.rotate_hot_to_cold_force(name)?;
        }
        Ok(total)
    }
/// 将扫描到的原始二进制行按格式标识分离为 (V2, V3, fallback) 三组。
    ///
    /// V2/V3 行携带 payload 切片引用，fallback 行仅记录 key（走自描述旧路径）。
    /// 复杂度来自 V2/V3/fallback 三路分支，拆分会打散并行构建逻辑。
#[allow(clippy::cognitive_complexity, clippy::type_complexity)]
pub(crate) fn split_raw_rows_by_fmt(
        raw_rows: &[(i64, u8, Vec<u8>)],
        format_v2: u8,
    ) -> (Vec<(i64, &[u8])>, Vec<(i64, &[u8])>, Vec<i64>) {
        let count = raw_rows.len();
        let mut v2_rows: Vec<(i64, &[u8])> = Vec::with_capacity(count);
        let mut v3_rows: Vec<(i64, &[u8])> = Vec::new();
        let mut fallback_keys: Vec<i64> = Vec::new();

        for (key, fmt, payload) in raw_rows {
            if *fmt == format_v2 {
                v2_rows.push((*key, payload.as_slice()));
            } else if *fmt == pks_common::binary_codec::FORMAT_V3 {
                v3_rows.push((*key, payload.as_slice()));
            } else {
                fallback_keys.push(*key);
            }
        }
        (v2_rows, v3_rows, fallback_keys)
    }
}
