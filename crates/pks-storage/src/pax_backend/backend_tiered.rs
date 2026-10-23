use super::*;
impl PaxBackend {
    /// 增量持久化
    pub fn save_incremental(&self, path: &Path) -> PksResult<()> {
        // A4: create_dir_all 失败必须传播，否则后续写入静默失败
        std::fs::create_dir_all(path).map_err(|e| pks_common::error::PksError::IoContext {
            context: format!("failed to create directory {}", path.display()),
            source: e,
        })?;

        // flush bitcask 热区（保证行存数据落盘，save 后重启可从 bitcask 恢复）
        StorageBackend::flush(&self.bitcask)?;

        // Phase 5: save 前强制旋转所有热区数据到列存（保证磁盘只有列存）
        // 用 _force 版本跳过 is_table_hot 守卫——save_incremental 是强制落盘语义
        self.rotate_all_hot_to_cold_force()?;

        // 每表独立加锁：不同表的持久化互不阻塞
        for entry in self.tables.iter() {
            let name = entry.key().clone();
            let mut table = entry.value().lock();
            if !table.buffer.is_empty() {
                table.flush_buffer();
            }
            if !table.buffer_compact.is_empty() {
                table.flush_buffer_compact();
            }

            let pax_path = path.join(format!("{}.pax", name));
            // 系统列旁车：系统列变更不一定触发块脏标记（只改 `$vector` 的 update
            // 不碰位置列），故不挂在下方 dirty_blocks 分支内，独立于位置列增量单独
            // 落盘（仅非空时写；空则清理残留）。见 docs/design/vector-durability.md。
            utils::flush_system_values_to_file(&table, &pax_path)?;
            let total_blocks = table.blocks.len();
            let dirty_blocks = table.block_dirty.dirty_blocks();

            if dirty_blocks.is_empty() {
                continue;
            }

            // plan ④（2026-10-07）：合并判定改用单表视角的脏块占比
            // （should_merge_dirty），避免用 backend 级跨表累积脏块数误判；
            // 大表稀疏更新不被绝对阈值过早整表重写，小表/中表密集更新及时合并。
            if self.incremental.should_merge_dirty(dirty_blocks.len(), total_blocks)
                || !pax_path.exists()
            {
                let fnames = table.field_names.clone();
                utils::flush_table_to_file(&mut table, &pax_path, &fnames)?;
                table.dirty.reset();
                table.block_dirty.reset();
                table.cell_overlay.clear(); // 方案 B：全量 flush 后清空 cell 叠加层
                self.incremental.reset();
                self.incremental.remove_delta(&pax_path).ok();
                self.incremental_stats.lock().record_full(total_blocks);
            } else {
                let _fnames = table.field_names.clone();
                // 故障注入（failpoints feature）：与全量 flush（flush_table_to_file_with
                // 的 pax_flush_write/pax_block_write）对称的增量腿注入点。
                // 2026-09-13 nemesis 标定发现：should_merge=false 时检查点走本增量腿，
                // 此前零注入面——全量注入点变或然事件，检查点故障面断腿。补齐后
                // 全量/增量两腿全覆盖（chaos_nemesis_tests 标定轮消费）。
                #[cfg(feature = "failpoints")]
                fail::fail_point!("pax_delta_write", |_| {
                    Err(PksError::Io(std::io::Error::new(
                        std::io::ErrorKind::Other,
                        "injected pax_delta_write failure",
                    )))
                });
                // 🔴 数据丢失修复（2026-09-18 diag_incremental_minimal 实锤）：
                // write_delta 消费 backend 级 self.incremental.block_dirty，而脏标记
                // 全在 table 级 table.block_dirty——两图从未同步，write_delta 恒空集
                // no-op（.pax_delta 永不生成）；随后 table.block_dirty.reset() 清掉
                // 真实脏标记 + wal_checkpoint 轮转 WAL（下次 checkpoint 连 .old 一并
                // 清除）→ 增量保存的数据重启后永久丢失且调用方拿到 Ok。修复：把表的
                // 脏块镜像进 backend 级地图再写 delta；backend 级不 reset——累积脏块
                // 数仍是 write_delta 写盘块列表的来源；合并判定现已改由单表视角的
                // should_merge_dirty(dirty_blocks.len(), total_blocks) 承担（见上方分支）。
                for &bi in &dirty_blocks {
                    self.incremental.mark_block_dirty(bi);
                }
                self.incremental
                    .write_delta(&pax_path, total_blocks as u32, |w, block_idx| {
                        // 方案 B cell delta（2026-10-07）：块内纯值变更 → 写 cell patch
                        // （只含变更 cell，IO 远小于整块帧）；含删除/追加或 overlay 空 →
                        // 退化为整块帧（旧路径，零退化）。kind 前缀区分两种 payload。
                        //
                        // 密度守卫（benchmark 实测，见 docs/design/cell-delta-benchmark-20261007.md）：
                        // cell patch 每个 cell 独立 postcard 编码、无列压缩；整块帧享有列压缩。
                        // 实测交叉点≈变更 cell 占块 cell 的 25%——高于此 cell patch 反而更大更慢
                        // （100% 时达整块的 4.5×）。故：占比 ≤20% 直接走 cell patch（典型 schema
                        // 必赢，且不额外付出整块编码开销）；>20% 才编码整块帧做精确比价取较小者，
                        // 保证 .pax_delta 永不比整块差。
                        const CELL_PATCH_MAX_RATIO: f64 = 0.20;
                        if let Some(ov) = table.cell_overlay.get(&block_idx)
                            && !ov.has_delete
                            && !ov.cells.is_empty()
                        {
                            if let Some(block) = table.blocks.get(block_idx) {
                                use crate::pax_incremental::delta::{
                                    encode_cell_patch_set, CellChange, CellPatchSet,
                                    DELTA_KIND_CELL_PATCH, DELTA_KIND_FULL_BLOCK,
                                };
                                use pks_common::column_value::ColumnValue;
                                let mut changes = Vec::with_capacity(ov.cells.len());
                                for &(col, row) in &ov.cells {
                                    if col < block.columns.len() && row < block.row_count {
                                        let value = block.columns[col]
                                            .get(row)
                                            .unwrap_or(ColumnValue::Null);
                                        changes.push(CellChange {
                                            col: col as u32,
                                            row: row as u32,
                                            value,
                                        });
                                    }
                                }
                                let inner = encode_cell_patch_set(&CellPatchSet { changes })
                                    .map_err(|e| {
                                        std::io::Error::new(
                                            std::io::ErrorKind::Other,
                                            format!("cell patch encode: {e}"),
                                        )
                                    })?;
                                // 密度守卫：稀疏 → 直接 cell patch；密集 → 编码整块帧比价取小者。
                                let total_cells =
                                    block.row_count.saturating_mul(block.columns.len());
                                let ratio = if total_cells == 0 {
                                    f64::INFINITY
                                } else {
                                    ov.cells.len() as f64 / total_cells as f64
                                };
                                if ratio <= CELL_PATCH_MAX_RATIO {
                                    w.push(DELTA_KIND_CELL_PATCH);
                                    w.extend_from_slice(&inner);
                                    return Ok(());
                                }
                                // 高密度：cell patch 可能比整块更大（无列压缩）→ 比价后取较小者。
                                let mut full = Vec::new();
                                full.push(DELTA_KIND_FULL_BLOCK);
                                crate::pax_backend::utils::pax_io_v5::write_pax_block_v5(
                                    &mut full, block,
                                )?;
                                if inner.len() + 1 < full.len() {
                                    w.push(DELTA_KIND_CELL_PATCH);
                                    w.extend_from_slice(&inner);
                                } else {
                                    w.extend_from_slice(&full);
                                }
                                return Ok(());
                            }
                        }
                        // 旧路径：整块 v5 帧（kind=0 前缀）
                        use crate::pax_incremental::delta::DELTA_KIND_FULL_BLOCK;
                        w.push(DELTA_KIND_FULL_BLOCK);
                        if let Some(block) = table.blocks.get(block_idx) {
                            crate::pax_backend::utils::pax_io_v5::write_pax_block_v5(w, block)
                        } else {
                            Ok(())
                        }
                    })
                    .map_err(|e| PksError::IoContext {
                        context: "增量写失败".into(),
                        source: e,
                    })?;

                table.block_dirty.reset();
                self.incremental_stats
                    .lock()
                    .record_incremental(dirty_blocks.len(), total_blocks);
            }
        }

        self.wal_checkpoint().map_err(|e| PksError::IoContext {
            context: "WAL checkpoint 失败".into(),
            source: e,
        })?;

        Ok(())
    }

    /// 获取增量检查点统计
    pub fn incremental_stats(&self) -> IncrementalStats {
        self.incremental_stats.lock().clone()
    }

    /// A5: 启动后台 TTL 扫描线程
    ///
    /// 每 `interval` 毫秒扫描一次热区，将 ref==0 且已过期的 key 旋转到冷区（pax 列存）。
    /// 替代原 `TtlManager` 的空转桩（ttl.rs:58-75）。
    ///
    /// **调用方式**：需要在 server 模式启动时调用一次。传入 `Arc<PaxBackend>` 的弱引用，
    /// 避免 backend 被释放后线程还在持有强引用。
    ///
    /// 线程模型：std::thread + sleep（与 heartbeat/election 一致，不在 tokio 里跑）。
    ///
    /// **BATCH-128 签名对齐（2026-10-23，装配层可达）**：原 `self: &Arc<Self>` 签名
    /// 在 crate 外不可调（装配层手里只有 `Arc<dyn StorageBackend>` trait 弧）——
    /// 抄 `start_pk_compactor`/`start_cold_gc` 同款：`&self` + storage 弧参数 +
    /// 线程内 upgrade→downcast。原 `self: &Arc<Self>` 语义（upgrade `self` 自身）
    /// 由调用方传 `Arc::clone` 等价承载；crate 内直调点（mod_tests）随签名更新。
    pub fn start_ttl_scanner(
        &self,
        storage: Arc<dyn pks_common::storage_backend::StorageBackend>,
        interval: std::time::Duration,
    ) {
        let weak = Arc::downgrade(&storage);
        let spawned = std::thread::Builder::new()
            .name("pks-ttl-scanner".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(interval);

                    let Some(holder) = weak.upgrade() else {
                        tracing::debug!("PaxBackend released, TTL scanner thread exiting");
                        return;
                    };
                    let Some(backend) = holder
                        .as_any()
                        .downcast_ref::<crate::pax_backend::PaxBackend>()
                    else {
                        tracing::debug!("TTL scanner: storage is not PaxBackend, exiting");
                        return;
                    };

                    // 收集可淘汰的 key
                    let evictable = backend.hot_region.collect_evictable();
                    if evictable.is_empty() {
                        continue;
                    }

                    // 按 table 分组，批量 rotate
                    let mut by_table: HashMap<String, Vec<i64>> = HashMap::new();
                    for (table, key) in evictable {
                        by_table.entry(table).or_default().push(key);
                    }

                    for (table, keys) in by_table {
                        let total = keys.len();
                        // rotate_hot_to_cold 会重新扫描整表，这里只做触发
                        // （收集到的 key 是提示，实际 rotate 会处理所有可旋转的）
                        match backend.rotate_hot_to_cold(&table) {
                            Ok(rotated) => {
                                tracing::debug!(
                                    table = %table,
                                    evictable = total,
                                    rotated,
                                    "TTL scan rotate completed"
                                );
                                // 记录淘汰事件（反馈学习率）
                                // 暂无法精确判断 was_reaccessed，保守记 miss
                                backend.hot_region.record_eviction(&table, false);
                            }
                            Err(e) => {
                                tracing::warn!(table = %table, error = %e, "TTL scan rotate failed");
                            }
                        }
                    }
                }
            });
        if let Err(e) = spawned {
            tracing::error!(error = %e, "TTL scanner thread spawn failed (memory/thread exhaustion?), TTL eviction unavailable");
        }
    }

    /// 启动冷块 GC 后台线程（按 retention 清理超期 cold block）。
    ///
    /// 线程模型：std::thread + sleep（与 TTL scanner 一致）。
    /// 通过 `Arc<dyn StorageBackend>` 保持 backend 存活，支持 `&self` 调用点。
    pub fn start_cold_gc(
        &self,
        storage: Arc<dyn pks_common::storage_backend::StorageBackend>,
        interval: std::time::Duration,
        retention: std::time::Duration,
    ) {
        let retention_secs = retention.as_secs();
        let weak = Arc::downgrade(&storage);
        let spawned = std::thread::Builder::new()
            .name("pks-cold-gc".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(interval);
                    let Some(storage_arc) = weak.upgrade() else {
                        tracing::debug!("PaxBackend released, cold GC thread exiting");
                        return;
                    };
                    // downcast 失败说明 storage 不是 PaxBackend（调用方契约破坏），
                    // 记错误并退出线程而不是 panic 整个进程。
                    let Some(pax_backend) = storage_arc.as_any().downcast_ref::<PaxBackend>()
                    else {
                        tracing::error!(
                            "start_cold_gc: storage is not PaxBackend, cold GC thread exiting"
                        );
                        return;
                    };
                    // 快照表名 + Arc，避免遍历 DashMap 时持有闭包跨 sleep
                    let tables: Vec<(String, Arc<parking_lot::Mutex<PaxTable>>)> = pax_backend
                        .tables
                        .iter()
                        .map(|entry| (entry.key().clone(), entry.value().clone()))
                        .collect();
                    for (table_name, table_arc) in tables {
                        pax_backend.gc_cold_for_table(&table_name, &table_arc, retention_secs);
                    }
                }
            });
        if let Err(e) = spawned {
            tracing::error!(error = %e, "cold GC thread spawn failed (memory/thread exhaustion?), cold block GC unavailable");
        }
    }

    /// 单表冷块 GC：evict 超期 cold block 并删除其持久化副本。
    pub(crate) fn gc_cold_for_table(
        &self,
        table_name: &str,
        table_arc: &Arc<parking_lot::Mutex<PaxTable>>,
        retention_secs: u64,
    ) {
        // 阶段1：加锁 evict 超期条目（仅读 persistence 是否存在）
        let expired = {
            let t = table_arc.lock();
            if t.persistence.is_some() {
                t.tiered.evict_cold_expired(retention_secs)
            } else {
                Vec::new()
            }
        };
        if expired.is_empty() {
            return;
        }
        // 阶段2：逐块删除持久化副本 + 移除 cold 索引
        let mut t = table_arc.lock();
        for (block_idx, handle) in expired {
            Self::delete_cold_block(&mut t, table_name, block_idx, handle);
        }
    }

    /// 删除单个 cold block 的持久化副本，成功时同步移除 tiered 索引。
    /// 把 delete_block 结果先取出来，避免 persistence 引用与 t 的可变借用重叠。
    pub(crate) fn delete_cold_block(
        t: &mut PaxTable,
        table_name: &str,
        block_idx: usize,
        handle: crate::tiered_store::BlockHandle,
    ) {
        let delete_result = t
            .persistence
            .as_ref()
            .map(|persistence| persistence.delete_block(table_name, block_idx, &handle));
        if let Some(Err(e)) = delete_result {
            tracing::warn!(table = %table_name, block = block_idx, error = %e, "cold GC delete_block failed");
        } else if delete_result.is_some() {
            t.tiered.remove_cold(block_idx);
        }
    }

    /// 提升 Warm 块回 Hot
    ///
    /// 扫描前置回提：必须 force——被 size-aware 门槛拒绝的块会永久滞留
    /// evicted 空壳态（row_count 保留、keys/deleted/columns 被 take），读路径
    /// 丢行/panic（2026-08-20：600K 行少 71K + scan_rows 越界 panic 根因）。
    pub(crate) fn promote_warm_blocks(&self, table: &str) {
        if let Some(table_arc) = self.tables.get(table) {
            let mut t = table_arc.lock();
            for block_idx in 0..t.blocks.len() {
                if t.blocks.get(block_idx).is_some_and(|b| b.evicted) {
                    t.ensure_block_hot_force(block_idx);
                }
            }
        }
    }

    /// 获取表的分层存储统计
    pub fn tiered_stats(&self, table: &str) -> Option<crate::tiered_store::TieredStats> {
        self.tables
            .get(table)
            .map(|table_arc| table_arc.lock().tiered_stats())
    }

    /// 单表空壳块统计：(evicted 空壳数, 总块数)。
    ///
    /// 读路径 force 回提后 evicted 应恒为 0；非零即数据不完整告警信号
    /// （诊断/回归测试用，见 tests/tiered_scan_regression_tests.rs）。
    pub fn evicted_block_stats(&self, table: &str) -> (usize, usize) {
        self.tables
            .get(table)
            .map(|t| {
                let t = t.lock();
                (
                    t.blocks.iter().filter(|b| b.evicted).count(),
                    t.blocks.len(),
                )
            })
            .unwrap_or((0, 0))
    }

    /// 替换单表 TieredStore 配置（测试专用：逼出 Hot→Warm 降级路径）。
    pub fn set_table_tiered_config(&self, table: &str, config: crate::tiered_store::TieredConfig) {
        if let Some(t) = self.tables.get(table) {
            t.lock().tiered = crate::tiered_store::TieredStore::new(config);
        }
    }

    /// plan61 P0.3-①：块重叠率（0.0~1.0）——相邻块 key 区间交叠的块对占比。
    ///
    /// 压实触发判据：`sort_cold_flush_by_pk` 产出「块内有序、同批块间不重叠」
    /// 的 sorted run，但**跨批次**块互相重叠（cold-flush-pk-sort §5 约束）。
    /// 重叠对数 / (块数-1) 越高，zone_map 跨块剪枝越失效——超过阈值的表是
    /// compaction（`recluster_table_by_pk` 全局重排）的受益对象。
    /// 块数 < 2 返回 0（无重叠面）。读 `blocks` 短持锁，O(块数)。
    pub fn pk_overlap_ratio(&self, table: &str) -> f64 {
        let Some(t) = self.tables.get(table) else {
            return 0.0;
        };
        let t = t.lock();
        let n = t.blocks.len();
        if n < 2 {
            return 0.0;
        }
        // 各块 key 区间（keys 有序时首尾即 min/max；无序时扫描——判据用，成本可忍）
        let ranges: Vec<(i64, i64)> = t
            .blocks
            .iter()
            .map(|b| {
                let mut lo = i64::MAX;
                let mut hi = i64::MIN;
                for &k in &b.keys {
                    if k < lo {
                        lo = k;
                    }
                    if k > hi {
                        hi = k;
                    }
                }
                (lo, hi)
            })
            .collect();
        // 全对判定（非仅相邻对）：sort_flush_by_pk 的跨批重叠形态 = 新批次块
        // 与**任意**旧批次块区间交叠（实测 block[2]=[2048,3071] 与 block[4]
        // =[2048,3071] 同域，但相邻对恰好错开——相邻判定会漏成 0）。
        // 区间按 lo 排序后线性扫描：对每块只与「hi 尚未越界」的先行块比较，
        // 最坏 O(n²)（n=块数，千级以内可忍）。
        let mut overlaps = 0usize;
        for i in 0..n {
            for j in (i + 1)..n {
                let (a_lo, a_hi) = ranges[i];
                let (b_lo, b_hi) = ranges[j];
                if a_hi >= b_lo && b_hi >= a_lo {
                    overlaps += 1;
                }
            }
        }
        // 归一分母 = 总对数 C(n,2)（"多少比例的块对互相重叠"）
        let total_pairs = n * (n - 1) / 2;
        overlaps as f64 / total_pairs as f64
    }

    /// plan61 P0.3-③：表是否**全局按主键升序**（块内 sorted ∧ 块间不重叠）。
    ///
    /// DataFusion provider 据此声明输出有序（`PksScanExec::with_pk_ordering`
    /// ⇒ 优化器免 SortExec）。compaction / OPTIMIZE 后的表恒 true；跨批
    /// 未压实的表 false（宁可多排不可错序——声明错序 = 静默错结果）。
    /// O(块数)（区间线性扫 + sorted 标记读），短持锁。
    pub fn is_globally_pk_sorted(&self, table: &str) -> bool {
        let Some(t) = self.tables.get(table) else {
            return false;
        };
        let t = t.lock();
        let mut prev_hi: Option<i64> = None;
        for block in t.blocks.iter() {
            if !block.sorted_by_pk {
                return false;
            }
            let mut lo = i64::MAX;
            let mut hi = i64::MIN;
            for &k in &block.keys {
                if k < lo {
                    lo = k;
                }
                if k > hi {
                    hi = k;
                }
            }
            if let Some(p) = prev_hi {
                if lo <= p {
                    return false; // 块间重叠（共享边界键也算——同键双份非法序）
                }
            }
            prev_hi = Some(hi);
        }
        true
    }

    /// plan61 P0.3-①：PK 压实调度器（后台线程，TTL scanner 同款模式）。
    ///
    /// 每 `interval` 扫一轮：块重叠率 ≥ `threshold` 的表 → 无活跃事务时触发
    /// `recluster_table_by_pk`（全局重排为单一 sorted run）。触发后该表从本轮
    /// 候选消失（重排后重叠率归零），自然限频；同一轮多表串行压实，避免
    /// 峰值内存叠加（recluster 峰值 ≈ 2× 单表）。
    ///
    /// 线程模型：std::thread + sleep + Weak upgrade（`start_ttl_scanner` 同款，
    /// backend 释放后自动退出）。**签名与 `start_cold_gc` 对齐**——`&self` +
    /// `storage: Arc<dyn StorageBackend>` 参数（装配层手里只有 trait 对象弧，
    /// `self: &Arc<Self>` 在 crate 外不可达；线程内 upgrade 出 trait 弧再
    /// downcast 回 PaxBackend）。默认**不自动启动**——由 server 装配层显式
    /// 调用（与 TTL scanner 同一装配约定），测试可直接调用。
    pub fn start_pk_compactor(
        &self,
        storage: Arc<dyn pks_common::storage_backend::StorageBackend>,
        interval: std::time::Duration,
        threshold: f64,
    ) {
        let weak = Arc::downgrade(&storage);
        let spawned = std::thread::Builder::new()
            .name("pks-pk-compactor".into())
            .spawn(move || loop {
                std::thread::sleep(interval);
                // upgrade trait 弧 → downcast 回 PaxBackend（本 crate 内私有
                // 字段 tables 可直读；backend 已释放 ⇒ 线程退出）
                let Some(holder) = weak.upgrade() else {
                    tracing::debug!("PaxBackend released, PK compactor thread exiting");
                    return;
                };
                let Some(backend) = holder
                    .as_any()
                    .downcast_ref::<crate::pax_backend::PaxBackend>()
                else {
                    tracing::debug!("PK compactor: storage is not PaxBackend, exiting");
                    return;
                };
                // 候选收集：重叠率过阈的表（快照排序稳定，避免压实过程改集合）
                let candidates: Vec<String> = backend
                    .tables
                    .iter()
                    .map(|e| e.key().clone())
                    .filter(|t| backend.pk_overlap_ratio(t) >= threshold)
                    .collect();
                for table in candidates {
                    // recluster_table_by_pk 自带事务拒绝（409 语义）——忙碌表
                    // 本轮跳过，下轮再试；失败仅 warn 不退出线程。
                    match backend.recluster_table_by_pk(&table) {
                        Ok(alive) => tracing::info!(
                            table = %table,
                            alive_rows = alive,
                            "auto pk-compaction completed (overlap threshold {})",
                            threshold
                        ),
                        Err(pks_common::error::PksError::TransactionError(_)) => {}
                        Err(e) => tracing::warn!(
                            table = %table,
                            error = %e,
                            "auto pk-compaction failed, will retry next round"
                        ),
                    }
                }
            });
        if let Err(e) = spawned {
            tracing::error!(error = %e, "PK compactor thread spawn failed (memory/thread exhaustion?), auto compaction unavailable");
        }
    }
}
