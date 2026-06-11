/// PAX (Partition Attributes Across) 存储引擎
///
/// 写时按行追加（快），攒满 1024 行后旋转成列存（~20µs），
/// 读时按列扫描（快），支持列裁剪 + 行裁剪 + 延迟物化。
///
/// 核心思想：
///   - 写入: Row → PaxBuffer (行缓冲，Vec::push)
///   - 旋转: PaxBuffer → ColumnBlock × N 列 (一次性转换)
///   - 点查: key → (block_id, offset) → 每列读一个值 → 组装 Row
///   - 全扫: 只读目标列 + zone_map 跳过不匹配块 → 延迟物化
use crate::entity::EntityDef;
use crate::error::{PksError, PksResult};
use crate::storage::aeris_filter::AerisFilter;
use crate::storage::bloom::FieldBloomFilters;
use crate::storage::columnar_store::{ColumnBlock, ColumnValue, ZoneMap, BLOCK_SIZE};
use crate::storage::gpu::{ColumnFilterInput, FilterOp, FilterValue, GpuExecutorRouter};
use crate::storage::pks_backend::{CompactValue, Row, SmallStr, StorageBackend, Transaction};
use crate::storage::pax_double_buffer::DirtyBitmap;
use crate::storage::pax_incremental::{BlockDirtyMap, IncrementalCheckpoint, IncrementalStats};
use crate::storage::tiered_store::{TieredStore, TieredConfig, estimate_blocks_size};
use crate::storage::pax_parallel::{adaptive_threshold, parallel_scan_blocks, parallel_scan_filtered_blocks};
use crate::storage::pax_wal::{PaxWalManager, PaxWalOp};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, RwLock};

// ========================================================================
// PaxBlock — 一个 PAX 块（1024 行，列式存储）
// ========================================================================

/// PAX 块：行旋转后的列式存储单元
#[derive(Clone)]
struct PaxBlock {
    /// 主键数组 [block 内的 key]
    keys: Vec<i64>,
    /// 每列一个 ColumnBlock，按 field_index 索引
    columns: Vec<ColumnBlock>,
    /// 删除标记（true = 已删除）
    deleted: Vec<bool>,
    /// 行数
    row_count: usize,
    /// 块级 Bloom Filter — 快速排除不包含目标值的块
    bloom: Option<FieldBloomFilters>,
    /// 是否已被 TieredStore 淘汰（数据在 Warm 层）
    evicted: bool,
}

impl PaxBlock {
    fn new(num_columns: usize) -> Self {
        PaxBlock {
            keys: Vec::with_capacity(BLOCK_SIZE),
            columns: (0..num_columns).map(|_| ColumnBlock::new()).collect(),
            deleted: vec![false; BLOCK_SIZE],
            row_count: 0,
            bloom: None,
            evicted: false,
        }
    }

    /// 从行缓冲区旋转生成 PaxBlock
    fn rotate_from_rows(rows: &[(i64, HashMap<String, Value>)], field_names: &[String]) -> Self {
        let num_rows = rows.len();
        let num_cols = field_names.len();
        let mut block = PaxBlock::new(num_cols);
        block.row_count = num_rows;

        // 初始化列
        block.keys = rows.iter().map(|(k, _)| *k).collect();
        block.deleted = vec![false; num_rows];

        // 按列拆分
        let mut bloom = FieldBloomFilters::new();
        for (col_idx, field_name) in field_names.iter().enumerate() {
            let col = &mut block.columns[col_idx];
            col.row_count = num_rows;

            for (_, values) in rows.iter() {
                let cv = match values.get(field_name) {
                    Some(v) => json_to_column_value(v),
                    None => ColumnValue::Null,
                };
                let is_null = cv.is_null();
                col.data.push(cv);
                col.null_bitmap.push(is_null);

                // 构建 Bloom Filter（字符串列）
                if let ColumnValue::String(ref s) = col.data.last().unwrap() {
                    bloom.insert(field_name, s, num_rows as u32);
                }
            }

            // 计算 zone_map
            col.zone_map = Some(compute_zone_map(&col.data));
        }

        block.bloom = Some(bloom);
        block
    }

    /// 批量扫描：列数据直接旋转成行，零中间分配
    fn scan_rows(&self, field_names: &[String]) -> Vec<Row> {
        let mut rows = Vec::with_capacity(self.row_count);
        let num_cols = field_names.len();
        let field_names_arc = Arc::new(field_names.to_vec());

        for offset in 0..self.row_count {
            if self.deleted[offset] {
                continue;
            }
            let mut values = smallvec::SmallVec::with_capacity(num_cols);
            for col_idx in 0..num_cols {
                let cv =
                    if col_idx < self.columns.len() && offset < self.columns[col_idx].data.len() {
                        column_value_to_compact(&self.columns[col_idx].data[offset])
                    } else {
                        CompactValue::Null
                    };
                values.push(cv);
            }
            rows.push(Row {
                key: self.keys[offset],
                field_names: Arc::clone(&field_names_arc),
                values,
            });
        }

        rows
    }

    /// 批量投影扫描：只读目标列，列数据直接旋转成行
    fn scan_rows_projected(&self, col_indices: &[usize], proj_fields: &[String]) -> Vec<Row> {
        let mut rows = Vec::with_capacity(self.row_count);
        let num_proj = col_indices.len();
        let field_names_arc = Arc::new(proj_fields.to_vec());

        for offset in 0..self.row_count {
            if self.deleted[offset] {
                continue;
            }
            let mut values = smallvec::SmallVec::with_capacity(num_proj);
            for &col_idx in col_indices {
                let cv =
                    if col_idx < self.columns.len() && offset < self.columns[col_idx].data.len() {
                        column_value_to_compact(&self.columns[col_idx].data[offset])
                    } else {
                        CompactValue::Null
                    };
                values.push(cv);
            }
            rows.push(Row {
                key: self.keys[offset],
                field_names: Arc::clone(&field_names_arc),
                values,
            });
        }

        rows
    }

    /// 点查：从指定行读取所有列，组装成 Row
    fn get_row(&self, offset: usize, field_names: &[String]) -> Option<Row> {
        if offset >= self.row_count || self.deleted[offset] {
            return None;
        }
        let key = self.keys[offset];
        let mut values = smallvec::smallvec![];
        for (col_idx, _fname) in field_names.iter().enumerate() {
            let cv = if col_idx < self.columns.len() && offset < self.columns[col_idx].data.len() {
                column_value_to_compact(&self.columns[col_idx].data[offset])
            } else {
                CompactValue::Null
            };
            values.push(cv);
        }
        Some(Row {
            key,
            field_names: Arc::new(field_names.to_vec()),
            values,
        })
    }
}

// ========================================================================
// PaxTable — 一张表的 PAX 存储
// ========================================================================

struct PaxTable {
    /// 表 schema
    field_names: Vec<String>,
    /// field_name → field_index 映射
    field_index: HashMap<String, usize>,
    /// 已旋转的列式块
    blocks: Vec<PaxBlock>,
    /// 写缓冲区（行格式，攒满后旋转）
    buffer: Vec<(i64, HashMap<String, Value>)>,
    /// Binary write buffer (CompactValue → ColumnValue, zero JSON)
    buffer_compact: Vec<(i64, Vec<ColumnValue>)>,
    /// key → (block_idx, row_offset) 索引
    key_index: HashMap<i64, (usize, usize)>,
    /// 总行数（含已删除）
    total_rows: usize,
    /// Aeris Filter — 自适应范围过滤器
    aeris: AerisFilter,
    /// 列级脏标记（增量 checkpoint 依据）
    dirty: DirtyBitmap,
    /// 块级脏标记（增量 checkpoint 只刷脏块）
    block_dirty: BlockDirtyMap,
    /// 三层内存管理器
    tiered: TieredStore,
}

impl PaxTable {
    fn new(entity: &EntityDef) -> Self {
        let field_names: Vec<String> = entity.fields.iter().map(|f| f.name.clone()).collect();
        let field_index: HashMap<String, usize> = field_names
            .iter()
            .enumerate()
            .map(|(i, name)| (name.clone(), i))
            .collect();
        PaxTable {
            field_names,
            field_index,
            blocks: Vec::new(),
            buffer: Vec::with_capacity(BLOCK_SIZE),
            buffer_compact: Vec::with_capacity(BLOCK_SIZE),
            key_index: HashMap::new(),
            total_rows: 0,
            aeris: AerisFilter::new(),
            dirty: DirtyBitmap::new(entity.fields.len()),
            block_dirty: BlockDirtyMap::new(),
            tiered: TieredStore::with_default(),
        }
    }

    /// 写入一行到缓冲区，满则旋转
    fn insert_row(&mut self, key: i64, values: HashMap<String, Value>) {
        self.buffer.push((key, values));
        self.dirty.mark_all_dirty();

        if self.buffer.len() >= BLOCK_SIZE {
            self.flush_buffer();
        }
    }

    /// Binary path: CompactValue → ColumnValue, zero JSON conversion
    fn insert_compact_row(&mut self, key: i64, values: &[CompactValue]) {
        // CompactValue → ColumnValue directly
        let cvs: Vec<ColumnValue> = values.iter().map(compact_to_column_value).collect();
        self.buffer_compact.push((key, cvs));
        self.dirty.mark_all_dirty();

        if self.buffer_compact.len() >= BLOCK_SIZE {
            self.flush_buffer_compact();
        }
    }

    /// Flush compact buffer → column block (zero JSON)
    fn flush_buffer_compact(&mut self) {
        if self.buffer_compact.is_empty() {
            return;
        }

        let block_idx = self.blocks.len();
        let num_rows = self.buffer_compact.len();
        let num_cols = self.field_names.len().max(self.buffer_compact.first().map(|(_, v)| v.len()).unwrap_or(0));
        let mut block = PaxBlock::new(num_cols);
        block.row_count = num_rows;
        block.keys = self.buffer_compact.iter().map(|(k, _)| *k).collect();
        block.deleted = vec![false; num_rows];

        let mut bloom = FieldBloomFilters::new();
        for col_idx in 0..num_cols {
            let col = &mut block.columns[col_idx];
            col.row_count = num_rows;

            for (_, cvs) in self.buffer_compact.iter() {
                let cv = cvs.get(col_idx).cloned().unwrap_or(ColumnValue::Null);
                let is_null = cv.is_null();
                col.data.push(cv);
                col.null_bitmap.push(is_null);

                if let ColumnValue::String(ref s) = col.data.last().unwrap() {
                    let field_name = self.field_names.get(col_idx).map(|s| s.as_str()).unwrap_or("");
                    bloom.insert(field_name, s, num_rows as u32);
                }
            }

            col.zone_map = Some(compute_zone_map(&col.data));
        }

        block.bloom = Some(bloom);

        for (offset, &key) in block.keys.iter().enumerate() {
            self.key_index.insert(key, (block_idx, offset));
        }

        if let (Some(&min_key), Some(&max_key)) = (block.keys.first(), block.keys.last()) {
            self.aeris.add_block(min_key.min(max_key), min_key.max(max_key));
        }

        self.total_rows += block.row_count;
        self.blocks.push(block);
        self.block_dirty.mark_block_dirty(block_idx);
        self.tiered.register_hot(block_idx, self.estimate_block_size(block_idx));
        self.maybe_rebalance();
        self.buffer_compact.clear();
    }

    /// Rotate buffer → column block (legacy JSON path)
    fn flush_buffer(&mut self) {
        if self.buffer.is_empty() {
            return;
        }

        let block_idx = self.blocks.len();
        let block = PaxBlock::rotate_from_rows(&self.buffer, &self.field_names);

        // 建立 key 索引
        for (offset, &key) in block.keys.iter().enumerate() {
            self.key_index.insert(key, (block_idx, offset));
        }

        // 更新 Aeris Filter
        if let (Some(&min_key), Some(&max_key)) = (block.keys.first(), block.keys.last()) {
            self.aeris
                .add_block(min_key.min(max_key), min_key.max(max_key));
        }

        self.total_rows += block.row_count;
        self.blocks.push(block);
        self.block_dirty.mark_block_dirty(block_idx);
        self.tiered.register_hot(block_idx, self.estimate_block_size(block_idx));
        self.maybe_rebalance();
        self.buffer.clear();
    }

    /// 点查
    fn get(&self, key: i64) -> Option<Row> {
        // 先查缓冲区（未旋转的行）
        for (k, values) in self.buffer.iter().rev() {
            if *k == key {
                let row = values_to_row(key, values, &self.field_names);
                return Some(row);
            }
        }

        // 再查列式块
        if let Some(&(block_idx, offset)) = self.key_index.get(&key) {
            if let Some(block) = self.blocks.get(block_idx) {
                return block.get_row(offset, &self.field_names);
            }
        }

        None
    }

    /// 更新一行
    fn update_row(&mut self, key: i64, updates: &HashMap<String, Value>) -> bool {
        // 先刷新缓冲区确保数据在列式块中
        self.flush_buffer();

        if let Some(&(block_idx, offset)) = self.key_index.get(&key) {
            if let Some(block) = self.blocks.get_mut(block_idx) {
                if offset < block.row_count && !block.deleted[offset] {
                    // 更新每个列的值
                    for (field_name, new_value) in updates {
                        if let Some(&col_idx) = self.field_index.get(field_name) {
                            if col_idx < block.columns.len() {
                                let col = &mut block.columns[col_idx];
                                let cv = json_to_column_value(new_value);
                                if offset < col.data.len() {
                                    col.data[offset] = cv;
                                    col.null_bitmap[offset] = col.data[offset].is_null();
                                    // 重新计算 zone_map
                                    col.zone_map = Some(compute_zone_map(&col.data));
                                    // 标记此列为脏
                                    self.dirty.mark_dirty(col_idx);
                                }
                            }
                        }
                    }
                    // 标记此块为脏
                    self.block_dirty.mark_block_dirty(block_idx);
                    return true;
                }
            }
        }
        false
    }

    /// 删除一行
    fn delete_row(&mut self, key: i64) -> bool {
        // 先刷新缓冲区
        self.flush_buffer();

        if let Some(&(block_idx, offset)) = self.key_index.get(&key) {
            if let Some(block) = self.blocks.get_mut(block_idx) {
                if offset < block.row_count && !block.deleted[offset] {
                    block.deleted[offset] = true;
                    self.key_index.remove(&key);
                    self.block_dirty.mark_block_dirty(block_idx);
                    return true;
                }
            }
        }
        false
    }

    /// 全扫描 — 自适应并行（块多走 rayon 多核，块少走单线程）
    fn scan_all(&self) -> Vec<Row> {
        let threshold = adaptive_threshold();

        // 并行扫描块（自适应降级）
        let mut rows = if self.blocks.len() >= threshold {
            parallel_scan_blocks(self.blocks.len(), |i| {
                self.blocks[i].scan_rows(&self.field_names)
            })
        } else {
            let mut r = Vec::with_capacity(self.total_rows);
            for block in &self.blocks {
                r.extend(block.scan_rows(&self.field_names));
            }
            r
        };

        // 扫描缓冲区（行格式，通常很小）
        for (key, values) in &self.buffer {
            rows.push(values_to_row(*key, values, &self.field_names));
        }

        rows
    }

    /// 投影扫描 — 只读需要的列，按列顺序读取后旋转（列裁剪 + cache 友好）
    fn scan_projected(&self, fields: &[String]) -> Vec<Row> {
        if fields.is_empty() {
            return self.scan_all();
        }

        // 找出需要读取的列索引
        let col_indices: Vec<usize> = fields
            .iter()
            .filter_map(|f| self.field_index.get(f).copied())
            .collect();

        let mut rows = Vec::with_capacity(self.total_rows);

        // 列式块：批量按列读取 + 旋转
        for block in &self.blocks {
            rows.extend(block.scan_rows_projected(&col_indices, fields));
        }

        // 缓冲区：投影
        for (key, vals) in &self.buffer {
            let mut values = smallvec::smallvec![];
            for f in fields {
                let cv = match vals.get(f) {
                    Some(v) => CompactValue::from_json_value(v.clone()),
                    None => CompactValue::Null,
                };
                values.push(cv);
            }
            rows.push(Row {
                key: *key,
                field_names: Arc::new(fields.to_vec()),
                values,
            });
        }

        rows
    }

    /// 过滤扫描 — 列级过滤 → 列直接旋转成行（零中间分配）
    ///
    /// PAX 数据流：列式过滤 → 匹配的列数据直接旋转成行 → 返回
    /// 不做逐行组装，不做中间 Vec，列处理完直接旋转
    fn scan_filtered(&self, filters: &HashMap<String, Value>) -> Vec<Row> {
        let mut rows = Vec::new();

        // Aeris Filter：提取 key 范围条件，预过滤块
        let (key_low, key_high) = extract_key_range(filters);
        let candidate_blocks: Vec<usize> = if let (Some(low), Some(high)) = (key_low, key_high) {
            self.aeris.query_range(low, high)
        } else if let Some(low) = key_low {
            self.aeris.query_range(low, i64::MAX)
        } else if let Some(high) = key_high {
            self.aeris.query_range(i64::MIN, high)
        } else {
            (0..self.blocks.len()).collect()
        };

        // 预计算过滤列索引
        let filter_cols: Vec<(usize, ColumnValue)> = filters
            .iter()
            .filter_map(|(name, val)| {
                self.field_index
                    .get(name)
                    .map(|&idx| (idx, json_to_column_value(val)))
            })
            .collect();

        let field_names_arc = Arc::new(self.field_names.clone());
        let num_fields = self.field_names.len();

        // 自适应并行过滤扫描：候选块多时走 rayon
        let scan_one_block = |block_idx: usize| -> Vec<Row> {
            let block = &self.blocks[block_idx];
            let mut block_rows = Vec::new();

            // zone_map 裁剪：跳过整个块
            if !block_may_match(block, filters, &self.field_index) {
                return block_rows;
            }

            // Bloom Filter 裁剪：字符串字段快速排除
            if let Some(ref bloom) = block.bloom {
                let bloom_reject = filters.iter().any(|(name, val)| {
                    if let Value::String(s) = val {
                        bloom.has_field(name) && !bloom.might_contain(name, s)
                    } else {
                        false
                    }
                });
                if bloom_reject {
                    return block_rows;
                }
            }

            // ── SIMD 向量化过滤路径 ──
            if filter_cols.len() == 1 {
                let (col_idx, ref filter_cv) = filter_cols[0];
                if let ColumnValue::Int64(target) = filter_cv {
                    if col_idx < block.columns.len() {
                        let matched_offsets =
                            simd_filter_i64_eq(&block.columns[col_idx].data, *target);

                        for offset in matched_offsets {
                            if offset >= block.row_count || block.deleted[offset] {
                                continue;
                            }
                            let mut values = smallvec::SmallVec::with_capacity(num_fields);
                            for ci in 0..num_fields {
                                let cv = if ci < block.columns.len()
                                    && offset < block.columns[ci].data.len()
                                {
                                    column_value_to_compact(&block.columns[ci].data[offset])
                                } else {
                                    CompactValue::Null
                                };
                                values.push(cv);
                            }
                            block_rows.push(Row {
                                key: block.keys[offset],
                                field_names: Arc::clone(&field_names_arc),
                                values,
                            });
                        }
                        return block_rows;
                    }
                }
            }

            // ── 标量回退路径 ──
            for offset in 0..block.row_count {
                if block.deleted[offset] {
                    continue;
                }

                let matched = filter_cols.iter().all(|(col_idx, filter_cv)| {
                    if *col_idx < block.columns.len() && offset < block.columns[*col_idx].data.len()
                    {
                        block.columns[*col_idx].data[offset] == *filter_cv
                    } else {
                        false
                    }
                });

                if matched {
                    let mut values = smallvec::SmallVec::with_capacity(num_fields);
                    for col_idx in 0..num_fields {
                        let cv = if col_idx < block.columns.len()
                            && offset < block.columns[col_idx].data.len()
                        {
                            column_value_to_compact(&block.columns[col_idx].data[offset])
                        } else {
                            CompactValue::Null
                        };
                        values.push(cv);
                    }
                    block_rows.push(Row {
                        key: block.keys[offset],
                        field_names: Arc::clone(&field_names_arc),
                        values,
                    });
                }
            }
            block_rows
        };

        let threshold = adaptive_threshold();
        if candidate_blocks.len() >= threshold {
            rows.extend(parallel_scan_filtered_blocks(&candidate_blocks, |i| scan_one_block(i)));
        } else {
            for &block_idx in &candidate_blocks {
                rows.extend(scan_one_block(block_idx));
            }
        }

        // 缓冲区也检查
        for (key, vals) in &self.buffer {
            let row = values_to_row(*key, vals, &self.field_names);
            if row_matches_filters(&row, filters) {
                rows.push(row);
            }
        }

        rows
    }

    // ================================================================
    // TieredStore 集成方法
    // ================================================================

    /// 估算单个块的内存大小
    fn estimate_block_size(&self, block_idx: usize) -> usize {
        if let Some(block) = self.blocks.get(block_idx) {
            let col_size: usize = block.columns.iter().map(|c| {
                c.data.len() * 12 + c.null_bitmap.len() + 64
            }).sum();
            col_size + block.keys.len() * 8 + block.deleted.len()
        } else {
            0
        }
    }

    /// 确保块在 Hot 层（如果被淘汰到 Warm，自动解压晋升回来）
    fn ensure_block_hot(&mut self, block_idx: usize) {
        if self.blocks.get(block_idx).map_or(false, |b| !b.evicted) {
            // 已在 Hot，touch LRU
            self.tiered.touch_hot(block_idx);
            return;
        }

        // 尝试从 Warm 层晋升
        if let Some((columns, keys, deleted, row_count)) = self.tiered.promote_block(block_idx) {
            if let Some(block) = self.blocks.get_mut(block_idx) {
                block.columns = columns;
                block.keys = keys;
                block.deleted = deleted;
                block.row_count = row_count;
                block.evicted = false;
            }
        }
    }

    /// 自动整理：Hot 超预算 → 降级到 Warm
    fn maybe_rebalance(&mut self) {
        let to_demote = self.tiered.needs_demotion();
        for block_idx in to_demote {
            if let Some(block) = self.blocks.get(block_idx) {
                if block.evicted {
                    continue;
                }
                let keys = block.keys.clone();
                let deleted = block.deleted.clone();
                let row_count = block.row_count;
                let columns = block.columns.clone();

                self.tiered.demote_block(
                    block_idx,
                    keys,
                    deleted,
                    row_count,
                    &columns,
                );

                // 清空块数据，标记为已淘汰
                if let Some(block) = self.blocks.get_mut(block_idx) {
                    block.columns.clear();
                    block.evicted = true;
                }
            }
        }

        // Warm 超预算 → 淘汰
        let _evicted = self.tiered.evict_over_budget();
        // evicted 块数据已在 .pax 文件中，直接丢弃
    }

    /// 获取分层存储统计
    fn tiered_stats(&self) -> crate::storage::tiered_store::TieredStats {
        self.tiered.stats()
    }
}

// ========================================================================
// PaxBackend — PAX 存储引擎
// ========================================================================

/// PAX 存储引擎
pub struct PaxBackend {
    tables: RwLock<HashMap<String, PaxTable>>,
    gpu_router: GpuExecutorRouter,
    /// WAL 管理器（持久化 + 知识流）
    wal: PaxWalManager,
    /// 增量检查点管理器
    incremental: IncrementalCheckpoint,
    /// 增量统计
    incremental_stats: parking_lot::Mutex<IncrementalStats>,
}

impl PaxBackend {
    /// 创建纯内存引擎（无 WAL，不持久化）
    pub fn new() -> Self {
        PaxBackend {
            tables: RwLock::new(HashMap::new()),
            gpu_router: GpuExecutorRouter::new(),
            wal: PaxWalManager::new_in_memory(),
            incremental: IncrementalCheckpoint::new(),
            incremental_stats: parking_lot::Mutex::new(IncrementalStats::default()),
        }
    }

    /// 创建带 WAL 持久化的引擎
    pub fn new_with_wal(data_dir: impl AsRef<Path>) -> std::io::Result<Self> {
        let wal = PaxWalManager::new_with_wal(&data_dir)?;
        Ok(PaxBackend {
            tables: RwLock::new(HashMap::new()),
            gpu_router: GpuExecutorRouter::new(),
            wal,
            incremental: IncrementalCheckpoint::new(),
            incremental_stats: parking_lot::Mutex::new(IncrementalStats::default()),
        })
    }

    /// GPU 加速扫描过滤（大数据量自动启用）
    fn gpu_scan_filtered(
        &self,
        table: &PaxTable,
        filters: &HashMap<String, Value>,
    ) -> Option<Vec<Row>> {
        // 计算总行数
        let total_rows: usize = table.blocks.iter().map(|b| b.row_count).sum();
        if total_rows < 5000 {
            return None; // 小数据量走 CPU
        }

        // 构建 ColumnFilterInput
        let mut column_inputs = Vec::new();
        for (name, val) in filters {
            if let Some(&col_idx) = table.field_index.get(name) {
                if col_idx < table.blocks[0].columns.len() {
                    // 从所有块收集列数据
                    let mut values = Vec::with_capacity(total_rows);
                    for block in &table.blocks {
                        if col_idx < block.columns.len() {
                            for cv in &block.columns[col_idx].data {
                                values.push(column_value_to_f64(cv));
                            }
                        }
                    }

                    // 解析过滤条件
                    if let Some(op) = parse_filter_op(val) {
                        column_inputs.push(ColumnFilterInput {
                            column: name.clone(),
                            values,
                            op,
                        });
                    }
                }
            }
        }

        if column_inputs.is_empty() {
            return None;
        }

        // GPU 扫描过滤
        let result = self
            .gpu_router
            .scan_filter_with_threshold(&column_inputs, total_rows);

        // 将行号转换为 Row
        let mut rows = Vec::with_capacity(result.count);
        let field_names = &table.field_names;
        let num_fields = field_names.len();

        for &row_idx in &result.row_indices {
            let row_idx = row_idx as usize;
            // 找到对应的块和 offset
            let mut remaining = row_idx;
            let mut block_idx = 0;
            let mut offset = 0;

            for (i, block) in table.blocks.iter().enumerate() {
                if remaining < block.row_count {
                    block_idx = i;
                    offset = remaining;
                    break;
                }
                remaining -= block.row_count;
                block_idx = i + 1;
            }

            if block_idx >= table.blocks.len() {
                continue;
            }

            let block = &table.blocks[block_idx];
            if offset >= block.row_count || block.deleted[offset] {
                continue;
            }

            // 旋转成行
            let mut values = smallvec::SmallVec::with_capacity(num_fields);
            for ci in 0..num_fields {
                let cv = if ci < block.columns.len() && offset < block.columns[ci].data.len() {
                    column_value_to_compact(&block.columns[ci].data[offset])
                } else {
                    CompactValue::Null
                };
                values.push(cv);
            }

            rows.push(Row {
                key: block.keys[offset],
                field_names: Arc::new(field_names.clone()),
                values,
            });
        }

        Some(rows)
    }
}

impl StorageBackend for PaxBackend {
    fn open(&self, path: &Path) -> PksResult<()> {
        // Phase 1: 加载所有 .pax 文件（基础快照）
        if path.exists() {
            let mut tables = self.tables.write().unwrap();
            if let Ok(entries) = std::fs::read_dir(path) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if p.extension().and_then(|e| e.to_str()) == Some("pax") {
                        if let Some(table_name) = p.file_stem().and_then(|s| s.to_str()) {
                            if let Some(entity) = crate::entity::get_entity(table_name) {
                                if let Ok(table) = PaxTable::load_from_file(&p, &entity) {
                                    tables.insert(table_name.to_string(), table);
                                }
                            }
                        }
                    }
                }
            }
        }

        // Phase 2: WAL 增量重放（恢复 .pax 快照之后的数据变更）
        let _tables_clone = self.tables.read().unwrap().keys().cloned().collect::<Vec<_>>();
        let _ = self.wal.wal_replay(|table, key, op| {
            let mut tables = self.tables.write().unwrap();
            if let Some(t) = tables.get_mut(table) {
                match op {
                    PaxWalOp::Insert(values) => {
                        t.insert_row(key, values.clone());
                    }
                    PaxWalOp::Update(updates) => {
                        t.update_row(key, updates);
                    }
                    PaxWalOp::Delete => {
                        t.delete_row(key);
                    }
                }
            }
        });

        Ok(())
    }

    fn create_table(&self, entity: &EntityDef) -> PksResult<()> {
        let mut tables = self.tables.write().unwrap();
        tables.insert(entity.table_name.clone(), PaxTable::new(entity));
        Ok(())
    }

    fn insert(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        // 写前 WAL
        let _ = self.wal.wal_append(table, key, PaxWalOp::Insert(values.clone()));
        let mut tables = self.tables.write().unwrap();
        let t = tables
            .get_mut(table)
            .ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        t.insert_row(key, values);
        Ok(())
    }

    fn insert_many(&self, table: &str, rows: &[(i64, HashMap<String, Value>)]) -> PksResult<()> {
        let mut tables = self.tables.write().unwrap();
        let t = tables
            .get_mut(table)
            .ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        for (key, values) in rows {
            t.insert_row(*key, values.clone());
        }
        Ok(())
    }

    fn insert_binary(&self, table: &str, key: i64, values: &[CompactValue]) -> PksResult<()> {
        let mut tables = self.tables.write().unwrap();
        let t = tables
            .get_mut(table)
            .ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        
        // Zero JSON path: CompactValue → ColumnValue directly
        t.insert_compact_row(key, values);
        Ok(())
    }

    fn get_raw(&self, table: &str, key: i64) -> PksResult<Option<Arc<Vec<u8>>>> {
        let tables = self.tables.read().unwrap();
        let t = tables
            .get(table)
            .ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        
        if let Some(row) = t.get(key) {
            // 将 CompactValue 序列化为二进制
            let mut buf = Vec::with_capacity(row.values.len() * 16);
            for val in row.values.iter() {
                crate::storage::binary_codec::encode_value_to_bytes(val, &mut buf);
            }
            Ok(Some(Arc::new(buf)))
        } else {
            Ok(None)
        }
    }

    /// 优化的 get 实现：直接读取，不走默认的 get_raw 路径
    fn get(&self, table: &str, key: i64) -> PksResult<Option<Arc<Row>>> {
        let tables = self.tables.read().unwrap();
        let t = tables
            .get(table)
            .ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        Ok(t.get(key).map(Arc::new))
    }

    fn update_binary(&self, table: &str, key: i64, updates: &[CompactValue]) -> PksResult<()> {
        let _ = self.wal.wal_append(table, key, PaxWalOp::Update(HashMap::new()));
        let mut tables = self.tables.write().unwrap();
        let t = tables
            .get_mut(table)
            .ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        
        // 获取字段名列表
        let field_names = crate::entity::get_entity(table)
            .map(|e| e.fields.iter().map(|f| f.name.clone()).collect::<Vec<_>>())
            .unwrap_or_default();
        
        // 构建更新 HashMap
        let mut values = HashMap::new();
        for (i, val) in updates.iter().enumerate() {
            if i < field_names.len() {
                values.insert(field_names[i].clone(), val.to_json_value());
            }
        }
        
        t.update_row(key, &values);
        Ok(())
    }

    fn update(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        // 写前 WAL
        let _ = self.wal.wal_append(table, key, PaxWalOp::Update(values.clone()));
        let mut tables = self.tables.write().unwrap();
        let t = tables
            .get_mut(table)
            .ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        t.update_row(key, &values);
        Ok(())
    }

    fn update_atomic(
        &self,
        table: &str,
        key: i64,
        atomic_data: &HashMap<String, Value>,
    ) -> PksResult<()> {
        let mut tables = self.tables.write().unwrap();
        let t = tables
            .get_mut(table)
            .ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;

        // 先刷新缓冲区
        t.flush_buffer();

        // 读取当前值
        if let Some(&(block_idx, offset)) = t.key_index.get(&key) {
            if let Some(block) = t.blocks.get_mut(block_idx) {
                if offset < block.row_count && !block.deleted[offset] {
                    // 应用原子操作（如 increment）
                    for (field_name, op_value) in atomic_data {
                        if let Some(&col_idx) = t.field_index.get(field_name) {
                            if col_idx < block.columns.len()
                                && offset < block.columns[col_idx].data.len()
                            {
                                let current = &block.columns[col_idx].data[offset];
                                let new_cv = apply_atomic_op(current, op_value);
                                block.columns[col_idx].data[offset] = new_cv;
                                block.columns[col_idx].null_bitmap[offset] = false;
                                block.columns[col_idx].zone_map =
                                    Some(compute_zone_map(&block.columns[col_idx].data));
                            }
                        }
                    }
                }
            }
        }

        Ok(())
    }

    fn delete_binary(&self, table: &str, key: i64) -> PksResult<()> {
        // 写前 WAL
        let _ = self.wal.wal_append(table, key, PaxWalOp::Delete);
        let mut tables = self.tables.write().unwrap();
        let t = tables
            .get_mut(table)
            .ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        t.delete_row(key);
        Ok(())
    }

    /// 优化的 scan 实现：直接扫描，不走默认的 scan_raw 路径
    fn scan(&self, table: &str) -> PksResult<Vec<Row>> {
        // 先尝试提升 Warm 块
        self.promote_warm_blocks(table);
        let tables = self.tables.read().unwrap();
        let t = tables
            .get(table)
            .ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        Ok(t.scan_all())
    }

    fn scan_projected(&self, table: &str, fields: &[String]) -> PksResult<Vec<Row>> {
        self.promote_warm_blocks(table);
        let tables = self.tables.read().unwrap();
        let t = tables
            .get(table)
            .ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        Ok(t.scan_projected(fields))
    }

    fn scan_filtered(&self, table: &str, filters: &HashMap<String, Value>) -> PksResult<Vec<Row>> {
        self.promote_warm_blocks(table);
        let tables = self.tables.read().unwrap();
        let t = tables
            .get(table)
            .ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;

        // 尝试 GPU 加速扫描过滤（大数据量自动启用）
        if let Some(gpu_rows) = self.gpu_scan_filtered(t, filters) {
            return Ok(gpu_rows);
        }

        // CPU 回退
        Ok(t.scan_filtered(filters))
    }

    fn scan_raw(&self, table: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
        // PAX 的 scan_raw：将行序列化为二进制字节（零 JSON 转换）
        let tables = self.tables.read().unwrap();
        let t = tables
            .get(table)
            .ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        let rows = t.scan_all();
        Ok(rows
            .into_iter()
            .map(|row| {
                let key = row.key;
                let mut buf = Vec::with_capacity(row.values.len() * 16);
                for val in row.values.iter() {
                    crate::storage::binary_codec::encode_value_to_bytes(val, &mut buf);
                }
                (key, buf)
            })
            .collect())
    }

    fn scan_range(&self, table: &str, start: i64, end: i64) -> PksResult<Vec<Row>> {
        let tables = self.tables.read().unwrap();
        let t = tables
            .get(table)
            .ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        let all = t.scan_all();
        Ok(all
            .into_iter()
            .filter(|r| r.key >= start && r.key <= end)
            .collect())
    }

    fn count(&self, table: &str) -> PksResult<u64> {
        let tables = self.tables.read().unwrap();
        let t = tables
            .get(table)
            .ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        // 刷新缓冲区以获得准确计数
        // 注意：这里需要可变借用，但 count 是不可变的
        // 返回已旋转的行数 + 缓冲区行数
        let rotated: usize = t
            .blocks
            .iter()
            .map(|b| b.row_count - b.deleted.iter().filter(|&&d| d).count())
            .sum();
        Ok((rotated + t.buffer.len()) as u64)
    }

    fn flush(&self) -> PksResult<()> {
        let mut tables = self.tables.write().unwrap();
        for (_, t) in tables.iter_mut() {
            t.flush_buffer();
        }
        Ok(())
    }

    fn begin(&self, txn_id: &str) -> PksResult<Transaction> {
        Ok(Transaction {
            txn_id: txn_id.to_string(),
            status: crate::storage::pks_backend::TransactionStatus::Active,
            snapshot: HashMap::new(),
        })
    }

    fn commit(&self, _txn_id: &str) -> PksResult<()> {
        Ok(())
    }

    fn rollback(&self, _txn_id: &str) -> PksResult<()> {
        Ok(())
    }
}

// ========================================================================
// 辅助函数
// ========================================================================

/// CompactValue → ColumnValue (zero JSON, binary path)
fn compact_to_column_value(cv: &CompactValue) -> ColumnValue {
    match cv {
        CompactValue::Null => ColumnValue::Null,
        CompactValue::Bool(b) => ColumnValue::Bool(*b),
        CompactValue::I64(i) => ColumnValue::Int64(*i),
        CompactValue::U64(u) => ColumnValue::Int64(*u as i64),
        CompactValue::F64(f) => ColumnValue::Float64(*f),
        CompactValue::SmallStr(s) => ColumnValue::String(s.as_str().to_string()),
        CompactValue::String(s) => ColumnValue::String(s.clone()),
        CompactValue::Json(v) => json_to_column_value(v),
    }
}

/// serde_json::Value → ColumnValue (interface layer only)
fn json_to_column_value(v: &Value) -> ColumnValue {
    match v {
        Value::Null => ColumnValue::Null,
        Value::Bool(b) => ColumnValue::Bool(*b),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                ColumnValue::Int64(i)
            } else if let Some(f) = n.as_f64() {
                ColumnValue::Float64(f)
            } else {
                ColumnValue::Null
            }
        }
        Value::String(s) => ColumnValue::String(s.clone()),
        _ => ColumnValue::String(serde_json::to_string(v).unwrap_or_default()),
    }
}

/// ColumnValue → CompactValue
fn column_value_to_compact(cv: &ColumnValue) -> CompactValue {
    match cv {
        ColumnValue::Null => CompactValue::Null,
        ColumnValue::Bool(b) => CompactValue::Bool(*b),
        ColumnValue::Int64(i) => CompactValue::I64(*i),
        ColumnValue::Float64(f) => CompactValue::F64(*f),
        ColumnValue::String(s) => {
            if let Some(ss) = SmallStr::new(s) {
                CompactValue::SmallStr(ss)
            } else {
                CompactValue::String(s.clone())
            }
        }
    }
}

/// ColumnValue → serde_json::Value
#[allow(dead_code)]
fn column_value_to_json(cv: &ColumnValue) -> Value {
    match cv {
        ColumnValue::Null => Value::Null,
        ColumnValue::Bool(b) => Value::Bool(*b),
        ColumnValue::Int64(i) => serde_json::json!(i),
        ColumnValue::Float64(f) => serde_json::json!(f),
        ColumnValue::String(s) => Value::String(s.clone()),
    }
}

/// HashMap<String, Value> → Row
fn values_to_row(key: i64, values: &HashMap<String, Value>, field_names: &[String]) -> Row {
    let mut row_values = smallvec::smallvec![];
    for fname in field_names {
        let cv = match values.get(fname) {
            Some(v) => CompactValue::from_json_value(v.clone()),
            None => CompactValue::Null,
        };
        row_values.push(cv);
    }
    Row {
        key,
        field_names: Arc::new(field_names.to_vec()),
        values: row_values,
    }
}

/// 计算列的 zone_map
pub(crate) fn compute_zone_map(data: &[ColumnValue]) -> ZoneMap {
    let mut min: Option<ColumnValue> = None;
    let mut max: Option<ColumnValue> = None;
    let mut null_count = 0;
    let mut seen = std::collections::HashSet::new();

    for v in data {
        if v.is_null() {
            null_count += 1;
            continue;
        }

        seen.insert(format!("{:?}", v));

        // 用 take 避免借用冲突
        let cur_min = min.take();
        let cur_max = max.take();

        match (cur_min, cur_max, v) {
            (None, None, _) => {
                min = Some(v.clone());
                max = Some(v.clone());
            }
            (
                Some(ColumnValue::Int64(m)),
                Some(ColumnValue::Int64(mx)),
                ColumnValue::Int64(val),
            ) => {
                min = Some(ColumnValue::Int64(m.min(*val)));
                max = Some(ColumnValue::Int64(mx.max(*val)));
            }
            (
                Some(ColumnValue::Float64(m)),
                Some(ColumnValue::Float64(mx)),
                ColumnValue::Float64(val),
            ) => {
                min = Some(ColumnValue::Float64(m.min(*val)));
                max = Some(ColumnValue::Float64(mx.max(*val)));
            }
            (
                Some(ColumnValue::String(m)),
                Some(ColumnValue::String(mx)),
                ColumnValue::String(val),
            ) => {
                min = Some(if val.as_str() < m.as_str() {
                    v.clone()
                } else {
                    ColumnValue::String(m)
                });
                max = Some(if val.as_str() > mx.as_str() {
                    v.clone()
                } else {
                    ColumnValue::String(mx)
                });
            }
            (prev_min, prev_max, _) => {
                // 类型不匹配，保留原值
                min = prev_min;
                max = prev_max;
            }
        }
    }

    ZoneMap {
        min: min.unwrap_or(ColumnValue::Null),
        max: max.unwrap_or(ColumnValue::Null),
        null_count,
        distinct_count: seen.len(),
    }
}

/// 块级 zone_map 裁剪：检查过滤条件是否可能在此块中匹配
fn block_may_match(
    block: &PaxBlock,
    filters: &HashMap<String, Value>,
    field_index: &HashMap<String, usize>,
) -> bool {
    for (field_name, filter_value) in filters {
        if let Some(&col_idx) = field_index.get(field_name) {
            if col_idx < block.columns.len() {
                if let Some(ref zm) = block.columns[col_idx].zone_map {
                    let cv = json_to_column_value(filter_value);
                    if !zm.may_contain(&cv) {
                        return false; // zone_map 确认不匹配，跳过整个块
                    }
                }
            }
        }
    }
    true
}

// ── SIMD 向量化过滤 ────────────────────────────────────────────────────
//
// 对 Int64 列使用 SSE2 并行比较，每次处理 2 个 i64。
// 条件编译：x86_64 用 SIMD，其他平台用标量回退。

/// SIMD 向量化 Int64 等值过滤 — 一次比较 2 个 i64，返回匹配 offset
#[cfg(target_arch = "x86_64")]
fn simd_filter_i64_eq(column: &[ColumnValue], target: i64) -> Vec<usize> {
    #[cfg(target_arch = "x86_64")]
    use std::arch::x86_64::*;

    let mut matches = Vec::new();
    let len = column.len();
    let target_vec = unsafe { _mm_set1_epi64x(target) };
    let mut i = 0;

    unsafe {
        while i + 2 <= len {
            let mut buf = [0i64; 2];
            for j in 0..2 {
                buf[j] = match column[i + j] {
                    ColumnValue::Int64(v) => v,
                    _ => i64::MIN,
                };
            }
            let vals = _mm_loadu_si128(buf.as_ptr() as *const _);
            let cmp = _mm_cmpeq_epi64(vals, target_vec);
            let mask = _mm_movemask_epi8(cmp) as u32;
            if mask & 0xFF != 0 {
                matches.push(i);
            }
            if mask & 0xFF00 != 0 {
                matches.push(i + 1);
            }
            i += 2;
        }
    }

    // 标量尾部
    while i < len {
        if let ColumnValue::Int64(v) = column[i] {
            if v == target {
                matches.push(i);
            }
        }
        i += 1;
    }
    matches
}

/// 标量回退（非 x86_64 平台）
#[cfg(not(target_arch = "x86_64"))]
fn simd_filter_i64_eq(column: &[ColumnValue], target: i64) -> Vec<usize> {
    column
        .iter()
        .enumerate()
        .filter_map(|(i, v)| {
            if *v == ColumnValue::Int64(target) {
                Some(i)
            } else {
                None
            }
        })
        .collect()
}

/// 从 filters 中提取 key 范围条件 ($gt, $gte, $lt, $lte)
fn extract_key_range(filters: &HashMap<String, Value>) -> (Option<i64>, Option<i64>) {
    let mut low: Option<i64> = None;
    let mut high: Option<i64> = None;

    for (name, val) in filters {
        if name == "_id" || name == "id" || name == "key" {
            match val {
                Value::Number(n) => {
                    if let Some(v) = n.as_i64() {
                        low = Some(v);
                        high = Some(v);
                    }
                }
                Value::Object(obj) => {
                    for (op, v) in obj {
                        if let Some(n) = v.as_i64() {
                            match op.as_str() {
                                "$gt" => low = Some(low.map_or(n + 1, |l| l.max(n + 1))),
                                "$gte" => low = Some(low.map_or(n, |l| l.max(n))),
                                "$lt" => high = Some(high.map_or(n - 1, |h| h.min(n - 1))),
                                "$lte" => high = Some(high.map_or(n, |h| h.min(n))),
                                _ => {}
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    (low, high)
}

/// ColumnValue → f64（用于 GPU 扫描过滤）
fn column_value_to_f64(cv: &ColumnValue) -> f64 {
    match cv {
        ColumnValue::Null => 0.0,
        ColumnValue::Bool(b) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        ColumnValue::Int64(i) => *i as f64,
        ColumnValue::Float64(f) => *f,
        ColumnValue::String(s) => {
            // 字符串编码为 hash 值
            let mut hash: u64 = 0;
            for byte in s.bytes() {
                hash = hash.wrapping_mul(31).wrapping_add(byte as u64);
            }
            hash as f64
        }
    }
}

/// 解析 JSON 过滤条件为 FilterOp
fn parse_filter_op(val: &Value) -> Option<FilterOp> {
    match val {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(FilterOp::Eq(FilterValue::Int(i)))
            } else if let Some(f) = n.as_f64() {
                Some(FilterOp::Eq(FilterValue::Float(f)))
            } else {
                None
            }
        }
        Value::String(s) => Some(FilterOp::Eq(FilterValue::Str(s.clone()))),
        Value::Object(obj) => {
            // 解析 $gt, $gte, $lt, $lte, $ne, $in, $range
            if let Some(v) = obj.get("$gt") {
                number_to_filter_value(v).map(FilterOp::Gt)
            } else if let Some(v) = obj.get("$gte") {
                number_to_filter_value(v).map(FilterOp::Ge)
            } else if let Some(v) = obj.get("$lt") {
                number_to_filter_value(v).map(FilterOp::Lt)
            } else if let Some(v) = obj.get("$lte") {
                number_to_filter_value(v).map(FilterOp::Le)
            } else if let Some(v) = obj.get("$ne") {
                number_to_filter_value(v).map(FilterOp::Ne)
            } else if let Some(Value::Array(arr)) = obj.get("$in") {
                let values: Vec<FilterValue> =
                    arr.iter().filter_map(number_to_filter_value).collect();
                if values.is_empty() {
                    None
                } else {
                    Some(FilterOp::In(values))
                }
            } else {
                None
            }
        }
        _ => None,
    }
}

fn number_to_filter_value(v: &Value) -> Option<FilterValue> {
    match v {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(FilterValue::Int(i))
            } else if let Some(f) = n.as_f64() {
                Some(FilterValue::Float(f))
            } else {
                None
            }
        }
        Value::String(s) => Some(FilterValue::Str(s.clone())),
        _ => None,
    }
}

/// 行级过滤
fn row_matches_filters(row: &Row, filters: &HashMap<String, Value>) -> bool {
    for (field_name, filter_value) in filters {
        if let Some(cv) = row.get(field_name) {
            if !cv.eq_json(filter_value) {
                return false;
            }
        }
    }
    true
}

/// 原子操作（如 increment）
fn apply_atomic_op(current: &ColumnValue, op: &Value) -> ColumnValue {
    match (current, op) {
        (ColumnValue::Int64(cur), Value::Number(n)) => {
            if let Some(delta) = n.as_i64() {
                ColumnValue::Int64(cur + delta)
            } else {
                json_to_column_value(op)
            }
        }
        (ColumnValue::Float64(cur), Value::Number(n)) => {
            if let Some(delta) = n.as_f64() {
                ColumnValue::Float64(cur + delta)
            } else {
                json_to_column_value(op)
            }
        }
        _ => json_to_column_value(op),
    }
}

// ========================================================================
// PAX 持久化 — 直接二进制 + mmap 零拷贝读取
// ========================================================================

use memmap2::Mmap;
use std::fs::File;
use std::io::{self, BufWriter, Read as IoRead, Write as IoWrite};
use std::mem;

const PAX_MAGIC: &[u8; 4] = b"PAX1";
const PAX_VERSION: u32 = 1;

/// PAX 文件头 (32 bytes)
#[derive(Copy, Clone)]
#[repr(C, packed)]
struct PaxFileHeader {
    magic: [u8; 4],
    version: u32,
    num_blocks: u32,
    num_columns: u32,
    block_size: u32,
    reserved: [u8; 12],
}

/// ColumnValue 标签
const CV_NULL: u8 = 0;
const CV_INT64: u8 = 1;
const CV_FLOAT64: u8 = 2;
const CV_STRING: u8 = 3;
const CV_BOOL: u8 = 4;

impl PaxTable {
    /// 将整个表 flush 到 .pax 文件
    fn flush_to_file(&mut self, path: &Path, field_names: &[String]) -> io::Result<()> {
        if !self.buffer.is_empty() {
            self.flush_buffer();
        }
        if !self.buffer_compact.is_empty() {
            self.flush_buffer_compact();
        }

        // 确保所有 evicted 块都恢复（数据完整才能写入）
        for block_idx in 0..self.blocks.len() {
            if self.blocks.get(block_idx).map_or(false, |b| b.evicted) {
                self.ensure_block_hot(block_idx);
            }
        }

        let file = File::create(path)?;
        let mut w = BufWriter::new(file);

        let header = PaxFileHeader {
            magic: *PAX_MAGIC,
            version: PAX_VERSION,
            num_blocks: self.blocks.len() as u32,
            num_columns: field_names.len() as u32,
            block_size: BLOCK_SIZE as u32,
            reserved: [0u8; 12],
        };
        let header_bytes = unsafe {
            std::slice::from_raw_parts(
                &header as *const _ as *const u8,
                mem::size_of::<PaxFileHeader>(),
            )
        };
        w.write_all(header_bytes)?;

        for name in field_names {
            let nb = name.as_bytes();
            w.write_all(&(nb.len() as u32).to_le_bytes())?;
            w.write_all(nb)?;
        }

        for block in &self.blocks {
            write_pax_block(&mut w, block)?;
        }

        w.flush()?;
        Ok(())
    }

    /// 从 .pax 文件加载表
    #[allow(dead_code)]
    fn load_from_file(path: &Path, entity: &EntityDef) -> io::Result<Self> {
        let file = File::open(path)?;
        let mmap = unsafe { Mmap::map(&file)? };
        let data = &mmap[..];
        let mut pos = 0;

        // 读 header（直接从 mmap 切片读，零拷贝）
        let hdr_size = mem::size_of::<PaxFileHeader>();
        if data.len() < hdr_size {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "PAX file too small",
            ));
        }
        let header = unsafe { *(data.as_ptr() as *const PaxFileHeader) };
        pos += hdr_size;

        if &header.magic != PAX_MAGIC {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid PAX magic",
            ));
        }
        if header.version != PAX_VERSION {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Unsupported PAX version",
            ));
        }

        let field_names: Vec<String> = entity.fields.iter().map(|f| f.name.clone()).collect();
        let field_index: HashMap<String, usize> = field_names
            .iter()
            .enumerate()
            .map(|(i, name)| (name.clone(), i))
            .collect();

        let mut table = PaxTable {
            field_names,
            field_index,
            blocks: Vec::with_capacity(header.num_blocks as usize),
            buffer: Vec::with_capacity(BLOCK_SIZE),
            buffer_compact: Vec::with_capacity(BLOCK_SIZE),
            key_index: HashMap::new(),
            total_rows: 0,
            aeris: AerisFilter::new(),
            dirty: DirtyBitmap::new(header.num_columns as usize),
            block_dirty: BlockDirtyMap::new(),
            tiered: TieredStore::with_default(),
        };

        // 从 mmap 切片直接解析每个 block（零拷贝读取）
        for _ in 0..header.num_blocks {
            let (block, new_pos) =
                read_pax_block_from_slice(&data[pos..], header.num_columns as usize)?;
            pos += new_pos;
            let block_idx = table.blocks.len();

            for (offset, &key) in block.keys.iter().enumerate() {
                table.key_index.insert(key, (block_idx, offset));
            }

            if let (Some(&min_key), Some(&max_key)) = (block.keys.first(), block.keys.last()) {
                table
                    .aeris
                    .add_block(min_key.min(max_key), min_key.max(max_key));
            }

            table.total_rows += block.row_count;
            table.blocks.push(block);
        }

        Ok(table)
    }
}

/// 写一个 PaxBlock 到文件
fn write_pax_block(w: &mut BufWriter<File>, block: &PaxBlock) -> io::Result<()> {
    w.write_all(&(block.row_count as u32).to_le_bytes())?;
    for &key in &block.keys {
        w.write_all(&key.to_le_bytes())?;
    }
    for &d in &block.deleted {
        w.write_all(&[d as u8])?;
    }
    for col in &block.columns {
        write_column_block(w, col)?;
    }
    Ok(())
}

/// LZ4 列压缩阈值（字节）— 低于此值不压缩
const LZ4_COMPRESS_THRESHOLD: usize = 512;
/// 压缩最小收益比 — 压缩后 > 此比例则保留原始数据
const LZ4_MIN_RATIO: f64 = 0.85;

fn write_column_block(w: &mut BufWriter<File>, col: &ColumnBlock) -> io::Result<()> {
    // 先序列化列数据到临时 buffer
    let mut raw_col = Vec::new();
    raw_col.extend_from_slice(&(col.data.len() as u32).to_le_bytes());

    let enc_tag: u32 = match &col.encoding {
        crate::storage::columnar_store::Encoding::Plain => 0,
        crate::storage::columnar_store::Encoding::BitPacked { .. } => 1,
        crate::storage::columnar_store::Encoding::RLE { .. } => 2,
        crate::storage::columnar_store::Encoding::Dictionary { .. } => 3,
    };
    raw_col.extend_from_slice(&enc_tag.to_le_bytes());

    // 临时 buffer 写列值
    let mut cv_buf: Vec<u8> = Vec::with_capacity(col.data.len() * 12);
    for cv in &col.data {
        write_cv_to_vec(&mut cv_buf, cv);
    }
    raw_col.extend_from_slice(&cv_buf);

    for &b in &col.null_bitmap {
        raw_col.push(b as u8);
    }

    match &col.zone_map {
        Some(zm) => {
            raw_col.push(1u8);
            write_cv_to_vec(&mut raw_col, &zm.min);
            write_cv_to_vec(&mut raw_col, &zm.max);
            raw_col.extend_from_slice(&(zm.null_count as u64).to_le_bytes());
            raw_col.extend_from_slice(&(zm.distinct_count as u64).to_le_bytes());
        }
        None => {
            raw_col.push(0u8);
        }
    }

    // 尝试 LZ4 压缩
    if raw_col.len() >= LZ4_COMPRESS_THRESHOLD {
        let compressed = lz4_flex::compress(&raw_col);
        let ratio = compressed.len() as f64 / raw_col.len() as f64;
        if ratio < LZ4_MIN_RATIO {
            // 压缩有效：写 enc_tag=4(LZ4) + 原始长度 + 压缩数据
            w.write_all(&4u32.to_le_bytes())?; // enc_tag = LZ4
            w.write_all(&(raw_col.len() as u32).to_le_bytes())?; // 解压大小
            w.write_all(&(compressed.len() as u32).to_le_bytes())?; // 压缩大小
            w.write_all(&compressed)?;
            return Ok(());
        }
    }

    // 未压缩：直接写原始数据
    w.write_all(&raw_col)?;
    Ok(())
}

/// 写 ColumnValue 到 Vec<u8>
fn write_cv_to_vec(buf: &mut Vec<u8>, cv: &ColumnValue) {
    match cv {
        ColumnValue::Null => buf.push(CV_NULL),
        ColumnValue::Int64(v) => {
            buf.push(CV_INT64);
            buf.extend_from_slice(&v.to_le_bytes());
        }
        ColumnValue::Float64(v) => {
            buf.push(CV_FLOAT64);
            buf.extend_from_slice(&v.to_le_bytes());
        }
        ColumnValue::String(s) => {
            buf.push(CV_STRING);
            let sb = s.as_bytes();
            buf.extend_from_slice(&(sb.len() as u32).to_le_bytes());
            buf.extend_from_slice(sb);
        }
        ColumnValue::Bool(b) => {
            buf.push(CV_BOOL);
            buf.push(*b as u8);
        }
    }
}

fn write_cv(w: &mut BufWriter<File>, cv: &ColumnValue) -> io::Result<()> {
    match cv {
        ColumnValue::Null => w.write_all(&[CV_NULL]),
        ColumnValue::Int64(v) => {
            w.write_all(&[CV_INT64])?;
            w.write_all(&v.to_le_bytes())
        }
        ColumnValue::Float64(v) => {
            w.write_all(&[CV_FLOAT64])?;
            w.write_all(&v.to_le_bytes())
        }
        ColumnValue::String(s) => {
            w.write_all(&[CV_STRING])?;
            let sb = s.as_bytes();
            w.write_all(&(sb.len() as u32).to_le_bytes())?;
            w.write_all(sb)
        }
        ColumnValue::Bool(b) => {
            w.write_all(&[CV_BOOL])?;
            w.write_all(&[*b as u8])
        }
    }
}

/// 从文件读一个 PaxBlock
#[allow(dead_code)]
fn read_pax_block(r: &mut File, num_columns: usize) -> io::Result<PaxBlock> {
    let mut buf4 = [0u8; 4];
    r.read_exact(&mut buf4)?;
    let row_count = u32::from_le_bytes(buf4) as usize;

    let mut keys = Vec::with_capacity(row_count);
    let mut buf8 = [0u8; 8];
    for _ in 0..row_count {
        r.read_exact(&mut buf8)?;
        keys.push(i64::from_le_bytes(buf8));
    }

    let mut deleted = vec![false; row_count];
    let mut buf1 = [0u8; 1];
    for i in 0..row_count {
        r.read_exact(&mut buf1)?;
        deleted[i] = buf1[0] != 0;
    }

    let mut columns = Vec::with_capacity(num_columns);
    for _ in 0..num_columns {
        columns.push(read_column_block(r)?);
    }

    Ok(PaxBlock {
        keys,
        columns,
        deleted,
        row_count,
        bloom: None,
        evicted: false,
    })
}

#[allow(dead_code)]
fn read_column_block(r: &mut File) -> io::Result<ColumnBlock> {
    let mut buf4 = [0u8; 4];
    let mut buf1 = [0u8; 1];
    let mut buf8 = [0u8; 8];

    r.read_exact(&mut buf4)?;
    let data_count = u32::from_le_bytes(buf4) as usize;

    r.read_exact(&mut buf4)?;
    let _encoding = u32::from_le_bytes(buf4);

    let mut data = Vec::with_capacity(data_count);
    for _ in 0..data_count {
        data.push(read_cv(r)?);
    }

    let mut null_bitmap = vec![false; data_count];
    for i in 0..data_count {
        r.read_exact(&mut buf1)?;
        null_bitmap[i] = buf1[0] != 0;
    }

    r.read_exact(&mut buf1)?;
    let zone_map = if buf1[0] == 1 {
        let min = read_cv(r)?;
        let max = read_cv(r)?;
        r.read_exact(&mut buf8)?;
        let null_count = u64::from_le_bytes(buf8) as usize;
        r.read_exact(&mut buf8)?;
        let distinct_count = u64::from_le_bytes(buf8) as usize;
        Some(ZoneMap {
            min,
            max,
            null_count,
            distinct_count,
        })
    } else {
        None
    };

    Ok(ColumnBlock {
        data,
        null_bitmap,
        zone_map,
        encoding: crate::storage::columnar_store::Encoding::Plain,
        row_count: data_count,
    })
}

#[allow(dead_code)]
fn read_cv(r: &mut File) -> io::Result<ColumnValue> {
    let mut buf1 = [0u8; 1];
    let mut buf4 = [0u8; 4];
    let mut buf8 = [0u8; 8];
    r.read_exact(&mut buf1)?;
    match buf1[0] {
        CV_NULL => Ok(ColumnValue::Null),
        CV_INT64 => {
            r.read_exact(&mut buf8)?;
            Ok(ColumnValue::Int64(i64::from_le_bytes(buf8)))
        }
        CV_FLOAT64 => {
            r.read_exact(&mut buf8)?;
            Ok(ColumnValue::Float64(f64::from_le_bytes(buf8)))
        }
        CV_STRING => {
            r.read_exact(&mut buf4)?;
            let slen = u32::from_le_bytes(buf4) as usize;
            let mut sbytes = vec![0u8; slen];
            r.read_exact(&mut sbytes)?;
            Ok(ColumnValue::String(
                String::from_utf8(sbytes).map_err(io::Error::other)?,
            ))
        }
        CV_BOOL => {
            r.read_exact(&mut buf1)?;
            Ok(ColumnValue::Bool(buf1[0] != 0))
        }
        _ => Ok(ColumnValue::Null),
    }
}

// ── mmap slice 解析函数（零拷贝读取） ────────────────────────────────

/// 从字节切片解析 PaxBlock，返回 (block, consumed_bytes)
#[allow(dead_code)]
fn read_pax_block_from_slice(data: &[u8], num_columns: usize) -> io::Result<(PaxBlock, usize)> {
    let mut pos = 0;

    // row_count: u32
    if data.len() < 4 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "block too small",
        ));
    }
    let row_count = u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as usize;
    pos += 4;

    // keys: i64 × row_count
    let keys_size = row_count * 8;
    if data.len() < pos + keys_size {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "keys truncated"));
    }
    let mut keys = Vec::with_capacity(row_count);
    for i in 0..row_count {
        let off = pos + i * 8;
        keys.push(i64::from_le_bytes([
            data[off],
            data[off + 1],
            data[off + 2],
            data[off + 3],
            data[off + 4],
            data[off + 5],
            data[off + 6],
            data[off + 7],
        ]));
    }
    pos += keys_size;

    // deleted: u8 × row_count
    if data.len() < pos + row_count {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "deleted truncated",
        ));
    }
    let deleted: Vec<bool> = (0..row_count).map(|i| data[pos + i] != 0).collect();
    pos += row_count;

    // columns
    let mut columns = Vec::with_capacity(num_columns);
    for _ in 0..num_columns {
        let (col, consumed) = read_column_block_from_slice(&data[pos..])?;
        pos += consumed;
        columns.push(col);
    }

    Ok((
        PaxBlock {
            keys,
            columns,
            deleted,
            row_count,
            bloom: None,
            evicted: false,
        },
        pos,
    ))
}

/// 从字节切片解析 ColumnBlock，返回 (column_block, consumed_bytes)
/// 支持 LZ4 压缩列 (enc_tag=4) 和未压缩列 (enc_tag=0-3)
#[allow(dead_code)]
fn read_column_block_from_slice(data: &[u8]) -> io::Result<(ColumnBlock, usize)> {
    let mut pos = 0;

    // data_count: u32
    let data_count = u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as usize;
    pos += 4;

    // encoding: u32
    let enc_tag = u32::from_le_bytes([data[4], data[5], data[6], data[7]]);
    pos += 4;

    // LZ4 压缩列
    if enc_tag == 4 {
        // 解压大小
        let raw_size = u32::from_le_bytes([data[pos], data[pos+1], data[pos+2], data[pos+3]]) as usize;
        pos += 4;
        // 压缩大小
        let compressed_size = u32::from_le_bytes([data[pos], data[pos+1], data[pos+2], data[pos+3]]) as usize;
        pos += 4;
        // 压缩数据
        let compressed = &data[pos..pos + compressed_size];
        pos += compressed_size;

        // LZ4 解压
        let raw = lz4_flex::decompress(compressed, raw_size)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

        // 从解压后的数据解析列（递归调用，但 enc_tag 已经被消费了）
        return parse_uncompressed_column(&raw, data_count);
    }

    // 未压缩列：直接解析
    parse_uncompressed_column_from_pos(data, data_count, &mut pos).map(|col| (col, pos))
}

/// 从已解压的字节切片解析列
fn parse_uncompressed_column(raw: &[u8], data_count: usize) -> io::Result<(ColumnBlock, usize)> {
    let mut pos = 0;

    // ColumnValue × data_count
    let mut col_data = Vec::with_capacity(data_count);
    for _ in 0..data_count {
        let (cv, consumed) = read_cv_from_slice(&raw[pos..])?;
        pos += consumed;
        col_data.push(cv);
    }

    // null_bitmap: u8 × data_count
    let null_bitmap: Vec<bool> = (0..data_count).map(|i| raw[pos + i] != 0).collect();
    pos += data_count;

    // zone_map: u8 flag + optional data
    let has_zm = raw[pos] != 0;
    pos += 1;
    let zone_map = if has_zm {
        let (min, c1) = read_cv_from_slice(&raw[pos..])?;
        pos += c1;
        let (max, c2) = read_cv_from_slice(&raw[pos..])?;
        pos += c2;
        let null_count = u64::from_le_bytes(raw[pos..pos + 8].try_into().unwrap()) as usize;
        pos += 8;
        let distinct_count = u64::from_le_bytes(raw[pos..pos + 8].try_into().unwrap()) as usize;
        pos += 8;
        Some(ZoneMap {
            min,
            max,
            null_count,
            distinct_count,
        })
    } else {
        None
    };

    Ok((
        ColumnBlock {
            data: col_data,
            null_bitmap,
            zone_map,
            encoding: crate::storage::columnar_store::Encoding::Plain,
            row_count: data_count,
        },
        pos,
    ))
}

/// 从原始位置解析未压缩列（用于非压缩路径）
fn parse_uncompressed_column_from_pos(data: &[u8], data_count: usize, pos: &mut usize) -> io::Result<ColumnBlock> {
    let mut col_data = Vec::with_capacity(data_count);
    for _ in 0..data_count {
        let (cv, consumed) = read_cv_from_slice(&data[*pos..])?;
        *pos += consumed;
        col_data.push(cv);
    }

    let null_bitmap: Vec<bool> = (0..data_count).map(|i| data[*pos + i] != 0).collect();
    *pos += data_count;

    let has_zm = data[*pos] != 0;
    *pos += 1;
    let zone_map = if has_zm {
        let (min, c1) = read_cv_from_slice(&data[*pos..])?;
        *pos += c1;
        let (max, c2) = read_cv_from_slice(&data[*pos..])?;
        *pos += c2;
        let null_count = u64::from_le_bytes(data[*pos..*pos + 8].try_into().unwrap()) as usize;
        *pos += 8;
        let distinct_count = u64::from_le_bytes(data[*pos..*pos + 8].try_into().unwrap()) as usize;
        *pos += 8;
        Some(ZoneMap {
            min,
            max,
            null_count,
            distinct_count,
        })
    } else {
        None
    };

    Ok(ColumnBlock {
        data: col_data,
        null_bitmap,
        zone_map,
        encoding: crate::storage::columnar_store::Encoding::Plain,
        row_count: data_count,
    })
}

/// 从字节切片解析 ColumnValue，返回 (cv, consumed_bytes)
#[allow(dead_code)]
fn read_cv_from_slice(data: &[u8]) -> io::Result<(ColumnValue, usize)> {
    match data[0] {
        CV_NULL => Ok((ColumnValue::Null, 1)),
        CV_INT64 => {
            let v = i64::from_le_bytes(data[1..9].try_into().unwrap());
            Ok((ColumnValue::Int64(v), 9))
        }
        CV_FLOAT64 => {
            let v = f64::from_le_bytes(data[1..9].try_into().unwrap());
            Ok((ColumnValue::Float64(v), 9))
        }
        CV_STRING => {
            let slen = u32::from_le_bytes(data[1..5].try_into().unwrap()) as usize;
            let s = String::from_utf8(data[5..5 + slen].to_vec()).map_err(io::Error::other)?;
            Ok((ColumnValue::String(s), 5 + slen))
        }
        CV_BOOL => Ok((ColumnValue::Bool(data[1] != 0), 2)),
        _ => Ok((ColumnValue::Null, 1)),
    }
}

impl PaxBackend {
    /// 增量持久化 — 只刷脏块到增量文件
    ///
    /// 比全量 save() 快 10-1000 倍（只写修改的块，不重写整个文件）
    /// 脏块超过阈值时自动退化为全量 save
    pub fn save_incremental(&self, path: &Path) -> PksResult<()> {
        let _ = std::fs::create_dir_all(path);
        let mut tables = self
            .tables
            .write()
            .map_err(|e| PksError::InvalidOperation(format!("write lock: {}", e)))?;

        for (name, table) in tables.iter_mut() {
            // 先刷缓冲区
            if !table.buffer.is_empty() {
                table.flush_buffer();
            }
            if !table.buffer_compact.is_empty() {
                table.flush_buffer_compact();
            }

            let pax_path = path.join(format!("{}.pax", name));
            let total_blocks = table.blocks.len();
            let dirty_blocks = table.block_dirty.dirty_blocks();

            if dirty_blocks.is_empty() {
                continue; // 无脏块，跳过
            }

            // 如果脏块超过阈值，退化为全量 save
            if self.incremental.should_merge() || !pax_path.exists() {
                let fnames = table.field_names.clone();
                table.flush_to_file(&pax_path, &fnames)?;
                table.dirty.reset();
                table.block_dirty.reset();
                self.incremental.reset();
                self.incremental.remove_delta(&pax_path).ok();
                self.incremental_stats.lock().record_full(total_blocks);
            } else {
                // 增量写：只写脏块到 .pax_delta
                let fnames = table.field_names.clone();
                self.incremental.write_delta(&pax_path, total_blocks as u32, |w, block_idx| {
                    if let Some(block) = table.blocks.get(block_idx) {
                        write_pax_block(w, block)
                    } else {
                        Ok(())
                    }
                }).map_err(|e| PksError::StorageError(format!("增量写失败: {}", e)))?;

                table.block_dirty.reset();
                self.incremental_stats.lock().record_incremental(dirty_blocks.len(), total_blocks);
            }
        }

        // 截断 WAL
        self.wal.checkpoint().map_err(|e| {
            PksError::StorageError(format!("WAL checkpoint 失败: {}", e))
        })?;

        Ok(())
    }

    /// 获取增量检查点统计
    pub fn incremental_stats(&self) -> IncrementalStats {
        self.incremental_stats.lock().clone()
    }

    /// 提升 Warm 块回 Hot（扫描前调用）
    fn promote_warm_blocks(&self, table: &str) {
        let mut tables = self.tables.write().unwrap();
        if let Some(t) = tables.get_mut(table) {
            for block_idx in 0..t.blocks.len() {
                if t.blocks.get(block_idx).map_or(false, |b| b.evicted) {
                    t.ensure_block_hot(block_idx);
                }
            }
        }
    }

    /// 获取表的分层存储统计
    pub fn tiered_stats(&self, table: &str) -> Option<crate::storage::tiered_store::TieredStats> {
        let tables = self.tables.read().unwrap();
        tables.get(table).map(|t| t.tiered_stats())
    }

    /// 将所有表 flush 到磁盘
    /// 持久化所有表到磁盘 + WAL checkpoint
    ///
    /// 流程：
    ///   1. 所有表 flush_to_file() → .pax 文件（基础快照）
    ///   2. 重置每张表的 DirtyBitmap
    ///   3. 清除增量文件
    ///   4. 截断 WAL 文件（增量已包含在 .pax 中）
    pub fn save(&self, path: &Path) -> PksResult<()> {
        // 确保数据目录存在
        let _ = std::fs::create_dir_all(path);

        let mut tables = self
            .tables
            .write()
            .map_err(|e| PksError::InvalidOperation(format!("write lock: {}", e)))?;
        for (name, table) in tables.iter_mut() {
            let pax_path = path.join(format!("{}.pax", name));
            let fnames = table.field_names.clone();
            table.flush_to_file(&pax_path, &fnames)?;
            // Checkpoint 成功，重置脏标记
            table.dirty.reset();
            table.block_dirty.reset();
            // 清除增量文件（全量已包含所有数据）
            self.incremental.remove_delta(&pax_path).ok();
        }
        self.incremental.reset();

        // 截断 WAL（增量数据已刷到 .pax）
        self.wal.checkpoint().map_err(|e| {
            PksError::StorageError(format!("WAL checkpoint 失败: {}", e))
        })?;

        Ok(())
    }
}

// ========================================================================
// 测试
// ========================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::{FieldDef, FieldType};

    fn make_test_entity() -> EntityDef {
        EntityDef {
            table_name: "users".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "name".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
                FieldDef {
                    name: "age".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
                FieldDef {
                    name: "salary".into(),
                    field_type: FieldType::F64,
                    ..Default::default()
                },
                FieldDef {
                    name: "status".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
            relations: HashMap::new(),
            mode: Default::default(),
        }
    }

    fn make_user_values(id: i64) -> HashMap<String, Value> {
        let mut m = HashMap::new();
        m.insert("id".into(), serde_json::json!(id));
        m.insert("name".into(), serde_json::json!(format!("user_{id}")));
        m.insert("age".into(), serde_json::json!(25 + id % 50));
        m.insert(
            "salary".into(),
            serde_json::json!(50000.0 + id as f64 * 100.0),
        );
        m.insert("status".into(), serde_json::json!("active"));
        m
    }

    #[test]
    fn test_pax_insert_and_get() {
        let backend = PaxBackend::new();
        backend.create_table(&make_test_entity()).unwrap();

        backend.insert("users", 1, make_user_values(1)).unwrap();
        let row = backend.get("users", 1).unwrap().unwrap();
        assert_eq!(row.key, 1);
        assert_eq!(row.get("name").unwrap().as_str(), Some("user_1"));
    }

    #[test]
    fn test_pax_rotate_and_get() {
        let backend = PaxBackend::new();
        backend.create_table(&make_test_entity()).unwrap();

        // 插入超过 BLOCK_SIZE 行，触发旋转
        for i in 0..2000i64 {
            backend.insert("users", i, make_user_values(i)).unwrap();
        }

        // 从列式块中点查
        let row = backend.get("users", 500).unwrap().unwrap();
        assert_eq!(row.key, 500);
        assert_eq!(row.get("name").unwrap().as_str(), Some("user_500"));

        // 从缓冲区中点查
        let row = backend.get("users", 1999).unwrap().unwrap();
        assert_eq!(row.key, 1999);
    }

    #[test]
    fn test_pax_scan() {
        let backend = PaxBackend::new();
        backend.create_table(&make_test_entity()).unwrap();

        for i in 0..100i64 {
            backend.insert("users", i, make_user_values(i)).unwrap();
        }

        let rows = backend.scan("users").unwrap();
        assert_eq!(rows.len(), 100);
    }

    #[test]
    fn test_pax_scan_projected() {
        let backend = PaxBackend::new();
        backend.create_table(&make_test_entity()).unwrap();

        for i in 0..100i64 {
            backend.insert("users", i, make_user_values(i)).unwrap();
        }

        // 只读 name 和 age 两列
        let rows = backend
            .scan_projected("users", &["name".into(), "age".into()])
            .unwrap();
        assert_eq!(rows.len(), 100);
        // 投影后只有 2 列
        assert_eq!(rows[0].values.len(), 2);
    }

    #[test]
    fn test_pax_update() {
        let backend = PaxBackend::new();
        backend.create_table(&make_test_entity()).unwrap();

        backend.insert("users", 1, make_user_values(1)).unwrap();
        // 刷新到列式块
        for i in 2..2000i64 {
            backend.insert("users", i, make_user_values(i)).unwrap();
        }

        let mut updates = HashMap::new();
        updates.insert("name".into(), serde_json::json!("updated_user"));
        backend.update("users", 1, updates).unwrap();

        let row = backend.get("users", 1).unwrap().unwrap();
        assert_eq!(row.get("name").unwrap().as_str(), Some("updated_user"));
    }

    #[test]
    fn test_pax_delete() {
        let backend = PaxBackend::new();
        backend.create_table(&make_test_entity()).unwrap();

        for i in 0..2000i64 {
            backend.insert("users", i, make_user_values(i)).unwrap();
        }

        backend.delete("users", 500).unwrap();
        assert!(backend.get("users", 500).unwrap().is_none());

        let rows = backend.scan("users").unwrap();
        assert_eq!(rows.len(), 1999);
    }

    #[test]
    fn test_pax_scan_filtered() {
        let backend = PaxBackend::new();
        backend.create_table(&make_test_entity()).unwrap();

        for i in 0..100i64 {
            let mut vals = make_user_values(i);
            if i % 2 == 0 {
                vals.insert("status".into(), serde_json::json!("inactive"));
            }
            backend.insert("users", i, vals).unwrap();
        }

        let mut filters = HashMap::new();
        filters.insert("status".into(), serde_json::json!("inactive"));
        let rows = backend.scan_filtered("users", &filters).unwrap();
        assert_eq!(rows.len(), 50);
    }

    #[test]
    fn test_pax_batch_insert() {
        let backend = PaxBackend::new();
        backend.create_table(&make_test_entity()).unwrap();

        let rows: Vec<(i64, HashMap<String, Value>)> =
            (0..5000i64).map(|i| (i, make_user_values(i))).collect();
        backend.insert_many("users", &rows).unwrap();

        let all = backend.scan("users").unwrap();
        assert_eq!(all.len(), 5000);

        let row = backend.get("users", 2500).unwrap().unwrap();
        assert_eq!(row.get("name").unwrap().as_str(), Some("user_2500"));
    }
}
