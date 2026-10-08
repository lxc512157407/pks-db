use super::*;
impl PaxTable {
    /// 写入一行到缓冲区，满则旋转。
    /// HashMap 在入口处一次性转成 Vec<Value>（按 schema 字段顺序），
    /// 后续 flush_buffer/build_block 全用 index 访问，零 hash。
    pub fn insert_row(&mut self, key: i64, mut values: HashMap<String, Value>) {
        // AI 原生系统列（`$vector` / `$vector_*`）抽取：列存无「非 schema 字段」
        // 落点，schema 投影（下方 `values.remove(fname)`）会把系统列静默丢弃
        // （`values_to_compact` 同病）。故投影前先把系统列抽进 per-key sidecar
        // `self.system_values`，使向量随行耐久且可精确回读（docs/design/
        // vector-durability.md §6.2/§6.3）。整行 insert = 覆盖语义：本次未携带
        // 系统列即清空该 key 既有系统列。空表/非向量行零开销。
        {
            let sys = pks_common::value::extract_system_columns(&values);
            if sys.is_empty() {
                self.system_values.remove(&key);
            } else {
                self.system_values.insert(key, sys);
            }
        }
        // F64 列字符串值类型矫正（2026-09-13，DuckDB infinity_test 实锤）：
        // `INSERT INTO floats VALUES ('INF')`——±inf 无法经 serde_json 数值中转
        // （json! / Number::from_f64 对非有限值产 None→null），所以**有限值**走
        // Number 中转，**非有限值**（INF/-INF/NaN）在消费侧（get/flush 的
        // from_json_value）之前无法区分——直接保留字符串由读侧 as_f64 解析
        // （as_f64 原生支持 "INF"→inf）。有限数字串（"1.5"）则转 Number 落库。
        // I64 列同款矫正（BATCH-28 27-🔴-2，round.slt 实锤）：tinyint not null
        // 列 INSERT '127.5' 字符串原样落库 → 块类型推断 Str 列，DF 读侧按
        // schema 声明 non-nullable I64 校验崩 "declared as non-nullable but
        // contains null"。数字串 parse 后按 MySQL ROUND 语义（半远离零）转
        // 整数落库；非数字串（'abc'）原样保留——MySQL 非严格模式容忍 + 读侧
        // 诚实显形，不在存储层造 NULL。tinyint 真宽度截断挂账（宽度信息在
        // sqlparser 有、FieldType::I64 已丢，属 MySQL 兼容层另一立项）。
        for (idx, fname) in self.field_names.iter().enumerate() {
            match self.field_types.get(idx) {
                Some(FieldType::F64) => {
                    if let Some(Value::String(s)) = values.get(fname) {
                        if let Ok(f) = s.parse::<f64>() {
                            if let Some(n) = serde_json::Number::from_f64(f) {
                                values.insert(fname.clone(), Value::Number(n));
                            }
                        }
                    }
                }
                Some(FieldType::I64) => {
                    if let Some(Value::String(s)) = values.get(fname) {
                        if let Ok(f) = s.parse::<f64>() {
                            // MySQL ROUND 语义：半值远离零（0.5→1，-0.5→-1）
                            let r = if f >= 0.0 { f + 0.5 } else { f - 0.5 };
                            values.insert(
                                fname.clone(),
                                Value::Number(serde_json::Number::from(r as i64)),
                            );
                        }
                    }
                }
                _ => {}
            }
        }
        let vec: Vec<Value> = self
            .field_names
            .iter()
            .map(|fname| values.remove(fname).unwrap_or(Value::Null))
            .collect();
        self.buffer.push((key, vec));
        self.dirty.mark_all_dirty();

        if self.buffer.len() >= BLOCK_SIZE {
            self.flush_buffer();
        }
    }

    /// sort 开关打开的写路径（`insert_with_txn__shell` 只落 bitcask）专用：把 AI 原生
    /// 系统列（`$vector` / `$vector_*`）抽进 `system_values`，与 `insert_row` 同契约
    /// （携带则覆盖、不携带则清空该 key 既有系统列）。
    ///
    /// 为什么需要：冷区落盘只有 `insert_row` 这一条写通道会抽系统列进 `system_values`，
    /// 而 `system_values` 是向量经 `.pax.sys` 旁车耐久的**唯一**落点（列存块无「非
    /// schema 字段」落点）。`sort_cold_flush_by_pk` 默认开后，单行走 bitcask、绕过
    /// `insert_row` —— 若不在此补抽，`save()` 落盘时向量无法进旁车、reopen 丢向量
    /// （真实生产路径，非测试特例）。`rotate`/`recluster` 不触碰此 map，故旁车在 save
    /// 时正确。
    pub(crate) fn sync_system_values(&mut self, key: i64, values: &HashMap<String, Value>) {
        let sys = pks_common::value::extract_system_columns(values);
        if sys.is_empty() {
            self.system_values.remove(&key);
        } else {
            self.system_values.insert(key, sys);
        }
    }

    /// Binary path: CompactValue 直通 buffer（零转换）
    pub fn insert_compact_row(&mut self, key: i64, values: &[CompactValue]) {
        self.buffer_compact.push((key, values.to_vec()));
        self.dirty.mark_all_dirty();

        if self.buffer_compact.len() >= BLOCK_SIZE {
            self.flush_buffer_compact();
        }
    }

    /// 🔴-13 修复：update/delete 每 op 无条件 flush buffer → 每次 update 把
    /// 少量 buffer 行转成独立 pax 块（blocks 每 op +1，churn 浸泡 10 分钟
    /// blocks 从 200 涨到 800，元数据膨胀 ~1MB/op——本机内存形态根因）。
    /// 新策略：先查 buffer（不 flush 也能命中），只在 buffer 未命中且
    /// blocks 可能含该 key 时才 flush（保守：key_index 查不到才 flush）。
    /// buffer 命中时跳过 flush——buffer 内原地改零块增长。
    /// 复杂度来自 buffer/buffer_compact/blocks 三级查找路径的级联命中。
    #[allow(clippy::cognitive_complexity)]
    pub fn update_row(&mut self, key: i64, updates: &HashMap<String, Value>) -> bool {
        // AI 原生系统列（`$vector*`）合并——**独立于**下方位置列查找路径：系统列
        // 不进 field_names，位置路径永不可能命中它，若不在此先行处理，向量更新
        // 会被静默丢弃（读侧 system_values 陈旧）。PATCH 语义：非 null 覆盖/新增，
        // null 撤销。仅在 updates 触及系统列（廉价 key 扫描）且 key 确实存在于本表
        // 时才合并，避免为非本表 key 造孤儿 sidecar、也不给常规 update 加开销。
        if updates
            .keys()
            .any(|k| pks_common::value::is_vector_system_column(k))
        {
            let key_in_pax = self.buffer.iter().any(|(k, _)| *k == key)
                || self.buffer_compact.iter().any(|(k, _)| *k == key)
                || self.key_index.get(key).is_some();
            if key_in_pax {
                self.merge_system_values(key, updates);
            }
        }
        // 🔴-13 修复：update/delete 每 op 无条件 flush buffer → 每次 update 把
        // 少量 buffer 行转成独立 pax 块（blocks 每 op +1，churn 浸泡 10 分钟
        // blocks 从 200 涨到 800，元数据膨胀 ~1MB/op——本机内存形态根因）。
        // 新策略：先查 buffer（不 flush 也能命中），只在 buffer 未命中且
        // blocks 可能含该 key 时才 flush（保守：key_index 查不到才 flush）。
        // buffer 命中时跳过 flush——buffer 内原地改零块增长。
        //
        // wire_compare v11.6：查找序改 rev（与 table_read.rs get 的 LWW 语义
        // 对齐——get 用 `.rev()` 取同 key 最新写入；update 此前用 position
        // 取最旧，同 key 双条目时读写分裂：读最新、改最旧 = 改到残行。
        if let Some(pos) = self.buffer_compact.iter().rposition(|(k, _)| *k == key) {
            // buffer_compact 命中：原地改（values 列序与 field_names 对齐）
            let row = &mut self.buffer_compact[pos];
            for (fname, new_val) in updates {
                if let Some(idx) = self.field_names_arc.iter().position(|n| n == fname)
                    && idx < row.1.len()
                {
                    row.1[idx] = CompactValue::from_json_value(new_val.clone());
                }
            }
            return true;
        }
        if let Some(pos) = self.buffer.iter().rposition(|(k, _)| *k == key) {
            let row = &mut self.buffer[pos];
            for (fname, new_val) in updates {
                if let Some(idx) = self.field_names_arc.iter().position(|n| n == fname)
                    && idx < row.1.len()
                {
                    row.1[idx] = new_val.clone();
                }
            }
            return true;
        }
        // buffer 未命中：key 只可能已落块（key_index 只含块内 key，权威）。
        // 不 flush——flush 会把 buffer 里的新行转成小块（🔴-13 根因）；
        // key_index 查不到即 key 不存在，直接返回未命中。
        if self.key_index.get(key).is_none() {
            return false;
        }

        // key 所在块被降级 Warm 时先 force 回提（否则空壳块上
        // deleted[offset] 越界 panic / 更新静默丢失）。
        if let Some((block_idx, _)) = self.key_index.get(key)
            && self.blocks.get(block_idx).is_some_and(|b| b.evicted)
        {
            self.ensure_block_hot_force(block_idx);
        }

        if let Some((block_idx, offset)) = self.key_index.get(key)
            && let Some(block) = self.blocks.get_mut(block_idx)
            && offset < block.row_count
            && !block.deleted[offset]
        {
            for (field_name, new_value) in updates {
                if let Some(&col_idx) = self.field_index.get(field_name)
                    && col_idx < block.columns.len()
                {
                    let col = &mut block.columns[col_idx];
                    // WAL 重放的 Update 条目可能是原子算子对象（update_atomic_with_txn
                    // 写 WAL 在 apply 之前）：直接字面值写入会把 {"$inc":1} 变成
                    // 字符串污染字段。算子对象按原子语义对当前值求值；校验失败
                    // （非数值/除零）跳过该字段，保持重放前值。
                    let cv = if pks_common::protocol_types::parse_update_operation(new_value)
                        .is_some()
                    {
                        let current = col.get(offset).unwrap_or(ColumnValue::Null);
                        match super::utils::apply_atomic_op(&current, new_value) {
                            Ok(v) => v,
                            Err(_) => continue,
                        }
                    } else {
                        super::utils::json_to_column_value(new_value)
                    };
                    if offset < col.row_count {
                        // D28：新字符串值先取出——col.set 按 move 收走 cv
                        let new_str = match &cv {
                            ColumnValue::Str(s) => Some(s.clone()),
                            _ => None,
                        };
                        // plan ④（2026-10-07）：原地更新热路径用 O(1) 外扩替代全列
                        // 重扫的 compute_zone_map——把每更新一次的整列扫描（≈512 行/
                        // 列）摊到 checkpoint/merge 的精确重算。min/max 只放宽不收窄，
                        // 范围剪枝永不假阴性。精确收敛见 flush_table_to_file。
                        // 先 widen（借用）再 set（move），避免 clone。
                        col.widen_zone_map(&cv);
                        col.set(offset, cv);
                        // 方案 B cell delta：记录值变更 cell 坐标（删除/追加不在此列）。
                        // 只借 cell_overlay 字段（与 block 的 blocks 借用不相交）。
                        Self::record_cell_change(&mut self.cell_overlay, block_idx, col_idx, offset);
                        // D28 修复：块级 bloom 必须吸收原地更新的新字符串值。
                        // bloom 只加不删（旧值残留为无害假阳性，块内逐行求值
                        // 兜底），漏加则等值查询被陈旧 bloom 整块排除——
                        // "先查再改再按新值查"恒空（zone_map 已在上方重算）。
                        if let Some(s) = new_str
                            && let Some(bloom) = block.bloom.as_mut()
                        {
                            bloom.insert(field_name, &s, block.row_count as u32);
                        }
                        self.dirty.mark_dirty(col_idx);
                    }
                }
            }
            self.block_dirty.mark_block_dirty(block_idx);
            return true;
        }
        false
    }

    /// 合并 `$vector*` 系统列到 per-key sidecar（PATCH 语义，与 `Row.system_values`
    /// 的 `merge_values_into_row` 同款约定）：
    /// - 非 null：覆盖/新增该系统列（JSON 数组 → `CompactValue::Vector`）；
    /// - null：撤销该系统列（允许 UPDATE 删除向量）；
    /// - sidecar 变空则移除该 key 条目，保持稀疏（与空表零差异）。
    fn merge_system_values(&mut self, key: i64, updates: &HashMap<String, Value>) {
        use pks_common::value::extract_system_columns;
        let incoming = extract_system_columns(updates);
        if incoming.is_empty() {
            return;
        }
        let now_empty = {
            let entry = self.system_values.entry(key).or_default();
            for (k, v) in incoming {
                match v {
                    CompactValue::Null => {
                        entry.remove(&k);
                    }
                    other => {
                        entry.insert(k, other);
                    }
                }
            }
            entry.is_empty()
        };
        if now_empty {
            self.system_values.remove(&key);
        }
    }

    /// 删除一行
    /// 方案 B cell delta：记录一次值变更 cell 坐标（去重）。
    /// 仅在 `update_row` 的"块内值替换"路径调用；删除/追加不在此列。
    // 注意：签名只借 `cell_overlay` 字段，而非 `&mut self` 整体——
    // update_row/delete_row 在持有 `block = self.blocks.get_mut(...)` 借用期间
    // 也要调用本函数，若借整体 self 会与 block 的 disjoint 借用冲突（E0499）。
    pub(crate) fn record_cell_change(
        cell_overlay: &mut FxHashMap<usize, BlockCellOverlay>,
        block_idx: usize,
        col_idx: usize,
        row_offset: usize,
    ) {
        let entry = cell_overlay
            .entry(block_idx)
            .or_insert_with(BlockCellOverlay::new);
        if !entry
            .cells
            .iter()
            .any(|&(c, r)| c == col_idx && r == row_offset)
        {
            entry.cells.push((col_idx, row_offset));
        }
    }

    /// 方案 B cell delta：标记某块发生结构性变更（删除）→ 该块增量腿强制整块帧，
    /// 防止 cell patch 漏掉删除导致数据丢失。
    // 同 record_cell_change：只借 `cell_overlay` 字段，避免与 `block` 借用冲突。
    pub(crate) fn mark_block_structural(
        cell_overlay: &mut FxHashMap<usize, BlockCellOverlay>,
        block_idx: usize,
    ) {
        cell_overlay
            .entry(block_idx)
            .or_insert_with(BlockCellOverlay::new)
            .has_delete = true;
    }

    pub fn delete_row(&mut self, key: i64) -> bool {
        // AI 原生系统列随行删除：sidecar 条目与该 key 同行生命周期（幂等移除，
        // 不存在时无操作）。先于下方可能提前返回的位置路径处理，避免遗漏。
        self.system_values.remove(&key);

        // 🔴-13 修复（同 update_row）：buffer 命中直接删条目，跳过 flush——
        // 否则每 op delete 把少量 buffer 行转成独立 pax 块（blocks 无界增长）。
        // v11.6：rposition 与 get 的 rev LWW 对齐（同 key 双条目删最新）。
        if let Some(pos) = self.buffer_compact.iter().rposition(|(k, _)| *k == key) {
            self.buffer_compact.remove(pos);
            return true;
        }
        if let Some(pos) = self.buffer.iter().rposition(|(k, _)| *k == key) {
            self.buffer.remove(pos);
            return true;
        }
        // buffer 未命中：key 只可能已落块（key_index 只含块内 key，权威）。
        // 不 flush（同 update_row 的 🔴-13 修复）；查不到即不存在。
        if self.key_index.get(key).is_none() {
            return false;
        }

        // 同 update_row：key 所在块被降级时先 force 回提。
        if let Some((block_idx, _)) = self.key_index.get(key)
            && self.blocks.get(block_idx).is_some_and(|b| b.evicted)
        {
            self.ensure_block_hot_force(block_idx);
        }

        if let Some((block_idx, offset)) = self.key_index.get(key)
            && let Some(block) = self.blocks.get_mut(block_idx)
            && offset < block.row_count
            && !block.deleted[offset]
        {
            block.deleted[offset] = true;
            Self::mark_block_structural(&mut self.cell_overlay, block_idx);
            self.key_index.remove(key);
            self.block_dirty.mark_block_dirty(block_idx);
            self.reclaim_if_sparse(block_idx);
            return true;
        }
        false
    }

    /// tombstone 回收（docs/issues/pax-block-tombstone-no-reclaim.md 修复）：
    /// 块被删除过半时，把存活行重建为新块，原块清成空壳归还内存。
    /// 惰性触发（delete_row 尾部），阈值 1/2——低于一半存活才值得重写。
    ///
    /// 保守边界：
    /// - 全空块直接清壳（无需重建）
    /// - evicted 块跳过（数据在 Warm 层，tiered 层自管）
    /// - aeris 不摘除旧块的 min/max（追加式索引，宽松区间只多查一次
    ///   key_index 即被挡住，安全；重建块走 register_block 正常登记）
    /// - 旧块 keys/deleted/columns 逐一 take/drop 归还，不 clone
    pub(crate) fn reclaim_if_sparse(&mut self, block_idx: usize) {
        let Some(block) = self.blocks.get_mut(block_idx) else {
            return;
        };
        if block.evicted || block.row_count == 0 {
            return;
        }
        let dead: usize = block.deleted[..block.row_count]
            .iter()
            .map(|&d| d as usize)
            .sum();
        let live = block.row_count - dead;
        // 阈值：存活 < 一半 且 至少空出 min(BLOCK_SIZE, row_count)/2 的槽位才重写。
        // 🔴 修复（2026-09-04 soak v6 12.3GB 穿预算）：原门 dead < BLOCK_SIZE/2
        // 隐含"块恒为满 BLOCK_SIZE"假设——但旋转产生的块多为不满块（TTL/水位
        // 触发时热区有多少转多少，row_count 常 < 512），全死小块 dead 恒 < 512
        // → 永不回收，块数随轮数线性增殖（probe K 实测 probe_t 273 块 0 空壳，
        // 库存恒 2500）。全死块无条件回收（整块清壳纯赚）；部分存活的小块按
        // 自身 row_count 折半定门槛，满块行为不变（仍为 BLOCK_SIZE/2）。
        if live > 0
            && (live * 2 >= block.row_count || dead < (BLOCK_SIZE / 2).min(block.row_count / 2))
        {
            return;
        }

        if live == 0 {
            // 全空：清壳归还（keys/deleted/columns 全 take）
            if let Some(block) = self.blocks.get_mut(block_idx) {
                let _ = std::mem::take(&mut block.keys);
                let _ = std::mem::take(&mut block.deleted);
                let _ = std::mem::take(&mut block.columns);
                let _ = std::mem::take(&mut block.bloom);
                block.row_count = 0;
            }
            return;
        }

        // 部分存活：读出存活行（CompactValue），重建后**原地写回本块**。
        //
        // 🔴 原实现走 register_block 追加新块 + 旧块清壳——blocks Vec 只增
        // 不减，写删交替下空壳块无限堆积（每轮 churn +1 块，PaxBlock 结构体
        // 本体 + tiered LRU 条目 + aeris 区间，churn 浸泡实测 10 分钟超线性
        // 755MB→7.7GB 的主因）。原地重写后 blocks Vec 长度不变，key_index
        // 的 block_idx 不变仅 offset 变，扫描/读取零额外代价。
        let field_names = Arc::clone(&self.field_names_arc);
        let mut rows: Vec<(i64, Vec<CompactValue>)> = Vec::with_capacity(live);
        if let Some(block) = self.blocks.get(block_idx) {
            for offset in 0..block.row_count {
                if !block.deleted[offset] {
                    let mut vals = Vec::with_capacity(field_names.len());
                    for (col_idx, _fname) in field_names.iter().enumerate() {
                        let cv = if col_idx < block.columns.len() {
                            super::pax_blocks::column_get_compact(&block.columns[col_idx], offset)
                        } else {
                            CompactValue::Null
                        };
                        vals.push(cv);
                    }
                    rows.push((block.keys[offset], vals));
                }
            }
        }
        let new_block =
            Self::build_block_from_compact_values(&rows, &self.field_names, &self.field_types);
        // key_index 原地重指：新块的 key → (block_idx, 新 offset)。旧条目
        // 属于已死行（被删的行不在 rows 里），残留条目 get 时因 deleted/
        // row_count 不匹配全部 miss，与清壳语义一致。
        for (offset, &k) in new_block.keys.iter().enumerate() {
            self.key_index.insert(k, (block_idx, offset));
        }
        // M2 尺寸缓存对齐 register_block（estimated_size 供 tiered 预算用）
        let est_size: usize = new_block
            .columns
            .iter()
            .map(|c| c.data.len() * 12 + c.null_bitmap.len() + 64)
            .sum::<usize>()
            + new_block.keys.len() * 8
            + new_block.deleted.len();
        let mut new_block = new_block;
        new_block.estimated_size = est_size;
        self.blocks[block_idx] = new_block;
        self.block_dirty.mark_block_dirty(block_idx);
    }
}
