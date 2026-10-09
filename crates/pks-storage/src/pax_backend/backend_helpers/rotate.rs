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
        let epoch_intact =
            |start: u64| -> bool { self.table_epochs.get(table).map(|e| *e).unwrap_or(0) == start };

        // 1. 扫描原始二进制（带格式标识 + 每条记录扫描时刻的 record_ptr，
        //    P1-S1：ptr 即版本号，清理阶段凭它识别"scan 后被并发重写"的 key）
        let scanned = self.scan_raw_fmt_bitcask_with_ptr(table)?;
        if scanned.is_empty() {
            return Ok(0);
        }
        let count = scanned.len();
        let scan_ptrs: std::collections::HashMap<i64, u64> =
            scanned.iter().map(|(k, _, _, p)| (*k, *p)).collect();
        let mut raw_rows: Vec<(i64, u8, Vec<u8>)> =
            scanned.into_iter().map(|(k, f, v, _)| (k, f, v)).collect();
        // ── 冷区下刷「主键升序」开关（默认关，见 PaxBackend::sort_cold_flush_by_pk）──
        // 度量依据：`docs/design/orderliness-audit-20261007.md`。巡检证明冷区有序性
        // 只是「写入到达序」的副产品，不是架构保证（随机到达组剪枝归零 0.0%）。
        // 本处早于 V2/V3 分离 ⇒ V2/V3/fallback 三路都拿到升序输入，
        // 由 adaptive_bs 顺序切块 ⇒ 块内非降 + 块区间不重叠。
        // 排序只搬 (i64,u8,Vec<u8>) 元组本身，Vec 的移动不触碰 payload 堆内存。
        if self.sort_cold_flush_by_pk() {
            raw_rows.sort_unstable_by_key(|(k, _, _)| *k);
        }
        if std::env::var("B48_PROBE").is_ok() {
            let mut mn = i64::MAX;
            let mut mx = i64::MIN;
            for (k, _, _) in &raw_rows {
                if *k < mn {
                    mn = *k;
                }
                if *k > mx {
                    mx = *k;
                }
            }
            eprintln!(
                "B48-PROBE rotate-scan table={table} rows={count} key_range=[{mn},{mx}] hashview={}",
                pks_common::storage_backend::StorageBackend::count(&self.bitcask, table)
                    .unwrap_or(0)
            );
        }

        // 1.5 投机列拼装消费：尝试用预拼好的 blocks 跳过 V2/V3 处理
        //    集合校验：keys(投机器) == keys(热区) → 命中白捡；不等 → 丢弃回退
        //
        //    ★ 冷区排序开关打开时**不参与消费**：投机块由 DashMap 迭代序攒批拼成
        //    （`speculative_columns.rs` 的 `staging.iter()`），块间/块内均无法保证
        //    全局升序；若照单收下会把刚排好的布局重新打乱（比不排更糟——付出了
        //    排序成本却没拿到有序性）。故与"集合不等"同处理：take 后丢弃走主路径。
        let raw_keys: std::collections::HashSet<i64> =
            raw_rows.iter().map(|(k, _, _)| *k).collect();
        let harvested = if self.sort_cold_flush_by_pk() {
            drop(self.speculative_columns.take(table));
            None
        } else {
            self.speculative_columns.take(table)
        };
        if let Some((mut spec_blocks, staging)) = harvested {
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
                self.spawn_hot_region_cleanup(table, &raw_rows, &scan_ptrs);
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
        self.spawn_hot_region_cleanup(table, &raw_rows, &scan_ptrs);

        Ok(count)
    }
    /// 异步清理 bitcask 热区已旋转的 key（P5: rayon 线程池替代每次 thread::spawn）。
    ///
    /// A4 修复 🔴 删除竞态：跳过有活跃 reader 的 key（ref_count > 0）。
    ///
    /// P1-S1（codeview 2026-09-27）🔴 丢更新竞态修复：scan→cleanup 窗口内被
    /// 并发重写的 key **不删**——旧值已随本轮 rotate 进 pax，但新值只在
    /// bitcask，删掉即丢更新（重启 replay 才回来）。`scan_ptrs` 是扫描时刻
    /// 的 record_ptr（append-only 下即版本号）：先版本预检（保住 hot_region
    /// 元数据，下轮重试），删除用 `remove_if_ptr` 的 CAS 兜底残余窗口。
    pub(crate) fn spawn_hot_region_cleanup(
        &self,
        table: &str,
        raw_rows: &[(i64, u8, Vec<u8>)],
        scan_ptrs: &std::collections::HashMap<i64, u64>,
    ) {
        let table_name = table.to_string();

        // 热度信号（ref_count 热度计数）**不**作为清理闸门——见 `key_safe_to_delete`。
        // 旋转（hot→cold）是「刻意冷却」，刚写入/刚访问的 key 本就是热区，旋转后其
        // bitcask 热行必须清理（pax 冷副本为权威）。防丢更新护栏是下方 P1-S1 版本号 CAS。
        // P1-S1：扫描时刻版本仍一致（ptr 未变）才删——版本已变的 key 保留
        // 元数据与数据，下轮 rotate 重新扫描处理。
        let delete_keys: Vec<i64> = raw_rows
            .iter()
            .map(|(k, _, _)| *k)
            .filter(|&k| self.key_safe_to_delete(&table_name, k))
            .filter(|&k| {
                let expected = scan_ptrs.get(&k).copied();
                let unchanged = expected.is_some()
                    && self
                        .bitcask
                        .engine
                        .current_ptr(&table_name, &k.to_le_bytes())
                        == expected;
                if !unchanged {
                    tracing::debug!(
                        table = %table_name, key = k,
                        "rotate cleanup skipped: key rewritten after scan (P1-S1 version re-check)"
                    );
                }
                unchanged
            })
            .collect();
        let key_count = delete_keys.len();
        if key_count == 0 {
            tracing::debug!(
                "table {table_name}: all keys still hot, skipping this rotate"
            );
            return;
        }
        tracing::debug!("async delete: table {table_name} has {key_count} keys to clean");

        // 清理已旋转 key 的热区元数据
        // 旋转 = 刻意的「热→冷」：先 cool_down（热度归零，与 TTL 到期同语义），
        // 再 try_remove_if_cooled（同一 write lock 内判热度+删除，TOCTOU 安全）。
        // 若窗口内被并发访问重新 heat_up（ref>0），跳过删除、下轮 rotate 重试。
        let mut actually_deleted = Vec::new();
        for &k in &delete_keys {
            self.hot_region.cool_down(&table_name, k);
            if self.hot_region.try_remove_if_cooled(&table_name, k) {
                actually_deleted.push(k);
            }
        }
        // 只删除通过 CAS 检查的 key
        let delete_keys = actually_deleted;
        // 审计 AUDIT-2026-08-10-BATCH5-1.2：异步删除热区数据失败产生孤儿
        // 状态：⚠️ 已确认（低概率）
        // 原因：rayon::spawn 内执行 engine.remove，catch_unwind 只捕获 panic，
        //       普通 IO 错误被忽略。但 try_remove_if_cooled 已从 hot_region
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
        let mut stale_skipped = 0u32;
        for key in delete_keys {
            // P1-S1：带版本号的条件删除。预检后仍有极小窗口（并发 insert 抢在
            // remove_if_ptr 前），CAS 失败返回 Ok(false)——新值原样保留，
            // 下轮 rotate 重扫。版本一致才落墓碑删除。
            let expected = scan_ptrs.get(&key).copied().unwrap_or(u64::MAX);
            match engine.remove_if_ptr(&table_name, &key.to_le_bytes(), expected) {
                Ok(true) => {
                    // wire_compare v11.8 根因修复：engine 层删净后，bitcask
                    // backend 层 record_cache 仍残留旧行——trait 层 get 命中
                    // 缓存误判行存在，pax update 热区守卫放行，bitcask
                    // update_with_txn_impl 的 engine.get 判 None → 造
                    // 「全 Null+单列」残行（v11.7 探针实锤）。同步失效缓存。
                    self.bitcask.invalidate_cached_row(&table_name, key);
                }
                Ok(false) => {
                    stale_skipped += 1;
                    tracing::debug!(table = %table_name, key, "rotate cleanup CAS skip: version changed");
                }
                Err(e) => {
                    failed += 1;
                    tracing::warn!(table = %table_name, key, error = %e, "rotate cleanup remove failed");
                }
            }
        }
        if stale_skipped > 0 {
            tracing::debug!(table = %table_name, stale_skipped, "rotate cleanup skipped keys rewritten after scan (next rotate handles)");
        }
        if failed > 0 {
            tracing::warn!(table = %table_name, failed, "rotate cleanup partially failed (journal append error?), leftover keys handled by next rotate or DROP");
        }
    }
    /// key 是否可安全删除（清理闸门）。
    ///
    /// **注意（P1-S3 接活后的关键修正）**：热度计数（ref_count）**不是**清理闸门。
    /// rotate 本身就是「刻意的熱→冷」动作——刚写入/刚访问的 key 必然处于热区，
    /// 一旦被旋转到 pax 列存，其 bitcask 热行**必须**清理（pax 冷副本才是权威，
    /// 留着只会让"rotate 完成 ≠ 热区清空"、DROP 撞窗口产生幽灵行）。
    ///
    /// 真正的防丢更新护栏是 `remove_if_ptr` 的版本号 CAS（调用方先做 P1-S1 版本预检，
    /// 扫描后被并发重写的 key 版本号已变 → CAS 失败 → 跳过，下轮重试）。该 CAS 已能
    /// 完整覆盖"scan→cleanup 窗口内被重写"的竞态，无需再叠加热度闸门。
    ///
    /// 历史：旧 `has_readers`（ref_count 作读者钉住）因生产路径零调用恒为 false，本是
    /// 死闸门；P1-S3 把 ref_count 接活为热度计数后，若在此用它当闸门，会让每个刚写入
    /// 的热 key 都无法清理（回归测试 `rotate_cleanup_preserves_rewritten_after_scan`
    /// 即因此由"删 49 留 1"退化为"一个都不删"）。故此处恒返回安全，热度闸门在
    /// 后台 TTL 扫描（`collect_evictable`）侧生效，与清理路径解耦。
    pub(crate) fn key_safe_to_delete(&self, _table_name: &str, _k: i64) -> bool {
        true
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
