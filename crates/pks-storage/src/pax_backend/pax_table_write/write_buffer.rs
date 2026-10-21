use super::*;

/// recluster 重排用的行定位：块内偏移 / 两个写缓冲尾行。
#[derive(Clone, Copy)]
enum ReclusterLoc {
    Block(u32, u32),
    Buf(u32),
    BufC(u32),
}

impl super::PaxTable {
    /// 注册已构建的 block 到表（join 阶段：串行，&mut self）
    ///
    /// 负责 push blocks + key_index 注册 + aeris 范围更新 + tiered 热层注册
    /// + 脏块标记 + 自动再平衡。
    pub(crate) fn register_block(&mut self, block: super::pax_blocks::PaxBlock) {
        let mut block = block;
        // C-2 存储层 JSON 键 GIN：所有建块路径的漏斗点（rotate v2/v3 / fallback /
        // speculative / buffer flush / recluster），对 json_gin 标记列统一建 posting。
        // GIN 不序列化进 .pax（随列数据确定性重建），盘载路径在 load_blocks_v5 重建。
        // posting 按 PK（行身份）索引，块内重排/软删不失效；deleted 行由扫描侧过滤。
        for (col_idx, flag) in self.gin_flags.iter().enumerate() {
            if *flag && let Some(col) = block.columns.get_mut(col_idx) {
                col.compute_gin(&block.keys);
            }
        }
        let block_idx = self.blocks.len();

        // W6: min/max 单遍扫描（替代 iter().min() + iter().max() 双遍）
        let mut min_key = i64::MAX;
        let mut max_key = i64::MIN;
        for (offset, &key) in block.keys.iter().enumerate() {
            self.key_index.insert(key, (block_idx, offset));
            if key < min_key {
                min_key = key;
            }
            if key > max_key {
                max_key = key;
            }
        }

        if !block.keys.is_empty() {
            self.aeris.add_block(min_key, max_key);
        }

        self.total_rows += block.row_count;
        self.block_dirty.mark_block_dirty(block_idx);

        // M2: 算一次缓存到 block 上，避免 estimate_block_size 每次全列扫描
        let col_size: usize = block
            .columns
            .iter()
            .map(|c| c.data.len() * 12 + c.null_bitmap.len() + 64)
            .sum();
        let est_size = col_size + block.keys.len() * 8 + block.deleted.len();
        block.estimated_size = est_size;
        // plan61 P0.3-② 统一兜底：生产点未显式标记的块在此 O(n) 检测（含
        // rotate/recluster/盘载直推 register 的所有路径——recluster 全局序
        // 产块显式置位走快路径，其余在此收敛，零漏标）。
        if !block.sorted_by_pk {
            block.sorted_by_pk = block.keys.windows(2).all(|w| w[0] <= w[1]);
        }

        self.tiered.register_hot(block_idx, est_size);
        self.blocks.push(block);
        self.maybe_rebalance();
    }

    /// P9+R1+R2+B8: register 只做 O(blocks) 的 aeris/dirty/push
    /// B8: 大批量（≥8192 行）跳过 register_hot + maybe_rebalance，数据默认 cold tier
    ///     不进 hot LRU，避免百万行瞬间撑爆 hot 后又被 demote 回来
    pub(crate) fn register_blocks_batch(&mut self, blocks: Vec<super::pax_blocks::PaxBlock>) {
        let total_rows: usize = blocks.iter().map(|b| b.row_count).sum();
        let skip_hot = total_rows >= 8192;

        for (rel_idx, block) in blocks.iter().enumerate() {
            let block_idx = self.blocks.len() + rel_idx;

            // W6: min/max 单遍 + R2: aeris 批量化
            if !block.keys.is_empty() {
                let mut min_key = i64::MAX;
                let mut max_key = i64::MIN;
                for &k in &block.keys {
                    if k < min_key {
                        min_key = k;
                    }
                    if k > max_key {
                        max_key = k;
                    }
                }
                self.aeris.add_block(min_key, max_key);
            }

            self.total_rows += block.row_count;
            self.block_dirty.mark_block_dirty(block_idx);

            // B8: 大批量跳过 hot tier（数据在 blocks 数组中，查询通过 key_index 直接定位）
            if !skip_hot {
                let col_size: usize = block
                    .columns
                    .iter()
                    .map(|c| c.data.len() * 12 + c.null_bitmap.len() + 64)
                    .sum();
                let est_size = col_size + block.keys.len() * 8 + block.deleted.len();
                self.tiered.register_hot(block_idx, est_size);
            }
        }

        // push blocks（设置 estimated_size）
        let mut blocks = blocks;
        // B11: estimated_size 已在 build 阶段 fuse，此处无需重算
        // plan61 P0.3-② 统一兜底：未显式标记的块 O(n) 检测（同 register_block）
        for block in blocks.iter_mut() {
            if !block.sorted_by_pk {
                block.sorted_by_pk = block.keys.windows(2).all(|w| w[0] <= w[1]);
            }
            // C-2 存储层 JSON 键 GIN（投机命中路径等批量注册漏斗，同 register_block）
            for (col_idx, flag) in self.gin_flags.iter().enumerate() {
                if *flag && let Some(col) = block.columns.get_mut(col_idx) {
                    col.compute_gin(&block.keys);
                }
            }
        }
        self.blocks.append(&mut blocks);

        // R1: rebalance 只调一次（B8: 大批量跳过 rebalance，因为没进 hot 就不需要 demote）
        if !skip_hot {
            self.maybe_rebalance();
        }
    }

    /// Flush compact buffer → column block（CompactValue 直通 typed buffer）
    pub fn flush_buffer_compact(&mut self) {
        if self.buffer_compact.is_empty() {
            return;
        }
        let mut rows = std::mem::take(&mut self.buffer_compact);
        // 冷区下刷主键升序：把本批排成 **sorted run**（LSM memtable flush 同构）。
        // 注意作用域：只保证**本块内部**升序（块内二分的前提），跨块仍可能重叠。
        let sorted = self.sort_flush_by_pk;
        if sorted {
            rows.sort_unstable_by_key(|(k, _)| *k);
        }
        let mut block =
            Self::build_block_from_compact_values(&rows, &self.field_names, &self.field_types);
        block.sorted_by_pk = sorted;
        self.register_block(block);
    }

    /// 批量插入并一次性旋转（百万级快速路径，fork-join 并行构建）
    ///
    /// 满载 chunk 直接从 CompactValue 构建二进制（零 ColumnValue），
    /// 剩余 < BLOCK_SIZE 行转 ColumnValue 存入 buffer_compact（查询路径需要）。
    pub fn insert_compact_batch(&mut self, mut rows: Vec<(i64, Vec<CompactValue>)>) {
        if rows.is_empty() {
            return;
        }
        self.dirty.mark_all_dirty();

        // 冷区下刷主键升序：整批先排成全局升序再切块 ⇒ 本批内**块间也不重叠**
        // （与 rotate / bulk 直写同源：一次拿到全批 firstname，能排全序）。
        let batch_sorted = self.sort_flush_by_pk;
        if batch_sorted {
            rows.sort_unstable_by_key(|(k, _)| *k);
        }

        // 满载 chunk 直接构建二进制（跳过 ColumnValue，跳过 buffer_compact）
        let mut chunks: Vec<Vec<(i64, Vec<CompactValue>)>> = Vec::new();
        let mut rows = rows;
        while rows.len() >= BLOCK_SIZE {
            chunks.push(rows.drain(..BLOCK_SIZE).collect());
        }
        // rows 里只剩 < BLOCK_SIZE 的 remainder

        // fork-join：chunk 数超阈值时并行构建，再串行注册
        if !chunks.is_empty() {
            let threshold = adaptive_threshold();
            if chunks.len() >= threshold {
                let field_names = &self.field_names;
                let field_types = &self.field_types;
                let built: Vec<_> = chunks
                    .par_iter()
                    .map(|chunk| {
                        Self::build_block_from_compact_values(chunk, field_names, field_types)
                    })
                    .collect();
                for mut block in built {
                    block.sorted_by_pk = batch_sorted;
                    self.register_block(block);
                }
            } else {
                for chunk in &chunks {
                    let mut block = Self::build_block_from_compact_values(
                        chunk,
                        &self.field_names,
                        &self.field_types,
                    );
                    block.sorted_by_pk = batch_sorted;
                    self.register_block(block);
                }
            }
        }

        // 剩余 < BLOCK_SIZE 行：直接存入 buffer_compact（零转换）
        for (key, values) in rows {
            self.buffer_compact.push((key, values));
        }
    }

    /// Flush JSON buffer → column block（复用 register_block，消除重复逻辑）
    pub fn flush_buffer(&mut self) {
        if self.buffer.is_empty() {
            return;
        }
        // 冷区下刷主键升序：本批排成 sorted run（见 `sort_flush_by_pk` 文档的作用域注记）
        let sorted = self.sort_flush_by_pk;
        if sorted {
            self.buffer.sort_unstable_by_key(|(k, _)| *k);
        }
        let mut block =
            Self::build_block_from_values(&self.buffer, &self.field_names, &self.field_types);
        block.sorted_by_pk = sorted;
        self.register_block(block);
        self.buffer.clear();
    }

    /// plan33 W2：按聚类键全表重排（列级，不走行解码）。
    ///
    /// 两遍内存受界重建（2026-08-24 改版，TPCH SF=0.5 实锤教训）：
    /// ① 只物化**键列**生成排序索引（每行 ~32B 定位元组，30M 行 ≈ 1GB）；
    /// ② 旧块/buffer 移交本地 → 按排序序逐行 gather，攒满 BLOCK_SIZE 即建块
    ///    注册。行物化窗口恒为单块（1024 行），峰值内存 = 旧表 + 新表 ≈ 2×。
    /// 首版整表 CompactValue 物化（30M × 16 列 ≈ 16GB+ 额外峰值）在 SF=0.5
    /// 把机器压进换页（B#1 recluster 3454s，orders 7.5M 行仅 93s）乃至直接
    /// OOM 无声死亡（B#3），不可用于生产规模。
    ///
    /// 调用前必须已设 `self.cluster_by`（backend 层 recluster_table 负责
    /// 验证键合法 + 设键）；键为 None 时调用 = 仅按现有键重排（无键则
    /// 无操作）。表锁由调用方持有（独占，backend 层保证）。
    ///
    /// 返回重排存活行数（deleted 行在 gather 处跳过 = 全表压实语义）。
    /// 取某定位处的 (key, 全列 CompactValue)；块内已软删行返回 None。
    fn recluster_row_for_loc(&self, loc: ReclusterLoc) -> Option<(i64, Vec<CompactValue>)> {
        match loc {
            ReclusterLoc::Block(bi, off) => {
                let block = &self.blocks[bi as usize];
                if block.deleted.get(off as usize).copied().unwrap_or(false) {
                    return None;
                }
                let values: Vec<CompactValue> = (0..self.field_names.len())
                    .map(|ci| {
                        block
                            .columns
                            .get(ci)
                            .map(|cb| super::pax_blocks::column_get_compact(cb, off as usize))
                            .unwrap_or(CompactValue::Null)
                    })
                    .collect();
                Some((block.keys[off as usize], values))
            }
            ReclusterLoc::Buf(i) => {
                let (key, vals) = &self.buffer[i as usize];
                let values: Vec<CompactValue> = (0..self.field_names.len())
                    .map(|ci| {
                        vals.get(ci)
                            .map(|v| CompactValue::from_json_value(v.clone()))
                            .unwrap_or(CompactValue::Null)
                    })
                    .collect();
                Some((*key, values))
            }
            ReclusterLoc::BufC(i) => {
                let (key, cvs) = &self.buffer_compact[i as usize];
                let values: Vec<CompactValue> = (0..self.field_names.len())
                    .map(|ci| cvs.get(ci).cloned().unwrap_or(CompactValue::Null))
                    .collect();
                Some((*key, values))
            }
        }
    }

    /// 受界重建：输入已按目标序排好的 (key, 全列值)，逐行 gather 攒满 BLOCK_SIZE
    /// 建块注册；尾批落 buffer_compact。调用前旧块/buffer 由本函数 take（不再读）。
    /// 等价于一次全表压实（deleted 行已在输入中过滤）。返回存活行数。
    fn recluster_rebuild(&mut self, rows: Vec<(i64, Vec<CompactValue>)>) -> usize {
        // 旧块/buffer 接管到本地（gather 仍要读，函数结束 drop）。tiered/aeris
        // 必须一并重置：旧块的 warm/cold 副本与 min/max 统计按 block_idx 组织，
        // 重排后新块占用相同 idx——若残留，后续淘汰回提（promote_block/warm_blocks、
        // get_cold_handle→旧文件）会捞回重排前的旧数据（数据回退）。cold 持久化后端
        // 挂在 PaxTable.persistence（不在 TieredStore 内），整替不断链。
        let old_blocks = std::mem::take(&mut self.blocks);
        let old_buffer = std::mem::take(&mut self.buffer);
        let old_buffer_compact = std::mem::take(&mut self.buffer_compact);
        self.key_index = ShardedKeyIndex::new();
        self.total_rows = 0;
        self.block_dirty = crate::pax_incremental::BlockDirtyMap::new();
        self.tiered = crate::tiered_store::TieredStore::with_default();
        self.aeris = crate::aeris_filter::AerisFilter::new();
        self.dirty.mark_all_dirty();

        // 受界重建：按排序序逐行 gather（deleted 行已过滤 = 压实不复活），
        // 攒满 BLOCK_SIZE 建块注册；尾批 < BLOCK_SIZE 落 buffer_compact
        // （与 insert_compact_batch 尾部语义一致）。
        let field_names = self.field_names.clone();
        let field_types = self.field_types.clone();
        let mut batch: Vec<(i64, Vec<CompactValue>)> = Vec::with_capacity(BLOCK_SIZE);
        let mut live = 0usize;
        for (key, values) in rows {
            batch.push((key, values));
            live += 1;
            if batch.len() == BLOCK_SIZE {
                let block =
                    Self::build_block_from_compact_values(&batch, &field_names, &field_types);
                self.register_block(block);
                batch.clear();
            }
        }
        self.buffer_compact = batch;
        let _ = (old_blocks, old_buffer, old_buffer_compact); // 释放旧数据
        live
    }

    pub fn recluster_sorted(&mut self) -> usize {
        let Some(key_name) = self.cluster_by.clone() else {
            return 0;
        };
        let Some(key_col) = self.field_index.get(&key_name).copied() else {
            return 0;
        };

        // 1. 键索引：只读键列 + 行定位（内存受界的核心）。
        //    键值 → 可比序（null 尾部稳定；F64/I64/U64 统一 f64 域比较——
        //    重排只求聚类不求精确全序，等值相邻即可）。
        let key_of = |v: &CompactValue| -> Option<f64> {
            match v {
                CompactValue::I64(x) => Some(*x as f64),
                CompactValue::U64(x) => Some(*x as f64),
                CompactValue::F64(x) => Some(*x),
                _ => None, // Null/Str/其它 → null 键尾部
            }
        };
        let mut keyed: Vec<(Option<f64>, ReclusterLoc)> = Vec::new();
        for (bi, block) in self.blocks.iter().enumerate() {
            for off in 0..block.row_count {
                let cv = block
                    .columns
                    .get(key_col)
                    .map(|cb| super::pax_blocks::column_get_compact(cb, off))
                    .unwrap_or(CompactValue::Null);
                keyed.push((key_of(&cv), ReclusterLoc::Block(bi as u32, off as u32)));
            }
        }
        // buffer（JSON）与 buffer_compact 尾行
        for (i, (_, vals)) in self.buffer.iter().enumerate() {
            let cv = vals
                .get(key_col)
                .map(|v| CompactValue::from_json_value(v.clone()))
                .unwrap_or(CompactValue::Null);
            keyed.push((key_of(&cv), ReclusterLoc::Buf(i as u32)));
        }
        for (i, (_, cvs)) in self.buffer_compact.iter().enumerate() {
            let cv = cvs.get(key_col).cloned().unwrap_or(CompactValue::Null);
            keyed.push((key_of(&cv), ReclusterLoc::BufC(i as u32)));
        }
        if keyed.is_empty() {
            return 0;
        }
        // 稳定排序：null 键排尾部（键值相等保持原物理序）
        keyed.sort_by(|a, b| match (&a.0, &b.0) {
            (Some(x), Some(y)) => x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        });

        let rows: Vec<(i64, Vec<CompactValue>)> =
            keyed.iter().filter_map(|(_, loc)| self.recluster_row_for_loc(*loc)).collect();
        self.recluster_rebuild(rows)
    }

    /// 按**主键（row key, i64）**全表重排，产出**跨批次全局有序**的 sorted run。
    ///
    /// 与 `recluster_sorted`（按命名列聚类）对称，但排序键是行主键本身——
    /// 无需 DDL、无需 `cluster_by` 列声明，对所有表天然可用。作用：把
    /// `sort_cold_flush_by_pk` 下刷产生的「每个块自身是 sorted run、但块间可能
    /// 重叠」的布局，压实成一个**全局不重叠**的 sorted run（zone_map 跨块剪枝
    /// 彻底生效 + 全表可块内二分）。
    ///
    /// 语义不变（行集合/点查值不变），仅物理顺序 + deleted 行物理清除（压实）。
    /// 调用方须持表锁且不在活跃事务内（backend 层 `recluster_table_by_pk` 负责
    /// 强制旋转 + 事务拒绝）。返回重排后存活行数。
    pub fn recluster_sorted_by_pk(&mut self) -> usize {
        // 同 key 多行去重（LWW：后写胜）：块追加路径（insert_compact_batch /
        // flush_buffer*）不去重——跨批覆盖写会留双份行（批 B upsert 同键在
        // 新块、批 A 旧行仍在旧块，实测 4096+6144=10240）。rotate 路径靠
        // drop_duplicate_rows_in_blocks 提前去重故未暴露；本路径在收集处
        // 用 HashMap 保序去重——同 key 取**遍历序最后**的 loc（blocks 按
        // 注册序 = 写达序，后注册 = 后写 = 胜）。
        let mut dedup: std::collections::HashMap<i64, ReclusterLoc> =
            std::collections::HashMap::with_capacity(self.total_rows);
        for (bi, block) in self.blocks.iter().enumerate() {
            for off in 0..block.row_count {
                if block.deleted.get(off as usize).copied().unwrap_or(false) {
                    continue;
                }
                dedup.insert(block.keys[off as usize], ReclusterLoc::Block(bi as u32, off as u32));
            }
        }
        // buffer/buffer_compact 再晚于块 ⇒ 同键覆盖块内 loc（后写胜）
        for (i, (k, _)) in self.buffer.iter().enumerate() {
            dedup.insert(*k, ReclusterLoc::Buf(i as u32));
        }
        for (i, (k, _)) in self.buffer_compact.iter().enumerate() {
            dedup.insert(*k, ReclusterLoc::BufC(i as u32));
        }
        let mut keyed: Vec<(i64, ReclusterLoc)> = dedup.into_iter().collect();
        if keyed.is_empty() {
            return 0;
        }
        keyed.sort_by_key(|(k, _)| *k);
        let rows: Vec<(i64, Vec<CompactValue>)> =
            keyed.iter().filter_map(|(_, loc)| self.recluster_row_for_loc(*loc)).collect();
        self.recluster_rebuild(rows)
    }
}
